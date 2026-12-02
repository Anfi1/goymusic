import { useSyncExternalStore } from 'react'
import { App as CapApp } from '@capacitor/app'
import { nativeFetch } from './http'
import { LOUDNESS_UNKNOWN } from './overrides'
import { settings, updateSettings } from './settings'
import { ScAuth, isScNativeSupported } from './scAuth'
import { createScSessionManager, type ScSessionSnapshot } from './scSession'
import { isScTokenExpiringSoon } from '../utils/scJwt'
import { t } from '../i18n'
import type { StreamInfo } from './yt'
import type { Track } from '../types'

// SoundCloud через внутренний api-v2, как десктоп: client_id берем из JS-бандлов soundcloud.com.
// Треки SC живут среди обычных под videoId вида "sc:<id>".

const PREFIX = 'sc:'
const API = 'https://api-v2.soundcloud.com'
const CLIENT_KEY = 'gm-sc-client-id'
const DESKTOP_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36'

export const scTrackId = (videoId: string) => (videoId.startsWith(PREFIX) ? videoId.slice(PREFIX.length) : null)

export { isScNativeSupported }

const sessionListeners = new Set<() => void>()
let toastFn: ((message: string) => void) | null = null

const scSession = createScSessionManager({
  getToken: () => settings.get().scToken,
  setToken: token => updateSettings({ scToken: token }),
  getClientId: () => localStorage.getItem(CLIENT_KEY) || '',
  getStatus: () => ScAuth.getStatus(),
  setTokens: opts => ScAuth.setTokens(opts),
  refresh: opts => ScAuth.refresh(opts),
  logout: () => ScAuth.logout(),
  onExpired: () => {
    toastFn?.(t('SoundCloud session expired, sign in again'))
  },
  onStateChange: () => {
    sessionListeners.forEach(fn => fn())
  },
})

export function useScSession(): ScSessionSnapshot {
  return useSyncExternalStore(
    cb => {
      sessionListeners.add(cb)
      return () => sessionListeners.delete(cb)
    },
    () => scSession.getState(),
  )
}

/** Инициализация долгих сессий SoundCloud: сверка с нативным хранилищем, таймер и обновление на resume/focus. */
export function initSoundCloudSession(onToast?: (message: string) => void): () => void {
  toastFn = onToast ?? null
  void scSession.syncFromNative()

  const onFocus = () => scSession.onForeground()
  window.addEventListener('focus', onFocus)
  const resumeSub = CapApp.addListener('resume', onFocus)

  return () => {
    if (toastFn === onToast) toastFn = null
    window.removeEventListener('focus', onFocus)
    void resumeSub.then(s => s.remove()).catch(() => {})
    scSession.dispose()
  }
}

async function scrapeClientId(): Promise<string> {
  // с мобильным User-Agent редирект на m.soundcloud.com, где бандлы другие и client_id не найти
  const html = await (await nativeFetch('https://soundcloud.com/', { headers: { 'User-Agent': DESKTOP_UA } })).text()
  const scripts = [...html.matchAll(/<script[^>]+src="(https:\/\/a-v2\.sndcdn\.com\/assets\/[^"]+\.js)"/g)].map(m => m[1])
  // client_id обычно в последнем бандле
  for (const src of scripts.reverse()) {
    const id = (await (await nativeFetch(src)).text()).match(/client_id\s*[:=]\s*"([a-zA-Z0-9]{20,})"/)?.[1]
    if (id) {
      localStorage.setItem(CLIENT_KEY, id)
      return id
    }
  }
  throw new Error(t('SoundCloud: client_id not found'))
}

async function fetchScJson(url: string, token: string, clientId: string) {
  return nativeFetch(
    `${url}${url.includes('?') ? '&' : '?'}client_id=${clientId}`,
    token ? { headers: { Authorization: `OAuth ${token}` } } : undefined,
  )
}

