import type { ArtistPage, Collection, MediaItem, Page, Track, TrackArtist } from '../types'

const SITE = 'https://www.youtube.com'
const CHANNEL_PREVIEW_LIMIT = 12
const CHANNEL_SEARCH_PARAMS = 'EgIQAg%3D%3D'

export const CHANNEL_ID_RE = /^UC[A-Za-z0-9_-]{22}$/
export const UPLOADS_ID_RE = /^UU[A-Za-z0-9_-]{22}$/
export const VIDEO_ID_RE = /^[A-Za-z0-9_-]{11}$/

const INITIAL_DATA_RE = /\bvar ytInitialData\s*=\s*/
const HANDLE_PATH_RE = /^\/(?:@[^/]+|(?:user|c)\/[^/]+)$/

export type FetchLike = (input: string, init?: RequestInit) => Promise<Response>

/** Минимальный интерфейс Innertube-клиента для запросов канала (удобно мокать в тестах). */
export interface YtActionsClient {
  actions: {
    execute(endpoint: string, args: Record<string, any>): Promise<any>
  }
  resolveURL?: (url: string) => Promise<any>
}

export interface VideoAttribution {
  title?: string
  author?: string
  channelId?: string
  videoType?: string
}

export interface ParsedChannelMetadata {
  channelId: string
  name: string
  description?: string
  thumbnail: string
  subscribers: string
  subscription?: ArtistPage['subscription']
  hasUploads: boolean
  videosTabParams?: string
}

export interface ParsedUploadsPage {
  tracks: Track[]
  continuation?: string
  ownerName?: string
  playlistTitle?: string
  countText?: string
  thumbnail?: string
}

const channelPages = new WeakSet<ArtistPage>()

/** Помечает ArtistPage как обычный YouTube-канал без изменения общего типа ArtistPage. */
export function markChannelPage(page: ArtistPage): ArtistPage {
  channelPages.add(page)
  return page
}

export function isChannelPage(page?: ArtistPage | null): boolean {
  return !!page && (channelPages.has(page) || isUploadsPlaylistId(page.songs))
}

export const isChannelId = (id?: string | null): boolean => !!id && CHANNEL_ID_RE.test(id)
export const isUploadsPlaylistId = (id?: string | null): boolean =>
  !!id && /^(?:VL)?UU[A-Za-z0-9_-]{22}$/.test(id)
export const isVideoId = (id?: string | null): boolean => !!id && VIDEO_ID_RE.test(id)
export const normalizeUploadsId = (id: string): string => id.replace(/^VL/, '')
export const uploadsPlaylistIdOf = (channelId: string): string => `UU${channelId.slice(2)}`
export const uploadsBrowseIdOf = (channelId: string): string => `VLUU${channelId.slice(2)}`
export const channelIdFromUploads = (playlistId: string): string => `UC${normalizeUploadsId(playlistId).slice(2)}`

/**
 * Обычный пользовательский канал в YT Music отдает musicVisualHeaderRenderer
 * без musicImmersiveHeaderRenderer (в отличие от официального артиста).
 */
export function isCreatorChannelHeader(rawHeader: any): boolean {
  if (!rawHeader || typeof rawHeader !== 'object') return false
  return Boolean(rawHeader.musicVisualHeaderRenderer && !rawHeader.musicImmersiveHeaderRenderer)
}

export function rawText(node: any): string {
  if (node == null) return ''
  if (typeof node === 'string') return node
  if (typeof node.simpleText === 'string') return node.simpleText
  if (typeof node.content === 'string') return node.content
  if (Array.isArray(node.runs)) return node.runs.map((r: any) => r?.text ?? '').join('')
  return ''
}

export function parseDurationSeconds(value: string): number {
  const clean = value.trim()
  if (!/^\d+(?::\d{2}){1,2}$/.test(clean)) return 0
  return clean.split(':').reduce((acc, part) => acc * 60 + Number(part), 0)
}

export function stripTopicSuffix(name: string): string {
  return name.replace(/\s*-\s*Topic$/i, '').trim()
}

