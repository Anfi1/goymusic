use std::cell::Cell;
use std::ops::Range;

use iced::gradient::Linear;
use iced::widget::canvas::{self, Cache, Frame, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::widget::{
    button, column, container, image, mouse_area, responsive, row, scrollable, stack, text, Column,
    Row, Space,
};
use iced::{
    alignment, border, font, mouse, Alignment, Background, Color, ContentFit, Element, Fill, Font,
    Length, Point, Radians, Rectangle, Renderer, Size, Theme,
};

use crate::anim;
use crate::appearance::{DeckPalette, Language};
use crate::catalog::{
    AlbumDetail, Artist, ArtistDetail, ArtistSongsItem, ChannelDetail, EntityAlbum,
    EntityTrack, LikeStatus, Playlist, PlaylistPage, SoundCloudEntityKind, Track,
};
use crate::glyph::Ink;
use crate::home_view::{draggable_carousel, shelf_arrow, ShelfViewport, ARROW_BOX};
use crate::i18n::tr;
use crate::liked_index::LikedIndex;
use crate::pictures::Picture;

mod album_scroll;
mod artist_sheet;
pub(crate) mod focus_button;
mod tab;
fn page_end(route: u64, token: &str) -> Element<'_, Message> {
    crate::pagination::sentinel(route, token, 5.0 * TRACK_ROW, |route, token| Message::AutoLoadMore { route, token })
}

// Размеры строк и обложек строго по спецификации Deck из DESIGN.md и Electron v7.1.44.
pub const TRACK_ROW: f32 = 50.0;
const ARTIST_TRACK_ROW: f32 = 54.0;
pub(crate) const ARTIST_PREVIEW_SONGS: usize = 5;
const TRACK_COVER: f32 = 36.0;
pub(crate) const TRACK_COVER_RADIUS: f32 = 3.0;
const CARD_RADIUS: f32 = 6.0;
const ACTION_SLOT_W: f32 = 22.0;
const DURATION_SLOT_W: f32 = 44.0;
const VIDEO_ROW: f32 = 224.0;
const VIDEO_COLUMNS: usize = 2;
const OVERSCAN: usize = 3;
const MAX_VISIBLE: usize = 128;
const PREVIEW_ITEMS: usize = 12;
const HEADER_COVER: f32 = 184.0;
const ALBUM_COVER: f32 = 192.0;
const PLAYLIST_COVER: f32 = 166.0;
const COLLECTION_GUTTER: f32 = 38.0;
const CAROUSEL_CARD: f32 = 156.0;
const RELEASE_CARD: f32 = 160.0;
const TAB_FONT_SIZE: f32 = 13.0;
const ARTIST_BANNER_H: f32 = 250.0;
const DECK_RADIUS: f32 = 5.0;
const STRONG: Font = Font { weight: font::Weight::Bold, ..Font::DEFAULT };
const MEDIUM: Font = Font { weight: font::Weight::Semibold, ..Font::DEFAULT };

fn collection_gutter(viewport_w: f32) -> f32 {
    if viewport_w > 0.0 {
        (viewport_w * 0.03).clamp(18.0, 44.0)
    } else {
        COLLECTION_GUTTER
    }
}

fn copy_link_label(lang: Language) -> &'static str {
    match lang {
        Language::En => "Copy Link",
        Language::Ru => "Скопировать ссылку",
    }
}

fn rename_playlist_label(lang: Language) -> &'static str {
    match lang {
        Language::En => "Rename Playlist",
        Language::Ru => "Переименовать плейлист",
    }
}

