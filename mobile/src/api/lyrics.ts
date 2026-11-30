import { nativeFetch } from './http'
import { getYT } from './yt'
import { findAll } from './music'
import { isYandexId } from './yandexTrack'
import type { Track } from '../types'

export interface LyricLine { time: number; text: string }

export type Lyrics =
  | { kind: 'synced'; lines: LyricLine[]; source: string }
  | { kind: 'plain'; text: string; source: string }
  | { kind: 'instrumental' }
  | { kind: 'none' }

type Found = Lyrics | null
interface Query { artist: string; title: string; duration?: number }

export function parseLrc(lrc: string): LyricLine[] {
  const lines: LyricLine[] = []
  for (const raw of lrc.split('\n')) {
    const stamps = [...raw.matchAll(/\[(\d+):(\d+(?:\.\d+)?)\]/g)]
    const body = raw.replace(/\[[^\]]*\]/g, '').trim()
    for (const [, m, s] of stamps) lines.push({ time: +m * 60 + +s, text: body })
  }
  return lines.sort((a, b) => a.time - b.time)
}

// --- очистка запроса, как _clean_artist / _normalize_lyric_title на десктопе

export function cleanArtist(artist: string): string {
  const a = artist.split(',')[0].trim()
  if (['unknown', 'various artists', 'va', 'topic'].includes(a.toLowerCase())) return ''
  return a.replace(/\s*-\s*topic\s*$/i, '').trim()
}

export function cleanTitle(title: string): string {
  const t = title
    .replace(/\s*[([][^)\]]*(feat\.?|ft\.?|official|lyric|audio|video|visualizer|prod\.?|remaster|explicit|clean|slowed|sped\s*up)[^)\]]*[)\]]/gi, '')
    .replace(/\s*(feat\.?|ft\.?)\s+.*$/i, '')
    .replace(/\s*-\s*(topic|official.*|lyric.*|audio|video)\s*$/i, '')
    .replace(/\s{2,}/g, ' ')
    .replace(/^[\s\-–—]+|[\s\-–—]+$/g, '')
  return t || title.trim()
}

// ponytail: похожесть через LCS (2*lcs/(a+b)), близко к difflib.SequenceMatcher.ratio десктопа
export function similar(a: string, b: string): number {
  a = a.toLowerCase(); b = b.toLowerCase()
  if (!a.length || !b.length) return 0
  let prev = new Array(b.length + 1).fill(0)
  for (const ca of a) {
    const cur = [0]
    for (let j = 0; j < b.length; j++) cur.push(ca === b[j] ? prev[j] + 1 : Math.max(prev[j + 1], cur[j]))
    prev = cur
  }
  return (2 * prev[b.length]) / (a.length + b.length)
}

/** Лучший кандидат нечёткого поиска (_pick_lrclib): название весит вдвое, совсем непохожие отсекаются */
function pickBest<T>(list: T[], q: Query, fields: (x: T) => Query & { synced?: boolean }): T | undefined {
  const score = (x: T) => {
    const f = fields(x)
    return similar(f.title, q.title) * 2
      + (q.artist ? similar(f.artist, q.artist) : 0)
      + (q.duration && f.duration && Math.abs(f.duration - q.duration) <= 3 ? 1 : 0)
      + (f.synced ? 0.5 : 0)
  }
  const best = list.reduce<T | undefined>((b, x) => (b === undefined || score(x) > score(b) ? x : b), undefined)
  return best !== undefined && similar(fields(best).title, q.title) >= 0.5 ? best : undefined
}

const json = async (url: string, headers?: Record<string, string>) => {
  const res = await nativeFetch(url, { headers })
  return res.ok ? res.json() : null
}

// меньше трёх строк: мусорная запись (в LRCLIB встречаются тестовые «probe»), лучше взять другой источник
const MIN_LINES = 3
// титры NetEase («作词 : ...», «作曲 : ...») не текст песни
const CREDIT = /^[㐀-鿿\s]+[:：]/

const withText = (source: string, synced: string | null | undefined, plain: string | null | undefined): Found => {
  const lines = synced ? parseLrc(synced).filter(l => !CREDIT.test(l.text)) : []
  if (lines.filter(l => l.text).length >= MIN_LINES) return { kind: 'synced', lines, source }
  const text = plain?.split('\n').filter(l => !CREDIT.test(l)).join('\n').trim() ?? ''
  return text.split('\n').filter(Boolean).length >= MIN_LINES ? { kind: 'plain', text, source } : null
}

// --- источники

