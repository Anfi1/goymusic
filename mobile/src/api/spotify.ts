import { nativeFetch } from './http'
import { addToPlaylist, createPlaylist, search, setLike } from './music'
import { NOISE, normalize, similarity } from './matching'
import { persisted } from './persisted'
import { t } from '../i18n'
import type { Track } from '../types'

// Импорт плейлиста/альбома Spotify без аккаунта: embed-страница отдаёт первые 100 треков и анонимный токен,
// остальное докачивается GraphQL веб-плеера (pathfinder) тем же токеном. Публичный Web API на такой токен отвечает 429.

const DESKTOP_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36'
// Spotify переводит имена артистов под язык запроса (Чёрный Обелиск по-английски Black Obelisk), а YT Music отдаёт родные:
// язык устройства чаще совпадает с языком библиотеки
const HEADERS = { 'User-Agent': DESKTOP_UA, 'Accept-Language': `${navigator.language},en;q=0.8` }
const HASH_KEY = 'gm-sp-playlist-hash'
// хэш persisted query из бандла web-player; протухнет, достанем свежий из бандла
const DEFAULT_HASH = '243c0ba2736f16da721e3a227004bbcdb8df6c846f198bd478172e00aa1faf42'
const PAGE = 100
const CONCURRENCY = 4

export interface SpotifyTrack { title: string; artists: string[]; duration: number }
export type SpotifyKind = 'playlist' | 'album'
/** откуда импорт: ссылка Spotify или лайки другого сервиса (service: его имя в подписях, по умолчанию Spotify) */
export interface SpotifySource { kind: SpotifyKind | 'likes'; id: string; title: string; subtitle: string; thumbnail: string; service?: string }

export type RowStatus = 'pending' | 'matched' | 'review' | 'missing'
export interface ImportRow {
  sp: SpotifyTrack
  status: RowStatus
  /** лучшие кандидаты YT Music по убыванию score */
  candidates: Track[]
  /** выбранный кандидат, null: не импортировать */
  pick: number | null
}
export interface ImportJob {
  source: SpotifySource
  rows: ImportRow[]
  matching: boolean
  /** куда уже выгружено: для кнопки «Open playlist» */
  exported?: { playlistId?: string; count: number }
  exporting?: number
  error?: string
}

export function parseSpotifyLink(input: string): { kind: SpotifyKind; id: string } | null {
  const m = input.match(/(playlist|album)[/:]([A-Za-z0-9]{22})/)
  return m ? { kind: m[1] as SpotifyKind, id: m[2] } : null
}

async function getText(url: string) {
  const res = await nativeFetch(url, { headers: HEADERS })
  if (!res.ok) throw new Error(`Spotify: HTTP ${res.status}`)
  return { text: await res.text(), url: res.url }
}

/** spotify.link из кнопки «Поделиться» ведёт редиректом (или ссылкой в HTML) на open.spotify.com */
async function resolveLink(input: string) {
  const direct = parseSpotifyLink(input)
  if (direct || !/spotify\.(link|app\.link)\//.test(input)) return direct
  const { text, url } = await getText(input.trim())
  return parseSpotifyLink(url) ?? parseSpotifyLink(text)
}

async function playlistHash(fresh: boolean): Promise<string> {
  const cached = localStorage.getItem(HASH_KEY)
  if (!fresh) return cached || DEFAULT_HASH
  const html = (await getText('https://open.spotify.com/')).text
  const src = html.match(/src="(https:\/\/open\.spotifycdn\.com\/cdn\/build\/web-player\/web-player\.[^"]+\.js)"/)?.[1]
  const hash = src && (await getText(src)).text.match(/"fetchPlaylistContents","query","([0-9a-f]{64})"/)?.[1]
  if (!hash) throw new Error(t('Spotify: could not load the rest of the playlist'))
  localStorage.setItem(HASH_KEY, hash)
  return hash
}

async function playlistPage(id: string, offset: number, token: string, fresh = false): Promise<{ items: SpotifyTrack[]; total: number }> {
  const res = await nativeFetch('https://api-partner.spotify.com/pathfinder/v2/query', {
    method: 'POST',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json', 'App-Platform': 'WebPlayer', ...HEADERS },
    body: JSON.stringify({
      operationName: 'fetchPlaylistContents',
      variables: { uri: `spotify:playlist:${id}`, offset, limit: PAGE },
      extensions: { persistedQuery: { version: 1, sha256Hash: await playlistHash(fresh) } },
    }),
  })
  const content = res.ok ? (await res.json())?.data?.playlistV2?.content : null
  if (!content) {
    if (!fresh) return playlistPage(id, offset, token, true)
    throw new Error(`Spotify: HTTP ${res.status}`)
  }
  return {
    total: content.totalCount ?? 0,
    // эпизоды подкастов и локальные файлы приходят без artists: их в YT Music не найти
    items: (content.items ?? []).map((i: any) => i.itemV2?.data).filter((d: any) => d?.name && d.artists).map((d: any) => ({
      title: d.name,
      artists: d.artists.items.map((a: any) => a.profile?.name).filter(Boolean),
      duration: Math.round((d.trackDuration?.totalMilliseconds ?? 0) / 1000),
    })),
  }
}

