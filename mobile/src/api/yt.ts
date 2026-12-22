import { Constants, Innertube, Platform, UniversalCache } from 'youtubei.js'
import { BotGuardClient, getChallenge } from 'bgutils-js/botguard'
import { buildURL, getHeaders } from 'bgutils-js/utils'
import { WebPoMinter } from 'bgutils-js/webpo'
import { AuthBridge } from './auth'
import { nativeFetch } from './http'
import { extractLikeStatusFromNext, resolveBasicPlayerInfo } from './ytStream'
import { t } from '../i18n'
import type { Watchtime } from './watchtime'
import type { Quality } from './quality'

// Запросы уходят нативно, а не из браузера: пусть youtubei.js сам ставит Origin/User-Agent
// (без Origin сервер игнорирует SAPISIDHASH и отвечает как гостю).
Platform.shim.server = true

// Расшифровка n/sig: youtubei.js отдаёт вырезанный из base.js код, исполняем его здесь.
Platform.shim.eval = (data, env) => {
  const args = [env.n, env.sp, env.sig].map(v => JSON.stringify(v ?? '')).join(', ')
  return new Function(`${data.output}\nreturn process(${args})`)()
}

let yt: Promise<Innertube> | null = null
let ytCookie = ''
let guestYt: Promise<Innertube> | null = null

function createInnertube(cookie: string, persistentCache: boolean): Promise<Innertube> {
  return Innertube.create({
    // английский явно: полки, миксы и «1M plays» узнаются по английским названиям (music.ts, wave.ts, utils/popular).
    // Регион (gl) не задаём: YouTube сам берёт его по IP, доступность треков от него всё равно не зависит
    lang: 'en',
    cookie: cookie || undefined,
    fetch: nativeFetch,
    cache: new UniversalCache(persistentCache),
    retrieve_player: true,
  })
}

export function getYT(cookie = ytCookie): Promise<Innertube> {
  if (!yt || cookie !== ytCookie) {
    ytCookie = cookie
    yt = createInnertube(cookie, true)
    yt.catch(() => { yt = null })
  }
  return yt
}

/** Пересоздает клиент со свежими куками WebView и без кэша сессии (если старый visitorData/SAPISID дал 403) */
async function refreshAuthYT(): Promise<Innertube | null> {
  const res = await AuthBridge.getCookies().catch(() => null)
  const freshCookie = res?.loggedIn ? res.cookies : ''
  if (!freshCookie) return null
  ytCookie = freshCookie
  yt = createInnertube(freshCookie, false)
  yt.catch(() => { yt = null })
  return yt
}

/** Чистый гостевой клиент без SAPISIDHASH и кэшированной сессии: резерв при 403 на /player */
function getGuestYT(): Promise<Innertube> {
  if (!guestYt) {
    guestYt = createInnertube('', false)
    guestYt.catch(() => { guestYt = null })
  }
  return guestYt
}

// --- PO-токен: googlevideo без него отдаёт только первые ~800 КБ. Токен привязан к video_id.
const REQUEST_KEY = 'O43z0dpjhgX20SCx4KAo'
let minter: Promise<{ minter: WebPoMinter; expires: number }> | null = null

async function createMinter() {
  const challenge = await getChallenge({ requestKey: REQUEST_KEY, fetchFunction: nativeFetch as typeof fetch })
  const js = challenge.interpreterJavascript?.privateDoNotAccessOrElseSafeScriptWrappedValue
  if (!js) throw new Error('BotGuard: no interpreter')
  new Function(js)()
  const bg = await BotGuardClient.create({ program: challenge.program, globalName: challenge.globalName, globalObject: globalThis })
  const webPoSignalOutput: any[] = []
  const snapshot = await bg.snapshot({ webPoSignalOutput })
  const res = await nativeFetch(buildURL('GenerateIT'), {
    method: 'POST',
    headers: getHeaders(),
    body: JSON.stringify([REQUEST_KEY, snapshot]),
  })
  const [integrityToken, ttl] = await res.json()
  if (typeof integrityToken !== 'string') throw new Error('BotGuard: no integrity token')
  return {
    minter: await WebPoMinter.create({ integrityToken }, webPoSignalOutput),
    expires: Date.now() + ((ttl || 3600) - 300) * 1000,
  }
}

/** Минтер, который проживёт ещё ahead мс; иначе новый */
async function freshMinter(ahead = 0) {
  const m = minter && await minter.catch(() => null)
  if (m && Date.now() + ahead < m.expires) return m
  minter = createMinter()
  minter.catch(() => { minter = null })
  return minter
}

