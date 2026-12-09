import { useEffect } from 'react'
import { yandexAccount, yandexApi, yandexUid } from './yandex'
import { cover, toYandexTrack, YANDEX_PREFIX, yandexId } from './yandexTrack'
import { albumItem, names, pagesOf, playlistCover, playlistId, shelf, trackIds, trackItem, type Short } from './yandexItems'
import { isLiked, mergeLiked, resetLiked, setLikedLocal, subscribeLiked, useLikedIds } from './yandexLikes'
import { settings } from './settings'
import { shuffled } from './wave'
import { parseYandexSearch, parseYandexSuggestions } from './searchRich'
import { t } from '../i18n'
import type { Mood, SearchType, Section } from './music'
import type { ArtistPage, BrowseRef, Collection, MediaItem, Page, SearchFilter, SearchResponse, SearchSuggestionItem, Shelf, Track } from '../types'

// Те же формы, что у music.ts, но из api.music.yandex.net. Источник сущности определяется по префиксу id (source.ts):
// трек и альбом 'ym:<id>', артист 'ym:<id>', плейлист 'ym:<uid>:<kind>'

export { isLiked, setLikedLocal, subscribeLiked }

const LIKED = `${YANDEX_PREFIX}liked`
// у любимых треков Яндекса своей обложки нет
const LIKED_COVER = `data:image/svg+xml,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="#ffee00"/><path transform="translate(6 6) scale(.5)" fill="#110503" d="M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5"/></svg>')}`
const ARTIST_TRACKS = `${YANDEX_PREFIX}artist:`
const bare = (id: string) => id.slice(YANDEX_PREFIX.length)

// --- мапперы сущностей Яндекса в MediaItem

const artistItem = (a: any): MediaItem => ({
  kind: 'artist',
  id: yandexId(a.id),
  title: a.name,
  subtitle: t('Artist'),
  thumbnail: cover(a.cover?.uri || a.ogImage),
})

const playlistItem = (p: any): MediaItem => ({
  kind: 'playlist',
  id: playlistId(p),
  title: p.title,
  subtitle: t('{n} tracks', { n: p.trackCount ?? 0 }),
  thumbnail: playlistCover(p),
})

// --- треки страницами: сначала id, потом POST /tracks кусками (лайков бывают тысячи)

const PAGE = 60

const shortsPage = (shorts: Short[]) => pagesOf(shorts, tracksOf, PAGE)
const tracksOf = async (shorts: Short[]): Promise<Track[]> =>
  shorts.length ? (await yandexApi('/tracks', { form: { 'track-ids': trackIds(shorts) } })).map(toYandexTrack) : []


async function artistTracks(artistId: string, page = 0): Promise<Page<Track>> {
  const r = await yandexApi(`/artists/${artistId}/tracks?page=${page}&page-size=${PAGE}`)
  return { items: r.tracks.map(toYandexTrack), next: (page + 1) * PAGE < r.pager.total ? () => artistTracks(artistId, page + 1) : undefined }
}

// --- лайки

const likedShorts = async (): Promise<Short[]> => (await yandexApi(`/users/${await yandexUid()}/likes/tracks`)).library.tracks

let likedFetch: Promise<void> | null = null
let likedToken = yandexAccount.get().token
yandexAccount.subscribe(() => {
  const { token } = yandexAccount.get()
  if (token === likedToken) return
  likedToken = token
  likedFetch = null
  resetLiked()
})

/** Id лайкнутых треков читаются одним запросом за сессию. Без входа или при ошибке повторится при следующем вызове */
export const loadLiked = () => {
  if (!yandexAccount.get().token) return Promise.resolve()
  return likedFetch ??= likedShorts().then(
    shorts => mergeLiked(shorts.map(s => yandexId(s.id))),
    () => { likedFetch = null },
  )
}

/** Лайкнутые id для строк и меню; множество неизменяемое, правьте его через setLike */
export function useLikedSet(): ReadonlySet<string> {
  useEffect(() => { loadLiked() }, [])
  return useLikedIds()
}

/** Лайк трека ('ym:<id>') или «Save to library» альбома ({ playlistId: 'ym:<id>' }) */
export async function setLike(target: string | { playlistId: string }, liked: boolean): Promise<void> {
  const kind = typeof target === 'string' ? 'track' : 'album'
  const id = bare(typeof target === 'string' ? target : target.playlistId)
  await yandexApi(`/users/${await yandexUid()}/likes/${kind}s/${liked ? 'add-multiple' : 'remove'}`, { form: { [`${kind}-ids`]: id } })
  if (typeof target === 'string') setLikedLocal(target, liked)
}

