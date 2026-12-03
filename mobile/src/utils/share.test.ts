import { afterEach, describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { settings, updateSettings } from '../api/settings.ts'
import { encodeShareMeta, goymusicLinkFor, linkFor, sourceLinkFor } from './share.ts'

afterEach(() => {
  updateSettings({ shareLinks: 'goymusic' })
})

describe('share links default setting', () => {
  it('defaults to goymusic share links and responds to updateSettings', () => {
    assert.equal(settings.get().shareLinks, 'goymusic')
    assert.equal(linkFor('song', 'dQw4w9WgXcQ'), 'https://goymusic.vercel.app/track/dQw4w9WgXcQ')

    updateSettings({ shareLinks: 'source' })
    assert.equal(linkFor('song', 'dQw4w9WgXcQ'), 'https://music.youtube.com/watch?v=dQw4w9WgXcQ')
  })
})

describe('linkFor in goymusic mode (default)', () => {
  it('generates GoyMusic links for YouTube tracks, videos, and albums', () => {
    assert.equal(linkFor('song', 'dQw4w9WgXcQ'), 'https://goymusic.vercel.app/track/dQw4w9WgXcQ')
    assert.equal(linkFor('video', 'c5D1bTJ1cig'), 'https://goymusic.vercel.app/track/c5D1bTJ1cig')
    assert.equal(linkFor('album', 'MPREb_abc123'), 'https://goymusic.vercel.app/album/MPREb_abc123')
  })

  it('encodes optional metadata into URL-safe base64 matching api/share.js and deeplink.ts', () => {
    const url = linkFor('song', 'dQw4w9WgXcQ', undefined, {
      meta: {
        title: 'Кирилл Пленный',
        artists: ['скучна'],
        thumbnail: 'https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg',
      },
    })
    assert.equal(typeof url, 'string')
    const parsed = new URL(url as string)
    assert.equal(parsed.origin, 'https://goymusic.vercel.app')
    assert.equal(parsed.pathname, '/track/dQw4w9WgXcQ')
    const m = parsed.searchParams.get('m')
    assert.ok(m)
    assert.equal(m.includes('+'), false)
    assert.equal(m.includes('/'), false)
    const decoded = JSON.parse(
      new TextDecoder().decode(
        Uint8Array.from(atob(m.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0)),
      ),
    )
    assert.deepEqual(decoded, {
      t: 'Кирилл Пленный',
      a: ['скучна'],
      i: 'https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg',
    })
    assert.equal(encodeShareMeta({ title: 'Кирилл Пленный', artists: ['скучна'], thumbnail: 'https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg' }), m)
  })

  it('falls back to YouTube Music links for playlists and artists unsupported by api/share.js', () => {
    assert.equal(goymusicLinkFor('playlist', 'VLPL123'), null)
    assert.equal(goymusicLinkFor('artist', 'UCabc123'), null)
    assert.equal(linkFor('playlist', 'VLPL123'), 'https://music.youtube.com/playlist?list=PL123')
    assert.equal(linkFor('playlist', 'PL456'), 'https://music.youtube.com/playlist?list=PL456')
    assert.equal(linkFor('artist', 'UCabc123'), 'https://music.youtube.com/channel/UCabc123')
  })

  it('generates GoyMusic links for Yandex tracks and albums, falling back to Yandex for artists and playlists', () => {
    assert.equal(linkFor('song', 'ym:139057315', 'ym:36579906'), 'https://goymusic.vercel.app/track/ym:139057315')
    assert.equal(linkFor('album', 'ym:36579906'), 'https://goymusic.vercel.app/album/ym:36579906')
    assert.equal(linkFor('artist', 'ym:artist:3121'), 'https://music.yandex.ru/artist/3121')
    assert.equal(linkFor('artist', 'ym:3121'), 'https://music.yandex.ru/artist/3121')
    assert.equal(linkFor('playlist', 'ym:artist:3121'), 'https://music.yandex.ru/artist/3121/tracks')
  })
})

describe('linkFor in source mode', () => {
  it('returns original YouTube Music URLs for all kinds', () => {
    assert.equal(linkFor('song', 'dQw4w9WgXcQ', undefined, { mode: 'source' }), 'https://music.youtube.com/watch?v=dQw4w9WgXcQ')
    assert.equal(linkFor('video', 'c5D1bTJ1cig', undefined, { mode: 'source' }), 'https://music.youtube.com/watch?v=c5D1bTJ1cig')
    assert.equal(linkFor('album', 'MPREb_abc123', undefined, { mode: 'source' }), 'https://music.youtube.com/browse/MPREb_abc123')
    assert.equal(linkFor('playlist', 'VLPL123', undefined, { mode: 'source' }), 'https://music.youtube.com/playlist?list=PL123')
    assert.equal(linkFor('artist', 'UCabc123', undefined, { mode: 'source' }), 'https://music.youtube.com/channel/UCabc123')
  })

  it('returns original Yandex Music URLs for tracks, albums, artists, and artist-tracks playlists', () => {
    assert.equal(
      linkFor('song', 'ym:139057315', 'ym:36579906', { mode: 'source' }),
      'https://music.yandex.ru/album/36579906/track/139057315',
    )
    assert.equal(
      linkFor('song', 'ym:139057315', undefined, { mode: 'source' }),
      'https://music.yandex.ru/track/139057315',
    )
    assert.equal(linkFor('album', 'ym:36579906', undefined, { mode: 'source' }), 'https://music.yandex.ru/album/36579906')
    assert.equal(linkFor('artist', 'ym:artist:3121', undefined, { mode: 'source' }), 'https://music.yandex.ru/artist/3121')
    assert.equal(linkFor('playlist', 'ym:artist:3121', undefined, { mode: 'source' }), 'https://music.yandex.ru/artist/3121/tracks')
    assert.equal(sourceLinkFor('song', 'ym:139057315', 'ym:36579906'), 'https://music.yandex.ru/album/36579906/track/139057315')
  })
})