export async function fetchSpotify(input: string): Promise<{ source: SpotifySource; tracks: SpotifyTrack[] }> {
  const link = await resolveLink(input)
  if (!link) throw new Error(t('Paste a link to a Spotify playlist or album'))
  const html = (await getText(`https://open.spotify.com/embed/${link.kind}/${link.id}`)).text
  const json = html.match(/<script id="__NEXT_DATA__"[^>]*>(.*?)<\/script>/s)?.[1]
  const state = json && JSON.parse(json).props?.pageProps?.state
  const e = state?.data?.entity
  if (!e?.trackList) throw new Error(t('Spotify did not return this playlist. Is it public?'))
  const tracks: SpotifyTrack[] = e.trackList
    .filter((t: any) => t.entityType !== 'episode')
    .map((t: any) => ({
      title: t.title,
      // артисты в subtitle через запятую и неразрывный пробел
      artists: String(t.subtitle ?? '').split(/,\s/).map(s => s.trim()).filter(Boolean),
      duration: Math.round((t.duration ?? 0) / 1000),
    }))
  // ponytail: альбомы больше 100 треков обрежутся, у них свой запрос queryAlbumTracks
  if (link.kind === 'playlist' && e.trackList.length >= PAGE) {
    const token = state.settings?.session?.accessToken
    for (let offset = PAGE, total = Infinity; offset < total; offset += PAGE) {
      const page = await playlistPage(link.id, offset, token)
      total = page.total
      if (!page.items.length && offset >= e.trackList.length) break
      tracks.push(...page.items)
    }
  }
  return {
    source: {
      ...link,
      title: e.name ?? e.title ?? '',
      subtitle: e.subtitle ?? '',
      thumbnail: [...(e.coverArt?.sources ?? e.visualIdentity?.image ?? [])].sort((a: any, b: any) => (b.width ?? 0) - (a.width ?? 0))[0]?.url ?? '',
    },
    tracks,
  }
}

// --- сопоставление с YT Music
function scoreOf(sp: SpotifyTrack, t: Track) {
  const title = similarity(sp.title, t.title)
  // «Daryl Hall & John Oates» бывает одним артистом, а бывает двумя
  const theirs = [t.artist, ...t.artist.split(/,\s|\s&\s/)]
  const artist = Math.max(0, ...sp.artists.flatMap(a => theirs.map(b => similarity(a, b))))
  const diff = Math.abs(sp.duration - t.duration)
  // у части результатов длительности нет: не штрафуем, но и не награждаем
  const dur = !t.duration || !sp.duration ? 0.5 : Math.max(0, 1 - Math.max(0, diff - 3) / 27)
  return { title, artist, diff: t.duration && sp.duration ? diff : 0, total: 0.45 * title + 0.35 * artist + 0.2 * dur }
}

export async function matchTrack(sp: SpotifyTrack): Promise<Omit<ImportRow, 'sp'>> {
  const found = await search(`${sp.artists[0] ?? ''} ${sp.title.replace(NOISE, '')}`, 'song')
  const ranked = found.flatMap(i => (i.track ? [{ t: i.track, s: scoreOf(sp, i.track) }] : []))
    .sort((a, b) => b.s.total - a.s.total).slice(0, 5)
  const best = ranked[0]?.s
  const status: RowStatus = !best ? 'missing'
    : best.title >= 0.85 && best.diff <= 10 && (best.artist >= 0.8 || (best.title >= 0.95 && best.diff <= 2)) ? 'matched'
    : best.total >= 0.55 && best.title >= 0.5 ? 'review'
    : 'missing'
  return { status, candidates: ranked.map(r => r.t), pick: status === 'missing' ? null : 0 }
}

// --- задача импорта: живёт вне React (переживает уход со страницы) и в localStorage (переживает выгрузку приложения)

