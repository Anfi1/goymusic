export interface AlbumSortableTrack {
  id: string;
  album?: string;
  trackNumber?: number;
}

/**
 * Сортировка «Любимых треков» по альбому (алфавит A-Z), а внутри одного альбома -
 * в порядке треков альбома: по trackNumber (если есть) или от старых лайков к новым
 * (обратный порядок относительно ленты LM, чтобы лайкнутые по порядку треки 1..N шли 1..N).
 * Треки без альбома уходят в конец с сохранением исходного порядка.
 */
export function sortLikedTracksByAlbum<T extends AlbumSortableTrack>(
  tracks: readonly T[],
  indexMap?: ReadonlyMap<string, number>,
): T[] {
  const indexed = tracks.map((track, fallbackIndex) => ({
    track,
    originalIndex: indexMap?.get(track.id) ?? fallbackIndex,
    album: track.album?.trim().toLowerCase() ?? '',
    trackNum: track.trackNumber,
  }));

  indexed.sort((a, b) => {
    if (!a.album && !b.album) return a.originalIndex - b.originalIndex;
    if (!a.album) return 1;
    if (!b.album) return -1;
    if (a.album < b.album) return -1;
    if (a.album > b.album) return 1;
    if (a.trackNum != null && b.trackNum != null && a.trackNum !== b.trackNum) {
      return a.trackNum - b.trackNum;
    }
    // Внутри одного альбома переворачиваем newest-first индекс (старые лайки первыми = порядок альбома 1..N)
    return b.originalIndex - a.originalIndex;
  });

  return indexed.map(item => item.track);
}

/**
 * Сливает два уже отсортированных по альбому (A-Z) списка треков (например YouTube и Яндекс)
 * без повторного переворачивания порядка треков внутри одного альбома.
 */
export function mergeAlbumSortedTracks<T extends AlbumSortableTrack>(
  first: readonly T[],
  second: readonly T[],
): T[] {
  const out: T[] = [];
  let i = 0;
  let j = 0;
  const keyOf = (t: T) => t.album?.trim().toLowerCase() ?? '';
  while (i < first.length && j < second.length) {
    const a = keyOf(first[i]);
    const b = keyOf(second[j]);
    if (!a && !b) {
      out.push(first[i++]);
    } else if (!a) {
      out.push(second[j++]);
    } else if (!b) {
      out.push(first[i++]);
    } else if (a <= b) {
      out.push(first[i++]);
    } else {
      out.push(second[j++]);
    }
  }
  while (i < first.length) out.push(first[i++]);
  while (j < second.length) out.push(second[j++]);
  return out;
}
