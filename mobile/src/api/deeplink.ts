import { App as CapApp } from '@capacitor/app'
import { getPanelTrack } from './music'
import { yandexAccount, yandexApi } from './yandex'
import { isYandexId, toYandexTrack, YANDEX_PREFIX, yandexId } from './yandexTrack'
import { playTrack } from './player'
import { t } from '../i18n'
import type { Nav } from '../nav'
import type { Track, View } from '../types'

export type DeepLink =
  | { type: 'track'; id: string; title: string; artists: string[]; thumbnail: string }
  | { type: 'view'; view: View }

const collection = (id: string, kind: 'album' | 'playlist'): DeepLink => ({ type: 'view', view: { type: 'collection', id, kind } })
const artist = (id: string): DeepLink => ({ type: 'view', view: { type: 'artist', id } })
const track = (id: string, meta: { t?: string; a?: string[]; i?: string } = {}): DeepLink => ({
  type: 'track',
  id,
  title: meta.t ?? '',
  artists: meta.a ?? [],
  thumbnail: meta.i || (isYandexId(id) ? '' : `https://i.ytimg.com/vi/${id}/hqdefault.jpg`),
})

/** Ссылки ПК-версии: goymusic://track/<id>?m=<url-safe base64 JSON {t,a,i}>&t=<sec>, goymusic://album/<browseId>,
 *  те же пути на https://goymusic.vercel.app/. SoundCloud (track/sc/...) не поддерживается */
function parseOwn(url: string): DeepLink | null {
  const m = url.match(/^(?:goymusic:\/\/|https:\/\/goymusic\.vercel\.app\/)(track|album)\/([^/?#]+)(?:\?([^#]*))?/)
  if (!m || m[2] === 'sc') return null
  if (m[1] === 'album') return collection(m[2], 'album')
  let meta = {}
  try {
    const raw = new URLSearchParams(m[3]).get('m')
    if (raw) meta = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(raw.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0))))
  } catch { /* битая метаинформация: достаточно id */ }
  return track(m[2], meta)
}

/** Ссылки YouTube Music и YouTube: трек (watch, youtu.be), плейлист, альбом и артист */
function parseYouTube(u: URL, host: string): DeepLink | null {
  const [, head, id] = u.pathname.split('/')
  const v = host === 'youtu.be' ? head : u.searchParams.get('v')
  if (v) return track(v)
  const list = u.searchParams.get('list')
  if (head === 'playlist' && list) return collection(`VL${list}`, 'playlist')
  if (head === 'channel' && id) return artist(id)
  if (head !== 'browse' || !id) return null
  return id.startsWith('MPRE') ? collection(id, 'album') : id.startsWith('VL') ? collection(id, 'playlist') : artist(id)
}

/** Ссылки Яндекс Музыки: /album/A/track/T, /track/T, /album/A, /artist/A. Плейлисты адресуются логином, а не uid: не поддержаны */
function parseYandex(u: URL): DeepLink | null {
  const p = u.pathname.split('/').filter(Boolean)
  const at = (name: string) => { const i = p.indexOf(name); return i >= 0 && /^\d+$/.test(p[i + 1] ?? '') ? p[i + 1] : null }
  const t = at('track'), album = at('album'), a = at('artist')
  return t ? track(yandexId(t)) : album ? collection(yandexId(album), 'album') : a ? artist(yandexId(a)) : null
}

export function parseDeepLink(url: string): DeepLink | null {
  const own = parseOwn(url)
  if (own) return own
  let u: URL
  try { u = new URL(url) } catch { return null }
  const host = u.hostname.replace(/^(www|m)\./, '')
  if (['music.youtube.com', 'youtube.com', 'youtu.be'].includes(host)) return parseYouTube(u, host)
  return /^music\.yandex\.[a-z]+$/.test(host) ? parseYandex(u) : null
}

/** Полные данные трека по id: панель YouTube или трек Яндекса; null, если источник их не вернул */
const fetchTrack = async (id: string): Promise<Track | null> =>
  isYandexId(id) ? (await yandexApi('/tracks', { form: { 'track-ids': id.slice(YANDEX_PREFIX.length) } })).map(toYandexTrack)[0] ?? null : getPanelTrack(id)

async function open(url: string, nav: Nav) {
  const link = parseDeepLink(url)
  if (!link) return nav.toast(t('Unsupported link'))
  const id = link.type === 'track' ? link.id : 'id' in link.view ? link.view.id : ''
  if (isYandexId(id) && !yandexAccount.get().token) return nav.toast(t('Sign in to Yandex Music first'))
  if (link.type === 'view') return nav.push(link.view)
  // если источник данных не вернул, играем по тому, что несёт ссылка
  const full = await fetchTrack(link.id).catch(() => null)
  const artist = link.artists.join(', ')
  const track: Track = full ?? {
    videoId: link.id,
    title: link.title || link.id,
    artist,
    artists: link.artists.map(name => ({ name })),
    thumbnail: link.thumbnail,
    duration: 0,
  }
  playTrack(track)
}

/** Подписка на открытие приложения по ссылке (и холодный старт с ней); возвращает отписку */
export function listenDeepLinks(nav: Nav): () => void {
  const sub = CapApp.addListener('appUrlOpen', e => { open(e.url, nav) })
  return () => { sub.then(s => s.remove()) }
}

if (import.meta.env.DEV) {
  const id = 'dQw4w9WgXcQ'
  const meta = btoa(JSON.stringify({ t: 'Song', a: ['A', 'B'], i: 'http://x/i.jpg' })).replace(/\+/g, '-').replace(/\//g, '_')
  console.assert(JSON.stringify(parseDeepLink(`goymusic://track/${id}?m=${meta}&t=5`)) === JSON.stringify({ type: 'track', id, title: 'Song', artists: ['A', 'B'], thumbnail: 'http://x/i.jpg' }))
  console.assert(parseDeepLink(`goymusic://track/${id}`)?.type === 'track')
  console.assert(parseDeepLink('goymusic://album/MPREb_x')?.type === 'view')
  console.assert(parseDeepLink(`https://goymusic.vercel.app/track/${id}?m=${meta}`)?.type === 'track')
  console.assert(parseDeepLink('goymusic://track/sc/user/slug') === null)
  console.assert(parseDeepLink('https://example.com/track/1') === null)
  const view = (url: string) => { const l = parseDeepLink(url); return l?.type === 'view' ? JSON.stringify(l.view) : l?.type === 'track' ? l.id : null }
  console.assert(view(`https://music.youtube.com/watch?v=${id}&list=RDAMVM${id}`) === id)
  console.assert(view(`https://youtu.be/${id}?si=x`) === id)
  console.assert(view('https://music.youtube.com/playlist?list=PLx') === '{"type":"collection","id":"VLPLx","kind":"playlist"}')
  console.assert(view('https://music.youtube.com/browse/MPREb_x') === '{"type":"collection","id":"MPREb_x","kind":"album"}')
  console.assert(view('https://music.youtube.com/channel/UCx') === '{"type":"artist","id":"UCx"}')
  console.assert(view('https://music.yandex.ru/album/36579906/track/139057315?utm=1') === 'ym:139057315')
  console.assert(view('https://music.yandex.com/album/36579906') === '{"type":"collection","id":"ym:36579906","kind":"album"}')
  console.assert(view('https://music.yandex.ru/artist/3121/tracks') === '{"type":"artist","id":"ym:3121"}')
  console.assert(view('https://music.yandex.ru/users/x/playlists/3') === null)
}
