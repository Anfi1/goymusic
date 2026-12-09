import { albumItem, playlistCover, playlistId, trackItem } from './yandexItems.ts'
import { cover, yandexId } from './yandexTrack.ts'
import type {
  MediaItem,
  MediaKind,
  SearchFilter,
  SearchResponse,
  SearchSection,
  SearchSuggestionItem,
  SearchTopResult,
  Track,
  TrackArtist,
} from '../types.ts'

// --- Локальная история поиска

const HISTORY_KEY = 'gm-search-history'
const HISTORY_LIMIT = 10

interface StorageLike {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

const defaultStorage = (): StorageLike | null => (typeof localStorage !== 'undefined' ? localStorage : null)

export function getSearchHistory(storage: StorageLike | null = defaultStorage()): string[] {
  if (!storage) return []
  try {
    const raw = storage.getItem(HISTORY_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    return parsed.filter((x): x is string => typeof x === 'string' && x.trim().length > 0).slice(0, HISTORY_LIMIT)
  } catch {
    return []
  }
}

export function addSearchHistory(query: string, storage: StorageLike | null = defaultStorage()): string[] {
  const q = query.trim()
  if (!q) return getSearchHistory(storage)
  const next = [q, ...getSearchHistory(storage).filter(h => h.toLowerCase() !== q.toLowerCase())].slice(0, HISTORY_LIMIT)
  if (storage) {
    try { storage.setItem(HISTORY_KEY, JSON.stringify(next)) } catch { /* квота */ }
  }
  return next
}

export function removeSearchHistory(query: string, storage: StorageLike | null = defaultStorage()): string[] {
  const next = getSearchHistory(storage).filter(h => h !== query)
  if (storage) {
    try {
      if (next.length) storage.setItem(HISTORY_KEY, JSON.stringify(next))
      else storage.removeItem(HISTORY_KEY)
    } catch { /* квота */ }
  }
  return next
}

export function clearSearchHistory(storage: StorageLike | null = defaultStorage()): string[] {
  if (storage) {
    try { storage.removeItem(HISTORY_KEY) } catch { /* квота */ }
  }
  return []
}

// --- Общие утилиты парсинга YouTube Music (поддерживают и узлы youtubei.js, и сырой JSON)

const PAGE_KINDS: Record<string, MediaKind> = {
  MUSIC_PAGE_TYPE_ARTIST: 'artist',
  MUSIC_PAGE_TYPE_USER_CHANNEL: 'artist',
  MUSIC_PAGE_TYPE_LIBRARY_ARTIST: 'artist',
  MUSIC_PAGE_TYPE_ALBUM: 'album',
  MUSIC_PAGE_TYPE_AUDIOBOOK: 'album',
  MUSIC_PAGE_TYPE_PLAYLIST: 'playlist',
  MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE: 'podcast',
}

const TYPE_LABELS: Record<string, { kind: MediaKind; label: string }> = {
  song: { kind: 'song', label: 'Song' },
  video: { kind: 'video', label: 'Video' },
  artist: { kind: 'artist', label: 'Artist' },
  profile: { kind: 'artist', label: 'Artist' },
  album: { kind: 'album', label: 'Album' },
  single: { kind: 'album', label: 'Single' },
  ep: { kind: 'album', label: 'EP' },
  playlist: { kind: 'playlist', label: 'Playlist' },
  'featured playlist': { kind: 'playlist', label: 'Playlist' },
  'community playlist': { kind: 'playlist', label: 'Playlist' },
  podcast: { kind: 'podcast', label: 'Podcast' },
}

const KIND_DEFAULT_LABEL: Record<MediaKind, string> = {
  song: 'Song',
  video: 'Video',
  artist: 'Artist',
  album: 'Album',
  playlist: 'Playlist',
  podcast: 'Podcast',
}

const SEPARATOR_RE = /^[\s\u2022\u00b7|,-]+$/
const SPLIT_SEP_RE = /\s*[\u2022\u00b7]\s*/
const DURATION_RE = /^\d+(:\d{2}){1,2}$/
const VIEWS_RE = /\d\s*\S*\s+(views?|plays?)$/i

const cleanStr = (s?: string): string => {
  const trimmed = (s ?? '').trim()
  return trimmed && trimmed !== 'N/A' ? trimmed : ''
}

function textOf(node: any): string {
  if (node == null) return ''
  if (typeof node === 'string') return cleanStr(node)
  if (typeof node.simpleText === 'string') return cleanStr(node.simpleText)
  if (Array.isArray(node.runs)) return cleanStr(node.runs.map((r: any) => r?.text ?? '').join(''))
  if (typeof node.text === 'string') return cleanStr(node.text)
  if (typeof node.toString === 'function') {
    const out = node.toString()
    if (out !== '[object Object]') return cleanStr(out)
  }
  return ''
}

function runsOf(node: any): any[] {
  if (!node) return []
  if (Array.isArray(node.runs)) return node.runs
  return []
}

function endpointPayload(ep: any): any {
  if (!ep) return undefined
  if (ep.payload && Object.keys(ep.payload).length) return ep.payload
  return ep.watchEndpoint ?? ep.browseEndpoint ?? ep.watchPlaylistEndpoint ?? ep.searchEndpoint ?? ep.command?.watchPlaylistEndpoint ?? ep.command?.watchEndpoint ?? ep.command?.browseEndpoint
}

function pageTypeOf(ep: any): string | undefined {
  const p = endpointPayload(ep)
  return p?.browseEndpointContextSupportedConfigs?.browseEndpointContextMusicConfig?.pageType
}

function videoTypeOf(ep: any): string | undefined {
  const p = endpointPayload(ep)
  return p?.watchEndpointMusicSupportedConfigs?.watchEndpointMusicConfig?.musicVideoType
}

function bestThumb(node: any): string {
  const list: any[] =
    node?.contents ??
    node?.thumbnails ??
    node?.musicThumbnailRenderer?.thumbnail?.thumbnails ??
    node?.thumbnail?.thumbnails ??
    (Array.isArray(node) ? node : [])
  const best = [...list].sort((a: any, b: any) => (b?.width ?? 0) - (a?.width ?? 0))[0]?.url ?? ''
  return best ? best.replace(/=w\d+-h\d+/, '=w544-h544') : ''
}

function parseSeconds(s: string): number {
  return DURATION_RE.test(s) ? s.split(':').reduce((acc, part) => acc * 60 + Number(part), 0) : 0
}

function kindFromBrowseId(id?: string): MediaKind | undefined {
  if (!id) return undefined
  if (id.startsWith('UC') || id.startsWith('MPLA')) return 'artist'
  if (id.startsWith('MPRE') || id.startsWith('FEmusic_library_privately_owned_release')) return 'album'
  if (id.startsWith('VL') || id.startsWith('PL') || id.startsWith('RD') || id.startsWith('OLAK')) return 'playlist'
  if (id.startsWith('MPSP')) return 'podcast'
  return undefined
}

function extractSubtitleParts(node: any): {
  typeHint?: { kind: MediaKind; label: string }
  parts: string[]
  artists: TrackArtist[]
  album?: { name: string; id: string }
  duration: number
  views?: string
} {
  const runs = runsOf(node)
  const artists: TrackArtist[] = []
  let album: { name: string; id: string } | undefined
  const rawParts: string[] = []

  if (runs.length) {
    for (const r of runs) {
      const txt = cleanStr(r?.text)
      if (!txt || SEPARATOR_RE.test(txt)) continue
      const ep = r?.endpoint ?? r?.navigationEndpoint
      const payload = endpointPayload(ep)
      const browseId: string | undefined = payload?.browseId
      const pType = pageTypeOf(ep)
      if (browseId && (browseId.startsWith('UC') || pType === 'MUSIC_PAGE_TYPE_ARTIST' || pType === 'MUSIC_PAGE_TYPE_USER_CHANNEL')) {
        artists.push({ name: txt, id: browseId })
      } else if (browseId && (browseId.startsWith('MPR') || pType === 'MUSIC_PAGE_TYPE_ALBUM')) {
        album = { name: txt, id: browseId }
      }
      // Один run иногда содержит разделитель "Song • Artist"
      for (const piece of txt.split(SPLIT_SEP_RE)) {
        const cleaned = cleanStr(piece)
        if (cleaned) rawParts.push(cleaned)
      }
    }
  } else {
    const full = textOf(node)
    if (full) {
      for (const piece of full.split(SPLIT_SEP_RE)) {
        const cleaned = cleanStr(piece)
        if (cleaned) rawParts.push(cleaned)
      }
    }
  }

  let typeHint: { kind: MediaKind; label: string } | undefined
  const parts = [...rawParts]
  if (parts.length && TYPE_LABELS[parts[0].toLowerCase()]) {
    typeHint = TYPE_LABELS[parts.shift()!.toLowerCase()]
  }

  let duration = 0
  let views: string | undefined
  for (const p of parts) {
    if (!duration && DURATION_RE.test(p)) duration = parseSeconds(p)
    if (!views && VIEWS_RE.test(p)) views = p
  }

  return { typeHint, parts, artists, album, duration, views }
}

function menuItemsOf(menu: any): any[] {
  if (!menu) return []
  if (Array.isArray(menu.items)) return menu.items
  if (Array.isArray(menu.menuRenderer?.items)) return menu.menuRenderer.items
  return []
}

function extractLikeInfo(menu: any): { liked?: boolean; likeTargetId?: string } {
  if (!menu) return {}
  const topButtons: any[] =
    (Array.isArray(menu.top_level_buttons) ? menu.top_level_buttons : null) ??
    (Array.isArray(menu.menuRenderer?.topLevelButtons) ? menu.menuRenderer.topLevelButtons : null) ??
    []

  let liked: boolean | undefined
  let likeTargetId: string | undefined

  for (const rawBtn of topButtons) {
    const btn = rawBtn?.likeButtonRenderer ?? rawBtn
    if (!btn) continue
    const status = btn.like_status ?? btn.likeStatus
    const targetId = btn.target?.video_id ?? btn.target?.videoId
    if (typeof targetId === 'string' && targetId) likeTargetId ??= targetId
    if (status === 'LIKE') {
      liked = true
      if (typeof targetId === 'string' && targetId) likeTargetId = targetId
      break
    }
  }

  if (liked == null) {
    for (const entry of menuItemsOf(menu)) {
      const item = entry?.toggleMenuServiceItemRenderer ?? entry
      if (!item) continue
      const isToggle = item.type === 'ToggleMenuServiceItem' || !!entry?.toggleMenuServiceItemRenderer
      if (!isToggle) continue
      const icon: string = item.icon_type ?? item.defaultIcon?.iconType ?? ''
      if (icon === 'UNFAVORITE') {
        liked = true
        break
      }
      if (icon === 'FAVORITE' && (item.is_toggled === true || item.isToggled === true)) {
        liked = true
        break
      }
    }
  }

  return { liked, likeTargetId }
}

function extractMenuExtras(menu: any): {
  albumId?: string
  radioPlaylistId?: string
  shufflePlaylistId?: string
  liked?: boolean
  likeTargetId?: string
} {
  let albumId: string | undefined
  let radioPlaylistId: string | undefined
  let shufflePlaylistId: string | undefined

  for (const entry of menuItemsOf(menu)) {
    const item = entry?.menuNavigationItemRenderer ?? entry?.menuServiceItemRenderer ?? entry
    if (!item) continue
    const ep = item.endpoint ?? item.navigationEndpoint ?? item.serviceEndpoint
    const payload = endpointPayload(ep)
    const icon: string = item.icon_type ?? item.icon?.iconType ?? ''
    const browseId: string | undefined = payload?.browseId
    const playlistIdVal: string | undefined = payload?.playlistId

    if (!albumId && browseId && browseId.startsWith('MPRE')) albumId = browseId
    if (!radioPlaylistId && playlistIdVal && (icon === 'MIX' || icon === 'RADIO' || /radio/i.test(textOf(item.text)))) {
      radioPlaylistId = playlistIdVal
    }
    if (!shufflePlaylistId && playlistIdVal && (icon === 'MUSIC_SHUFFLE' || /shuffle/i.test(textOf(item.text)))) {
      shufflePlaylistId = playlistIdVal
    }
  }

  const { liked, likeTargetId } = extractLikeInfo(menu)
  return { albumId, radioPlaylistId, shufflePlaylistId, liked, likeTargetId }
}

function flexColumnTextNode(x: any, idx: number): any {
  const parsed = x?.flex_columns?.[idx]?.title
  if (parsed) return parsed
  return x?.flexColumns?.[idx]?.musicResponsiveListItemFlexColumnRenderer?.text
}

function fixedColumnTextNode(x: any, idx: number): any {
  const parsed = x?.fixed_columns?.[idx]?.title
  if (parsed) return parsed
  return x?.fixedColumns?.[idx]?.musicResponsiveListItemFixedColumnRenderer?.text
}

/** Разбирает MusicResponsiveListItem (youtubei.js) или сырой musicResponsiveListItemRenderer */
export function parseYouTubeListItem(rawNode: any): { item: MediaItem; label: string } | null {
  const x = rawNode?.musicResponsiveListItemRenderer ?? rawNode
  if (!x || typeof x !== 'object') return null
  // Игнорируем служебные узлы (Message и т.д.)
  if (x.type === 'Message' || x.messageRenderer) return null

  const titleNode = flexColumnTextNode(x, 0) ?? x.title
  const subtitleNode = flexColumnTextNode(x, 1) ?? x.subtitle
  const extraColNode = flexColumnTextNode(x, 2)
  const title = cleanStr(textOf(titleNode)) || cleanStr(x.name)
  if (!title) return null

  const overlayEp =
    x.overlay?.content?.endpoint ??
    x.overlay?.musicItemThumbnailOverlayRenderer?.content?.musicPlayButtonRenderer?.playNavigationEndpoint
  const titleEp = titleNode?.endpoint ?? titleNode?.runs?.[0]?.navigationEndpoint ?? titleNode?.runs?.[0]?.endpoint
  const itemEp = x.endpoint ?? x.navigationEndpoint

  const overlayPayload = endpointPayload(overlayEp)
  const titlePayload = endpointPayload(titleEp)
  const itemPayload = endpointPayload(itemEp)

  const isVideoItemType = x.item_type === 'song' || x.item_type === 'video' || x.item_type === 'non_music_track'
  const videoId: string | undefined =
    x.video_id ??
    x.playlistItemData?.videoId ??
    overlayPayload?.videoId ??
    titlePayload?.videoId ??
    itemPayload?.videoId ??
    (isVideoItemType && typeof x.id === 'string' ? x.id : undefined)
  const browseId: string | undefined =
    itemPayload?.browseId ??
    titlePayload?.browseId ??
    (typeof x.id === 'string' && !videoId ? x.id : undefined)

  const sub = extractSubtitleParts(subtitleNode)
  const extraParts = extractSubtitleParts(extraColNode)
  const pageType = pageTypeOf(itemEp) ?? pageTypeOf(titleEp)
  const videoType = videoTypeOf(overlayEp) ?? videoTypeOf(titleEp) ?? videoTypeOf(itemEp)

  let kind: MediaKind | undefined =
    (pageType ? PAGE_KINDS[pageType] : undefined) ??
    (x.item_type === 'library_artist' ? 'artist' : undefined) ??
    (x.item_type === 'podcast_show' ? 'podcast' : undefined) ??
    (x.item_type === 'non_music_track' ? 'video' : undefined) ??
    (['song', 'video', 'album', 'playlist', 'artist', 'podcast'].includes(x.item_type) ? (x.item_type as MediaKind) : undefined)

  if (!kind) {
    if (videoType === 'MUSIC_VIDEO_TYPE_ATV') kind = 'song'
    else if (videoType === 'MUSIC_VIDEO_TYPE_OMV' || videoType === 'MUSIC_VIDEO_TYPE_UGC') kind = 'video'
  }
  if (!kind && sub.typeHint) kind = sub.typeHint.kind
  if (!kind && browseId) kind = kindFromBrowseId(browseId)
  if (!kind && videoId) kind = 'song'
  if (!kind) return null

  // Исправляем несовпадение типа (как в desktop catalog.py)
  if (kind === 'album' && videoId && !browseId?.startsWith('MPR')) kind = 'song'
  if (kind === 'album' && browseId?.startsWith('UC')) kind = 'artist'

  const id = (kind === 'song' || kind === 'video') ? (videoId ?? (typeof x.id === 'string' ? x.id : '')) : (browseId ?? '')
  if (!id) return null

  const thumbnail = bestThumb(x.thumbnail ?? x.thumbnails)
  const label = sub.typeHint && sub.typeHint.kind === kind ? sub.typeHint.label : KIND_DEFAULT_LABEL[kind]
  const allParts = [...sub.parts, ...extraParts.parts]
  const fallbackMeta = [
    cleanStr(x.author?.name ?? (typeof x.author === 'string' ? x.author : '')),
    cleanStr(x.year),
    cleanStr(x.item_count),
    cleanStr(x.subscribers),
  ].filter(Boolean)
  const cleanSubtitle = (allParts.length ? allParts : fallbackMeta).join(', ')

  if (kind === 'song' || kind === 'video') {
    const parsedArtists: TrackArtist[] = (x.artists?.length ? x.artists : x.authors ?? [])
      .map((a: any) => ({ name: cleanStr(a?.name), id: a?.channel_id ?? a?.id }))
      .filter((a: TrackArtist) => !!a.name)
    const artists = parsedArtists.length ? parsedArtists : sub.artists
    const fallbackArtist = allParts.find(p => !DURATION_RE.test(p) && !VIEWS_RE.test(p) && p !== sub.album?.name) ?? ''
    const artist = artists.map(a => a.name).join(', ') || fallbackArtist
    const menuExtras = extractMenuExtras(x.menu)
    const duration =
      parseSeconds(cleanStr(x.duration?.text)) ||
      sub.duration ||
      extraParts.duration ||
      parseSeconds(textOf(fixedColumnTextNode(x, 0)))

    const track: Track = {
      videoId: id,
      title,
      artist,
      artistId: artists[0]?.id,
      artists: artists.length ? artists : undefined,
      album: cleanStr(x.album?.name) || sub.album?.name || extraParts.album?.name || undefined,
      albumId: x.album?.id ?? sub.album?.id ?? extraParts.album?.id ?? menuExtras.albumId,
      thumbnail,
      duration,
      liked: menuExtras.liked,
      likeTargetId: menuExtras.likeTargetId,
    }
    const views = sub.views ?? extraParts.views
    return {
      label,
      item: {
        kind,
        id,
        title,
        subtitle: cleanSubtitle || artist,
        thumbnail,
        track,
        liked: menuExtras.liked,
        views,
      },
    }
  }

  return {
    label,
    item: {
      kind,
      id,
      title,
      subtitle: cleanSubtitle,
      thumbnail,
    },
  }
}

/** Разбирает YouTube MusicCardShelf (или сырой musicCardShelfRenderer) в SearchTopResult */
export function parseYouTubeTopResult(rawCard: any): SearchTopResult | null {
  const card = rawCard?.musicCardShelfRenderer ?? rawCard
  if (!card || typeof card !== 'object') return null

  const title = textOf(card.title)
  if (!title) return null

  const onTapEp = card.on_tap ?? card.onTap
  const titleEp = card.title?.endpoint ?? card.title?.runs?.[0]?.endpoint ?? card.title?.runs?.[0]?.navigationEndpoint
  const overlayEp =
    card.thumbnail_overlay?.content?.endpoint ??
    card.thumbnailOverlay?.musicItemThumbnailOverlayRenderer?.content?.musicPlayButtonRenderer?.playNavigationEndpoint

  const onTapPayload = endpointPayload(onTapEp)
  const titlePayload = endpointPayload(titleEp)
  const overlayPayload = endpointPayload(overlayEp)

  // Быстрые кнопки карточки (Play, Shuffle, Radio)
  const buttons: any[] = Array.isArray(card.buttons) ? card.buttons : []
  let playPlaylistId: string | undefined
  let radioPlaylistId: string | undefined
  let buttonVideoId: string | undefined
  for (const rawBtn of buttons) {
    const btn = rawBtn?.buttonRenderer ?? rawBtn
    if (!btn) continue
    const ep = btn.endpoint ?? btn.command ?? btn.navigationEndpoint ?? btn.serviceEndpoint
    const payload = endpointPayload(ep)
    const icon: string = btn.icon_type ?? btn.icon?.iconType ?? ''
    const labelText = textOf(btn.text).toLowerCase()
    if (icon === 'MIX' || icon === 'RADIO' || labelText.includes('radio')) {
      if (payload?.playlistId) radioPlaylistId ??= payload.playlistId
    } else if (icon === 'PLAY_ARROW' || icon === 'MUSIC_SHUFFLE' || labelText === 'play' || labelText === 'shuffle') {
      if (payload?.playlistId) playPlaylistId ??= payload.playlistId
      if (payload?.videoId) buttonVideoId ??= payload.videoId
    }
  }

  const menuExtras = extractMenuExtras(card.menu)
  playPlaylistId ??= menuExtras.shufflePlaylistId
  radioPlaylistId ??= menuExtras.radioPlaylistId

  const sub = extractSubtitleParts(card.subtitle)
  const pageType = pageTypeOf(onTapEp) ?? pageTypeOf(titleEp)
  const videoType = videoTypeOf(onTapEp) ?? videoTypeOf(overlayEp)

  const videoId: string | undefined = onTapPayload?.videoId ?? overlayPayload?.videoId ?? titlePayload?.videoId ?? buttonVideoId
  const browseId: string | undefined = onTapPayload?.browseId ?? titlePayload?.browseId

  let kind: MediaKind | undefined = pageType ? PAGE_KINDS[pageType] : undefined
  if (!kind) {
    if (videoType === 'MUSIC_VIDEO_TYPE_ATV') kind = 'song'
    else if (videoType === 'MUSIC_VIDEO_TYPE_OMV' || videoType === 'MUSIC_VIDEO_TYPE_UGC') kind = 'video'
  }
  if (!kind && sub.typeHint) kind = sub.typeHint.kind
  if (!kind && browseId) kind = kindFromBrowseId(browseId)
  if (!kind && videoId) kind = 'song'
  if (!kind) return null

  if (kind === 'album' && videoId && !browseId?.startsWith('MPR')) kind = 'song'
  if (kind === 'album' && browseId?.startsWith('UC')) kind = 'artist'

  let id = (kind === 'song' || kind === 'video') ? videoId : browseId
  if (!id && kind === 'playlist') {
    const pl = playPlaylistId ?? radioPlaylistId
    if (pl) id = pl.startsWith('VL') ? pl : `VL${pl}`
  }
  if (!id) return null

  const thumbnail = bestThumb(card.thumbnail)
  const label = sub.typeHint && sub.typeHint.kind === kind ? sub.typeHint.label : KIND_DEFAULT_LABEL[kind]
  const meta = sub.parts.join(', ')

  let item: MediaItem
  if (kind === 'song' || kind === 'video') {
    const fallbackArtist = sub.parts.find(p => !DURATION_RE.test(p) && !VIEWS_RE.test(p) && p !== sub.album?.name) ?? ''
    const artist = sub.artists.map(a => a.name).join(', ') || fallbackArtist
    const track: Track = {
      videoId: id,
      title,
      artist,
      artistId: sub.artists[0]?.id,
      artists: sub.artists.length ? sub.artists : undefined,
      album: sub.album?.name,
      albumId: sub.album?.id ?? menuExtras.albumId,
      thumbnail,
      duration: sub.duration,
      liked: menuExtras.liked,
      likeTargetId: menuExtras.likeTargetId,
    }
    item = {
      kind,
      id,
      title,
      subtitle: meta || artist,
      thumbnail,
      track,
      liked: menuExtras.liked,
      views: sub.views,
    }
  } else {
    item = {
      kind,
      id,
      title,
      subtitle: meta,
      thumbnail,
    }
  }

  // Связанные элементы внутри карточки (например, топ-треки артиста)
  const relatedRaw: any[] = Array.isArray(card.contents) ? card.contents : []
  const related: MediaItem[] = []
  const seen = new Set<string>([`${item.kind}:${item.id}`])
  for (const child of relatedRaw) {
    const parsed = parseYouTubeListItem(child)
    if (!parsed) continue
    const key = `${parsed.item.kind}:${parsed.item.id}`
    if (seen.has(key)) continue
    seen.add(key)
    related.push(parsed.item)
    if (related.length >= 3) break
  }

  return {
    item,
    label,
    meta: meta || undefined,
    playPlaylistId,
    radioPlaylistId,
    related: related.length ? related : undefined,
  }
}

const SHELF_FILTER_MAP: Record<string, Exclude<SearchFilter, 'all'>> = {
  songs: 'song',
  videos: 'video',
  albums: 'album',
  artists: 'artist',
  playlists: 'playlist',
  'community playlists': 'playlist',
  'featured playlists': 'playlist',
}

const KIND_SECTION_TITLE: Record<MediaKind, { title: string; filter?: Exclude<SearchFilter, 'all'> }> = {
  song: { title: 'Songs', filter: 'song' },
  artist: { title: 'Artists', filter: 'artist' },
  album: { title: 'Albums', filter: 'album' },
  playlist: { title: 'Playlists', filter: 'playlist' },
  video: { title: 'Videos', filter: 'video' },
  podcast: { title: 'Podcasts' },
}

const ALL_SECTION_ORDER: MediaKind[] = ['song', 'artist', 'album', 'playlist', 'video', 'podcast']

/** Разбирает ответ yt.music.search(query) с учетом MusicCardShelf, MusicShelf и одиночных ItemSection */
export function parseYouTubeSearch(res: any, type: SearchFilter, query = ''): SearchResponse {
  const rawCorrection =
    cleanStr(textOf(res?.did_you_mean?.corrected_query)) ||
    cleanStr(textOf(res?.showing_results_for?.corrected_query))
  const correction = rawCorrection && rawCorrection.toLowerCase() !== query.trim().toLowerCase() ? rawCorrection : undefined

  const sectionsList: any[] = Array.isArray(res?.contents) ? res.contents : []
  let top: SearchTopResult | undefined
  const shelfSections: SearchSection[] = []
  const looseItems: MediaItem[] = []

  for (const node of sectionsList) {
    if (!node) continue
    if (node.type === 'MusicCardShelf' || node.musicCardShelfRenderer) {
      top ??= parseYouTubeTopResult(node) ?? undefined
      continue
    }
    if (node.type === 'MusicShelf' || node.musicShelfRenderer) {
      const shelf = node.musicShelfRenderer ?? node
      const title = textOf(shelf.title)
      const parsedItems = (shelf.contents ?? [])
        .map(parseYouTubeListItem)
        .filter((x: { item: MediaItem } | null): x is { item: MediaItem; label: string } => !!x)
        .map((x: { item: MediaItem }) => x.item)
      if (parsedItems.length) {
        shelfSections.push({
          title,
          filter: SHELF_FILTER_MAP[title.toLowerCase()],
          items: parsedItems,
        })
      }
      continue
    }
    if (node.type === 'ItemSection' || node.itemSectionRenderer) {
      const sec = node.itemSectionRenderer ?? node
      const parsedItems = (sec.contents ?? [])
        .map(parseYouTubeListItem)
        .filter((x: { item: MediaItem } | null): x is { item: MediaItem; label: string } => !!x)
        .map((x: { item: MediaItem }) => x.item)
      looseItems.push(...parsedItems)
    }
  }

  const topKey = top ? `${top.item.kind}:${top.item.id}` : ''

  if (type === 'all') {
    const seen = new Set<string>(topKey ? [topKey] : [])
    const sections: SearchSection[] = []

    for (const sec of shelfSections) {
      const unique = sec.items.filter(it => {
        const k = `${it.kind}:${it.id}`
        if (seen.has(k)) return false
        seen.add(k)
        return true
      })
      if (unique.length) sections.push({ ...sec, items: unique.slice(0, 5) })
    }

    // Нефильтрованный поиск YTM часто кладет результаты в одиночные ItemSection: группируем их по типу
    if (looseItems.length) {
      const byKind = new Map<MediaKind, MediaItem[]>()
      for (const it of looseItems) {
        const k = `${it.kind}:${it.id}`
        if (seen.has(k)) continue
        seen.add(k)
        const arr = byKind.get(it.kind) ?? []
        if (arr.length < 5) {
          arr.push(it)
          byKind.set(it.kind, arr)
        }
      }
      for (const k of ALL_SECTION_ORDER) {
        const group = byKind.get(k)
        if (!group?.length) continue
        const meta = KIND_SECTION_TITLE[k]
        const existing = sections.find(s => s.filter === meta.filter && meta.filter != null)
        if (existing) {
          existing.items = [...existing.items, ...group].slice(0, 5)
        } else {
          sections.push({ title: meta.title, filter: meta.filter, items: group })
        }
      }
    }

    return {
      top,
      correction,
      sections,
      items: sections.flatMap(s => s.items),
    }
  }

  // Фильтрованный поиск: плоский список + top, только если его тип совпадает с фильтром
  const matchedTop = top && top.item.kind === type ? top : undefined
  const seen = new Set<string>(matchedTop ? [`${matchedTop.item.kind}:${matchedTop.item.id}`] : [])
  const flat: MediaItem[] = []
  for (const it of [...shelfSections.flatMap(s => s.items), ...looseItems]) {
    const k = `${it.kind}:${it.id}`
    if (seen.has(k)) continue
    seen.add(k)
    flat.push(it)
  }

  return {
    top: matchedTop,
    correction,
    items: flat,
  }
}

/** Разбирает подсказки YouTube Music: как SearchSuggestionsSection[] из youtubei.js, так и сырой ответ /music/get_search_suggestions */
export function parseYouTubeRichSuggestions(input: any): SearchSuggestionItem[] {
  const sections: any[] = Array.isArray(input)
    ? input
    : Array.isArray(input?.contents)
      ? input.contents.map((c: any) => c?.searchSuggestionsSectionRenderer ?? c)
      : []

  const queries: Extract<SearchSuggestionItem, { kind: 'query' }>[] = []
  const entities: Extract<SearchSuggestionItem, { kind: 'entity' }>[] = []
  const seenQueries = new Set<string>()
  const seenEntities = new Set<string>()

  for (const sec of sections) {
    const list: any[] = sec?.contents ?? []
    for (const entry of list) {
      if (!entry) continue

      // 1. Сырой или разобранный текстовый запрос / история
      const rawHistory = entry.historySuggestionRenderer
      const rawQuery = entry.searchSuggestionRenderer
      if (rawHistory || rawQuery) {
        const node = rawHistory ?? rawQuery
        const qText =
          cleanStr(node.navigationEndpoint?.searchEndpoint?.query) ||
          textOf(node.suggestion)
        if (qText && !seenQueries.has(qText.toLowerCase())) {
          seenQueries.add(qText.toLowerCase())
          queries.push({ kind: 'query', text: qText, fromHistory: !!rawHistory })
        }
        continue
      }

      if (entry.type === 'SearchSuggestion' || entry.type === 'HistorySuggestion' || entry.suggestion) {
        const qText =
          cleanStr(entry.endpoint?.payload?.query) ||
          textOf(entry.suggestion)
        if (qText && !seenQueries.has(qText.toLowerCase())) {
          seenQueries.add(qText.toLowerCase())
          queries.push({ kind: 'query', text: qText, fromHistory: entry.type === 'HistorySuggestion' })
        }
        continue
      }

      // 2. Богатая карточка сущности (MusicResponsiveListItem / musicResponsiveListItemRenderer)
      if (entry.type === 'MusicResponsiveListItem' || entry.musicResponsiveListItemRenderer) {
        const parsed = parseYouTubeListItem(entry)
        if (parsed) {
          const key = `${parsed.item.kind}:${parsed.item.id}`
          if (!seenEntities.has(key)) {
            seenEntities.add(key)
            entities.push({ kind: 'entity', item: parsed.item, label: parsed.label })
          }
        }
      }
    }
  }

  return [...queries, ...entities]
}

// --- Чистые парсеры Яндекс Музыки (/search best + sections и /search/suggest best + suggestions)

type TrackCountFormatter = (n: number) => string
const defaultTrackCount: TrackCountFormatter = n => `${n} tracks`

const yandexArtistItem = (a: any): MediaItem => ({
  kind: 'artist',
  id: yandexId(a.id),
  title: a.name ?? '',
  subtitle: Array.isArray(a.genres) && a.genres.length ? a.genres.slice(0, 2).join(', ') : '',
  thumbnail: cover(a.cover?.uri || a.ogImage),
})

const yandexPlaylistItem = (p: any, formatTrackCount: TrackCountFormatter): MediaItem => ({
  kind: 'playlist',
  id: playlistId(p),
  title: p.title ?? '',
  subtitle: p.owner?.name || (typeof p.trackCount === 'number' ? formatTrackCount(p.trackCount) : ''),
  thumbnail: playlistCover(p),
})

/** Разбирает объект best из ответов Яндекса /search и /search/suggest */
export function parseYandexBest(best: any, formatTrackCount: TrackCountFormatter = defaultTrackCount): SearchTopResult | null {
  if (!best || typeof best !== 'object' || !best.result) return null
  const r = best.result
  switch (best.type) {
    case 'track': {
      if (r.id == null) return null
      const item = trackItem(r)
      const meta = [item.track?.artist, item.track?.album].filter(Boolean).join(', ')
      return { item, label: 'Song', meta: meta || undefined }
    }
    case 'artist': {
      if (r.id == null || !r.name) return null
      const item = yandexArtistItem(r)
      const tracksCount = typeof r.counts?.tracks === 'number' && r.counts.tracks > 0 ? formatTrackCount(r.counts.tracks) : ''
      const meta = item.subtitle || tracksCount || undefined
      return { item, label: 'Artist', meta }
    }
    case 'album': {
      if (r.id == null || !r.title) return null
      const item = albumItem(r)
      const label = r.type === 'single' ? 'Single' : 'Album'
      return { item, label, meta: item.subtitle || undefined }
    }
    case 'playlist': {
      if (r.uid == null || r.kind == null || !r.title) return null
      const item = yandexPlaylistItem(r, formatTrackCount)
      const parts = [r.owner?.name, typeof r.trackCount === 'number' ? formatTrackCount(r.trackCount) : ''].filter(Boolean)
      return { item, label: 'Playlist', meta: parts.join(', ') || undefined }
    }
    default:
      return null
  }
}

const YANDEX_FILTER_BUCKET: Partial<Record<Exclude<SearchFilter, 'all'>, { key: string; map: (x: any, fmt: TrackCountFormatter) => MediaItem }>> = {
  song: { key: 'tracks', map: x => trackItem(x) },
  artist: { key: 'artists', map: x => yandexArtistItem(x) },
  album: { key: 'albums', map: x => albumItem(x) },
  playlist: { key: 'playlists', map: (x, fmt) => yandexPlaylistItem(x, fmt) },
}

/** Разбирает ответ Яндекс Музыки /search (type=all или конкретный тип) */
export function parseYandexSearch(
  r: any,
  type: SearchFilter,
  query = '',
  formatTrackCount: TrackCountFormatter = defaultTrackCount,
): SearchResponse {
  if (!r || typeof r !== 'object') return { items: [] }

  const rawCorrection = cleanStr(r.misspellResult)
  const correction = rawCorrection && rawCorrection.toLowerCase() !== query.trim().toLowerCase() ? rawCorrection : undefined
  const best = parseYandexBest(r.best, formatTrackCount) ?? undefined

  if (type === 'all') {
    const topKey = best ? `${best.item.kind}:${best.item.id}` : ''
    const seen = new Set<string>(topKey ? [topKey] : [])
    const defs: { key: string; title: string; filter: Exclude<SearchFilter, 'all'>; map: (x: any) => MediaItem }[] = [
      { key: 'tracks', title: 'Songs', filter: 'song', map: x => trackItem(x) },
      { key: 'artists', title: 'Artists', filter: 'artist', map: x => yandexArtistItem(x) },
      { key: 'albums', title: 'Albums', filter: 'album', map: x => albumItem(x) },
      { key: 'playlists', title: 'Playlists', filter: 'playlist', map: x => yandexPlaylistItem(x, formatTrackCount) },
    ]
    const sections: SearchSection[] = []
    for (const def of defs) {
      const rawList: any[] = r[def.key]?.results ?? []
      const mapped = rawList
        .map(def.map)
        .filter(it => {
          const k = `${it.kind}:${it.id}`
          if (seen.has(k)) return false
          seen.add(k)
          return true
        })
        .slice(0, 5)
      if (mapped.length) sections.push({ title: def.title, filter: def.filter, items: mapped })
    }
    return {
      top: best,
      correction,
      sections,
      items: sections.flatMap(s => s.items),
    }
  }

  const bucket = YANDEX_FILTER_BUCKET[type]
  if (!bucket) return { items: [] }
  const matchedTop = best && best.item.kind === type ? best : undefined
  const topKey = matchedTop ? `${matchedTop.item.kind}:${matchedTop.item.id}` : ''
  const rawList: any[] = r[bucket.key]?.results ?? []
  const items = rawList
    .map(x => bucket.map(x, formatTrackCount))
    .filter(it => !topKey || `${it.kind}:${it.id}` !== topKey)

  return {
    top: matchedTop,
    correction,
    items,
  }
}

/** Разбирает ответ Яндекс Музыки /search/suggest: текстовые подсказки + best сущность */
export function parseYandexSuggestions(
  r: any,
  formatTrackCount: TrackCountFormatter = defaultTrackCount,
): SearchSuggestionItem[] {
  if (!r || typeof r !== 'object') return []
  const out: SearchSuggestionItem[] = []
  const seenQueries = new Set<string>()

  const suggestions: any[] = Array.isArray(r.suggestions) ? r.suggestions : []
  for (const s of suggestions) {
    const txt = cleanStr(typeof s === 'string' ? s : '')
    if (txt && !seenQueries.has(txt.toLowerCase())) {
      seenQueries.add(txt.toLowerCase())
      out.push({ kind: 'query', text: txt })
    }
  }

  const best = parseYandexBest(r.best, formatTrackCount)
  if (best) {
    out.push({ kind: 'entity', item: best.item, label: best.label })
  }

  return out
}

// --- Слияние локальной истории и подсказок API для экрана ввода

export function mergeSuggestions(
  input: string,
  history: string[],
  remote: SearchSuggestionItem[],
): SearchSuggestionItem[] {
  const q = input.trim().toLowerCase()
  const remoteQueries = remote.filter((s): s is Extract<SearchSuggestionItem, { kind: 'query' }> => s.kind === 'query')
  const remoteEntities = remote.filter((s): s is Extract<SearchSuggestionItem, { kind: 'entity' }> => s.kind === 'entity')

  const seen = new Set<string>()
  const mergedQueries: Extract<SearchSuggestionItem, { kind: 'query' }>[] = []

  // Локальная история по совпадению подстроки
  const matchedHistory = q ? history.filter(h => h.toLowerCase().includes(q)).slice(0, 3) : []
  for (const h of matchedHistory) {
    const key = h.toLowerCase()
    if (!seen.has(key)) {
      seen.add(key)
      mergedQueries.push({ kind: 'query', text: h, fromHistory: true })
    }
  }

  for (const rq of remoteQueries) {
    const key = rq.text.toLowerCase()
    if (!seen.has(key)) {
      seen.add(key)
      mergedQueries.push(rq)
    }
  }

  // Если есть карточки сущностей, ограничиваем текстовые подсказки, чтобы карточки были видны над клавиатурой
  const maxQueries = remoteEntities.length > 0 ? 4 : 8
  return [...mergedQueries.slice(0, maxQueries), ...remoteEntities.slice(0, 4)]
}

// --- Сетевые вызовы YouTube Music (ленивый импорт ./yt, чтобы чистые парсеры работали в node --test)

function collectSearchTracks(res: SearchResponse): Track[] {
  const out: Track[] = []
  if (res.top?.item.track) out.push(res.top.item.track)
  for (const rel of res.top?.related ?? []) {
    if (rel.track) out.push(rel.track)
  }
  for (const item of res.items) {
    if (item.track) out.push(item.track)
  }
  for (const sec of res.sections ?? []) {
    for (const item of sec.items) {
      if (item.track) out.push(item.track)
    }
  }
  return out
}

export async function searchYouTubeRich(query: string, type: SearchFilter): Promise<SearchResponse> {
  const [{ getYT }, { observeTrackLikes }] = await Promise.all([import('./yt'), import('./music')])
  const yt = await getYT()
  const res = type === 'all' ? await yt.music.search(query) : await yt.music.search(query, { type })
  const parsed = parseYouTubeSearch(res, type, query)
  observeTrackLikes(collectSearchTracks(parsed))
  return parsed
}

export async function getYouTubeRichSuggestions(query: string): Promise<SearchSuggestionItem[]> {
  const [{ getYT }, { observeTrackLikes }] = await Promise.all([import('./yt'), import('./music')])
  const yt = await getYT()
  const sections = await yt.music.getSearchSuggestions(query)
  const parsed = parseYouTubeRichSuggestions(sections)
  const tracks: Track[] = []
  for (const s of parsed) {
    if (s.kind === 'entity' && s.item.track) tracks.push(s.item.track)
  }
  observeTrackLikes(tracks)
  return parsed
}
