import { createContext, useContext } from 'react'
import { playList, playTrack } from './api/player'
import { search } from './api/source'
import { t } from './i18n'
import type { MediaItem, Track, TrackArtist, View } from './types'

export interface Nav {
  push(view: View): void
  back(): void
  openPlayer(): void
  /** item: элемент ленты с лайком/закреплением; artists: сразу список артистов трека */
  openTrackMenu(track: Track, opts?: { queueIndex?: number; item?: MediaItem; artists?: boolean; fromPlayer?: boolean }): void
  openMediaMenu(item: MediaItem): void
  toast(message: string): void
}

export const NavContext = createContext<Nav>(null!)
export const useNav = () => useContext(NavContext)

/** Тап по карточке/строке: песня играет, остальное открывается страницей.
 *  list — соседи по полке: очередью становятся её песни с тапнутой, альбомы и артисты смешанной полки пропускаются */
export function useOpenItem() {
  const nav = useNav()
  return (item: MediaItem, list?: MediaItem[]) => {
    if (item.track) {
      const queue = list?.filter(x => x.track) ?? []
      const at = queue.indexOf(item)
      return at >= 0 ? playList(queue.map(x => x.track!), at) : playTrack(item.track)
    }
    if (item.kind === 'artist') return nav.push({ type: 'artist', id: item.id })
    if (item.kind === 'album' || item.kind === 'playlist') nav.push({ type: 'collection', id: item.id, kind: item.kind })
  }
}

/** Артисты трека; у треков из старой сохранённой очереди есть только artistId */
export const artistsOf = (t: Track): TrackArtist[] =>
  t.artists?.length ? t.artists : t.artist ? [{ name: t.artist, id: t.artistId }] : []

/** Страница артиста; без ссылки ищем его по точному совпадению имени */
export function useOpenArtist() {
  const nav = useNav()
  return async (a: TrackArtist) => {
    const id = a.id ?? (await search(a.name, 'artist').catch(() => [])).find(i => i.title.toLowerCase() === a.name.toLowerCase())?.id
    if (id) nav.push({ type: 'artist', id })
    else nav.toast(t('Could not find {name}', { name: a.name }))
  }
}

/** Тап по строке артистов: один открывается сразу, из нескольких выбираем в меню трека */
export function useGoToArtist() {
  const nav = useNav()
  const open = useOpenArtist()
  return (t: Track) => {
    const list = artistsOf(t)
    if (list.length > 1) nav.openTrackMenu(t, { artists: true })
    else if (list[0]) open(list[0])
  }
}
