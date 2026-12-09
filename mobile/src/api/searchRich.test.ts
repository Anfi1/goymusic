import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  addSearchHistory,
  clearSearchHistory,
  getSearchHistory,
  mergeSuggestions,
  parseYandexBest,
  parseYandexSearch,
  parseYandexSuggestions,
  parseYouTubeListItem,
  parseYouTubeRichSuggestions,
  parseYouTubeSearch,
  parseYouTubeTopResult,
  removeSearchHistory,
} from './searchRich.ts'

describe('parseYouTubeTopResult (MusicCardShelf)', () => {
  it('parses a song MusicCardShelf with artists, album, duration and no middle dots', () => {
    const card = {
      type: 'MusicCardShelf',
      header: { title: { toString: () => 'Top result' } },
      title: { toString: () => 'Bohemian Rhapsody' },
      subtitle: {
        runs: [
          { text: 'Song' },
          { text: ' • ' },
          { text: 'Queen', endpoint: { payload: { browseId: 'UCiMhD4jzUqG-IgPzUmmytRQ' } } },
          { text: ' • ' },
          { text: 'A Night at the Opera', endpoint: { payload: { browseId: 'MPREb_album1' } } },
          { text: ' • ' },
          { text: '5:55' },
        ],
      },
      thumbnail: { contents: [{ url: 'https://lh3.googleusercontent.com/x=w120-h120', width: 120, height: 120 }] },
      on_tap: {
        payload: {
          videoId: 'fJ9rUzIMcZQ',
          watchEndpointMusicSupportedConfigs: { watchEndpointMusicConfig: { musicVideoType: 'MUSIC_VIDEO_TYPE_ATV' } },
        },
      },
      buttons: [
        { icon_type: 'PLAY_ARROW', text: 'Play', endpoint: { payload: { videoId: 'fJ9rUzIMcZQ' } } },
      ],
    }

    const res = parseYouTubeTopResult(card)
    assert.ok(res)
    assert.equal(res.label, 'Song')
    assert.equal(res.meta, 'Queen, A Night at the Opera, 5:55')
    assert.equal(res.item.kind, 'song')
    assert.equal(res.item.id, 'fJ9rUzIMcZQ')
    assert.equal(res.item.thumbnail, 'https://lh3.googleusercontent.com/x=w544-h544')
    assert.equal(res.item.track?.videoId, 'fJ9rUzIMcZQ')
    assert.equal(res.item.track?.artist, 'Queen')
    assert.equal(res.item.track?.artistId, 'UCiMhD4jzUqG-IgPzUmmytRQ')
    assert.equal(res.item.track?.album, 'A Night at the Opera')
    assert.equal(res.item.track?.albumId, 'MPREb_album1')
    assert.equal(res.item.track?.duration, 355)
    assert.equal(res.meta?.includes('\u00b7'), false)
  })

  it('parses an artist MusicCardShelf with Shuffle/Radio buttons and related contents', () => {
    const card: any = {
      type: 'MusicCardShelf',
      title: { toString: () => 'Daft Punk' },
      subtitle: { runs: [{ text: 'Artist' }, { text: ' • ' }, { text: '23.4M monthly audience' }] },
      thumbnail: { contents: [{ url: 'https://img.test/daft=w226-h226', width: 226, height: 226 }] },
      on_tap: {
        payload: {
          browseId: 'UC_kRDKYrUlrbtrSiyu5Tflg',
          browseEndpointContextSupportedConfigs: { browseEndpointContextMusicConfig: { pageType: 'MUSIC_PAGE_TYPE_ARTIST' } },
        },
      },
      buttons: [
        { icon_type: 'MUSIC_SHUFFLE', text: 'Shuffle', endpoint: { payload: { playlistId: 'RDAO_daft' } } },
        { icon_type: 'MIX', text: 'Radio', endpoint: { payload: { playlistId: 'RDEM_daft' } } },
      ],
      contents: [
        { type: 'Message', text: 'More from YouTube' },
        {
          type: 'MusicResponsiveListItem',
          item_type: 'song',
          id: '5NV6Rdv1a3I',
          title: 'Get Lucky',
          artists: [{ name: 'Daft Punk', channel_id: 'UC_kRDKYrUlrbtrSiyu5Tflg' }],
          flex_columns: [
            { title: { toString: () => 'Get Lucky' } },
            { title: { runs: [{ text: 'Song' }, { text: ' • ' }, { text: 'Daft Punk' }, { text: ' • ' }, { text: '4:08' }] } },
          ],
          thumbnail: { contents: [{ url: 'https://img.test/lucky=w60-h60', width: 60, height: 60 }] },
        },
      ],
    }

    const res = parseYouTubeTopResult(card)
    assert.ok(res)
    assert.equal(res.item.kind, 'artist')
    assert.equal(res.item.id, 'UC_kRDKYrUlrbtrSiyu5Tflg')
    assert.equal(res.label, 'Artist')
    assert.equal(res.meta, '23.4M monthly audience')
    assert.equal(res.playPlaylistId, 'RDAO_daft')
    assert.equal(res.radioPlaylistId, 'RDEM_daft')
    assert.equal(res.related?.length, 1)
    assert.equal(res.related?.[0].id, '5NV6Rdv1a3I')
    assert.equal(res.related?.[0].track?.duration, 248)
  })

  it('parses an album/single and playlist MusicCardShelf', () => {
    const singleCard = {
      type: 'MusicCardShelf',
      title: { toString: () => 'Instant Crush' },
      subtitle: { runs: [{ text: 'Single' }, { text: ' • ' }, { text: 'Daft Punk' }, { text: ' • ' }, { text: '2013' }] },
      on_tap: {
        payload: {
          browseId: 'MPREb_single1',
          browseEndpointContextSupportedConfigs: { browseEndpointContextMusicConfig: { pageType: 'MUSIC_PAGE_TYPE_ALBUM' } },
        },
      },
      buttons: [{ icon_type: 'PLAY_ARROW', text: 'Play', endpoint: { payload: { playlistId: 'OLAK5uy_123' } } }],
    }
    const single = parseYouTubeTopResult(singleCard)
    assert.equal(single?.item.kind, 'album')
    assert.equal(single?.label, 'Single')
    assert.equal(single?.meta, 'Daft Punk, 2013')
    assert.equal(single?.playPlaylistId, 'OLAK5uy_123')

    const rawPlaylistCard = {
      musicCardShelfRenderer: {
        title: { runs: [{ text: 'Synthwave Mix' }] },
        subtitle: { runs: [{ text: 'Playlist' }, { text: ' • ' }, { text: 'YouTube Music' }] },
        onTap: {
          browseEndpoint: {
            browseId: 'VLPL_synth',
            browseEndpointContextSupportedConfigs: { browseEndpointContextMusicConfig: { pageType: 'MUSIC_PAGE_TYPE_PLAYLIST' } },
          },
        },
      },
    }
    const playlist = parseYouTubeTopResult(rawPlaylistCard)
    assert.equal(playlist?.item.kind, 'playlist')
    assert.equal(playlist?.item.id, 'VLPL_synth')
    assert.equal(playlist?.label, 'Playlist')
    assert.equal(playlist?.meta, 'YouTube Music')
  })
})

