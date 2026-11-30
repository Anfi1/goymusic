import { nativeFetch } from './http'

export interface Watchtime {
  url: string
  cpn: string
  clientVersion: string
}

// Время прослушивания для YouTube (статистика аккаунта, Recap) как у веб-плеера и десктопа:
// отрезок [st, et] уходит на 10, 20, 30 с, дальше каждые 40 с, плюс на паузе и в конце трека.
let wt: (Watchtime & { len: number; started: number; segStart: number; nextAt: number; prev: number }) | null = null

const advance = (at: number) => [10, 20, 30].find(t => t > at) ?? at + 40

export function startWatchtime(info: Watchtime | undefined, len: number) {
  wt = info ? { ...info, len, started: Date.now(), segStart: 0, nextAt: 10, prev: 0 } : null
}

export function tickWatchtime(time: number) {
  if (!wt) return
  // перемотка: отрезок начинается заново с новой позиции, расписание догоняет её
  const diff = time - wt.prev
  if (diff > 2 || diff < -0.1) {
    while (wt.nextAt <= time) wt.nextAt = advance(wt.nextAt)
    wt.segStart = time
  }
  wt.prev = time
  if (time >= wt.nextAt) flushWatchtime(time, 'playing')
}

export function flushWatchtime(time: number, state: 'playing' | 'paused' | 'ended') {
  if (!wt || time <= wt.segStart) return
  const rt = (Date.now() - wt.started) / 1000
  const url = new URL(wt.url.replace('https://s.', 'https://music.'))
  const params: Record<string, string | number> = {
    ver: 2, c: 'WEB_REMIX', cver: wt.clientVersion, cplayer: 'UNIPLAYER', muted: 0, volume: 100,
    cpn: wt.cpn, st: wt.segStart.toFixed(3), et: time.toFixed(3), cmt: time.toFixed(3),
    state, len: Math.round(wt.len), rt: rt.toFixed(3), rtn: (rt + 40).toFixed(3), rti: Math.round(rt), lact: Math.round(rt * 1000),
  }
  for (const [k, v] of Object.entries(params)) url.searchParams.set(k, String(v))
  wt.segStart = time
  wt.nextAt = advance(wt.nextAt)
  nativeFetch(url.toString()).catch(() => {})
}