fn songs_count_label(count: usize, lang: Language) -> String {
    match lang {
        Language::En => {
            if count == 1 { "1 song".into() } else { format!("{count} songs") }
        }
        Language::Ru => track_count_label(count, lang),
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LikedSource {
    YouTube,
    SoundCloud,
    Yandex,
}

impl LikedSource {
    pub fn index(self) -> usize {
        match self {
            Self::YouTube => 0,
            Self::SoundCloud => 1,
            Self::Yandex => 2,
        }
    }

    pub fn from_track_id(id: &str) -> Self {
        if crate::sc_likes::is_track_id(id) {
            Self::SoundCloud
        } else if id.starts_with("ya:") || id.starts_with("yandex:") {
            Self::Yandex
        } else {
            Self::YouTube
        }
    }
}

/// Прокрутка передается владельцем, поэтому представление не хранит состояние списка.
#[derive(Clone, Copy, Debug, Default)]
pub struct Viewport {
    pub offset: f32,
    pub height: f32,
}

impl Viewport {
    fn range(self, len: usize, row_height: f32) -> Range<usize> {
        let first = ((self.offset.max(0.0) / row_height).floor() as usize).min(len.saturating_sub(1));
        let visible = if self.height > 0.0 {
            (self.height / row_height).ceil() as usize
        } else {
            12
        }
        .min(MAX_VISIBLE);
        let start = first.saturating_sub(OVERSCAN);
        let end = first
            .saturating_add(visible)
            .saturating_add(OVERSCAN)
            .min(len);
        start..end
    }
}

/// Состояние запроса отделено от данных. При ошибке следующей страницы page остается Some.
#[derive(Clone, Copy, Debug, Default)]
pub struct PageStatus<'a> {
    pub loading: bool,
    pub error: Option<&'a str>,
    pub has_more: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PageKind {
    Album,
    Artist,
    Channel,
    Songs,
    Videos,
    Discography,
    Playlist,
    LikedSongs,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TrackList {
    Album,
    TopSongs,
    AllSongs,
    ArtistVideos,
    ChannelVideos,
    Playlist,
    LikedSongs,
}

/// Режим сортировки страницы Liked Songs (соответствует GoyMusic).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum LikedSort {
    #[default]
    Default,
    Title,
    Artist,
    Album,
}

impl LikedSort {
    pub const ALL: [Self; 4] = [Self::Default, Self::Title, Self::Artist, Self::Album];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Default => tr(lang, "liked.by_date"),
            Self::Title => tr(lang, "collection.sort_title"),
            Self::Artist => tr(lang, "collection.sort_artist"),
            Self::Album => tr(lang, "liked.by_album"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum TrackSource<'a> {
    Slice(&'a [EntityTrack]),
    /// Треки отбираются из ArtistSongsItem без сборки промежуточного Vec.
    Items(&'a [ArtistSongsItem]),
    /// Отфильтрованная и отсортированная проекция треков без копирования.
    Indexed {
        tracks: &'a [EntityTrack],
        indices: &'a [usize],
    },
    IndexedItems {
        items: &'a [ArtistSongsItem],
        indices: &'a [usize],
    },
}

impl<'a> TrackSource<'a> {
    pub fn len(self) -> usize {
        match self {
            Self::Slice(tracks) => tracks.len(),
            Self::Items(items) => {
                items.iter().filter(|item| matches!(item, ArtistSongsItem::Track(_))).count()
            }
            Self::Indexed { indices, .. } | Self::IndexedItems { indices, .. } => indices.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub(crate) fn iter(self) -> impl Iterator<Item = &'a EntityTrack> {
        let empty_tracks: &[EntityTrack] = &[];
        let empty_items: &[ArtistSongsItem] = &[];
        let (tracks, items, indices) = match self {
            Self::Slice(tracks) => (tracks, empty_items, &[][..]),
            Self::Items(items) => (empty_tracks, items, &[][..]),
            Self::Indexed { indices, .. } | Self::IndexedItems { indices, .. } => (empty_tracks, empty_items, indices),
        };
        tracks.iter().chain(items.iter().filter_map(page_track)).chain(indices.iter().filter_map(move |&index| match self {
            Self::Indexed { tracks, .. } => tracks.get(index),
            Self::IndexedItems { items, .. } => items.get(index).and_then(page_track),
            _ => None,
        }))
    }

    /// Возвращает исходный трек для Play или Queue без копирования коллекции.
    pub fn get(self, index: usize) -> Option<&'a EntityTrack> {
        match self {
            Self::Slice(tracks) => tracks.get(index),
            Self::Items(items) => items.iter().filter_map(page_track).nth(index),
            Self::Indexed { tracks, indices } => indices.get(index).and_then(|&i| tracks.get(i)),
            Self::IndexedItems { items, indices } => indices.get(index).and_then(|&i| items.get(i)).and_then(page_track),
        }
    }

    fn fold<T>(
        self,
        range: Range<usize>,
        mut value: T,
        mut visit: impl FnMut(T, usize, &'a EntityTrack) -> T,
    ) -> T {
        match self {
            Self::Slice(tracks) => {
                for (index, track) in tracks.iter().enumerate().skip(range.start).take(range.len()) {
                    value = visit(value, index, track);
                }
            }
            Self::Items(items) => {
                for (index, track) in items
                    .iter()
                    .filter_map(page_track)
                    .enumerate()
                    .skip(range.start)
                    .take(range.len())
                {
                    value = visit(value, index, track);
                }
            }
            Self::Indexed { tracks, indices } => {
                for (display_index, &raw_index) in indices
                    .iter()
                    .enumerate()
                    .skip(range.start)
                    .take(range.len())
                {
                    if let Some(track) = tracks.get(raw_index) {
                        value = visit(value, display_index, track);
                    }
                }
            }
            Self::IndexedItems { items, indices } => {
                for (display_index, &index) in indices.iter().enumerate().skip(range.start).take(range.len()) {
                    if let Some(track) = items.get(index).and_then(page_track) {
                        value = visit(value, display_index, track);
                    }
                }
            }
        }
        value
    }

    fn first_available(self) -> Option<usize> {
        match self {
            Self::Slice(tracks) => first_available(tracks),
            Self::Items(items) => items
                .iter()
                .filter_map(page_track)
                .position(|track| track.is_available != Some(false)),
            Self::Indexed { tracks, indices } => indices.iter().position(|&raw| {
                tracks
                    .get(raw)
                    .is_some_and(|track| track.is_available != Some(false))
            }),
            Self::IndexedItems { items, indices } => indices.iter().position(|&raw| {
                items.get(raw).and_then(page_track).is_some_and(|track| track.is_available != Some(false))
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReleaseKind {
    Album,
    Single,
}

impl ReleaseKind {
    pub const ALL: [Self; 2] = [Self::Album, Self::Single];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Album => tr(lang, "artist.albums"),
            Self::Single => tr(lang, "artist.singles_eps"),
        }
    }

    pub(super) fn matches(self, value: Option<&str>) -> bool {
        let value = value.map(str::trim).filter(|value| !value.is_empty());
        match self {
            Self::Album => value.map_or(true, |value| value.eq_ignore_ascii_case("album")),
            Self::Single => value.is_some_and(|value| value.eq_ignore_ascii_case("single") || value.eq_ignore_ascii_case("ep")),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ArtistPage<'a> {
    /// Ключ нужен только для чтения существующего Picture cache.
    pub id: &'a str,
    pub detail: &'a ArtistDetail,
    pub releases: &'a [ArtistSongsItem],
    pub about_expanded: bool,
    pub(crate) route: u64,
    pub(crate) carousels: [CarouselState; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct TrackPage<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub tracks: TrackSource<'a>,
    pub list: TrackList,
    pub show_album: bool,
    pub likes_only: bool,
    pub artist_id: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoPage<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub videos: TrackSource<'a>,
    pub list: TrackList,
}

#[derive(Clone, Copy, Debug)]
pub struct ReleasePage<'a> {
    pub title: &'a str,
    pub items: &'a [ArtistSongsItem],
    pub kind: ReleaseKind,
}

#[derive(Clone, Copy, Debug)]
pub struct PlaylistView<'a> {
    pub page: &'a PlaylistPage,
}

#[derive(Clone, Copy, Debug)]
pub struct LikedView<'a> {
    pub page: &'a PlaylistPage,
    pub filter: &'a str,
    pub sort: LikedSort,
    pub reversed: bool,
    pub sources: [bool; 3],
    pub available_sources: [bool; 3],
    pub counts: (usize, usize),
    pub sc_import_visible: bool,
    pub order: &'a [usize],
}

#[derive(Clone, Copy, Debug)]
pub enum Page<'a> {
    Album(&'a AlbumDetail),
    Artist(ArtistPage<'a>),
    Channel(&'a ChannelDetail),
    Tracks(TrackPage<'a>),
    Videos(VideoPage<'a>),
    Discography(ReleasePage<'a>),
    Playlist(PlaylistView<'a>),
    LikedSongs(LikedView<'a>),
}

/// Модель создается на время view и только заимствует данные каталога.
#[derive(Clone, Copy, Debug)]
pub struct Model<'a> {
    pub(crate) route: u64,
    pub kind: PageKind,
    pub page: Option<Page<'a>>,
    pub status: PageStatus<'a>,
    pub viewport: Viewport,
    pub auto_page: Option<(u64, &'a str)>,
}

#[derive(Clone, Debug)]
pub enum Message {
    /// Индекс относится к TrackSource, обозначенному list. Для Items альбомы пропускаются.
    Play { list: TrackList, index: usize },
    Queue { list: TrackList, index: usize },
    PlayAll(TrackList),
    QueueAll(TrackList),
    CopySoundCloudLink(String),
    RateTrack { id: String, status: LikeStatus },
    HoverRow(String, bool),
    ContextMenuTrack { track: Track, index: usize },
    OpenCoverViewer { url: Option<String>, title: String },
    OpenArtist { id: String },
    ResolveArtistCredit { route: u64, video_id: String, name: String },
    OpenAlbum { id: String },
    ReleaseCard(Box<crate::home_view::Message>),
    OpenPlaylist { id: String, title: String },
    OpenLikedSongs,
    ToggleSubscribe { channel_id: String, subscribe: bool },
    ToggleAboutExpanded,
    PinCollection,
    RenamePlaylist,
    CopyLink,
    CreatePlaylist,
    DeletePlaylist,
    ShuffleAll,
    SetLikedFilter(String),
    SetLikedSort(LikedSort),
    ToggleLikedReverse,
    ToggleLikedSource(LikedSource),
    ToggleArtistLikes,
    ToggleLikeCollection,
    Page(PageAction),
    SheetFromKeyboard(PageAction),
    AutoLoadMore { route: u64, token: String },
    Scroll { route: u64, offset: f32, height: f32 },
    ArtistCarousel { route: u64, section: Carousel, input: CarouselInput },
    DiscographyScroll { route: u64, kind: ReleaseKind, offset: f32, height: f32, width: f32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageAction {
    Retry,
    Refresh,
    LoadMore,
    Back,
    AllSongs,
    AllVideos,
    Discography,
    DiscographyKind(ReleaseKind),
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ReleaseCards<'a> {
    pub hovered: Option<&'a str>,
    pub artwork: Option<&'a str>,
    pub loading: Option<&'a str>,
    pub active: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct RenderCtx<'a, 'b> {
    route: u64,
    palette: DeckPalette,
    lang: Language,
    liked: &'a LikedIndex,
    overrides: &'b dyn Fn(&str) -> bool,
    yandex_enabled: bool,
    read_only_collection: bool,
    collection_pin: Option<(bool, bool)>,
    viewport_w: f32,
    hovered_row: Option<usize>,
    track_hover: &'a crate::ui::QueueHover,
    anim_phase: f32,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    smooth_wheel: bool,
    keyboard_focus_visible: bool,
    album_transition_ms: u64,
    album_reveal: Option<std::time::Duration>,
    release_cards: ReleaseCards<'a>,
    album_blur: Option<(&'a str, &'a crate::album_blur::AlbumBlur)>,
    auto_page: Option<(u64, &'a str)>,
}

/// Чистое Deck-представление. Загрузка данных, воспроизведение и запросы обложек остаются у владельца.
#[allow(clippy::too_many_arguments)]
pub fn view<'a, F, O>(
    model: &Model<'a>,
    palette: DeckPalette,
    lang: Language,
    pictures: F,
    liked: &'a LikedIndex,
    overrides: O,
    yandex_enabled: bool,
    collection_pin: Option<(bool, bool)>,
    viewport_w: f32,
    hovered_row: Option<usize>,
    track_hover: &'a crate::ui::QueueHover,
    anim_phase: f32,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    smooth_wheel: bool,
    keyboard_focus_visible: bool,
    album_transition_ms: u64,
    album_reveal: Option<std::time::Duration>,
    release_cards: ReleaseCards<'a>,
    album_blur: Option<(&'a str, &'a crate::album_blur::AlbumBlur)>,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy + 'a,
    O: Fn(&str) -> bool + Copy + 'a,
{
    let ctx = RenderCtx {
        route: model.route,
        palette,
        lang,
        liked,
        overrides: &overrides,
        yandex_enabled,
        collection_pin,
        read_only_collection: match model.page {
            Some(Page::Album(detail)) => crate::yandex_collection::is_yandex_id(&detail.id),
            Some(Page::Playlist(view)) => crate::yandex_collection::is_yandex_id(&view.page.id),
            _ => false,
        },
        viewport_w,
        hovered_row,
        track_hover,
        anim_phase,
        current_track_id,
        is_playing,
        is_loading,
        smooth_wheel,
        keyboard_focus_visible,
        album_transition_ms,
        album_reveal,
        release_cards,
        album_blur,
        auto_page: model.auto_page,
    };
    let content = match model.page {
        Some(Page::Album(detail)) => {
            album(detail, model.status, model.viewport, ctx, pictures, overrides)
        }
        Some(Page::Artist(page)) => {
            artist(page, model.status, ctx, pictures)
        }
        Some(Page::Channel(detail)) => {
            channel(detail, model.status, ctx, pictures)
        }
        Some(Page::Tracks(page)) => {
            tracks(page, model.status, model.viewport, ctx, pictures)
        }
        Some(Page::Videos(page)) => {
            videos(page, model.status, model.viewport, ctx, pictures)
        }
        Some(Page::Discography(page)) => {
            discography(page, model.status, model.viewport, ctx, pictures)
        }
        Some(Page::Playlist(view)) => {
            playlist(view, model.status, model.viewport, ctx, pictures)
        }
        Some(Page::LikedSongs(view)) => {
            let (status, viewport) = (model.status, model.viewport);
            let ctx = RenderCtx { overrides: &|_| false, ..ctx };
            responsive(move |size| {
                let ctx = RenderCtx { overrides: &overrides, ..ctx };
                liked_songs(view, status, viewport, ctx, pictures, size.width)
            }).into()
        }
        None => status_page(model.kind, model.status, ctx),
    };

    // Без второго scrim поверх ui.rs (иначе центр становится #0a0a0a).
    container(content)
        .width(Fill)
        .height(Fill)
        .into()
}

fn album<'a, F, O>(
    detail: &'a AlbumDetail,
    status: PageStatus<'a>,
    viewport: Viewport,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
    overrides: O,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy + 'a,
    O: Fn(&str) -> bool + 'a,
{
    let ctx = RenderCtx { overrides: &|_| false, ..ctx };
    responsive(move |size| {
        let ctx = RenderCtx { overrides: &overrides, ..ctx };
        album_at_width(detail, status, viewport, ctx, pictures, size.width)
    }).into()
}

fn album_at_width<'a, F>(
    detail: &'a AlbumDetail,
    status: PageStatus<'a>,
    viewport: Viewport,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
    pane_width: f32,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let gutter = collection_gutter(ctx.viewport_w);
    let window_width = if ctx.viewport_w > 0.0 { ctx.viewport_w } else { pane_width };
    let (cover_size, gap, title_size, info_width) = album_header_widths(window_width, pane_width, gutter);
    let motion = crate::animations_enabled();
    let offset = viewport.offset;
    let (shift, opacity) = album_scroll::hero_transform(offset, motion);
    let foreground = album_scroll::fade_palette(palette, opacity);

    let eyebrow = nonempty(detail.album_type.as_deref())
        .map(|k| localize_album_type(k, lang))
        .unwrap_or_else(|| tr(lang, "artist.albums").to_owned());

    let count = detail.track_count.unwrap_or(detail.tracks.len());
    let metadata = album_metadata_spans(detail, count, lang);
    let title_height = album_title_height(&detail.title, title_size, info_width);
    let meta_height = album_metadata_height(&metadata, info_width);
    let action_height = if info_width >= 114.0 || (ctx.read_only_collection && info_width >= 74.0) {
        34.0
    } else if info_width >= 74.0 || ctx.read_only_collection {
        74.0
    } else {
        114.0
    };
    let action_gap = 10.0;
    let info_height = 18.2 + 8.0 + title_height + 10.0 + meta_height + action_gap + action_height;
    let final_h = cover_size.max(info_height) + gutter + 26.0;
    let preview_h = album_preview_height(cover_size, title_size, info_width, gutter);
    let elapsed = ctx.album_reveal.filter(|_| motion);
    let header_h = album_reveal_height(preview_h, final_h, elapsed, ctx.album_transition_ms);
    let measured_height = std::rc::Rc::new(Cell::new(header_h));

    let is_liked = detail.like_status.as_deref().and_then(LikeStatus::from_wire) == Some(LikeStatus::Like);
    let like_icon = if is_liked { Icon::HeartSolid } else { Icon::HeartOutline };
    let like_color = if is_liked { foreground.danger } else { foreground.text_sub };
    let like_label = if is_liked { tr(lang, "player.unlike") } else { tr(lang, "player.like") };

    // Иконки без громоздких пилюль Play/Shuffle (эталон 08_album.png).
    let actions = if ctx.read_only_collection {
        collection_playback_actions(TrackList::Album, &detail.tracks, foreground, lang)
    } else if let Some(url) = crate::catalog::soundcloud_entity_url(&detail.id, SoundCloudEntityKind::Album) {
        soundcloud_collection_actions(TrackList::Album, &detail.tracks, url, foreground, lang)
    } else {
        row![
            hero_icon_btn(like_icon, like_color, like_label, Some(Message::ToggleLikeCollection), foreground),
            collection_pin_button(ctx.collection_pin, foreground, lang),
            hero_icon_btn(Icon::Share, foreground.text_sub, copy_link_label(lang), Some(Message::CopyLink), foreground),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
    };

    let cover = hero_cover_button(
        detail.id.as_str(),
        detail.artwork.clone(),
        detail.title.clone(),
        cover_size,
        Icon::MusicNote,
        foreground.text_dim,
        foreground,
        pictures,
        opacity,
        ctx.album_blur.filter(|(id, _)| *id == detail.id && motion)
            .and_then(|(_, blur)| blur.sample(offset, cover_size)),
    );

    let title = text(detail.title.as_str())
        .size(title_size).font(MEDIUM).color(foreground.text_main)
        .line_height(iced::widget::text::LineHeight::Relative(1.18))
        .shaping(iced::widget::text::Shaping::Advanced)
        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
        .width(Fill);
    let meta = iced::widget::rich_text(metadata)
        .size(16).line_height(iced::widget::text::LineHeight::Relative(1.4))
        .color(foreground.text_sub).width(Fill)
        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
        .on_link_click(|id| Message::OpenArtist { id });
    let header_content = row![
        cover,
        column![
            text(eyebrow.clone())
                .size(14).line_height(iced::widget::text::LineHeight::Relative(1.3))
                .color(foreground.text_sub)
                .shaping(iced::widget::text::Shaping::Advanced),
            Space::new().height(8),
            container(title).height(title_height).clip(true),
            Space::new().height(10),
            container(meta).height(meta_height).clip(true),
            Space::new().height(action_gap),
            container(actions.wrap()).width(Fill).height(action_height),
        ]
        .width(Fill),
    ]
    .width(Fill)
    .spacing(gap)
    .align_y(Alignment::Start)
    .padding(iced::Padding { top: gutter, right: gutter, bottom: 26.0, left: gutter });

    let revealing = (header_h - final_h).abs() > 0.01;
    let header_content = album_scroll::shift_hero(header_content.into(), shift, opacity, measured_height.clone(), revealing);
    let header = hero_with_wash(detail.id.as_str(), header_h, header_content, palette, pictures);

    let tracks = unified_track_page(
        header,
        header_h,
        TrackSource::Slice(&detail.tracks),
        detail.tracks.len(),
        TrackList::Album,
        false,
        status,
        viewport,
        PageKind::Album,
        ctx,
        pictures,
    );
    let compact = album_scroll::compact_header(detail, eyebrow, count, palette, lang, gutter,
        offset, if motion { ctx.album_transition_ms as f32 / 1000.0 } else { 0.0 },
        measured_height, pictures(detail.id.as_str()));
    stack![tracks, compact].width(Fill).height(Fill).into()
}

fn album_preview_height(cover: f32, title: f32, info: f32, gutter: f32) -> f32 {
    let actions = if info >= 70.0 { 32.0 } else { 70.0 };
    let meta = 18.2 + 8.0 + (title * 1.18).ceil() + 10.0 + 22.4 + 10.0 + actions;
    cover.max(meta) + gutter + 26.0
}

fn album_reveal_height(preview: f32, full: f32, elapsed: Option<std::time::Duration>, millis: u64) -> f32 {
    let Some(elapsed) = elapsed else { return full; };
    if millis == 0 { return full; }
    let progress = (elapsed.as_secs_f32() * 1000.0 / millis as f32).min(1.0);
    preview + (full - preview) * anim::cubic_bezier(progress, 0.0, 0.0, 0.58, 1.0)
}

#[test]
fn album_reveal_starts_at_preview_size_and_skips_cached_or_reduced_motion() {
    use std::time::Duration;
    let height = |ms| album_reveal_height(200.0, 300.0, Some(Duration::from_millis(ms)), 120);
    assert_eq!(height(0), 200.0);
    assert!(height(60) > 250.0 && height(60) < 300.0);
    assert_eq!(height(120), 300.0);
    assert_eq!(album_reveal_height(200.0, 300.0, None, 120), 300.0);
    assert_eq!(album_reveal_height(200.0, 300.0, Some(Duration::ZERO), 0), 300.0);
}

fn album_header_widths(window: f32, pane: f32, gutter: f32) -> (f32, f32, f32, f32) {
    let cover = (window * 0.15).clamp(124.0, 216.0).min(pane * 0.31);
    let (gap, title) = if pane <= 360.0 {
        (14.0, (pane * 0.09).clamp(28.0, 34.0))
    } else {
        ((window * 0.024).clamp(16.0, 32.0), (window * 0.047).clamp(34.0, 70.0))
    };
    (cover, gap, title, (pane - cover - gap - gutter * 2.0).max(1.0))
}

fn album_title_height(title: &str, size: f32, width: f32) -> f32 {
    use iced::advanced::text::{self as text_layout, Paragraph as _};
    type Paragraph = <Renderer as text_layout::Renderer>::Paragraph;
    let leading = size * 1.18;
    let paragraph = Paragraph::with_text(text_layout::Text {
        content: title, bounds: Size::new(width, f32::INFINITY), size: size.into(),
        line_height: text_layout::LineHeight::Absolute(leading.into()), font: MEDIUM,
        align_x: text_layout::Alignment::Left, align_y: alignment::Vertical::Top,
        shaping: text_layout::Shaping::Advanced, wrapping: text_layout::Wrapping::WordOrGlyph,
    });
    paragraph.min_height().clamp(leading, leading * 2.0).ceil()
}

fn album_metadata_spans(detail: &AlbumDetail, count: usize, lang: Language) -> Vec<iced::widget::text::Span<'_, String>> {
    use iced::widget::text::Span;
    let mut spans = Vec::new();
    for (index, artist) in detail.artists.iter().enumerate() {
        let Some(name) = nonempty(artist.as_deref()) else { continue };
        if !spans.is_empty() { spans.push(Span::new(", ")); }
        let span = Span::new(name);
        spans.push(match detail.artist_ids.get(index).and_then(|id| nonempty(id.as_deref()))
            .filter(|id| !crate::yandex_collection::is_yandex_id(&detail.id) && !crate::yandex_collection::is_yandex_id(id)) {
            Some(id) => span.link(id.to_owned()),
            None => span,
        });
    }
    let fields = [
        nonempty(detail.year.as_deref()).map(str::to_owned),
        Some(songs_count_label(count, lang)),
        nonempty(detail.duration.as_deref()).map(|duration| localize_duration(duration, lang)),
    ];
    for field in fields.into_iter().flatten() {
        if !spans.is_empty() { spans.push(Span::new("   ")); }
        spans.push(Span::new(field.replace(' ', "\u{a0}")));
    }
    spans
}

fn album_metadata_height(spans: &[iced::widget::text::Span<'_, String>], width: f32) -> f32 {
    use iced::advanced::text::{self as text_layout, Paragraph as _};
    type Paragraph = <Renderer as text_layout::Renderer>::Paragraph;
    Paragraph::with_spans(text_layout::Text {
        content: spans, bounds: Size::new(width, f32::INFINITY), size: 16.0.into(),
        line_height: text_layout::LineHeight::Relative(1.4), font: Font::DEFAULT,
        align_x: text_layout::Alignment::Left, align_y: alignment::Vertical::Top,
        shaping: text_layout::Shaping::Advanced, wrapping: text_layout::Wrapping::WordOrGlyph,
    }).min_height().ceil()
}

fn playlist<'a, F>(
    view: PlaylistView<'a>,
    status: PageStatus<'a>,
    viewport: Viewport,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let page = view.page;
    let gutter = collection_gutter(ctx.viewport_w);
    let cover_size = if ctx.viewport_w > 0.0 {
        (ctx.viewport_w * 0.13).clamp(108.0, 188.0)
    } else {
        PLAYLIST_COVER
    };

    let privacy_icon = match page.privacy.as_deref().map(str::to_ascii_uppercase).as_deref() {
        Some("PRIVATE") => Icon::Lock,
        Some("PUBLIC") | Some("UNLISTED") => Icon::Globe,
        _ => {
            if page.owned {
                Icon::Lock
            } else {
                Icon::Globe
            }
        }
    };
    let eyebrow = row![
        glyph(privacy_icon, Ink::Custom(palette.text_sub), 11.0),
        text(match lang { Language::En => "PLAYLIST", Language::Ru => "ПЛЕЙЛИСТ" })
            .size(11)
            .font(MEDIUM)
            .color(palette.text_sub),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let mut metadata = Row::new().spacing(10).align_y(Alignment::Center);
    if let Some(author) = nonempty(page.author.as_deref()) {
        metadata = metadata.push(
            text(author)
                .size(13)
                .color(palette.text_sub)
                .shaping(iced::widget::text::Shaping::Advanced),
        );
    }
    if let Some(year) = nonempty(page.year.as_deref()) {
        metadata = metadata.push(text(year).size(13).color(palette.text_sub));
    }
    let count = page.track_count.unwrap_or(page.tracks.len());
    metadata = metadata.push(text(songs_count_label(count, lang)).size(13).color(palette.text_sub));
    if let Some(duration) = nonempty(page.duration.as_deref()) {
        metadata = metadata.push(
            row![
                glyph(Icon::Clock, Ink::Custom(palette.text_sub), 12.0),
                text(localize_duration(duration, lang))
                    .size(13)
                    .color(palette.text_sub)
                    .shaping(iced::widget::text::Shaping::Advanced),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        );
    }
    if page.unavailable_count > 0 {
        metadata = metadata.push(
            text(unavailable_label(page.unavailable_count, lang))
                .size(12)
                .color(palette.warning),
        );
    }

    // Компактные иконки действий (эталон 09_playlist.png).
    let actions = if ctx.read_only_collection {
        collection_playback_actions(TrackList::Playlist, &page.tracks, palette, lang)
    } else if let Some(url) = crate::catalog::soundcloud_entity_url(&page.id, SoundCloudEntityKind::Playlist) {
        soundcloud_collection_actions(TrackList::Playlist, &page.tracks, url, palette, lang)
    } else {
        let mut actions = Row::new()
            .spacing(6)
            .align_y(Alignment::Center)
            .push(collection_pin_button(ctx.collection_pin, palette, lang));
        if page.owned && crate::catalog::renamable_playlist_id(&page.id) {
            actions = actions
                .push(hero_icon_btn(Icon::Pencil, palette.text_sub, rename_playlist_label(lang), Some(Message::RenamePlaylist), palette))
                .push(hero_icon_btn(Icon::Trash, palette.danger, tr(lang, "action.delete"), Some(Message::DeletePlaylist), palette));
        }
        actions.push(hero_icon_btn(Icon::Share, palette.text_sub, copy_link_label(lang), Some(Message::CopyLink), palette))
    };

    let cover = hero_cover_button(
        page.id.as_str(),
        page.thumb_url.clone(),
        page.title.clone(),
        cover_size,
        Icon::MusicNote,
        palette.text_dim,
        palette,
        pictures,
        1.0,
        None,
    );

    let title_size = if ctx.viewport_w > 0.0 {
        (ctx.viewport_w * 0.020).clamp(21.0, 28.0)
    } else {
        24.0
    };

    let mut info = Column::new()
        .spacing(6)
        .width(Fill)
        .push(eyebrow)
        .push(
            text(page.title.as_str())
                .size(title_size)
                .font(MEDIUM)
                .color(palette.text_main)
                .shaping(iced::widget::text::Shaping::Advanced),
        );
    if let Some(desc) = nonempty(page.description.as_deref()) {
        info = info.push(
            text(desc)
                .size(13)
                .color(palette.text_sub)
                .line_height(1.4)
                .shaping(iced::widget::text::Shaping::Advanced),
        );
    }
    info = info.push(metadata).push(actions);

    let header: Element<'a, Message> = container(
        row![cover, info]
            .spacing(24)
            .align_y(Alignment::Center),
    )
    .width(Fill)
    .padding(iced::Padding { top: 16.0, right: gutter, bottom: 26.0, left: gutter })
    .into();

    let header_h = cover_size + 16.0 + 26.0;

    unified_track_page(
        header,
        header_h,
        TrackSource::Slice(&page.tracks),
        page.tracks.len(),
        TrackList::Playlist,
        true,
        status,
        viewport,
        PageKind::Playlist,
        ctx,
        pictures,
    )
}

fn liked_cover_colors(opacity: f32) -> [Color; 2] {
    [Color::from_rgb8(0x8a, 0x6f, 0xf5), Color::from_rgb8(0xff, 0x5c, 0xac)]
        .map(|color| with_alpha(color, opacity))
}

fn liked_songs<'a, F>(
    view: LikedView<'a>,
    status: PageStatus<'a>,
    viewport: Viewport,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
    pane_width: f32,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let page = view.page;
    let motion = crate::animations_enabled();
    let (shift, opacity) = album_scroll::hero_transform(viewport.offset, motion);
    let palette = album_scroll::fade_palette(palette, opacity);
    let [top, bottom] = liked_cover_colors(opacity);
    let gutter = collection_gutter(ctx.viewport_w);
    let window = if ctx.viewport_w > 0.0 { ctx.viewport_w } else { pane_width };
    let (cover_size, gap, _, info_width) = album_header_widths(window, pane_width, gutter);
    let (total, unavailable) = view.counts;
    let filtered_len = view.order.len();
    let is_filtered = !view.filter.trim().is_empty();

    let cover_base: Element<'a, Message> = match page.thumb_url.as_ref().and_then(|_| pictures(&page.id)) {
        Some(picture) if picture.has_cover => image(&picture.cover)
            .width(cover_size)
            .height(cover_size)
            .content_fit(ContentFit::Cover)
            .opacity(opacity)
            .border_radius(DECK_RADIUS)
            .into(),
        _ => container(glyph(
            Icon::ThumbsUp,
            Ink::Custom(with_alpha(Color::WHITE, opacity)),
            cover_size * (80.0 / 153.0),
        ))
        .width(cover_size)
        .height(cover_size)
        .center(cover_size)
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                Linear::new(Radians(std::f32::consts::PI))
                    .add_stop(0.0, top)
                    .add_stop(1.0, bottom)
                    .into(),
            )),
            border: border::rounded(DECK_RADIUS),
            ..Default::default()
        })
        .into(),
    };
    let cover_visual: Element<'a, Message> = if status.loading {
        stack![
            cover_base,
            container(anim::spinner(
                32.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.86 * opacity),
                ctx.anim_phase,
            ))
            .width(cover_size)
            .height(cover_size)
            .center(cover_size)
            .style(move |_| container::Style {
                background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.28 * opacity).into()),
                border: border::rounded(DECK_RADIUS),
                ..Default::default()
            }),
        ]
        .width(cover_size)
        .height(cover_size)
        .into()
    } else {
        cover_base
    };
    let title_str = nonempty(Some(page.title.as_str()))
        .filter(|s| !matches!(*s, "Liked Songs" | "Liked Music"))
        .unwrap_or_else(|| tr(lang, "collection.liked_title"));
    let cover = button(cover_visual)
        .padding(0)
        .on_press(Message::OpenCoverViewer {
            url: page.thumb_url.clone().or_else(|| page.tracks.first().and_then(|t| t.track.artwork.clone())),
            title: title_str.to_owned(),
        })
        .style(|_, _| button::Style::default());

    let subtitle_str = match lang {
        Language::En => "Your private collection of favorite tracks",
        Language::Ru => "Ваша приватная коллекция любимых треков",
    };

    let mut metadata = Row::new().spacing(10).align_y(Alignment::Center);
    if let Some(year) = nonempty(page.year.as_deref()) {
        metadata = metadata.push(text(year).size(16).line_height(1.4).color(palette.text_sub));
    }
    metadata = metadata.push(
        text(songs_count_label(total, lang))
            .size(16).line_height(1.4)
            .color(palette.text_sub)
            .shaping(iced::widget::text::Shaping::Advanced),
    );
    if is_filtered {
        let label = match lang {
            Language::En => format!("{filtered_len} shown"),
            Language::Ru => format!("показано {filtered_len}"),
        };
        metadata = metadata.push(text(label).size(13).color(palette.accent));
    }
    if unavailable > 0 {
        metadata = metadata.push(
            text(unavailable_label(unavailable, lang))
                .size(12)
                .color(palette.warning),
        );
    }

    // Фильтры источников прямо под meta (YouTube, SoundCloud, Yandex) 1:1 к Electron.
    let available = [LikedSource::YouTube, LikedSource::SoundCloud, LikedSource::Yandex]
        .into_iter().filter(|source| view.available_sources[source.index()]
            && (*source != LikedSource::Yandex || ctx.yandex_enabled));
    let source_switcher: Element<'a, Message> = if available.clone().count() > 1 {
        let source_row = available.fold(Row::new().spacing(2).align_y(Alignment::Center),
            |row, source| row.push(liked_source_pill(source, view.sources[source.index()], palette)));
        container(source_row)
            .padding(2)
            .style(move |_| container::Style {
                background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.06 * opacity).into()),
                border: border::rounded(3),
                ..Default::default()
            })
            .into()
    } else {
        Space::new().into()
    };
    let mut source_controls = row![source_switcher].spacing(8).align_y(Alignment::Center);
    if view.sc_import_visible && view.sources[LikedSource::SoundCloud.index()] {
        source_controls = source_controls.push(
            text(tr(lang, "collection.sc_from_electron")).size(12).color(palette.text_dim),
        );
    }

    // На строке PRIVATE только компактная пилюля [Calendar] By Date (эталон 03_liked_songs.png).
    let is_album_sort = view.sort == LikedSort::Album;
    let next_sort = if is_album_sort { LikedSort::Default } else { LikedSort::Album };
    let sort_label = match (lang, is_album_sort) {
        (Language::En, false) => "By Date",
        (Language::En, true) => "By Album",
        (Language::Ru, false) => "По дате",
        (Language::Ru, true) => "По альбому",
    };
    let sort_btn = button(
        container(
            row![
                glyph(
                    Icon::Calendar,
                    Ink::Custom(if is_album_sort { palette.accent } else { palette.text_sub }),
                    14.0,
                ),
                text(sort_label)
                    .size(12)
                    .font(MEDIUM)
                    .shaping(iced::widget::text::Shaping::Advanced),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .height(Fill)
        .center_y(Fill),
    )
    .height(28)
    .padding([0, 12])
    .on_press(Message::SetLikedSort(next_sort))
    .style(move |_, status| pill_style(palette, is_album_sort, status));

    let eyebrow_text = match lang {
        Language::En => "PRIVATE",
        Language::Ru => "ПРИВАТНЫЙ",
    };
    let eyebrow = row![
        glyph(Icon::Lock, Ink::Custom(palette.text_sub), 12.0),
        text(eyebrow_text)
            .size(14)
            .font(MEDIUM)
            .color(palette.text_sub),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let top_row = row![eyebrow, Space::new().width(Fill), sort_btn]
        .height(28)
        .align_y(Alignment::Center);

    use iced::advanced::text::Paragraph as _;
    let max_size = (window * 0.024).clamp(24.0, 42.0);
    let measured = crate::ui::fitted_label(title_str, MEDIUM, max_size, f32::INFINITY, Default::default()).min_width();
    let title_size = (max_size * info_width / measured.max(1.0)).floor().clamp(18.0, max_size);

    let header: Element<'a, Message> = container(
        row![
            cover,
            column![
                top_row,
                text(title_str)
                    .size(title_size).line_height(1.18)
                    .font(MEDIUM)
                    .color(palette.text_main)
                    .shaping(iced::widget::text::Shaping::Advanced),
                text(subtitle_str)
                    .size(16).line_height(1.4)
                    .color(palette.text_sub)
                    .shaping(iced::widget::text::Shaping::Advanced),
                metadata,
                source_controls,
            ]
            .spacing(10)
            .width(Fill),
        ]
        .spacing(gap)
        .align_y(Alignment::Start),
    )
    .width(Fill)
    .padding(iced::Padding {
        top: gutter,
        right: gutter,
        bottom: 26.0,
        left: gutter,
    })
    .into();

    let info_height = 28.0 + title_size * 1.18 + 2.0 * 16.0 * 1.4 + 29.0 + 40.0;
    let header_h = cover_size.max(info_height) + gutter + 26.0;
    let measured_height = std::rc::Rc::new(Cell::new(header_h));
    let header = album_scroll::shift_hero(header, shift, opacity, measured_height.clone(), false);
    let palette = ctx.palette;

    let source = TrackSource::Indexed {
        tracks: &page.tracks,
        indices: view.order,
    };

    if filtered_len == 0 && !page.tracks.is_empty() && is_filtered {
        let clear = button(text(tr(lang, "search.clear")).size(12).font(MEDIUM))
            .padding([6, 12])
            .on_press(Message::SetLikedFilter(String::new()))
            .style(move |_, status| action_style(palette, false, false, status));
        let empty_box = container(
            column![
                text(tr(lang, "liked.no_matching")).size(14).color(palette.text_sub),
                clear,
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .width(Fill)
        .padding([48, 24])
        .center_x(Fill);
        let mut content = column![header, empty_box];
        if status.has_more || status.error.is_some() {
            content = content.extend(page_footer(status, true, palette, lang));
        }
        if let Some((route, token)) = ctx.auto_page {
            content = content.push(page_end(route, token));
        }
        return crate::wheel_scroll::smooth(scrollable(content)
            .id(scroll_id(PageKind::LikedSongs, ctx.route))
            .direction(thin_vertical())
            .style(thin_scroll_style)
            .width(Fill)
            .height(Fill)
            .on_scroll(move |vp| on_scroll(ctx.route, vp)), ctx.smooth_wheel);
    }

    let tracks = unified_track_page(
        header,
        header_h,
        source,
        filtered_len,
        TrackList::LikedSongs,
        true,
        status,
        viewport,
        PageKind::LikedSongs,
        ctx,
        pictures,
    );
    let compact = album_scroll::liked_header(title_str, if is_filtered { filtered_len } else { total },
        palette, lang, gutter, viewport.offset, if motion { ctx.album_transition_ms as f32 / 1000.0 } else { 0.0 },
        measured_height);
    stack![tracks, compact].width(Fill).height(Fill).into()
}

fn liked_source_pill(source: LikedSource, active: bool, p: DeckPalette) -> Element<'static, Message> {
    use crate::glyph::Shape;
    let (shape, color, label) = match source {
        LikedSource::YouTube => (Shape::YouTubeMusic, p.brand_youtube, "YouTube Music"),
        LikedSource::SoundCloud => (Shape::CloudOutline, p.brand_soundcloud, "SoundCloud"),
        LikedSource::Yandex => (Shape::Yandex, p.brand_yandex, "Yandex Music"),
    };
    crate::ui::source_pill(p, shape, color, label, active, Message::ToggleLikedSource(source))
}

fn soundcloud_collection_actions(
    list: TrackList,
    tracks: &[EntityTrack],
    permalink: String,
    palette: DeckPalette,
    lang: Language,
) -> Row<'static, Message> {
    collection_playback_actions(list, tracks, palette, lang)
        .push(hero_icon_btn(Icon::Share, palette.text_sub, copy_link_label(lang), Some(Message::CopySoundCloudLink(permalink)), palette))
}

fn collection_playback_actions(
    list: TrackList,
    tracks: &[EntityTrack],
    palette: DeckPalette,
    lang: Language,
) -> Row<'static, Message> {
    let playable = first_available(tracks).is_some();
    let play_label = match lang {
        Language::En => "Play all",
        Language::Ru => "Воспроизвести все",
    };
    row![
        hero_icon_btn(Icon::Play, palette.accent, play_label, playable.then_some(Message::PlayAll(list)), palette),
        hero_icon_btn(Icon::Plus, palette.text_sub, tr(lang, "player.add_to_queue"), playable.then_some(Message::QueueAll(list)), palette),
    ].spacing(6).align_y(Alignment::Center)
}

mod artist_badge;
use artist_badge::ArtistBadge;

fn artist<'a, F>(
    page: ArtistPage<'a>,
    status: PageStatus<'a>,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let soundcloud_link = crate::catalog::soundcloud_entity_url(page.id, SoundCloudEntityKind::Artist);
    let detail = page.detail;

    // 240px баннер со скруглением 5px, левым затемнением, 52px именем и кнопкой Subscribe (10_artist.png).
    let banner_key = format!("artist-banner:{}", page.id);
    let banner_img: Element<'a, Message> = match pictures(banner_key.as_str()).or_else(|| pictures(page.id)) {
        Some(pic) => image(&pic.cover)
            .width(Fill)
            .height(Length::Fixed(ARTIST_BANNER_H))
            .content_fit(ContentFit::Cover)
            .border_radius(DECK_RADIUS)
            .into(),
        None => container(Space::new().width(Fill).height(ARTIST_BANNER_H))
            .width(Fill)
            .style(move |_| container::Style {
                background: Some(palette.mantle.into()),
                ..Default::default()
            })
            .into(),
    };

    let banner_scrim = container(Space::new().width(Fill).height(ARTIST_BANNER_H))
        .width(Fill)
        .style(|_| container::Style {
            background: Some(Background::Gradient(
                Linear::new(Radians(std::f32::consts::FRAC_PI_4))
                    .add_stop(0.0, Color::from_rgba(0.06, 0.06, 0.08, 0.88))
                    .add_stop(0.55, Color::from_rgba(0.06, 0.06, 0.08, 0.42))
                    .add_stop(1.0, Color::from_rgba(0.06, 0.06, 0.08, 0.10))
                    .into(),
            )),
            ..Default::default()
        });

    let mut stats = Row::new().spacing(24).align_y(Alignment::Center);
    if let Some(value) = nonempty(detail.monthly_listeners.as_deref()) {
        stats = stats.push(icon_stat(Icon::Headphones, format_compact_views(value), palette));
    }
    if let Some(value) = nonempty(detail.subscribers.as_deref()) {
        stats = stats.push(icon_stat(Icon::Users, format_compact_views(value), palette));
    }
    if let Some(value) = nonempty(detail.views.as_deref()) {
        stats = stats.push(icon_stat(Icon::Eye, format_compact_views(value), palette));
    }

    let sub_label = if detail.subscribed {
        tr(lang, "artist.subscribed")
    } else {
        tr(lang, "artist.subscribe")
    };
    let sub_msg = detail.channel_id.clone().map(|channel_id| Message::ToggleSubscribe {
        channel_id,
        subscribe: !detail.subscribed,
    });
    let sub_btn = button(
        row![
            text(if detail.subscribed { "" } else { "+" }).size(14).font(STRONG),
            text(sub_label)
                .size(13)
                .font(MEDIUM)
                .shaping(iced::widget::text::Shaping::Advanced),
        ]
        .spacing(if detail.subscribed { 0 } else { 5 })
        .align_y(Alignment::Center),
    )
    .height(32)
    .padding([5, 12])
    .on_press_maybe(sub_msg)
    .style(move |_, status| {
        let bg = if detail.subscribed {
            match status {
                button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.20),
                _ => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            }
        } else {
            match status {
                button::Status::Hovered => Color::WHITE,
                _ => palette.text_main,
            }
        };
        button::Style {
            background: Some(bg.into()),
            text_color: if detail.subscribed { palette.text_main } else { palette.crust },
            border: border::rounded(9),
            ..Default::default()
        }
    });

    let artist_title_size = if ctx.viewport_w > 0.0 {
        (ctx.viewport_w * 0.05).clamp(48.0, 64.0)
    } else {
        64.0
    };

    let artist_actions: Element<'a, Message> = if let Some(url) = soundcloud_link.clone() {
        soundcloud_collection_actions(TrackList::TopSongs, &detail.top_songs, url, palette, lang).into()
    } else {
        sub_btn.into()
    };
    let mut badges = Row::new().spacing(8).align_y(Alignment::Center);
    if detail.artist_pro {
        badges = badges.push(ArtistBadge::Pro.view(palette, lang));
    }
    if detail.verified {
        badges = badges.push(ArtistBadge::Verified.view(palette, lang));
    }
    let artist_name = crate::ui::overflow_tip(
        palette,
        Element::new(crate::ui::FittedLabel {
            value: detail.name.as_str().into(),
            size: artist_title_size,
            font: STRONG,
            color: Some(Color::WHITE),
            width: Length::Shrink,
            line_height: iced::advanced::text::LineHeight::Relative(1.1),
        }),
        detail.name.as_str(), STRONG, artist_title_size,
    );
    let artist_title: Element<'_, Message> = if detail.artist_pro || detail.verified {
        column![badges, artist_name].spacing(4).into()
    } else {
        artist_name
    };
    let banner_overlay = container(column![artist_title, stats, artist_actions].spacing(10))
        .padding(iced::Padding { top: 20.0, right: 32.0, bottom: 26.0, left: 40.0 })
        .align_y(Alignment::End)
        .width(Fill)
        .height(ARTIST_BANNER_H);

    let banner = container(
        stack![banner_img, banner_scrim, banner_overlay]
            .width(Fill)
            .height(Length::Fixed(ARTIST_BANNER_H)),
    )
    .width(Fill)
    .height(ARTIST_BANNER_H)
    .clip(true)
    .style(|_| container::Style {
        border: border::rounded(DECK_RADIUS),
        ..Default::default()
    });

    let header = container(banner).padding(iced::Padding {
        top: 16.0,
        right: 32.0,
        bottom: 20.0,
        left: 32.0,
    });

    let mut sections = Column::new().spacing(24).padding(iced::Padding {
        top: 0.0,
        right: 32.0,
        bottom: 28.0,
        left: 32.0,
    });
    let mut has_content = false;

    if !detail.top_songs.is_empty() {
        has_content = true;
        let see_all = (nonempty(detail.see_all_songs_id.as_deref()).is_some()
            || detail.top_songs.len() > ARTIST_PREVIEW_SONGS)
            .then_some(Message::Page(PageAction::AllSongs));
        let mut rows = Column::new().spacing(0);
        for (index, track) in detail.top_songs.iter().take(ARTIST_PREVIEW_SONGS).enumerate() {
            rows = rows.push(track_row(track, index, TrackList::TopSongs, true, ctx, pictures));
        }
        sections = sections.push(section(
            tr(lang, "artist.top_songs"),
            see_all,
            container(rows).padding(iced::Padding { top: 12.0, ..Default::default() }).into(),
            ctx,
        ));
    }

    if detail.albums_id.is_some() || detail.singles_id.is_some()
        || !detail.albums_preview.is_empty() || !detail.singles_preview.is_empty()
    {
        has_content = true;
        let see_all = Some(Message::Page(PageAction::Discography));
        let viewport = page.carousels[Carousel::Discography as usize].viewport;
        let strip = crate::home_view::virtual_shelf(page.releases.len(), RELEASE_CARD, viewport, |index| {
            let ArtistSongsItem::Album(album) = &page.releases[index] else {
                return (crate::home_view::ShelfSlot::Card(index, String::new()), Space::new().into());
            };
            let key = crate::home_view::ShelfSlot::Card(index, album.album.id.clone());
            (key, discography_card(album, RELEASE_CARD, true, ctx, pictures))
        });
        let carousel = horizontal_carousel(strip, page, Carousel::Discography, palette);
        sections = sections.push(section(
            tr(lang, "artist.discography"),
            see_all,
            carousel,
            ctx,
        ));
    }

    if !detail.videos_preview.is_empty() {
        has_content = true;
        let see_all = (detail.videos_id.is_some() || detail.videos_preview.len() > PREVIEW_ITEMS)
            .then_some(Message::Page(PageAction::AllVideos));
        let mut strip = Row::new().spacing(14);
        for (index, track) in detail.videos_preview.iter().take(PREVIEW_ITEMS).enumerate() {
            strip = strip.push(video_carousel_card(track, index, TrackList::ArtistVideos, palette, pictures));
        }
        sections = sections.push(section(
            tr(lang, "artist.videos"),
            see_all,
            horizontal_carousel(strip.into(), page, Carousel::Videos, palette),
            ctx,
        ));
    }

    if !detail.playlists_preview.is_empty() {
        has_content = true;
        let mut strip = Row::new().spacing(14);
        let visible = if soundcloud_link.is_some() { detail.playlists_preview.len() } else { PREVIEW_ITEMS };
        for pl in detail.playlists_preview.iter().take(visible) {
            strip = strip.push(playlist_card(pl, palette, pictures));
        }
        sections = sections.push(section(
            tr(lang, "artist.playlists"),
            None,
            horizontal_carousel(strip.into(), page, Carousel::Playlists, palette),
            ctx,
        ));
    }

    if !detail.related.is_empty() {
        has_content = true;
        let mut strip = Row::new().spacing(16);
        for related in detail.related.iter().take(PREVIEW_ITEMS) {
            strip = strip.push(artist_circle_card(related, palette, pictures));
        }
        sections = sections.push(section(
            tr(lang, "artist.related"),
            None,
            horizontal_carousel(strip.into(), page, Carousel::Related, palette),
            ctx,
        ));
    }

    if !detail.description.trim().is_empty() {
        has_content = true;
        let long = detail.description.chars().count() > 260;
        let bio_text = if long && !page.about_expanded {
            let cut: String = detail.description.chars().take(260).collect();
            format!("{cut}...")
        } else {
            detail.description.clone()
        };
        let mut about_col = Column::new().spacing(8).push(
            text(bio_text)
                .size(14)
                .line_height(1.5)
                .color(palette.text_sub)
                .shaping(iced::widget::text::Shaping::Advanced),
        );
        if long {
            let toggle_label = if page.about_expanded {
                tr(lang, "artist.show_less")
            } else {
                tr(lang, "artist.read_more")
            };
            about_col = about_col.push(
                button(text(toggle_label).size(12).font(MEDIUM))
                    .padding([4, 10])
                    .on_press(Message::ToggleAboutExpanded)
                    .style(move |_, status| pill_style(palette, false, status)),
            );
        }
        sections = sections.push(section(tr(lang, "artist.about"), None, about_col.into(), ctx));
    }

    if !has_content {
        if status.loading {
            sections = sections.push(loading_rows(palette, ctx.anim_phase, ctx.viewport_w, true, 5, 0.0));
        } else if status.error.is_none() {
            sections = sections.push(empty(
                match lang { Language::En => "No public artist content available", Language::Ru => "Нет публичного контента артиста" },
                palette,
            ));
        }
    }

    column![
        crate::wheel_scroll::smooth(scrollable(column![header, sections])
            .id(scroll_id(PageKind::Artist, ctx.route))
            .direction(thin_vertical())
            .style(thin_scroll_style)
            .height(Fill)
            .on_scroll(move |vp| on_scroll(ctx.route, vp)), ctx.smooth_wheel),
    ]
    .extend(page_footer(status, has_content, palette, lang))
    .spacing(2)
    .height(Fill)
    .into()
}

fn channel<'a, F>(
    detail: &'a ChannelDetail,
    status: PageStatus<'a>,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let mut badges = Row::new().spacing(8).push(badge("Channel", palette.accent));
    if detail.subscribed {
        badges = badges.push(badge(tr(lang, "artist.subscribed"), palette.success));
    }
    let mut stats = Row::new().spacing(16);
    if let Some(value) = nonempty(detail.subscribers.as_deref()) {
        stats = stats.push(icon_stat(Icon::Users, format_compact_views(value), palette));
    }
    let play = first_available(&detail.videos_preview).map(|index| Message::Play {
        list: TrackList::ChannelVideos,
        index,
    });
    let channel_circle_key = format!("artist-circle:{}", detail.channel_id);
    let channel_art: Element<'a, Message> = match pictures(channel_circle_key.as_str())
        .or_else(|| pictures(detail.channel_id.as_str()))
    {
        Some(pic) => container(
            image(&pic.cover)
                .width(Length::Fixed(HEADER_COVER))
                .height(Length::Fixed(HEADER_COVER))
                .content_fit(ContentFit::Cover)
                .border_radius(HEADER_COVER * 0.5),
        )
        .width(HEADER_COVER)
        .height(HEADER_COVER)
        .clip(true)
        .style(|_| container::Style {
            border: border::rounded(HEADER_COVER / 2.0)
                .width(1)
                .color(Color::from_rgba(0.0, 0.0, 0.0, 0.28)),
            ..Default::default()
        })
        .into(),
        None => artwork(
            detail.channel_id.as_str(),
            Length::Fixed(HEADER_COVER),
            Length::Fixed(HEADER_COVER),
            true,
            HEADER_COVER / 2.0,
            palette,
            pictures,
        ),
    };
    let header = row![
        channel_art,
        column![
            badges,
            text(detail.name.as_str()).size(32).font(STRONG).color(palette.text_main),
            stats,
            primary_action(Icon::Play, play_label(lang), play, palette),
        ]
        .spacing(12)
        .width(Fill),
    ]
    .spacing(24)
    .align_y(Alignment::End)
    .padding(24);

    let mut sections = Column::new().spacing(24).padding(iced::Padding {
        top: 0.0,
        right: 28.0,
        bottom: 24.0,
        left: 28.0,
    });
    if !detail.videos_preview.is_empty() || detail.videos_id.is_some() {
        let see_all = (detail.videos_id.is_some() || detail.videos_preview.len() > PREVIEW_ITEMS)
            .then_some(Message::Page(PageAction::AllVideos));
        let content: Element<'a, Message> = if detail.videos_preview.is_empty() {
            if status.loading {
                loading_rows(palette, ctx.anim_phase, ctx.viewport_w, false, 4, 0.0)
            } else {
                text("Open the full list to browse uploads.")
                    .size(14)
                    .color(palette.text_dim)
                    .into()
            }
        } else {
            video_grid(
                TrackSource::Slice(&detail.videos_preview),
                TrackList::ChannelVideos,
                0..detail.videos_preview.len().min(PREVIEW_ITEMS),
                palette,
                lang,
                pictures,
            )
        };
        sections = sections.push(section(tr(lang, "artist.videos"), see_all, content, ctx));
    } else if status.loading {
        sections = sections.push(loading_rows(palette, ctx.anim_phase, ctx.viewport_w, false, 4, 0.0));
    } else if status.error.is_none() {
        sections = sections.push(empty("No public videos available", palette));
    }
    if !detail.description.trim().is_empty() {
        sections = sections.push(section(
            tr(lang, "artist.about"),
            None,
            text(detail.description.as_str())
                .size(14)
                .line_height(1.5)
                .color(palette.text_sub)
                .into(),
            ctx,
        ));
    }

    column![
        crate::wheel_scroll::smooth(scrollable(column![header, sections])
            .id(scroll_id(PageKind::Channel, ctx.route))
            .direction(thin_vertical())
            .style(thin_scroll_style)
            .height(Fill)
            .on_scroll(move |vp| on_scroll(ctx.route, vp)), ctx.smooth_wheel),
    ]
    .extend(page_footer(status, !detail.videos_preview.is_empty(), palette, lang))
    .spacing(4)
    .height(Fill)
    .into()
}

fn tracks<'a, F>(
    page: TrackPage<'a>,
    status: PageStatus<'a>,
    viewport: Viewport,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let len = page.tracks.len();
    let portrait = page.artist_id.and_then(pictures);
    let initial = status.loading && len == 0;
    let header = artist_sheet::heading(page, len, initial, ctx, portrait);
    let mut sheet = column![header].height(Fill).width(Fill);
    if page.likes_only && len == 0 && !initial && status.error.is_none() {
        return sheet.push(artist_sheet::no_likes(ctx.palette, ctx.lang)).into();
    }
    if len > 0 || initial {
        sheet = sheet.push(artist_sheet::labels(ctx.palette, ctx.lang));
    }
    let body = track_body(
        page.tracks, len, page.list, page.show_album,
        status, viewport, PageKind::Songs, ctx, pictures,
    );
    sheet.push(crate::keyed::reset_on(page.likes_only, body)).into()
}