const likedAlbumIds = async (): Promise<Set<string>> =>
  new Set((await yandexApi(`/users/${await yandexUid()}/likes/albums?rich=false`)).map((a: any) => String(a.id)))

// --- главная, библиотека, поиск

/** Полки главной по порядку. «Моя волна» встаёт первой: items.unshift(...) в getHome */
export async function getHome(): Promise<Page<Shelf>> {
  const [landing, mine] = await Promise.all([
    yandexApi('/landing3?blocks=new-releases,new-playlists,personalplaylists,chart'),
    yandexApi(`/users/${await yandexUid()}/playlists/list`),
  ])
  const block = (type: string): any[] => landing.blocks.find((b: any) => b.type === type)?.entities.map((e: any) => e.data) ?? []
  return {
    items: [
      ...shelf('New releases', block('new-releases').map(albumItem), 'carousel', { browseId: `${YANDEX_PREFIX}new-releases`, title: 'New releases' }),
      ...shelf('Your playlists', mine.map(playlistItem)),
      // у личного плейлиста вложенный data: {type, ready, data: плейлист}
      ...shelf('Made for you', block('personal-playlists').filter(p => p.ready).map(p => playlistItem(p.data))),
      ...shelf('New playlists', block('new-playlists').map(playlistItem), 'carousel', { browseId: `${YANDEX_PREFIX}new-playlists`, title: 'New playlists' }),
      ...shelf('Chart', block('chart').map(c => trackItem(c.track)), 'rows', { browseId: `${YANDEX_PREFIX}chart`, title: 'Charts' }),
    ],
  }
}

const SEARCH_KINDS: Partial<Record<SearchType, string>> = { song: 'track', album: 'album', artist: 'artist', playlist: 'playlist' }
const SEARCH_ITEMS: Record<string, (x: any) => MediaItem> = { track: trackItem, album: albumItem, artist: artistItem, playlist: playlistItem }

export async function search(query: string, type: SearchType): Promise<MediaItem[]> {
  const kind = SEARCH_KINDS[type]
  // видео у Яндекса нет
  if (!kind) return []
  const r = await yandexApi(`/search?text=${encodeURIComponent(query)}&nocorrect=false&type=${kind}&page=0`)
  return (r[`${kind}s`]?.results ?? []).map(SEARCH_ITEMS[kind])
}

export async function getSuggestions(query: string): Promise<string[]> {
  return (await yandexApi(`/search/suggest?part=${encodeURIComponent(query)}`)).suggestions ?? []
}

const formatTracksCount = (n: number) => t('{n} tracks', { n })

export async function searchRich(query: string, type: SearchFilter): Promise<SearchResponse> {
  if (type === 'video') return { items: [] }
  const kind = type === 'all' ? 'all' : SEARCH_KINDS[type]
  if (!kind) return { items: [] }
  const r = await yandexApi(`/search?text=${encodeURIComponent(query)}&nocorrect=false&type=${kind}&page=0`)
  return parseYandexSearch(r, type, query, formatTracksCount)
}

export async function getRichSuggestions(query: string): Promise<SearchSuggestionItem[]> {
  const r = await yandexApi(`/search/suggest?part=${encodeURIComponent(query)}`)
  return parseYandexSuggestions(r, formatTracksCount)
}

export async function getLibrary(): Promise<Page<MediaItem>> {
  const uid = await yandexUid()
  const [likes, playlists, albums, artists] = await Promise.all([
    likedShorts(),
    yandexApi(`/users/${uid}/playlists/list`),
    yandexApi(`/users/${uid}/likes/albums?rich=true`),
    yandexApi(`/users/${uid}/likes/artists?with-timestamps=false`),
  ])
  const liked: MediaItem = { kind: 'playlist', id: LIKED, title: t('Liked songs'), subtitle: t('{n} tracks', { n: likes.length }), thumbnail: LIKED_COVER }
  return { items: [liked, ...playlists.map(playlistItem), ...albums.map((a: any) => albumItem(a.album)), ...artists.map(artistItem)] }
}

// --- альбом, плейлист, артист

