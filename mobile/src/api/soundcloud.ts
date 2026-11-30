import { nativeFetch } from './http'
import { LOUDNESS_UNKNOWN } from './overrides'
import { settings } from './settings'
import { t } from '../i18n'
import type { StreamInfo } from './yt'
import type { Track } from '../types'

// SoundCloud через внутренний api-v2, как десктоп: client_id берём из JS-бандлов soundcloud.com.
// Треки SC живут среди обычных под videoId вида "sc:<id>".

const PREFIX = 'sc:'
const API = 'https://api-v2.soundcloud.com'
const CLIENT_KEY = 'gm-sc-client-id'
const DESKTOP_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36'

export const scTrackId = (videoId: string) => (videoId.startsWith(PREFIX) ? videoId.slice(PREFIX.length) : null)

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

async function api(url: string, token = settings.get().scToken, retry = true): Promise<any> {
  const clientId = localStorage.getItem(CLIENT_KEY) || await scrapeClientId()
  const res = await nativeFetch(`${url}${url.includes('?') ? '&' : '?'}client_id=${clientId}`, token ? { headers: { Authorization: `OAuth ${token}` } } : undefined)
  // с токеном сначала повтор без него: протухший токен не должен ломать SoundCloud целиком.
  // без токена 401 значит протух client_id: достаём свежий и пробуем ещё раз
  if ((res.status === 401 || res.status === 403) && retry) {
    if (!token) localStorage.removeItem(CLIENT_KEY)
    return api(url, '', !!token)
  }
  if (!res.ok) throw new Error(`SoundCloud: HTTP ${res.status}`)
  return res.json()
}

// Порядок форматов: progressive mp3 (прямая ссылка с Range, перемотка и скачивание), потом HLS.
// Нативно WebView HLS не играет, HLS идёт через hls.js (player.ts). Шифрованные *-encrypted-hls пропускаем.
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
  // транскодинг из списка может не отрезолвиться (404): идём дальше по списку
  for (const x of candidates) {
    const url = await api(`${x.url}?track_authorization=${t.track_authorization}`).then(r => r.url as string | undefined, () => undefined)
    if (url) return {
      url,
      // громкости у SC нет: считаем трек типично громким мастером, это ослабление ~0.5 как у YouTube.
      // Ориентир живёт в overrides.LOUDNESS_UNKNOWN; импорт создаёт цикл с overrides (тот тянет getScStream),
      // но безопасный: константа читается только здесь, во время вызова
      loudnessDb: LOUDNESS_UNKNOWN,
      // подписанная progressive-ссылка живёт ~3.5 минуты, перерезолв дешёвый
      expires: Date.now() + 120_000,
      liked: null,
      markWatched: async () => {},
    }
  }
  throw new Error(t('SoundCloud: no playable stream'))
}

/** Проверка oauth_token через /me: имя аккаунта, на неверном токене ошибка */
export async function scAccountName(token: string): Promise<string> {
  const me = await api(`${API}/me`, token, false)
  return me.username || me.permalink || ''
}
