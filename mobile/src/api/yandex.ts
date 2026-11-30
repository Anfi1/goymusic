import { nativeFetch } from './http'
import { persisted } from './persisted'
import { settings } from './settings'
import { t } from '../i18n'
import { LOUDNESS_UNKNOWN } from './overrides'
import type { Quality } from './quality'
import type { StreamInfo } from './yt'
import { knownLoudness, pickVariant, signLink, toYandexTrack, type DownloadInfo } from './yandexTrack'
import type { SpotifySource, SpotifyTrack } from './spotify'

export { isYandexId, toYandexTrack, yandexId } from './yandexTrack'

// Лайки Яндекс Музыки для импорта. Вход по коду устройства, как на десктопе (python/api.py yandex_auth_*):
// пароль вводится на ya.ru/device в браузере, приложению достаётся только токен.
// Ключи приложения Яндекс Музыки, те же, что у библиотеки yandex_music
const CLIENT_ID = '23cabbbdc6cd418abb4b39c32c41195d'
const CLIENT_SECRET = '53bc75238f0c4d08a118e51fe9203300'
const API = 'https://api.music.yandex.net'
const CLIENT = 'YandexMusicAndroid/24023621'
// POST /tracks принимает список id; на тысячах лайков одним запросом сервер может отказать
const CHUNK = 200

export const yandexAccount = persisted<{ token: string; login: string; uid: number }>('gm-yandex', { token: '', login: '', uid: 0 })
const SIGNED_OUT = { token: '', login: '', uid: 0 }

export interface DeviceCode { deviceCode: string; userCode: string; url: string; interval: number }

const FORM = { 'Content-Type': 'application/x-www-form-urlencoded' }
const JSON_BODY = { 'Content-Type': 'application/json' }

async function oauth(path: string, data: Record<string, string>) {
  const res = await nativeFetch(`https://oauth.yandex.ru${path}`, { method: 'POST', headers: FORM, body: new URLSearchParams(data).toString() })
  return res.json()
}

interface Call {
  /** тело формой (POST) */
  form?: Record<string, string>
  /** тело JSON (POST) */
  json?: unknown
  /** токен до сохранения аккаунта (вход) */
  token?: string
  /** без X-Yandex-Music-Client: с ним download-info отдаёт ссылку-заглушку (host api.music.yandex.net), с которой поток даёт 403 */
  plain?: boolean
}

// Accept-Language: сервер локализует по заголовку (названия настроек волны и т.п.), параметр lang= он игнорирует; иначе берётся язык устройства
const authHeaders = (token: string, plain?: boolean) => ({ Authorization: `OAuth ${token}`, 'Accept-Language': settings.get().lang, ...(!plain && { 'X-Yandex-Music-Client': CLIENT }) })

/** Вызов api.music.yandex.net с токеном аккаунта: GET, POST формой или POST JSON. Возвращает result */
export async function yandexApi(path: string, { form, json, token = yandexAccount.get().token, plain }: Call = {}) {
  if (!token) throw new Error(t('Sign in to Yandex Music first'))
  const res = await nativeFetch(API + path, {
    method: form || json !== undefined ? 'POST' : 'GET',
    headers: { ...authHeaders(token, plain), ...(form ? FORM : json !== undefined ? JSON_BODY : {}) },
    body: form ? new URLSearchParams(form).toString() : json !== undefined ? JSON.stringify(json) : undefined,
  })
  // 403 бывает и у отдельного недоступного трека; чужой токен (вставленный с опечаткой) не должен стирать рабочий вход
  if (res.status === 401) {
    if (token !== yandexAccount.get().token) throw new Error(t('Yandex did not accept this token'))
    yandexAccount.set(SIGNED_OUT)
    throw new Error(t('Yandex Music session expired, sign in again'))
  }
  if (!res.ok) throw new Error(`Yandex Music: HTTP ${res.status}`)
  return (await res.json()).result
}

/** Проверяет токен запросом account/status и сохраняет аккаунт */
export async function signInWithToken(token: string) {
  const { account } = await yandexApi('/account/status', { token: token.trim() })
  yandexAccount.set({ token: token.trim(), login: account.displayName || account.login || '', uid: account.uid })
}

/** uid нужен путям вида users/{uid}/...; у записи без uid (вход до этой версии) спрашиваем один раз */
export async function yandexUid(): Promise<number> {
  const acc = yandexAccount.get()
  if (acc.uid) return acc.uid
  const { account } = await yandexApi('/account/status')
  yandexAccount.set({ ...yandexAccount.get(), uid: account.uid })
  return account.uid
}

