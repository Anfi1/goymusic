import { Constants, Innertube, Platform, UniversalCache } from 'youtubei.js'
import { BotGuardClient, getChallenge } from 'bgutils-js/botguard'
import { buildURL, getHeaders } from 'bgutils-js/utils'
import { WebPoMinter } from 'bgutils-js/webpo'
import { nativeFetch } from './http'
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

export function getYT(cookie = ytCookie): Promise<Innertube> {
  if (!yt || cookie !== ytCookie) {
    ytCookie = cookie
    yt = Innertube.create({
      // английский явно: полки, миксы и «1M plays» узнаются по английским названиям (music.ts, wave.ts, utils/popular).
      // Регион (gl) не задаём: YouTube сам берёт его по IP, доступность треков от него всё равно не зависит
      lang: 'en',
      cookie: cookie || undefined,
      fetch: nativeFetch,
      cache: new UniversalCache(true),
      retrieve_player: true,
    })
    yt.catch(() => { yt = null })
  }
  return yt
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

type MusicInfo = Awaited<ReturnType<Innertube['music']['getInfo']>>

function trackingOf(info: MusicInfo): Tracking {
  const like = (info.player_overlays as any)?.actions?.find((a: any) => a.type === 'LikeButton')?.like_status
  return {
    liked: like ? like === 'LIKE' : null,
    // история YouTube: так трек попадает в рекомендации аккаунта
    markWatched: () => info.addToWatchHistory(),
    watchtime: info.page[0].playback_tracking && {
      url: info.page[0].playback_tracking.videostats_watchtime_url,
      cpn: info.cpn,
      clientVersion: Constants.CLIENTS.YTMUSIC.VERSION,
    },
  }
}

/** Только учёт, без ссылки на поток (PO-токен и расшифровка не нужны): звук идёт из другого источника */
export async function getTracking(videoId: string): Promise<Tracking> {
  return trackingOf(await (await getYT()).music.getInfo(videoId))
}

export async function getStream(videoId: string, quality: Quality = 'high'): Promise<StreamInfo> {
  const innertube = await getYT()
  const pot = await mintPoToken(videoId)
  // music.getInfo: player + next одним заходом, next несёт статус лайка
  const info = await innertube.music.getInfo(videoId, { po_token: pot })
  if (info.playability_status?.status !== 'OK') {
    throw new Error(info.playability_status?.reason || info.playability_status?.status || t('Unplayable'))
  }
  const format = quality === 'low'
    // format: 'any': по умолчанию chooseFormat берёт только mp4, а 139 есть не у каждого трека, и low остался бы на 140
    ? info.chooseFormat({ type: 'audio', quality: 'bestefficiency', format: 'any' })
    : info.chooseFormat({ type: 'audio', quality: 'best' })
  const url = new URL(await format.decipher(innertube.session.player))
  url.searchParams.set('pot', pot)
  const loudness = (info.player_config as any)?.audio_config?.loudness_db
  return {
    url: url.toString(),
    loudnessDb: typeof loudness === 'number' ? loudness : null,
    // ссылка живёт до expire, берём с запасом 10 минут
    expires: (Number(url.searchParams.get('expire')) * 1000 || Date.now() + 3600_000) - 600_000,
    ...trackingOf(info),
  }
}