const store = persisted<{ job?: ImportJob }>('gm-spotify-import', {})
// после перезапуска приложения работа не идёт, флаги остались от прошлой сессии
if (store.get().job) store.set({ job: { ...store.get().job!, matching: false, exporting: undefined } })

export const useImportJob = () => store.use(v => v.job)
const job = () => store.get().job
const update = (patch: Partial<ImportJob>) => { const j = job(); if (j) store.set({ job: { ...j, ...patch } }) }

let runId = 0

/** Отдаёт управление, как только список Spotify загружен; сопоставление идёт дальше фоном */
export async function startImport(load: string | (() => Promise<{ source: SpotifySource; tracks: SpotifyTrack[] }>)): Promise<void> {
  const { source, tracks } = await (typeof load === 'string' ? fetchSpotify(load) : load())
  if (!tracks.length) throw new Error(t('This playlist is empty'))
  store.set({ job: { source, rows: tracks.map(sp => ({ sp, status: 'pending', candidates: [], pick: null })), matching: false } })
  void resumeMatching()
}

export function clearImport() {
  runId++
  store.set({})
}

/** Ищет все pending-строки по CONCURRENCY за раз; сбойные остаются pending, их доберёт повторный запуск */
export async function resumeMatching(): Promise<void> {
  const j = job()
  if (!j || j.matching) return
  const run = ++runId
  update({ matching: true, error: undefined })
  // результаты вливаются в стор пачкой не чаще раза в 300 мс: на сотнях треков перерисовка на каждый дорога.
  // Вливаются в текущие строки стора, а не в копию: пользователь тем временем правит выбор у готовых
  const results: [number, Omit<ImportRow, 'sp'>][] = []
  let timer: ReturnType<typeof setTimeout> | undefined
  const flush = () => {
    timer = undefined
    const cur = job()
    if (run !== runId || !cur || !results.length) return
    const rows = [...cur.rows]
    for (const [i, r] of results.splice(0)) rows[i] = { ...rows[i], ...r }
    update({ rows })
  }
  const todo = j.rows.flatMap((r, i) => (r.status === 'pending' ? [i] : []))
  let next = 0, failed = 0
  const worker = async () => {
    while (next < todo.length && run === runId) {
      const i = todo[next++]
      try {
        results.push([i, await matchTrack(j.rows[i].sp)])
        timer ??= setTimeout(flush, 300)
      } catch {
        failed++
      }
    }
  }
  await Promise.all(Array.from({ length: CONCURRENCY }, worker))
  clearTimeout(timer)
  flush()
  if (run === runId) update({ matching: false, error: failed ? t('{n} tracks failed to search. Check your connection and retry.', { n: failed }) : undefined })
}

export function setPick(index: number, pick: number | null) {
  const j = job()
  if (!j) return
  const rows = [...j.rows]
  rows[index] = { ...rows[index], pick }
  update({ rows })
}

/** Выбранные videoId без повторов: два трека Spotify могут сойтись на одном YT */
export const pickedIds = (j: ImportJob) =>
  [...new Set(j.rows.flatMap(r => (r.pick != null && r.candidates[r.pick] ? [r.candidates[r.pick].videoId] : [])))]

export type ExportTarget = { type: 'new' } | { type: 'playlist'; id: string } | { type: 'likes' }

export async function exportImport(target: ExportTarget): Promise<void> {
  const j = job()
  if (!j || j.exporting != null) return
  const ids = pickedIds(j)
  update({ exporting: 0, error: undefined })
  try {
    let playlistId: string | undefined
    let done = 0
    if (target.type === 'likes') {
      const queue = [...ids]
      await Promise.all(Array.from({ length: CONCURRENCY }, async () => {
        for (let id = queue.shift(); id; id = queue.shift()) {
          await setLike(id, true)
          update({ exporting: ++done })
        }
      }))
    } else {
      // edit_playlist принимает пачку действий, но на тысячах треков сервер может отказать: шлём по 100
      const chunks = Array.from({ length: Math.ceil(ids.length / PAGE) }, (_, i) => ids.slice(i * PAGE, (i + 1) * PAGE))
      if (target.type === 'new') {
        const first = chunks.shift() ?? []
        playlistId = await createPlaylist(j.source.title || t('Spotify import'), first)
        update({ exporting: done += first.length })
      } else playlistId = target.id
      for (const chunk of chunks) {
        await addToPlaylist(playlistId, chunk)
        update({ exporting: done += chunk.length })
      }
    }
    update({ exporting: undefined, exported: { playlistId, count: ids.length } })
  } catch (e: any) {
    update({ exporting: undefined, error: e?.message ?? String(e) })
    throw e
  }
}
