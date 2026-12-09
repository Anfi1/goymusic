import { useEffect, useSyncExternalStore } from 'react'
import { CapacitorHttp } from '@capacitor/core'
import { YTMusic, YTNodes } from 'youtubei.js'
import { getYT } from './yt'
import { nativeFetch } from './http'
import { persisted } from './persisted'
import { t } from '../i18n'
import { parsePlays, popularityOf } from '../utils/popular'
import { normalize } from './matching'
import { loadStoredLikedIds, mergeLikedPage, resolveTrackLiked, saveStoredLikedIds } from './likeSync'
import { setsEqual } from '../utils/virtualList'
import { parseLibraryBrowseResponse } from './libraryParser'
import {
  fetchChannelUploadsCollection,
  fetchChannelUploadsQueue,
  fetchYouTubeChannelProfile,
  isChannelId,
  isUploadsPlaylistId,
  resolveChannelByName as resolveYtChannelByName,
  resolveUploaderChannelId,
} from './ytChannel'
import type { ArtistPage, Collection, MediaItem, MediaKind, Page, Shelf, Track } from '../types'

// --- мапперы узлов youtubei.js (MusicResponsiveListItem, MusicTwoRowItem, PlaylistPanelVideo)

const KINDS: MediaKind[] = ['song', 'video', 'album', 'playlist', 'artist', 'podcast']

// item_type у youtubei.js бывает неверным (профиль пользователя приходит как video), pageType надёжнее
const PAGE_KINDS: Record<string, MediaKind> = {
  MUSIC_PAGE_TYPE_ARTIST: 'artist',
  MUSIC_PAGE_TYPE_USER_CHANNEL: 'artist',
  // артист из библиотеки отдельным pageType, но страница у него та же
  MUSIC_PAGE_TYPE_LIBRARY_ARTIST: 'artist',
  MUSIC_PAGE_TYPE_ALBUM: 'album',
  MUSIC_PAGE_TYPE_AUDIOBOOK: 'album',
  MUSIC_PAGE_TYPE_PLAYLIST: 'playlist',
  MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE: 'podcast',
}
// item_type, который youtubei.js называет своим словом, а открывается как обычный элемент
const ITEM_KINDS: Record<string, MediaKind> = { library_artist: 'artist' }
const kindOf = (x: any): MediaKind =>
  PAGE_KINDS[x?.endpoint?.payload?.browseEndpointContextSupportedConfigs?.browseEndpointContextMusicConfig?.pageType]
  ?? ITEM_KINDS[x?.item_type] ?? x?.item_type

const thumbList = (node: any): any[] => node?.contents ?? node?.thumbnails ?? (Array.isArray(node) ? node : [])

export function bestThumb(node: any): string {
  const url = [...thumbList(node)].sort((a: any, b: any) => (b.width ?? 0) - (a.width ?? 0))[0]?.url ?? ''
  // миниатюры YTM масштабируются параметром в URL
  return url.replace(/=w\d+-h\d+/, '=w544-h544')
}

const text = (v: any): string => (v == null ? '' : typeof v === 'string' ? v : v.toString?.() ?? '')
const flex = (x: any, i: number) => text(x.flex_columns?.[i]?.title)

/** Треки альбома: молнии, «серые» строки (играть их всё равно можно: YouTube подставит доступную загрузку)
 *  и аудиоверсия вместо клипа */
async function albumTracks(rows: any[], fb: Partial<Track>, greyed: Set<string>): Promise<Track[]> {
  // YouTube иногда кладёт в альбом клип (MUSIC_VIDEO_TYPE_OMV) вместо трека и пары «клип/трек» к нему не присылает
  // ни в альбоме, ни в /next: аудиоверсию ищем сами, клипы приложение не показывает
  const clips = new Set(rows.filter(x => x.item_type === 'video').map(x => toTrack(x)?.videoId))
  const list = withPopularity(rows, fb).map(t => (greyed.has(t.videoId) ? { ...t, greyed: true } : t))
  return Promise.all(list.map(t => (clips.has(t.videoId) ? audioVersion(t) : t)))
}

const sameTitle = (a: string, b: string) => normalize(a) === normalize(b)

/** Та же песня из того же альбома в поиске по песням; не нашлась — остаётся клип */
async function audioVersion(t: Track): Promise<Track> {
  const found = await search(`${t.artist} ${t.title}`, 'song').catch(() => [])
  const song = found.find(i => i.track && sameTitle(i.title, t.title) && (!t.album || sameTitle(i.track.album ?? '', t.album)))?.track
  return song ? { ...t, videoId: song.videoId, duration: song.duration || t.duration } : t
}

/** Треки альбома с молниями: число прослушиваний («1M plays») лежит в одной из колонок строки */
function withPopularity(rows: any[], fb: Partial<Track>): Track[] {
  const parsed = rows.map(x => ({ track: toTrack(x, fb), plays: (x.flex_columns ?? []).map((_: any, i: number) => flex(x, i)).find((s: string) => /\bplays?$/.test(s)) }))
    .filter((r): r is { track: Track; plays: string | undefined } => !!r.track)
  const levels = popularityOf(parsed.map(r => parsePlays(r.plays)))
  return parsed.map((r, i) => (levels[i] ? { ...r.track, popularity: levels[i] } : r.track))
}
/** «1.2M plays» из одной из колонок строки */
const playsOf = (x: any): string | undefined =>
  (x.flex_columns ?? []).map((_: any, i: number) => flex(x, i)).find((s: string) => /\bplays?$/.test(s)) || undefined
const clean = (s?: string) => (s && s !== 'N/A' ? s : '')

// youtubei.js разбирает длительность не у всех строк (у non_music_track её нет), а fixed-колонка её несёт: «4:38:19».
// У карточек и строк Quick picks длительности в ответе нет вовсе: остаётся 0, плеер возьмёт её из audio.duration
const seconds = (s: string) => (/^\d+(:\d{2}){1,2}$/.test(s) ? s.split(':').reduce((acc, p) => acc * 60 + Number(p), 0) : 0)