fn videos<'a, F>(
    page: VideoPage<'a>,
    status: PageStatus<'a>,
    viewport: Viewport,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let play = page.videos.first_available().map(|index| Message::Play {
        list: page.list,
        index,
    });
    let len = page.videos.len();
    let header = detail_header(page.title, page.subtitle, Some(play), palette, lang);
    let body: Element<'_, Message> = if len == 0 {
        list_empty(PageKind::Videos, status, ctx)
    } else {
        let rows = len / VIDEO_COLUMNS + usize::from(len % VIDEO_COLUMNS != 0);
        let range = viewport.range(rows, VIDEO_ROW);
        let start = range.start.saturating_mul(VIDEO_COLUMNS);
        let end = range.end.saturating_mul(VIDEO_COLUMNS).min(len);
        let mut content = Column::new().spacing(0).push(Space::new().height(range.start as f32 * VIDEO_ROW));
        content = content.push(video_grid(page.videos, page.list, start..end, palette, lang, pictures));
        content = content.push(Space::new().height((rows - range.end) as f32 * VIDEO_ROW));
        crate::wheel_scroll::smooth(scrollable(content)
            .id(scroll_id(PageKind::Videos, ctx.route))
            .direction(thin_vertical())
            .style(thin_scroll_style)
            .height(Fill)
            .on_scroll(move |vp| on_scroll(ctx.route, vp)), ctx.smooth_wheel)
    };
    column![header, body]
        .extend(page_footer(status, len > 0, palette, lang))
        .spacing(4)
        .height(Fill)
        .into()
}

