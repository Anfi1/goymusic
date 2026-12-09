import { describe, expect, it } from 'vitest';
import { mergeAlbumSortedTracks, sortLikedTracksByAlbum } from './sortLikedTracks';

describe('sortLikedTracksByAlbum', () => {
  it('sorts albums alphabetically A-Z and orders tracks inside each album from oldest-liked to newest (1 -> N)', () => {
    // Пользователь слушал и лайкал альбомы по порядку (1 -> 2 -> 3), поэтому в LM они лежат [3, 2, 1]
    const tracks = [
      { id: 'z2', album: 'Zebra' },
      { id: 'a3', album: 'Alpha' },
      { id: 'a2', album: 'alpha' },
      { id: 'z1', album: 'Zebra' },
      { id: 'a1', album: 'Alpha' },
      { id: 'no1' },
      { id: 'no2', album: '' },
    ];
    const indexMap = new Map(tracks.map((t, i) => [t.id, i]));
    const sorted = sortLikedTracksByAlbum(tracks, indexMap);
    expect(sorted.map(t => t.id)).toEqual(['a1', 'a2', 'a3', 'z1', 'z2', 'no1', 'no2']);
  });

  it('prefers explicit trackNumber within the same album when present', () => {
    const tracks = [
      { id: 't3', album: 'Album', trackNumber: 3 },
      { id: 't1', album: 'Album', trackNumber: 1 },
      { id: 't2', album: 'Album', trackNumber: 2 },
    ];
    const sorted = sortLikedTracksByAlbum(tracks);
    expect(sorted.map(t => t.id)).toEqual(['t1', 't2', 't3']);
  });

  it('merges two already album-sorted lists without double-reversing within albums', () => {
    const yt = [
      { id: 'yt-a1', album: 'Alpha' },
      { id: 'yt-a2', album: 'Alpha' },
      { id: 'yt-c1', album: 'Charlie' },
      { id: 'yt-none' },
    ];
    const ya = sortLikedTracksByAlbum([
      { id: 'ya-b2', album: 'Beta' },
      { id: 'ya-b1', album: 'Beta' },
      { id: 'ya-none' },
    ]);
    const merged = mergeAlbumSortedTracks(yt, ya);
    expect(merged.map(t => t.id)).toEqual(['yt-a1', 'yt-a2', 'ya-b1', 'ya-b2', 'yt-c1', 'yt-none', 'ya-none']);
  });
});
