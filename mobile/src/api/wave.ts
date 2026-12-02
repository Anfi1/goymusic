import { getYT } from './yt'
import { bestThumb, findAll, getCollection, getHome, getPlaylistQueue } from './music'
import { getHistory } from './history'
import { persisted } from './persisted'
import { isYandexId } from './yandexTrack'
import { isMixesUnavailableError } from './sourceMode'
import type { Page, Track } from '../types'

// «Моя волна» с десктопа (src/components/organisms/MyWaveView.tsx), только YouTube-часть:
// SoundCloud и Яндекс там ходят через Python-бэкенд, которого на телефоне нет.

export interface Station { id: string; title: string; thumbnail: string; kind: 'wave' | 'foryou' | 'curated' | 'mix' }

/** «My Wave»: скрытый «My Supermix» YouTube, станция по умолчанию */
export const MY_WAVE: Station = { id: 'mywave', title: 'My Wave', thumbnail: '', kind: 'wave' }
export const FOR_YOU: Station = { id: 'foryou', title: 'For you', thumbnail: '', kind: 'foryou' }
export const CURATED: Station = { id: 'curated', title: 'My mix', thumbnail: '', kind: 'curated' }

export interface Mood { id: string; label: string; emoji: string; keywords: string[]; color: string }

// Ключи в обоих языках: десктоп получает названия миксов по-русски, мобилка по-английски
export const MOODS: Mood[] = [
  { id: 'personal', label: 'Personal', emoji: '🎵', keywords: ['мой микс', 'my mix', 'my supermix'], color: '#89b4fa' },
  { id: 'happy', label: 'Feel good', emoji: '😊', keywords: ['хорошего настроен', 'good mood', 'feel good'], color: '#a6e3a1' },
  { id: 'sad', label: 'Sad', emoji: '🌧', keywords: ['грустн', 'sad'], color: '#89dceb' },
  { id: 'sleep', label: 'Sleep', emoji: '🌙', keywords: ['для сна', 'sleep'], color: '#b4befe' },
  { id: 'chill', label: 'Chill', emoji: '🌊', keywords: ['отдых', 'chill', 'романтич', 'romantic', 'relax'], color: '#94e2d5' },
  { id: 'energy', label: 'Energy', emoji: '⚡', keywords: ['фитнес', 'бодрост', 'fitness', 'energy', 'workout'], color: '#f9e2af' },
  { id: 'party', label: 'Party', emoji: '🎉', keywords: ['вечеринк', 'party', 'коачелл'], color: '#f38ba8' },
  { id: 'focus', label: 'Focus', emoji: '🎯', keywords: ['концентрац', 'focus'], color: '#fab387' },
  { id: 'throwback', label: 'Throwback', emoji: '📼', keywords: ['архивн', 'риплей', 'replay', 'archiv'], color: '#cba6f7' },
  { id: 'discovery', label: 'Discover', emoji: '✨', keywords: ['рекоменд', 'новых релизов', 'new release', 'discover'], color: '#f5c2e7' },
]

export function moodOf(title: string): Mood | undefined {
  const t = title.toLowerCase().replace(/\s+\d+$/, '')
  return MOODS.find(m => m.keywords.some(k => t.includes(k)))
}

/** Миксы из «Mixed for you»: youtubei.js эту страницу не разбирает, читаем сырой ответ */
const NUMBERED = /\sMix \d+$/
// «My Supermix» в списке не показывается: он и есть станция My Wave
const SUPERMIX = 'My Supermix'
let supermixId: string | undefined
let mixesChecked = false

