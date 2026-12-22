import test from 'node:test'
import assert from 'node:assert/strict'
import { extractLikeStatusFromNext, isHttp403Error, resolveBasicPlayerInfo } from './ytStream.ts'

test('isHttp403Error detects youtubei.js 403 errors and ignores other errors', () => {
  assert.equal(
    isHttp403Error(new Error('Request to https://www.youtube.com/youtubei/v1/next?prettyPrint=false&alt=json failed with status code 403')),
    true,
  )
  assert.equal(isHttp403Error({ info: { status: 403 } }), true)
  assert.equal(isHttp403Error(new Error('Request failed with status code 404')), false)
  assert.equal(isHttp403Error(new Error('Request timed out after 20000ms')), false)
  assert.equal(isHttp403Error(null), false)
})

test('extractLikeStatusFromNext handles parsed overlays, raw JSON, and missing /next', () => {
  assert.equal(
    extractLikeStatusFromNext({
      player_overlays: { item: () => ({ actions: [{ type: 'LikeButton', like_status: 'LIKE' }] }) },
    }),
    true,
  )
  assert.equal(
    extractLikeStatusFromNext({
      player_overlays: { actions: [{ type: 'LikeButton', like_status: 'INDIFFERENT' }] },
    }),
    false,
  )
  assert.equal(
    extractLikeStatusFromNext({
      playerOverlays: { playerOverlayRenderer: { actions: [{ likeButtonRenderer: { likeStatus: 'LIKE' } }] } },
    }),
    true,
  )
  assert.equal(extractLikeStatusFromNext(null), null)
  assert.equal(extractLikeStatusFromNext({}), null)
})

test('resolveBasicPlayerInfo recovers from 403 via refreshed auth client', async () => {
  const calls: string[] = []
  const result = await resolveBasicPlayerInfo(
    {
      hasAuthCookie: () => true,
      getClient: async () => 'primary',
      refreshClient: async () => 'refreshed',
      getGuestClient: async () => 'guest',
      fetchBasicInfo: async (client) => {
        calls.push(client)
        if (client === 'primary') {
          throw new Error('Request to https://www.youtube.com/youtubei/v1/player failed with status code 403')
        }
        return { ok: true, from: client }
      },
    },
    'dQw4w9WgXcQ',
    'pot-1',
  )
  assert.deepEqual(calls, ['primary', 'refreshed'])
  assert.equal(result.client, 'refreshed')
  assert.equal(result.usedGuest, false)
  assert.deepEqual(result.info, { ok: true, from: 'refreshed' })
})

test('resolveBasicPlayerInfo falls back to guest client if refreshed auth still gets 403', async () => {
  const calls: string[] = []
  const result = await resolveBasicPlayerInfo(
    {
      hasAuthCookie: () => true,
      getClient: async () => 'primary',
      refreshClient: async () => 'refreshed',
      getGuestClient: async () => 'guest',
      fetchBasicInfo: async (client) => {
        calls.push(client)
        if (client !== 'guest') {
          throw new Error('Request failed with status code 403')
        }
        return { ok: true, from: client }
      },
    },
    'dQw4w9WgXcQ',
    'pot-1',
  )
  assert.deepEqual(calls, ['primary', 'refreshed', 'guest'])
  assert.equal(result.client, 'guest')
  assert.equal(result.usedGuest, true)
})

test('resolveBasicPlayerInfo rethrows non-403 errors immediately', async () => {
  let refreshed = false
  let guestUsed = false
  await assert.rejects(
    resolveBasicPlayerInfo(
      {
        hasAuthCookie: () => true,
        getClient: async () => 'primary',
        refreshClient: async () => { refreshed = true; return 'refreshed' },
        getGuestClient: async () => { guestUsed = true; return 'guest' },
        fetchBasicInfo: async () => { throw new Error('Request timed out after 20000ms') },
      },
      'dQw4w9WgXcQ',
    ),
    /timed out/,
  )
  assert.equal(refreshed, false)
  assert.equal(guestUsed, false)
})
