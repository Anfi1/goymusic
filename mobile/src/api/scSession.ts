import {
  SC_PROACTIVE_REFRESH_LEEWAY_SEC,
  extractScJwtClientId,
  getScTokenRefreshDelayMs,
  isScJwtNewer,
  isScTokenExpiringSoon,
} from '../utils/scJwt.ts'

export const SC_BG_REFRESH_RETRY_COOLDOWN_MS = 60_000
const MAX_TIMEOUT_MS = 2_000_000_000

export interface ScRefreshResponse {
  status: 'ok' | 'unauthorized' | 'no_refresh_token' | 'error'
  token?: string
  hasRefreshToken?: boolean
  message?: string
}

export interface ScSessionSnapshot {
  hasRefreshToken: boolean
  expired: boolean
}

export interface ScSessionDeps {
  getToken: () => string
  setToken: (token: string) => void
  getClientId: () => string
  getStatus: () => Promise<{ token: string; hasRefreshToken: boolean }>
  setTokens: (opts: { token?: string; refreshToken?: string; replaceRefresh?: boolean }) => Promise<{ ok: boolean; hasRefreshToken: boolean }>
  refresh: (opts: { failedToken?: string; clientId?: string; force?: boolean }) => Promise<ScRefreshResponse>
  logout: () => Promise<{ ok: boolean }>
  onExpired?: () => void
  onStateChange?: (state: ScSessionSnapshot) => void
  now?: () => number
}

export interface ScSessionManager {
  getState: () => ScSessionSnapshot
  syncFromNative: () => Promise<void>
  onLoggedIn: (token: string, hasRefreshToken: boolean) => void
  getValidToken: () => Promise<string>
  refreshToken: (failedToken?: string, opts?: { force?: boolean; background?: boolean }) => Promise<ScRefreshResponse>
  onForeground: () => void
  markExpired: () => void
  disconnect: () => Promise<void>
  dispose: () => void
}

/** Контроллер долгих сессий SoundCloud: single-flight refresh, проактивный таймер,
 *  защита от гонок с logout и отслеживание протухшей сессии. */