export function namesMatch(a?: string | null, b?: string | null): boolean {
  const na = stripTopicSuffix(a ?? '').toLowerCase()
  const nb = stripTopicSuffix(b ?? '').toLowerCase()
  return Boolean(na && nb && na === nb)
}

function bestRawThumb(node: any): string {
  const arr: any[] = Array.isArray(node) ? node : node?.thumbnails ?? node?.sources ?? []
  if (!arr.length) return ''
  const best = [...arr].sort((a, b) => (b?.width ?? 0) - (a?.width ?? 0))[0] ?? arr[arr.length - 1]
  const url = typeof best?.url === 'string' ? best.url : ''
  if (!url) return ''
  return url.startsWith('//') ? `https:${url}` : url
}

function upscaleAvatar(url: string): string {
  if (!url) return ''
  return url.replace(/=s\d+(?=-|$)/, '=s900')
}

function findAllByKey(node: any, key: string, out: any[] = []): any[] {
  if (node && typeof node === 'object') {
    for (const [k, v] of Object.entries(node)) {
      if (k === key) out.push(v)
      else findAllByKey(v, key, out)
    }
  }
  return out
}

/** Извлекает JSON-объект var ytInitialData из HTML-страницы YouTube. */
export function extractInitialData(html: string): any | null {
  const match = INITIAL_DATA_RE.exec(html)
  if (!match) return null
  const start = html.indexOf('{', match.index + match[0].length)
  if (start < 0) return null
  let depth = 0
  let inString = false
  let escaped = false
  for (let i = start; i < html.length; i++) {
    const ch = html[i]
    if (inString) {
      if (escaped) {
        escaped = false
      } else if (ch === '\\') {
        escaped = true
      } else if (ch === '"') {
        inString = false
      }
      continue
    }
    if (ch === '"') {
      inString = true
    } else if (ch === '{') {
      depth++
    } else if (ch === '}') {
      depth--
      if (depth === 0) {
        try {
          return JSON.parse(html.slice(start, i + 1))
        } catch {
          return null
        }
      }
    }
  }
  return null
}

/** Разбирает author_url из YouTube oEmbed в channelId или безопасный относительный путь handle/user/c. */
export function parseYouTubeAuthorUrl(authorUrl?: string | null): { channelId?: string; handlePath?: string } {
  if (!authorUrl) return {}
  let parsed: URL
  try {
    parsed = new URL(authorUrl)
  } catch {
    return {}
  }
  if (!['www.youtube.com', 'youtube.com', 'm.youtube.com'].includes(parsed.hostname.toLowerCase())) {
    return {}
  }
  const path = parsed.pathname.replace(/\/+$/, '')
  if (path.startsWith('/channel/')) {
    const candidate = path.slice('/channel/'.length)
    return isChannelId(candidate) ? { channelId: candidate } : {}
  }
  let decoded = path
  try {
    decoded = decodeURIComponent(path)
  } catch {
    // некорректная percent-кодировка: проверяем исходный путь
  }
  if (HANDLE_PATH_RE.test(decoded)) {
    return { handlePath: path }
  }
  return {}
}

/** Разрешает URL канала YouTube (/channel/UC..., /@handle, /c/..., /user/...) в реальный channelId (UC...). */
export async function resolveChannelUrl(
  url: string,
  yt?: YtActionsClient,
  fetchFn: FetchLike = fetch,
): Promise<string | null> {
  const { channelId, handlePath } = parseYouTubeAuthorUrl(url)
  if (channelId) return channelId
  if (!handlePath) return null

  const normalizedUrl = SITE + handlePath
  if (yt?.resolveURL) {
    try {
      const endpoint = await yt.resolveURL(normalizedUrl)
      const browseId = endpoint?.payload?.browseId
      if (isChannelId(browseId)) return browseId
    } catch {
      // переходим к запасному чтению публичной страницы канала
    }
  }

  try {
    const res = await fetchFn(normalizedUrl)
    if (!res.ok) return null
    const data = extractInitialData(await res.text())
    const extId = data?.metadata?.channelMetadataRenderer?.externalId
    return isChannelId(extId) ? extId : null
  } catch {
    return null
  }
}

