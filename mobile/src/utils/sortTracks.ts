import type { Track } from '../types.ts'

export type TrackSortMode = 'default' | 'date-asc' | 'album-asc' | 'album-desc'

export interface SortTracksOptions {
  /**
   * В «Любимых треках» YouTube/Яндекс отдают список от новых к старым:
   * если пользователь лайкал альбом по порядку (1, 2, 3...), в списке они идут [3, 2, 1].
   * При reverseWithinAlbum = true внутри одного альбома порядок переворачивается (1, 2, 3...),
   * а при наличии albumTrackNumber используется точный номер трека в альбоме.
   */
  reverseWithinAlbum?: boolean
}

export const isLikedCollectionId = (id: string) =>
  id === 'VLLM' || id === 'LM' || id === 'ym:liked'

/** Нормализует сохраненное значение сортировки (обратная совместимость со старым значением 'album') */
export function normalizeTrackSortMode(mode: string | undefined): TrackSortMode {
  if (mode === 'album' || mode === 'album-asc') return 'album-asc'
  if (mode === 'album-desc') return 'album-desc'
  if (mode === 'date-asc') return 'date-asc'
  return 'default'
}

export const isAlbumSortMode = (mode: TrackSortMode) =>
  mode === 'album-asc' || mode === 'album-desc'

/**
 * Сортировка списка треков:
 * - 'default': исходный порядок (для лайков: сначала новые)
 * - 'date-asc': обратный исходному порядку (для лайков: сначала старые)
 * - 'album-asc': альбомы по алфавиту A-Z, внутри альбома как в альбоме; треки без альбома в конце
 * - 'album-desc': альбомы в обратном алфавитном порядке Z-A, внутри альбома как в альбоме; треки без альбома в конце
 */
export function sortTracks(
  tracks: readonly Track[],
  mode: TrackSortMode,
  opts?: SortTracksOptions,
): Track[] {
  if (mode === 'default') return tracks as Track[]
  if (mode === 'date-asc') return [...tracks].reverse()
  return sortTracksByAlbum(tracks, mode === 'album-desc' ? 'desc' : 'asc', opts)
}

/** Сортировка треков по названию альбома (asc: A-Z, desc: Z-A), внутри альбома по порядку треков в альбоме */
export function sortTracksByAlbum(
  tracks: readonly Track[],
  direction: 'asc' | 'desc' = 'asc',
  opts?: SortTracksOptions,
): Track[] {
  const dir = direction === 'desc' ? -1 : 1
  const reverseWithinAlbum = !!opts?.reverseWithinAlbum
  const indexed = tracks.map((track, index) => ({
    track,
    index,
    album: track.album?.trim().toLowerCase() ?? '',
    trackNum: track.albumTrackNumber,
  }))

  indexed.sort((a, b) => {
    if (!a.album && !b.album) return a.index - b.index
    if (!a.album) return 1
    if (!b.album) return -1
    if (a.album < b.album) return -1 * dir
    if (a.album > b.album) return 1 * dir
    // Внутри одного альбома: сначала точный номер трека (если есть), иначе порядок в альбоме
    if (a.trackNum != null && b.trackNum != null && a.trackNum !== b.trackNum) {
      return a.trackNum - b.trackNum
    }
    return reverseWithinAlbum ? b.index - a.index : a.index - b.index
  })

  return indexed.map(item => item.track)
}
