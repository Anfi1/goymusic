import type { Track } from '../types'

export interface HistoryEntry { track: Track; playedAt: number }

const KEY = 'gm-history'
const LIMIT = 500

export function getHistory(): HistoryEntry[] {
  try { return JSON.parse(localStorage.getItem(KEY) || '[]') } catch { return [] }
}

function addToHistory(track: Track) {
  // повтор трека поднимает его наверх, а не плодит дубли
  const list = [{ track, playedAt: Date.now() }, ...getHistory().filter(e => e.track.videoId !== track.videoId)]
  try { localStorage.setItem(KEY, JSON.stringify(list.slice(0, LIMIT))) } catch { /* квота */ }
}

export function clearHistory() {
  localStorage.removeItem(KEY)
  localStorage.removeItem(ALL_KEY)
  dayKeys().forEach(k => localStorage.removeItem(k))
  session = null
}

// --- время прослушивания

/** Запуск засчитывается (и трек попадает в историю) после стольких секунд реально сыгранного звука, как на десктопе.
 *  Пролистанные быстрее треки не дают ни запуска, ни времени */
const PLAY_SECS = 5
/** во время игры накопленное пишется не чаще, чем раз в столько секунд; ещё на паузе, смене трека и уходе в фон */
const FLUSH_SECS = 30
const ALL_KEY = 'gm-listen'
const DAY_PREFIX = 'gm-listen-'
// Хранилище ограничено: дневные корзины (videoId → секунды и запуски) живут год, самый длинный конечный период;
// дальше остаётся только общий итог трека в ALL_KEY. В нём не больше TRACKS треков плюс слушанные за KEEP_DAYS
// дней: вытесняются наименее прослушанные, а свежие держатся, чтобы не пропасть из недели и месяца.
// Прежние счётчики gm-plays считали запуски, а не прослушивание (засчитывали и пролистанное), их выбрасываем
const YEAR_DAYS = 365
const TRACKS = 1500
const KEEP_DAYS = 30
localStorage.removeItem('gm-plays')

type DayBucket = Record<string, [secs: number, plays: number]>
interface Total { track: Track; secs: number; plays: number; last: string }

export type StatPeriod = 'week' | 'month' | 'season' | 'year' | 'all'
const PERIOD_DAYS: Record<Exclude<StatPeriod, 'all'>, number> = { week: 7, month: 30, season: 90, year: YEAR_DAYS }

function read<T>(key: string, empty: T): T {
  try { return JSON.parse(localStorage.getItem(key) ?? '') ?? empty } catch { return empty }
}

