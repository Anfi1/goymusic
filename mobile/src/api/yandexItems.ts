import { cover, toYandexTrack, YANDEX_PREFIX, yandexId } from './yandexTrack.ts'
import type { BrowseRef, MediaItem, Page, Shelf } from '../types.ts'

// Чистая часть yandexMusic.ts (без сети и i18n), чтобы её гонял scripts/check-yandex.ts

export const names = (x: any): string => (x.artists ?? []).map((a: any) => a.name).join(', ')

export const trackItem = (raw: any): MediaItem => {
  const track = toYandexTrack(raw)
  return { kind: 'song', id: track.videoId, title: track.title, subtitle: track.artist, thumbnail: track.thumbnail, track }
}

export const albumItem = (a: any): MediaItem => ({
  kind: 'album',
  id: yandexId(a.id),
  title: a.title,
  subtitle: [names(a), a.year].filter(Boolean).join(', '),
  thumbnail: cover(a.coverUri || a.ogImage),
})

export const playlistId = (p: { uid: number | string; kind: number | string }) => `${YANDEX_PREFIX}${p.uid}:${p.kind}`

// у мозаики своей картинки нет: берём обложку первого трека
export const playlistCover = (p: any) => cover(p.cover?.uri || p.cover?.itemsUri?.[0] || p.ogImage)

export const shelf = (title: string, items: MediaItem[], layout: Shelf['layout'] = 'carousel', more?: BrowseRef): Shelf[] =>
  items.length ? [{ title, items, layout, more }] : []

export interface Short { id: string | number; albumId?: string | number }

/** POST /tracks принимает «id» или «id:albumId» */
export const trackIds = (shorts: Short[]): string => shorts.map(s => (s.albumId ? `${s.id}:${s.albumId}` : s.id)).join(',')

/** Список коротких записей страницами по size: next подгружает следующий кусок, на последнем его нет */
export async function pagesOf<S, T>(all: S[], load: (chunk: S[]) => Promise<T[]>, size: number, from = 0): Promise<Page<T>> {
  const end = from + size
  return { items: await load(all.slice(from, end)), next: end < all.length ? () => pagesOf(all, load, size, end) : undefined }
}
