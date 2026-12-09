import { persisted } from './persisted.ts'
import type { QualitySetting } from './quality.ts'
import type { TrackSortMode } from '../utils/sortTracks.ts'

export type RadioSource = 'youtube' | 'yandex'
export type ShareLinksMode = 'goymusic' | 'source'

export interface Settings {
  /** SoundCloud в поиске замены источника; уже выбранные SC-замены играют и без него */
  soundcloud: boolean
  /** затухание в конце трека и нарастание в начале следующего */
  crossfade: boolean
  /** выравнивание громкости по loudness трека: без него тихие треки остаются тихими */
  normalize: boolean
  /** oauth_token SoundCloud: с Go+ вместо 30-секундных превью приходят полные треки */
  scToken: string
  scUser: string
  /** язык интерфейса; запросы к YouTube всегда на английском (yt.ts) */
  lang: 'en' | 'ru'
  /** качество потока YouTube; скачивание всегда в высоком */
  quality: QualitySetting
  /** источник приложения: данные экранов берутся из YouTube Music или из Яндекс Музыки (source.ts) */
  mode: 'youtube' | 'yandex'
  /** откуда радио продолжает очередь; пусто: из источника затравки (последнего трека) */
  radioSources: RadioSource[]
  /** формат ссылок в «Поделиться»: goymusic.vercel.app по умолчанию или исходный сервис */
  shareLinks: ShareLinksMode
  /** сортировка понравившихся треков: по дате добавления или по альбому */
  likedSort: TrackSortMode
}

export const settings = persisted<Settings>('gm-settings', {
  lang: 'en',
  soundcloud: true,
  crossfade: false,
  normalize: true,
  scToken: '',
  scUser: '',
  quality: 'auto',
  mode: 'youtube',
  radioSources: [],
  shareLinks: 'goymusic',
  likedSort: 'default',
})

export const updateSettings = (patch: Partial<Settings>) => settings.set({ ...settings.get(), ...patch })