async function api(
  url: string,
  opts?: { explicitToken?: string; allowRefresh?: boolean; allowAnonymousFallback?: boolean },
): Promise<any> {
  const allowRefresh = opts?.allowRefresh ?? true
  const allowAnon = opts?.allowAnonymousFallback ?? true

  let token = opts?.explicitToken !== undefined
    ? opts.explicitToken
    : allowRefresh
      ? await scSession.getValidToken()
      : settings.get().scToken

  let clientId = localStorage.getItem(CLIENT_KEY) || await scrapeClientId()
  let res = await fetchScJson(url, token, clientId)

  // При 401 с токеном сначала пробуем обновить JWT через ScAuth, не сбрасывая сразу в гостя
  if (res.status === 401 && token && allowRefresh) {
    const refreshed = await scSession.refreshToken(token, { force: true })
    if (refreshed.status === 'ok' && refreshed.token) {
      token = refreshed.token
      res = await fetchScJson(url, token, clientId)
    }
  }

  // Если токен валидный (не протухший JWT), 401/403 мог прийти из-за устаревшего client_id
  if ((res.status === 401 || res.status === 403) && (!token || !isScTokenExpiringSoon(token, 0))) {
    localStorage.removeItem(CLIENT_KEY)
    clientId = await scrapeClientId()
    res = await fetchScJson(url, token, clientId)
  }

  // Последний фолбек для поиска/стримов: протухший токен не должен ломать SoundCloud целиком
  if ((res.status === 401 || res.status === 403) && token && allowAnon) {
    if (res.status === 401 && opts?.explicitToken === undefined) {
      scSession.markExpired()
    }
    res = await fetchScJson(url, '', clientId)
  }

  if (!res.ok) throw new Error(`SoundCloud: HTTP ${res.status}`)
  return res.json()
}

// Порядок форматов: progressive mp3 (прямая ссылка с Range, перемотка и скачивание), потом HLS.
// Нативно WebView HLS не играет, HLS идет через hls.js (player.ts). Шифрованные *-encrypted-hls пропускаем.
const rank = (x: any) =>
  x.format.protocol === 'progressive' ? 0 : x.format.protocol !== 'hls' ? -1 : x.preset.startsWith('mp3') ? 1 : 2

// BLOCK: недоступно в регионе. SNIP (без Go+ только 30-секундное превью) показываем с пометкой Preview.
// Треки с *-encrypted-hls (мейджор-лейблы, DRM) не играют: открытые mp3-транскодинги у них отдают 404
const playable = (t: any) => t.streamable && t.policy !== 'BLOCK'
  && !t.media?.transcodings?.some((x: any) => x.format.protocol.includes('encrypted'))
  && t.media?.transcodings?.some((x: any) => rank(x) >= 0)

// полный транскодинг раньше превью, дальше по формату
const score = (x: any) => rank(x) + (x.snipped ? 3 : 0)

const toTrack = (t: any): Track => ({
  videoId: PREFIX + t.id,
  title: t.title ?? '',
  artist: t.publisher_metadata?.artist || t.user?.username || '',
  thumbnail: (t.artwork_url || t.user?.avatar_url || '').replace('-large.', '-t500x500.'),
  // у превью duration уже длина отрывка (30 с), полная лежит в full_duration
  duration: Math.round((t.duration ?? 0) / 1000),
  ...(!t.media?.transcodings?.some((x: any) => !x.snipped) && { preview: true }),
})

export async function searchSoundCloud(query: string): Promise<Track[]> {
  const res = await api(`${API}/search/tracks?q=${encodeURIComponent(query)}&limit=30`)
  return (res.collection ?? []).filter(playable).map(toTrack)
}