fn discography<'a, F>(
    page: ReleasePage<'a>,
    status: PageStatus<'a>,
    viewport: Viewport,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy + 'a,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let mut tabs = Row::new().spacing(4).padding(5);
    for kind in ReleaseKind::ALL {
        use iced::advanced::text::Paragraph as _;
        let selected = kind == page.kind;
        let label = kind.label(lang);
        let width = crate::ui::fitted_label(label, MEDIUM, TAB_FONT_SIZE, f32::INFINITY, Default::default()).min_width();
        let visual = iced::widget::canvas(tab::Tab { palette, selected, label })
            .width(width + 28.8).height(30);
        let action = Message::Page(PageAction::DiscographyKind(kind));
        tabs = tabs.push(focus_button::wrap(
            button(visual).padding(0)
                .on_press(action.clone())
                .style(move |_, _| button::Style {
                    border: border::rounded(3),
                    shadow: if selected {
                        iced::Shadow { color: palette.accent.scale_alpha(0.25), blur_radius: 12.0, ..Default::default() }
                    } else { Default::default() },
                    ..Default::default()
                }),
            iced::widget::Id::new(match kind { ReleaseKind::Album => "artist-sheet-albums", ReleaseKind::Single => "artist-sheet-singles" }),
            action, palette.text_main, 3.0,
        ));
    }
    let len = release_count(page.items, page.kind);
    let rail = container(tabs).style(move |_| container::Style {
        background: Some(palette.scrim_panel().into()),
        border: border::rounded(3).width(1).color(palette.border_subtle),
        ..Default::default()
    });
    let back = artist_sheet::back(palette, lang);
    let header = column![stack![
        container(rail).width(Fill).center_x(Fill).padding([12, 32]),
        container(back).width(Fill).align_x(alignment::Horizontal::Right)
            .padding(iced::Padding { top: 16.0, right: 16.0, ..Default::default() }),
    ], container(Space::new().height(1)).width(Fill).style(move |_| container::Style {
        background: Some(palette.border_subtle.into()), ..Default::default()
    })];
    let motion = ctx.smooth_wheel;
    let phase = ctx.anim_phase;
    let ctx = RenderCtx { overrides: &|_| false, ..ctx };
    let body: Element<'a, Message> = if len == 0 && !status.loading {
        list_empty(PageKind::Discography, status, ctx)
    } else {
        responsive(move |size| {
            let (columns, width, row_height) = discography_grid(size.width);
            let card = width.min(RELEASE_CARD);
            let range = discography_range(viewport, len, size.width);
            let mut rows = Column::new();
            if len == 0 {
                for start in (0..8).step_by(columns) {
                    let mut row = Row::new().spacing(16);
                    for index in start..(start + columns).min(8) {
                        row = row.push(container(anim::card_skeleton((card - 16.0).max(1.0), phase + index as f32 * 0.04, palette))
                            .width(width).height(row_height).padding(8));
                    }
                    rows = rows.push(row);
                }
            } else {
                let mut releases = vec![(ReleaseRowKey::Leading,
                    Space::new().height((range.start / columns) as f32 * row_height).into())];
                let mut albums = page.items.iter().filter_map(|item| match item {
                    ArtistSongsItem::Album(album) if page.kind.matches(album.album_type.as_deref()) => Some(album),
                    _ => None,
                }).skip(range.start);
                for start in (range.start..range.end).step_by(columns) {
                    let mut row = Row::new().spacing(16);
                    let mut ids = Vec::with_capacity(columns);
                    for _ in start..(start + columns).min(range.end) {
                        if let Some(album) = albums.next() {
                            ids.push(album.album.id.clone());
                            row = row.push(container(discography_card(album, card, false, ctx, pictures))
                                .width(width).height(row_height));
                        }
                    }
                    releases.push((ReleaseRowKey::Cards(start, ids), row.into()));
                }
                let after = len.div_ceil(columns).saturating_sub(range.end.div_ceil(columns));
                releases.push((ReleaseRowKey::Trailing, Space::new().height(after as f32 * row_height).into()));
                rows = rows.push(crate::keyed::column(releases));
            }
            let kind = page.kind;
            crate::wheel_scroll::smooth(scrollable(rows.padding([16, 24]).width(Fill))
                .id(scroll_id(PageKind::Discography, ctx.route))
                .direction(thin_vertical()).style(thin_scroll_style).height(Fill)
                .on_scroll(move |vp| Message::DiscographyScroll {
                    route: ctx.route, kind, offset: vp.absolute_offset().y, height: vp.bounds().height, width: vp.bounds().width,
                }), motion)
        }).into()
    };

    let body = crate::keyed::reset_on(page.kind, body);
    let mut sheet = column![header, body].height(Fill).width(Fill);
    if status.has_more || status.error.is_some() {
        sheet = sheet.extend(page_footer(status, len > 0, palette, lang));
    }
    container(sheet).width(Fill).height(Fill)
        .style(move |_| container::Style { background: Some(palette.sheet().into()), ..Default::default() })
        .into()
}

#[derive(Clone, Eq, Hash, PartialEq)]
enum ReleaseRowKey {
    Leading,
    Cards(usize, Vec<String>),
    Trailing,
}

fn discography_grid(width: f32) -> (usize, f32, f32) {
    let available = (width - 48.0).max(1.0);
    let columns = ((available + 16.0) / 156.0).floor().max(1.0) as usize;
    let width = ((available - (columns - 1) as f32 * 16.0) / columns as f32).max(1.0);
    (columns, width, crate::home_view::card_height(width.min(RELEASE_CARD)) + 16.0)
}

pub(super) fn discography_range(viewport: Viewport, len: usize, width: f32) -> Range<usize> {
    let (columns, _, height) = discography_grid(if width > 0.0 { width } else { 1000.0 });
    let rows = viewport.range(len.div_ceil(columns), height);
    (rows.start * columns)..(rows.end * columns).min(len)
}

fn discography_card<'a, F>(release: &EntityAlbum, size: f32, shelf: bool, ctx: RenderCtx<'a, '_>, pictures: F) -> Element<'a, Message>
where F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let album = &release.album;
    let kind = nonempty(album.album_type.as_deref())
        .filter(|kind| !kind.eq_ignore_ascii_case("album") || !ReleaseKind::Single.matches(release.album_type.as_deref()))
        .or(release.album_type.as_deref()).unwrap_or("Album");
    let (names, artist_ids) = if release.artists.is_empty() {
        (vec![Some(album.artist.clone())], Vec::new())
    } else {
        (release.artists.clone(), release.artist_ids.clone())
    };
    let item = crate::catalog::HomeItem {
        id: album.id.clone(), item_type: "album".into(), display_type: Some(localize_album_type(kind, ctx.lang)),
        title: album.title.clone(), artists: names, artist_ids,
        thumb_url: album.artwork.clone(), album_id: Some(album.id.clone()), playlist_id: None,
        year: album.year.clone(), description: None, is_pinned: false, duration: None, views: None, source: None,
    };
    let cards = ctx.release_cards;
    let id = Some(album.id.as_str());
    let active = cards.active == id;
    crate::home_view::media_card(
        &item, size, !shelf || !crate::catalog::is_soundcloud_url(&album.id),
        &format!("release:{shelf}:{}", album.id),
        cards.hovered == id, cards.artwork == id, active, ctx.is_playing,
        cards.loading == id || (active && ctx.is_loading), ctx.palette, ctx.anim_phase, &pictures,
    ).map(|msg| Message::ReleaseCard(Box::new(msg)))
}

#[allow(clippy::too_many_arguments)]
/// Единый скролл (Hero + виртуализированные строки) чтобы скроллбар шел на всю высоту.
#[allow(clippy::too_many_arguments)]
fn unified_track_page<'a, F>(
    header: Element<'a, Message>,
    header_height: f32,
    tracks: TrackSource<'a>,
    len: usize,
    list: TrackList,
    show_album: bool,
    status: PageStatus<'a>,
    viewport: Viewport,
    kind: PageKind,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let mut page_col = Column::new().spacing(0).width(Fill).push(header);
    if len == 0 {
        page_col = page_col.push(
            container(list_empty(kind, status, ctx))
                .width(Fill)
                .padding([32, 0]),
        );
        if status.has_more {
            page_col = page_col.extend(page_footer(status, false, ctx.palette, ctx.lang));
        }
    } else {
        let list_vp = Viewport {
            offset: (viewport.offset - header_height).max(0.0),
            height: if viewport.height > 0.0 { viewport.height } else { 720.0 },
        };
        let range = list_vp.range(len, TRACK_ROW);
        let rows_col = virtual_track_rows(tracks, len, range, TRACK_ROW, list, show_album, ctx, pictures);
        let rows_surface: Element<'a, Message> = if list == TrackList::Album {
            container(rows_col)
                .width(Fill)
                .style(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.12).into()),
                    ..Default::default()
                })
                .into()
        } else {
            rows_col
        };
        page_col = page_col.push(rows_surface);
        page_col = page_col.extend(page_footer(status, true, ctx.palette, ctx.lang));
    }

    if let Some((route, token)) = ctx.auto_page {
        page_col = page_col.push(page_end(route, token));
    }

    crate::wheel_scroll::smooth(scrollable(page_col)
        .id(scroll_id(kind, ctx.route))
        .direction(thin_vertical())
        .style(thin_scroll_style)
        .width(Fill)
        .height(Fill)
        .on_scroll(move |vp| on_scroll(ctx.route, vp)), ctx.smooth_wheel)
}

#[allow(clippy::too_many_arguments)]
fn track_body<'a, F>(
    tracks: TrackSource<'a>,
    len: usize,
    list: TrackList,
    show_album: bool,
    status: PageStatus<'a>,
    viewport: Viewport,
    kind: PageKind,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    if len == 0 && ctx.auto_page.is_none() {
        return list_empty(kind, status, ctx);
    }
    let row_height = track_row_height(list);
    let range = viewport.range(len, row_height);
    let mut content = if len == 0 {
        Column::new().push(container(list_empty(kind, status, ctx)).height(152))
    } else {
        Column::new().push(virtual_track_rows(tracks, len, range, row_height, list, show_album, ctx, pictures))
    };
    // Кнопка Load more и ошибки живут ВНУТРИ прокрутки, не перекрывая нижние строки.
    content = content.extend(page_footer(status, len > 0, ctx.palette, ctx.lang));
    if let Some((route, token)) = ctx.auto_page {
        content = content.push(page_end(route, token));
    }
    crate::wheel_scroll::smooth(scrollable(content)
        .id(scroll_id(kind, ctx.route))
        .direction(thin_vertical())
        .style(thin_scroll_style)
        .height(Fill)
        .on_scroll(move |vp| on_scroll(ctx.route, vp)), ctx.smooth_wheel)
}

#[derive(Clone, Eq, Hash, PartialEq)]
enum TrackRowKey {
    Leading,
    Track(TrackList, usize, String),
    Trailing,
}

#[allow(clippy::too_many_arguments)]
fn virtual_track_rows<'a, F>(
    tracks: TrackSource<'a>,
    len: usize,
    range: Range<usize>,
    row_height: f32,
    list: TrackList,
    show_album: bool,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let top = range.start as f32 * row_height;
    let bottom = (len - range.end) as f32 * row_height;
    let mut rows = Vec::with_capacity(range.len() + 2);
    rows.push((TrackRowKey::Leading, Space::new().height(top).into()));
    let mut rows = tracks.fold(range, rows, |mut rows, index, track| {
        rows.push((TrackRowKey::Track(list, index, track.track.id.clone()),
            track_row(track, index, list, show_album, ctx, pictures)));
        rows
    });
    rows.push((TrackRowKey::Trailing, Space::new().height(bottom).into()));
    crate::keyed::column(rows)
}

#[allow(clippy::too_many_arguments)]
fn track_row<'a, F>(
    track: &'a EntityTrack,
    index: usize,
    list: TrackList,
    show_album: bool,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let picture = pictures(&track.track.id);
    let has_override = (ctx.overrides)(&track.track.id);
    let ctx = RenderCtx { overrides: &|_| false, ..ctx };
    responsive(move |size| track_row_at_width(track, index, list, show_album, size.width, ctx, |_| picture, has_override))
        .height(track_row_height(list))
        .into()
}

pub(crate) fn track_row_height(list: TrackList) -> f32 {
    if matches!(list, TrackList::TopSongs | TrackList::AllSongs) { ARTIST_TRACK_ROW } else { TRACK_ROW }
}

fn track_album_width(row_width: f32, horizontal_padding: f32, show_album: bool) -> Option<f32> {
    let content_width = row_width - 2.0 * horizontal_padding;
    (show_album && content_width >= 500.0).then(|| (content_width * 0.25).clamp(128.0, 250.0))
}

