import { yandexApi, yandexUid } from './yandex'
import { cover, fromOfStation, toYandexTrack } from './yandexTrack'
import type { Page, Track } from '../types'

// Моя волна и станции Яндекса (rotor). Образец: десктоп python/api.py yandex_wave_*, yandex_rotor_feedback, yandex_play_audio

export const MY_WAVE = 'user:onyourwave'

export interface YandexStation { id: string; title: string; thumbnail: string }

/** Станции дашборда; у аккаунта без персональных станций там одна «Моя волна» */
export async function getStations(): Promise<YandexStation[]> {
  const { stations } = await yandexApi('/rotor/stations/dashboard')
  return stations.map(({ station: s, customName }: any) => ({
    id: `${s.id.type}:${s.id.tag}`,
    title: customName || s.name,
    thumbnail: cover(s.fullImageUrl || s.icon?.imageUrl),
  }))
}

// batch-id последней пачки станции: без него rotor не засчитывает события
const batches = new Map<string, string>()

/** Одна пачка станции (rotor отдаёт по 5 треков), next продолжает с queue=<последний трек>. Пересекающиеся
 *  пачки чистятся от уже отданных треков; пачка из одних повторов не обрывает станцию, берём следующую */
export async function stationPage(station: string, last?: string, seen = new Set<string>()): Promise<Page<Track>> {
  const r = await yandexApi(`/rotor/station/${station}/tracks?settings2=true${last ? `&queue=${last}` : ''}`)
  if (r.batchId) batches.set(station, r.batchId)
  const raw: any[] = r.sequence.map((s: any) => s.track)
  const items = raw.map(toYandexTrack).filter(t => !seen.has(t.videoId))
  items.forEach(t => seen.add(t.videoId))
  const lastId = raw.length ? String(raw[raw.length - 1].id) : last
  const next = () => stationPage(station, lastId, seen)
  return items.length || !raw.length ? { items, next } : next()
}

// --- настройки волны (settings2)

export type WaveKey = 'moodEnergy' | 'diversity' | 'language'
export interface WaveSetting { key: WaveKey; name: string; value: string; options: { value: string; name: string }[] }

const KEYS: WaveKey[] = ['moodEnergy', 'language', 'diversity']

/** Варианты и текущие значения из info станции, названия самого Яндекса */
export async function getWaveSettings(station = MY_WAVE): Promise<WaveSetting[]> {
  const [info] = await yandexApi(`/rotor/station/${station}/info`)
  const restrictions = info.station.restrictions2 ?? {}
  const settings = info.settings2 ?? {}
  return KEYS.filter(k => restrictions[k]).map(key => ({ key, name: restrictions[key].name, value: settings[key], options: restrictions[key].possibleValues }))
}

/** POST settings2 принимает JSON (форма даёт 415) и все три поля сразу, поэтому к патчу доливаем текущие значения */
export async function setWaveSettings(patch: Partial<Record<WaveKey, string>>, station = MY_WAVE): Promise<WaveSetting[]> {
  const current = await getWaveSettings(station)
  const body = Object.fromEntries(current.map(s => [s.key, s.value]))
  await yandexApi(`/rotor/station/${station}/settings2`, { json: { ...body, ...patch } })
  return current.map(s => ({ ...s, value: patch[s.key] ?? s.value }))
}

// --- отчёты. Ошибки не пробрасываются: отчёт не должен ломать воспроизведение; последние ответы лежат для отладки (gm.reports)

export const reports: string[] = []
const logReport = (what: string, p: Promise<unknown>) => {
  const log = (s: string) => { reports.push(`${what} ${s}`); if (reports.length > 20) reports.shift() }
  p.then(() => log('HTTP 200'), e => log(String(e?.message ?? e)))
}

export type RotorEvent = 'radioStarted' | 'trackStarted' | 'trackFinished' | 'skip'

/** События станции: без них rotor не двигает цепочку и не подстраивается. Тело только JSON (форма даёт 400) */
export function rotorFeedback(station: string, type: RotorEvent, trackId?: string, playedSeconds?: number) {
  const batch = batches.get(station)
  logReport(`${type} ${trackId ?? ''}`, yandexApi(`/rotor/station/${station}/feedback${batch ? `?batch-id=${encodeURIComponent(batch)}` : ''}`, {
    json: {
      type,
      timestamp: Date.now() / 1000,
      from: fromOfStation(station),
      ...(trackId && { trackId }),
      ...(playedSeconds != null && { totalPlayedSeconds: playedSeconds }),
    },
  }))
}

/** История, счётчики и рекомендации Яндекса: клиенты отчитываются о каждом прослушивании */
export function playAudio({ trackId, albumId, from, durationSeconds, playedSeconds }: { trackId: string; albumId?: string; from: string; durationSeconds: number; playedSeconds: number }) {
  const now = new Date().toISOString()
  logReport(`play-audio ${trackId}`, yandexUid().then(uid => yandexApi('/play-audio', {
    form: {
      'track-id': trackId,
      'from-cache': 'false',
      from,
      'play-id': crypto.randomUUID(),
      uid: String(uid),
      timestamp: now,
      'client-now': now,
      'track-length-seconds': String(Math.round(durationSeconds)),
      'total-played-seconds': String(Math.round(playedSeconds)),
      'end-position-seconds': String(Math.round(playedSeconds)),
      ...(albumId && { 'album-id': albumId }),
    },
  })))
}