// у альбомов, плейлистов и подкастов в id лежит browseId, а не videoId: у остальных item_type это видео
const VIDEO_KINDS = ['song', 'video', 'non_music_track']

const artistChannelId = (a: any): string | undefined => {
  if (typeof a?.channel_id === 'string' && a.channel_id) return a.channel_id
  const browseId = a?.endpoint?.payload?.browseId ?? (typeof a?.id === 'string' ? a.id : undefined)
  return isChannelId(browseId) ? browseId : undefined
}

export function toTrack(x: any, fallback: Partial<Track> = {}): Track | null {
  if (!x) return null
  const videoId = x.video_id ?? (VIDEO_KINDS.includes(kindOf(x)) ? x.id : undefined)
    ?? x.overlay?.content?.endpoint?.payload?.videoId ?? x.endpoint?.payload?.videoId
  if (!videoId) return null
  const artists: any[] = x.artists?.length ? x.artists : x.authors ?? []
  const authorObj = x.author && typeof x.author === 'object' ? x.author : null
  const authorName = clean(authorObj ? text(authorObj.name) : typeof x.author === 'string' ? x.author : '')
  const artistList = artists.length
    ? artists.map(a => ({ name: text(a.name), id: artistChannelId(a) }))
    : authorName
      ? [{ name: authorName, id: artistChannelId(authorObj) }]
      : fallback.artists
  const subtitle = text(x.subtitle) || flex(x, 1)
  const { pin, pinned } = pinOf(x.menu)
  const liked = likedOf(x.menu)
  const likeTargetId = likeTargetOf(x.menu)
  // строки рисуют сердечко из общего множества: старых лайков нет в первой странице плейлиста лайков
  if (liked) observeLiked(videoId, likeTargetId)
  return {
    videoId,
    title: text(x.title) || flex(x, 0),
    artist: clean(artists.map(a => a.name).join(', ')) || authorName
      || clean(subtitle.split(' • ').find(p => !/^(Song|Video|Single|EP)$/.test(p))) || fallback.artist || '',
    artistId: artistList?.[0]?.id ?? fallback.artistId,
    artists: artistList,
    album: x.album?.name ?? fallback.album,
    albumId: x.album?.id ?? fallback.albumId,
    thumbnail: bestThumb(x.thumbnail ?? x.thumbnails) || fallback.thumbnail || '',
    // youtubei.js берет за длительность первое число подзаголовка (артист «8452», альбом «1984»): верим только виду m:ss
    duration: seconds(x.duration?.text ?? '')
      || seconds(x.flex_columns?.[1]?.title?.runs?.map((r: any) => r.text).find((t: string) => seconds(t)) ?? '')
      || seconds(text(x.fixed_columns?.[0]?.title)),
    liked: liked === true ? (localLikeMutations.get(videoId) ?? true) : likedIn(videoId, likeTargetId),
    likeTargetId,
    plays: playsOf(x),
    pin,
    pinned,
  }
}

export function toItem(x: any): MediaItem | null {
  // non_music_track/unknown (длинные миксы, молитвы из «Long listens») играются как обычные видео
  const kind = KINDS.includes(kindOf(x)) ? kindOf(x) : toTrack(x) ? 'video' : null
  if (!kind) return null
  const track = kind === 'song' || kind === 'video' ? toTrack(x) : null
  const id = track?.videoId ?? x.endpoint?.payload?.browseId ?? x.id
  if (!id) return null
  const subtitle = text(x.subtitle) || [flex(x, 1), flex(x, 2)].filter(Boolean).join(' • ')
  return {
    kind,
    id,
    title: text(x.title) || x.name || flex(x, 0),
    subtitle,
    thumbnail: bestThumb(x.thumbnail ?? x.thumbnails),
    track: track ?? undefined,
    views: viewsOf(x, subtitle),
    ...pinOf(x.menu),
    // лайк есть только у песен: у альбома и плейлиста своё «Save to library» в шапке коллекции
    liked: track?.liked,
  }
}

// у видео (миниатюра не квадратная) просмотры идут в подзаголовке рядом с артистом, строка трека их иначе теряет
function viewsOf(x: any, subtitle: string): string | undefined {
  const t = thumbList(x.thumbnail ?? x.thumbnails)[0]
  if (!t || t.width === t.height) return undefined
  return countOf(subtitle)
}

const countOf = (subtitle: string) => subtitle.split(' • ').find(p => /\d\s*\S*\s+(views?|plays?)$/.test(p))

const toggle = (menu: any, icon: RegExp) =>
  menu?.items?.find((m: any) => m.type === 'ToggleMenuServiceItem' && icon.test(m.icon_type))

// Переключатель «Pin/Unpin from Listen again»: KEEP_OFF по умолчанию значит «уже закреплён», тогда первый токен открепляет
function pinOf(menu: any): Pick<MediaItem, 'pinned' | 'pin'> {
  const m = toggle(menu, /^KEEP/)
  if (!m) return {}
  const pinned = m.icon_type === 'KEEP_OFF'
  const [a, b] = [m.default_endpoint, m.toggled_endpoint].map(e => e?.payload?.feedbackToken)
  return { pinned: pinned || undefined, pin: a && b ? (pinned ? { pinToken: b, unpinToken: a } : { pinToken: a, unpinToken: b }) : undefined }
}

// Лайк строки песни YouTube кладёт кнопкой в top_level_buttons меню (так его читает и ytmusicapi): в альбомах,
// плейлистах и списке песен артиста. INDIFFERENT не верим: в панели очереди он приходит и у лайкнутых,
// тогда решает likedIn. Запасной источник: пункт меню UNFAVORITE («Remove from liked songs»)
const likedOf = (menu: any): boolean | undefined => {
  if (menu?.top_level_buttons?.some((b: any) => b.like_status === 'LIKE')) return true
  const icon = toggle(menu, /FAVORITE$/)?.icon_type
  return icon ? icon === 'UNFAVORITE' : undefined
}