fn artist_action_width(alpha: f32) -> f32 {
    ACTION_SLOT_W * alpha.clamp(0.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn track_row_at_width<'a, F>(
    track: &'a EntityTrack,
    index: usize,
    list: TrackList,
    show_album: bool,
    row_width: f32,
    ctx: RenderCtx<'a, '_>,
    pictures: F,
    has_override: bool,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let palette = ctx.palette;
    let lang = ctx.lang;
    let read_only = ctx.read_only_collection;
    let available = track.is_available != Some(false);
    let artist_list = matches!(list, TrackList::TopSongs | TrackList::AllSongs);
    let row_height = track_row_height(list);
    let (left_gutter, right_gutter, index_width, cover_size, title_size, index_height) = if artist_list {
        (0.0, 10.0, 40.0, 40.0, 16.0, 32.0)
    } else {
        let gutter = collection_gutter(ctx.viewport_w);
        let index = if list == TrackList::LikedSongs { 38.0 } else { 28.0 };
        (gutter, gutter, index, TRACK_COVER, 14.0, 28.0)
    };
    let album_column = if show_album { row_width * 0.25 } else { 0.0 };
    let artist_meta_width = 112.0 + album_column - right_gutter;
    let hover_key = format!("entity:{list:?}:{index}:{}", track.track.id);
    let (hovered, actions_alpha, cover_alpha, _) = ctx.track_hover.visual(&hover_key);
    let (is_hovered, actions_alpha, cover_alpha) = if ctx.hovered_row == Some(index) {
        (true, 1.0, 1.0)
    } else {
        (hovered, actions_alpha, cover_alpha)
    };
    let is_active = ctx.current_track_id.is_some_and(|cur| !cur.is_empty() && cur == track.track.id);
    let play = available.then_some(Message::Play { list, index });
    let title_color = if is_active {
        palette.accent
    } else if available {
        palette.text_main
    } else {
        with_alpha(palette.text_main, 0.42)
    };

    let title = button(ellipsized(&track.track.title, title_size, Some(MEDIUM), None))
    .width(Fill)
    .padding(0)
    .on_press_maybe(play.clone())
    .style(move |_, status| title_style(title_color, palette, status));
    let title = crate::ui::overflow_tip(palette, title, track.track.title.as_str(), MEDIUM, title_size);
    let mut heading = Row::new().spacing(8).align_y(Alignment::Center).push(title);
    if !available {
        let label = if lang == Language::Ru { "Недоступно" } else { "Unavailable" };
        heading = heading.push(text(label).size(11).color(palette.warning));
    }

    let position_alpha = if available { cover_alpha } else { 0.0 };
    let idle_ink = |color: Color| with_alpha(color, color.a * (1.0 - position_alpha));
    let idle_index: Element<'a, Message> = if is_active && ctx.is_playing {
        anim::visualizer_bars(14.0, idle_ink(palette.accent))
    } else {
        text((index + 1).to_string())
            .size(12)
            .font(Font::DEFAULT)
            .color(idle_ink(if is_active { palette.accent } else { palette.text_sub }))
            .shaping(iced::widget::text::Shaping::Advanced)
            .into()
    };
    let play_icon = if is_active && ctx.is_playing { Icon::Pause } else { Icon::Play };
    let play_ink = if is_active { palette.accent } else { palette.text_main };
    let index_cell = stack![
        container(idle_index).center_x(index_width).center_y(index_height),
        container(glyph(play_icon, Ink::Custom(with_alpha(play_ink, play_ink.a * position_alpha)), 12.0))
            .center_x(index_width).center_y(index_height),
    ].width(index_width).height(index_height);

    let base_art = artwork(
        track.track.id.as_str(),
        Length::Fixed(cover_size),
        Length::Fixed(cover_size),
        false,
        TRACK_COVER_RADIUS,
        palette,
        pictures,
    );
    let art_with_badge: Element<'a, Message> = match LikedSource::from_track_id(&track.track.id) {
        LikedSource::SoundCloud => stack![
            base_art,
            container(
                container(glyph(Icon::SoundCloud, Ink::Custom(Color::from_rgb8(0xff, 0x55, 0x00)), 10.0))
                    .padding([1, 2])
                    .style(|_| container::Style {
                        background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.58).into()),
                        border: border::rounded(3),
                        ..Default::default()
                    }),
            )
            .width(cover_size)
            .height(cover_size)
            .padding(2)
            .align_x(alignment::Horizontal::Right)
            .align_y(alignment::Vertical::Bottom),
        ]
        .width(cover_size)
        .height(cover_size)
        .into(),
        LikedSource::Yandex => stack![
            base_art,
            container(
                container(glyph(Icon::Yandex, Ink::Custom(Color::from_rgb8(0xfc, 0x3f, 0x1d)), 10.0))
                    .padding([1, 2])
                    .style(|_| container::Style {
                        background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.58).into()),
                        border: border::rounded(3),
                        ..Default::default()
                    }),
            )
            .width(cover_size)
            .height(cover_size)
            .padding(2)
            .align_x(alignment::Horizontal::Right)
            .align_y(alignment::Vertical::Bottom),
        ]
        .width(cover_size)
        .height(cover_size)
        .into(),
        LikedSource::YouTube => base_art,
    };
    let cover_button = button(art_with_badge)
        .padding(0)
        .on_press_maybe(play.clone())
        .style(move |_, status| plain_style(palette, status));

    let views = nonempty(track.views.as_deref()).map(format_compact_views);
    let artist_ids = if read_only { &[][..] } else { track.artist_ids.as_slice() };
    let credits = if matches!(list, TrackList::Album | TrackList::LikedSongs) && !read_only {
        let fallback;
        let (names, ids) = if track.artists.iter().flatten().any(|name| !name.trim().is_empty()) {
            (track.artists.as_slice(), artist_ids)
        } else {
            fallback = [Some(track.track.artist.clone())];
            (fallback.as_slice(), &[][..])
        };
        let links: Option<Element<'a, Message>> = crate::ui::track_credits::view_with_actions(palette, names, ids, 12, palette.text_dim, None, |name, id| {
            track_credit_action(ctx.route, &track.track, name, id)
        });
        links.unwrap_or_else(|| ellipsized(&track.track.artist, 12.0, None, Some(palette.text_dim)))
    } else {
        artist_links_sized(&track.artists, artist_ids, &track.track.artist, palette, true)
    };
    let credits = container(credits).clip(true);
    let credits = if artist_list || views.is_some() {
        let views_slot = views.as_deref().map_or(0.0, |count| {
            use iced::advanced::text::Paragraph as _;
            25.0 + crate::ui::fitted_label(count, Font::DEFAULT, 11.0, f32::INFINITY, Default::default()).min_width().ceil()
        });
        let trailing_width = if artist_list {
            artist_meta_width + 28.0
        } else {
            let album_width = track_album_width(row_width, left_gutter, show_album);
            let override_slot = if has_override || album_width.is_some() { 22.0 } else { 0.0 };
            let album_slot = album_width.map_or(0.0, |width| width + 10.0);
            2.0 * ACTION_SLOT_W + DURATION_SLOT_W + 8.0 + override_slot + album_slot + 30.0
        };
        let title_width = row_width - left_gutter - right_gutter - index_width - cover_size - trailing_width;
        credits.width(Length::Shrink).max_width((title_width - views_slot).max(0.0))
    } else {
        credits.width(Fill)
    };
    let mut sub_row = Row::new()
        .spacing(10)
        .align_y(Alignment::Center)
        .push(credits);
    if let Some(views) = views {
        let plays = row![
                glyph(Icon::Headphones, Ink::Custom(palette.text_sub), 11.0),
                text(views)
                    .size(11)
                    .color(palette.text_sub)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .shaping(iced::widget::text::Shaping::Advanced),
            ]
            .spacing(4)
            .align_y(Alignment::Center);
        sub_row = sub_row.push(crate::ui::tip(
            palette, plays, if lang == Language::Ru { "Прослушивания" } else { "Plays" },
        ));
    }

    let info = Column::new()
        .spacing(0)
        .push(heading)
        .push(container(sub_row).clip(true).width(Fill));

    let index_cell: Element<'_, Message> = if available {
        index_cell.into()
    } else {
        crate::ui::tip(palette, index_cell, if lang == Language::Ru { "Недоступно" } else { "Unavailable" })
    };

    let cover_cell = container(cover_button).padding([0.0, if artist_list { 8.0 } else { 0.0 }]);
    let info_padding = if artist_list {
        iced::Padding { left: 2.0, right: 10.0, ..Default::default() }
    } else {
        iced::Padding::default()
    };
    let mut line = Row::new()
        .spacing(if artist_list { 0 } else { 10 })
        .align_y(Alignment::Center)
        .push(index_cell)
        .push(cover_cell)
        .push(container(info).padding(info_padding).clip(true).width(Fill));

    let mut artist_album = None;
    let album_width = if artist_list {
        show_album.then_some(Fill)
    } else {
        track_album_width(row_width, left_gutter, show_album).map(Length::Fixed)
    };
    if let Some(width) = album_width {
        let album = nonempty(track.album.as_deref());
        let album_id = nonempty(track.album_id.as_deref()).filter(|id| !read_only && !crate::yandex_collection::is_yandex_id(id));
        let album_control = match (album, album_id) {
            (Some(album), Some(id)) => button(ellipsized(album, 12.0, None, None))
                .padding(0)
                .on_press(Message::OpenAlbum { id: id.to_owned() })
                .style(move |_, status| title_style(palette.text_sub, palette, status))
                .into(),
            (Some(album), None) => ellipsized(album, 12.0, None, Some(palette.text_sub)),
            _ => Space::new().into(),
        };
        let cell = container(album_control).clip(true).width(width);
        let cell = match album {
            Some(album) => crate::ui::overflow_tip(palette, cell, album, Font::DEFAULT, 12.0),
            None => cell.into(),
        };
        if artist_list {
            artist_album = Some(cell);
        } else {
            line = line.push(cell);
        }
    }

    let fallback_status = track.like_status.as_deref().and_then(LikeStatus::from_wire);
    let rating = ctx.liked.status_of(&track.track.id, fallback_status);
    let can_rate = (!read_only || (ctx.yandex_enabled && crate::yandex_collection::track_id(&track.track.id).is_some()))
        && available && !track.track.id.trim().is_empty() && !track.track.id.starts_with("local:");
    let source = LikedSource::from_track_id(&track.track.id);
    let can_dislike = can_rate && source == LikedSource::YouTube;

    let mut right_group = Row::new().spacing(4).align_y(Alignment::Center);

    if has_override {
        right_group = right_group.push(
            crate::ui::tip(
                palette,
                container(glyph(
                    Icon::HardDriveDownload,
                    Ink::Custom(with_alpha(palette.accent, 0.72)),
                    14.0,
                ))
                .center_x(18)
                .center_y(ACTION_SLOT_W),
                if lang == Language::Ru { "Есть локальная замена" } else { "Has local override" },
            ),
        );
    } else if !artist_list && album_width.is_some() {
        right_group = right_group.push(Space::new().width(18));
    }

    let action_button = |icon, ink: Color, label, alpha, action: Option<Message>| {
        if alpha > 0.0 {
            let ink = with_alpha(ink, ink.a * alpha);
            if artist_list {
                let width = artist_action_width(alpha);
                let visual = container(glyph(icon, Ink::Custom(ink), 16.0)).center_x(width).center_y(24).clip(true);
                if let Some(action) = action {
                    crate::ui::tip(palette, button(visual).padding(0).on_press(action)
                        .style(move |_, status| plain_style(palette, status)), label)
                } else {
                    visual.into()
                }
            } else {
                slot_icon_button(icon, ink, label, action, palette)
            }
        } else {
            Space::new().width(if artist_list { 0.0 } else { ACTION_SLOT_W }).into()
        }
    };
    let liked = rating == LikeStatus::Like;
    let disliked = rating == LikeStatus::Dislike;
    let like_alpha = if liked { 1.0 } else if can_rate { actions_alpha } else { 0.0 };
    let dislike_alpha = if disliked && can_dislike { 1.0 } else if can_dislike { actions_alpha } else { 0.0 };
    let primary = action_button(
        if liked { Icon::HeartSolid } else { Icon::HeartOutline },
        if liked { palette.danger } else { palette.text_sub },
        tr(lang, if liked { "player.unlike" } else { "player.like" }),
        like_alpha,
        (can_rate && (liked || is_hovered)).then(|| Message::RateTrack {
            id: track.track.id.clone(),
            status: if liked { LikeStatus::Indifferent } else { LikeStatus::Like },
        }),
    );

    let secondary: Element<'_, Message> = if !artist_list && (read_only || source == LikedSource::SoundCloud) && available && actions_alpha > 0.0 {
        action_button(
            Icon::Plus, palette.text_sub, tr(lang, "player.add_to_queue"), actions_alpha,
            is_hovered.then_some(Message::Queue { list, index }),
        )
    } else {
        action_button(
            Icon::HeartCrack,
            if disliked { palette.warning } else { palette.text_sub },
            tr(lang, "player.dislike"),
            dislike_alpha,
            (can_dislike && (disliked || is_hovered)).then(|| Message::RateTrack {
                id: track.track.id.clone(),
                status: if disliked { LikeStatus::Indifferent } else { LikeStatus::Dislike },
            }),
        )
    };
    let show_popular = track.is_popular && !(disliked && can_dislike) && actions_alpha < 1.0;
    let secondary = if show_popular {
        let color = with_alpha(palette.warning, palette.warning.a * (1.0 - actions_alpha));
        let width = if artist_list { artist_action_width(dislike_alpha.max(1.0 - actions_alpha)) } else { ACTION_SLOT_W };
        stack![
            secondary,
            container(glyph(Icon::ZapSolid, Ink::Custom(color), 13.0)).center_x(width).center_y(ACTION_SLOT_W),
        ].width(width).height(ACTION_SLOT_W).into()
    } else {
        secondary
    };
    right_group = if artist_list {
        if like_alpha > 0.0 || dislike_alpha > 0.0 || show_popular {
            right_group.push(row![primary, secondary].align_y(Alignment::Center))
        } else {
            right_group
        }
    } else {
        right_group.push(primary).push(secondary)
    };

    // Длительность справа (выровнена вправо, Wrapping::None): 4:02 и 1:02:34 не обрезаются.
    let duration_text = nonempty(track.duration.as_deref()).unwrap_or("");
    let duration_color = if is_active { palette.accent } else { palette.text_sub };
    let duration_slot = container(
        text(duration_text)
            .size(12)
            .font(Font::DEFAULT)
            .color(duration_color)
            .wrapping(iced::widget::text::Wrapping::None)
            .align_x(alignment::Horizontal::Right),
    )
    .width(DURATION_SLOT_W)
    .align_x(alignment::Horizontal::Right);

    right_group = right_group.push(duration_slot);

    if artist_list {
        let mut metadata = Row::new().spacing(4).align_y(Alignment::Center).width(artist_meta_width);
        metadata = metadata.push(artist_album.unwrap_or_else(|| Space::new().width(Fill).into()));
        line = line.push(metadata.push(right_group).padding(iced::Padding { left: 8.0, ..Default::default() }));
    } else {
        line = line.push(right_group);
    }

    let hover = palette.row_highlight(false);
    let idle = if is_active { palette.row_highlight(true) } else { with_alpha(hover, 0.0) };
    let bg = anim::blend(idle, hover, actions_alpha);
    let bg = (bg.a > 0.0).then(|| bg.into());

    let row_box = container(line)
        .height(row_height)
        .padding(iced::Padding { left: left_gutter, right: right_gutter, ..Default::default() })
        .width(Fill)
        .center_y(row_height)
        .style(move |_| container::Style {
            background: bg,
            border: border::Border {
                color: palette.border_subtle,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

    let row_area = mouse_area(row_box)
        .on_enter(Message::HoverRow(hover_key.clone(), true))
        .on_move({
            let hover_key = hover_key.clone();
            move |_| Message::HoverRow(hover_key.clone(), true)
        })
        .on_exit(Message::HoverRow(hover_key, false));
    let row_area = if read_only { row_area } else {
        row_area.on_right_press(Message::ContextMenuTrack {
            track: track.track.clone(),
            index,
        })
    };
    match play {
        Some(play) => row_area.on_press(play).interaction(mouse::Interaction::Pointer).into(),
        None => row_area.into(),
    }
}

fn hero_with_wash<'a, F>(
    art_id: &str,
    height: f32,
    content: Element<'a, Message>,
    palette: DeckPalette,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let Some(pic) = pictures(art_id) else {
        return container(content).width(Fill).into();
    };
    let wash = image(&pic.ambient)
        .width(Fill)
        .height(Length::Fixed(height))
        .content_fit(ContentFit::Cover)
        .border_radius(0.0)
        .opacity(0.22_f32);
    // Плавный переход к прозрачному без двойного scrim (MainView.module.css:930).
    let fade = container(Space::new().width(Fill).height(height))
        .width(Fill)
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                Linear::new(Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::TRANSPARENT)
                    .add_stop(0.48, Color::TRANSPARENT)
                    .add_stop(0.95, Color::from_rgba(palette.base.r, palette.base.g, palette.base.b, 0.28))
                    .add_stop(1.0, Color::TRANSPARENT)
                    .into(),
            )),
            ..Default::default()
        });
    stack![wash, fade, content].width(Fill).into()
}

#[allow(clippy::too_many_arguments)]
fn hero_cover_button<'a, F>(
    id: &str,
    url: Option<String>,
    title: String,
    size: f32,
    fallback: Icon,
    fallback_color: Color,
    palette: DeckPalette,
    pictures: F,
    opacity: f32,
    blurred: Option<&'a image::Handle>,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let visual: Element<'a, Message> = match pictures(id) {
        Some(picture) => container(
            image(blurred.unwrap_or(&picture.cover))
                .width(Length::Fixed(size))
                .height(Length::Fixed(size))
                .content_fit(ContentFit::Cover)
                .opacity(opacity)
                .border_radius(DECK_RADIUS),
        )
        .width(size)
        .height(size)
        .clip(true)
        .style(move |_| container::Style {
            border: border::rounded(DECK_RADIUS).width(1).color(Color::from_rgba(1.0, 1.0, 1.0, 0.08 * opacity)),
            ..Default::default()
        })
        .into(),
        None => container(glyph(fallback, Ink::Custom(fallback_color), 52.0))
            .width(size)
            .height(size)
            .center(size)
            .style(move |_| container::Style {
                background: Some(palette.mantle.into()),
                border: border::rounded(DECK_RADIUS).width(1).color(Color::from_rgba(1.0, 1.0, 1.0, 0.08 * opacity)),
                ..Default::default()
            })
            .into(),
    };
    button(visual)
        .padding(0)
        .on_press(Message::OpenCoverViewer { url, title })
        .style(|_, _| button::Style::default())
        .into()
}

#[derive(Clone, Copy, Debug)]
pub enum Carousel {
    Discography,
    Videos,
    Playlists,
    Related,
}

impl Carousel {
    pub(crate) const ALL: [Self; 4] = [Self::Discography, Self::Videos, Self::Playlists, Self::Related];

    pub(crate) fn id(self, route: u64) -> iced::widget::Id {
        iced::widget::Id::from(format!("artist-carousel-{route}-{}", self as usize))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum CarouselInput {
    Measured(ShelfViewport),
    NativeScroll(ShelfViewport),
    Hover(bool),
    Arrow(bool),
    Drag(f32),
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CarouselState {
    viewport: ShelfViewport,
    hovered: bool,
    target: Option<f32>,
}

impl CarouselState {
    pub(crate) fn release_window(self, len: usize) -> Range<usize> {
        crate::home_view::shelf_window(len, RELEASE_CARD, self.viewport)
    }

    pub(crate) fn update(&mut self, input: CarouselInput, motion: bool) -> Option<f32> {
        match input {
            CarouselInput::Measured(viewport) => {
                self.viewport = viewport;
                if let Some(target) = &mut self.target {
                    *target = (*target).min(viewport.max_offset);
                }
            }
            CarouselInput::NativeScroll(viewport) => {
                self.viewport = viewport;
                self.target = None;
            }
            CarouselInput::Hover(hovered) => self.hovered = hovered,
            CarouselInput::Drag(offset) => {
                self.target = None;
                return Some(offset.clamp(0.0, self.viewport.max_offset));
            }
            CarouselInput::Arrow(left) => {
                let step = self.viewport.arrow_step();
                let start = self.target.unwrap_or(self.viewport.offset);
                let end = (start + if left { -step } else { step })
                    .clamp(0.0, self.viewport.max_offset);
                if motion {
                    self.target = Some(end);
                } else {
                    self.target = None;
                    return Some(end);
                }
            }
        }
        None
    }

    pub(crate) fn moving(self) -> bool { self.target.is_some() }

    pub(crate) fn advance(&mut self, dt: f32) -> Option<f32> {
        let target = self.target?;
        let remaining = target - self.viewport.offset;
        if remaining.abs() <= 1.0 {
            self.target = None;
            return Some(target);
        }
        let alpha = crate::home_view::shelf_glide_alpha(dt);
        let step = (remaining.abs() * alpha).max(0.5).min(remaining.abs());
        Some(self.viewport.offset + step.copysign(remaining))
    }
}

fn horizontal_carousel<'a>(
    strip: Element<'a, Message>, page: ArtistPage<'_>, section: Carousel, palette: DeckPalette,
) -> Element<'a, Message> {
    let route = page.route;
    let state = page.carousels[section as usize];
    let message = move |input| Message::ArtistCarousel { route, section, input };
    let scroller = scrollable(container(strip).padding(iced::Padding {
        top: 2.0, right: 2.0, bottom: 6.0, left: 0.0,
    }))
        .id(section.id(route))
        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
        .width(Fill)
        .on_scroll(move |vp| message(CarouselInput::NativeScroll(ShelfViewport::from_iced(vp))));
    let scroller = draggable_carousel(
        scroller.into(),
        move |offset| message(CarouselInput::Drag(offset)),
        move |vp| message(CarouselInput::Measured(vp)),
        Some(Box::new(move |hovered| message(CarouselInput::Hover(hovered)))),
    );
    let arrow = |left, available| {
        if available {
            shelf_arrow(palette, left, state.hovered, true, message(CarouselInput::Arrow(left)))
        } else {
            Space::new().width(ARROW_BOX).into()
        }
    };
    let controls = row![
        arrow(true, state.viewport.can_scroll_left()),
        Space::new().width(Fill),
        arrow(false, state.viewport.can_scroll_right()),
    ].width(Fill);
    stack![
        scroller,
        container(controls).width(Fill).padding(iced::Padding::default().top(82.0 - ARROW_BOX * 0.5)),
    ].width(Fill).into()
}

#[cfg(test)]
mod carousel_tests {
    use super::*;

    #[test]
    fn arrow_targets_80_percent_and_stops_at_the_measured_edge() {
        let mut carousel = CarouselState::default();
        carousel.update(CarouselInput::Measured(ShelfViewport {
            width: 400.0, offset: 70.0, max_offset: 500.0,
        }), true);
        assert_eq!(carousel.update(CarouselInput::Arrow(false), false), Some(390.0));
        assert_eq!(carousel.update(CarouselInput::Arrow(true), false), Some(0.0));

        assert_eq!(carousel.update(CarouselInput::Arrow(false), true), None);
        let frame = carousel.advance(0.016).unwrap();
        assert!(frame > 70.0 && frame < 390.0);
        carousel.update(CarouselInput::Arrow(false), true);
        carousel.update(CarouselInput::Measured(ShelfViewport {
            width: 450.0, offset: 399.5, max_offset: 400.0,
        }), true);
        assert_eq!(carousel.advance(0.016), Some(400.0));
        assert!(!carousel.moving());
    }

    #[test]
    fn pointer_and_touchpad_interrupt_arrow_motion() {
        let mut carousel = CarouselState::default();
        let viewport = ShelfViewport { width: 300.0, offset: 10.0, max_offset: 400.0 };
        carousel.update(CarouselInput::Measured(viewport), true);
        carousel.update(CarouselInput::Arrow(false), true);
        assert!(carousel.moving());
        assert_eq!(carousel.update(CarouselInput::Drag(230.0), true), Some(230.0));
        assert!(!carousel.moving());
        carousel.update(CarouselInput::Arrow(false), true);
        carousel.update(CarouselInput::NativeScroll(viewport), true);
        assert!(!carousel.moving());
    }
}

fn playlist_card<'a, F>(
    pl: &'a Playlist,
    palette: DeckPalette,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let subtitle = nonempty(pl.author.as_deref())
        .or_else(|| nonempty(pl.count.as_deref()))
        .unwrap_or("");
    let art = artwork(
        pl.id.as_str(),
        Length::Fixed(CAROUSEL_CARD),
        Length::Fixed(CAROUSEL_CARD),
        false,
        CARD_RADIUS,
        palette,
        pictures,
    );
    button(
        column![
            art,
            crate::ui::overflow_tip(
                palette,
                text(truncate_ellipsis(&pl.title, 20))
                    .size(13)
                    .font(STRONG)
                    .color(palette.text_main)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .shaping(iced::widget::text::Shaping::Advanced),
                pl.title.as_str(), STRONG, 13.0,
            ),
            text(subtitle)
                .size(12)
                .color(palette.text_dim)
                .wrapping(iced::widget::text::Wrapping::None)
                .shaping(iced::widget::text::Shaping::Advanced),
        ]
        .spacing(5)
        .width(CAROUSEL_CARD),
    )
    .padding(0)
    .on_press(Message::OpenPlaylist { id: pl.id.clone(), title: pl.title.clone() })
    .style(move |_, status| card_hover_style(palette, status))
    .into()
}

fn video_carousel_card<'a, F>(
    track: &'a EntityTrack,
    index: usize,
    list: TrackList,
    palette: DeckPalette,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let w = 220.0;
    let h = 124.0;
    let available = track.is_available != Some(false);
    let art = artwork(track.track.id.as_str(), Length::Fixed(w), Length::Fixed(h), false, CARD_RADIUS, palette, pictures);
    button(
        column![
            art,
            crate::ui::overflow_tip(
                palette,
                text(truncate_ellipsis(&track.track.title, 26))
                    .size(13)
                    .font(STRONG)
                    .color(palette.text_main)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .shaping(iced::widget::text::Shaping::Advanced),
                track.track.title.as_str(), STRONG, 13.0,
            ),
            text(truncate_ellipsis(&track.track.artist, 28))
                .size(12)
                .color(palette.text_dim)
                .wrapping(iced::widget::text::Wrapping::None)
                .shaping(iced::widget::text::Shaping::Advanced),
        ]
        .spacing(5)
        .width(w),
    )
    .padding(0)
    .on_press_maybe(available.then_some(Message::Play { list, index }))
    .style(move |_, status| card_hover_style(palette, status))
    .into()
}

fn artist_circle_card<'a, F>(
    artist: &'a Artist,
    palette: DeckPalette,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let size = 140.0;
    let circle_key = format!("artist-circle:{}", artist.id);
    let has_pic = pictures(circle_key.as_str()).or_else(|| pictures(artist.id.as_str())).is_some();
    let art_inner: Element<'a, Message> = match pictures(circle_key.as_str()).or_else(|| pictures(artist.id.as_str())) {
        Some(pic) => image(&pic.cover)
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .content_fit(ContentFit::Cover)
            .border_radius(size * 0.5)
            .into(),
        None => Space::new().width(size).height(size).into(),
    };
    let art = container(art_inner)
        .width(size)
        .height(size)
        .clip(true)
        .style(move |_| container::Style {
            background: Some(palette.mantle.into()),
            border: if has_pic {
                border::rounded(size / 2.0)
            } else {
                border::rounded(size / 2.0).width(1).color(palette.border_subtle)
            },
            ..Default::default()
        });
    button(
        column![
            art,
            container(
                text(truncate_ellipsis(&artist.name, 18))
                    .size(13)
                    .font(STRONG)
                    .color(palette.text_main)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .shaping(iced::widget::text::Shaping::Advanced),
            )
            .width(size)
            .align_x(alignment::Horizontal::Center),
        ]
        .spacing(6)
        .width(size),
    )
    .padding(0)
    .on_press(Message::OpenArtist { id: artist.id.clone() })
    .style(move |_, status| card_hover_style(palette, status))
    .into()
}