/** Читает публичные метаданные видео через YouTube oEmbed и при необходимости резолвит handle в UC... */
export async function fetchPublicVideoMetadata(
  videoId: string,
  yt?: YtActionsClient,
  fetchFn: FetchLike = fetch,
): Promise<VideoAttribution | null> {
  if (!isVideoId(videoId)) return null
  const oembedUrl = `${SITE}/oembed?url=${encodeURIComponent(`${SITE}/watch?v=${videoId}`)}&format=json`
  const res = await fetchFn(oembedUrl)
  if (!res.ok) return null
  const data: any = await res.json()
  const author = typeof data?.author_name === 'string' ? data.author_name : undefined
  const title = typeof data?.title === 'string' ? data.title : undefined
  const channelId = data?.author_url
    ? (await resolveChannelUrl(data.author_url, yt, fetchFn)) ?? undefined
    : undefined
  return { title, author, channelId }
}

/**
 * Применяет правило атрибуции с десктопа (catalog.py):
 * - если в /next уже есть ссылка для нужного артиста, берем ее;
 * - uploader channelId подставляем только если имя автора совпадает с запрошенным
 *   (или это UGC-загрузка без официальных привязанных артистов и имя совпадает),
 *   чтобы никогда не подменить чужого артиста каналом лейбла.
 */
export function selectResolvedArtistId(
  artistName: string,
  panelArtists: TrackArtist[] | undefined,
  attribution: VideoAttribution | null,
): string | null {
  const linkedFromPanel = panelArtists?.find(a => namesMatch(a.name, artistName) && isChannelId(a.id))
  if (linkedFromPanel?.id) return linkedFromPanel.id

  const cid = attribution?.channelId
  if (!attribution || !cid || !isChannelId(cid)) return null
  if (namesMatch(attribution.author, artistName)) return cid

  const isUpload = attribution.videoType === 'MUSIC_VIDEO_TYPE_UGC'
  const hasAnyLinkedArtist = Boolean(panelArtists?.some(a => isChannelId(a.id)))
  if (isUpload && !hasAnyLinkedArtist && !attribution.author) {
    return cid
  }
  return null
}

/**
 * Определяет channelId (UC...) автора/загрузчика трека по его videoId:
 * 1) /next панель (если YT Music уже привязал ссылку) + /player videoDetails (YTMUSIC);
 * 2) публичный YouTube oEmbed + yt.resolveURL / HTML handle fallback.
 */
export async function resolveUploaderChannelId(
  artistName: string,
  videoId: string,
  deps: {
    yt: YtActionsClient
    getPanelTrack?: (videoId: string) => Promise<Track | null>
    fetchFn?: FetchLike
  },
): Promise<string | null> {
  if (!artistName.trim() || !isVideoId(videoId)) return null
  const fetchFn = deps.fetchFn ?? fetch

  const [panelTrack, playerRes] = await Promise.all([
    deps.getPanelTrack ? deps.getPanelTrack(videoId).catch(() => null) : Promise.resolve(null),
    deps.yt.actions.execute('/player', { videoId, client: 'YTMUSIC', parse: false }).catch(() => null),
  ])

  const panelArtists = panelTrack?.artists?.length
    ? panelTrack.artists
    : panelTrack?.artist
      ? [{ name: panelTrack.artist, id: panelTrack.artistId }]
      : undefined

  const details = playerRes?.data?.videoDetails
  const validDetails = details && (!details.videoId || details.videoId === videoId) ? details : null
  const playerAttribution: VideoAttribution | null = validDetails
    ? {
        title: validDetails.title,
        author: validDetails.author,
        channelId: validDetails.channelId,
        videoType: validDetails.musicVideoType,
      }
    : null

  const fromInnertube = selectResolvedArtistId(artistName, panelArtists, playerAttribution)
  if (fromInnertube) return fromInnertube

  // Если /player вернул другого автора (например, канал лейбла для официального трека),
  // oEmbed вернет того же загрузчика, но если /player был пуст (LOGIN_REQUIRED / UNPLAYABLE без деталей),
  // oEmbed + resolveURL надежно достанет реальный UC... канала.
  if (!playerAttribution?.channelId) {
    const publicMeta = await fetchPublicVideoMetadata(videoId, deps.yt, fetchFn).catch(() => null)
    const fromPublic = selectResolvedArtistId(artistName, panelArtists, publicMeta)
    if (fromPublic) return fromPublic
  }

  return null
}