const likeTargetOf = (menu: any): string | undefined => {
  const btn = menu?.top_level_buttons?.find((b: any) => typeof b?.target?.video_id === 'string' && b.target.video_id)
  return btn?.target?.video_id
}

const items = (list: any[] | undefined) => (list ?? []).map(toItem).filter((i): i is MediaItem => !!i)
const tracks = (list: any[] | undefined, fb?: Partial<Track>) =>
  (list ?? []).map(x => toTrack(x, fb)).filter((t): t is Track => !!t)

const LISTEN_AGAIN = 'Listen again'
const LISTEN_AGAIN_ID = 'FEmusic_listen_again'
const LISTEN_AGAIN_SIZE = 27

function toShelf(s: any): Shelf | null {
  const list = items(s.contents)
  if (!list.length) return null
  const title = text(s.header?.title ?? s.title)
  // «Listen again» узнаём по ссылке «More» в шапке, но YouTube присылает её не всегда: тогда по заголовку.
  // YT Music показывает её сеткой, и без ссылки страницу «More» открываем сами
  const listenAgain = JSON.stringify(s.header ?? {}).includes(LISTEN_AGAIN_ID) || title === LISTEN_AGAIN
  const layout = listenAgain ? 'grid'
    : list.every(i => i.track) ? 'rows'
    : 'carousel'
  const more = refOf(s.header?.more_content?.endpoint, title) ?? refOf(s.header?.title?.endpoint, title)
    ?? (listenAgain ? { browseId: LISTEN_AGAIN_ID, title } : undefined)
  // надстрочник шапки: «SIMILAR TO» над именем артиста, без него полка выглядит как просто имя
  return { title, items: list, layout, more, strapline: text(s.header?.strapline) || undefined }
}

// --- страницы

// заголовки полок английские: язык сессии youtubei.js по умолчанию en
export const QUICK_PICKS = 'Quick picks'
// «Listen together»: эфиры-станции, убраны по просьбе пользователя
const HIDDEN_SHELVES = ['Listen together']
const HOME_LAYOUTS: Record<string, Shelf['layout']> = { 'Your daily discover': 'discover', 'From your library': 'library' }

export async function getHome(): Promise<Page<Shelf>> {
  const yt = await getYT()
  // YouTube собирает каждую порцию ленты заново и может повторить полку из прошлой (два «From the community» подряд):
  // seen копируется в каждую следующую порцию, чтобы повторный next() той же страницы не терял полки.
  // Ключ — заголовок вместе с id первого элемента: одинаковые заголовки у разных полок не должны схлопываться
  const wrap = (feed: any, seen: Set<string>): Page<Shelf> => ({
    items: (feed.sections ?? []).map(toShelf).filter((s: Shelf | null): s is Shelf => {
      if (!s || HIDDEN_SHELVES.includes(s.title)) return false
      const key = `${s.title} / ${s.items[0]?.id ?? ''}`
      if (seen.has(key)) return false
      seen.add(key)
      s.layout = HOME_LAYOUTS[s.title] ?? s.layout
      return true
    }),
    next: feed.has_continuation ? async () => wrap(await feed.getContinuation(), new Set(seen)) : undefined,
  })
  // в полке «Listen again» сервер отдаёт ~20 элементов, а YT Music показывает 27 (три страницы сетки): добираем
  // со страницы «More». Запрос идёт параллельно с лентой, она втрое дольше, так что первую отрисовку он не задерживает
  const extra = yt.session.logged_in ? getBrowse({ browseId: LISTEN_AGAIN_ID, title: '' }).catch(() => []) : Promise.resolve([])
  let first = wrap(await yt.music.getHomeFeed(), new Set())
  // Quick picks приходят когда второй, а когда четвёртой порцией ленты (всего их около пяти, по ~0,3 с): догружаем,
  // пока не найдём или лента не кончится, иначе вторыми их не поставить
  // гостю Quick picks не положены: его лента не должна ждать всех порций
  while (yt.session.logged_in && first.next && !first.items.some(s => s.title === QUICK_PICKS)) {
    // порция может не прийти: уже разобранное показываем как есть, остальное дотянется при прокрутке
    try {
      const more = await first.next()
      first = { items: [...first.items, ...more.items], next: more.next }
    } catch {
      break
    }
  }
  // «Listen again» всегда первым, «Quick picks» вторым: YouTube тасует их порядок
  const rank = (s: Shelf) => (s.layout === 'grid' ? 0 : s.title === QUICK_PICKS ? 1 : 2)
  first.items.sort((a, b) => rank(a) - rank(b))
  const grid = first.items.find(s => s.layout === 'grid')
  if (grid) {
    const have = new Set(grid.items.map(i => i.id))
    const add = (await extra).flatMap(s => s.items).filter(i => !have.has(i.id))
    grid.items.push(...add.slice(0, Math.max(0, LISTEN_AGAIN_SIZE - grid.items.length)))
  }
  return first
}

export type SearchType = 'song' | 'video' | 'album' | 'artist' | 'playlist'

export async function search(query: string, type: SearchType): Promise<MediaItem[]> {
  const yt = await getYT()
  const res = await yt.music.search(query, { type })
  return items(res.contents?.flatMap((s: any) => s.contents ?? []))
}

export async function getSuggestions(query: string): Promise<string[]> {
  const yt = await getYT()
  const sections = await yt.music.getSearchSuggestions(query)
  return sections.flatMap((s: any) => s.contents ?? [])
    .map((c: any) => text(c.suggestion))
    .filter(Boolean)
}

export async function getLibrary(): Promise<Page<MediaItem>> {
  const yt = await getYT()
  if (!yt.session.logged_in) {
    throw new Error('You must be signed in to view your library.')
  }
  const seen = new Set<string>()
  const wrap = (page: any): Page<MediaItem> => {
    const { rawItems, continuation } = parseLibraryBrowseResponse(page)
    const unique = items(rawItems).filter(item => {
      const key = `${item.kind}:${item.id}`
      if (seen.has(key)) return false
      seen.add(key)
      return true
    })
    return {
      items: unique,
      next: continuation
        ? async () => {
            const nextPage = typeof continuation === 'string'
              ? await yt.actions.execute('/browse', { client: 'YTMUSIC', continuation, parse: true })
              : await continuation.endpoint.call(yt.actions, { client: 'YTMUSIC', parse: true })
            return wrap(nextPage)
          }
        : undefined,
    }
  }
  const initial = await yt.actions.execute('/browse', {
    browseId: 'FEmusic_library_landing',
    client: 'YTMUSIC',
    parse: true,
  })
  return wrap(initial)
}