export async function startYandexLogin(): Promise<DeviceCode> {
  const d = await oauth('/device/code', { client_id: CLIENT_ID, device_id: crypto.randomUUID().replace(/-/g, '').slice(0, 16), device_name: 'GoyMusic' })
  if (!d.device_code) throw new Error(d.error_description || t('Could not reach Yandex'))
  return { deviceCode: d.device_code, userCode: d.user_code, url: d.verification_url, interval: (d.interval || 5) * 1000 }
}

/** Один опрос: true, когда вход подтверждён и токен сохранён; false, пока пользователь не ввёл код */
export async function pollYandexLogin(code: DeviceCode): Promise<boolean> {
  const d = await oauth('/token', { grant_type: 'device_code', code: code.deviceCode, client_id: CLIENT_ID, client_secret: CLIENT_SECRET })
  if (d.error === 'authorization_pending' || d.error === 'slow_down') return false
  if (!d.access_token) throw new Error(d.error_description || d.error || t('Could not reach Yandex'))
  await signInWithToken(d.access_token)
  return true
}

export const signOutYandex = () => yandexAccount.set(SIGNED_OUT)

/** Лайкнутые треки в формате импорта Spotify: дальше общий конвейер сопоставления (spotify.ts) */
export async function fetchYandexLikes(): Promise<{ source: SpotifySource; tracks: SpotifyTrack[] }> {
  const { token, login } = yandexAccount.get()
  if (!token) throw new Error(t('Sign in to Yandex Music first'))
  const uid = await yandexUid()
  const likes: { id: string; albumId?: string }[] = (await yandexApi(`/users/${uid}/likes/tracks`)).library.tracks
  const ids = likes.map(l => (l.albumId ? `${l.id}:${l.albumId}` : l.id))
  const tracks: SpotifyTrack[] = []
  for (let i = 0; i < ids.length; i += CHUNK) {
    const page: any[] = await yandexApi('/tracks', { form: { 'track-ids': ids.slice(i, i + CHUNK).join(',') } })
    tracks.push(...page.map(x => ({
      // version у Яндекса отдельно («Remix», «Acoustic»), у YT Music она в названии
      title: x.version ? `${x.title} (${x.version})` : x.title,
      artists: (x.artists ?? []).map((a: any) => a.name),
      duration: Math.round((x.durationMs ?? 0) / 1000),
    })))
  }
  return { source: { kind: 'likes', id: 'yandex', service: 'Yandex Music', title: t('Yandex Music likes'), subtitle: login, thumbnail: '' }, tracks }
}

/** Ссылка живёт около минуты с момента выдачи: резолвим прямо перед проигрыванием, кэшу плеера даём 45 с */
const LINK_TTL = 45_000

/** Поток трека Яндекса по голому id (без префикса ym:) */
export async function getYandexStream(id: string, quality: Quality = 'high'): Promise<StreamInfo> {
  const [infos, loudnessDb] = await Promise.all([
    yandexApi(`/tracks/${id}/download-info`, { plain: true }) as Promise<DownloadInfo[]>,
    loudnessOf(id).catch(() => LOUDNESS_UNKNOWN),
  ])
  if (!infos.length) throw new Error(t('Yandex Music: no playable stream'))
  const { downloadInfoUrl } = pickVariant(infos, quality)
  const res = await nativeFetch(`${downloadInfoUrl}&format=json`, { headers: authHeaders(yandexAccount.get().token, true) })
  const link = res.ok ? await res.json() : {}
  if (!link.host || !link.path) throw new Error(t('Yandex Music: no playable stream'))
  // liked: null — лайк читается из множества лайков, а снимок в кэше потока успел бы устареть
  return { url: signLink(link), loudnessDb, expires: Date.now() + LINK_TTL, liked: null, markWatched: async () => {} }
}

/** Громкость в шкале приложения: из r128 трека (запрашиваем, если трек пришёл без неё) */
async function loudnessOf(id: string): Promise<number> {
  if (knownLoudness(id) == null) {
    const [raw] = await yandexApi('/tracks', { form: { 'track-ids': id } })
    if (raw) toYandexTrack(raw)
  }
  return knownLoudness(id) ?? LOUDNESS_UNKNOWN
}
