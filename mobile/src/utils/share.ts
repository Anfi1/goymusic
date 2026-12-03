import { isYandexId } from '../api/yandexTrack.ts'
import { settings, type ShareLinksMode } from '../api/settings.ts'
import type { MediaKind } from '../types.ts'

const GOYMUSIC = 'https://goymusic.vercel.app'
const YANDEX = 'https://music.yandex.ru'

export interface ShareMeta {
  title?: string
  artists?: string[]
  thumbnail?: string
}

export interface LinkForOptions {
  mode?: ShareLinksMode
  meta?: ShareMeta
}

/** Кодирует {t, a, i} в URL-safe base64 так же, как trackLink.ts и api/share.js */
export function encodeShareMeta(meta: ShareMeta): string {
  const payload = {
    t: meta.title || '',
    a: meta.artists || [],
    i: meta.thumbnail || '',
  }
  const bytes = new TextEncoder().encode(JSON.stringify(payload))
  let bin = ''
  for (const b of bytes) bin += String.fromCharCode(b)
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_')
}

/** Ссылка на плейлист строится по логину владельца: на сайте логин, а не числовой uid (displayName из аккаунта тоже не годится) */
async function playlistLink(uid: number | string, kind: string): Promise<string> {
  const { yandexApi } = await import('../api/yandex.ts')
  const p = await yandexApi(`/users/${uid}/playlists/${kind}?rich-tracks=false`)
  return `${YANDEX}/users/${p.owner?.login ?? uid}/playlists/${kind}`
}

async function likedPlaylistLink(): Promise<string> {
  const { yandexUid } = await import('../api/yandex.ts')
  const uid = await yandexUid()
  return playlistLink(uid, '3')
}

/** ym:<id>, ym:<uid>:<kind>, ym:liked, ym:artist:<id>. albumId нужен ссылке на трек. Плейлист узнает логин владельца запросом, поэтому ответ может быть обещанием */
function yandexLink(kind: MediaKind, id: string, albumId?: string): string | Promise<string> {
  const [first, second] = id.slice(3).split(':')
  if (kind === 'artist') return `${YANDEX}/artist/${first === 'artist' ? second : first}`
  if (kind === 'album') return `${YANDEX}/album/${first}`
  if (kind === 'playlist') {
    if (first === 'artist') return `${YANDEX}/artist/${second}/tracks`
    // «Мне нравится» это плейлист kind=3 владельца
    return first === 'liked' ? likedPlaylistLink() : playlistLink(first, second)
  }
  return albumId ? `${YANDEX}/album/${albumId.slice(3)}/track/${first}` : `${YANDEX}/track/${first}`
}

/** Исходная ссылка YouTube Music или Яндекс Музыки */
export function sourceLinkFor(kind: MediaKind, id: string, albumId?: string): string | Promise<string> {
  if (isYandexId(id)) return yandexLink(kind, id, albumId)
  if (kind === 'song' || kind === 'video') return `https://music.youtube.com/watch?v=${id}`
  if (kind === 'artist') return `https://music.youtube.com/channel/${id}`
  if (kind === 'album') return `https://music.youtube.com/browse/${id}`
  return `https://music.youtube.com/playlist?list=${id.replace(/^VL/, '')}`
}

/** Ссылка через goymusic.vercel.app (api/share.js и vercel.json поддерживают /track/* и /album/*); для плейлистов и артистов возвращает null */
export function goymusicLinkFor(kind: MediaKind, id: string, meta?: ShareMeta): string | null {
  if (kind === 'song' || kind === 'video') {
    const hasMeta = !!(meta && (meta.title || meta.artists?.length || meta.thumbnail))
    return hasMeta ? `${GOYMUSIC}/track/${id}?m=${encodeShareMeta(meta!)}` : `${GOYMUSIC}/track/${id}`
  }
  if (kind === 'album') return `${GOYMUSIC}/album/${id}`
  return null
}

export function linkFor(kind: MediaKind, id: string, albumId?: string, opts?: LinkForOptions): string | Promise<string> {
  const mode = opts?.mode ?? settings.get().shareLinks
  if (mode === 'goymusic') {
    const own = goymusicLinkFor(kind, id, opts?.meta)
    if (own) return own
  }
  return sourceLinkFor(kind, id, albumId)
}

/** Системный диалог «Поделиться»; отмену пользователем не считаем ошибкой, не вышедшую ссылку тоже */
export async function share(title: string, link: string | Promise<string>) {
  const url = await Promise.resolve(link).catch(() => '')
  if (!url) return
  const { Share } = await import('@capacitor/share')
  Share.share({ title, url, dialogTitle: title }).catch(() => {})
}