describe('parseYouTubeSearch', () => {
  it('handles unfiltered search with MusicCardShelf, single-item ItemSections, MusicShelf and correction', () => {
    const response: any = {
      did_you_mean: { corrected_query: { toString: () => 'daft punk' } },
      contents: [
        {
          type: 'MusicCardShelf',
          title: { toString: () => 'Daft Punk' },
          subtitle: { runs: [{ text: 'Artist' }] },
          on_tap: { payload: { browseId: 'UC_daft' } },
        },
        // Одиночный ItemSection, как приходит в живом yt.music.search(query)
        {
          type: 'ItemSection',
          contents: [
            {
              type: 'MusicResponsiveListItem',
              item_type: 'song',
              id: 'vid1',
              title: 'One More Time',
              artists: [{ name: 'Daft Punk', channel_id: 'UC_daft' }],
              flex_columns: [
                { title: { toString: () => 'One More Time' } },
                { title: { runs: [{ text: 'Song' }, { text: ' • ' }, { text: 'Daft Punk' }, { text: ' • ' }, { text: '5:20' }] } },
              ],
            },
          ],
        },
        {
          type: 'ItemSection',
          contents: [
            {
              type: 'MusicResponsiveListItem',
              item_type: 'album',
              id: 'MPREb_disc',
              title: 'Discovery',
              endpoint: { payload: { browseId: 'MPREb_disc' } },
              flex_columns: [
                { title: { toString: () => 'Discovery' } },
                { title: { runs: [{ text: 'Album' }, { text: ' • ' }, { text: 'Daft Punk' }, { text: ' • ' }, { text: '2001' }] } },
              ],
            },
          ],
        },
        {
          type: 'MusicShelf',
          title: { toString: () => 'Artists' },
          contents: [
            // Дубликат Top Result должен отфильтроваться
            {
              type: 'MusicResponsiveListItem',
              item_type: 'artist',
              id: 'UC_daft',
              name: 'Daft Punk',
              endpoint: { payload: { browseId: 'UC_daft' } },
              flex_columns: [{ title: { toString: () => 'Daft Punk' } }],
            },
            {
              type: 'MusicResponsiveListItem',
              item_type: 'artist',
              id: 'UC_justice',
              name: 'Justice',
              endpoint: { payload: { browseId: 'UC_justice' } },
              flex_columns: [{ title: { toString: () => 'Justice' } }],
            },
          ],
        },
      ],
    }

    const parsed = parseYouTubeSearch(response, 'all', 'daft pnk')
    assert.equal(parsed.correction, 'daft punk')
    assert.equal(parsed.top?.item.id, 'UC_daft')
    assert.equal(parsed.sections?.length, 3)
    const titles = parsed.sections?.map(s => s.title)
    assert.deepEqual(titles, ['Artists', 'Songs', 'Albums'])
    assert.deepEqual(parsed.sections?.[0].items.map(i => i.id), ['UC_justice'])
    assert.deepEqual(parsed.sections?.[1].items.map(i => i.id), ['vid1'])
    assert.deepEqual(parsed.sections?.[2].items.map(i => i.id), ['MPREb_disc'])
  })
})

