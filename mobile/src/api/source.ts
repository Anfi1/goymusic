import { useEffect, useSyncExternalStore } from 'react'
import * as yt from './music'
import * as ya from './yandexMusic'
import { getYouTubeRichSuggestions, searchYouTubeRich } from './searchRich'
import { settings, type RadioSource } from './settings'
import { isYandexId } from './yandexTrack'
import type { ArtistPage, BrowseRef, Collection, MediaItem, Page, SearchFilter, SearchResponse, SearchSuggestionItem, Shelf, Track } from '../types'

// Экраны берут данные отсюда, а не из music.ts. Списки (главная, поиск, библиотека, обзор) выбираются режимом приложения,
// сущности (альбом, артист, лайк трека) префиксом их id: трек Яндекса в очереди работает и в режиме YouTube.

export { isYandexId }
export type { Mood, SearchType, Section } from './music'
export type { SearchFilter } from '../types'

export const mode = () => settings.get().mode
export const useMode = () => settings.use(s => s.mode)

// акцент приложения зависит от режима (theme.css): ставим при загрузке модуля, чтобы первая отрисовка уже была своей
const applyTheme = () => { document.documentElement.dataset.source = mode() }
applyTheme()
settings.subscribe(applyTheme)

const byMode = <T,>(youtube: T, yandex: T): T => (mode() === 'yandex' ? yandex : youtube)
const byId = <T,>(id: string, youtube: T, yandex: T): T => (isYandexId(id) ? yandex : youtube)

export const getHome = (): Promise<Page<Shelf>> => byMode(yt.getHome, ya.getHome)()
export const search = (query: string, type: yt.SearchType): Promise<MediaItem[]> => byMode(yt.search, ya.search)(query, type)
export const searchRich = (query: string, type: SearchFilter): Promise<SearchResponse> => byMode(searchYouTubeRich, ya.searchRich)(query, type)
export const getSuggestions = (query: string): Promise<string[]> => byMode(yt.getSuggestions, ya.getSuggestions)(query)
export const getRichSuggestions = (query: string): Promise<SearchSuggestionItem[]> => byMode(getYouTubeRichSuggestions, ya.getRichSuggestions)(query)
export const getLibrary = (): Promise<Page<MediaItem>> => byMode(yt.getLibrary, ya.getLibrary)()
/** Поиск треков в заданном источнике, независимо от режима (смешанное радио) */
export const searchIn = (source: RadioSource, query: string): Promise<MediaItem[]> => (source === 'yandex' ? ya : yt).search(query, 'song')
export const getExplore = (): ReturnType<typeof yt.getExplore> => byMode(yt.getExplore, ya.getExplore)()

export const getCollection = (id: string, kind: 'album' | 'playlist'): Promise<Collection> => byId(id, yt.getCollection, ya.getCollection)(id, kind)
export const getArtist = (id: string): Promise<ArtistPage> => byId(id, yt.getArtist, ya.getArtist)(id)
export const getArtistRadio = (a: ArtistPage): Promise<Page<Track>> => byId(a.id, yt.getArtistRadio, ya.getArtistRadio)(a)
export const getRadio = (videoId: string): Promise<Track[]> => byId(videoId, yt.getRadio, ya.getRadio)(videoId)
export const getBrowse = (ref: BrowseRef): Promise<yt.Section[]> => byId(ref.browseId, yt.getBrowse, ya.getBrowse)(ref)
export const getPlaylistQueue = (id: string, shuffle: boolean): Promise<Page<Track>> => byId(id, yt.getPlaylistQueue, ya.getPlaylistQueue)(id, shuffle)

export const getPanelTrack = (videoId: string): Promise<Track | null> => (isYandexId(videoId) ? Promise.resolve(null) : yt.getPanelTrack(videoId))
export const resolveAlbum = (track: Track): Promise<string | undefined> => (isYandexId(track.videoId) ? Promise.resolve(track.albumId) : yt.resolveAlbum(track))

type LikeMutationListener = (videoId: string, liked: boolean) => void
const likeMutationListeners = new Set<LikeMutationListener>()
const likeMutationSeq = new Map<string, number>()

export function onLikeMutation(fn: LikeMutationListener): () => void {
  likeMutationListeners.add(fn)
  return () => { likeMutationListeners.delete(fn) }
}

export function emitLikeMutation(videoId: string, liked: boolean): void {
  likeMutationListeners.forEach(fn => fn(videoId, liked))
}

export const isLiked = (videoId: string): boolean => byId(videoId, yt.isLiked, ya.isLiked)(videoId)
export const isTrackLiked = (track: Pick<Track, 'videoId' | 'likeTargetId' | 'liked'>): boolean =>
  isYandexId(track.videoId) ? ya.isLiked(track.videoId) : yt.isTrackLiked(track)
export const setLikedLocal = (videoId: string, liked: boolean, userAction = false): void =>
  (isYandexId(videoId) ? ya.setLikedLocal(videoId, liked) : yt.setLikedLocal(videoId, liked, userAction))
export const invalidateYouTubeLiked = (): void => yt.invalidateLiked()
export const clearYouTubeLiked = (): void => yt.clearLiked()

export async function setLike(target: string | { playlistId: string }, liked: boolean): Promise<void> {
  const id = typeof target === 'string' ? target : target.playlistId
  const trackId = typeof target === 'string' ? target : null
  const seq = trackId ? ((likeMutationSeq.get(trackId) ?? 0) + 1) : 0
  if (trackId) {
    likeMutationSeq.set(trackId, seq)
    emitLikeMutation(trackId, liked)
  }
  try {
    await byId(id, yt.setLike, ya.setLike)(target, liked)
  } catch (e) {
    if (trackId && likeMutationSeq.get(trackId) === seq) emitLikeMutation(trackId, !liked)
    throw e
  }
}

/** Оба источника сразу: id не пересекаются из-за префикса ym:, строки спрашивают одно множество */
export const loadLiked = (): Promise<void> => Promise.all([yt.loadLiked(), ya.loadLiked()]).then(() => {})

let cachedYtLiked: ReadonlySet<string> | null = null
let cachedYaLiked: ReadonlySet<string> | null = null
let cachedCombinedLiked: ReadonlySet<string> = new Set()

function combineLikedSets(youtube: ReadonlySet<string>, yandex: ReadonlySet<string>): ReadonlySet<string> {
  if (!yandex.size) return youtube
  if (!youtube.size) return yandex
  if (youtube === cachedYtLiked && yandex === cachedYaLiked) return cachedCombinedLiked
  cachedYtLiked = youtube
  cachedYaLiked = yandex
  const merged = new Set(youtube)
  for (const id of yandex) merged.add(id)
  cachedCombinedLiked = merged
  return merged
}

export function useLikedSet(): ReadonlySet<string> {
  const youtube = yt.useLikedSet()
  const yandex = ya.useLikedSet()
  return combineLikedSets(youtube, yandex)
}

/** Точечная подписка на лайк конкретного трека (boolean snapshot): не перерисовывает другие строки при синхронизации */
export function useTrackLiked(track: Pick<Track, 'videoId' | 'likeTargetId' | 'liked'>): boolean {
  const ym = isYandexId(track.videoId)
  useEffect(() => {
    if (ym) void ya.loadLiked()
    else void yt.loadLiked()
  }, [ym])
  return useSyncExternalStore(
    ym ? ya.subscribeLiked : yt.subscribeLiked,
    () => (ym ? ya.isLiked(track.videoId) : yt.isTrackLiked(track)),
  )
}