async function lrclibExact(q: Query): Promise<Found> {
  if (!q.artist) return null
  const p = new URLSearchParams({ artist_name: q.artist, track_name: q.title })
  if (q.duration) p.set('duration', String(Math.round(q.duration)))
  const hit = await json(`https://lrclib.net/api/get?${p}`)
  if (!hit) return null
  // у трека без вокала пустые поля и instrumental: true: это «текста нет», а не «не нашли»
  return withText('LRCLIB', hit.syncedLyrics, hit.plainLyrics) ?? (hit.instrumental ? { kind: 'instrumental' } : null)
}

async function lrclibSearch(q: Query): Promise<Found> {
  const list: any[] = await json(`https://lrclib.net/api/search?${new URLSearchParams({ q: `${q.artist} ${q.title}`.trim() })}`) ?? []
  const hit = pickBest(list, q, x => ({ title: x.trackName ?? '', artist: x.artistName ?? '', duration: x.duration, synced: !!x.syncedLyrics }))
  return hit ? withText('LRCLIB', hit.syncedLyrics, hit.plainLyrics) : null
}

// без Referer/UA браузера NetEase отдаёт пустую выдачу
const NETEASE_HEADERS = { Referer: 'https://music.163.com/', 'User-Agent': 'Mozilla/5.0' }

async function netease(q: Query): Promise<Found> {
  const p = new URLSearchParams({ limit: '10', type: '1', offset: '0', s: `${q.artist} ${q.title}`.trim() })
  const songs: any[] = (await json(`https://music.163.com/api/search/pc?${p}`, NETEASE_HEADERS))?.result?.songs ?? []
  const song = pickBest(songs, q, x => ({ title: x.name ?? '', artist: x.artists?.[0]?.name ?? '', duration: x.duration / 1000 }))
  if (!song) return null
  const lrc: string = (await json(`https://music.163.com/api/song/lyric?id=${song.id}&lv=1`, NETEASE_HEADERS))?.lrc?.lyric ?? ''
  // у несинхронизированного текста NetEase ставит всем строкам нулевые или одинаковые метки
  const stamps = new Set(parseLrc(lrc).filter(l => l.text).map(l => l.time))
  return stamps.size > 2 ? withText('NetEase', lrc, null) : withText('NetEase', null, lrc.replace(/\[[^\]]*\]/g, ''))
}

// Тексты самого YT Music (Musixmatch/LyricFind) ищутся по videoId, поэтому находятся там, где текстовый поиск промахивается.
// Таймкоды отдаёт только клиент ANDROID_MUSIC (как ytmusicapi get_lyrics(timestamps=True)); без авторизации тоже работает.
async function ytMusic(videoId: string): Promise<Found> {
  const yt = await getYT()
  const next = await yt.actions.execute('/next', { videoId, client: 'YTMUSIC', parse: false })
  const browseId = findAll(next.data, 'browseEndpoint').find(e => e?.browseId?.startsWith('MPLY'))?.browseId
  if (!browseId) return null
  const res = await nativeFetch('https://music.youtube.com/youtubei/v1/browse?prettyPrint=false', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ browseId, context: { client: { clientName: 'ANDROID_MUSIC', clientVersion: '7.21.50', hl: 'en' } } }),
  })
  if (!res.ok) return null
  const data = await res.json()
  const timed: any[] | undefined = findAll(data, 'timedLyricsData')[0]
  const isInstrumental = (s: string) => /^[\s♪]*$/.test(s)
  if (timed?.length) {
    const lines = timed.map(l => ({ time: +l.cueRange.startTimeMilliseconds / 1000, text: String(l.lyricLine ?? '').trim() }))
    return lines.every(l => isInstrumental(l.text)) ? { kind: 'instrumental' } : { kind: 'synced', lines, source: 'YouTube Music' }
  }
  const plain = (findAll(data, 'musicDescriptionShelfRenderer')[0]?.description?.runs ?? []).map((r: any) => r.text).join('')
  if (!plain) return null
  return isInstrumental(plain) ? { kind: 'instrumental' } : { kind: 'plain', text: plain.trim(), source: 'YouTube Music' }
}

const BROWSER_UA = { 'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36' }