describe('parseYouTubeRichSuggestions', () => {
  it('parses youtubei.js SearchSuggestionsSection[] with query, history and rich entities', () => {
    const sections: any[] = [
      {
        type: 'SearchSuggestionsSection',
        contents: [
          { type: 'HistorySuggestion', suggestion: { toString: () => 'queen greatest hits' }, endpoint: { payload: { query: 'queen greatest hits' } } },
          { type: 'SearchSuggestion', suggestion: { toString: () => 'queen bohemian rhapsody' }, endpoint: { payload: { query: 'queen bohemian rhapsody' } } },
          { type: 'SearchSuggestion', suggestion: { toString: () => 'Queen Greatest Hits' }, endpoint: { payload: { query: 'Queen Greatest Hits' } } },
        ],
      },
      {
        type: 'SearchSuggestionsSection',
        contents: [
          {
            type: 'MusicResponsiveListItem',
            item_type: 'artist',
            id: 'UC_queen',
            name: 'Queen',
            endpoint: {
              payload: {
                browseId: 'UC_queen',
                browseEndpointContextSupportedConfigs: { browseEndpointContextMusicConfig: { pageType: 'MUSIC_PAGE_TYPE_ARTIST' } },
              },
            },
            flex_columns: [
              { title: { toString: () => 'Queen' } },
              { title: { runs: [{ text: 'Artist' }, { text: ' • ' }, { text: '50M monthly audience' }] } },
            ],
            thumbnail: { contents: [{ url: 'https://img.test/q=w60-h60', width: 60, height: 60 }] },
          },
          {
            type: 'MusicResponsiveListItem',
            item_type: 'song',
            id: 'vid_boh',
            title: 'Bohemian Rhapsody',
            overlay: { content: { endpoint: { payload: { videoId: 'vid_boh' } } } },
            flex_columns: [
              { title: { toString: () => 'Bohemian Rhapsody' } },
              { title: { runs: [{ text: 'Song' }, { text: ' • ' }, { text: 'Queen' }, { text: ' • ' }, { text: '5:55' }] } },
            ],
            thumbnail: { contents: [{ url: 'https://img.test/boh=w60-h60', width: 60, height: 60 }] },
          },
        ],
      },
    ]

    const out = parseYouTubeRichSuggestions(sections)
    assert.equal(out.length, 4)
    assert.deepEqual(out[0], { kind: 'query', text: 'queen greatest hits', fromHistory: true })
    assert.deepEqual(out[1], { kind: 'query', text: 'queen bohemian rhapsody', fromHistory: false })
    assert.equal(out[2].kind, 'entity')
    if (out[2].kind === 'entity') {
      assert.equal(out[2].item.kind, 'artist')
      assert.equal(out[2].item.id, 'UC_queen')
      assert.equal(out[2].label, 'Artist')
      assert.equal(out[2].item.subtitle, '50M monthly audience')
    }
    assert.equal(out[3].kind, 'entity')
    if (out[3].kind === 'entity') {
      assert.equal(out[3].item.kind, 'song')
      assert.equal(out[3].item.track?.videoId, 'vid_boh')
      assert.equal(out[3].item.track?.duration, 355)
    }
  })

  it('parses raw /music/get_search_suggestions JSON with searchSuggestionRenderer and musicResponsiveListItemRenderer', () => {
    const raw = {
      contents: [
        {
          searchSuggestionsSectionRenderer: {
            contents: [
              {
                searchSuggestionRenderer: {
                  suggestion: { runs: [{ text: 'kino', bold: true }, { text: ' gruppa krovi' }] },
                  navigationEndpoint: { searchEndpoint: { query: 'kino gruppa krovi' } },
                },
              },
            ],
          },
        },
        {
          searchSuggestionsSectionRenderer: {
            contents: [
              {
                musicResponsiveListItemRenderer: {
                  thumbnail: { musicThumbnailRenderer: { thumbnail: { thumbnails: [{ url: 'https://img.test/k=w60-h60', width: 60, height: 60 }] } } },
                  flexColumns: [
                    { musicResponsiveListItemFlexColumnRenderer: { text: { runs: [{ text: 'Gruppa Krovi' }] } } },
                    {
                      musicResponsiveListItemFlexColumnRenderer: {
                        text: { runs: [{ text: 'Album' }, { text: ' • ' }, { text: 'Kino' }, { text: ' • ' }, { text: '1988' }] },
                      },
                    },
                  ],
                  navigationEndpoint: {
                    browseEndpoint: {
                      browseId: 'MPREb_kino',
                      browseEndpointContextSupportedConfigs: { browseEndpointContextMusicConfig: { pageType: 'MUSIC_PAGE_TYPE_ALBUM' } },
                    },
                  },
                },
              },
            ],
          },
        },
      ],
    }

    const out = parseYouTubeRichSuggestions(raw)
    assert.equal(out.length, 2)
    assert.deepEqual(out[0], { kind: 'query', text: 'kino gruppa krovi', fromHistory: false })
    assert.equal(out[1].kind, 'entity')
    if (out[1].kind === 'entity') {
      assert.equal(out[1].item.kind, 'album')
      assert.equal(out[1].item.id, 'MPREb_kino')
      assert.equal(out[1].item.subtitle, 'Kino, 1988')
    }
  })
})

