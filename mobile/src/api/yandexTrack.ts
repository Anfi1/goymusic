import { md5 } from './md5.ts'
import type { Quality } from './quality.ts'
import type { Track } from '../types.ts'
import type { Track as YaTrack } from 'yandex-music-client'

// Чистая часть Яндекса (без сети и Capacitor), чтобы её гонял scripts/check-yandex.ts

/** id трека, альбома, артиста и плейлиста Яндекса в приложении несут этот префикс, как sc: у SoundCloud */
export const YANDEX_PREFIX = 'ym:'
export const isYandexId = (id: string | undefined) => !!id?.startsWith(YANDEX_PREFIX)
export const yandexId = (id: string | number) => YANDEX_PREFIX + id

// в типах библиотеки (2023) нет version и r128, а они есть в живом ответе
type RawTrack = Partial<YaTrack> & { id: string | number; version?: string; r128?: { i: number } }

// Громкость из r128 приходит в самом треке; поток знает только id, поэтому запоминаем при разборе
const loudness = new Map<string, number>()
export const knownLoudness = (id: string) => loudness.get(id)

export const cover = (uri?: string, size = '400x400') => (uri ? 'https://' + uri.replace('%%', size) : '')

export function toYandexTrack(raw: RawTrack): Track {
  const album = raw.albums?.[0] as (NonNullable<RawTrack['albums']>[number] & { trackPosition?: { volume?: number; index?: number } }) | undefined
  const artists = (raw.artists ?? []).map(a => ({ name: a.name, id: yandexId(a.id) }))
  // у треков из волны своя обложка часто пустая, обложка альбома надёжнее
  const thumbnail = cover(raw.coverUri || raw.ogImage || album?.coverUri || album?.ogImage)
  // r128.i в LUFS, шкала приложения целится в -7 LUFS (loudness.gainFor)
  if (raw.r128?.i != null) loudness.set(String(raw.id), raw.r128.i + 7)
  const tp = album?.trackPosition
  const albumTrackNumber = typeof tp?.index === 'number' ? ((tp.volume ?? 1) * 10000) + tp.index : undefined
  return {
    videoId: yandexId(raw.id),
    title: raw.version ? `${raw.title} (${raw.version})` : raw.title ?? '',
    artist: artists.map(a => a.name).join(', '),
    artistId: artists[0]?.id,
    artists,
    album: album?.title,
    albumId: album && yandexId(album.id),
    albumTrackNumber,
    thumbnail,
    duration: Math.round((raw.durationMs ?? 0) / 1000),
  }
}

export interface DownloadInfo { codec: string; bitrateInKbps: number; downloadInfoUrl: string }

/** mp3 предпочтительнее; high берёт максимальный битрейт, low минимальный */
export function pickVariant(infos: DownloadInfo[], quality: Quality): DownloadInfo {
  const mp3 = infos.filter(i => i.codec === 'mp3')
  const pool = mp3.length ? mp3 : infos
  return pool.reduce((best, i) => ((quality === 'high') === (i.bitrateInKbps > best.bitrateInKbps) ? i : best))
}

// Соль публичного клиента Яндекс Музыки (та же, что в библиотеке yandex_music на десктопе)
const SALT = 'XGRlBW9FXlekgbPrRHuSiA'

/** Прямая ссылка из ответа `downloadInfoUrl&format=json`: {host, path, ts, s} */
export const signLink = ({ host, path, ts, s }: { host: string; path: string; ts: string; s: string }) =>
  `https://${host}/get-mp3/${md5(SALT + path.slice(1) + s)}/${ts}${path}`

// Очередь, запущенная со станции, помнит её в PlayerState.source: 'ya:user:onyourwave'
const STATION_SOURCE = 'ya:'
export const stationSource = (station: string) => STATION_SOURCE + station
export const stationOfSource = (source: string | null): string | null => (source?.startsWith(STATION_SOURCE) ? source.slice(STATION_SOURCE.length) : null)
/** Поле from отчётов: idForFrom станции ('user-onyourwave') */
export const fromOfStation = (station: string) => station.replace(':', '-')

/** До конца меньше 3 с: для Яндекса это trackFinished, как бы трек ни закончился; иначе причина (skip) */
export const endType = (played: number, duration: number, reason: 'skip' | 'trackFinished') =>
  duration > 0 && played >= duration - 3 ? 'trackFinished' : reason
