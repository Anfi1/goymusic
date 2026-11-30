import { Share } from '@capacitor/share'
import { isYandexId } from '../api/yandexTrack'
import { yandexApi, yandexUid } from '../api/yandex'
import type { MediaKind } from '../types'

const YANDEX = 'https://music.yandex.ru'

/** Ссылка на плейлист строится по логину владельца: на сайте логин, а не числовой uid (displayName из аккаунта тоже не годится) */
async function playlistLink(uid: number | string, kind: string): Promise<string> {
  const p = await yandexApi(`/users/${uid}/playlists/${kind}?rich-tracks=false`)
  return `${YANDEX}/users/${p.owner?.login ?? uid}/playlists/${kind}`
}

/** ym:<id>, ym:<uid>:<kind>, ym:liked, ym:artist:<id>. albumId нужен ссылке на трек. Плейлист узнаёт логин владельца запросом, поэтому ответ может быть обещанием */
function yandexLink(kind: MediaKind, id: string, albumId?: string): string | Promise<string> {
  const [first, second] = id.slice(3).split(':')
  if (kind === 'artist') return `${YANDEX}/artist/${first === 'artist' ? second : first}`
  if (kind === 'album') return `${YANDEX}/album/${first}`
  if (kind === 'playlist') {
    if (first === 'artist') return `${YANDEX}/artist/${second}/tracks`
    // «Мне нравится» это плейлист kind=3 владельца
    return first === 'liked' ? yandexUid().then(uid => playlistLink(uid, '3')) : playlistLink(first, second)
  }
  return albumId ? `${YANDEX}/album/${albumId.slice(3)}/track/${first}` : `${YANDEX}/track/${first}`
}

export function linkFor(kind: MediaKind, id: string, albumId?: string): string | Promise<string> {
  if (isYandexId(id)) return yandexLink(kind, id, albumId)
  if (kind === 'song' || kind === 'video') return `https://music.youtube.com/watch?v=${id}`
  if (kind === 'artist') return `https://music.youtube.com/channel/${id}`
  if (kind === 'album') return `https://music.youtube.com/browse/${id}`
  return `https://music.youtube.com/playlist?list=${id.replace(/^VL/, '')}`
}

/** Системный диалог «Поделиться»; отмену пользователем не считаем ошибкой, не вышедшую ссылку тоже */
export async function share(title: string, link: string | Promise<string>) {
  const url = await Promise.resolve(link).catch(() => '')
  if (url) Share.share({ title, url, dialogTitle: title }).catch(() => {})
}