describe('Yandex search best and suggest parsing', () => {
  const sampleTrack = {
    id: 1001,
    title: 'Gruppa krovi',
    durationMs: 285000,
    artists: [{ id: 42, name: 'Kino' }],
    albums: [{ id: 500, title: 'Gruppa krovi', coverUri: 'avatars.yandex.net/t/%%' }],
  }
  const sampleArtist = {
    id: 42,
    name: 'Kino',
    genres: ['rusrock', 'rock'],
    cover: { uri: 'avatars.yandex.net/a/%%' },
  }
  const sampleAlbum = {
    id: 500,
    title: 'Gruppa krovi',
    type: 'single',
    year: 1988,
    coverUri: 'avatars.yandex.net/alb/%%',
    artists: [{ id: 42, name: 'Kino' }],
  }
  const samplePlaylist = {
    uid: 77,
    kind: 3,
    title: 'Best of Kino',
    trackCount: 25,
    owner: { name: 'Yandex Music' },
    cover: { uri: 'avatars.yandex.net/p/%%' },
  }

  it('parses Yandex best for track, artist, album/single and playlist', () => {
    const tr = parseYandexBest({ type: 'track', result: sampleTrack })
    assert.equal(tr?.item.kind, 'song')
    assert.equal(tr?.item.id, 'ym:1001')
    assert.equal(tr?.label, 'Song')
    assert.equal(tr?.meta, 'Kino, Gruppa krovi')

    const ar = parseYandexBest({ type: 'artist', result: sampleArtist })
    assert.equal(ar?.item.kind, 'artist')
    assert.equal(ar?.item.id, 'ym:42')
    assert.equal(ar?.label, 'Artist')
    assert.equal(ar?.meta, 'rusrock, rock')

    const al = parseYandexBest({ type: 'album', result: sampleAlbum })
    assert.equal(al?.item.kind, 'album')
    assert.equal(al?.label, 'Single')
    assert.equal(al?.meta, 'Kino, 1988')

    const pl = parseYandexBest({ type: 'playlist', result: samplePlaylist })
    assert.equal(pl?.item.kind, 'playlist')
    assert.equal(pl?.item.id, 'ym:77:3')
    assert.equal(pl?.label, 'Playlist')
    assert.equal(pl?.meta, 'Yandex Music, 25 tracks')
  })

  it('parses Yandex /search type=all and filtered types with best deduplication', () => {
    const raw = {
      best: { type: 'artist', result: sampleArtist },
      misspellResult: 'kino',
      tracks: { results: [sampleTrack] },
      artists: { results: [sampleArtist, { id: 99, name: 'Nautilus', cover: { uri: 'avatars.yandex.net/n/%%' } }] },
      albums: { results: [sampleAlbum] },
      playlists: { results: [samplePlaylist] },
    }

    const all = parseYandexSearch(raw, 'all', 'kno')
    assert.equal(all.correction, 'kino')
    assert.equal(all.top?.item.id, 'ym:42')
    assert.deepEqual(all.sections?.map(s => s.title), ['Songs', 'Artists', 'Albums', 'Playlists'])
    // Дубликат best-артиста не повторяется в секции Artists
    assert.deepEqual(all.sections?.[1].items.map(i => i.id), ['ym:99'])

    // На фильтре Songs best-артист не показывается
    const songsOnly = parseYandexSearch(raw, 'song', 'kino')
    assert.equal(songsOnly.top, undefined)
    assert.deepEqual(songsOnly.items.map(i => i.id), ['ym:1001'])

    // На фильтре Artists best-артист показывается и убирается из плоского списка
    const artistsOnly = parseYandexSearch(raw, 'artist', 'kino')
    assert.equal(artistsOnly.top?.item.id, 'ym:42')
    assert.deepEqual(artistsOnly.items.map(i => i.id), ['ym:99'])
  })

  it('parses Yandex /search/suggest with text suggestions and best rich entity', () => {
    const raw = {
      best: { type: 'artist', result: sampleArtist },
      suggestions: ['kino', 'kino gruppa krovi', 'Kino'],
    }
    const items = parseYandexSuggestions(raw)
    assert.equal(items.length, 3)
    assert.deepEqual(items[0], { kind: 'query', text: 'kino' })
    assert.deepEqual(items[1], { kind: 'query', text: 'kino gruppa krovi' })
    assert.equal(items[2].kind, 'entity')
    if (items[2].kind === 'entity') {
      assert.equal(items[2].item.id, 'ym:42')
      assert.equal(items[2].label, 'Artist')
    }
  })
})