export async function getCollection(id: string, kind: 'album' | 'playlist'): Promise<Collection> {
  const yt = await getYT()
  if (kind === 'playlist' && isUploadsPlaylistId(id)) {
    return fetchChannelUploadsCollection(yt, id)
  }
  if (kind === 'album') {
    // сырой ответ ради того, что youtubei.js теряет: «серые» строки (трек недоступен в регионе)
    const res = await yt.actions.execute('/browse', { browseId: id, client: 'YTMUSIC', parse: false })
    const a: any = new YTMusic.Album(res)
    const raw: any[] = findAll(res.data, 'musicResponsiveListItemRenderer')
    const greyed = new Set<string>(raw
      .filter(r => r.musicItemRendererDisplayPolicy === 'MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT')
      .map(r => r.playlistItemData?.videoId))
    // у «серой» строки нет ни кнопки воспроизведения, ни ссылки, и youtubei.js не находит её id: он есть только
    // в playlistItemData. Строки альбома в сыром и разобранном ответе идут в одном порядке
    ;(a.contents ?? []).forEach((x: any, i: number) => { x.video_id ??= raw[i]?.playlistItemData?.videoId })
    const h = a.header ?? {}
    const cover = bestThumb(h.thumbnail)
    const artist = text(h.strapline_text_one)
    // у строк альбома артиста обычно нет, ссылки на него есть только в шапке
    const artists = (h.strapline_text_one?.runs ?? [])
      .filter((r: any) => r.endpoint?.payload?.browseId?.startsWith('UC'))
      .map((r: any) => ({ name: r.text, id: r.endpoint.payload.browseId }))
    return {
      id, kind,
      title: text(h.title),
      subtitle: artist,
      artists,
      meta: [text(h.subtitle), text(h.second_subtitle)].filter(Boolean).join(' • '),
      thumbnail: cover,
      tracks: { items: await albumTracks(a.contents ?? [], { artist, artists, artistId: artists[0]?.id, album: text(h.title), albumId: id, thumbnail: cover }, greyed) },
      ...headerActions(h),
    }
  }
  const p: any = await yt.music.getPlaylist(id)
  const h = p.header ?? {}
  const wrap = (pl: any): Page<Track> => ({
    items: tracks(pl.items ?? pl.contents),
    next: pl.has_continuation ? async () => wrap(await pl.getContinuation()) : undefined,
  })
  return {
    id, kind,
    title: text(h.title),
    subtitle: clean(text(h.strapline_text_one ?? h.author?.name)),
    meta: [text(h.subtitle), text(h.second_subtitle)].filter(Boolean).join(' • '),
    thumbnail: bestThumb(h.thumbnail),
    tracks: wrap(p),
    // у «Top songs» артиста «Save to library» и «Pin» YouTube принимает, но пользователю непонятно, что они делают: убраны по просьбе
    ...(artistSongLists.has(id) ? {} : headerActions(h)),
  }
}

// «Top songs» артиста узнаётся только по тому, что его открыли со страницы артиста: в ответе это обычный плейлист
const artistSongLists = new Set<string>()

// шапка альбома/плейлиста: ToggleButton «Save to library» (likeEndpoint на playlistId) и меню с «Pin to Listen again»
function headerActions(h: any): Pick<Collection, 'library' | 'pinned' | 'pin'> {
  const buttons: any[] = h.buttons ?? []
  const save = buttons.find(b => b.type === 'ToggleButton' && b.endpoint?.payload?.target?.playlistId)
  return {
    library: save && { playlistId: save.endpoint.payload.target.playlistId, saved: !!save.is_toggled },
    ...pinOf(buttons.find(b => b.type === 'Menu')),
  }
}

const LIBRARY = 'Your Likes'

function parseMusicArtist(id: string, res: any, yt: Awaited<ReturnType<typeof getYT>>): ArtistPage {
  const a: any = new YTMusic.Artist(res, yt.actions)
  const h = a.header ?? {}
  const raw = res.data.header
  const sections: any[] = a.sections ?? []
  const top = sections.find(s => s.type === 'MusicShelf')
  const sub = h.subscription_button
  const visualSub = raw?.musicVisualHeaderRenderer?.subscriptionButton?.subscribeButtonRenderer
  const songs = top?.endpoint?.payload?.browseId
  if (songs) artistSongLists.add(songs)
  const heroThumb = bestThumb(h.thumbnail) || bestThumb(h.foreground_thumbnail)
  return {
    id,
    name: text(h.title),
    subtitle: rawText(findAll(raw, 'monthlyListenerCount')[0]),
    // баннер отдается уже обрезанным до 2.4:1, а без -p приходит исходник целиком (обычно около 2:1): кадрирует шапка страницы
    thumbnail: heroThumb.replace(/=w\d+-h\d+(-p)?/, '=w1440-h1440'),
    description: clean(text(h.description)) || undefined,
    views: rawText(findAll(res.data, 'musicDescriptionShelfRenderer')[0]?.subheader) || undefined,
    subscription: sub?.channel_id
      ? {
          channelId: sub.channel_id,
          subscribed: !!sub.subscribed,
          count: rawText(findAll(raw, 'shortSubscriberCountText')[0]),
        }
      : visualSub
        ? {
            channelId: isChannelId(visualSub.channelId) ? visualSub.channelId : id,
            subscribed: !!visualSub.subscribed,
            count: rawText(visualSub.shortSubscriberCountText) || rawText(visualSub.subscriberCountText),
          }
        : undefined,
    topSongs: items(top?.contents).map(i => ({ ...i, views: i.views ?? countOf(i.subtitle) })),
    songs,
    shuffle: h.play_button?.endpoint?.payload?.playlistId,
    radio: h.start_radio_button?.endpoint?.payload?.playlistId,
    shelves: sections.filter(s => s !== top).map(toShelf).filter((s): s is Shelf => !!s)
      // «From your library» на странице артиста: его песни из библиотеки пользователя (лайкнутые и добавленные)
      .map(s => (s.title === 'From your library' ? { ...s, title: LIBRARY, more: s.more && { ...s.more, title: LIBRARY } } : s)),
  }
}