async function genius(q: Query): Promise<Found> {
  const norm = (s: string) => s.toLowerCase().replace(/[^0-9a-zа-яёà-ɏ]+/g, ' ').trim()
  const latin = (s: string) => new Set(norm(s).match(/[0-9a-z]{4,}/g) ?? [])
  // совпадение с нашим названием: нечёткое (работает и для кириллицы) или общий латинский токен (транслит в скобках)
  const matches = (cand: string) => {
    const c = norm(cand), o = norm(q.title)
    return !!c && !!o && (similar(c, o) >= 0.55 || [...latin(c)].some(w => latin(o).has(w)))
  }
  // у нелатинских треков ищем и по латинскому названию в скобках: «Кровопийца (Wannablood)»
  const paren = q.title.match(/\(([^)]+)\)/)?.[1]?.trim()
  const base = q.title.replace(/\([^)]*\)/g, '').trim()
  const a = q.artist
  const queries = [...new Set([a && `${a} ${q.title}`, a && paren && `${a} ${paren}`, a && paren && base && `${a} ${base}`, paren, q.title].filter(Boolean) as string[])]

  let url: string | undefined
  for (const query of queries) {
    const sections: any[] = (await json(`https://genius.com/api/search/multi?q=${encodeURIComponent(query)}`, BROWSER_UA))?.response?.sections ?? []
    url = sections.filter(s => s.type === 'top_hit' || s.type === 'song').flatMap(s => s.hits ?? []).map(h => h.result)
      .find(r => r?._type === 'song' && !r.url?.includes('/artists/') && matches(r.title || r.full_title || ''))?.url
    if (url) break
  }
  if (!url) return null
  const res = await nativeFetch(url, { headers: BROWSER_UA })
  if (!res.ok) return null
  const doc = new DOMParser().parseFromString(await res.text(), 'text/html')
  // шапка «N Contributors ... Lyrics» и прочие вставки помечены data-exclude-from-selection
  doc.querySelectorAll('[data-exclude-from-selection], br').forEach(n => n.replaceWith(n.nodeName === 'BR' ? '\n' : ''))
  const text = [...doc.querySelectorAll('[data-lyrics-container]')].map(n => n.textContent ?? '').join('\n')
    .replace(/\d*Embed\s*$/, '').replace(/\n{3,}/g, '\n\n').trim()
  return text ? { kind: 'plain', text, source: 'Genius' } : null
}

async function lyricsOvh(q: Query): Promise<Found> {
  if (!q.artist) return null
  const hit = await json(`https://api.lyrics.ovh/v1/${encodeURIComponent(q.artist)}/${encodeURIComponent(q.title)}`)
  return withText('lyrics.ovh', null, hit?.lyrics)
}

// --- выбор

const RANK = { synced: 3, plain: 2, instrumental: 1, none: 0 }

/** Источники параллельно: первый synced побеждает сразу, иначе лучший из пришедших к таймауту (synced > plain > instrumental) */
function race(tasks: Promise<Found>[], ms: number): Promise<Found> {
  return new Promise(resolve => {
    let best: Found = null
    let left = tasks.length
    const timer = setTimeout(() => resolve(best), ms)
    const done = (r: Found) => { clearTimeout(timer); resolve(r) }
    for (const t of tasks) {
      t.catch(() => null).then(r => {
        if (r && RANK[r.kind] > (best ? RANK[best.kind] : 0)) best = r
        if (r?.kind === 'synced' || --left === 0) done(best)
      })
    }
  })
}

export async function getLyrics(t: Track): Promise<Lyrics> {
  const q: Query = { artist: cleanArtist(t.artist), title: cleanTitle(t.title), duration: t.duration || undefined }
  // тексты YT Music ищутся по videoId YouTube: для трека Яндекса остаются поиски по названию и артисту
  const found = await race([lrclibExact(q), lrclibSearch(q), netease(q), ...(isYandexId(t.videoId) ? [] : [ytMusic(t.videoId)])], 10_000)
  if (found && found.kind !== 'instrumental') return found
  // plain-фолбэки идут последовательно, только когда пул ничего не дал: Genius медленный (поиск + страница)
  for (const fallback of [genius, lyricsOvh]) {
    const r = await race([fallback(q)], 8_000)
    if (r) return r
  }
  return found ?? { kind: 'none' }
}

if (import.meta.env.DEV) {
  const l = parseLrc('[00:01.50]a\n[01:02.00][00:00.10]b\nno stamp')
  console.assert(l.length === 3 && l[0].text === 'b' && l[1].time === 1.5 && l[2].time === 62, 'parseLrc')
  console.assert(cleanTitle('Song (feat. X) [Official Video]') === 'Song' && cleanTitle('Song - Official Audio') === 'Song', 'cleanTitle')
  console.assert(cleanArtist('Rick Astley - Topic, X') === 'Rick Astley' && similar('abc', 'abc') === 1, 'cleanArtist/similar')
}