export async function getScStream(id: string): Promise<StreamInfo> {
  const t = await api(`${API}/tracks/${id}`)
  const candidates = (t.media?.transcodings ?? [])
    .filter((x: any) => rank(x) >= 0)
    .sort((a: any, b: any) => score(a) - score(b))
  // транскодинг из списка может не отрезолвиться (404): идем дальше по списку
  for (const x of candidates) {
    const url = await api(`${x.url}?track_authorization=${t.track_authorization}`).then(r => r.url as string | undefined, () => undefined)
    if (url) return {
      url,
      // громкости у SC нет: считаем трек типично громким мастером, это ослабление ~0.5 как у YouTube.
      // Ориентир живет в overrides.LOUDNESS_UNKNOWN; импорт создает цикл с overrides (тот тянет getScStream),
      // но безопасный: константа читается только здесь, во время вызова
      loudnessDb: LOUDNESS_UNKNOWN,
      // подписанная progressive-ссылка живет ~3.5 минуты, перерезолв дешевый
      expires: Date.now() + 120_000,
      liked: null,
      markWatched: async () => {},
    }
  }
  throw new Error(t('SoundCloud: no playable stream'))
}

/** Проверка oauth_token через /me: имя аккаунта, на неверном токене ошибка */
export async function scAccountName(token: string): Promise<string> {
  const me = await api(`${API}/me`, { explicitToken: token, allowRefresh: false, allowAnonymousFallback: false })
  return me.username || me.permalink || ''
}

/** Нативный вход в SoundCloud через WebView: захватывает oauth_token и HttpOnly oauth_refresh_token */
export async function scLoginViaWebView(): Promise<{ ok: boolean; cancelled?: boolean; user?: string; hasRefreshToken?: boolean }> {
  const res = await ScAuth.login()
  if (!res.ok || !res.token) return { ok: false, cancelled: true }
  const user = await scAccountName(res.token)
  updateSettings({ scToken: res.token, scUser: user })
  scSession.onLoggedIn(res.token, res.hasRefreshToken)
  return { ok: true, user, hasRefreshToken: res.hasRefreshToken }
}

/** Ручное подключение по oauth_token и опциональному oauth_refresh_token (как на ПК).
 *  Если oauth_token уже протух, но передан refresh_token, пробуем сразу обновить токен через ScAuth. */
export async function scConnect(token: string, refreshToken?: string): Promise<{ user: string; hasRefreshToken: boolean }> {
  let activeToken = token.trim()
  const cleanRefresh = refreshToken?.trim() || ''
  if (!activeToken) throw new Error(t('SoundCloud did not accept this token'))

  let user: string
  let hasRefreshToken = Boolean(cleanRefresh)

  try {
    user = await scAccountName(activeToken)
    if (isScNativeSupported()) {
      const saved = await ScAuth.setTokens({ token: activeToken, refreshToken: cleanRefresh || undefined, replaceRefresh: true })
      hasRefreshToken = saved.hasRefreshToken
    }
  } catch (err) {
    if (!cleanRefresh || !isScNativeSupported()) throw err
    const hadPriorToken = Boolean(settings.get().scToken)
    await ScAuth.setTokens({ token: activeToken, refreshToken: cleanRefresh, replaceRefresh: true })
    const refreshed = await ScAuth.refresh({
      failedToken: activeToken,
      clientId: localStorage.getItem(CLIENT_KEY) || undefined,
      force: true,
    })
    if (refreshed.status !== 'ok' || !refreshed.token) {
      if (!hadPriorToken) await ScAuth.logout().catch(() => {})
      throw err
    }
    activeToken = refreshed.token
    hasRefreshToken = Boolean(refreshed.hasRefreshToken)
    user = await scAccountName(activeToken)
  }

  updateSettings({ scToken: activeToken, scUser: user })
  scSession.onLoggedIn(activeToken, hasRefreshToken)
  return { user, hasRefreshToken }
}

/** Выход из SoundCloud: очищает токены в настройках, SharedPreferences и SC-куках (не трогая Google) */
export async function scDisconnect(): Promise<void> {
  await scSession.disconnect()
  updateSettings({ scToken: '', scUser: '' })
}
