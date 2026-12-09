import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import type { Track } from '../types.ts'
import { isLikedCollectionId, normalizeTrackSortMode, sortTracks, sortTracksByAlbum } from './sortTracks.ts'

const mk = (videoId: string, album?: string, albumTrackNumber?: number): Track => ({
  videoId,
  title: videoId,
  artist: 'Artist',
  thumbnail: '',
  duration: 0,
  album,
  albumTrackNumber,
})

describe('sortTracksByAlbum', () => {
  it('sorts playlist tracks alphabetically by album (asc) and preserves playlist order within album', () => {
    const input = [
      mk('1', 'Zebra'),
      mk('2', 'alpha'),
      mk('3', 'Beta'),
      mk('4', 'Alpha'),
      mk('5', 'beta'),
    ]
    const result = sortTracksByAlbum(input, 'asc')
    assert.deepEqual(result.map(t => t.videoId), ['2', '4', '3', '5', '1'])
    // Исходный массив не мутируется
    assert.deepEqual(input.map(t => t.videoId), ['1', '2', '3', '4', '5'])
  })

  it('in liked songs (reverseWithinAlbum), orders tracks inside each album oldest-liked first (track 1 -> N)', () => {
    // Пользователь лайкал треки альбома по порядку (t1 -> t2 -> t3), поэтому VLLM отдает [t3, t2, t1]
    const input = [
      mk('z2', 'Zebra'),
      mk('a3', 'Alpha'),
      mk('a2', 'Alpha'),
      mk('z1', 'Zebra'),
      mk('a1', 'Alpha'),
    ]
    const asc = sortTracksByAlbum(input, 'asc', { reverseWithinAlbum: true })
    assert.deepEqual(asc.map(t => t.videoId), ['a1', 'a2', 'a3', 'z1', 'z2'])

    // При обратном алфавите альбомов (Z-A) внутри каждого альбома порядок все равно остается 1 -> N
    const desc = sortTracksByAlbum(input, 'desc', { reverseWithinAlbum: true })
    assert.deepEqual(desc.map(t => t.videoId), ['z1', 'z2', 'a1', 'a2', 'a3'])
  })

  it('uses explicit albumTrackNumber (e.g. Yandex trackPosition) inside an album when available', () => {
    const input = [
      mk('t5', 'Album A', 10005),
      mk('t1', 'Album A', 10001),
      mk('t3', 'Album A', 10003),
    ]
    const result = sortTracksByAlbum(input, 'asc', { reverseWithinAlbum: true })
    assert.deepEqual(result.map(t => t.videoId), ['t1', 't3', 't5'])
  })

  it('places tracks without album at the end in original order', () => {
    const input = [
      mk('no1'),
      mk('b1', 'Beta'),
      mk('no2', '   '),
      mk('a1', 'Alpha'),
      mk('no3', ''),
    ]
    const asc = sortTracksByAlbum(input, 'asc')
    assert.deepEqual(asc.map(t => t.videoId), ['a1', 'b1', 'no1', 'no2', 'no3'])

    const desc = sortTracksByAlbum(input, 'desc')
    assert.deepEqual(desc.map(t => t.videoId), ['b1', 'a1', 'no1', 'no2', 'no3'])
  })

  it('keeps duplicate videoIds stable by original index', () => {
    const input = [
      mk('dup', 'Beta'),
      mk('dup', 'Alpha'),
      mk('dup'),
    ]
    const result = sortTracksByAlbum(input, 'asc')
    assert.deepEqual(result.map(t => t.album), ['Alpha', 'Beta', undefined])
  })
})

describe('sortTracks and normalizeTrackSortMode', () => {
  it('supports default, date-asc (reversed), album-asc and album-desc', () => {
    const input = [mk('newest', 'Beta'), mk('mid', 'Alpha'), mk('oldest', 'Zebra')]
    assert.deepEqual(sortTracks(input, 'default').map(t => t.videoId), ['newest', 'mid', 'oldest'])
    assert.deepEqual(sortTracks(input, 'date-asc').map(t => t.videoId), ['oldest', 'mid', 'newest'])
    assert.deepEqual(sortTracks(input, 'album-asc').map(t => t.videoId), ['mid', 'newest', 'oldest'])
    assert.deepEqual(sortTracks(input, 'album-desc').map(t => t.videoId), ['oldest', 'newest', 'mid'])
  })

  it('normalizes legacy album setting to album-asc', () => {
    assert.equal(normalizeTrackSortMode('album'), 'album-asc')
    assert.equal(normalizeTrackSortMode('album-desc'), 'album-desc')
    assert.equal(normalizeTrackSortMode('date-asc'), 'date-asc')
    assert.equal(normalizeTrackSortMode(undefined), 'default')
  })
})

describe('isLikedCollectionId', () => {
  it('detects YouTube and Yandex liked collection IDs', () => {
    assert.equal(isLikedCollectionId('VLLM'), true)
    assert.equal(isLikedCollectionId('LM'), true)
    assert.equal(isLikedCollectionId('ym:liked'), true)
    assert.equal(isLikedCollectionId('VLPL123'), false)
    assert.equal(isLikedCollectionId('MPREb_123'), false)
  })
})