fn video_grid<'a, F>(
    videos: TrackSource<'a>,
    list: TrackList,
    range: Range<usize>,
    palette: DeckPalette,
    lang: Language,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let initial = (Column::new().spacing(0), Row::new().spacing(16).height(VIDEO_ROW), 0);
    let (mut grid, mut row, columns) = videos.fold(range, initial, |(grid, row, columns), index, track| {
        let row = row.push(container(video_card(track, index, list, palette, lang, pictures)).width(Fill));
        if columns + 1 == VIDEO_COLUMNS {
            (grid.push(row), Row::new().spacing(16).height(VIDEO_ROW), 0)
        } else {
            (grid, row, columns + 1)
        }
    });
    if columns != 0 {
        row = row.push(Space::new().width(Fill));
        grid = grid.push(row);
    }
    grid.into()
}

fn video_card<'a, F>(
    track: &'a EntityTrack,
    index: usize,
    list: TrackList,
    palette: DeckPalette,
    lang: Language,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let available = track.is_available != Some(false);
    let play = available.then_some(Message::Play { list, index });
    let queue = available.then_some(Message::Queue { list, index });
    let title_color = if available { palette.text_main } else { with_alpha(palette.text_main, 0.42) };
    let mut title = Row::new().spacing(8).push(
        text(track.track.title.as_str())
            .size(14)
            .font(MEDIUM)
            .color(title_color)
            .wrapping(iced::widget::text::Wrapping::None)
            .shaping(iced::widget::text::Shaping::Advanced),
    );
    if !available {
        title = title.push(text("Unavailable").size(11).color(palette.warning));
    }
    let mut footer = Row::new()
        .spacing(8)
        .align_y(Alignment::Center)
        .push(primary_action(Icon::Play, play_label(lang), play, palette))
        .push(icon_button(Icon::Plus, tr(lang, "player.add_to_queue"), queue, palette));
    if let Some(duration) = nonempty(track.duration.as_deref()) {
        footer = footer
            .push(Space::new().width(Fill))
            .push(text(duration).size(12).color(palette.text_dim));
    }
    column![
        artwork(track.track.id.as_str(), Fill, Length::Fixed(128.0), false, CARD_RADIUS, palette, pictures),
        container(title).clip(true).width(Fill),
        artist_links(&track.artists, &track.artist_ids, &track.track.artist, palette),
        footer,
    ]
    .spacing(6)
    .width(Fill)
    .into()
}

fn release_count(items: &[ArtistSongsItem], kind: ReleaseKind) -> usize {
    items
        .iter()
        .filter(|item| {
            matches!(item, ArtistSongsItem::Album(album) if kind.matches(album.album_type.as_deref()))
        })
        .count()
}

fn ellipsized<'a>(value: &'a str, size: f32, font: Option<Font>, color: Option<Color>) -> Element<'a, Message> {
    Element::new(crate::ui::FittedLabel {
        value: value.into(),
        size,
        font: font.unwrap_or(crate::ui::BODY),
        color,
        width: Length::Shrink,
        line_height: Default::default(),
    })
}

fn artist_links<'a>(
    names: &'a [Option<String>],
    ids: &'a [Option<String>],
    fallback: &'a str,
    palette: DeckPalette,
) -> Element<'a, Message> {
    artist_links_sized(names, ids, fallback, palette, false)
}

fn track_credit_action(route: u64, track: &Track, name: &str, id: Option<&str>) -> Option<Message> {
    if !track.needs_catalog() { return None; }
    match LikedSource::from_track_id(&track.id) {
        LikedSource::SoundCloud => id
            .and_then(|id| crate::catalog::soundcloud_entity_url(id, crate::catalog::SoundCloudEntityKind::Artist))
            .map(|id| Message::OpenArtist { id }),
        LikedSource::YouTube if !track.id.starts_with("local:") => {
            id.filter(|id| crate::catalog::youtube_channel_id(id))
                .map(|id| Message::OpenArtist { id: id.to_owned() })
                .or_else(|| crate::catalog::youtube_video_id(&track.id).then(|| Message::ResolveArtistCredit {
                    route, video_id: track.id.clone(), name: name.to_owned(),
                }))
        }
        _ => None,
    }
}

fn artist_links_sized<'a>(
    names: &'a [Option<String>],
    ids: &'a [Option<String>],
    fallback: &'a str,
    palette: DeckPalette,
    single_line: bool,
) -> Element<'a, Message> {
    if single_line {
        return crate::ui::track_credits::view(palette, names, ids, 12, palette.text_dim)
            .unwrap_or_else(|| crate::ui::overflow_tip(
                palette, ellipsized(fallback, 12.0, None, Some(palette.text_dim)), fallback, crate::ui::BODY, 12.0,
            ));
    }
    let label = |value: &'a str, color| -> Element<'a, Message> {
        text(value).size(12).color_maybe(color).shaping(iced::widget::text::Shaping::Advanced).into()
    };
    let mut links = Row::new().spacing(0);
    let mut count = 0;
    for (index, name) in names.iter().enumerate() {
        let Some(name) = nonempty(name.as_deref()) else { continue };
        if count > 0 {
            links = links.push(text(", ").size(12).color(palette.text_dim));
        }
        let id = ids.get(index).and_then(|id| nonempty(id.as_deref()));
        if let Some(id) = id {
            let link = button(label(name, None))
                .padding(0)
                .on_press(Message::OpenArtist { id: id.to_owned() })
                .style(move |_, status| title_style(palette.text_dim, palette, status));
            links = links.push(link);
        } else {
            links = links.push(label(name, Some(palette.text_dim)));
        }
        count += 1;
    }
    if count == 0 && !fallback.trim().is_empty() {
        links = links.push(label(fallback, Some(palette.text_dim)));
    }
    links.into()
}

fn section<'a>(
    title: &'static str,
    see_all: Option<Message>,
    content: Element<'a, Message>,
    ctx: RenderCtx<'a, '_>,
) -> Element<'a, Message> {
    let (palette, lang) = (ctx.palette, ctx.lang);
    let mut heading = row![
        text(title).size(24).font(STRONG).color(palette.text_main),
        Space::new().width(Fill),
    ]
    .align_y(Alignment::Center);
    if let Some(message) = see_all {
        let id = match &message {
            Message::Page(PageAction::AllSongs) => focus_button::opener_id(PageKind::Songs),
            Message::Page(PageAction::Discography) => focus_button::opener_id(PageKind::Discography),
            Message::Page(PageAction::AllVideos) => focus_button::opener_id(PageKind::Videos),
            _ => None,
        };
        let control = button(
                row![
                    text(tr(lang, "artist.see_all")).size(12).font(MEDIUM),
                    glyph(Icon::ChevronRight, Ink::Custom(palette.text_sub), 12.0),
                ]
                .spacing(3)
                .align_y(Alignment::Center),
            )
            .padding([5, 12])
            .on_press(message.clone())
            .style(move |_, status| {
                let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: active.then(|| palette.hover().into()),
                    text_color: if active { palette.text_main } else { palette.text_sub },
                    border: border::rounded(DECK_RADIUS).width(1)
                        .color(if active { palette.text_sub } else { palette.border_subtle }),
                    ..Default::default()
                }
            });
        let ring = if ctx.keyboard_focus_visible { palette.text_main } else { Color::TRANSPARENT };
        heading = heading.push(match id {
            Some(id) => focus_button::wrap(control, id, message, ring, DECK_RADIUS),
            None => control.into(),
        });
    }
    column![heading, content].spacing(12).width(Fill).into()
}

fn detail_header<'a>(
    title: &'a str,
    subtitle: Option<&'a str>,
    play: Option<Option<Message>>,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    let mut labels = Column::new().spacing(4).push(text(title).size(28).font(STRONG).color(palette.text_main));
    if let Some(subtitle) = nonempty(subtitle) {
        labels = labels.push(text(subtitle).size(14).color(palette.text_dim));
    }
    let mut header = Row::new()
        .spacing(16)
        .align_y(Alignment::Center)
        .padding(24)
        .push(artist_sheet::back(palette, lang))
        .push(labels.width(Fill));
    if let Some(play) = play {
        header = header.push(primary_action(Icon::Play, play_label(lang), play, palette));
    }
    header.into()
}

fn status_page<'a>(kind: PageKind, status: PageStatus<'a>, ctx: RenderCtx<'a, '_>) -> Element<'a, Message> {
    let palette = ctx.palette;
    let lang = ctx.lang;
    if status.loading {
        return loading_hero_and_rows(kind, palette, ctx.anim_phase, ctx.viewport_w, ctx.yandex_enabled);
    }
    if let Some(error) = status.error {
        return container(
            column![
                text(error).size(14).color(palette.danger),
                action(tr(lang, "action.retry"), Some(Message::Page(PageAction::Retry)), true, palette),
            ]
            .spacing(16)
            .align_x(Alignment::Center),
        )
        .center(Fill)
        .into();
    }
    let message = match kind {
        PageKind::Album => "Album not found",
        PageKind::Artist => "Artist profile not found",
        PageKind::Channel => "Channel not found",
        PageKind::Songs => "No songs found",
        PageKind::Videos => "No public videos available",
        PageKind::Discography => "No releases found",
        PageKind::Playlist => tr(lang, "collection.playlists_empty"),
        PageKind::LikedSongs => tr(lang, "collection.liked_empty"),
    };
    empty(message, palette)
}

fn list_empty<'a>(kind: PageKind, status: PageStatus<'a>, ctx: RenderCtx<'a, '_>) -> Element<'a, Message> {
    if status.loading {
        let gutter = collection_gutter(ctx.viewport_w);
        let show_album = kind != PageKind::Album;
        loading_rows(ctx.palette, ctx.anim_phase, ctx.viewport_w, show_album, 8, gutter)
    } else if status.error.is_some() {
        Space::new().width(Fill).height(Fill).into()
    } else {
        let message = match kind {
            PageKind::Album => "No tracks in this album",
            PageKind::Songs => "No songs found",
            PageKind::Videos => "No public videos available",
            PageKind::Discography => "No releases found",
            PageKind::Playlist => tr(ctx.lang, "home.empty"),
            PageKind::LikedSongs => tr(ctx.lang, "collection.liked_empty"),
            PageKind::Artist | PageKind::Channel => "No public content available",
        };
        empty(message, ctx.palette)
    }
}

struct VinylRings {
    mantle: Color,
}

impl<M> canvas::Program<M> for VinylRings {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let outer_r = bounds.width.min(bounds.height) * 0.3;
        if outer_r <= 0.0 {
            return Vec::new();
        }

        let mut frame = Frame::new(renderer, bounds.size());
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let border = Color::from_rgba(1.0, 1.0, 1.0, 0.10);

        let pad_half_w = (bounds.width * 0.3 - 1.0).max(0.0);
        let pad_half_h = (bounds.height * 0.3 - 1.0).max(0.0);
        let grad_r = pad_half_w.hypot(pad_half_h);

        if grad_r > 0.0 {
            frame.fill(&Path::circle(center, grad_r * 0.0425), self.mantle);
            frame.stroke(
                &Path::circle(center, grad_r * 0.255),
                Stroke::default()
                    .with_color(border)
                    .with_width(grad_r * 0.02),
            );
        }

        let border_w = 1.0_f32.min(outer_r);
        frame.stroke(
            &Path::circle(center, outer_r - border_w * 0.5),
            Stroke::default().with_color(border).with_width(border_w),
        );

        vec![frame.into_geometry()]
    }
}

fn vinyl_cover<'a, M: 'a>(size: f32, radius: f32, phase: f32, palette: DeckPalette) -> Element<'a, M> {
    let mantle = palette.base;
    stack![
        anim::shimmer_box(size, size, radius, phase, palette),
        iced::widget::canvas(VinylRings { mantle }).width(Fill).height(Fill),
    ]
    .into()
}

fn loading_hero_and_rows<'a>(
    kind: PageKind,
    palette: DeckPalette,
    phase: f32,
    viewport_w: f32,
    yandex_enabled: bool,
) -> Element<'a, Message> {
    let gutter = collection_gutter(viewport_w);
    let album_cover = if viewport_w > 0.0 {
        (viewport_w * 0.15).clamp(124.0, 216.0)
    } else {
        ALBUM_COVER
    };
    let playlist_cover = if viewport_w > 0.0 {
        (viewport_w * 0.13).clamp(108.0, 188.0)
    } else {
        PLAYLIST_COVER
    };

    match kind {
        PageKind::Artist => {
            let banner = container(
                stack![
                    anim::shimmer_box(Fill, ARTIST_BANNER_H, DECK_RADIUS, phase, palette),
                    container(
                        column![
                            Space::new().height(Fill),
                            anim::shimmer_box(280.0, 48.0, 6.0, phase, palette),
                            row![
                                anim::shimmer_box(76.0, 14.0, 3.0, phase, palette),
                                anim::shimmer_box(76.0, 14.0, 3.0, phase, palette),
                            ]
                            .spacing(24),
                            anim::shimmer_box(112.0, 32.0, 9.0, phase, palette),
                        ]
                        .spacing(10)
                        .padding(iced::Padding { top: 20.0, right: 32.0, bottom: 26.0, left: 40.0 }),
                    )
                    .width(Fill)
                    .height(ARTIST_BANNER_H),
                ]
                .width(Fill)
                .height(Length::Fixed(ARTIST_BANNER_H)),
            )
            .width(Fill)
            .height(ARTIST_BANNER_H)
            .clip(true)
            .style(|_| container::Style {
                border: border::rounded(DECK_RADIUS),
                ..Default::default()
            });
            let header = container(banner).padding(iced::Padding {
                top: 16.0,
                right: 32.0,
                bottom: 20.0,
                left: 32.0,
            });
            let top_songs = column![
                anim::shimmer_box(140.0, 24.0, 4.0, phase, palette),
                loading_rows(palette, phase, viewport_w, true, 5, gutter),
            ]
            .spacing(24)
            .padding(iced::Padding { top: 0.0, right: 32.0, bottom: 24.0, left: 32.0 });
            column![header, top_songs].spacing(0).height(Fill).into()
        }
        PageKind::Channel => {
            let hero = row![
                anim::shimmer_box(HEADER_COVER, HEADER_COVER, HEADER_COVER / 2.0, phase, palette),
                column![
                    anim::shimmer_box(110.0, 14.0, 3.0, phase, palette),
                    anim::shimmer_box(260.0, 32.0, 4.0, phase, palette),
                    anim::shimmer_box(180.0, 14.0, 3.0, phase, palette),
                    anim::shimmer_box(96.0, 34.0, 17.0, phase, palette),
                ]
                .spacing(12)
                .width(Fill),
            ]
            .spacing(24)
            .align_y(Alignment::End)
            .padding(24);
            let rows = loading_rows(palette, phase, viewport_w, false, 6, 28.0);
            column![hero, rows].spacing(0).height(Fill).into()
        }
        PageKind::Album => responsive(move |size| {
            let window = if viewport_w > 0.0 { viewport_w } else { size.width };
            let (cover, gap, title, info) = album_header_widths(window, size.width, gutter);
            let meta = column![
                container(anim::shimmer_box(info.min(80.0), 14.0, 4.0, phase, palette)).height(18.2),
                Space::new().height(8),
                anim::shimmer_box((info * 0.85).min(416.0), (title * 1.18).ceil(), 8.0, phase, palette),
                Space::new().height(10),
                container(anim::shimmer_box((info * 0.72).min(144.0), 16.0, 4.0, phase, palette)).height(22.4),
                Space::new().height(10),
                row![
                    anim::shimmer_box(32.0, 32.0, 16.0, phase, palette),
                    anim::shimmer_box(32.0, 32.0, 16.0, phase, palette),
                ].spacing(6).width(Fill).wrap(),
            ].width(Fill);
            let hero = row![vinyl_cover(cover, DECK_RADIUS, phase, palette), meta]
                .width(Fill).height(album_preview_height(cover, title, info, gutter))
                .spacing(gap)
                .align_y(Alignment::Start)
                .padding(iced::Padding { top: gutter, right: gutter, bottom: 26.0, left: gutter });
            let rows = loading_rows_at_width(palette, phase, size.width, false, 9, gutter);
            column![hero, rows].spacing(0).height(Fill).into()
        }).into(),
        PageKind::Playlist => {
            let title_h = if viewport_w > 0.0 {
                (viewport_w * 0.020).clamp(21.0, 28.0)
            } else {
                24.0
            };
            let hero = row![
                anim::shimmer_box(playlist_cover, playlist_cover, DECK_RADIUS, phase, palette),
                column![
                    anim::shimmer_box(72.0, 11.0, 3.0, phase, palette),
                    anim::shimmer_box(260.0, title_h, 4.0, phase, palette),
                    anim::shimmer_box(210.0, 13.0, 3.0, phase, palette),
                    anim::shimmer_box(190.0, 13.0, 3.0, phase, palette),
                    row![
                        anim::shimmer_box(34.0, 34.0, 17.0, phase, palette),
                        anim::shimmer_box(34.0, 34.0, 17.0, phase, palette),
                        anim::shimmer_box(34.0, 34.0, 17.0, phase, palette),
                        anim::shimmer_box(34.0, 34.0, 17.0, phase, palette),
                    ]
                    .spacing(6),
                ]
                .spacing(6)
                .width(Fill),
            ]
            .spacing(24)
            .align_y(Alignment::Center)
            .padding(iced::Padding { top: 16.0, right: gutter, bottom: 26.0, left: gutter });
            let rows = loading_rows(palette, phase, viewport_w, true, 9, gutter);
            column![hero, rows].spacing(0).height(Fill).into()
        }
        PageKind::LikedSongs => {
            let title_h = if viewport_w > 0.0 {
                (viewport_w * 0.025).clamp(24.0, 34.0)
            } else {
                26.0
            };
            let pills_w = if yandex_enabled { 95.0 } else { 64.0 };
            let top_row = row![
                anim::shimmer_box(68.0, 11.0, 3.0, phase, palette),
                Space::new().width(Fill),
                anim::shimmer_box(88.0, 28.0, 14.0, phase, palette),
            ]
            .height(28)
            .align_y(Alignment::Center);
            let hero = row![
                anim::shimmer_box(album_cover, album_cover, DECK_RADIUS, phase, palette),
                column![
                    top_row,
                    anim::shimmer_box(240.0, title_h, 4.0, phase, palette),
                    anim::shimmer_box(260.0, 16.0, 3.0, phase, palette),
                    anim::shimmer_box(130.0, 16.0, 3.0, phase, palette),
                    anim::shimmer_box(pills_w, 29.0, 3.0, phase, palette),
                ]
                .spacing(14)
                .width(Fill),
            ]
            .spacing(24)
            .align_y(Alignment::Start)
            .padding(iced::Padding { top: gutter, right: gutter, bottom: 25.0, left: gutter });
            let rows = loading_rows(palette, phase, viewport_w, true, 9, gutter);
            column![hero, rows].spacing(0).height(Fill).into()
        }
        PageKind::Songs | PageKind::Videos | PageKind::Discography => {
            let hero = row![
                anim::shimmer_box(40.0, 40.0, 20.0, phase, palette),
                column![
                    anim::shimmer_box(220.0, 28.0, 4.0, phase, palette),
                    anim::shimmer_box(160.0, 14.0, 3.0, phase, palette),
                ]
                .spacing(4)
                .width(Fill),
            ]
            .spacing(16)
            .align_y(Alignment::Center)
            .padding(24.0);
            let rows = loading_rows(palette, phase, viewport_w, kind == PageKind::Songs, 9, gutter);
            column![hero, rows].spacing(0).height(Fill).into()
        }
    }
}

fn loading_rows<'a>(
    palette: DeckPalette,
    phase: f32,
    _viewport_w: f32,
    show_album: bool,
    count: usize,
    horizontal_pad: f32,
) -> Element<'a, Message> {
    responsive(move |size| loading_rows_at_width(palette, phase, size.width, show_album, count, horizontal_pad))
        .height(TRACK_ROW * count as f32)
        .into()
}