describe('search history and suggestion merging', () => {
  it('stores, deduplicates, removes and clears search history', () => {
    const store = new Map<string, string>()
    const storage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => { store.set(k, v) },
      removeItem: (k: string) => { store.delete(k) },
    }

    assert.deepEqual(getSearchHistory(storage), [])
    assert.deepEqual(addSearchHistory('Daft Punk', storage), ['Daft Punk'])
    assert.deepEqual(addSearchHistory('Queen', storage), ['Queen', 'Daft Punk'])
    assert.deepEqual(addSearchHistory('daft punk', storage), ['daft punk', 'Queen'])
    assert.deepEqual(removeSearchHistory('Queen', storage), ['daft punk'])
    assert.deepEqual(clearSearchHistory(storage), [])
  })

  it('merges matching history with remote suggestions and caps queries when entities exist', () => {
    const remote = [
      { kind: 'query' as const, text: 'daft punk' },
      { kind: 'query' as const, text: 'daft punk get lucky' },
      { kind: 'query' as const, text: 'daft punk instant crush' },
      { kind: 'query' as const, text: 'daft punk homework' },
      { kind: 'query' as const, text: 'daft punk discovery' },
      {
        kind: 'entity' as const,
        label: 'Artist',
        item: { kind: 'artist' as const, id: 'UC_daft', title: 'Daft Punk', subtitle: 'Artist', thumbnail: '' },
      },
    ]

    const merged = mergeSuggestions('daft', ['Daft Punk', 'Queen'], remote)
    const queries = merged.filter(x => x.kind === 'query')
    const entities = merged.filter(x => x.kind === 'entity')
    assert.equal(queries.length, 4)
    assert.equal(queries[0].fromHistory, true)
    assert.equal(queries[0].text, 'Daft Punk')
    assert.equal(entities.length, 1)
  })

  it('extracts YouTube like_status and likeTargetId from search items and top result menus', () => {
    const listItem = parseYouTubeListItem({
      item_type: 'song',
      video_id: 'song123',
      title: { text: 'Liked Song' },
      artists: [{ name: 'Artist', channel_id: 'UC123' }],
      menu: {
        top_level_buttons: [
          { like_status: 'LIKE', target: { video_id: 'atv123' } },
        ],
      },
    })
    assert.equal(listItem?.item.liked, true)
    assert.equal(listItem?.item.track?.liked, true)
    assert.equal(listItem?.item.track?.likeTargetId, 'atv123')

    const rawTopResult = parseYouTubeTopResult({
      title: { runs: [{ text: 'Raw Liked Song' }] },
      subtitle: { runs: [{ text: 'Song' }, { text: ' • ' }, { text: 'Artist' }] },
      onTap: { watchEndpoint: { videoId: 'rawSong1' } },
      menu: {
        menuRenderer: {
          topLevelButtons: [
            { likeButtonRenderer: { likeStatus: 'LIKE', target: { videoId: 'rawAtv1' } } },
          ],
        },
      },
    })
    assert.equal(rawTopResult?.item.liked, true)
    assert.equal(rawTopResult?.item.track?.liked, true)
    assert.equal(rawTopResult?.item.track?.likeTargetId, 'rawAtv1')
  })
})