/** Парсит выдачу WEB /search (фильтр каналов) и ищет точное совпадение имени или @handle. */
export function findChannelInWebSearch(data: any, name: string): string | null {
  const target = stripTopicSuffix(name).toLowerCase()
  if (!target) return null
  const renderers = findAllByKey(data, 'channelRenderer')
  for (const r of renderers) {
    const cid = r?.channelId ?? r?.navigationEndpoint?.browseEndpoint?.browseId
    if (!isChannelId(cid)) continue
    const title = rawText(r?.title)
    const canonical = String(r?.navigationEndpoint?.browseEndpoint?.canonicalBaseUrl ?? '').replace(/^\/+/, '')
    let decodedCanonical = canonical
    try {
      decodedCanonical = decodeURIComponent(canonical)
    } catch {
      // игнорируем некорректную кодировку
    }
    const handle = rawText(r?.subscriberCountText)
    if (
      namesMatch(title, name) ||
      decodedCanonical.toLowerCase() === target ||
      handle.trim().toLowerCase() === target
    ) {
      return cid
    }
  }
  return null
}

/** Ищет обычный YouTube-канал по имени или @handle (для экранов без контекста videoId, например статистики). */
export async function resolveChannelByName(
  name: string,
  yt: YtActionsClient,
  fetchFn: FetchLike = fetch,
): Promise<string | null> {
  const trimmed = name.trim()
  if (!trimmed) return null
  if (trimmed.startsWith('@')) {
    const byHandle = await resolveChannelUrl(`${SITE}/${trimmed}`, yt, fetchFn)
    if (byHandle) return byHandle
  }
  try {
    const res = await yt.actions.execute('/search', {
      query: trimmed,
      params: CHANNEL_SEARCH_PARAMS,
      client: 'WEB',
      parse: false,
    })
    return findChannelInWebSearch(res?.data, trimmed)
  } catch {
    return null
  }
}

/** Проверяет, есть ли у YouTube-канала публичные вкладки видео/трансляций/shorts, и возвращает params вкладки Videos. */
export function inspectChannelTabs(data: any): { hasUploads: boolean; videosTabParams?: string } {
  const tabs: any[] = data?.contents?.twoColumnBrowseResultsRenderer?.tabs ?? []
  if (!tabs.length) return { hasUploads: false }

  let hasUploads = false
  let videosTabParams: string | undefined

  for (const tab of tabs) {
    const tr = tab?.tabRenderer
    if (!tr) continue
    const url: string = tr.endpoint?.commandMetadata?.webCommandMetadata?.url
      ?? tr.endpoint?.browseEndpoint?.canonicalBaseUrl
      ?? ''
    const suffix = url.replace(/\/+$/, '').split('/').pop()?.toLowerCase() ?? ''
    const title = rawText(tr.title).toLowerCase()
    if (suffix === 'videos' || title === 'videos') {
      hasUploads = true
      if (!videosTabParams && typeof tr.endpoint?.browseEndpoint?.params === 'string') {
        videosTabParams = tr.endpoint.browseEndpoint.params
      }
    } else if (suffix === 'streams' || title === 'live') {
      hasUploads = true
    }
  }

  return { hasUploads, videosTabParams }
}