async function getAlbum(id: string): Promise<Collection> {
  const [a, saved] = await Promise.all([yandexApi(`/albums/${bare(id)}/with-tracks`), likedAlbumIds()])
  const artists = (a.artists ?? []).map((x: any) => ({ name: x.name, id: yandexId(x.id) }))
  const items: Track[] = (a.volumes ?? []).flat().map((raw: any): Track => {
    const x = toYandexTrack(raw)
    // best: молния Яндекса у самых слушаемых треков альбома
    return { ...x, album: x.album ?? a.title, albumId: x.albumId ?? id, popularity: raw.best ? 'hot' : undefined }
  })
  return {
    id, kind: 'album',
    title: a.title,
    subtitle: names(a),
    artists,
    meta: [a.year, t('{n} tracks', { n: items.length })].filter(Boolean).join(', '),
    thumbnail: cover(a.coverUri || a.ogImage),
    tracks: { items },
    library: { playlistId: id, saved: saved.has(String(a.id)) },
  }
}

async function getPlaylist(id: string): Promise<Collection> {
  if (id === LIKED) {
    const shorts = await likedShorts()
    return { id, kind: 'playlist', title: t('Liked songs'), subtitle: yandexAccount.get().login, meta: t('{n} tracks', { n: shorts.length }), thumbnail: LIKED_COVER, tracks: await shortsPage(shorts) }
  }
  if (id.startsWith(ARTIST_TRACKS)) {
    const artistId = id.slice(ARTIST_TRACKS.length)
    const tracks = await artistTracks(artistId)
    const name = tracks.items[0]?.artists?.find(a => a.id === yandexId(artistId))?.name ?? tracks.items[0]?.artist ?? ''
    return { id, kind: 'playlist', title: name, subtitle: t('Songs'), meta: '', thumbnail: tracks.items[0]?.thumbnail ?? '', tracks }
  }
  const p = await playlistOf(id)
  return {
    id, kind: 'playlist',
    title: p.title,
    subtitle: p.owner?.name ?? '',
    meta: t('{n} tracks', { n: p.trackCount }),
    thumbnail: playlistCover(p),
    tracks: await shortsPage(p.tracks),
  }
}

// rich-tracks=false: в tracks только id и albumId, сами треки подгружаются страницами
const playlistOf = (id: string) => {
  const [uid, kind] = bare(id).split(':')
  return yandexApi(`/users/${uid}/playlists/${kind}?rich-tracks=false`)
}

export const getCollection = (id: string, kind: 'album' | 'playlist'): Promise<Collection> =>
  kind === 'album' ? getAlbum(id) : getPlaylist(id)

export async function getArtist(id: string): Promise<ArtistPage> {
  const r = await yandexApi(`/artists/${bare(id)}/brief-info`)
  const a = r.artist
  const topSongs: MediaItem[] = (r.popularTracks ?? []).map(trackItem)
  return {
    id,
    name: a.name,
    subtitle: a.ratings?.month ? t('{n} monthly listeners', { n: a.ratings.month.toLocaleString('en') }) : '',
    thumbnail: cover(a.cover?.uri || a.ogImage, '1000x1000'),
    topSongs,
    // в brief-info только популярные: полный список отдельным плейлистом
    songs: a.counts?.tracks > topSongs.length ? ARTIST_TRACKS + bare(id) : undefined,
    shelves: [
      ...shelf('Albums', (r.albums ?? []).map(albumItem)),
      ...shelf('Appears on', (r.alsoAlbums ?? []).map(albumItem)),
      ...shelf('Playlists', (r.playlists ?? []).map(playlistItem)),
      ...shelf('Similar artists', (r.similarArtists ?? []).map(artistItem)),
    ],
  }
}

/** Радио артиста: похожие на его самый популярный трек */
export async function getArtistRadio(a: ArtistPage): Promise<Page<Track>> {
  const seed = a.topSongs[0]?.track
  return { items: seed ? [seed, ...await getRadio(seed.videoId)] : [] }
}

/** Радио от трека: похожие треки Яндекса */
export async function getRadio(videoId: string): Promise<Track[]> {
  const r = await yandexApi(`/tracks/${bare(videoId)}/similar`)
  return (r.similarTracks ?? []).map(toYandexTrack).filter((x: Track) => x.videoId !== videoId)
}

