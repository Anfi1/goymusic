import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  channelIdFromUploads,
  extractInitialData,
  fetchChannelUploadsCollection,
  fetchChannelUploadsPage,
  fetchChannelUploadsQueue,
  fetchPublicVideoMetadata,
  fetchYouTubeChannelProfile,
  findChannelInWebSearch,
  inspectChannelTabs,
  isChannelId,
  isChannelPage,
  isCreatorChannelHeader,
  isUploadsPlaylistId,
  parseWebChannelMetadata,
  parseWebUploadsResponse,
  parseYouTubeAuthorUrl,
  resolveChannelByName,
  resolveChannelUrl,
  resolveUploaderChannelId,
  selectResolvedArtistId,
  uploadsBrowseIdOf,
  type FetchLike,
  type YtActionsClient,
} from './ytChannel.ts'

const CID = 'UCAK23Cyt9iPX-LF2-xd1gcQ'
const PID = 'UUAK23Cyt9iPX-LF2-xd1gcQ'
const VLPID = 'VLUUAK23Cyt9iPX-LF2-xd1gcQ'
const VID = 'c5D1bTJ1cig'
const OWNER = 'скучна'

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

function htmlResponse(html: string, status = 200): Response {
  return new Response(html, {
    status,
    headers: { 'content-type': 'text/html; charset=utf-8' },
  })
}

describe('ID helpers and creator header detection', () => {
  it('validates YouTube channel and uploads playlist IDs', () => {
    assert.equal(isChannelId(CID), true)
    assert.equal(isChannelId('UCshort'), false)
    assert.equal(isChannelId('ym:12345'), false)
    assert.equal(isUploadsPlaylistId(PID), true)
    assert.equal(isUploadsPlaylistId(VLPID), true)
    assert.equal(isUploadsPlaylistId('VLPL12345'), false)
    assert.equal(uploadsBrowseIdOf(CID), VLPID)
    assert.equal(channelIdFromUploads(VLPID), CID)
  })

  it('selects only creator visual headers and never official immersive artist headers', () => {
    assert.equal(isCreatorChannelHeader({ musicVisualHeaderRenderer: {} }), true)
    assert.equal(isCreatorChannelHeader({ musicImmersiveHeaderRenderer: {} }), false)
    assert.equal(
      isCreatorChannelHeader({ musicVisualHeaderRenderer: {}, musicImmersiveHeaderRenderer: {} }),
      false,
    )
    assert.equal(isCreatorChannelHeader({}), false)
    assert.equal(isCreatorChannelHeader(null), false)
  })
})