export function dayKey(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

export const daysAgo = (n: number, now = new Date()) => dayKey(new Date(now.getFullYear(), now.getMonth(), now.getDate() - n))

const dayKeys = () => Object.keys(localStorage).filter(k => k.startsWith(DAY_PREFIX))

function pruneDays() {
  const from = DAY_PREFIX + daysAgo(YEAR_DAYS - 1)
  dayKeys().filter(k => k < from).forEach(k => localStorage.removeItem(k))
}

function pruneTracks(all: Record<string, Total>) {
  const ids = Object.keys(all)
  if (ids.length <= TRACKS + 100) return
  const recent = daysAgo(KEEP_DAYS)
  ids.filter(id => all[id].last < recent).sort((a, b) => all[a].secs - all[b].secs)
    .slice(0, ids.length - TRACKS).forEach(id => delete all[id])
}

// без лайка, закрепления и подписей: в статистике они бы застыли устаревшими
const slim = ({ videoId, title, artist, artistId, artists, album, albumId, thumbnail, duration }: Track): Track =>
  ({ videoId, title, artist, artistId, artists, album, albumId, thumbnail, duration })

function save(track: Track, secs: number, plays: number) {
  const day = dayKey(new Date())
  const key = DAY_PREFIX + day
  if (localStorage.getItem(key) == null) pruneDays()
  const bucket = read<DayBucket>(key, {})
  const [s, p] = bucket[track.videoId] ?? [0, 0]
  bucket[track.videoId] = [s + secs, p + plays]
  const all = read<Record<string, Total>>(ALL_KEY, {})
  const was = all[track.videoId]
  all[track.videoId] = { track: slim(track), secs: (was?.secs ?? 0) + secs, plays: (was?.plays ?? 0) + plays, last: day }
  pruneTracks(all)
  try {
    localStorage.setItem(key, JSON.stringify(bucket))
    localStorage.setItem(ALL_KEY, JSON.stringify(all))
  } catch { /* квота */ }
}

/** Сколько секунд прослушивания дал шаг позиции. Перемотка вперёд двигает позицию быстрее часов, поэтому шаг
 *  не больше прошедшего времени (с запасом на неровные timeupdate); назад (A-B, повтор) и после паузы (NaN) ноль */
export function listenDelta(posDelta: number, wallDelta: number): number {
  return posDelta > 0 ? Math.min(posDelta, wallDelta + 0.5) : 0
}

interface Session { track: Track; id: number; pos: number; at: number; secs: number; saved: number; counted: boolean }
let session: Session | null = null

function write(plays: number) {
  if (!session) return
  const secs = Math.round(session.secs) - session.saved
  if (secs <= 0 && !plays) return
  session.saved += secs
  save(session.track, secs, plays)
}

/** Пишет накопленное засчитанного трека */
export function flushListen() {
  if (session?.counted) write(0)
}

/** Пауза: накопленное в хранилище, позицию забываем, чтобы перемотка на паузе не посчиталась прослушиванием */
export function pauseListen() {
  flushListen()
  if (session) session.pos = NaN
}

/** Шаг играющего трека из timeupdate. id меняется с каждым запуском трека (не с перезагрузкой ссылки) */
export function listenTick(track: Track, id: number, pos: number) {
  const now = performance.now()
  if (session?.id !== id || session.track.videoId !== track.videoId) {
    flushListen()
    session = { track, id, pos, at: now, secs: 0, saved: 0, counted: false }
    return
  }
  session.secs += listenDelta(pos - session.pos, (now - session.at) / 1000)
  session.pos = pos
  session.at = now
  if (!session.counted) {
    if (session.secs < PLAY_SECS) return
    session.counted = true
    addToHistory(track)
    write(1)
  } else if (session.secs - session.saved >= FLUSH_SECS) write(0)
}

// приложение могут выгрузить из фона без паузы
document.addEventListener('visibilitychange', () => { if (document.hidden) flushListen() })

export interface StatEntry { track: Track; secs: number; plays: number }

/** Итоги по трекам за период: сумма дневных корзин, у «all» общий итог. Треки без итога (вытеснены) пропускаются */
export function getListenStats(period: StatPeriod): StatEntry[] {
  flushListen()
  const all = read<Record<string, Total>>(ALL_KEY, {})
  if (period === 'all') return Object.values(all)
  const from = DAY_PREFIX + daysAgo(PERIOD_DAYS[period] - 1)
  const sum: DayBucket = {}
  for (const k of dayKeys()) {
    if (k < from) continue
    for (const [id, [s, p]] of Object.entries(read<DayBucket>(k, {}))) {
      const [s0, p0] = sum[id] ?? [0, 0]
      sum[id] = [s0 + s, p0 + p]
    }
  }
  return Object.entries(sum).filter(([id]) => all[id]).map(([id, [secs, plays]]) => ({ track: all[id].track, secs, plays }))
}

export type StatMetric = 'tracks' | 'artists' | 'albums'

export interface StatItem {
  key: string
  title: string
  subtitle: string
  /** самый прослушанный трек группы: обложка и запуск */
  track: Track
  /** артист или альбом для перехода на его страницу */
  id?: string
  secs: number
  plays: number
}

/** Рейтинг по времени прослушивания: треки, первые артисты треков или альбомы (треки без альбома не в счёт).
 *  Всё в памяти: число треков ограничено хранилищем (TRACKS + месяц свежих) */
export function rankStats(entries: StatEntry[], metric: StatMetric): StatItem[] {
  const groups = new Map<string, StatItem>()
  for (const { track: t, secs, plays } of [...entries].sort((a, b) => b.secs - a.secs)) {
    const artist = t.artists?.[0] ?? { name: t.artist, id: t.artistId }
    const base = metric === 'tracks' ? { key: t.videoId, title: t.title, subtitle: t.artist }
      : metric === 'artists' ? { key: artist.id ?? artist.name, title: artist.name, subtitle: '', id: artist.id }
      : t.album ? { key: t.albumId ?? `${t.album}\n${t.artist}`, title: t.album, subtitle: t.artist, id: t.albumId }
      : null
    if (!base) continue
    const item = groups.get(base.key) ?? { ...base, track: t, secs: 0, plays: 0 }
    item.secs += secs
    item.plays += plays
    groups.set(base.key, item)
  }
  return [...groups.values()].sort((a, b) => b.secs - a.secs)
}

if (import.meta.env.DEV) {
  console.assert(listenDelta(0.25, 0.25) === 0.25, 'listenDelta: обычный шаг')
  console.assert(listenDelta(60, 0.25) === 0.75, 'listenDelta: перемотка вперёд не больше часов')
  console.assert(listenDelta(-30, 0.25) === 0 && listenDelta(NaN, 5) === 0, 'listenDelta: назад и после паузы ноль')
  console.assert(listenDelta(5, 5) === 5, 'listenDelta: редкие timeupdate в фоне')
  const now = new Date(2026, 2, 3)
  console.assert(daysAgo(0, now) === '2026-03-03' && daysAgo(6, now) === '2026-02-25', 'daysAgo')
  const tr = (videoId: string, artistId: string, album?: string) =>
    ({ videoId, title: videoId, artist: artistId, artistId, album, albumId: album, thumbnail: '', duration: 0 })
  const entries = [
    { track: tr('a', 'x', 'p'), secs: 100, plays: 2 },
    { track: tr('b', 'x', 'p'), secs: 50, plays: 1 },
    { track: tr('c', 'y'), secs: 120, plays: 1 },
  ]
  const artists = rankStats(entries, 'artists')
  console.assert(artists[0].key === 'x' && artists[0].secs === 150 && artists[0].plays === 3 && artists[0].track.videoId === 'a', 'rankStats: artists')
  console.assert(rankStats(entries, 'albums').length === 1, 'rankStats: без альбома не в счёт')
  console.assert(rankStats(entries, 'tracks').map(i => i.key).join() === 'c,a,b', 'rankStats: tracks по времени')
}