export function createScSessionManager(deps: ScSessionDeps): ScSessionManager {
  const now = deps.now ?? (() => Date.now())
  let state: ScSessionSnapshot = { hasRefreshToken: false, expired: false }
  let authGeneration = 0
  let inFlight: Promise<ScRefreshResponse> | null = null
  let inFlightForced = false
  let proactiveTimer: ReturnType<typeof setTimeout> | null = null
  let lastBgFailureAt = 0
  let expiredNotified = false

  const emitState = (next: Partial<ScSessionSnapshot>) => {
    const merged: ScSessionSnapshot = {
      hasRefreshToken: next.hasRefreshToken ?? state.hasRefreshToken,
      expired: next.expired ?? state.expired,
    }
    if (merged.hasRefreshToken === state.hasRefreshToken && merged.expired === state.expired) return
    state = merged
    deps.onStateChange?.(state)
  }

  const clearProactiveTimer = () => {
    if (proactiveTimer !== null) {
      clearTimeout(proactiveTimer)
      proactiveTimer = null
    }
  }

  const notifyExpiredOnce = () => {
    if (expiredNotified) return
    expiredNotified = true
    deps.onExpired?.()
  }

  const scheduleProactive = (token: string) => {
    clearProactiveTimer()
    if (!token || !state.hasRefreshToken || state.expired) return
    const delayMs = getScTokenRefreshDelayMs(token, SC_PROACTIVE_REFRESH_LEEWAY_SEC, now())
    if (delayMs === null) return
    const gen = authGeneration
    proactiveTimer = setTimeout(() => {
      proactiveTimer = null
      if (gen !== authGeneration) return
      const current = deps.getToken()
      if (!current || !state.hasRefreshToken || state.expired) return
      void refreshToken(current, { background: true })
    }, Math.min(Math.max(0, delayMs), MAX_TIMEOUT_MS))
  }

  const refreshToken = async (
    failedToken?: string,
    opts?: { force?: boolean; background?: boolean },
  ): Promise<ScRefreshResponse> => {
    const force = Boolean(opts?.force)
    const background = Boolean(opts?.background)

    if (background && !force && lastBgFailureAt > 0 && now() - lastBgFailureAt < SC_BG_REFRESH_RETRY_COOLDOWN_MS) {
      return { status: 'error', message: 'cooldown', hasRefreshToken: state.hasRefreshToken }
    }

    const startGen = authGeneration

    if (inFlight) {
      const joinedNonForced = force && !inFlightForced
      const first = await inFlight
      if (startGen !== authGeneration) return { status: 'unauthorized', hasRefreshToken: false }
      if (joinedNonForced && first.status === 'ok' && failedToken && first.token === failedToken) {
        return refreshToken(failedToken, { force: true })
      }
      return first
    }

    const current = deps.getToken()
    const targetToken = failedToken || current
    const clientId = extractScJwtClientId(targetToken) || deps.getClientId()

    const task = (async (): Promise<ScRefreshResponse> => {
      try {
        const res = await deps.refresh({ failedToken: targetToken || undefined, clientId: clientId || undefined, force })
        if (startGen !== authGeneration) {
          return { status: 'unauthorized', hasRefreshToken: false }
        }

        if (res.status === 'ok' && res.token) {
          if (res.token !== deps.getToken()) {
            deps.setToken(res.token)
          }
          lastBgFailureAt = 0
          expiredNotified = false
          const hasRefresh = res.hasRefreshToken ?? state.hasRefreshToken
          emitState({ hasRefreshToken: hasRefresh, expired: false })
          scheduleProactive(res.token)
          return { ...res, hasRefreshToken: hasRefresh }
        }

        if (res.status === 'unauthorized') {
          lastBgFailureAt = now()
          clearProactiveTimer()
          emitState({ hasRefreshToken: false, expired: true })
          notifyExpiredOnce()
          return { ...res, hasRefreshToken: false }
        }

        if (res.status === 'no_refresh_token') {
          clearProactiveTimer()
          const currentNow = deps.getToken()
          const confirmedExpired = force || isScTokenExpiringSoon(currentNow, 0, now())
          emitState({ hasRefreshToken: false, expired: confirmedExpired })
          if (confirmedExpired) notifyExpiredOnce()
          return { ...res, hasRefreshToken: false }
        }

        // Временная сетевая ошибка / 5xx: не сбрасываем hasRefreshToken и не помечаем сессию протухшей
        lastBgFailureAt = now()
        return { ...res, hasRefreshToken: state.hasRefreshToken }
      } catch (e) {
        lastBgFailureAt = now()
        return {
          status: 'error',
          message: e instanceof Error ? e.message : String(e),
          hasRefreshToken: state.hasRefreshToken,
        }
      } finally {
        inFlight = null
        inFlightForced = false
      }
    })()

    inFlight = task
    inFlightForced = force
    return task
  }

  const syncFromNative = async () => {
    const startGen = authGeneration
    const localToken = deps.getToken()
    try {
      const native = await deps.getStatus()
      if (startGen !== authGeneration) return

      let effectiveToken = localToken
      if (native.token && (!localToken || isScJwtNewer(native.token, localToken))) {
        effectiveToken = native.token
        deps.setToken(native.token)
      } else if (localToken && !native.token) {
        // Миграция пользователей 0.1.2 -> 0.1.3: дублируем существующий токен в нативное хранилище
        await deps.setTokens({ token: localToken }).catch(() => {})
      }

      if (startGen !== authGeneration) return

      const hasRefresh = native.hasRefreshToken
      const expiredWithoutRefresh = Boolean(effectiveToken) && !hasRefresh && isScTokenExpiringSoon(effectiveToken, 0, now())
      emitState({ hasRefreshToken: hasRefresh, expired: expiredWithoutRefresh })

      if (effectiveToken && hasRefresh) {
        if (isScTokenExpiringSoon(effectiveToken, SC_PROACTIVE_REFRESH_LEEWAY_SEC, now())) {
          void refreshToken(effectiveToken, { background: true })
        } else {
          scheduleProactive(effectiveToken)
        }
      } else {
        clearProactiveTimer()
      }
    } catch {
      if (localToken && isScTokenExpiringSoon(localToken, 0, now())) {
        emitState({ hasRefreshToken: false, expired: true })
      }
    }
  }

  const onLoggedIn = (token: string, hasRefreshToken: boolean) => {
    authGeneration += 1
    lastBgFailureAt = 0
    expiredNotified = false
    emitState({ hasRefreshToken, expired: false })
    scheduleProactive(token)
  }

  const getValidToken = async (): Promise<string> => {
    const token = deps.getToken()
    if (!token) return ''
    if (state.expired) return ''
    if (state.hasRefreshToken && isScTokenExpiringSoon(token, SC_PROACTIVE_REFRESH_LEEWAY_SEC, now())) {
      const res = await refreshToken(token)
      if (res.status === 'ok' && res.token) return res.token
      if (res.status === 'unauthorized') return ''
      return deps.getToken()
    }
    return token
  }

  const onForeground = () => {
    const token = deps.getToken()
    if (!token || !state.hasRefreshToken || state.expired) return
    if (isScTokenExpiringSoon(token, SC_PROACTIVE_REFRESH_LEEWAY_SEC, now())) {
      void refreshToken(token, { background: true })
    } else if (proactiveTimer === null) {
      scheduleProactive(token)
    }
  }

  const markExpired = () => {
    clearProactiveTimer()
    emitState({ hasRefreshToken: false, expired: true })
    notifyExpiredOnce()
  }

  const disconnect = async () => {
    authGeneration += 1
    clearProactiveTimer()
    lastBgFailureAt = 0
    expiredNotified = false
    emitState({ hasRefreshToken: false, expired: false })
    await deps.logout().catch(() => {})
  }

  const dispose = () => {
    clearProactiveTimer()
  }

  return {
    getState: () => state,
    syncFromNative,
    onLoggedIn,
    getValidToken,
    refreshToken,
    onForeground,
    markExpired,
    disconnect,
    dispose,
  }
}