export async function getArtist(id: string): Promise<ArtistPage> {
  const yt = await getYT()
  // сырой ответ нужен ради того, что youtubei.js теряет: месячная аудитория, число подписчиков, просмотры из About
  let res: any = null
  let browseError: unknown = null
  try {
    res = await yt.actions.execute('/browse', { browseId: id, client: 'YTMUSIC', parse: false })
  } catch (e) {
    browseError = e
  }

  if (!res) {
    if (isChannelId(id)) return fetchYouTubeChannelProfile(yt, id)
    throw browseError
  }

  // Сначала используем нативный ответ YT Music (сохраняет баннер и чистую полку Videos без Shorts);
  // WEB-фолбэк нужен только если у обычного канала в YT Music нет ни одной полки/видео или парсер упал.
  const raw = res.data?.header
  try {
    const page = parseMusicArtist(id, res, yt)
    if (
      isChannelId(id) &&
      !raw?.musicImmersiveHeaderRenderer &&
      (!page.name || (!page.topSongs.length && !page.shelves.length))
    ) {
      return await fetchYouTubeChannelProfile(yt, id, raw?.musicVisualHeaderRenderer).catch(() => page)
    }
    return page
  } catch (err) {
    if (isChannelId(id) && !raw?.musicImmersiveHeaderRenderer) {
      return fetchYouTubeChannelProfile(yt, id, raw?.musicVisualHeaderRenderer)
    }
    throw err
  }
}

/** Радио артиста: его микс от YouTube, а если микса нет, радио от первой песни */
export async function getArtistRadio(a: ArtistPage): Promise<Page<Track>> {
  if (a.radio) return getPlaylistQueue(a.radio, false)
  const seed = a.topSongs[0]?.track
  return { items: seed ? [seed, ...await getRadio(seed.videoId)] : [] }
}

/** Подписка на канал артиста */
export async function setSubscribed(channelId: string, subscribed: boolean): Promise<void> {
  const yt = await getYT()
  await yt.actions.execute(subscribed ? '/subscription/subscribe' : '/subscription/unsubscribe', { channelIds: [channelId], client: 'YTMUSIC' })
}

/** Радио от трека: продолжение очереди, когда она кончилась */
export async function getRadio(videoId: string): Promise<Track[]> {
  const yt = await getYT()
  const panel: any = await yt.music.getUpNext(videoId, true)
  return tracks(panel.contents).filter(t => t.videoId !== videoId)
}

// --- чего нет в строке трека

/** Тот же трек строкой панели очереди (/next). youtubei.js берёт альбом из колонки строки, только если YouTube привязал
 *  к названию MPRE-ссылку, а в «Top songs» артиста её нет; у сохранённых треков бывает не быть токенов «Pin to Listen again».
 *  В панели есть и альбом, и меню с токенами. null: YouTube трек в панели не вернул */
export async function getPanelTrack(videoId: string): Promise<Track | null> {
  const yt = await getYT()
  const panel: any = await yt.music.getUpNext(videoId, false)
  return toTrack(panel.contents?.find((x: any) => x.video_id === videoId))
}

/** id альбома трека: из строки, а если его там нет, из панели */
export const resolveAlbum = async (track: Track): Promise<string | undefined> =>
  track.albumId ?? (await getPanelTrack(track.videoId))?.albumId

/** Определяет channelId (UC...) автора/загрузчика трека по videoId. */
export async function resolveArtistChannelId(artistName: string, videoId: string): Promise<string | null> {
  const yt = await getYT()
  return resolveUploaderChannelId(artistName, videoId, {
    yt,
    getPanelTrack,
    fetchFn: nativeFetch,
  })
}

/** Ищет обычный YouTube-канал по точному имени или @handle. */
export async function resolveChannelByName(name: string): Promise<string | null> {
  const yt = await getYT()
  return resolveYtChannelByName(name, yt, nativeFetch)
}

// кнопка Shuffle плейлиста в YT Music: тот же /next, но порядок перемешивает сервер
const SHUFFLE_PARAMS = 'wAEB8gECKAE='

/** Очередь плейлиста от YouTube страницами по ~50: весь список (4к лайков) не нужно тянуть, чтобы начать играть */
export async function getPlaylistQueue(playlistId: string, shuffle: boolean): Promise<Page<Track>> {
  const yt = await getYT()
  if (isUploadsPlaylistId(playlistId)) {
    return fetchChannelUploadsQueue(yt, playlistId, shuffle)
  }
  const body = { isAudioOnly: true, enablePersistentPlaylistPanel: true, client: 'YTMUSIC', parse: true } as const
  const wrap = (p: any): Page<Track> => ({
    items: tracks(p?.contents),
    next: p?.continuation ? async () => wrap((await yt.actions.execute('/next', { ...body, continuation: p.continuation })).continuation_contents) : undefined,
  })
  const r = await yt.actions.execute('/next', { ...body, playlistId: playlistId.replace(/^VL/, ''), params: shuffle ? SHUFFLE_PARAMS : undefined })
  return wrap(r.contents_memo?.getType(YTNodes.PlaylistPanel)[0])
}

// --- состояние лайка

// Состояние всех строк: кэш в localStorage + постраничная догрузка VLLM + лайки из ответов потоков/списков.
// Живет до конца сессии, а после setLike меняется на месте.
const LIKED_PLAYLIST = 'VLLM'
const LIKED_STORAGE_KEY = 'gm_yt_liked_ids'
const MAX_LIKED_PAGES = 50
const safeStorage = () => (typeof localStorage !== 'undefined' ? localStorage : null)