/** Разбирает метаданные YouTube WEB /browse для канала (pageHeaderRenderer, c4TabbedHeaderRenderer, channelMetadataRenderer). */
export function parseWebChannelMetadata(
  data: any,
  channelId: string,
  visualHeader?: any,
): ParsedChannelMetadata {
  const meta = data?.metadata?.channelMetadataRenderer ?? {}
  if (meta.externalId && meta.externalId !== channelId) {
    throw new Error('YouTube returned a different channel')
  }

  const pageHeader = data?.header?.pageHeaderRenderer?.content?.pageHeaderViewModel
  const c4Header = data?.header?.c4TabbedHeaderRenderer

  const name = (
    (typeof meta.title === 'string' && meta.title) ||
    rawText(pageHeader?.title?.dynamicTextViewModel?.text) ||
    (typeof c4Header?.title === 'string' && c4Header.title) ||
    rawText(visualHeader?.title)
  ).trim()

  if (!name) {
    throw new Error('YouTube did not return a channel identity')
  }

  const description = (
    (typeof meta.description === 'string' && meta.description) ||
    rawText(pageHeader?.description?.descriptionPreviewViewModel?.description)
  ).trim() || undefined

  const avatar = upscaleAvatar(
    bestRawThumb(meta.avatar) ||
    bestRawThumb(pageHeader?.image?.decoratedAvatarViewModel?.avatar?.avatarViewModel?.image) ||
    bestRawThumb(c4Header?.avatar) ||
    bestRawThumb(visualHeader?.foregroundThumbnail?.musicThumbnailRenderer?.thumbnail),
  )
  const banner =
    bestRawThumb(pageHeader?.banner?.imageBannerViewModel?.image) ||
    bestRawThumb(c4Header?.banner) ||
    bestRawThumb(visualHeader?.thumbnail?.musicThumbnailRenderer?.thumbnail)

  const subRenderer = visualHeader?.subscriptionButton?.subscribeButtonRenderer
  const visualShortCount = rawText(subRenderer?.shortSubscriberCountText) || rawText(subRenderer?.subscriberCountText)
  const visualLongCount = rawText(subRenderer?.longSubscriberCountText)

  let webSubscribers = rawText(c4Header?.subscriberCountText)
  if (!webSubscribers) {
    const rows: any[] = pageHeader?.metadata?.contentMetadataViewModel?.metadataRows ?? []
    for (const row of rows) {
      for (const part of row?.metadataParts ?? []) {
        const text = rawText(part?.text)
        if (/subscriber/i.test(text)) {
          webSubscribers = text
          break
        }
      }
      if (webSubscribers) break
    }
  }

  const subscribers = visualLongCount || webSubscribers || visualShortCount
  const subChannelId = isChannelId(subRenderer?.channelId) ? subRenderer.channelId : channelId
  const subscription: ArtistPage['subscription'] = subRenderer
    ? {
        channelId: subChannelId,
        subscribed: Boolean(subRenderer.subscribed),
        count: visualShortCount || webSubscribers.replace(/\s*subscribers?$/i, '').trim(),
      }
    : undefined

  const { hasUploads, videosTabParams } = inspectChannelTabs(data)

  return {
    channelId,
    name,
    description,
    thumbnail: banner || avatar || '',
    subscribers,
    subscription,
    hasUploads,
    videosTabParams,
  }
}

/** Определяет Shorts в ответах WEB /browse, чтобы не смешивать их с обычными видео канала. */
function isShortNode(node: any): boolean {
  if (!node || typeof node !== 'object') return false
  if (node.shortsLockupViewModel || node.reelItemRenderer) return true
  const cmd =
    node.rendererContext?.commandContext?.onTap?.innertubeCommand ??
    node.navigationEndpoint
  if (cmd?.reelWatchEndpoint) return true
  const url = cmd?.commandMetadata?.webCommandMetadata?.url
  if (typeof url === 'string' && url.startsWith('/shorts/')) return true
  const overlays: any[] =
    node.thumbnailOverlays ??
    node.contentImage?.thumbnailViewModel?.overlays ??
    []
  for (const ov of overlays) {
    const style =
      ov?.thumbnailOverlayTimeStatusRenderer?.style ??
      ov?.thumbnailOverlayBadgeViewModel?.thumbnailBadges?.[0]?.thumbnailBadgeViewModel?.badgeStyle
    if (style === 'SHORTS') return true
    for (const badge of ov?.thumbnailBottomOverlayViewModel?.badges ?? []) {
      const text = rawText(badge?.thumbnailBadgeViewModel?.text).toUpperCase()
      const icon = badge?.thumbnailBadgeViewModel?.icon?.sources?.[0]?.clientResource?.imageName
      if (text === 'SHORTS' || icon === 'YOUTUBE_SHORTS_BRAND_24') return true
    }
  }
  return false
}