describe('oEmbed, handle URL parsing, and ytInitialData extraction', () => {
  it('parses direct /channel/UC..., /@handle, /c/ and /user/ YouTube URLs safely', () => {
    assert.deepEqual(parseYouTubeAuthorUrl(`https://www.youtube.com/channel/${CID}`), { channelId: CID })
    assert.deepEqual(parseYouTubeAuthorUrl('https://www.youtube.com/@skuchnamne/'), { handlePath: '/@skuchnamne' })
    assert.deepEqual(parseYouTubeAuthorUrl('https://youtube.com/c/SomeCreator'), { handlePath: '/c/SomeCreator' })
    assert.deepEqual(parseYouTubeAuthorUrl('https://www.youtube.com/user/olduser'), { handlePath: '/user/olduser' })
    assert.deepEqual(parseYouTubeAuthorUrl('https://evil.example.com/@skuchnamne'), {})
    assert.deepEqual(parseYouTubeAuthorUrl('https://www.youtube.com/watch?v=abc'), {})
  })

  it('extracts balanced ytInitialData JSON from HTML with strings containing braces', () => {
    const payload = {
      metadata: {
        channelMetadataRenderer: {
          externalId: CID,
          title: OWNER,
          description: 'Bio with {braces} and "quotes"',
        },
      },
    }
    const html = `<html><script>var ytInitialData = ${JSON.stringify(payload)}; var other = {};</script></html>`
    assert.deepEqual(extractInitialData(html), payload)
  })

  it('resolves oEmbed @handle via yt.resolveURL without scraping HTML', async () => {
    const requested: string[] = []
    const fetchFn: FetchLike = async (url) => {
      requested.push(url)
      return jsonResponse({
        title: 'MORGENSHTERN - НОВЫЙ КОНТРАКТ',
        author_name: OWNER,
        author_url: 'https://www.youtube.com/@skuchnamne',
      })
    }
    const yt: YtActionsClient = {
      actions: { execute: async () => ({ data: {} }) },
      resolveURL: async (url) => {
        assert.equal(url, 'https://www.youtube.com/@skuchnamne')
        return { payload: { browseId: CID } }
      },
    }
    const meta = await fetchPublicVideoMetadata(VID, yt, fetchFn)
    assert.deepEqual(meta, {
      title: 'MORGENSHTERN - НОВЫЙ КОНТРАКТ',
      author: OWNER,
      channelId: CID,
    })
    assert.equal(requested.length, 1)
  })

  it('falls back to public handle HTML when resolveURL fails', async () => {
    const requested: string[] = []
    const fetchFn: FetchLike = async (url) => {
      requested.push(url)
      if (url.includes('/oembed')) {
        return jsonResponse({
          title: 'Cover',
          author_name: OWNER,
          author_url: 'https://www.youtube.com/@skuchnamne',
        })
      }
      return htmlResponse(
        `var ytInitialData = ${JSON.stringify({
          metadata: { channelMetadataRenderer: { externalId: CID, title: OWNER } },
        })};`,
      )
    }
    const yt: YtActionsClient = {
      actions: { execute: async () => ({ data: {} }) },
      resolveURL: async () => { throw new Error('resolveURL unavailable') },
    }
    const meta = await fetchPublicVideoMetadata(VID, yt, fetchFn)
    assert.equal(meta?.channelId, CID)
    assert.equal(meta?.author, OWNER)
    assert.equal(requested[1], 'https://www.youtube.com/@skuchnamne')
  })

  it('returns channelId directly for /channel/UC... URLs without extra calls', async () => {
    let called = false
    const fetchFn: FetchLike = async () => {
      called = true
      return htmlResponse('')
    }
    const id = await resolveChannelUrl(`https://www.youtube.com/channel/${CID}`, undefined, fetchFn)
    assert.equal(id, CID)
    assert.equal(called, false)
  })
})