let likedIds = loadStoredLikedIds(safeStorage(), LIKED_STORAGE_KEY)
let likedLoaded = false
let likedFetch: Promise<void> | null = null
let likedRun = 0
const observedYtLikedIds = new Set<string>()
const localLikeMutations = new Map<string, boolean>()
const likeRequestSeq = new Map<string, number>()
const likedListeners = new Set<() => void>()
let likedSaveTimer: ReturnType<typeof setTimeout> | null = null
let likedSaveDirty = false
const pendingObserved = new Set<string>()
let observedFlushQueued = false

function flushLikedStorage() {
  if (!likedSaveDirty) return
  likedSaveDirty = false
  if (likedSaveTimer) {
    clearTimeout(likedSaveTimer)
    likedSaveTimer = null
  }
  saveStoredLikedIds(safeStorage(), LIKED_STORAGE_KEY, likedIds)
}

function scheduleLikedStorage(immediate = false) {
  likedSaveDirty = true
  if (immediate) {
    flushLikedStorage()
    return
  }
  if (likedSaveTimer) return
  likedSaveTimer = setTimeout(() => {
    likedSaveTimer = null
    flushLikedStorage()
  }, 500)
}

if (typeof window !== 'undefined') {
  window.addEventListener('pagehide', flushLikedStorage)
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') flushLikedStorage()
  })
}

// снимок меняется ссылкой: useSyncExternalStore перерисовывает подписчиков только по новому объекту
const publishLiked = (ids: Set<string>, persist: boolean | 'immediate' = false) => {
  if (setsEqual(likedIds, ids)) {
    if (persist) scheduleLikedStorage(persist === 'immediate')
    return
  }
  likedIds = ids
  if (persist) scheduleLikedStorage(persist === 'immediate')
  likedListeners.forEach(l => l())
}
export const subscribeLiked = (l: () => void) => { likedListeners.add(l); return () => { likedListeners.delete(l) } }

function flushObservedLiked() {
  observedFlushQueued = false
  if (pendingObserved.size === 0) return
  let changed = false
  for (const id of pendingObserved) {
    if (!likedIds.has(id) && localLikeMutations.get(id) !== false) {
      changed = true
      break
    }
  }
  if (!changed) {
    pendingObserved.clear()
    return
  }
  const next = new Set(likedIds)
  for (const id of pendingObserved) {
    if (localLikeMutations.get(id) !== false) next.add(id)
  }
  pendingObserved.clear()
  publishLiked(next, true)
}

/** Наблюденный лайк с YouTube (альбом, поиск, страница артиста): батчится в микротаске, не дергает DOM на каждый трек */
export function observeLiked(videoId: string, likeTargetId?: string): void {
  if (!videoId) return
  if (localLikeMutations.get(videoId) === false) return
  if (likeTargetId && localLikeMutations.get(likeTargetId) === false) return

  let added = false
  observedYtLikedIds.add(videoId)
  if (!likedIds.has(videoId)) {
    pendingObserved.add(videoId)
    added = true
  }
  if (likeTargetId && likeTargetId !== videoId) {
    observedYtLikedIds.add(likeTargetId)
    if (!likedIds.has(likeTargetId)) {
      pendingObserved.add(likeTargetId)
      added = true
    }
  }
  if (!added || observedFlushQueued) return
  observedFlushQueued = true
  queueMicrotask(flushObservedLiked)
}

/** Пакетная фиксация YT-лайков из результатов поиска и подсказок */
export function observeTrackLikes(list: readonly Track[]): void {
  const toAdd: string[] = []
  for (const track of list) {
    if (track.liked !== true || !track.videoId) continue
    if (localLikeMutations.get(track.videoId) === false) continue
    if (track.likeTargetId && localLikeMutations.get(track.likeTargetId) === false) continue
    observedYtLikedIds.add(track.videoId)
    if (!likedIds.has(track.videoId)) toAdd.push(track.videoId)
    if (track.likeTargetId && track.likeTargetId !== track.videoId) {
      observedYtLikedIds.add(track.likeTargetId)
      if (!likedIds.has(track.likeTargetId)) toAdd.push(track.likeTargetId)
    }
  }
  if (!toAdd.length) return
  const next = new Set(likedIds)
  for (const id of toAdd) next.add(id)
  publishLiked(next, true)
}

/** Очистить YT-лайки при подтвержденном выходе / гостевом режиме (не на стартовой гонке до загрузки кук) */
export function clearLiked(): void {
  likedRun++
  likedFetch = null
  likedLoaded = false
  pendingObserved.clear()
  observedYtLikedIds.clear()
  localLikeMutations.clear()
  if (likedIds.size > 0) publishLiked(new Set(), 'immediate')
}

/** Плейлист лайков читаем постранично в фоне: первая страница публикуется сразу, остальные догружаются следом. */
export const loadLiked = () => likedFetch ??= (async () => {
  const run = ++likedRun
  try {
    const yt = await getYT()
    if (run !== likedRun) return
    if (!yt.session.logged_in) {
      // Не фиксируем пустой промис и не стираем кэш: куки AuthBridge могли еще не успеть подтянуться
      likedFetch = null
      return
    }
    const c = await getCollection(LIKED_PLAYLIST, 'playlist')
    if (run !== likedRun) return
    likedLoaded = true
    const fetched = new Set<string>()
    let page: Page<Track> | null = c.tracks
    let pages = 0
    let complete = false

    while (page && pages < MAX_LIKED_PAGES) {
      pages++
      const pageIds: string[] = []
      for (const item of page.items) {
        if (item.videoId) {
          pageIds.push(item.videoId)
          fetched.add(item.videoId)
        }
        if (item.likeTargetId && item.likeTargetId !== item.videoId) {
          pageIds.push(item.likeTargetId)
          fetched.add(item.likeTargetId)
        }
      }
      const hasNext = typeof page.next === 'function'
      complete = !hasNext
      publishLiked(
        mergeLikedPage(likedIds, pageIds, localLikeMutations, complete, fetched, observedYtLikedIds),
        complete ? 'immediate' : true,
      )
      if (!hasNext) break
      try {
        page = await page.next!()
      } catch {
        break
      }
      if (run !== likedRun) return
    }
  } catch {
    if (run === likedRun) likedFetch = null
  }
})()