export async function getMixes(): Promise<Station[]> {
  const yt = await getYT()
  if (!yt.session.logged_in) {
    supermixId = undefined
    return []
  }
  let res: any
  try {
    res = await yt.actions.execute('/browse', { browseId: 'FEmusic_mixed_for_you', client: 'YTMUSIC', parse: false })
  } catch (e) {
    if (isMixesUnavailableError(e)) {
      supermixId = undefined
      mixesChecked = true
      return []
    }
    throw e
  }
  const mixes = findAll(res.data, 'musicTwoRowItemRenderer')
    .map(r => ({
      id: r.navigationEndpoint?.browseEndpoint?.browseId ?? '',
      title: r.title?.runs?.[0]?.text ?? '',
      thumbnail: bestThumb(r.thumbnailRenderer?.musicThumbnailRenderer?.thumbnail?.thumbnails),
      kind: 'mix' as const,
    }))
    // «Liked Music» тоже лежит в этой сетке, но это не микс
    .filter(s => s.id.startsWith('VLRD') && s.title)
    // номерные «Mix 1..N» в конец; sort стабилен, прочий порядок YouTube сохраняется
    .sort((a, b) => Number(NUMBERED.test(a.title)) - Number(NUMBERED.test(b.title)))
  supermixId = mixes.find(s => s.title === SUPERMIX)?.id
  mixesChecked = true
  return mixes.filter(s => s.id !== supermixId)
}

const ytHistory = () => getHistory().map(e => e.track).filter(t => !isYandexId(t.videoId))

/** Запасной старт волны YouTube без персональных миксов: локальная история или публичная главная YouTube Music */
async function fallbackWaveTracks(): Promise<Page<Track>> {
  const history = ytHistory()
  if (history.length) return { items: shuffled(history) }
  const home = await getHome().catch(() => ({ items: [] }))
  const direct = home.items.flatMap(s => s.items.flatMap(i => (i.track ? [i.track] : [])))
  if (direct.length) return { items: shuffled(direct) }
  const playlist = home.items.flatMap(s => s.items).find(i => i.kind === 'playlist')
  if (playlist) return (await getCollection(playlist.id, 'playlist')).tracks
  return { items: [] }
}

/** Станция страницами: очередь дотягивает следующие сама, пока они есть, и только потом уходит в радио.
 *  Супермикс у YouTube бесконечный (страницы по 100), лайки листаются до конца, уже перемешанные сервером */
async function stationPage(st: Station): Promise<Page<Track>> {
  if (st.kind === 'mix') return (await getCollection(st.id, 'playlist')).tracks
  const yt = await getYT()
  if (st.kind === 'wave') {
    if (yt.session.logged_in) {
      if (!supermixId && !mixesChecked) await getMixes().catch(() => [])
      if (supermixId) {
        const page = await getCollection(supermixId, 'playlist').then(c => c.tracks).catch(() => null)
        if (page?.items.length) return page
      }
      const liked = await getPlaylistQueue('VLLM', true).catch(() => ({ items: [] }))
      if (liked.items.length) return liked
    }
    return fallbackWaveTracks()
  }
  if (yt.session.logged_in) {
    const liked = await getPlaylistQueue('VLLM', true).catch(() => ({ items: [] }))
    if (liked.items.length) return liked
  }
  const history = ytHistory()
  if (history.length) return { items: shuffled(history) }
  return yt.session.logged_in ? { items: [] } : fallbackWaveTracks()
}

// первая страница станции по умолчанию грузится заранее, чтобы волна заиграла сразу по тапу
let warm: { id: string; page: Promise<Page<Track>> } | null = null

export function prefetchStation(st: Station) {
  if (warm?.id !== st.id) warm = { id: st.id, page: stationPage(st) }
  warm.page.catch(() => { warm = null })
}

export function stationTracks(st: Station): Promise<Page<Track>> {
  // заготовка одноразовая: её продолжение (next) уйдёт в очередь, второй запуск грузит станцию заново
  const page = warm?.id === st.id ? warm.page : stationPage(st)
  warm = null
  return page
}

export const shuffled = <T,>(list: T[]) => {
  const a = [...list]
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]]
  }
  return a
}

/** Round-robin смешивание списков без дублей (blendTracks с десктопа) */
export function blend(lists: Track[][], cap = 60): Track[] {
  const out: Track[] = []
  const seen = new Set<string>()
  for (let pos = 0; out.length < cap && lists.some(l => pos < l.length); pos++) {
    for (const l of lists) {
      const t = l[pos]
      if (t && !seen.has(t.videoId) && out.length < cap) { seen.add(t.videoId); out.push(t) }
    }
  }
  return out
}