async function mintPoToken(videoId: string): Promise<string> {
  return (await freshMinter()).minter.mintAsWebsafeString(videoId)
}

/** BotGuard заранее, в фоне: его создание (челлендж, VM, GenerateIT) около секунды, и старт трека его бы ждал */
export function warmPoToken() {
  if (navigator.onLine) freshMinter(10 * 60_000).catch(() => {})
}

/** Учёт прослушивания на стороне YouTube: история, watchtime, лайк */
export interface Tracking {
  liked: boolean | null
  markWatched: () => Promise<unknown>
  watchtime?: Watchtime
}

export interface StreamInfo extends Tracking {
  url: string
  /** шкала YouTube: 0 = -7 LUFS */
  loudnessDb: number | null
  expires: number
}

type BasicInfo = Awaited<ReturnType<Innertube['getBasicInfo']>>

/** Опциональный запрос /next ради статуса лайка: 403/сбой/таймаут на /next никогда не должен ломать или тормозить трек */
async function fetchNextLikeStatus(innertube: Innertube, videoId: string): Promise<boolean | null> {
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    const nextPage = await Promise.race([
      innertube.actions.execute('/next', {
        videoId,
        racyCheckOk: true,
        contentCheckOk: true,
        client: 'YTMUSIC',
        parse: true,
      }),
      new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), 1500) }),
    ])
    return extractLikeStatusFromNext(nextPage)
  } catch {
    return null
  } finally {
    clearTimeout(timer)
  }
}

function trackingOf(info: BasicInfo, liked: boolean | null): Tracking {
  return {
    liked,
    // история YouTube: так трек попадает в рекомендации аккаунта
    markWatched: () => info.addToWatchHistory(),
    watchtime: info.page[0].playback_tracking && {
      url: info.page[0].playback_tracking.videostats_watchtime_url,
      cpn: info.cpn,
      clientVersion: Constants.CLIENTS.YTMUSIC.VERSION,
    },
  }
}

const playerDeps = {
  hasAuthCookie: () => ytCookie.length > 0,
  getClient: () => getYT(),
  refreshClient: refreshAuthYT,
  getGuestClient: getGuestYT,
  fetchBasicInfo: (client: Innertube, videoId: string, poToken?: string) =>
    client.getBasicInfo(videoId, { client: 'YTMUSIC', po_token: poToken }),
}

/** Только учёт, без ссылки на поток (PO-токен и расшифровка не нужны): звук идёт из другого источника */
export async function getTracking(videoId: string): Promise<Tracking> {
  const innertube = await getYT()
  const [{ info }, liked] = await Promise.all([
    resolveBasicPlayerInfo(playerDeps, videoId),
    ytCookie ? fetchNextLikeStatus(innertube, videoId) : Promise.resolve(null),
  ])
  return trackingOf(info, liked)
}

export async function getStream(videoId: string, quality: Quality = 'high'): Promise<StreamInfo> {
  const innertube = await getYT()
  const pot = await mintPoToken(videoId)
  // /player обязателен для потока, /next опционален (только лайк): 403 на /next больше не блокирует трек
  const [{ info, client, usedGuest }, liked] = await Promise.all([
    resolveBasicPlayerInfo(playerDeps, videoId, pot),
    ytCookie ? fetchNextLikeStatus(innertube, videoId) : Promise.resolve(null),
  ])
  if (info.playability_status?.status !== 'OK') {
    throw new Error(info.playability_status?.reason || info.playability_status?.status || t('Unplayable'))
  }
  const format = quality === 'low'
    // format: 'any': по умолчанию chooseFormat берёт только mp4, а 139 есть не у каждого трека, и low остался бы на 140
    ? info.chooseFormat({ type: 'audio', quality: 'bestefficiency', format: 'any' })
    : info.chooseFormat({ type: 'audio', quality: 'best' })
  const url = new URL(await format.decipher(client.session.player))
  url.searchParams.set('pot', pot)
  const loudness = (info.player_config as any)?.audio_config?.loudness_db
  return {
    url: url.toString(),
    loudnessDb: typeof loudness === 'number' ? loudness : null,
    // ссылка живёт до expire, берём с запасом 10 минут
    expires: (Number(url.searchParams.get('expire')) * 1000 || Date.now() + 3600_000) - 600_000,
    ...trackingOf(info, usedGuest ? null : liked),
  }
}