/** Лайкнутые videoId для строк и меню. Первый вызов читает плейлист лайков один раз за сессию,
 *  дальше множество пополняется на месте. Неизменяемый: правьте состояние только через setLike */
export function useLikedSet(): ReadonlySet<string> {
  useEffect(() => { loadLiked() }, [])
  return useSyncExternalStore(subscribeLiked, () => likedIds)
}

/** Лайкнут ли трек по id: до загрузки плейлиста лайков опирается на кэш localStorage и наблюденные YT-лайки */
export const isLiked = (videoId: string): boolean => {
  if (localLikeMutations.has(videoId)) return localLikeMutations.get(videoId)!
  return likedIds.has(videoId)
}

/** Лайкнут ли объект трека: учитывает локальные мутации, кэш/VLLM, likeTargetId и факт track.liked с YouTube */
export const isTrackLiked = (track: Pick<Track, 'videoId' | 'likeTargetId' | 'liked'>): boolean =>
  resolveTrackLiked(track, likedIds, localLikeMutations)

/** Забыть кэш и перечитать плейлист лайков: смена аккаунта, обновление экрана. Прежние id
 *  остаются видны до ответа, чтобы сердечки не мигали. Логин и выход перезагружают приложение целиком */
export const invalidateLiked = (): void => { likedFetch = null; loadLiked() }

/** Лайк для toTrack/toItem: пока плейлист не пришел, состояние неизвестно, и «не лайкнуто» врать нельзя */
const likedIn = (videoId: string, likeTargetId?: string): boolean | undefined => {
  if (localLikeMutations.has(videoId)) return localLikeMutations.get(videoId)
  if (likeTargetId && localLikeMutations.has(likeTargetId)) return localLikeMutations.get(likeTargetId)
  if (likedIds.has(videoId) || (likeTargetId && likedIds.has(likeTargetId))) return true
  return likedLoaded ? false : undefined
}

/** Поставить или снять лайк в множестве без запроса: сервер уже знает (например, дизлайк снял его сам) */
export function setLikedLocal(videoId: string, liked: boolean, userAction = false): void {
  if (userAction) {
    localLikeMutations.set(videoId, liked)
  } else if (localLikeMutations.has(videoId) && localLikeMutations.get(videoId) !== liked) {
    // Не даем устаревшему ответу сервера перезаписать явный локальный клик пользователя
    return
  }
  if (liked) observedYtLikedIds.add(videoId)
  else observedYtLikedIds.delete(videoId)
  if (likedIds.has(videoId) === liked) return
  const ids = new Set(likedIds)
  liked ? ids.add(videoId) : ids.delete(videoId)
  publishLiked(ids, true)
}

/** Лайк песни или «Save to library» для альбома/плейлиста: один и тот же likeEndpoint */
export async function setLike(target: string | { playlistId: string }, liked: boolean): Promise<void> {
  const trackId = typeof target === 'string' ? target : null
  const prevLiked = trackId ? likedIds.has(trackId) : false
  const prevHasMutation = trackId ? localLikeMutations.has(trackId) : false
  const prevMutation = trackId ? localLikeMutations.get(trackId) : undefined
  const prevObserved = trackId ? observedYtLikedIds.has(trackId) : false
  const seq = trackId ? ((likeRequestSeq.get(trackId) ?? 0) + 1) : 0
  if (trackId) {
    likeRequestSeq.set(trackId, seq)
    setLikedLocal(trackId, liked, true)
  }
  try {
    const yt = await getYT()
    // не yt.interact.like: youtubei.js 17 шлет target строкой, сервер отвечает 400
    await yt.actions.execute(liked ? '/like/like' : '/like/removelike', {
      target: trackId ? { videoId: trackId } : target,
      client: 'YTMUSIC',
    })
  } catch (e) {
    if (trackId && likeRequestSeq.get(trackId) === seq) {
      if (prevHasMutation && prevMutation !== undefined) localLikeMutations.set(trackId, prevMutation)
      else localLikeMutations.delete(trackId)
      if (prevObserved) observedYtLikedIds.add(trackId)
      else observedYtLikedIds.delete(trackId)
      if (likedIds.has(trackId) !== prevLiked) {
        const ids = new Set(likedIds)
        prevLiked ? ids.add(trackId) : ids.delete(trackId)
        publishLiked(ids, true)
      }
    }
    throw e
  }
}

const pins = new EventTarget()

/** Закрепить/открепить в «Listen again». Главная отдаёт новое состояние только через 5-10 с,
 *  поэтому перезапрос сразу ничего не даст: сетка обновляется локально по событию onPinChange */
export async function setPinned(id: string, pin: NonNullable<MediaItem['pin']>, pinned: boolean): Promise<void> {
  const yt = await getYT()
  await yt.actions.execute('/feedback', { feedbackTokens: [pinned ? pin.pinToken : pin.unpinToken], client: 'YTMUSIC' })
  pins.dispatchEvent(new CustomEvent('change', { detail: { id, pinned } }))
}

export function onPinChange(fn: (id: string, pinned: boolean) => void) {
  const h = (e: Event) => fn((e as CustomEvent).detail.id, (e as CustomEvent).detail.pinned)
  pins.addEventListener('change', h)
  return () => pins.removeEventListener('change', h)
}

export async function dislike(videoId: string): Promise<void> {
  const yt = await getYT()
  await yt.actions.execute('/like/dislike', { target: { videoId }, client: 'YTMUSIC' })
}