function parseUploadRow(row: any, ownerName: string, channelId: string): Track | null {
  if (!row || typeof row !== 'object' || isShortNode(row)) return null

  const lockup = row.lockupViewModel
  if (lockup?.contentType === 'LOCKUP_CONTENT_TYPE_VIDEO') {
    if (isShortNode(lockup)) return null
    const videoId = lockup.contentId
    const hasWatch = Boolean(lockup.rendererContext?.commandContext?.onTap?.innertubeCommand?.watchEndpoint)
    if (!hasWatch || !isVideoId(videoId)) return null
    const title = rawText(lockup.metadata?.lockupMetadataViewModel?.title)
    if (!title) return null
    const thumbModel = lockup.contentImage?.thumbnailViewModel ?? {}
    const thumbnail = bestRawThumb(thumbModel.image)
    let durationText = ''
    for (const overlay of thumbModel.overlays ?? []) {
      for (const badge of overlay?.thumbnailBottomOverlayViewModel?.badges ?? []) {
        const candidate = rawText(badge?.thumbnailBadgeViewModel?.text)
        if (/^\d+(?::\d{2}){1,2}$/.test(candidate)) {
          durationText = candidate
          break
        }
      }
      if (durationText) break
    }
    return {
      videoId,
      title,
      artist: ownerName,
      artistId: channelId,
      artists: ownerName ? [{ name: ownerName, id: channelId }] : undefined,
      thumbnail,
      duration: parseDurationSeconds(durationText),
    }
  }

  const pv = row.playlistVideoRenderer
  if (pv) {
    if (pv.isPlayable === false || isShortNode(pv)) return null
    const videoId = pv.videoId
    const title = rawText(pv.title)
    if (!isVideoId(videoId) || !title) return null
    const artist = ownerName || rawText(pv.shortBylineText)
    const duration = parseDurationSeconds(rawText(pv.lengthText)) || (Number(pv.lengthSeconds) || 0)
    return {
      videoId,
      title,
      artist,
      artistId: channelId,
      artists: artist ? [{ name: artist, id: channelId }] : undefined,
      thumbnail: bestRawThumb(pv.thumbnail),
      duration,
    }
  }

  const vr = row.richItemRenderer?.content?.videoRenderer ?? row.videoRenderer ?? row.gridVideoRenderer
  if (vr) {
    if (isShortNode(vr)) return null
    const videoId = vr.videoId
    const title = rawText(vr.title)
    if (!isVideoId(videoId) || !title) return null
    const artist = ownerName || rawText(vr.ownerText) || rawText(vr.shortBylineText)
    return {
      videoId,
      title,
      artist,
      artistId: channelId,
      artists: artist ? [{ name: artist, id: channelId }] : undefined,
      thumbnail: bestRawThumb(vr.thumbnail),
      duration: parseDurationSeconds(rawText(vr.lengthText)),
    }
  }

  return null
}

function continuationTokenOf(row: any): string | undefined {
  return (
    row?.continuationItemViewModel?.continuationCommand?.innertubeCommand?.continuationCommand?.token ??
    row?.continuationItemRenderer?.continuationEndpoint?.continuationCommand?.token ??
    undefined
  )
}

function collectUploadRows(data: any): any[] {
  const rows: any[] = []

  // Страница continuation (WEB /browse с continuation)
  const actions: any[] = data?.onResponseReceivedActions ?? []
  for (const action of actions) {
    const items =
      action?.appendContinuationItemsAction?.continuationItems ??
      action?.reloadContinuationItemsCommand?.continuationItems
    if (Array.isArray(items)) {
      rows.push(...items)
    }
  }
  if (rows.length) return rows

  // Первая страница плейлиста VLUU... или вкладки Videos
  const tabs: any[] = data?.contents?.twoColumnBrowseResultsRenderer?.tabs ?? []
  const selectedTab = tabs.find(t => t?.tabRenderer?.selected)?.tabRenderer ?? tabs[0]?.tabRenderer
  const content = selectedTab?.content

  if (Array.isArray(content?.richGridRenderer?.contents)) {
    return content.richGridRenderer.contents
  }

  const sections: any[] = content?.sectionListRenderer?.contents ?? []
  for (const section of sections) {
    for (const item of section?.itemSectionRenderer?.contents ?? []) {
      if (Array.isArray(item?.playlistVideoListRenderer?.contents)) {
        rows.push(...item.playlistVideoListRenderer.contents)
      } else {
        rows.push(item)
      }
    }
  }
  return rows
}

