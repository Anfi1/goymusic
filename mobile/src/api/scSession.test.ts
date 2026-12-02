import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { createScSessionManager, type ScRefreshResponse } from './scSession.ts'

function makeJwt(expSec: number, clientId = 'jwtClientId1234567890'): string {
  const header = Buffer.from(JSON.stringify({ alg: 'RS256', typ: 'JWT' })).toString('base64url')
  const body = Buffer.from(JSON.stringify({ exp: expSec, client_id: clientId })).toString('base64url')
  return `${header}.${body}.sig`
}

describe('createScSessionManager', () => {
  it('coalesces parallel refreshes into single-flight and rotates token once', async () => {
    let nowMs = 1_700_000_000_000
    const expiring = makeJwt(1_700_000_060)
    const rotated = makeJwt(1_700_003_600)
    let storedToken = expiring
    let refreshCalls = 0
    let resolveRefresh!: (r: ScRefreshResponse) => void

    const mgr = createScSessionManager({
      getToken: () => storedToken,
      setToken: t => { storedToken = t },
      getClientId: () => 'fallbackClientId',
      getStatus: async () => ({ token: storedToken, hasRefreshToken: true }),
      setTokens: async () => ({ ok: true, hasRefreshToken: true }),
      refresh: () => {
        refreshCalls += 1
        return new Promise<ScRefreshResponse>(r => { resolveRefresh = r })
      },
      logout: async () => ({ ok: true }),
      now: () => nowMs,
    })

    mgr.onLoggedIn(expiring, true)
    const p1 = mgr.getValidToken()
    const p2 = mgr.getValidToken()
    assert.equal(refreshCalls, 1)

    resolveRefresh({ status: 'ok', token: rotated, hasRefreshToken: true })
    const [t1, t2] = await Promise.all([p1, p2])
    assert.equal(t1, rotated)
    assert.equal(t2, rotated)
    assert.equal(storedToken, rotated)
    assert.deepEqual(mgr.getState(), { hasRefreshToken: true, expired: false })
    mgr.dispose()
  })

  it('re-runs forced refresh if a forced caller joined a non-forced refresh returning stale token', async () => {
    const stale = makeJwt(1_700_003_600)
    const rotated = makeJwt(1_700_007_200)
    let storedToken = stale
    const calls: boolean[] = []
    let releaseFirst!: (r: ScRefreshResponse) => void

    const mgr = createScSessionManager({
      getToken: () => storedToken,
      setToken: t => { storedToken = t },
      getClientId: () => 'cid',
      getStatus: async () => ({ token: storedToken, hasRefreshToken: true }),
      setTokens: async () => ({ ok: true, hasRefreshToken: true }),
      refresh: async opts => {
        calls.push(Boolean(opts.force))
        if (calls.length === 1) {
          return new Promise<ScRefreshResponse>(r => { releaseFirst = r })
        }
        return { status: 'ok', token: rotated, hasRefreshToken: true }
      },
      logout: async () => ({ ok: true }),
      now: () => 1_700_000_000_000,
    })

    mgr.onLoggedIn(stale, true)
    const pNonForced = mgr.refreshToken(stale, { force: false })
    const pForced = mgr.refreshToken(stale, { force: true })

    releaseFirst({ status: 'ok', token: stale, hasRefreshToken: true })
    const [, forcedRes] = await Promise.all([pNonForced, pForced])
    assert.deepEqual(calls, [false, true])
    assert.equal(forcedRes.status, 'ok')
    assert.equal(forcedRes.token, rotated)
    assert.equal(storedToken, rotated)
    mgr.dispose()
  })

  it('ignores in-flight refresh result if disconnect happened mid-flight', async () => {
    const expiring = makeJwt(1_700_000_060)
    const rotated = makeJwt(1_700_003_600)
    let storedToken = expiring
    let resolveRefresh!: (r: ScRefreshResponse) => void

    const mgr = createScSessionManager({
      getToken: () => storedToken,
      setToken: t => { storedToken = t },
      getClientId: () => 'cid',
      getStatus: async () => ({ token: storedToken, hasRefreshToken: true }),
      setTokens: async () => ({ ok: true, hasRefreshToken: true }),
      refresh: () => new Promise<ScRefreshResponse>(r => { resolveRefresh = r }),
      logout: async () => ({ ok: true }),
      now: () => 1_700_000_000_000,
    })

    mgr.onLoggedIn(expiring, true)
    const refreshPromise = mgr.refreshToken(expiring, { force: true })
    storedToken = ''
    await mgr.disconnect()
    resolveRefresh({ status: 'ok', token: rotated, hasRefreshToken: true })

    const res = await refreshPromise
    assert.equal(res.status, 'unauthorized')
    assert.equal(storedToken, '')
    assert.deepEqual(mgr.getState(), { hasRefreshToken: false, expired: false })
    mgr.dispose()
  })

  it('marks session expired once on unauthorized and keeps session alive on transient network errors', async () => {
    let nowMs = 1_700_000_000_000
    const expiring = makeJwt(1_700_000_060)
    let storedToken = expiring
    let expiredToasts = 0
    let mode: 'error' | 'unauthorized' = 'error'

    const mgr = createScSessionManager({
      getToken: () => storedToken,
      setToken: t => { storedToken = t },
      getClientId: () => 'cid',
      getStatus: async () => ({ token: storedToken, hasRefreshToken: true }),
      setTokens: async () => ({ ok: true, hasRefreshToken: true }),
      refresh: async () => (mode === 'error'
        ? { status: 'error', message: 'offline' }
        : { status: 'unauthorized', hasRefreshToken: false }),
      logout: async () => ({ ok: true }),
      onExpired: () => { expiredToasts += 1 },
      now: () => nowMs,
    })

    mgr.onLoggedIn(expiring, true)
    const errRes = await mgr.refreshToken(expiring, { background: true })
    assert.equal(errRes.status, 'error')
    assert.deepEqual(mgr.getState(), { hasRefreshToken: true, expired: false })
    assert.equal(expiredToasts, 0)

    // В пределах cooldown 60с фоновый рефреш не дергает сеть повторно
    const cooled = await mgr.refreshToken(expiring, { background: true })
    assert.equal(cooled.message, 'cooldown')

    mode = 'unauthorized'
    const unauth = await mgr.refreshToken(expiring, { force: true })
    assert.equal(unauth.status, 'unauthorized')
    assert.deepEqual(mgr.getState(), { hasRefreshToken: false, expired: true })
    assert.equal(expiredToasts, 1)

    // Повторный markExpired не спамит тостом
    mgr.markExpired()
    assert.equal(expiredToasts, 1)
    mgr.dispose()
  })

  it('migrates legacy 0.1.2 local token into native storage during syncFromNative', async () => {
    const existing = makeJwt(1_700_005_000)
    const seeded: Array<{ token?: string }> = []
    const mgr = createScSessionManager({
      getToken: () => existing,
      setToken: () => {},
      getClientId: () => 'cid',
      getStatus: async () => ({ token: '', hasRefreshToken: false }),
      setTokens: async opts => {
        seeded.push(opts)
        return { ok: true, hasRefreshToken: false }
      },
      refresh: async () => ({ status: 'no_refresh_token' }),
      logout: async () => ({ ok: true }),
      now: () => 1_700_000_000_000,
    })

    await mgr.syncFromNative()
    assert.equal(seeded.length, 1)
    assert.equal(seeded[0].token, existing)
    assert.deepEqual(mgr.getState(), { hasRefreshToken: false, expired: false })
    mgr.dispose()
  })
})