fn loading_rows_at_width<'a>(
    palette: DeckPalette,
    phase: f32,
    row_width: f32,
    show_album: bool,
    count: usize,
    horizontal_pad: f32,
) -> Element<'a, Message> {
    let album_col_w = track_album_width(row_width, horizontal_pad, show_album);
    let mut rows = Column::new().spacing(0);
    for i in 0..count {
        let phase = phase + 0.045 * i as f32;
        let title_w = match i % 4 {
            0 => 190.0,
            1 => 240.0,
            2 => 156.0,
            _ => 216.0,
        };
        let artist_w = match i % 3 {
            0 => 112.0,
            1 => 148.0,
            _ => 96.0,
        };
        let mut line = Row::new()
            .spacing(10)
            .align_y(Alignment::Center)
            .push(
                container(anim::shimmer_box(9.0, 10.0, 4.0, phase, palette))
                    .width(28)
                    .align_x(alignment::Horizontal::Center),
            )
            .push(anim::shimmer_box(TRACK_COVER, TRACK_COVER, TRACK_COVER_RADIUS, phase, palette))
            .push(
                container(
                    column![
                        anim::shimmer_box(title_w, if show_album { 13.0 } else { 11.0 }, 4.0, phase, palette),
                        anim::shimmer_box(artist_w, if show_album { 9.0 } else { 8.0 }, 4.0, phase, palette),
                    ]
                    .spacing(4),
                )
                .clip(true)
                .width(Fill),
            );
        if let Some(width) = album_col_w {
            let alb_w = match i % 3 {
                0 => 104.0,
                1 => 136.0,
                _ => 88.0,
            };
            line = line.push(
                container(anim::shimmer_box(alb_w, 11.0, 3.0, phase, palette))
                    .width(width),
            );
        }
        line = line.push(
            container(anim::shimmer_box(32.0, 10.0, 4.0, phase, palette))
            .width(DURATION_SLOT_W + 2.0 * ACTION_SLOT_W + 8.0)
            .align_x(alignment::Horizontal::Right),
        );
        rows = rows.push(
            container(line)
                .height(TRACK_ROW)
                .padding([0.0, horizontal_pad])
                .width(Fill)
                .center_y(TRACK_ROW),
        );
    }
    container(rows).width(Fill).into()
}

fn empty<'a>(message: &'static str, palette: DeckPalette) -> Element<'a, Message> {
    container(text(message).size(14).color(palette.text_dim))
        .center(Fill)
        .padding(24)
        .into()
}

fn page_footer<'a>(
    status: PageStatus<'a>,
    has_content: bool,
    palette: DeckPalette,
    lang: Language,
) -> Option<Element<'a, Message>> {
    let mut footer = Column::new().spacing(8).width(Fill).align_x(Alignment::Center);
    if let Some(error) = status.error.filter(|_| !status.loading) {
        footer = footer.push(text(error).size(13).color(palette.danger));
        footer = footer.push(action(tr(lang, "action.retry"), Some(Message::Page(PageAction::Retry)), true, palette));
    } else if status.loading && has_content {
        footer = footer.push(text(tr(lang, "discovery.load_more")).size(13).color(palette.text_dim));
    } else if status.has_more && !status.loading {
        footer = footer.push(action(
            tr(lang, "discovery.load_more"),
            Some(Message::Page(PageAction::LoadMore)),
            false,
            palette,
        ));
    } else {
        return None;
    }
    Some(container(footer)
        .width(Fill)
        .align_x(alignment::Horizontal::Center)
        .padding(iced::Padding { top: 8.0, right: 24.0, bottom: 12.0, left: 24.0 })
        .into())
}

fn artwork<'a, F>(
    id: &str,
    width: Length,
    height: Length,
    cover: bool,
    radius: f32,
    palette: DeckPalette,
    pictures: F,
) -> Element<'a, Message>
where
    F: Fn(&str) -> Option<&'a Picture> + Copy,
{
    let has_pic = pictures(id).is_some();
    let content: Element<'a, Message> = match pictures(id) {
        Some(picture) => {
            let handle = if cover { &picture.cover } else { &picture.thumbnail };
            image(handle)
                .width(width)
                .height(height)
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .into()
        }
        None => Space::new().width(width).height(height).into(),
    };
    container(content)
        .width(width)
        .height(height)
        .clip(true)
        .style(move |_| container::Style {
            background: Some(palette.mantle.into()),
            border: if cover {
                border::rounded(radius).width(1).color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))
            } else if has_pic {
                border::rounded(radius)
            } else {
                border::rounded(radius).width(1).color(palette.border_subtle)
            },
            ..Default::default()
        })
        .into()
}

fn badge<'a>(label: &'static str, color: Color) -> Element<'a, Message> {
    container(text(label).size(11).font(MEDIUM).color(color))
        .padding([3, 8])
        .style(move |_| container::Style {
            background: Some(with_alpha(color, 0.14).into()),
            border: border::rounded(DECK_RADIUS).width(1).color(with_alpha(color, 0.35)),
            ..Default::default()
        })
        .into()
}

fn icon_stat<'a>(icon: Icon, value: String, _palette: DeckPalette) -> Element<'a, Message> {
    row![
        glyph(icon, Ink::Custom(Color::from_rgba(1.0, 1.0, 1.0, 0.78)), 13.0),
        text(value)
            .size(13)
            .font(MEDIUM)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.88))
            .shaping(iced::widget::text::Shaping::Advanced),
    ]
    .spacing(5)
    .align_y(Alignment::Center)
    .into()
}

fn primary_action(
    icon: Icon,
    label: &'static str,
    message: Option<Message>,
    palette: DeckPalette,
) -> Element<'static, Message> {
    let ink = if message.is_some() { Ink::Custom(palette.on_accent) } else { Ink::Custom(palette.text_dim) };
    let content = row![
        glyph(icon, ink, 15.0),
        text(label).size(13).font(MEDIUM),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    button(content)
        .height(34)
        .padding([0, 14])
        .on_press_maybe(message)
        .style(move |_, status| action_style(palette, true, false, status))
        .into()
}

fn action(label: &'static str, message: Option<Message>, primary: bool, palette: DeckPalette) -> Element<'static, Message> {
    button(text(label).size(13).font(MEDIUM).align_x(alignment::Horizontal::Center))
        .height(34)
        .padding([0, 14])
        .on_press_maybe(message)
        .style(move |_, status| action_style(palette, primary, false, status))
        .into()
}

fn collection_pin_button(state: Option<(bool, bool)>, palette: DeckPalette, lang: Language) -> Element<'static, Message> {
    let Some((pinned, enabled)) = state else { return Space::new().into(); };
    let (icon, color, label) = if pinned {
        (Icon::PinOff, palette.accent, "collection.unpin")
    } else {
        (Icon::Pin, palette.text_sub, "collection.pin")
    };
    hero_icon_btn(icon, color, tr(lang, label), enabled.then_some(Message::PinCollection), palette)
}

fn hero_icon_btn(
    icon: Icon,
    color: Color,
    label: &'static str,
    message: Option<Message>,
    palette: DeckPalette,
) -> Element<'static, Message> {
    let btn = button(container(glyph(icon, Ink::Custom(color), 18.0)).center(Fill))
        .width(34)
        .height(34)
        .padding(0)
        .on_press_maybe(message)
        .style(move |_, status| button::Style {
            background: match status {
                button::Status::Hovered => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.10).into()),
                button::Status::Pressed => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.16).into()),
                _ => None,
            },
            text_color: color,
            border: border::rounded(17),
            ..Default::default()
        });
    crate::ui::tip(palette, btn, label)
}

fn icon_button(
    icon: Icon,
    label: &'static str,
    message: Option<Message>,
    palette: DeckPalette,
) -> Element<'static, Message> {
    let ink = if message.is_some() { Ink::Custom(palette.text_sub) } else { Ink::Custom(with_alpha(palette.text_dim, 0.45)) };
    let control = button(container(glyph(icon, ink, 16.0)).center(Fill))
        .width(32)
        .height(32)
        .padding(0)
        .on_press_maybe(message)
        .style(move |_, status| plain_style(palette, status));
    crate::ui::tip(palette, control, label)
}

fn slot_icon_button(
    icon: Icon,
    color: Color,
    label: &'static str,
    message: Option<Message>,
    palette: DeckPalette,
) -> Element<'static, Message> {
    let ink = if message.is_some() { Ink::Custom(color) } else { Ink::Custom(with_alpha(color, 0.32)) };
    let control = button(container(glyph(icon, ink, 14.0)).center(Fill))
        .width(ACTION_SLOT_W)
        .height(ACTION_SLOT_W)
        .padding(0)
        .on_press_maybe(message)
        .style(move |_, status| plain_style(palette, status));
    crate::ui::tip(palette, control, label)
}

fn card_hover_style(palette: DeckPalette, status: button::Status) -> button::Style {
    button::Style {
        background: match status {
            button::Status::Hovered => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.05).into()),
            button::Status::Pressed => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.09).into()),
            _ => None,
        },
        text_color: palette.text_main,
        border: border::rounded(DECK_RADIUS),
        ..Default::default()
    }
}

fn action_style(palette: DeckPalette, primary: bool, selected: bool, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Disabled => Some(palette.raised),
        button::Status::Hovered => Some(if primary { palette.accent_hover } else { palette.hover() }),
        button::Status::Pressed => Some(with_alpha(palette.accent, 0.24)),
        button::Status::Active if primary || selected => Some(palette.accent),
        button::Status::Active => Some(palette.raised),
    };
    button::Style {
        background: background.map(Background::Color),
        text_color: if status == button::Status::Disabled {
            palette.text_dim
        } else if primary || selected {
            palette.on_accent
        } else {
            palette.text_main
        },
        border: border::rounded(DECK_RADIUS),
        ..Default::default()
    }
}

fn pill_style(palette: DeckPalette, active: bool, status: button::Status) -> button::Style {
    button::Style {
        background: match status {
            button::Status::Hovered => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.11).into()),
            button::Status::Pressed => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.15).into()),
            _ if active => Some(palette.accent_soft().into()),
            _ => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.06).into()),
        },
        text_color: if active { palette.accent } else { palette.text_sub },
        border: border::rounded(DECK_RADIUS)
            .width(1)
            .color(if active { with_alpha(palette.accent, 0.45) } else { Color::from_rgba(1.0, 1.0, 1.0, 0.10) }),
        ..Default::default()
    }
}

fn plain_style(palette: DeckPalette, status: button::Status) -> button::Style {
    button::Style {
        background: match status {
            button::Status::Hovered => Some(palette.hover().into()),
            button::Status::Pressed => Some(with_alpha(palette.accent, 0.20).into()),
            _ => None,
        },
        text_color: if status == button::Status::Disabled {
            with_alpha(palette.text_dim, 0.45)
        } else {
            palette.text_main
        },
        border: border::rounded(DECK_RADIUS),
        ..Default::default()
    }
}

fn title_style(color: Color, palette: DeckPalette, status: button::Status) -> button::Style {
    button::Style {
        background: None,
        text_color: match status {
            button::Status::Hovered | button::Status::Pressed => palette.accent,
            _ => color,
        },
        ..Default::default()
    }
}

fn row_style(palette: DeckPalette, status: button::Status) -> button::Style {
    button::Style {
        background: match status {
            button::Status::Hovered => Some(palette.hover().into()),
            button::Status::Pressed => Some(with_alpha(palette.accent, 0.18).into()),
            _ => Some(Color::TRANSPARENT.into()),
        },
        text_color: palette.text_main,
        border: border::rounded(0),
        ..Default::default()
    }
}

fn play_label(lang: Language) -> &'static str {
    match lang {
        Language::En => "Play",
        Language::Ru => "Играть",
    }
}

fn localize_album_type(raw: &str, lang: Language) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    match (lang, lower.as_str()) {
        (Language::En, "альбом") => "Album".into(),
        (Language::En, "сингл") => "Single".into(),
        (Language::En, "мини-альбом") => "EP".into(),
        (Language::Ru, "album") => "Альбом".into(),
        (Language::Ru, "single") => "Сингл".into(),
        (Language::Ru, "ep") => "EP".into(),
        _ => trimmed.to_owned(),
    }
}

fn localize_duration(raw: &str, lang: Language) -> String {
    let trimmed = raw.trim();
    if lang == Language::En {
        let lower = trimmed.to_lowercase();
        if let Some(num) = lower
            .strip_suffix(" минут")
            .or_else(|| lower.strip_suffix(" минуты"))
            .or_else(|| lower.strip_suffix(" минута"))
            .or_else(|| lower.strip_suffix(" мин"))
        {
            return format!("{} min", num.trim());
        }
    }
    trimmed.to_owned()
}

/// Сокращает счетчики SoundCloud и локализованные строки YouTube Music.
pub fn format_compact_views(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_lowercase();
    let mut consumed = 0usize;
    let mut raw_num = String::new();
    let mut saw_digit = false;
    for ch in lower.chars() {
        if ch.is_ascii_digit() {
            saw_digit = true;
            raw_num.push(ch);
            consumed += ch.len_utf8();
        } else if saw_digit && (matches!(ch, ',' | '.') || ch.is_whitespace() || ch == '\u{00a0}') {
            raw_num.push(ch);
            consumed += ch.len_utf8();
        } else {
            break;
        }
    }
    let rest = lower[consumed..].trim();
    let compact_digits: String = raw_num
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{00a0}')
        .collect();
    let mut groups = compact_digits.split([',', '.']);
    let lead = groups.next().unwrap_or_default();
    let grouped = (compact_digits.contains(',') || compact_digits.matches('.').count() > 1)
        && (1..=3).contains(&lead.len()) && groups.all(|part| part.len() == 3)
        && (rest.is_empty() || rest.starts_with("play") || rest.starts_with("view") || rest.starts_with("subscriber"));
    let clean_num = if grouped { compact_digits.replace([',', '.'], "") } else { compact_digits.replace(',', ".") };
    let clean_num = clean_num.trim_end_matches('.');
    if clean_num.is_empty() {
        return trimmed.to_owned();
    }
    let unit = rest.split_whitespace().next().unwrap_or_default();
    let suffix = if rest.starts_with("млрд") || rest.starts_with("billion") || unit == "b" {
        Some("B")
    } else if rest.starts_with("млн") || rest.starts_with("million") || unit == "m" {
        Some("M")
    } else if rest.starts_with("тыс") || rest.starts_with("thousand") || unit == "k" {
        Some("K")
    } else {
        None
    };
    if let Some(unit) = suffix {
        return format!("{clean_num}{unit}");
    }
    let has_label = rest.contains("прослуш")
        || rest.contains("подпис")
        || rest.contains("просмотр")
        || rest.contains("play")
        || rest.contains("view")
        || rest.contains("subscriber")
        || rest.contains("listener");
    if !rest.is_empty() && !has_label {
        return trimmed.to_owned();
    }
    if let Ok(value) = clean_num.parse::<f64>() {
        if value >= 1_000_000_000.0 {
            return format!("{:.1}B", value / 1_000_000_000.0).replace(".0B", "B");
        }
        if value >= 1_000_000.0 {
            return format!("{:.1}M", value / 1_000_000.0).replace(".0M", "M");
        }
        if value >= 1_000.0 {
            return format!("{:.1}K", value / 1_000.0).replace(".0K", "K");
        }
    }
    if has_label {
        clean_num.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn track_count_label(count: usize, lang: Language) -> String {
    match lang {
        Language::En => {
            if count == 1 { "1 track".into() } else { format!("{count} tracks") }
        }
        Language::Ru => {
            let mod100 = count % 100;
            let mod10 = count % 10;
            let word = if (11..=14).contains(&mod100) {
                "треков"
            } else if mod10 == 1 {
                "трек"
            } else if (2..=4).contains(&mod10) {
                "трека"
            } else {
                "треков"
            };
            format!("{count} {word}")
        }
    }
}

fn unavailable_label(count: usize, lang: Language) -> String {
    match lang {
        Language::En => format!("{count} unavailable"),
        Language::Ru => format!("{count} недоступно"),
    }
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}...", collected.trim_end())
    } else {
        collected
    }
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

fn first_available(tracks: &[EntityTrack]) -> Option<usize> {
    tracks.iter().position(|track| track.is_available != Some(false))
}

fn page_track(item: &ArtistSongsItem) -> Option<&EntityTrack> {
    match item {
        ArtistSongsItem::Track(track) => Some(track),
        ArtistSongsItem::Album(_) => None,
    }
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn on_scroll(route: u64, viewport: scrollable::Viewport) -> Message {
    Message::Scroll {
        route,
        offset: viewport.absolute_offset().y,
        height: viewport.bounds().height,
    }
}

fn thin_vertical() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(5.0)
            .margin(0.0)
            .scroller_width(5.0),
    )
}

fn thin_scroll_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    let thumb = match status {
        scrollable::Status::Hovered { .. } | scrollable::Status::Dragged { .. } => {
            Color::from_rgba(1.0, 1.0, 1.0, 0.30)
        }
        _ => Color::from_rgba(1.0, 1.0, 1.0, 0.12),
    };
    style.vertical_rail.background = None;
    style.vertical_rail.border = border::Border::default();
    style.vertical_rail.scroller.background = thumb.into();
    style.vertical_rail.scroller.border = border::rounded(3);
    style
}

pub(super) fn scroll_id(kind: PageKind, route: u64) -> iced::widget::Id {
    let name = match kind {
        PageKind::Album => "entity-album",
        PageKind::Artist => "entity-artist",
        PageKind::Channel => "entity-channel",
        PageKind::Songs => "entity-songs",
        PageKind::Videos => "entity-videos",
        PageKind::Discography => "entity-discography",
        PageKind::Playlist => "entity-playlist",
        PageKind::LikedSongs => "entity-liked",
    };
    iced::widget::Id::from(format!("{name}-{route}"))
}

// Локальный рендер глифов для entity_view::Message (glyph::icon привязан к crate::Message).
#[derive(Clone, Copy, Eq, PartialEq)]
enum Icon {
    HeartOutline,
    HeartSolid,
    HeartCrack,
    ThumbsUp,
    ZapSolid,
    Play,
    Pause,
    Plus,
    Cross,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    MusicNote,
    Trash,
    Pin,
    PinOff,
    Share,
    Pencil,
    Lock,
    Globe,
    HardDriveDownload,
    YouTube,
    SoundCloud,
    Yandex,
    Clock,
    Calendar,
    Headphones,
    Users,
    Eye,
    #[allow(dead_code)]
    ArrowUp,
    #[allow(dead_code)]
    ArrowDown,
}

#[derive(Clone, Copy, PartialEq)]
struct EntityGlyph(Icon, Ink);

fn glyph(icon: Icon, ink: Ink, size: f32) -> Element<'static, Message> {
    canvas::Canvas::new(EntityGlyph(icon, ink)).width(size).height(size).into()
}

fn polyline(points: &[(f32, f32)], close: bool) -> Path {
    Path::new(|b| {
        b.move_to(Point::new(points[0].0, points[0].1));
        for &(x, y) in &points[1..] {
            b.line_to(Point::new(x, y));
        }
        if close {
            b.close();
        }
    })
}

fn thumbs_up(f: &mut Frame, c: Color) {
    let hand = Path::new(|b| {
        b.move_to(Point::new(2.6, 11.2));
        b.line_to(Point::new(5.9, 11.2));
        b.bezier_curve_to(Point::new(6.6, 11.2), Point::new(7.0, 10.9), Point::new(7.3, 10.1));
        b.line_to(Point::new(10.6, 0.2));
        b.bezier_curve_to(Point::new(11.2, -1.6), Point::new(14.7, 0.9), Point::new(14.7, 3.2));
        b.bezier_curve_to(Point::new(14.7, 4.0), Point::new(14.1, 5.9), Point::new(13.7, 7.4));
        b.bezier_curve_to(Point::new(13.5, 8.3), Point::new(14.0, 8.9), Point::new(14.8, 8.9));
        b.line_to(Point::new(21.0, 8.9));
        b.bezier_curve_to(Point::new(23.8, 8.9), Point::new(25.0, 12.0), Point::new(22.5, 13.5));
        b.bezier_curve_to(Point::new(24.4, 14.7), Point::new(23.3, 17.7), Point::new(21.4, 18.7));
        b.bezier_curve_to(Point::new(22.7, 20.4), Point::new(21.4, 23.0), Point::new(19.1, 23.0));
        b.line_to(Point::new(14.0, 23.0));
        b.bezier_curve_to(Point::new(10.7, 23.0), Point::new(8.5, 22.4), Point::new(6.2, 20.9));
        b.bezier_curve_to(Point::new(5.7, 20.6), Point::new(5.2, 20.7), Point::new(4.5, 20.7));
        b.line_to(Point::new(2.6, 20.7));
        b.quadratic_curve_to(Point::new(1.4, 20.7), Point::new(1.4, 19.4));
        b.line_to(Point::new(1.4, 12.5));
        b.quadratic_curve_to(Point::new(1.4, 11.2), Point::new(2.6, 11.2));
        b.close();
    });
    f.fill(&hand, c);
}

