import { registerPlugin } from '@capacitor/core'

export interface CookieResult {
  cookies: string
  loggedIn: boolean
}

interface AuthBridgePlugin {
  loginWithGoogle(): Promise<CookieResult>
  getCookies(): Promise<CookieResult>
  importCookieFile(): Promise<CookieResult>
  logout(): Promise<CookieResult>
}

export const AuthBridge = registerPlugin<AuthBridgePlugin>('AuthBridge')