/** Все вложенные объекты с данным ключом: у сырых ответов innertube глубина плавает */
export function findAll(node: any, key: string, out: any[] = []): any[] {
  if (node && typeof node === 'object') {
    for (const [k, v] of Object.entries(node)) {
      if (k === key) out.push(v)
      else findAll(v, key, out)
    }
  }
  return out
}

const rawText = (t: any): string => t?.simpleText ?? t?.runs?.map((r: any) => r.text).join('') ?? ''

export interface Account { name: string; avatar: string }

export async function getAccount(): Promise<Account | null> {
  const yt = await getYT()
  const res = await yt.actions.execute('/account/account_menu', { client: 'YTMUSIC', parse: false })
  const h = findAll(res.data, 'activeAccountHeaderRenderer')[0]
  if (!h) return null
  const url = bestThumb(h.accountPhoto?.thumbnails)
  const account = { name: text(h.accountName?.runs?.[0]?.text), avatar: await toDataUrl(url).catch(() => url) }
  savedAccount.set({ account })
  return account
}

// аватар хранится самой картинкой: по ссылке без сети он не откроется
async function toDataUrl(url: string) {
  const res = await CapacitorHttp.get({ url, responseType: 'blob' })
  const type = Object.entries(res.headers).find(([k]) => k.toLowerCase() === 'content-type')?.[1] ?? 'image/jpeg'
  return `data:${type};base64,${res.data}`
}

const savedAccount = persisted<{ account?: Account }>('gm-account', {})
/** Последний известный аккаунт: шапка и шторка показывают его и без сети */
export const useSavedAccount = () => savedAccount.use(v => v.account)
export const forgetAccount = () => savedAccount.set({})

export interface PlaylistOption { id: string; title: string; subtitle: string; thumbnail: string }

export async function getPlaylistOptions(videoId: string): Promise<PlaylistOption[]> {
  const yt = await getYT()
  const res = await yt.actions.execute('/playlist/get_add_to_playlist', { videoIds: [videoId], client: 'YTMUSIC', parse: false })
  return findAll(res.data, 'playlistAddToOptionRenderer')
    // «Liked Music» тут просто лайк, для него есть своя кнопка
    .filter(p => p.playlistId !== 'LM')
    .map(p => ({
      id: p.playlistId,
      title: p.title?.runs?.[0]?.text ?? '',
      subtitle: p.shortBylineText?.simpleText ?? p.shortBylineText?.runs?.map((r: any) => r.text).join('') ?? '',
      thumbnail: bestThumb(p.thumbnailRenderer?.musicThumbnailRenderer?.thumbnail?.thumbnails),
    }))
}

export async function addToPlaylist(playlistId: string, videoIds: string | string[]): Promise<void> {
  const yt = await getYT()
  await yt.actions.execute('/browse/edit_playlist', {
    playlistId,
    actions: [videoIds].flat().map(addedVideoId => ({ action: 'ACTION_ADD_VIDEO', addedVideoId })),
    client: 'YTMUSIC',
  })
}

/** Новый приватный плейлист, сразу с треками; отдаёт playlistId без префикса VL */
export async function createPlaylist(title: string, videoIds: string[] = []): Promise<string> {
  const yt = await getYT()
  const r = await yt.actions.execute('/playlist/create', { title, privacyStatus: 'PRIVATE', videoIds, client: 'YTMUSIC', parse: false })
  if (!r.data.playlistId) throw new Error(t('Could not create a playlist'))
  return r.data.playlistId as string
}

// --- Explore и страницы-подборки (New releases, Charts, Moods & genres)

// не через общий import: его строку правят параллельно
type Ref = import('../types').BrowseRef

export interface Mood { title: string; ref: Ref }
/** Секция страницы: полка, сетка всех элементов (wrap) или кнопки настроений */
export type Section = Shelf & { wrap?: boolean; moods?: Mood[] }

const refOf = (endpoint: any, title: string): Ref | undefined => {
  const p = endpoint?.payload
  return p?.browseId ? { browseId: p.browseId, params: p.params, title } : undefined
}

const toMood = (b: any): Mood | null => {
  const title = text(b.button_text)
  const ref = refOf(b.endpoint, title)
  return ref ? { title, ref } : null
}

function toSection(s: any): Section | null {
  const list: any[] = s.contents ?? s.items ?? []
  const title = clean(text(s.header?.title ?? s.title))
  const more = refOf(s.header?.more_content?.endpoint, title)
  const moods = list[0]?.type === 'MusicNavigationButton' ? list.map(toMood).filter((m): m is Mood => !!m) : []
  if (moods.length) return { title, items: [], layout: 'carousel', more, moods, wrap: s.type === 'Grid' }
  if (s.type === 'Grid') {
    const all = items(list)
    return all.length ? { title, items: all, layout: 'carousel', wrap: true } : null
  }
  return toShelf(s)
}

const sections = (list: any[] | undefined) => (list ?? []).map(toSection).filter((s): s is Section => !!s)

export async function getExplore(): Promise<{ buttons: Mood[]; sections: Section[] }> {
  const yt = await getYT()
  const e: any = await yt.music.getExplore()
  return {
    buttons: (e.top_buttons ?? []).map(toMood).filter(Boolean),
    sections: sections(e.sections),
  }
}

/** Любая страница browse: «More» полки, настроение, чарты */
export async function getBrowse({ browseId, params }: Ref): Promise<Section[]> {
  const yt = await getYT()
  const r: any = await yt.actions.execute('/browse', { browseId, params, client: 'YTMUSIC', parse: true })
  return sections(r.contents?.item().tabs?.[0]?.content?.contents)
}

/** Последний трек из истории аккаунта: её пишут все приложения под ним (этот телефон, десктоп, браузер), а отдельного
 *  «играет на другом устройстве» у YouTube Music нет. Страница истории: полки по дням («Today»), свежее сверху */
export async function getLastPlayed(): Promise<Track | null> {
  // гостю вместо истории приходит предложение войти
  if (!(await getYT()).session.logged_in) return null
  const days = await getBrowse({ browseId: 'FEmusic_history', title: '' })
  return days[0]?.items.find(i => i.track)?.track ?? null
}