describe('Uploader channel ID resolution and attribution rules', () => {
  it('resolves uploader UC... from YTMUSIC /player for UGC uploads without artistId', async () => {
    const yt: YtActionsClient = {
      actions: {
        execute: async (endpoint, args) => {
          assert.equal(endpoint, '/player')
          assert.equal(args.videoId, VID)
          return {
            data: {
              videoDetails: {
                videoId: VID,
                title: 'MORGENSHTERN - НОВЫЙ КОНТРАКТ',
                author: OWNER,
                channelId: CID,
                musicVideoType: 'MUSIC_VIDEO_TYPE_UGC',
              },
            },
          }
        },
      },
    }
    const resolved = await resolveUploaderChannelId(OWNER, VID, {
      yt,
      getPanelTrack: async () => null,
      fetchFn: async () => { throw new Error('should not call oEmbed when /player succeeds') },
    })
    assert.equal(resolved, CID)
  })

  it('falls back to oEmbed + resolveURL when /player returns LOGIN_REQUIRED without videoDetails', async () => {
    const yt: YtActionsClient = {
      actions: {
        execute: async () => ({ data: { playabilityStatus: { status: 'LOGIN_REQUIRED' } } }),
      },
      resolveURL: async () => ({ payload: { browseId: CID } }),
    }
    const fetchFn: FetchLike = async () =>
      jsonResponse({
        title: 'Share',
        author_name: OWNER,
        author_url: 'https://www.youtube.com/@skuchnamne',
      })
    const resolved = await resolveUploaderChannelId(OWNER, VID, {
      yt,
      getPanelTrack: async () => null,
      fetchFn,
    })
    assert.equal(resolved, CID)
  })

  it('never replaces an unlinked official artist with a mismatched record label channel', () => {
    const id = selectResolvedArtistId(
      'Artist A',
      [{ name: 'Artist A' }, { name: 'Artist B', id: 'UCBBBBBBBBBBBBBBBBBBBBBB' }],
      { author: 'Record Label', channelId: CID, videoType: 'MUSIC_VIDEO_TYPE_ATV' },
    )
    assert.equal(id, null)
  })

  it('matches Topic channel suffix and prefers linked /next panel artists', () => {
    assert.equal(
      selectResolvedArtistId('Artist A', [{ name: 'Artist A', id: CID }], null),
      CID,
    )
    assert.equal(
      selectResolvedArtistId('Artist A', [{ name: 'Artist A' }], { author: 'Artist A - Topic', channelId: CID }),
      CID,
    )
  })

  it('resolves exact channel name or @handle via WEB channel search', async () => {
    const webSearchPayload = {
      contents: {
        twoColumnSearchResultsRenderer: {
          primaryContents: {
            sectionListRenderer: {
              contents: [
                {
                  itemSectionRenderer: {
                    contents: [
                      {
                        channelRenderer: {
                          channelId: 'UCBHZWFFc4iEcHwDA8mio82w',
                          title: { simpleText: 'Скучный Канал' },
                        },
                      },
                      {
                        channelRenderer: {
                          channelId: CID,
                          title: { simpleText: OWNER },
                          subscriberCountText: { simpleText: '@skuchnamne' },
                          navigationEndpoint: { browseEndpoint: { canonicalBaseUrl: '/@skuchnamne' } },
                        },
                      },
                    ],
                  },
                },
              ],
            },
          },
        },
      },
    }
    assert.equal(findChannelInWebSearch(webSearchPayload, OWNER), CID)
    assert.equal(findChannelInWebSearch(webSearchPayload, '@skuchnamne'), CID)
    assert.equal(findChannelInWebSearch(webSearchPayload, 'unknown'), null)

    const yt: YtActionsClient = {
      actions: {
        execute: async (endpoint, args) => {
          assert.equal(endpoint, '/search')
          assert.equal(args.client, 'WEB')
          return { data: webSearchPayload }
        },
      },
    }
    assert.equal(await resolveChannelByName(OWNER, yt), CID)
  })
})

