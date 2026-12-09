import type { Popularity } from './utils/popular'

export interface Track {
  videoId: string
  title: string
  artist: string
  artistId?: string
  /** все артисты со ссылками; у треков из старой сохранённой очереди их нет, там только artistId */
  artists?: TrackArtist[]
  album?: string
  albumId?: string
  /** порядковый номер трека внутри альбома (например volume*10000 + index из Яндекс Музыки) */
  albumTrackNumber?: number
  thumbnail: string
  duration: number
  /** 30-секундный отрывок SoundCloud вместо полного трека (нет Go+) */
  preview?: boolean
  /** лайк песни: из ответа YouTube или множества лайкнутых id (useLikedSet) */
  liked?: boolean
  /** альтернативный videoId цели лайка из LikeButton (у видео/треков-дублей YouTube может отличаться от videoId) */
  likeTargetId?: string
  /** токены закрепления в «Listen again», если элемент можно закрепить */
  pin?: MediaItem['pin']
  pinned?: boolean
  /** «1.2M plays» из строки плейлиста/альбома: показывают только страницы коллекций */
  plays?: string
  /** молния в альбоме: трек из самых прослушиваемых (utils/popular) */
  popularity?: Popularity
  /** YouTube показывает строку серой: трек недоступен в регионе, при воспроизведении подставится другая загрузка */
  greyed?: boolean
}

export type MediaKind = 'song' | 'video' | 'album' | 'playlist' | 'artist' | 'podcast'

export interface MediaItem {
  kind: MediaKind
  /** videoId для song/video, browseId для остальных */
  id: string
  title: string
  subtitle: string
  thumbnail: string
  track?: Track
  /** закреплён в «Listen again» */
  pinned?: boolean
  /** токены обратной связи YouTube для закрепления в «Listen again» (есть только у элементов, которые можно закрепить) */
  pin?: { pinToken: string; unpinToken: string }
  /** лайк песни: из множества лайкнутых id (useLikedSet), только у song и video */
  liked?: boolean
  /** просмотры/прослушивания у видео, например «350M views» */
  views?: string
}

/** Ссылка «More» из шапки полки: открывает полный список отдельной страницей */
export interface BrowseRef {
  browseId: string
  params?: string
  title: string
}

export interface Shelf {
  title: string
  items: MediaItem[]
  /** grid: сетка 3×3 (Listen again), rows: треки строками по 4, carousel: карточки,
   *  discover: квадраты-обложки с подписью поверх (Daily discover), library: большие карточки с началом треклиста (From your library) */
  layout: 'grid' | 'rows' | 'carousel' | 'discover' | 'library'
  more?: BrowseRef
  /** надстрочник над заголовком: «SIMILAR TO» у полки-артиста, имя пользователя у Listen again */
  strapline?: string
}

/** Список с подгрузкой: next() отдаёт следующую страницу */
export interface Page<T> {
  items: T[]
  next?: () => Promise<Page<T>>
}

export interface Collection {
  id: string
  kind: 'album' | 'playlist'
  title: string
  subtitle: string
  /** артисты альбома со ссылками из шапки: имена открывают страницу артиста */
  artists?: TrackArtist[]
  meta: string
  thumbnail: string
  tracks: Page<Track>
  /** кнопка «Save to library»: у своих плейлистов её нет */
  library?: { playlistId: string; saved: boolean }
  pinned?: boolean
  pin?: MediaItem['pin']
}

/** id нет, если YouTube не дал ссылку на артиста: тогда ищем по имени */
export interface TrackArtist { name: string; id?: string }

export interface ArtistPage {
  id: string
  name: string
  /** месячная аудитория: «14.4M monthly audience» */
  subtitle: string
  thumbnail: string
  description?: string
  /** просмотры из раздела About: «37,832,052,435 views» */
  views?: string
  /** подписка идёт на канал артиста, его id отличается от id страницы */
  subscription?: { channelId: string; subscribed: boolean; count: string }
  /** песни строками с числом прослушиваний в views */
  topSongs: MediaItem[]
  /** плейлист всех песен (VL...), его открывает заголовок «Top songs» */
  songs?: string
  /** миксы YouTube для кнопок Shuffle (RDAO...) и Radio (RDEM...) */
  shuffle?: string
  radio?: string
  shelves: Shelf[]
}

export type View =
  | { type: 'home' }
  | { type: 'wave' }
  | { type: 'search' }
  | { type: 'library' }
  | { type: 'history' }
  | { type: 'collection'; id: string; kind: 'album' | 'playlist' }
  | { type: 'artist'; id: string }
  | { type: 'explore' }
  | ({ type: 'browse' } & BrowseRef)
  | { type: 'downloads' }
  | { type: 'overrides' }
  | { type: 'spotify-import' }
  | { type: 'settings' }

export type SearchFilter = 'all' | 'song' | 'video' | 'album' | 'artist' | 'playlist'

/** Карточка лучшего результата вверху поиска (YouTube MusicCardShelf / Yandex best) */
export interface SearchTopResult {
  item: MediaItem
  /** Тип сущности для бейджа (Song, Artist, Album, Single, EP, Playlist, Video) */
  label?: string
  /** Дополнительные метаданные без средних точек */
  meta?: string
  /** Плейлист для быстрого запуска воспроизведения или перемешивания */
  playPlaylistId?: string
  /** Плейлист радио (например, RDEM... у артиста) */
  radioPlaylistId?: string
  /** Связанные элементы из карточки YouTube MusicCardShelf */
  related?: MediaItem[]
}

/** Секция выдачи во вкладке All (Songs, Artists, Albums, Playlists, Videos) */
export interface SearchSection {
  title: string
  filter?: Exclude<SearchFilter, 'all'>
  items: MediaItem[]
}

/** Результат расширенного поиска: лучший результат, исправление опечатки, секции и плоский список */
export interface SearchResponse {
  top?: SearchTopResult
  correction?: string
  items: MediaItem[]
  sections?: SearchSection[]
}

/** Элемент подсказок поиска: текстовый запрос или сущность с обложкой */
export type SearchSuggestionItem =
  | {
      kind: 'query'
      text: string
      fromHistory?: boolean
    }
  | {
      kind: 'entity'
      item: MediaItem
      label?: string
    }