fn heart_path() -> Path {
    const K: f32 = 0.5522848 * 5.5;
    Path::new(|b| {
        b.move_to(Point::new(19.0, 14.0));
        b.bezier_curve_to(Point::new(20.49, 12.54), Point::new(22.0, 10.79), Point::new(22.0, 8.5));
        b.bezier_curve_to(Point::new(22.0, 8.5 - K), Point::new(16.5 + K, 3.0), Point::new(16.5, 3.0));
        b.bezier_curve_to(Point::new(14.74, 3.0), Point::new(13.5, 3.5), Point::new(12.0, 5.0));
        b.bezier_curve_to(Point::new(10.5, 3.5), Point::new(9.26, 3.0), Point::new(7.5, 3.0));
        b.bezier_curve_to(Point::new(7.5 - K, 3.0), Point::new(2.0, 8.5 - K), Point::new(2.0, 8.5));
        b.bezier_curve_to(Point::new(2.0, 10.8), Point::new(3.5, 12.55), Point::new(5.0, 14.0));
        b.line_to(Point::new(12.0, 21.0));
        b.close();
    })
}

fn zap_path() -> Path {
    Path::new(|b| {
        b.move_to(Point::new(13.0, 2.5));
        b.line_to(Point::new(4.2, 13.2));
        b.quadratic_curve_to(Point::new(3.9, 14.5), Point::new(4.82, 14.5));
        b.line_to(Point::new(11.0, 14.5));
        b.line_to(Point::new(10.0, 21.5));
        b.line_to(Point::new(19.8, 10.8));
        b.quadratic_curve_to(Point::new(20.1, 9.5), Point::new(19.2, 9.5));
        b.line_to(Point::new(13.0, 9.5));
        b.line_to(Point::new(14.0, 2.5));
        b.close();
    })
}

impl canvas::Program<Message> for EntityGlyph {
    type State = (Cell<Option<EntityGlyph>>, Cache);

    fn draw(
        &self,
        (last, cache): &Self::State,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        if last.replace(Some(*self)) != Some(*self) {
            cache.clear();
        }
        vec![cache.draw(renderer, bounds.size(), |f| {
            f.scale(bounds.width / 24.0);
            let c = self.1.color();
            let stroke = Stroke::default()
                .with_width(1.9)
                .with_color(c)
                .with_line_cap(LineCap::Round)
                .with_line_join(LineJoin::Round);
            let line = |f: &mut Frame, pts: &[(f32, f32)]| f.stroke(&polyline(pts, false), stroke);

            match self.0 {
                Icon::HeartOutline => f.stroke(&heart_path(), stroke),
                Icon::HeartSolid => {
                    let p = heart_path();
                    f.fill(&p, c);
                    f.stroke(&p, stroke);
                }
                Icon::HeartCrack => {
                    f.stroke(&heart_path(), stroke);
                    line(f, &[(12.0, 5.2), (10.3, 10.2), (13.4, 12.2), (11.5, 16.8)]);
                }
                Icon::ThumbsUp => thumbs_up(f, c),
                Icon::ZapSolid => {
                    let p = zap_path();
                    f.fill(&p, c);
                    f.stroke(&p, stroke);
                }
                Icon::Play => {
                    let p = Path::new(|b| {
                        b.move_to(Point::new(6.8, 4.0));
                        b.quadratic_curve_to(Point::new(6.8, 2.1), Point::new(8.5, 3.1));
                        b.line_to(Point::new(20.7, 10.7));
                        b.quadratic_curve_to(Point::new(22.4, 12.0), Point::new(20.7, 13.3));
                        b.line_to(Point::new(8.5, 20.9));
                        b.quadratic_curve_to(Point::new(6.8, 21.9), Point::new(6.8, 20.0));
                        b.close();
                    });
                    f.fill(&p, c);
                }
                Icon::Pause => {
                    f.fill(&Path::rounded_rectangle(Point::new(5.5, 4.0), Size::new(4.5, 16.0), 1.4.into()), c);
                    f.fill(&Path::rounded_rectangle(Point::new(14.0, 4.0), Size::new(4.5, 16.0), 1.4.into()), c);
                }
                Icon::Plus => {
                    line(f, &[(5.0, 12.0), (19.0, 12.0)]);
                    line(f, &[(12.0, 5.0), (12.0, 19.0)]);
                }
                Icon::Cross => {
                    line(f, &[(6.5, 6.5), (17.5, 17.5)]);
                    line(f, &[(17.5, 6.5), (6.5, 17.5)]);
                }
                Icon::ChevronLeft => line(f, &[(15.0, 5.0), (8.0, 12.0), (15.0, 19.0)]),
                Icon::ChevronRight => line(f, &[(9.0, 5.0), (16.0, 12.0), (9.0, 19.0)]),
                Icon::ChevronDown => line(f, &[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]),
                Icon::ArrowUp => {
                    line(f, &[(12.0, 19.0), (12.0, 5.0)]);
                    line(f, &[(6.0, 11.0), (12.0, 5.0), (18.0, 11.0)]);
                }
                Icon::ArrowDown => {
                    line(f, &[(12.0, 5.0), (12.0, 19.0)]);
                    line(f, &[(6.0, 13.0), (12.0, 19.0), (18.0, 13.0)]);
                }
                Icon::MusicNote => {
                    line(f, &[(9.0, 18.0), (9.0, 6.0), (20.0, 3.8), (20.0, 16.0)]);
                    f.stroke(&Path::circle(Point::new(6.2, 18.0), 2.8), stroke);
                    f.stroke(&Path::circle(Point::new(17.2, 16.0), 2.8), stroke);
                }
                Icon::Pin | Icon::PinOff => {
                    let shape = if self.0 == Icon::PinOff { crate::glyph::Shape::PinOff } else { crate::glyph::Shape::PinOutline };
                    crate::glyph::draw_pin(f, shape, c, bounds.width / 24.0);
                }
                Icon::Share => {
                    f.stroke(&Path::circle(Point::new(18.0, 5.5), 2.6), stroke);
                    f.stroke(&Path::circle(Point::new(6.0, 12.0), 2.6), stroke);
                    f.stroke(&Path::circle(Point::new(18.0, 18.5), 2.6), stroke);
                    line(f, &[(8.3, 10.7), (15.7, 6.8)]);
                    line(f, &[(8.3, 13.3), (15.7, 17.2)]);
                }
                Icon::Pencil => {
                    let body = polyline(&[(4.5, 19.5), (6.0, 14.0), (16.5, 3.5), (20.5, 7.5), (10.0, 18.0)], true);
                    f.stroke(&body, stroke);
                    line(f, &[(14.0, 6.0), (18.0, 10.0)]);
                }
                Icon::Lock => {
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(5.0, 11.0), Size::new(14.0, 10.0), 2.0.into()),
                        stroke,
                    );
                    const K: f32 = 0.5522848 * 4.0;
                    let shackle = Path::new(|b| {
                        b.move_to(Point::new(8.0, 11.0));
                        b.line_to(Point::new(8.0, 7.5));
                        b.bezier_curve_to(Point::new(8.0, 7.5 - K), Point::new(12.0 - K, 3.5), Point::new(12.0, 3.5));
                        b.bezier_curve_to(Point::new(12.0 + K, 3.5), Point::new(16.0, 7.5 - K), Point::new(16.0, 7.5));
                        b.line_to(Point::new(16.0, 11.0));
                    });
                    f.stroke(&shackle, stroke);
                }
                Icon::Globe => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 9.0), stroke);
                    line(f, &[(3.0, 12.0), (21.0, 12.0)]);
                    let meridian = Path::new(|b| {
                        b.move_to(Point::new(12.0, 3.0));
                        b.bezier_curve_to(Point::new(8.0, 7.0), Point::new(8.0, 17.0), Point::new(12.0, 21.0));
                        b.bezier_curve_to(Point::new(16.0, 17.0), Point::new(16.0, 7.0), Point::new(12.0, 3.0));
                    });
                    f.stroke(&meridian, stroke);
                }
                Icon::HardDriveDownload => {
                    line(f, &[(12.0, 2.5), (12.0, 9.5)]);
                    line(f, &[(8.8, 6.4), (12.0, 9.6), (15.2, 6.4)]);
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(2.5, 13.5), Size::new(19.0, 7.5), 2.0.into()),
                        stroke,
                    );
                    f.fill(&Path::circle(Point::new(6.4, 17.25), 1.0), c);
                    f.fill(&Path::circle(Point::new(10.0, 17.25), 1.0), c);
                }
                Icon::YouTube => {
                    f.fill(
                        &Path::rounded_rectangle(Point::new(2.0, 5.2), Size::new(20.0, 13.6), 4.0.into()),
                        c,
                    );
                    let tri = Path::new(|b| {
                        b.move_to(Point::new(9.8, 8.6));
                        b.line_to(Point::new(16.2, 12.0));
                        b.line_to(Point::new(9.8, 15.4));
                        b.close();
                    });
                    f.fill(&tri, Color::WHITE);
                }
                Icon::SoundCloud => {
                    for (x, top) in [(2.4_f32, 13.8_f32), (4.8, 11.4), (7.2, 10.6), (9.6, 10.0)] {
                        f.fill(
                            &Path::rounded_rectangle(Point::new(x, top), Size::new(1.5, 18.2 - top), 0.75.into()),
                            c,
                        );
                    }
                    let cloud = Path::new(|b| {
                        b.move_to(Point::new(12.2, 18.2));
                        b.line_to(Point::new(19.6, 18.2));
                        b.bezier_curve_to(Point::new(22.6, 18.2), Point::new(22.6, 13.0), Point::new(19.5, 12.7));
                        b.bezier_curve_to(Point::new(19.2, 8.0), Point::new(13.6, 7.6), Point::new(12.2, 11.2));
                        b.close();
                    });
                    f.fill(&cloud, c);
                }
                Icon::Yandex => {
                    f.fill(&Path::circle(Point::new(12.0, 12.0), 9.6), c);
                    let star = Stroke::default()
                        .with_width(1.5)
                        .with_color(Color::from_rgb8(0x18, 0x18, 0x18))
                        .with_line_cap(LineCap::Round);
                    f.stroke(&polyline(&[(12.0, 6.4), (12.0, 12.0)], false), star);
                    f.stroke(&polyline(&[(12.0, 12.0), (7.4, 15.8)], false), star);
                    f.stroke(&polyline(&[(12.0, 12.0), (16.6, 15.8)], false), star);
                }
                Icon::Clock => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 9.0), stroke);
                    line(f, &[(12.0, 6.8), (12.0, 12.0), (15.8, 14.2)]);
                }
                Icon::Calendar => {
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(3.5, 5.5), Size::new(17.0, 15.0), 2.0.into()),
                        stroke,
                    );
                    line(f, &[(3.5, 10.5), (20.5, 10.5)]);
                    line(f, &[(8.0, 3.0), (8.0, 7.0)]);
                    line(f, &[(16.0, 3.0), (16.0, 7.0)]);
                }
                Icon::Headphones => {
                    const K: f32 = 0.5522848 * 8.0;
                    let band = Path::new(|b| {
                        b.move_to(Point::new(4.0, 15.0));
                        b.line_to(Point::new(4.0, 12.0));
                        b.bezier_curve_to(Point::new(4.0, 12.0 - K), Point::new(12.0 - K, 4.0), Point::new(12.0, 4.0));
                        b.bezier_curve_to(Point::new(12.0 + K, 4.0), Point::new(20.0, 12.0 - K), Point::new(20.0, 12.0));
                        b.line_to(Point::new(20.0, 15.0));
                    });
                    f.stroke(&band, stroke);
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(3.5, 13.5), Size::new(4.0, 6.5), 1.5.into()),
                        stroke,
                    );
                    f.stroke(
                        &Path::rounded_rectangle(Point::new(16.5, 13.5), Size::new(4.0, 6.5), 1.5.into()),
                        stroke,
                    );
                }
                Icon::Users => {
                    f.stroke(&Path::circle(Point::new(9.0, 8.0), 3.4), stroke);
                    let p1 = Path::new(|b| {
                        b.move_to(Point::new(2.5, 19.5));
                        b.bezier_curve_to(Point::new(2.5, 15.5), Point::new(5.5, 13.5), Point::new(9.0, 13.5));
                        b.bezier_curve_to(Point::new(12.5, 13.5), Point::new(15.5, 15.5), Point::new(15.5, 19.5));
                    });
                    f.stroke(&p1, stroke);
                    f.stroke(&Path::circle(Point::new(16.2, 8.6), 2.5), stroke);
                    let p2 = Path::new(|b| {
                        b.move_to(Point::new(16.5, 13.8));
                        b.bezier_curve_to(Point::new(19.0, 14.2), Point::new(21.2, 16.0), Point::new(21.5, 19.5));
                    });
                    f.stroke(&p2, stroke);
                }
                Icon::Eye => {
                    let eye = Path::new(|b| {
                        b.move_to(Point::new(2.5, 12.0));
                        b.quadratic_curve_to(Point::new(12.0, 4.0), Point::new(21.5, 12.0));
                        b.quadratic_curve_to(Point::new(12.0, 20.0), Point::new(2.5, 12.0));
                        b.close();
                    });
                    f.stroke(&eye, stroke);
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 3.0), stroke);
                }
                Icon::Trash => {
                    line(f, &[(3.5, 6.5), (20.5, 6.5)]);
                    let lid = Path::new(|b| {
                        b.move_to(Point::new(8.5, 6.5));
                        b.line_to(Point::new(8.5, 4.5));
                        b.quadratic_curve_to(Point::new(8.5, 3.5), Point::new(9.5, 3.5));
                        b.line_to(Point::new(14.5, 3.5));
                        b.quadratic_curve_to(Point::new(15.5, 3.5), Point::new(15.5, 4.5));
                        b.line_to(Point::new(15.5, 6.5));
                    });
                    f.stroke(&lid, stroke);
                    let bin = Path::new(|b| {
                        b.move_to(Point::new(5.5, 6.5));
                        b.line_to(Point::new(6.5, 19.0));
                        b.quadratic_curve_to(Point::new(6.7, 20.5), Point::new(8.2, 20.5));
                        b.line_to(Point::new(15.8, 20.5));
                        b.quadratic_curve_to(Point::new(17.3, 20.5), Point::new(17.5, 19.0));
                        b.line_to(Point::new(18.5, 6.5));
                    });
                    f.stroke(&bin, stroke);
                    line(f, &[(10.0, 10.5), (10.2, 16.5)]);
                    line(f, &[(14.0, 10.5), (13.8, 16.5)]);
                }
            }
        })]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn album_and_liked_credits_keep_their_source() {
        let catalog_track = |id: &str| Track::from_saved_catalog(id.into(), "Title".into(), "First, Second".into());
        let yt = catalog_track("example0001");
        assert!(matches!(track_credit_action(4, &yt, "First", Some("UC0000000000000000000001")),
            Some(Message::OpenArtist { id }) if id == "UC0000000000000000000001"));
        assert!(matches!(track_credit_action(4, &yt, "First", Some("example0001")),
            Some(Message::ResolveArtistCredit { route: 4, .. })));
        assert!(matches!(track_credit_action(4, &yt, "Second", None),
            Some(Message::ResolveArtistCredit { route: 4, video_id, name }) if video_id == "example0001" && name == "Second"));
        let sc = catalog_track("https://soundcloud.com/artist/example");
        assert!(matches!(track_credit_action(4, &sc, "Artist", Some("https://soundcloud.com/artist")),
            Some(Message::OpenArtist { id }) if id == "https://soundcloud.com/artist"));
        assert!(track_credit_action(4, &sc, "Artist", None).is_none());
        assert!(track_credit_action(4, &sc, "Artist", Some("UCfirst")).is_none());
        assert!(track_credit_action(4, &catalog_track("local:fixture"), "Artist", None).is_none());
    }

    #[test]
    fn album_header_uses_window_scale_and_caps_artwork_by_available_pane() {
        assert_eq!(album_header_widths(1920.0, 1300.0, 44.0), (216.0, 32.0, 70.0, 964.0));
        let (cover, gap, title, info) = album_header_widths(683.0, 320.0, 20.0);
        assert!((cover - 99.2).abs() < 0.1);
        assert_eq!(gap, 14.0);
        assert!((title - 28.8).abs() < 0.1);
        assert!((info - 166.8).abs() < 0.1);
        let leading = (title * 1.18).ceil();
        assert_eq!(album_title_height("A", title, info), leading);
        assert_eq!(album_title_height(&"Long Title ".repeat(12), title, info), (title * 2.36).ceil());
    }

    #[test]
    fn discography_grid_and_artwork_range_follow_actual_width() {
        assert_eq!(discography_grid(500.0), (3, 140.0, 222.0));
        assert_eq!(discography_grid(499.0).2, 242.0);
        assert_eq!(discography_grid(320.0).2, 242.0);
        assert_eq!(discography_grid(499.0).0, 2);
        let viewport = Viewport { offset: 222.0 * 8.0, height: 222.0 * 2.0 };
        assert_eq!(discography_range(viewport, 38, 500.0), 15..38);
        assert_eq!(discography_range(Viewport::default(), 2, 500.0), 0..2);
    }

    #[test]
    fn narrow_track_list_reallocates_the_album_column_and_fits_long_text() {
        assert_eq!(track_album_width(601.0, 30.0, true), Some(135.25));
        assert_eq!(track_album_width(550.0, 30.0, true), None);
        assert_eq!(track_album_width(950.0, 30.0, true), Some(222.5));
        assert_eq!(track_album_width(1992.0, 30.0, true), Some(250.0));
        assert_eq!(track_album_width(950.0, 30.0, false), None);
        let label = "Camel By Camel (длинное название трека)";
        use iced::advanced::text::Paragraph as _;
        let measured = |width| crate::ui::fitted_label(label, MEDIUM, 14.0, width, Default::default()).min_width();
        let full = measured(f32::INFINITY);
        let fitted = measured(100.0);
        assert!(full > 100.0);
        assert!(fitted > 80.0 && fitted <= 100.0);
    }

    #[test]
    fn artist_track_album_recovers_the_width_of_hidden_actions() {
        let album_space = |alpha| 536.0 * 0.25 + 112.0 - 10.0 - 8.0 - 4.0
            - DURATION_SLOT_W - 2.0 * artist_action_width(alpha);
        assert_eq!(album_space(0.0) - album_space(1.0), 2.0 * ACTION_SLOT_W);
        assert_eq!(album_space(0.5), (album_space(0.0) + album_space(1.0)) / 2.0);

        use iced::advanced::text::Paragraph as _;
        let title = "Long album title with a little more text";
        let measured = |alpha| crate::ui::fitted_label(title, crate::ui::BODY, 12.0, album_space(alpha), Default::default()).min_width();
        assert!(measured(0.0) > measured(1.0));
        assert!(measured(0.0) <= album_space(0.0));
        assert!(measured(1.0) <= album_space(1.0));
    }

    #[test]
    fn compacts_soundcloud_play_counts() {
        for (raw, expected) in [
            ("1239977", "1.2M"),
            ("769389", "769.4K"),
            ("433220", "433.2K"),
            ("366734", "366.7K"),
            ("274897", "274.9K"),
            ("999", "999"),
            ("1000", "1K"),
            ("1000000", "1M"),
            ("1000000000", "1B"),
            ("1239977 plays", "1.2M"),
            ("2026 edition", "2026 edition"),
        ] {
            assert_eq!(format_compact_views(raw), expected, "{raw}");
        }
    }

    #[test]
    fn compacts_verbose_russian_and_english_views() {
        assert_eq!(format_compact_views("460 тыс. прослушиваний"), "460K");
        assert_eq!(format_compact_views("4,4 тыс. прослушиваний"), "4.4K");
        assert_eq!(format_compact_views("3 тыс."), "3K");
        assert_eq!(format_compact_views("421\u{00a0}тыс."), "421K");
        assert_eq!(format_compact_views("1\u{00a0}234\u{00a0}567 просмотров"), "1.2M");
        assert_eq!(format_compact_views("460 000 plays"), "460K");
        assert_eq!(format_compact_views("6,2 млн прослушиваний"), "6.2M");
        assert_eq!(format_compact_views("1,2 млрд просмотров"), "1.2B");
        assert_eq!(format_compact_views("460K"), "460K");
        assert_eq!(format_compact_views("1.2M plays"), "1.2M");
        assert_eq!(format_compact_views("462K views"), "462K");
        assert_eq!(format_compact_views("1.7B plays"), "1.7B");
        assert_eq!(format_compact_views("128,321"), "128.3K");
        assert_eq!(format_compact_views("1,234,567 views"), "1.2M");
        assert_eq!(format_compact_views("1,234 млн"), "1.234M");
        assert_eq!(format_compact_views("6.2M"), "6.2M");
        assert_eq!(format_compact_views("54 прослушивания"), "54");
        assert_eq!(format_compact_views("2"), "2");
        assert_eq!(format_compact_views(""), "");
    }
}
