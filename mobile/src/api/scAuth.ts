import { Capacitor, registerPlugin } from '@capacitor/core'

export interface ScAuthLoginResult {
  ok: boolean
  token: string
  hasRefreshToken: boolean
}

export interface ScAuthStatusResult {
  token: string
  hasRefreshToken: boolean
}

export interface ScAuthSetTokensResult {
  ok: boolean
  token?: string
  hasRefreshToken: boolean
}

export interface ScAuthRefreshResult {
  status: 'ok' | 'unauthorized' | 'no_refresh_token' | 'error'
  token?: string
  hasRefreshToken?: boolean
  message?: string
}

export interface ScAuthBridge {
  login(): Promise<ScAuthLoginResult>
  getStatus(): Promise<ScAuthStatusResult>
  setTokens(opts: { token?: string; refreshToken?: string; replaceRefresh?: boolean }): Promise<ScAuthSetTokensResult>
  refresh(opts?: { failedToken?: string; clientId?: string; force?: boolean }): Promise<ScAuthRefreshResult>
  logout(): Promise<{ ok: boolean }>
}

const NativeScAuth = registerPlugin<ScAuthBridge>('ScAuth')

export const isScNativeSupported = () => Capacitor.isNativePlatform()

export const ScAuth: ScAuthBridge = {
  async login() {
    if (!isScNativeSupported()) return { ok: false, token: '', hasRefreshToken: false }
    return NativeScAuth.login()
  },
  async getStatus() {
    if (!isScNativeSupported()) return { token: '', hasRefreshToken: false }
    return NativeScAuth.getStatus()
  },
  async setTokens(opts) {
    if (!isScNativeSupported()) return { ok: false, hasRefreshToken: false }
    return NativeScAuth.setTokens(opts)
  },
  async refresh(opts) {
    if (!isScNativeSupported()) return { status: 'no_refresh_token', hasRefreshToken: false }
    return NativeScAuth.refresh(opts ?? {})
  },
  async logout() {
    if (!isScNativeSupported()) return { ok: true }
    return NativeScAuth.logout()
  },
}