describe('WEB channel metadata and uploads parsing', () => {
  it('parses WEB pageHeaderRenderer + channelMetadataRenderer + YTMUSIC visualHeader subscribe state', () => {
    const webData = {
      metadata: {
        channelMetadataRenderer: {
          externalId: CID,
          title: OWNER,
          description: 'Real channel bio',
          avatar: { thumbnails: [{ url: 'https://yt3.googleusercontent.com/avatar=s176-c-k-no', width: 176 }] },
        },
      },
      header: {
        pageHeaderRenderer: {
          content: {
            pageHeaderViewModel: {
              metadata: {
                contentMetadataViewModel: {
                  metadataRows: [
                    { metadataParts: [{ text: { content: '@skuchnamne' } }] },
                    { metadataParts: [{ text: { content: '833 subscribers' } }, { text: { content: '13 videos' } }] },
                  ],
                },
              },
            },
          },
        },
      },
      contents: {
        twoColumnBrowseResultsRenderer: {
          tabs: [
            { tabRenderer: { title: 'Home', endpoint: { commandMetadata: { webCommandMetadata: { url: '/@skuchnamne/featured' } } } } },
            {
              tabRenderer: {
                title: 'Videos',
                endpoint: {
                  commandMetadata: { webCommandMetadata: { url: '/@skuchnamne/videos' } },
                  browseEndpoint: { params: 'EgZ2aWRlb3PyBgQKAjoA' },
                },
              },
            },
          ],
        },
      },
    }
    const visualHeader = {
      subscriptionButton: {
        subscribeButtonRenderer: {
          channelId: CID,
          subscribed: true,
          shortSubscriberCountText: { runs: [{ text: '833' }] },
          longSubscriberCountText: { runs: [{ text: '833 subscribers' }] },
        },
      },
    }

    const parsed = parseWebChannelMetadata(webData, CID, visualHeader)
    assert.equal(parsed.name, OWNER)
    assert.equal(parsed.description, 'Real channel bio')
    assert.equal(parsed.thumbnail, 'https://yt3.googleusercontent.com/avatar=s900-c-k-no')
    assert.equal(parsed.subscribers, '833 subscribers')
    assert.deepEqual(parsed.subscription, { channelId: CID, subscribed: true, count: '833' })
    assert.equal(parsed.hasUploads, true)
    assert.equal(parsed.videosTabParams, 'EgZ2aWRlb3PyBgQKAjoA')
  })

  it('skips nonexistent uploads when channel has only playlists tab and fetches when videos tab exists', async () => {
    const tab = (suffix: string) => ({
      tabRenderer: { endpoint: { commandMetadata: { webCommandMetadata: { url: `/@skuchnamne/${suffix}` } } } },
    })
    const tabs = [tab('playlists')]
    const webChannelData = {
      metadata: {
        channelMetadataRenderer: {
          externalId: CID,
          title: OWNER,
          description: 'Bio',
          avatar: { thumbnails: [{ url: 'https://example.test/photo.jpg' }] },
        },
      },
      contents: { twoColumnBrowseResultsRenderer: { tabs } },
    }
    assert.deepEqual(inspectChannelTabs(webChannelData), { hasUploads: false, videosTabParams: undefined })

    const browseCalls: string[] = []
    const yt: YtActionsClient = {
      actions: {
        execute: async (_ep, args) => {
          browseCalls.push(args.browseId)
          if (args.browseId === CID) return { data: webChannelData }
          return {
            data: {
              header: {
                playlistHeaderRenderer: {
                  playlistId: PID,
                  ownerText: { runs: [{ text: OWNER, navigationEndpoint: { browseEndpoint: { browseId: CID } } }] },
                },
              },
              contents: {
                twoColumnBrowseResultsRenderer: {
                  tabs: [
                    {
                      tabRenderer: {
                        content: {
                          sectionListRenderer: {
                            contents: [
                              {
                                itemSectionRenderer: {
                                  contents: [
                                    {
                                      playlistVideoRenderer: {
                                        videoId: VID,
                                        title: { simpleText: 'Uploaded video' },
                                        lengthText: { simpleText: '3:13' },
                                        thumbnail: { thumbnails: [{ url: 'https://example.test/thumb.jpg' }] },
                                      },
                                    },
                                  ],
                                },
                              },
                            ],
                          },
                        },
                      },
                    },
                  ],
                },
              },
            },
          }
        },
      },
    }

    const emptyProfile = await fetchYouTubeChannelProfile(yt, CID)
    assert.deepEqual(browseCalls, [CID])
    assert.equal(isChannelPage(emptyProfile), true)
    assert.equal(emptyProfile.topSongs.length, 0)
    assert.equal(emptyProfile.songs, undefined)

    tabs.push(tab('videos'))
    const filledProfile = await fetchYouTubeChannelProfile(yt, CID)
    assert.deepEqual(browseCalls, [CID, CID, VLPID])
    assert.equal(isChannelPage(filledProfile), true)
    assert.equal(filledProfile.topSongs.length, 1)
    assert.equal(filledProfile.topSongs[0].track?.videoId, VID)
    assert.equal(filledProfile.topSongs[0].track?.duration, 193)
  })

  it('parses lockupViewModel, skips unavailable items, and pages via WEB continuation', async () => {
    const playableRow = {
      lockupViewModel: {
        contentType: 'LOCKUP_CONTENT_TYPE_VIDEO',
        contentId: VID,
        metadata: { lockupMetadataViewModel: { title: { content: 'Shared upload' } } },
        rendererContext: { commandContext: { onTap: { innertubeCommand: { watchEndpoint: { videoId: VID } } } } },
        contentImage: {
          thumbnailViewModel: {
            image: { sources: [{ url: 'https://example.test/poster.jpg', width: 480 }] },
            overlays: [
              { thumbnailBottomOverlayViewModel: { badges: [{ thumbnailBadgeViewModel: { text: '3:13' } }] } },
            ],
          },
        },
      },
    }
    const unavailableRow = {
      lockupViewModel: {
        contentType: 'LOCKUP_CONTENT_TYPE_VIDEO',
        contentId: '1AYjUoy7dGw',
        metadata: { lockupMetadataViewModel: { title: { content: 'Deleted upload' } } },
      },
    }
    const continuationRow = {
      continuationItemViewModel: {
        continuationCommand: { innertubeCommand: { continuationCommand: { token: 'next-token' } } },
      },
    }

    const page1Data = {
      header: {
        playlistHeaderRenderer: {
          playlistId: PID,
          numVideosText: { runs: [{ text: '2 videos' }] },
          ownerText: { runs: [{ text: OWNER, navigationEndpoint: { browseEndpoint: { browseId: CID } } }] },
        },
      },
      contents: {
        twoColumnBrowseResultsRenderer: {
          tabs: [
            {
              tabRenderer: {
                content: {
                  sectionListRenderer: {
                    contents: [{ itemSectionRenderer: { contents: [playableRow, unavailableRow, continuationRow] } }],
                  },
                },
              },
            },
          ],
        },
      },
    }
    const page2Data = {
      onResponseReceivedActions: [
        {
          appendContinuationItemsAction: {
            continuationItems: [
              {
                playlistVideoRenderer: {
                  videoId: '1AYjUoy7dGw',
                  title: { simpleText: 'Next upload' },
                  lengthText: { simpleText: '2:05' },
                  thumbnail: { thumbnails: [{ url: 'https://example.test/p2.jpg' }] },
                },
              },
              {
                playlistVideoRenderer: {
                  videoId: '2BYjUoy7dGw',
                  title: { simpleText: 'Unplayable' },
                  isPlayable: false,
                },
              },
            ],
          },
        },
      ],
    }

    const parsed1 = parseWebUploadsResponse(page1Data, VLPID)
    assert.equal(parsed1.tracks.length, 1)
    assert.equal(parsed1.tracks[0].videoId, VID)
    assert.equal(parsed1.tracks[0].duration, 193)
    assert.equal(parsed1.continuation, 'next-token')

    const calls: Record<string, any>[] = []
    const yt: YtActionsClient = {
      actions: {
        execute: async (_ep, args) => {
          calls.push(args)
          return { data: args.continuation ? page2Data : page1Data }
        },
      },
    }

    const { page } = await fetchChannelUploadsPage(yt, VLPID)
    assert.equal(page.items.length, 1)
    assert.equal(typeof page.next, 'function')

    const nextPage = await page.next!()
    assert.equal(calls[1].continuation, 'next-token')
    assert.equal(calls[1].client, 'WEB')
    assert.equal(nextPage.items.length, 1)
    assert.equal(nextPage.items[0].videoId, '1AYjUoy7dGw')
    assert.equal(nextPage.items[0].artist, OWNER)
    assert.equal(nextPage.items[0].artistId, CID)
    assert.equal(nextPage.next, undefined)

    const collection = await fetchChannelUploadsCollection(yt, VLPID)
    assert.equal(collection.title, 'Videos')
    assert.equal(collection.subtitle, OWNER)
    assert.deepEqual(collection.artists, [{ name: OWNER, id: CID }])
    assert.equal(collection.meta, '2 videos')

    const queue = await fetchChannelUploadsQueue(yt, VLPID, true)
    assert.equal(queue.items[0].videoId, VID)
  })

  it('falls back to WEB channel Videos tab when VLUU playlist returns empty', async () => {
    const yt: YtActionsClient = {
      actions: {
        execute: async (_ep, args) => {
          if (args.browseId === VLPID) {
            return { data: { contents: { twoColumnBrowseResultsRenderer: { tabs: [{ tabRenderer: { content: { sectionListRenderer: { contents: [] } } } }] } } } }
          }
          assert.equal(args.browseId, CID)
          assert.equal(args.params, 'videos-tab-params')
          return {
            data: {
              contents: {
                twoColumnBrowseResultsRenderer: {
                  tabs: [
                    {
                      tabRenderer: {
                        selected: true,
                        content: {
                          richGridRenderer: {
                            contents: [
                              {
                                richItemRenderer: {
                                  content: {
                                    videoRenderer: {
                                      videoId: VID,
                                      title: { runs: [{ text: 'From videos tab' }] },
                                      lengthText: { simpleText: '1:45' },
                                      thumbnail: { thumbnails: [{ url: 'https://example.test/v.jpg' }] },
                                    },
                                  },
                                },
                              },
                            ],
                          },
                        },
                      },
                    },
                  ],
                },
              },
            },
          }
        },
      },
    }

    const { page } = await fetchChannelUploadsPage(yt, VLPID, {
      ownerName: OWNER,
      videosTabParams: 'videos-tab-params',
    })
    assert.equal(page.items.length, 1)
    assert.equal(page.items[0].videoId, VID)
    assert.equal(page.items[0].title, 'From videos tab')
    assert.equal(page.items[0].duration, 105)
  })

  it('filters out Shorts from upload lists and ignores Shorts-only channel tabs', () => {
    const shortsOnlyData = {
      metadata: { channelMetadataRenderer: { externalId: CID, title: OWNER } },
      contents: {
        twoColumnBrowseResultsRenderer: {
          tabs: [
            { tabRenderer: { title: 'Home', endpoint: { commandMetadata: { webCommandMetadata: { url: '/@skuchnamne/featured' } } } } },
            { tabRenderer: { title: 'Shorts', endpoint: { commandMetadata: { webCommandMetadata: { url: '/@skuchnamne/shorts' } } } } },
          ],
        },
      },
    }
    const meta = parseWebChannelMetadata(shortsOnlyData, CID)
    assert.equal(meta.hasUploads, false)

    const mixedUploads = {
      contents: {
        twoColumnBrowseResultsRenderer: {
          tabs: [
            {
              tabRenderer: {
                content: {
                  sectionListRenderer: {
                    contents: [
                      {
                        itemSectionRenderer: {
                          contents: [
                            {
                              playlistVideoListRenderer: {
                                contents: [
                                  {
                                    playlistVideoRenderer: {
                                      videoId: 'short111111',
                                      title: { runs: [{ text: 'Some Short' }] },
                                      thumbnailOverlays: [{ thumbnailOverlayTimeStatusRenderer: { style: 'SHORTS' } }],
                                    },
                                  },
                                  {
                                    playlistVideoRenderer: {
                                      videoId: 'short222222',
                                      title: { runs: [{ text: 'Reel Short' }] },
                                      navigationEndpoint: { reelWatchEndpoint: { videoId: 'short222222' } },
                                    },
                                  },
                                  {
                                    playlistVideoRenderer: {
                                      videoId: VID,
                                      title: { runs: [{ text: 'Regular Video' }] },
                                      lengthText: { simpleText: '2:10' },
                                    },
                                  },
                                ],
                              },
                            },
                          ],
                        },
                      },
                    ],
                  },
                },
              },
            },
          ],
        },
      },
    }
    const parsed = parseWebUploadsResponse(mixedUploads, VLPID, OWNER)
    assert.deepEqual(parsed.tracks.map(t => t.videoId), [VID])
  })
})
