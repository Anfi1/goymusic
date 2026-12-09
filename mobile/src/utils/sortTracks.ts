import type { Track } from '../types.ts'

export type TrackSortMode = 'default' | 'album'

export const isLikedCollectionId = (id: string) =>
  id === 'VLLM' || id === 'LM' || id === 'ym:liked'

/** Сортировка треков по названию альбома (A-Z без учета регистра); треки без альбома уходят в конец с сохранением исходного порядка */
export function sortTracksByAlbum(tracks: readonly Track[]): Track[] {
  const indexed = tracks.map((track, index) => ({
    track,
    index,
    album: track.album?.trim().toLowerCase() ?? '',
  }))

  indexed.sort((a, b) => {
    if (!a.album && !b.album) return a.index - b.index
    if (!a.album) return 1
    if (!b.album) return -1
    if (a.album < b.album) return -1
    if (a.album > b.album) return 1
    return a.index - b.index
  })

  return indexed.map(item => item.track)
}
