import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import type { Track } from '../types.ts'
import { isLikedCollectionId, sortTracksByAlbum } from './sortTracks.ts'

const mk = (videoId: string, album?: string): Track => ({
  videoId,
  title: videoId,
  artist: 'Artist',
  thumbnail: '',
  duration: 0,
  album,
})

describe('sortTracksByAlbum', () => {
  it('sorts tracks alphabetically by album case-insensitively and preserves order within an album', () => {
    const input = [
      mk('1', 'Zebra'),
      mk('2', 'alpha'),
      mk('3', 'Beta'),
      mk('4', 'Alpha'),
      mk('5', 'beta'),
    ]
    const result = sortTracksByAlbum(input)
    assert.deepEqual(result.map(t => t.videoId), ['2', '4', '3', '5', '1'])
    // Исходный массив не мутируется
    assert.deepEqual(input.map(t => t.videoId), ['1', '2', '3', '4', '5'])
  })

  it('places tracks without album at the end in original order', () => {
    const input = [
      mk('no1'),
      mk('b1', 'Beta'),
      mk('no2', '   '),
      mk('a1', 'Alpha'),
      mk('no3', ''),
    ]
    const result = sortTracksByAlbum(input)
    assert.deepEqual(result.map(t => t.videoId), ['a1', 'b1', 'no1', 'no2', 'no3'])
  })

  it('keeps duplicate videoIds stable by original index', () => {
    const input = [
      mk('dup', 'Beta'),
      mk('dup', 'Alpha'),
      mk('dup'),
    ]
    const result = sortTracksByAlbum(input)
    assert.deepEqual(result.map(t => t.album), ['Alpha', 'Beta', undefined])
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