/** Разбирает первую страницу или страницу continuation для загрузок канала (VLUU... или вкладка Videos). */
export function parseWebUploadsResponse(
  data: any,
  playlistId: string,
  fallbackOwner = '',
): ParsedUploadsPage {
  const normPid = normalizeUploadsId(playlistId)
  const channelId = channelIdFromUploads(normPid)
  const header = data?.header?.playlistHeaderRenderer
  let ownerName = fallbackOwner
  let playlistTitle: string | undefined
  let countText: string | undefined

  if (header) {
    const ownerRun = header.ownerText?.runs?.[0]
    const headerOwner = rawText(header.ownerText)
    const headerChannelId =
      ownerRun?.navigationEndpoint?.browseEndpoint?.browseId ??
      header.ownerEndpoint?.browseEndpoint?.browseId
    if (header.playlistId && header.playlistId !== normPid) {
      throw new Error('YouTube did not return this channel uploads playlist')
    }
    if (headerChannelId && headerChannelId !== channelId) {
      throw new Error('YouTube did not return this channel uploads playlist')
    }
    if (headerOwner) ownerName = headerOwner
    playlistTitle = rawText(header.title) || undefined
    countText = rawText(header.numVideosText) || undefined
  }

  const rows = collectUploadRows(data)
  const tracks: Track[] = []
  let continuation: string | undefined

  for (const row of rows) {
    const token = continuationTokenOf(row)
    if (token) {
      continuation = token
      continue
    }
    const track = parseUploadRow(row, ownerName, channelId)
    if (track) tracks.push(track)
  }

  return {
    tracks,
    continuation,
    ownerName: ownerName || undefined,
    playlistTitle,
    countText,
    thumbnail: tracks[0]?.thumbnail || undefined,
  }
}

/** Постраничная загрузка плейлиста VLUU... через WEB /browse (включая не-музыкальные UGC-видео). */
export async function fetchChannelUploadsPage(
  yt: YtActionsClient,
  playlistId: string,
  opts: { ownerName?: string; videosTabParams?: string } = {},
): Promise<{ page: Page<Track>; meta: Omit<ParsedUploadsPage, 'tracks' | 'continuation'> }> {
  if (!isUploadsPlaylistId(playlistId)) {
    throw new Error('Invalid channel uploads ID')
  }
  const normPid = normalizeUploadsId(playlistId)
  const channelId = channelIdFromUploads(normPid)

  const makePage = (parsed: ParsedUploadsPage, owner: string): Page<Track> => ({
    items: parsed.tracks,
    next: parsed.continuation
      ? async () => {
          const nextRes = await yt.actions.execute('/browse', {
            continuation: parsed.continuation,
            client: 'WEB',
            parse: false,
          })
          const nextParsed = parseWebUploadsResponse(nextRes?.data, normPid, owner)
          return makePage(nextParsed, nextParsed.ownerName || owner)
        }
      : undefined,
  })

  let parsed: ParsedUploadsPage | null = null
  // Предпочитаем вкладку Videos канала (там только обычные видео без Shorts);
  // VLUU... используем только если вкладка Videos недоступна или пуста.
  if (opts.videosTabParams) {
    try {
      const tabRes = await yt.actions.execute('/browse', {
        browseId: channelId,
        params: opts.videosTabParams,
        client: 'WEB',
        parse: false,
      })
      parsed = parseWebUploadsResponse(tabRes?.data, normPid, opts.ownerName ?? '')
    } catch {
      // переходим к запасному VLUU...
    }
  }

  if (!parsed || parsed.tracks.length === 0) {
    try {
      const res = await yt.actions.execute('/browse', {
        browseId: `VL${normPid}`,
        client: 'WEB',
        parse: false,
      })
      const playlistParsed = parseWebUploadsResponse(res?.data, normPid, opts.ownerName ?? '')
      if (playlistParsed.tracks.length > 0 || !parsed) {
        parsed = playlistParsed
      }
    } catch (err) {
      if (!parsed) throw err
    }
  }

  const finalParsed = parsed ?? { tracks: [] }
  const owner = finalParsed.ownerName || opts.ownerName || ''
  return {
    page: makePage(finalParsed, owner),
    meta: {
      ownerName: owner || undefined,
      playlistTitle: finalParsed.playlistTitle,
      countText: finalParsed.countText,
      thumbnail: finalParsed.thumbnail,
    },
  }
}

