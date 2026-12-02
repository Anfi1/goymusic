import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  SC_PROACTIVE_REFRESH_LEEWAY_SEC,
  extractScJwtClientId,
  getScTokenRefreshDelayMs,
  isScJwtNewer,
  isScTokenExpiringSoon,
  parseScJwt,
} from './scJwt.ts'

function makeJwt(payload: Record<string, unknown>): string {
  const header = Buffer.from(JSON.stringify({ alg: 'RS256', typ: 'JWT' })).toString('base64url')
  const body = Buffer.from(JSON.stringify(payload)).toString('base64url')
  return `${header}.${body}.sig`
}

describe('scJwt', () => {
  it('parses exp and client_id from JWT oauth_token', () => {
    const token = makeJwt({ exp: 1_800_000_000, client_id: 'abc123clientid' })
    assert.deepEqual(parseScJwt(token), { exp: 1_800_000_000, clientId: 'abc123clientid' })
    assert.equal(extractScJwtClientId(token), 'abc123clientid')
  })

  it('returns null / false for legacy non-JWT tokens', () => {
    const legacy = '2-290000-123456789-abcdef012345'
    assert.equal(parseScJwt(legacy), null)
    assert.equal(isScTokenExpiringSoon(legacy), false)
    assert.equal(getScTokenRefreshDelayMs(legacy), null)
    assert.equal(extractScJwtClientId(legacy), '')
  })

  it('detects expiring JWTs within leeway and adds jitter cushion to proactive delay', () => {
    const nowSec = 1_700_000_000
    const nowMs = nowSec * 1000
    const expiring = makeJwt({ exp: nowSec + SC_PROACTIVE_REFRESH_LEEWAY_SEC - 10 })
    const fresh = makeJwt({ exp: nowSec + SC_PROACTIVE_REFRESH_LEEWAY_SEC + 60 })

    assert.equal(isScTokenExpiringSoon(expiring, SC_PROACTIVE_REFRESH_LEEWAY_SEC, nowMs), true)
    assert.equal(getScTokenRefreshDelayMs(expiring, SC_PROACTIVE_REFRESH_LEEWAY_SEC, nowMs), 0)

    assert.equal(isScTokenExpiringSoon(fresh, SC_PROACTIVE_REFRESH_LEEWAY_SEC, nowMs), false)
    assert.equal(getScTokenRefreshDelayMs(fresh, SC_PROACTIVE_REFRESH_LEEWAY_SEC, nowMs), 61_500)
  })

  it('compares JWT freshness by exp', () => {
    const older = makeJwt({ exp: 1_700_000_100 })
    const newer = makeJwt({ exp: 1_700_003_700 })
    assert.equal(isScJwtNewer(newer, older), true)
    assert.equal(isScJwtNewer(older, newer), false)
    assert.equal(isScJwtNewer(newer, '2-legacy'), false)
  })
})