/** Очередь коллекции страницами; shuffle перемешивает все id до подгрузки, как это делает сервер YouTube */
export async function getPlaylistQueue(id: string, shuffle: boolean): Promise<Page<Track>> {
  // у альбома и артиста треки приходят готовыми страницами: мешаем то, что пришло (у артиста первую страницу)
  if (/^ym:\d+$/.test(id) || id.startsWith(ARTIST_TRACKS)) {
    const page = id.startsWith(ARTIST_TRACKS) ? await artistTracks(id.slice(ARTIST_TRACKS.length)) : (await getAlbum(id)).tracks
    return shuffle ? { ...page, items: shuffled(page.items) } : page
  }
  const shorts: Short[] = id === LIKED ? await likedShorts() : (await playlistOf(id)).tracks
  return shortsPage(shuffle ? shuffled(shorts) : shorts)
}

// --- Explore и страницы-подборки: жанры, новинки, чарт

// жанры верхнего уровня (список десктопа): остальные в /genres это книги, подкасты и «other»
const GENRES = new Set([
  'pop', 'allrock', 'indie', 'metal', 'alternative', 'dance', 'electronics', 'rap', 'rnb', 'jazz', 'blues', 'reggae', 'ska', 'punk', 'folk',
  'estrada', 'shanson', 'country', 'soundtrack', 'relax', 'children', 'classicalmusic', 'naturesounds', 'bard',
])

let genres: Promise<any[]> | null = null
const genreList = (): Promise<any[]> => genres ??= yandexApi('/genres').catch(e => { genres = null; throw e })

const genreTitle = (g: any): string => g.titles?.[settings.get().lang]?.title ?? g.title
const genreMood = (g: any): Mood => ({ title: genreTitle(g), ref: { browseId: `${YANDEX_PREFIX}genre:${g.id}`, title: genreTitle(g) } })
const moodsSection = (title: string, list: any[]): Section[] =>
  list.length ? [{ title, items: [], layout: 'carousel', moods: list.map(genreMood), wrap: true }] : []

const browseMood = (title: string, page: string): Mood => ({ title, ref: { browseId: YANDEX_PREFIX + page, title } })

export async function getExplore(): Promise<{ buttons: Mood[]; sections: Section[] }> {
  return {
    buttons: [browseMood('New releases', 'new-releases'), browseMood('Charts', 'chart'), browseMood('New playlists', 'new-playlists')],
    sections: moodsSection('Genres', (await genreList()).filter((g: any) => GENRES.has(g.id))),
  }
}

const wrapGrid = (items: MediaItem[]): Section[] => (items.length ? [{ title: '', items, layout: 'carousel', wrap: true }] : [])

async function browseGenre(id: string): Promise<Section[]> {
  const [all, meta, station] = await Promise.all([
    genreList(),
    yandexApi(`/metatags/${id}`).catch(() => null),
    yandexApi(`/rotor/station/genre:${id}/tracks`).catch(() => null),
  ])
  const genre = all.flatMap((g: any) => [g, ...(g.subGenres ?? [])]).find((g: any) => g.id === id)
  return [
    ...moodsSection('Subgenres', genre?.subGenres ?? []),
    ...shelf('Mix', (station?.sequence ?? []).map((s: any) => trackItem(s.track)), 'rows'),
    ...shelf('Artists', (meta?.artists ?? []).map(artistItem)),
    ...shelf('Albums', (meta?.albums ?? []).map(albumItem)),
    ...shelf('Playlists', (meta?.playlists ?? []).map(playlistItem)),
  ]
}

/** Любая страница-подборка: 'ym:chart', 'ym:new-releases', 'ym:new-playlists', 'ym:genre:<id>' */
export async function getBrowse({ browseId }: BrowseRef): Promise<Section[]> {
  const [page, arg] = bare(browseId).split(':')
  if (page === 'genre') return browseGenre(arg)
  if (page === 'chart') return shelf('', (await yandexApi('/landing3/chart')).chart.tracks.map((c: any) => trackItem(c.track)), 'rows')
  if (page === 'new-releases') {
    const ids: number[] = (await yandexApi('/landing3/new-releases')).newReleases
    return wrapGrid((await yandexApi('/albums', { form: { 'album-ids': ids.slice(0, PAGE).join(',') } })).map(albumItem))
  }
  const ids: { uid: number; kind: number }[] = (await yandexApi('/landing3/new-playlists')).newPlaylists
  return wrapGrid((await yandexApi('/playlists/list', { form: { 'playlist-ids': ids.slice(0, PAGE).map(p => `${p.uid}:${p.kind}`).join(',') } })).map(playlistItem))
}