/** Преобразует загруженное видео канала в элемент MediaItem для ArtistView. */
export function uploadToMediaItem(track: Track): MediaItem {
  return {
    kind: 'video',
    id: track.videoId,
    title: track.title,
    subtitle: track.artist,
    thumbnail: track.thumbnail,
    track,
    liked: track.liked,
  }
}

/** Собирает полноценную страницу обычного YouTube-канала (WEB метаданные + VLUU... загрузки). */
export async function fetchYouTubeChannelProfile(
  yt: YtActionsClient,
  channelId: string,
  visualHeader?: any,
  extraShelves: ArtistPage['shelves'] = [],
): Promise<ArtistPage> {
  if (!isChannelId(channelId)) {
    throw new Error('Invalid YouTube channel ID')
  }
  const channelRes = await yt.actions.execute('/browse', {
    browseId: channelId,
    client: 'WEB',
    parse: false,
  })
  const meta = parseWebChannelMetadata(channelRes?.data, channelId, visualHeader)

  const uploadsId = uploadsBrowseIdOf(channelId)
  let tracks: Track[] = []
  let hasMore = false

  if (meta.hasUploads) {
    try {
      const { page } = await fetchChannelUploadsPage(yt, uploadsId, {
        ownerName: meta.name,
        videosTabParams: meta.videosTabParams,
      })
      tracks = page.items
      hasMore = Boolean(page.next || page.items.length > CHANNEL_PREVIEW_LIMIT)
    } catch {
      // Канал с вкладкой видео, но без публичного плейлиста загрузок остается открываемым
      tracks = []
      hasMore = false
    }
  }

  const preview = tracks.slice(0, CHANNEL_PREVIEW_LIMIT).map(uploadToMediaItem)
  return markChannelPage({
    id: channelId,
    name: meta.name,
    subtitle: meta.subscribers,
    thumbnail: meta.thumbnail,
    description: meta.description,
    subscription: meta.subscription,
    topSongs: preview,
    songs: hasMore ? uploadsId : undefined,
    shelves: extraShelves,
  })
}

/** Коллекция всех загрузок YouTube-канала для CollectionView (VLUU...). */
export async function fetchChannelUploadsCollection(
  yt: YtActionsClient,
  playlistId: string,
): Promise<Collection> {
  const channelId = channelIdFromUploads(playlistId)
  const { page, meta } = await fetchChannelUploadsPage(yt, playlistId)
  const owner = meta.ownerName || page.items[0]?.artist || ''
  return {
    id: playlistId,
    kind: 'playlist',
    title: 'Videos',
    subtitle: owner,
    artists: owner ? [{ name: owner, id: channelId }] : undefined,
    meta: meta.countText ?? '',
    thumbnail: meta.thumbnail ?? page.items[0]?.thumbnail ?? '',
    tracks: page,
  }
}

/** Очередь воспроизведения загрузок канала (VLUU...), с поддержкой перемешивания. */
export async function fetchChannelUploadsQueue(
  yt: YtActionsClient,
  playlistId: string,
  shuffle: boolean,
): Promise<Page<Track>> {
  const { page } = await fetchChannelUploadsPage(yt, playlistId)
  if (!shuffle || page.items.length <= 1) return page
  const shuffled = [...page.items]
  for (let i = shuffled.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1))
    ;[shuffled[i], shuffled[j]] = [shuffled[j], shuffled[i]]
  }
  return { items: shuffled, next: page.next }
}