/** Настроения «My mix»: по умолчанию пять, ручной выбор в «Curate» переживает перезапуск */
export const mixMoods = persisted('gm-mix-moods', { ids: ['personal', 'happy', 'energy', 'discovery', 'throwback'] })

// первые страницы миксов под настроения: грузятся один раз за сессию, каждый запуск станции плетёт из них заново
let mixSources: { key: string; pages: Promise<Page<Track>[]> } | null = null

/** Тихая заготовка «My mix» при открытии волны: по 1–2 микса на настроение, без воспроизведения */
export function prefetchCurated(mixes: Station[]): Promise<Page<Track>[]> {
  const ids = mixMoods.get().ids
  const key = ids.join()
  if (mixSources?.key === key) return mixSources.pages
  const chosen = ids.flatMap(id => mixes.filter(m => moodOf(m.title)?.id === id).slice(0, 2))
  const entry = {
    key,
    pages: Promise.all(chosen.map(m => getCollection(m.id, 'playlist').then(c => c.tracks).catch(() => null)))
      .then(ps => {
        const ok = ps.filter((p): p is Page<Track> => !!p?.items.length)
        // пусто (офлайн, миксы ещё не пришли): не запоминаем, следующий запуск попробует снова
        if (!ok.length && mixSources === entry) mixSources = null
        return ok
      }),
  }
  mixSources = entry
  return entry.pages
}

/** «My mix» бесконечной очередью: каждый запуск перемешан по-новому, продолжение плетётся из тех же миксов */
export async function curatedMix(mixes: Station[]): Promise<Page<Track>> {
  if (!mixes.length) mixes = await getMixes()
  return mixRun(await prefetchCurated(mixes))()
}

/** Порции по ~size треков: из каждого источника поровну непроигранных, в случайном порядке, round-robin.
 *  Источник на исходе догружает свою следующую страницу; seen на весь запуск, чтобы треки не повторялись.
 *  Конец, только когда кончились все источники */
export function mixRun(sources: Page<Track>[], size = 50): () => Promise<Page<Track>> {
  const seen = new Set<string>()
  let bufs = shuffled(sources).map(s => ({ items: shuffled(s.items), next: s.next }))
  const take = async (): Promise<Page<Track>> => {
    const per = Math.ceil(size / Math.max(bufs.length, 1))
    // одна догрузка за порцию: бесконечный микс, повторяющий уже сыгранное, не крутит запросы по кругу
    await Promise.all(bufs.map(async b => {
      if (b.items.length >= per || !b.next) return
      const p = await b.next().catch(() => null)
      b.next = p?.next
      b.items.push(...shuffled(p?.items ?? []))
    }))
    for (const b of bufs) b.items = b.items.filter(t => !seen.has(t.videoId))
    const out = blend(bufs.map(b => b.items.splice(0, per)), Infinity)
    out.forEach(t => seen.add(t.videoId))
    bufs = bufs.filter(b => b.items.length || b.next)
    return { items: out, next: bufs.length ? take : undefined }
  }
  return take
}

if (import.meta.env.DEV) {
  const t = (id: string) => ({ videoId: id }) as Track
  const b = blend([[t('a'), t('b')], [t('c'), t('a'), t('d')]])
  console.assert(b.map(x => x.videoId).join('') === 'acbd', 'blend')
  console.assert(moodOf('Energy Mix 2')?.id === 'energy' && moodOf('My Supermix')?.id === 'personal', 'moodOf')
  // два источника, у первого две страницы с общим треком: все треки по разу, затем конец
  const src = (ids: string, more?: Page<Track>): Page<Track> => ({ items: [...ids].map(t), next: more && (async () => more) })
  ;(async () => {
    let page = await mixRun([src('abc', src('cde')), src('xay')], 4)()
    const got: string[] = []
    for (let n = 0; n < 10; n++) {
      got.push(...page.items.map(x => x.videoId))
      if (!page.next) break
      page = await page.next()
    }
    console.assert(!page.next && got.length === new Set(got).size && [...got].sort().join('') === 'abcdexy', 'mixRun', got)
  })()
}
