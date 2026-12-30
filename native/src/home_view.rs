use std::{cell::Cell, collections::HashMap, sync::OnceLock, time::{Duration, Instant}};

use iced::advanced::{layout, overlay, renderer, widget::{tree, Operation, Tree}, Clipboard, Layout, Shell, Widget};
use iced::widget::canvas::{self, Cache, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::widget::{
    button, column, container, mouse_area, row, scrollable, stack, text, Column, Row, Space,
};
use iced::{
    alignment, border, font, mouse, Alignment, Background, Color, Element,
    Fill as FillLen, Font, Point, Rectangle, Renderer, Size, Theme,
};

mod arrow;
mod artwork_fade;
mod feed;

use crate::anim;
use crate::appearance::{DeckPalette, Language};
use crate::catalog::{HomeItem, HomePage};
use crate::i18n::tr;
use crate::pictures::Picture;

const STRONG: Font = Font { weight: font::Weight::Bold, ..Font::DEFAULT };
const MEDIUM: Font = Font { weight: font::Weight::Semibold, ..Font::DEFAULT };

const CARD_SIZE: f32 = 165.0;
pub(crate) const CARD_PADDING: f32 = 8.0;
pub(crate) const CARD_ART: f32 = CARD_SIZE - 2.0 * CARD_PADDING;
const CARD_RADIUS: f32 = 5.0;
const CARD_TITLE_HEIGHT: f32 = 22.4;
const CARD_SUBTITLE_HEIGHT: f32 = 33.6;
pub(crate) const fn card_height(size: f32) -> f32 {
    size + 8.0 + CARD_TITLE_HEIGHT + 2.0 + CARD_SUBTITLE_HEIGHT
}
const SONG_COL_WIDTH: f32 = 280.0;
const SONG_ROW_HEIGHT: f32 = 54.0;
const SONG_COVER_SIZE: f32 = 40.0;
const SONG_COVER_RADIUS: f32 = CARD_RADIUS;
const SONG_ROWS_PER_COL: usize = 3;
const SHELF_ARROW_SIZE: f32 = 36.0;
pub(crate) const ARROW_BOX: f32 = 40.0;
const ARTWORK_VERTICAL_OVERSCAN: f32 = 64.0;

const SUBTITLE_LINE_HEIGHT: f32 = CARD_SUBTITLE_HEIGHT / 2.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HomeSource {
    #[default]
    YouTube,
    Yandex,
}

#[derive(Clone, Debug, Default)]
pub struct HomeState {
    pub source: HomeSource,
    pub source_toggle_t: f32,
    pub page: HomePage,
    pub generation: u64,
    pub data_generation: u64,
    pub last_page_empty: bool,
    pub append_failed: bool,
    pub loading: bool,
    pub loading_since: Option<Instant>,
    pub error: Option<String>,
    pub updating: bool,
    pub hovered_card: Option<HomeSlot>,
    pub hovered_card_artwork: Option<HomeSlot>,
    pub hovered_song: Option<HomeSlot>,
    pub hovered_section: Option<usize>,
    pub shelf_viewports: HashMap<usize, ShelfViewport>,
    pub shelf_visibility: HashMap<usize, bool>,
    pub artwork_retry_at: Option<(u64, Instant)>,
    pub loading_card_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HomeSlot {
    pub generation: u64,
    pub section: usize,
    pub item: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum HoverPart { Card, Artwork, Song }

#[derive(Clone, Copy, Debug)]
pub struct MenuScope {
    pub slot: HomeSlot,
    pub route: u64,
    pub auth_epoch: u64,
}

#[derive(Clone, Copy, Debug)]
pub enum MenuAction {
    PlayNow,
    OpenItem,
    OpenAlbum,
    OpenPlaylist,
    Feedback(crate::catalog::HomeFeedbackAction),
}

#[derive(Clone, Debug)]
pub enum Message {
    SwitchSource(HomeSource),
    PlayItem(HomeItem),
    PlayCard(HomeItem),
    OpenItem(HomeItem),
    OpenArtist { id: String },
    ContextMenuItem(HomeItem),
    ContextMenuSlot(HomeSlot),
    MenuAction(u64, MenuAction),
    OpenSection(usize),
    HoverCard { id: String, entered: bool },
    HoverCardArtwork { id: String, entered: bool },
    HoverSlot { slot: HomeSlot, part: HoverPart, entered: bool },
    HoverSection { section: usize, entered: bool },
    ScrollShelf { section: usize, delta: f32, viewport: ShelfViewport },
    ShelfScrolled { section: usize, viewport: ShelfViewport },
    FeedVisibility { route: u64, generation: u64, visible: Vec<usize>, mounted: std::ops::Range<usize> },
    DragShelf { section: usize, offset: f32 },
    StopShelfGlide(usize),
    RetryArtwork { route: u64, at: Instant },
    NearEnd(u64, String),
    Retry,
    LoadMore,
}

pub fn shelf_id(section: usize) -> iced::widget::Id {
    iced::widget::Id::from(format!("home-shelf-{section}"))
}

fn feed_id() -> iced::widget::Id { iced::widget::Id::new("home-feed") }

fn shelf_body_height(songs: bool, count: usize) -> f32 {
    let rows = count.min(SONG_ROWS_PER_COL);
    let height = if songs {
        rows as f32 * SONG_ROW_HEIGHT + rows.saturating_sub(1) as f32 * 2.0
    } else {
        card_height(CARD_SIZE)
    };
    let padding = shelf_strip_padding();
    height + padding.top + padding.bottom
}

fn shelf_content_extent(songs: bool, count: usize) -> f32 {
    if songs {
        shelf_content_width(count.div_ceil(SONG_ROWS_PER_COL), SONG_COL_WIDTH)
    } else {
        shelf_content_width(count, CARD_SIZE)
    }
}

pub(super) fn set_card_hover(current: &mut Option<String>, id: String, entered: bool) {
    if entered {
        *current = Some(id);
    } else if current.as_deref() == Some(id.as_str()) {
        *current = None;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShelfViewport {
    pub offset: f32,
    pub width: f32,
    pub max_offset: f32,
}

impl ShelfViewport {
    pub(crate) fn from_iced(viewport: scrollable::Viewport) -> Self {
        let width = viewport.bounds().width;
        Self {
            offset: viewport.absolute_offset().x,
            width,
            max_offset: (viewport.content_bounds().width - width).max(0.0),
        }
    }

    pub(crate) fn can_scroll_left(self) -> bool { self.offset > 10.0 }
    pub(crate) fn can_scroll_right(self) -> bool { self.max_offset - self.offset > 10.0 }
    pub(crate) fn arrow_step(self) -> f32 { self.width * 0.8 }
}

impl HomeState {
    pub fn menu_card(&self, slot: HomeSlot) -> Option<(&HomeItem, Option<&crate::catalog::HomeFeedback>)> {
        if self.data_generation != slot.generation { return None; }
        let section = self.page.sections.get(slot.section)?;
        Some((section.items.get(slot.item)?, section.feedback.get(&slot.item)))
    }

    pub fn retain_mounted_hover(&mut self, mounted: std::ops::Range<usize>) {
        if self.hovered_section.is_some_and(|section| !mounted.contains(&section)) {
            self.hovered_section = None;
            self.hovered_card = None;
            self.hovered_card_artwork = None;
            self.hovered_song = None;
            return;
        }
        let keep = |slot: HomeSlot| {
            mounted.contains(&slot.section) && self.menu_card(slot).is_some()
        };
        let card = self.hovered_card.filter(|slot| keep(*slot));
        let artwork = self.hovered_card_artwork.filter(|slot| keep(*slot));
        let song = self.hovered_song.filter(|slot| keep(*slot));
        self.hovered_card = card;
        self.hovered_card_artwork = artwork;
        self.hovered_song = song;
    }

    pub fn set_hover_slot(&mut self, slot: HomeSlot, part: HoverPart, entered: bool) {
        if entered && self.menu_card(slot).is_none() { return; }
        let current = match part {
            HoverPart::Card => &mut self.hovered_card,
            HoverPart::Artwork => &mut self.hovered_card_artwork,
            HoverPart::Song => &mut self.hovered_song,
        };
        if entered {
            *current = Some(slot);
        } else if *current == Some(slot) {
            *current = None;
        }
    }

    pub fn indexed_hover_slot(&self, index: usize, song: bool) -> Option<HomeSlot> {
        self.page.sections.iter().enumerate()
            .flat_map(|(section, shelf)| shelf.items.iter().enumerate().map(move |(item, data)| (section, item, data)))
            .filter(|(_, _, data)| matches!(data.item_type.as_str(), "song" | "video") == song)
            .nth(index)
            .map(|(section, item, _)| HomeSlot { generation: self.data_generation, section, item })
    }

    pub fn arm_artwork_retry(&mut self, route: u64, at: Instant) -> bool {
        if self.artwork_retry_at.is_some_and(|(pending_route, pending)| pending_route == route && pending <= at) {
            return false;
        }
        self.artwork_retry_at = Some((route, at));
        true
    }

    pub fn take_artwork_retry(&mut self, route: u64, at: Instant) -> bool {
        if self.artwork_retry_at != Some((route, at)) { return false; }
        self.artwork_retry_at = None;
        true
    }

    pub fn shelf_is_visible(&self, index: usize) -> bool {
        self.shelf_visibility.get(&index).copied().unwrap_or(index == 0 && self.shelf_visibility.is_empty())
    }

    pub fn artwork_range(&self, index: usize) -> std::ops::Range<usize> {
        let Some(section) = self.page.sections.get(index) else { return 0..0; };
        let song_grid = section.category.eq_ignore_ascii_case("song");
        let viewport = self.shelf_viewports.get(&index).copied().unwrap_or_default();
        visible_artwork_range(section.items.len(), song_grid, viewport)
    }
}

fn visible_artwork_range(item_count: usize, song_grid: bool, viewport: ShelfViewport) -> std::ops::Range<usize> {
    let (column_width, rows) = if song_grid { (SONG_COL_WIDTH, SONG_ROWS_PER_COL) } else { (CARD_SIZE, 1) };
    let step = column_width + 16.0;
    let width = if viewport.width > 0.0 { viewport.width } else { step * 3.0 };
    let first = ((viewport.offset / step).floor() as usize).saturating_sub(1);
    let end = (((viewport.offset + width) / step).ceil() as usize).saturating_add(1);
    (first * rows).min(item_count)..(end * rows).min(item_count)
}

fn shelf_near_viewport(shelf: Rectangle, viewport: Rectangle) -> bool {
    shelf.y + shelf.height > viewport.y - ARTWORK_VERTICAL_OVERSCAN
        && shelf.y < viewport.y + viewport.height + ARTWORK_VERTICAL_OVERSCAN
}

/// Чистое представление главной страницы Deck без сетевых запросов.
#[allow(clippy::too_many_arguments)]
pub fn view<'a>(
    state: &'a HomeState,
    route: u64,
    palette: DeckPalette,
    lang: Language,
    yandex_enabled: bool,
    viewport_w: f32,
    current_track_id: Option<&'a str>,
    queue_source: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: impl Fn(&str) -> Option<&'a Picture> + 'a,
) -> Element<'a, Message> {
    let gutter = (viewport_w * 0.03).clamp(18.0, 44.0);
    let base: Element<'a, Message> = if state.loading && state.page.sections.is_empty() {
        if state.loading_since.is_some_and(|start| start.elapsed() < Duration::from_millis(180)) {
            Space::new().width(FillLen).height(FillLen).into()
        } else {
            container(home_skeleton(palette, anim_phase))
                .padding(home_padding(gutter))
                .width(FillLen)
                .height(FillLen)
                .clip(true)
                .into()
        }
    } else if let Some(err) = state.error.as_deref().filter(|_| state.page.sections.is_empty()) {
        container(error_state(err, palette, lang))
            .width(FillLen)
            .height(FillLen)
            .into()
    } else if state.page.sections.is_empty() {
        container(empty_state(palette, lang))
            .width(FillLen)
            .height(FillLen)
            .into()
    } else {
        feed::view(feed::shelves(&state.page), route, state.generation, move |size, shelves, mounted| {
            let inset = (gutter - CARD_PADDING).min(ARROW_BOX * 0.5);
            #[derive(Clone, Eq, PartialEq, Hash)]
            enum Slot {
                Space(usize),
                Shelf(bool, usize, String, String, String),
                Trailing,
            }
            let mut rows = Vec::new();
            let mut end = feed::TOP;
            let shelf_width = (size.width - (gutter - CARD_PADDING) * 2.0).max(0.0);
            for shelf in &shelves[mounted] {
                let index = shelf.index;
                let section = &state.page.sections[index];
                if shelf.y > end {
                    rows.push((Slot::Space(index), Space::new().height(shelf.y - end).into()));
                }
                let header = section_header(
                    index,
                    section.title.as_str(),
                    feed::heading_size(index),
                    section_destination(&section.title).is_some(),
                    palette,
                );

                let section_hovered = state.hovered_section == Some(index);
                let songs = section.category.eq_ignore_ascii_case("song");
                let max_offset = (shelf_content_extent(songs, section.items.len()) - shelf_width).max(0.0);
                let offset = state.shelf_viewports.get(&index).map_or(0.0, |view| view.offset).min(max_offset);
                let shelf_viewport = ShelfViewport { offset, width: shelf_width, max_offset };
                let shelf_body: Element<'a, Message> = if songs {
                    song_grid(
                        index,
                        state.data_generation,
                        section_hovered,
                        inset,
                        shelf_viewport,
                        &section.items,
                        state.hovered_song,
                        palette,
                        current_track_id,
                        is_playing,
                        is_loading,
                        anim_phase,
                        &pictures,
                    )
                } else {
                    card_row(
                        index,
                        state.data_generation,
                        section_hovered,
                        inset,
                        shelf_viewport,
                        &section.items,
                        state.hovered_card,
                        state.hovered_card_artwork,
                        state.loading_card_id.as_deref(),
                        palette,
                        current_track_id,
                        queue_source,
                        is_playing,
                        is_loading,
                        anim_phase,
                        &pictures,
                    )
                };

                let heading = container(shelf_heading(header)).padding([0.0, inset]).height(shelf.heading);
                let body = container(shelf_body).height(shelf.body);
                let block = column![heading, body].spacing(8.0).width(FillLen);
                let key = Slot::Shelf(state.source == HomeSource::Yandex, index, section.category.clone(),
                    section.title.clone(), section.items[0].id.clone());
                rows.push((key, block.into()));
                end = shelf.y + shelf.height();
            }
            let tail = shelves.last().map_or(0.0, |shelf| (shelf.y + shelf.height() - end).max(0.0));
            rows.push((Slot::Trailing, Space::new().height(tail).into()));
            let mut content = column![crate::keyed::column(rows)]
                .spacing(feed::GAP).padding(iced::Padding { bottom: gutter, ..home_padding(gutter - inset) });

            if let Some(err) = state.error.as_deref().filter(|_| !state.page.sections.is_empty()) {
                content = content.push(
                    row![
                        text(err).size(13).color(palette.danger),
                        retry_button(palette, lang),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                );
            } else if let Some(token) = state.page.continuation.as_deref() {
                if !state.last_page_empty && !state.loading && !state.updating {
                    content = content.push(crate::pagination::sentinel(state.generation, token, 700.0, Message::NearEnd));
                }
                let busy = state.loading || state.updating;
                let more_label = tr(lang, "discovery.load_more");
                let load_btn = button(
                    row![
                        if busy {
                            anim::spinner(13.0, palette.accent, anim_phase)
                        } else {
                            Space::new().width(0).height(0).into()
                        },
                        text(if busy { tr(lang, "home.loading") } else { more_label })
                            .size(13)
                            .font(MEDIUM),
                    ]
                    .spacing(if busy { 8 } else { 0 })
                    .align_y(Alignment::Center),
                )
                .padding([10, 20])
                .on_press_maybe((!busy).then_some(Message::LoadMore))
                .style(move |_, status| ghost_button_style(palette, status));
                content = content.push(
                    container(load_btn)
                        .width(FillLen)
                        .align_x(alignment::Horizontal::Center),
                );
            }

            let feed: Element<'a, Message> = {
                let overlay = floating_top_right(
                    state.updating,
                    state.source,
                    state.source_toggle_t,
                    yandex_enabled,
                    gutter,
                    palette,
                    lang,
                    anim_phase,
                );
                stack![content, overlay].width(FillLen).into()
            };

            crate::wheel_scroll::smooth(scrollable(feed)
                .id(feed_id())
                .direction(thin_vertical_direction())
                .width(FillLen)
                .height(FillLen)
                .style(move |theme, status| deck_scroll_style(theme, status, palette)), smooth_wheel)
        })
    };

    let has_feed = !state.page.sections.is_empty();
    if !has_feed && (yandex_enabled || state.updating) {
        let overlay = floating_top_right(
            state.updating,
            state.source,
            state.source_toggle_t,
            yandex_enabled,
            gutter,
            palette,
            lang,
            anim_phase,
        );
        stack![base, overlay].width(FillLen).height(FillLen).into()
    } else {
        base
    }
}

fn home_padding(gutter: f32) -> iced::Padding {
    iced::Padding {
        top: feed::TOP,
        right: gutter - CARD_PADDING,
        bottom: gutter,
        left: gutter - CARD_PADDING,
    }
}

fn shelf_heading<'a>(heading: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(heading).padding([0.0, CARD_PADDING]).into()
}

fn shelf_strip_padding() -> iced::Padding {
    iced::Padding { top: 2.0, right: 0.0, bottom: 8.0, left: 0.0 }
}

fn thin_vertical_direction() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new().width(6).scroller_width(6),
    )
}

pub enum HomeSectionDestination { NewReleases, Library }

pub fn section_destination(title: &str) -> Option<HomeSectionDestination> {
    let lower = title.to_lowercase();
    if lower.contains("new release")
        || lower.contains("новые релизы")
        || lower.contains("новинки")
    {
        Some(HomeSectionDestination::NewReleases)
    } else if lower.contains("library") || lower.contains("библиотек") {
        Some(HomeSectionDestination::Library)
    } else {
        None
    }
}

fn section_header<'a>(
    index: usize,
    title: &'a str,
    size: u32,
    clickable: bool,
    palette: DeckPalette,
) -> Element<'a, Message> {
    if clickable {
        button(
            row![
                text(title)
                    .size(size)
                    .line_height(1.25)
                    .font(STRONG)
                    .wrapping(text::Wrapping::None),
                mini_icon(MiniIcon::ChevronRight, palette.text_sub, 20.0),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .on_press(Message::OpenSection(index))
        .style(move |_, status| {
            let color = match status {
                button::Status::Hovered | button::Status::Pressed => with_alpha(palette.text_main, 0.82),
                _ => palette.text_main,
            };
            button::Style {
                background: None,
                text_color: color,
                ..Default::default()
            }
        })
        .into()
    } else {
        text(title)
            .size(size)
            .line_height(1.25)
            .font(STRONG)
            .color(palette.text_main)
            .wrapping(text::Wrapping::None)
            .into()
    }
}

fn floating_top_right<'a>(
    updating: bool,
    source: HomeSource,
    source_toggle_t: f32,
    yandex_enabled: bool,
    gutter: f32,
    palette: DeckPalette,
    lang: Language,
    anim_phase: f32,
) -> Element<'a, Message> {
    let mut cluster = Row::new().spacing(8).align_y(Alignment::Center);
    if updating {
        let label = tr(lang, "home.updating");
        cluster = cluster.push(
            container(
                row![
                    anim::spinner(12.0, palette.accent, anim_phase),
                    text(label).size(10).font(STRONG).color(palette.accent),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([4, 9])
            .style(move |_| container::Style {
                background: Some(with_alpha(palette.crust, 0.78).into()),
                border: border::rounded(12.0).width(1.0).color(with_alpha(palette.accent, 0.25)),
                ..Default::default()
            }),
        );
    }
    if yandex_enabled {
        cluster = cluster.push(icon_source_toggle(source, source_toggle_t));
    }

    container(cluster)
        .width(FillLen)
        .padding(iced::Padding {
            top: 16.0,
            right: gutter,
            bottom: 0.0,
            left: 0.0,
        })
        .align_x(alignment::Horizontal::Right)
        .align_y(alignment::Vertical::Top)
        .into()
}

fn icon_source_toggle(active: HomeSource, toggle_t: f32) -> Element<'static, Message> {
    let yt_active = active == HomeSource::YouTube;
    let ya_active = active == HomeSource::Yandex;
    let t = if toggle_t.is_finite() {
        toggle_t.clamp(0.0, 1.0)
    } else if ya_active {
        1.0
    } else {
        0.0
    };

    let thumb_offset = t * 28.0;
    let sliding_thumb = container(
        Space::new().width(26.0).height(24.0),
    )
    .width(26.0)
    .height(24.0)
    .style(|_| container::Style {
        background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.14).into()),
        border: border::rounded(12.0),
        ..Default::default()
    });
    let thumb_layer = row![Space::new().width(thumb_offset), sliding_thumb];

    let yt = button(
        container(mini_icon(
            MiniIcon::YouTube,
            Color::from_rgba(1.0, 1.0, 1.0, if yt_active { 1.0 } else { 0.45 }),
            14.0,
        ))
        .center(24),
    )
    .width(26)
    .height(24)
    .padding(0)
    .on_press(Message::SwitchSource(HomeSource::YouTube))
    .style(move |_, status| source_icon_style(yt_active, status));

    let ya = button(
        container(mini_icon(
            MiniIcon::Yandex,
            Color::from_rgba(1.0, 1.0, 1.0, if ya_active { 1.0 } else { 0.45 }),
            14.0,
        ))
        .center(24),
    )
    .width(26)
    .height(24)
    .padding(0)
    .on_press(Message::SwitchSource(HomeSource::Yandex))
    .style(move |_, status| source_icon_style(ya_active, status));

    container(
        stack![
            thumb_layer,
            row![yt, ya].spacing(2).align_y(Alignment::Center),
        ]
        .width(54.0)
        .height(24.0),
    )
    .padding(2)
    .style(|_| container::Style {
        background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.05).into()),
        border: border::rounded(15.0)
            .width(1.0)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.08)),
        ..Default::default()
    })
    .into()
}

#[allow(clippy::too_many_arguments)]
fn card_row<'a>(
    section_idx: usize,
    data_generation: u64,
    section_hovered: bool,
    inset: f32,
    viewport: ShelfViewport,
    items: &'a [HomeItem],
    hovered_card: Option<HomeSlot>,
    hovered_card_artwork: Option<HomeSlot>,
    loading_card_id: Option<&'a str>,
    palette: DeckPalette,
    current_track_id: Option<&str>,
    queue_source: Option<&str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let strip = virtual_shelf(items.len(), CARD_SIZE, viewport, |index| {
        let item = &items[index];
        let slot = HomeSlot { generation: data_generation, section: section_idx, item: index };
        let is_hovered = hovered_card == Some(slot);
        let item_id = Some(item.id.as_str());
        let active = current_track_id == item_id || collection_card_matches_source(item, queue_source);
        let focus_key = format!("home-card:{section_idx}:{index}:{}", item.id);
        let card = media_card(
            item, CARD_SIZE, !crate::yandex_collection::is_yandex_item(item), &focus_key,
            is_hovered,
            hovered_card_artwork == Some(slot),
            active,
            is_playing,
            loading_card_id == Some(item.id.as_str()) || (active && is_loading),
            palette,
            anim_phase,
            pictures,
        );
        (ShelfSlot::Card(index, item.id.clone()), card.map(move |message| match message {
            Message::ContextMenuItem(_) => Message::ContextMenuSlot(slot),
            Message::HoverCard { entered, .. } => Message::HoverSlot { slot, part: HoverPart::Card, entered },
            Message::HoverCardArtwork { entered, .. } => Message::HoverSlot { slot, part: HoverPart::Artwork, entered },
            other => other,
        }))
    });
    let width = shelf_content_width(items.len(), CARD_SIZE);
    shelf_with_arrows(section_idx, section_hovered, inset, viewport, palette, shelf_body_height(false, items.len()),
        shelf_scroller(section_idx, strip, width, viewport.offset))
}

pub(crate) fn media_card<'a>(
    item: &HomeItem,
    size: f32,
    play_on_artwork: bool,
    focus_key: &str,
    hovered: bool,
    artwork_hovered: bool,
    active: bool,
    is_playing: bool,
    loading: bool,
    palette: DeckPalette,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let art_side = (size - 2.0 * CARD_PADDING).max(1.0);
    let is_artist = item.item_type.eq_ignore_ascii_case("artist");
    let play_action = play_on_artwork.then(|| card_play_action(item)).flatten();
    let can_play = play_action.is_some();
    let loading = loading && can_play;
    let radius = if is_artist { art_side / 2.0 } else { CARD_RADIUS };
    let art = artist_aware_artwork(
        item.id.as_str(),
        is_artist,
        art_side,
        true,
        radius,
        palette,
        pictures,
    );

    let shade = if artwork_hovered || active || loading { 0.5 } else if hovered { 0.2 } else { 0.0 };
    let mut layers = stack![
        art,
        fade_surface(Color::BLACK, radius, shade, art_side, art_side),
    ].width(art_side).height(art_side);

    if item.is_pinned {
        let pin = container(mini_icon(MiniIcon::Pin, palette.accent, 14.0))
            .width(24)
            .height(24)
            .center(24)
            .style(move |_| container::Style {
                background: Some(palette.popover().into()),
                border: border::rounded(12.0).width(1.0).color(palette.border),
                ..Default::default()
            });
        layers = layers.push(
            container(pin)
                .width(art_side)
                .height(art_side)
                .padding(8)
                .align_x(alignment::Horizontal::Right)
                .align_y(alignment::Vertical::Top),
        );
    }

    let card_action = Message::OpenItem(item.clone());

    if loading {
        let spinner = container(anim::spinner(24.0, palette.accent, anim_phase))
            .width(art_side)
            .height(art_side)
            .center(art_side);
        layers = layers.push(spinner);
    } else if active && is_playing && !artwork_hovered && !is_artist {
        layers = layers.push(
            container(anim::visualizer_bars(14.0, palette.accent)).center(art_side),
        );
    }
    if can_play {
        layers = layers.push(playback_icon(
            art_side, 24.0, palette.text_main, artwork_hovered && !loading, active && is_playing,
        ));
    }

    let art_action = play_action.unwrap_or_else(|| card_action.clone());
    let art_button = button(layers)
        .padding(0)
        .on_press_maybe((!loading).then(|| art_action.clone()))
        .style(|_, _| button::Style::default());
    let art_button = crate::focus_button::control_for(
        art_button.into(), iced::widget::Id::from(format!("{focus_key}:art")),
        art_action, palette.accent, !loading,
    );
    let visual = mouse_area(art_button)
        .on_enter(Message::HoverCardArtwork { id: item.id.clone(), entered: true })
        .on_exit(Message::HoverCardArtwork { id: item.id.clone(), entered: false })
        .on_right_press(Message::ContextMenuItem(item.clone()))
        .interaction(mouse::Interaction::Pointer);

    let title_label = Element::new(crate::ui::FittedLabel {
        value: std::borrow::Cow::Owned(item.title.clone()),
        size: 16.0,
        font: MEDIUM,
        color: Some(if active { palette.accent } else { palette.text_main }),
        width: iced::Length::Shrink,
        line_height: text::LineHeight::Relative(1.4),
    });
    let title = button(title_label)
        .padding(0)
        .on_press(card_action.clone())
        .style(move |_, status| card_caption_style(palette, status));
    let title = crate::focus_button::control_for(
        title.into(), iced::widget::Id::from(format!("{focus_key}:title")),
        card_action.clone(), palette.accent, true,
    );
    let subtitle = container(card_subtitle(item, palette, art_side))
        .width(art_side)
        .height(CARD_SUBTITLE_HEIGHT)
        .clip(true);
    let artists = item.artist_display();
    let subtitle: Element<'_, Message> = if artists.trim().is_empty() {
        subtitle.into()
    } else {
        crate::ui::tip(palette, subtitle, artists)
    };
    let caption = column![
        crate::ui::overflow_tip(palette, title, item.title.clone(), MEDIUM, 16.0),
        subtitle,
    ]
        .spacing(2)
        .width(art_side)
        .clip(true);

    let body = container(column![visual, caption].spacing(8).width(art_side))
        .padding(CARD_PADDING).width(size);
    let card = stack![
        fade_surface(palette.accent, CARD_RADIUS, if hovered { 0.19 } else if active { 0.21 } else { 0.0 }, size, card_height(size)),
        body,
    ].width(size);

    mouse_area(button(card).on_press(card_action).padding(0).style(|_, _| button::Style::default()))
        .on_enter(Message::HoverCard { id: item.id.clone(), entered: true })
        .on_exit(Message::HoverCard { id: item.id.clone(), entered: false })
        .on_right_press(Message::ContextMenuItem(item.clone()))
        .into()
}

pub(crate) fn card_can_play(item: &HomeItem) -> bool {
    if matches!(item.item_type.as_str(), "song" | "video") {
        !crate::yandex_collection::is_yandex_item(item) && !item.id.trim().is_empty()
    } else {
        collection_play_target(item).is_some()
    }
}

pub(crate) fn card_play_action(item: &HomeItem) -> Option<Message> {
    card_can_play(item).then(|| match item.item_type.as_str() {
        "song" | "video" => Message::PlayItem(item.clone()),
        _ => Message::PlayCard(item.clone()),
    })
}

pub(crate) fn collection_play_target(item: &HomeItem) -> Option<(&str, bool)> {
    if crate::yandex_collection::is_yandex_item(item) { return None; }
    let (id, playlist) = match item.item_type.as_str() {
        "album" | "single" | "ep" => (item.album_id.as_deref(), false),
        "playlist" => (item.playlist_id.as_deref(), true),
        _ => return None,
    };
    let id = id.map(str::trim).filter(|id| !id.is_empty()).unwrap_or_else(|| item.id.trim());
    (!id.is_empty()).then_some((id, playlist))
}

pub(crate) fn collection_card_matches_source(item: &HomeItem, source: Option<&str>) -> bool {
    let (Some(_), Some(source)) = (collection_play_target(item), source.filter(|id| !id.is_empty())) else {
        return false;
    };
    fn playlist_key(id: &str) -> Option<&str> {
        let alias = id.strip_prefix("VL").unwrap_or(id);
        (alias == "LM" || alias == "MLCT"
            || ["PL", "OLAK", "RD", "UU"].iter().any(|prefix| alias.starts_with(prefix)))
            .then_some(alias)
    }
    let source_playlist = playlist_key(source);
    [Some(item.id.as_str()), item.album_id.as_deref(), item.playlist_id.as_deref()]
        .into_iter().flatten().map(str::trim)
        .any(|id| id == source || source_playlist.is_some_and(|key| playlist_key(id) == Some(key)))
}

#[allow(clippy::too_many_arguments)]
fn song_grid<'a>(
    section_idx: usize,
    data_generation: u64,
    section_hovered: bool,
    inset: f32,
    viewport: ShelfViewport,
    items: &'a [HomeItem],
    hovered_song: Option<HomeSlot>,
    palette: DeckPalette,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let count = items.len().div_ceil(SONG_ROWS_PER_COL);
    let columns = virtual_shelf(count, SONG_COL_WIDTH, viewport, |index| {
        let start = index * SONG_ROWS_PER_COL;
        let chunk = &items[start..(start + SONG_ROWS_PER_COL).min(items.len())];
        let mut col = Column::new().spacing(2.0).width(SONG_COL_WIDTH);
        for (index, item) in chunk.iter().enumerate() {
            let slot = HomeSlot { generation: data_generation, section: section_idx, item: start + index };
            let active = current_track_id.is_some_and(|id| id == item.id);
            let hovered = hovered_song == Some(slot);
            col = col.push(song_row(
                item,
                slot,
                active,
                is_playing,
                is_loading,
                hovered,
                palette,
                anim_phase,
                pictures,
            ).map(move |message| match message {
                Message::ContextMenuItem(_) => Message::ContextMenuSlot(slot),
                other => other,
            }));
        }
        let ids = chunk.iter().map(|item| item.id.clone()).collect();
        (ShelfSlot::Songs(start, ids), col.into())
    });

    let width = shelf_content_width(count, SONG_COL_WIDTH);
    shelf_with_arrows(section_idx, section_hovered, inset, viewport, palette, shelf_body_height(true, items.len()),
        shelf_scroller(section_idx, columns, width, viewport.offset))
}

fn shelf_content_width(count: usize, item_width: f32) -> f32 {
    count as f32 * item_width + count.saturating_sub(1) as f32 * 16.0
}

pub(crate) fn shelf_window(count: usize, column_width: f32, viewport: ShelfViewport) -> std::ops::Range<usize> {
    let step = column_width + 16.0;
    let width = if viewport.width.is_finite() && viewport.width > 0.0 { viewport.width } else { step * 4.0 };
    let max_offset = (shelf_content_width(count, column_width) - width).max(0.0);
    let offset = viewport.offset.clamp(0.0, max_offset);
    let first = ((offset / step).floor() as usize).saturating_sub(2);
    let end = (((offset + width) / step).ceil() as usize).saturating_add(2);
    first.min(count)..end.min(count)
}

fn shelf_column_start(index: usize, count: usize, column_width: f32) -> f32 {
    if index == count { shelf_content_width(count, column_width) } else { index as f32 * (column_width + 16.0) }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ShelfSlot {
    Leading,
    Card(usize, String),
    Songs(usize, Vec<String>),
    Trailing,
}

pub(crate) fn virtual_shelf<'a, M: 'a>(
    count: usize,
    column_width: f32,
    viewport: ShelfViewport,
    mut build: impl FnMut(usize) -> (ShelfSlot, Element<'a, M>),
) -> Element<'a, M> {
    let visible = shelf_window(count, column_width, viewport);
    let mut children = Vec::with_capacity(visible.len() + 2);
    let mut keys = Vec::with_capacity(visible.len() + 2);
    let mut push = |key, element| {
        keys.push(key);
        children.push(element);
    };
    let column_start = |index| shelf_column_start(index, count, column_width);
    push(ShelfSlot::Leading, Space::new().width(column_start(visible.start)).into());
    let end = visible.end;
    for index in visible {
        let (key, card) = build(index);
        let spacing = if index + 1 == count { 0.0 } else { 16.0 };
        let slot = container(card).width(column_width + spacing)
            .padding(iced::Padding { right: spacing, ..Default::default() });
        push(key, slot.into());
    }
    push(ShelfSlot::Trailing, Space::new().width(column_start(count) - column_start(end)).into());
    crate::keyed::row(keys, Row::from_vec(children).padding(shelf_strip_padding()))
}

fn shelf_scroller<'a>(section: usize, content: impl Into<Element<'a, Message>>, content_width: f32, scroll_offset: f32) -> Element<'a, Message> {
    let content = crate::wheel_scroll::horizontal(scrollable(content)
        .id(shelf_id(section))
        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
        .width(FillLen)
        .on_scroll(move |viewport| Message::ShelfScrolled { section, viewport: ShelfViewport::from_iced(viewport) }));
    Element::new(ShelfDrag {
        content,
        expected: Some((content_width, scroll_offset)),
        manual: Some(Box::new(move || Message::StopShelfGlide(section))),
        on_drag: Box::new(move |offset| Message::DragShelf { section, offset }),
        on_viewport: Box::new(move |viewport| Message::ShelfScrolled { section, viewport }),
        on_hover: None,
    })
}

fn shelf_with_arrows<'a>(
    section: usize,
    hovered: bool,
    inset: f32,
    viewport: ShelfViewport,
    palette: DeckPalette,
    body_height: f32,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    let arrow = |left: bool, available: bool| -> Element<'a, Message> {
        if !available {
            return Space::new().width(ARROW_BOX).into();
        }
        let delta = if left { -viewport.arrow_step() } else { viewport.arrow_step() };
        shelf_arrow(palette, left, hovered, false, Message::ScrollShelf { section, delta, viewport })
    };
    let controls = row![
        arrow(true, viewport.can_scroll_left()),
        Space::new().width(FillLen),
        arrow(false, viewport.can_scroll_right()),
    ].width(FillLen);
    let layered = stack![
        container(content).width(FillLen).padding([0.0, inset]),
        container(controls).width(FillLen).padding(iced::Padding::default()
            .top((82.0 - ARROW_BOX * 0.5).min((body_height - ARROW_BOX).max(0.0)))),
    ].width(FillLen);
    mouse_area(layered)
        .on_enter(Message::HoverSection { section, entered: true })
        .on_exit(Message::HoverSection { section, entered: false })
        .into()
}

pub(crate) fn shelf_glide_alpha(dt: f32) -> f32 {
    1.0 - (-dt / 0.055).exp()
}

pub(crate) fn shelf_arrow<'a, M: Clone + 'a>(
    palette: DeckPalette, left: bool, visible: bool, artist: bool, message: M,
) -> Element<'a, M> {
    button(canvas::Canvas::new(arrow::Arrow { palette, left, visible, artist })
        .width(ARROW_BOX).height(ARROW_BOX))
        .padding(0)
        .style(|_, _| button::Style::default())
        .on_press_maybe(visible.then_some(message))
        .into()
}

pub(crate) fn draggable_carousel<'a, M: 'a>(
    content: Element<'a, M>,
    on_drag: impl Fn(f32) -> M + 'a,
    on_viewport: impl Fn(ShelfViewport) -> M + 'a,
    on_hover: Option<Box<dyn Fn(bool) -> M + 'a>>,
) -> Element<'a, M> {
    Element::new(ShelfDrag {
        content: crate::wheel_scroll::horizontal(content),
        expected: None,
        manual: None,
        on_drag: Box::new(on_drag),
        on_viewport: Box::new(on_viewport),
        on_hover,
    })
}

#[derive(Default)]
struct ShelfGesture {
    start: Option<f32>,
    origin: f32,
    dragging: bool,
    #[cfg(windows)]
    watch_capture: bool,
    measured_width: Option<(f32, f32)>,
    actual: Option<ShelfViewport>,
    hovered: Option<bool>,
    initialized_scroll: bool,
}

impl ShelfGesture {
    fn press(&mut self, x: f32, offset: f32) {
        self.start = Some(x);
        self.origin = offset;
        self.dragging = false;
    }

    fn move_to(&mut self, x: f32) -> Option<f32> {
        let start = self.start?;
        if !self.dragging && (x - start).abs() <= 5.0 { return None; }
        self.dragging = true;
        self.projected_offset(x)
    }

    fn projected_offset(&self, x: f32) -> Option<f32> {
        self.start.map(|start| self.origin + (start - x) * 1.5)
    }

    fn release(&mut self) -> bool {
        self.start = None;
        std::mem::take(&mut self.dragging)
    }

    fn leave_window(&mut self) -> bool {
        if self.start.is_none() { return false; }
        self.dragging = true;
        true
    }
}

struct ShelfDrag<'a, M> {
    content: Element<'a, M>,
    expected: Option<(f32, f32)>,
    manual: Option<Box<dyn Fn() -> M + 'a>>,
    on_drag: Box<dyn Fn(f32) -> M + 'a>,
    on_viewport: Box<dyn Fn(ShelfViewport) -> M + 'a>,
    on_hover: Option<Box<dyn Fn(bool) -> M + 'a>>,
}

#[derive(Default)]
struct MeasureShelf {
    viewport: Option<ShelfViewport>,
    restore: Option<f32>,
}

impl Operation for MeasureShelf {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if self.viewport.is_none() { operate(self); }
    }

    fn scrollable(
        &mut self, _: Option<&iced::widget::Id>, bounds: Rectangle,
        content: Rectangle, translation: iced::Vector,
        state: &mut dyn iced::advanced::widget::operation::scrollable::Scrollable,
    ) {
        if self.viewport.is_none() {
            let max_offset = (content.width - bounds.width).max(0.0);
            let offset = self.restore.map_or(translation.x, |offset| {
                let offset = offset.clamp(0.0, max_offset);
                state.scroll_to(iced::advanced::widget::operation::scrollable::AbsoluteOffset {
                    x: Some(offset), y: None,
                });
                offset
            });
            self.viewport = Some(ShelfViewport {
                offset,
                width: bounds.width,
                max_offset,
            });
        }
    }
}

impl<M> Widget<M, Theme, Renderer> for ShelfDrag<'_, M> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<ShelfGesture>() }
    fn state(&self) -> tree::State { tree::State::new(ShelfGesture::default()) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.content)); }
    fn size(&self) -> Size<iced::Length> { self.content.as_widget().size() }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<ShelfGesture>();
        let child = self.content.as_widget_mut();
        let child_tree = &mut tree.children[0];
        let node = child.layout(child_tree, renderer, limits);
        if !std::mem::replace(&mut state.initialized_scroll, true) {
            if let Some((_, offset)) = self.expected.filter(|&(_, offset)| offset > 0.0) {
                let mut measure = MeasureShelf { restore: Some(offset), ..MeasureShelf::default() };
                child.operate(child_tree, Layout::new(&node), renderer, &mut measure);
            }
        }
        node
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle)
    {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: iced::Vector) -> Option<overlay::Element<'b, M, Theme, Renderer>>
    {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction
    {
        let state = tree.state.downcast_ref::<ShelfGesture>();
        if state.dragging || (self.expected.is_none() && state.start.is_some()) {
            return mouse::Interaction::Grabbing;
        }
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn update(&mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, mut cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle)
    {
        let state = tree.state.downcast_mut::<ShelfGesture>();
        let bounds = layout.bounds();
        if let Some(on_hover) = &self.on_hover {
            let cursor = cursor.land();
            let hovered = cursor.is_over(bounds) && cursor.is_over(*viewport)
                && !matches!(event, iced::Event::Mouse(mouse::Event::CursorLeft)
                    | iced::Event::Window(iced::window::Event::Unfocused));
            if state.hovered != Some(hovered) {
                state.hovered = Some(hovered);
                shell.publish(on_hover(hovered));
            }
        }
        let current = self.expected.map(|(content_width, offset)| ShelfViewport {
            offset,
            width: bounds.width,
            max_offset: (content_width - bounds.width).max(0.0),
        }).or(state.actual).unwrap_or_default();
        let mut cancel_button = false;
        let mut capture = false;
        #[cfg(windows)]
        if state.dragging && state.watch_capture
            && matches!(event, iced::Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorEntered)
                | iced::Event::Window(iced::window::Event::RedrawRequested(_)))
            && !crate::windows::pan_window_has_capture()
        {
            cancel_button = state.release();
        }
        match event {
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if current.max_offset > 0.0 && cursor.is_over(*viewport) =>
            {
                if let Some(position) = cursor.position_over(bounds) {
                    state.press(position.x, current.offset);
                    #[cfg(windows)]
                    { state.watch_capture = crate::windows::pan_window_has_capture(); }
                }
            }
            iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some(offset) = state.move_to(position.x) {
                    shell.publish((self.on_drag)(offset.clamp(0.0, current.max_offset)));
                    capture = true;
                    cursor = mouse::Cursor::Unavailable;
                } else if self.expected.is_none() {
                    if let Some(offset) = state.projected_offset(position.x) {
                        shell.publish((self.on_drag)(offset.clamp(0.0, current.max_offset)));
                    }
                }
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.release() {
                    capture = true;
                    cursor = mouse::Cursor::Unavailable;
                }
            }
            iced::Event::Mouse(mouse::Event::CursorLeft) => {
                cancel_button = state.leave_window();
            }
            iced::Event::Window(iced::window::Event::Unfocused) => {
                cancel_button = state.start.is_some();
                state.release();
            }
            iced::Event::Window(iced::window::Event::RedrawRequested(_)) => {
                if let Some((content_width, _)) = self.expected {
                    let dimensions = (bounds.width, content_width);
                    if state.measured_width != Some(dimensions) {
                        state.measured_width = Some(dimensions);
                        shell.publish((self.on_viewport)(ShelfViewport {
                            offset: current.offset.min(current.max_offset), ..current
                        }));
                    }
                } else {
                    let mut measure = MeasureShelf::default();
                    self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, &mut measure);
                    if let Some(actual) = measure.viewport {
                        if state.actual != Some(actual) {
                            state.actual = Some(actual);
                            shell.publish((self.on_viewport)(actual));
                        }
                    }
                }
            }
            _ => {}
        }
        let release = iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        if cancel_button {
            self.content.as_widget_mut().update(&mut tree.children[0], &release, layout,
                mouse::Cursor::Unavailable, renderer, clipboard, shell, viewport);
        }
        let already_handled = shell.is_event_captured();
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        if !already_handled && shell.is_event_captured()
            && matches!(event, iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)
                | mouse::Event::WheelScrolled { .. })) {
            if let Some(stop) = &self.manual { shell.publish(stop()); }
        }
        if capture { shell.capture_event(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::text::{self as text_layout, Paragraph as _};

    #[test]
    fn shelf_grab_survives_leaving_the_window_and_suppresses_the_release_click() {
        let mut gesture = ShelfGesture::default();
        assert!(!gesture.leave_window());
        gesture.press(70.0, 100.0);
        assert_eq!(gesture.move_to(67.0), None);
        assert!(gesture.leave_window());
        assert_eq!(gesture.move_to(-30.0), Some(250.0));
        assert_eq!(gesture.move_to(110.0), Some(40.0));
        assert!(gesture.release());
        assert_eq!(gesture.move_to(120.0), None);

        gesture.press(110.0, 40.0);
        assert!(!gesture.release());
    }

    #[test]
    fn caption_wraps_measured_artist_links_and_preserves_credit_positions() {
        let item = HomeItem {
            id: "fixture".into(), item_type: "album".into(), display_type: None, title: "Fixture".into(),
            artists: vec![Some("WWWWWWWWWWW".into()), None, Some("Second Artist".into()), Some("Guest".into())],
            artist_ids: vec![Some("first".into()), Some("missing-name".into()), Some("second".into())],
            thumb_url: None, album_id: None, playlist_id: None, year: None, description: None,
            is_pinned: false, duration: None, views: None, source: None,
        };
        let mut spans = artist_spans(&item);
        assert_eq!(spans.iter().map(|span| span.link.as_deref()).collect::<Vec<_>>(),
            vec![Some("first"), None, Some("second"), None, None]);
        spans.truncate(3);

        type Paragraph = <Renderer as text_layout::Renderer>::Paragraph;
        let width = crate::ui::fitted_label("WWWWWWWWWWW, ", Font::DEFAULT, 12.0, f32::INFINITY,
            text::LineHeight::Absolute(iced::Pixels(SUBTITLE_LINE_HEIGHT))).min_width() + 4.0;
        let paragraph = Paragraph::with_spans(text_layout::Text {
            content: spans.as_slice(),
            bounds: Size::new(width, CARD_SUBTITLE_HEIGHT),
            size: iced::Pixels(12.0),
            line_height: text::LineHeight::Absolute(iced::Pixels(SUBTITLE_LINE_HEIGHT)),
            font: Font::DEFAULT,
            align_x: text_layout::Alignment::Left,
            align_y: alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
            wrapping: text::Wrapping::WordOrGlyph,
        });
        let first = paragraph.span_bounds(0);
        let second = paragraph.span_bounds(2);
        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1);
        assert!(second[0].y > first[0].y);
        assert_eq!(paragraph.hit_span(second[0].center()), Some(2));
    }

    #[test]
    fn shockstars_caption_keeps_both_link_targets_and_updates_cached_metadata() {
        let mut item = HomeItem {
            id: "fixture-shockstars".into(), item_type: "album".into(), display_type: Some("Альбом".into()),
            title: "SHOCKSTARS".into(), artists: vec![Some("CRAIG SCISSORHANDS".into()), None, Some("REJECTEDREYNA".into())],
            artist_ids: vec![Some("craig".into()), Some("missing-name".into()), Some("rejected".into())],
            thumb_url: None, album_id: None, playlist_id: None, year: Some("2004".into()), description: None,
            is_pinned: false, duration: None, views: None, source: None,
        };
        let links = |spans: &[CaptionSpan<'_>]| spans.iter().filter_map(|span| span.link.clone()).collect::<Vec<_>>();
        let spans = cached_credits(&item, Some(CARD_ART));
        assert!(credits_fit(&spans, CARD_ART, CARD_SUBTITLE_HEIGHT));
        assert_eq!(links(&spans), ["craig", "rejected"]);

        item.artists[0] = Some("Очень длинное имя исполнителя ".repeat(4));
        item.artists.push(Some("Еще один артист".into()));
        item.artist_ids[2] = Some("changed".into());
        for card in [true, false] {
            let spans = cached_credits(&item, card.then_some(CARD_ART));
            let (width, height) = if card { (CARD_ART, CARD_SUBTITLE_HEIGHT) }
                else { (SONG_COL_WIDTH - SONG_COVER_SIZE - 26.0, SUBTITLE_LINE_HEIGHT) };
            assert!(credits_fit(&spans, width, height));
            assert_eq!(links(&spans), ["craig", "changed"]);
            assert!(spans.iter().any(|span| span.text.ends_with('…')));
        }
    }

    #[test]
    fn leaving_the_previous_card_does_not_clear_new_hover_after_scroll() {
        let mut current = None;
        set_card_hover(&mut current, "previous".into(), true);
        set_card_hover(&mut current, "next".into(), true);
        set_card_hover(&mut current, "previous".into(), false);
        assert_eq!(current.as_deref(), Some("next"));
        set_card_hover(&mut current, "next".into(), false);
        assert!(current.is_none());
    }

    #[test]
    fn shelf_drag_keeps_small_clicks_and_matches_distance_from_press() {
        let mut gesture = ShelfGesture::default();
        gesture.press(100.0, 40.0);
        assert_eq!(gesture.move_to(105.0), None);
        assert!(!gesture.release());

        gesture.press(100.0, 40.0);
        assert_eq!(gesture.move_to(90.0), Some(55.0));
        assert_eq!(gesture.move_to(98.0), Some(43.0));
        assert!(gesture.release());
        assert_eq!(gesture.move_to(20.0), None);
    }

    #[test]
    fn drag_carousel_reports_an_iced_programmatic_scroll() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT, iced::Pixels(14.0), Some("tiny-skia"),
        )).unwrap();
        let id = iced::widget::Id::new("artist-carousel-measure-test");
        let content = scrollable(Space::new().width(700).height(160))
            .id(id.clone())
            .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
            .width(240);
        let mut carousel = draggable_carousel(content.into(), |offset| ShelfViewport {
            offset, ..Default::default()
        }, |viewport| viewport, None);
        let mut tree = Tree::new(&carousel);
        let limits = layout::Limits::new(Size::ZERO, Size::new(240.0, 160.0));
        let node = carousel.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        let mut scroll_to = iced::advanced::widget::operation::scrollable::scroll_to(
            id, iced::advanced::widget::operation::scrollable::AbsoluteOffset {
                x: Some(180.0), y: None,
            },
        );
        carousel.as_widget_mut().operate(&mut tree, layout, &renderer, &mut scroll_to);

        let mut messages = Vec::new();
        carousel.as_widget_mut().update(
            &mut tree, &iced::Event::Window(iced::window::Event::RedrawRequested(Instant::now())),
            layout, mouse::Cursor::Unavailable, &renderer, &mut iced::advanced::clipboard::Null,
            &mut Shell::new(&mut messages), &layout.bounds(),
        );
        assert_eq!(messages, [ShelfViewport { offset: 180.0, width: 240.0, max_offset: 460.0 }]);
    }

    #[test]
    fn remount_restores_shelf_scroll_during_the_first_layout_and_clamps_to_new_width() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT, iced::Pixels(14.0), Some("tiny-skia"),
        )).unwrap();
        for (width, visible_offset) in [(240.0, 238.0), (600.0, 100.0)] {
            let mut shelf = shelf_scroller(1, Space::new().width(700).height(160), 700.0, 237.5);
            let mut tree = Tree::new(&shelf);
            let limits = layout::Limits::new(Size::ZERO, Size::new(width, 160.0));
            let node = shelf.as_widget_mut().layout(&mut tree, &renderer, &limits);
            let mut measure = MeasureShelf::default();
            shelf.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut measure);
            assert_eq!(measure.viewport.unwrap().offset, visible_offset);
        }
    }

    #[test]
    fn shelf_arrows_stop_near_edges_and_use_eighty_percent_of_the_viewport() {
        let mut viewport = ShelfViewport { offset: 0.0, width: 900.0, max_offset: 180.0 };
        assert!(!viewport.can_scroll_left());
        assert!(viewport.can_scroll_right());
        assert_eq!(viewport.arrow_step(), 720.0);
        viewport.offset = 170.0;
        assert!(viewport.can_scroll_left());
        assert!(!viewport.can_scroll_right());
        assert_eq!(shelf_content_width(3, CARD_SIZE), 527.0);
    }

    #[test]
    fn virtual_shelf_keeps_column_positions_and_full_extent() {
        for width in [CARD_SIZE, SONG_COL_WIDTH] {
            let count = 40;
            let step = width + 16.0;
            let viewport = ShelfViewport { offset: 10.0 * step, width: 3.0 * step, max_offset: f32::MAX };
            assert_eq!(shelf_window(count, width, viewport), 8..15);
            for offset in [0.0, viewport.offset, f32::MAX] {
                let columns = shelf_window(count, width, ShelfViewport { offset, ..viewport });
                let start = shelf_column_start(columns.start, count, width);
                let end = shelf_column_start(columns.end, count, width);
                let final_width = shelf_content_width(count, width);
                let slots: f32 = columns.map(|index| if index + 1 == count { width } else { step }).sum();
                assert_eq!(start + slots + (final_width - end), final_width);
            }
        }
        assert_eq!(shelf_window(2, CARD_SIZE, ShelfViewport::default()), 0..2);
        assert_eq!(shelf_window(0, CARD_SIZE, ShelfViewport::default()), 0..0);
    }

    #[test]
    fn artwork_ranges_follow_both_viewport_axes_and_include_adjacent_columns() {
        let card = ShelfViewport { offset: 181.0 * 20.0, width: 540.0, max_offset: 8000.0 };
        assert_eq!(visible_artwork_range(50, false, card), 19..24);
        let songs = ShelfViewport { offset: 296.0 * 8.0, width: 592.0, max_offset: 8000.0 };
        assert_eq!(visible_artwork_range(30, true, songs), 21..30);

        let shelf = Rectangle { x: 0.0, y: 680.0, width: 800.0, height: 150.0 };
        let viewport = Rectangle { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        assert!(!shelf_near_viewport(shelf, viewport));
        assert!(shelf_near_viewport(shelf, Rectangle { y: 20.0, ..viewport }));
        assert!(shelf_near_viewport(shelf, Rectangle { y: 700.0, ..viewport }));
        assert!(!shelf_near_viewport(shelf, Rectangle { y: 920.0, ..viewport }));
    }

    #[test]
    fn hover_tracks_a_slot_even_when_two_shelves_use_the_same_id() {
        let item = HomeItem {
            id: "fixture".into(), item_type: "album".into(), display_type: None, title: "Fixture".into(),
            artists: vec![], artist_ids: vec![], thumb_url: None, album_id: None, playlist_id: None,
            year: None, description: None, is_pinned: false, duration: None, views: None, source: None,
        };
        let shelf = crate::catalog::HomeSection {
            title: "Shelf".into(), category: "album".into(), home_role: None,
            items: vec![item], feedback: HashMap::new(),
        };
        let mut state = HomeState::default();
        state.page.sections = vec![shelf.clone(), shelf];
        let first = state.indexed_hover_slot(0, false).unwrap();
        let second = state.indexed_hover_slot(1, false).unwrap();
        assert_ne!(first, second);
        assert_eq!(state.menu_card(first).unwrap().0.id, state.menu_card(second).unwrap().0.id);
        state.set_hover_slot(first, HoverPart::Artwork, true);
        state.set_hover_slot(second, HoverPart::Artwork, true);
        state.set_hover_slot(first, HoverPart::Artwork, false);
        assert_eq!(state.hovered_card_artwork, Some(second));
        state.retain_mounted_hover(0..1);
        assert_eq!(state.hovered_card_artwork, None);
        state.data_generation += 1;
        state.set_hover_slot(first, HoverPart::Artwork, true);
        assert_eq!(state.hovered_card_artwork, None);
    }

    #[test]
    fn artwork_retry_keeps_the_earliest_deadline_for_the_current_route() {
        let mut state = HomeState::default();
        let now = Instant::now();
        let later = now + std::time::Duration::from_secs(2);
        assert!(state.arm_artwork_retry(1, later));
        assert!(state.arm_artwork_retry(1, now));
        assert!(!state.arm_artwork_retry(1, later));
        assert!(!state.take_artwork_retry(1, later));
        assert!(state.arm_artwork_retry(2, later));
        assert!(!state.take_artwork_retry(1, now));
        assert!(state.take_artwork_retry(2, later));
        assert!(!state.take_artwork_retry(2, later));
    }

    #[test]
    fn home_shelf_titles_route_to_their_own_pages() {
        assert!(matches!(section_destination("From your library"), Some(HomeSectionDestination::Library)));
        assert!(matches!(section_destination("Новые релизы"), Some(HomeSectionDestination::NewReleases)));
        assert!(section_destination("Listen again").is_none());
    }
}

/// Строка трека в 3-строчной сетке: без кнопок лайка и длительности, с Play на hover и анимацией на активном.
#[allow(clippy::too_many_arguments)]
fn song_row<'a>(
    item: &'a HomeItem,
    slot: HomeSlot,
    active: bool,
    is_playing: bool,
    is_loading: bool,
    hovered: bool,
    palette: DeckPalette,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let base_art = artwork(
        item.id.as_str(),
        SONG_COVER_SIZE,
        false,
        SONG_COVER_RADIUS,
        palette,
        pictures,
    );

    let loading = active && is_loading;
    let shade = if active { 0.5 } else if hovered { 0.2 } else { 0.0 };
    let mut cover_layers = stack![
        base_art,
        fade_surface(Color::BLACK, SONG_COVER_RADIUS, shade, SONG_COVER_SIZE, SONG_COVER_SIZE),
    ];
    if loading {
        cover_layers = cover_layers.push(container(anim::spinner(24.0, palette.accent, anim_phase)).center(SONG_COVER_SIZE));
    } else if active && is_playing && !hovered {
        cover_layers = cover_layers.push(container(anim::visualizer_bars(14.0, palette.accent)).center(SONG_COVER_SIZE));
    }
    let cover = cover_layers.push(playback_icon(
        SONG_COVER_SIZE, 18.0, palette.text_main, hovered && !loading, active && is_playing,
    )).width(SONG_COVER_SIZE).height(SONG_COVER_SIZE);
    let cover = button(cover).padding(0)
        .on_press_maybe((!loading).then(|| Message::PlayItem(item.clone())))
        .style(|_, _| button::Style::default());

    let title_color = if active { palette.accent } else { palette.text_main };
    let artist = item.artist_display();
    let subtitle = subtitle_view(cached_credits(item, None), palette, SUBTITLE_LINE_HEIGHT);

    let subtitle = if artist.trim().is_empty() {
        subtitle
    } else {
        crate::ui::tip(palette, subtitle, artist)
    };
    let content = row![
        cover,
        column![
            crate::ui::overflow_tip(
                palette,
                Element::new(crate::ui::FittedLabel {
                    value: item.title.as_str().into(),
                    size: 14.0,
                    font: MEDIUM,
                    color: Some(title_color),
                    width: FillLen,
                    line_height: text::LineHeight::Relative(1.4),
                }),
                item.title.as_str(),
                MEDIUM,
                14.0,
            ),
            subtitle,
        ]
        .spacing(2)
        .width(FillLen)
        .clip(true),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .width(FillLen);

    let row_btn = button(container(content).height(FillLen).center_y(FillLen))
        .width(SONG_COL_WIDTH)
        .height(SONG_ROW_HEIGHT)
        .padding([0, 8])
        .on_press(Message::OpenItem(item.clone()))
        .style(|_, _| button::Style::default());
    let background = fade_surface(
        palette.accent, CARD_RADIUS, if hovered { 0.19 } else if active { 0.21 } else { 0.0 },
        SONG_COL_WIDTH, SONG_ROW_HEIGHT,
    );

    mouse_area(stack![background, row_btn])
        .on_enter(Message::HoverSlot { slot, part: HoverPart::Song, entered: true })
        .on_exit(Message::HoverSlot { slot, part: HoverPart::Song, entered: false })
        .on_right_press(Message::ContextMenuItem(item.clone()))
        .into()
}

fn media_card_skeleton<'a>(phase: f32, palette: DeckPalette) -> Element<'a, Message> {
    let card = column![
        anim::shimmer_box(CARD_ART, CARD_ART, CARD_RADIUS, phase, palette),
        column![
            container(anim::shimmer_box(CARD_ART * 0.78, 13.0, 3.0, phase + 0.04, palette))
                .height(CARD_TITLE_HEIGHT)
                .center_y(CARD_TITLE_HEIGHT),
            container(
                column![
                    anim::shimmer_box(CARD_ART * 0.62, 11.0, 3.0, phase + 0.08, palette),
                    anim::shimmer_box(CARD_ART * 0.44, 11.0, 3.0, phase + 0.12, palette),
                ]
                .spacing(4.0),
            )
            .width(CARD_ART)
            .height(CARD_SUBTITLE_HEIGHT)
            .clip(true),
        ]
        .spacing(2.0)
        .width(CARD_ART),
    ]
    .spacing(8.0)
    .width(CARD_ART);
    container(card).padding(CARD_PADDING).width(CARD_SIZE).into()
}

fn song_row_skeleton<'a>(phase: f32, palette: DeckPalette) -> Element<'a, Message> {
    container(
        row![
            anim::shimmer_box(SONG_COVER_SIZE, SONG_COVER_SIZE, SONG_COVER_RADIUS, phase, palette),
            column![
                anim::shimmer_box(168.0, 12.0, 3.0, phase + 0.05, palette),
                anim::shimmer_box(112.0, 10.0, 3.0, phase + 0.10, palette),
            ]
            .spacing(5.0)
            .width(FillLen),
        ]
        .spacing(10.0)
        .align_y(Alignment::Center)
        .width(FillLen),
    )
    .width(SONG_COL_WIDTH)
    .height(SONG_ROW_HEIGHT)
    .padding([0, 8])
    .center_y(SONG_ROW_HEIGHT)
    .into()
}

fn home_skeleton<'a>(palette: DeckPalette, phase: f32) -> Element<'a, Message> {
    let strip_pad = shelf_strip_padding();
    let mut cards = Row::new().spacing(16.0).padding(strip_pad);
    for i in 0..6 {
        cards = cards.push(media_card_skeleton(phase + i as f32 * 0.06, palette));
    }

    let first_shelf = column![
        shelf_heading(container(anim::shimmer_box(196.0, 18.2, 5.0, phase, palette))
            .height(35.0)
            .center_y(35.0)),
        crate::wheel_scroll::horizontal(scrollable(cards)
            .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
            .width(FillLen)),
    ]
    .spacing(8.0);

    let mut cols = Row::new().spacing(16.0).padding(strip_pad);
    for c in 0..4 {
        let mut rows = Column::new().spacing(2.0).width(SONG_COL_WIDTH);
        for r in 0..SONG_ROWS_PER_COL {
            rows = rows.push(song_row_skeleton(
                phase + (c * 3 + r) as f32 * 0.04,
                palette,
            ));
        }
        cols = cols.push(rows);
    }

    let second_shelf = column![
        shelf_heading(container(anim::shimmer_box(120.0, 15.6, 5.0, phase + 0.08, palette))
            .height(30.0)
            .center_y(30.0)),
        crate::wheel_scroll::horizontal(scrollable(cols)
            .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
            .width(FillLen)),
    ]
    .spacing(8.0);

    column![first_shelf, second_shelf]
        .spacing(24.0)
        .into()
}

fn error_state<'a>(error: &'a str, palette: DeckPalette, lang: Language) -> Element<'a, Message> {
    container(
        column![
            text(tr(lang, "home.error")).size(18).font(STRONG).color(palette.text_main),
            text(error).size(13).color(palette.danger),
            retry_button(palette, lang),
        ]
        .spacing(12)
        .align_x(Alignment::Center),
    )
    .center(FillLen)
    .padding(24)
    .into()
}

fn empty_state<'a>(palette: DeckPalette, lang: Language) -> Element<'a, Message> {
    container(
        column![
            mini_icon(MiniIcon::Note, palette.text_dim, 32.0),
            text(tr(lang, "home.empty")).size(15).color(palette.text_sub),
            retry_button(palette, lang),
        ]
        .spacing(12)
        .align_x(Alignment::Center),
    )
    .center(FillLen)
    .padding(24)
    .into()
}

fn retry_button(palette: DeckPalette, lang: Language) -> Element<'static, Message> {
    button(text(tr(lang, "action.retry")).size(13).font(MEDIUM))
        .padding([8, 18])
        .on_press(Message::Retry)
        .style(move |_, status| primary_button_style(palette, status))
        .into()
}

fn artist_aware_artwork<'a>(
    id: &str,
    is_artist: bool,
    size: f32,
    use_cover: bool,
    radius: f32,
    palette: DeckPalette,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let pic = if is_artist {
        let key = format!("artist-circle:{id}");
        pictures(&key).or_else(|| pictures(id))
    } else {
        pictures(id)
    };
    artwork_from_pic(id, pic, size, use_cover, radius, palette)
}

fn artwork<'a>(
    id: &str,
    size: f32,
    use_cover: bool,
    radius: f32,
    palette: DeckPalette,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    artwork_from_pic(id, pictures(id), size, use_cover, radius, palette)
}

fn artwork_from_pic<'a>(
    id: &str,
    pic: Option<&'a Picture>,
    size: f32,
    use_cover: bool,
    radius: f32,
    palette: DeckPalette,
) -> Element<'a, Message> {
    let placeholder = pic.is_none().then(|| {
        container(mini_icon(MiniIcon::Note, palette.text_dim, (size * 0.34).clamp(14.0, 44.0)))
            .width(size)
            .height(size)
            .center(size)
            .into()
    });
    let body = Element::new(artwork_fade::ArtworkFade {
        id: {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut key = DefaultHasher::new();
            id.hash(&mut key);
            key.finish()
        },
        handle: pic.map(|pic| if use_cover { &pic.cover } else { &pic.thumbnail }),
        placeholder,
        side: size,
        radius,
        motion: crate::animations_enabled(),
    });

    container(body)
        .width(size)
        .height(size)
        .clip(true)
        .style(move |_| container::Style {
            background: Some(with_alpha(palette.raised, 0.72).into()),
            border: border::rounded(radius),
            ..Default::default()
        })
        .into()
}

type CaptionSpan<'a> = text::Span<'a, String, Font>;

fn artist_spans(item: &HomeItem) -> Vec<CaptionSpan<'static>> {
    let mut spans = Vec::new();
    let read_only = crate::yandex_collection::is_yandex_item(item);
    for (index, artist) in item.artists.iter().enumerate() {
        let Some(name) = artist.as_deref().map(str::trim).filter(|name| !name.is_empty()) else { continue };
        if !spans.is_empty() {
            spans.push(CaptionSpan::new(", "));
        }
        let id = item.artist_ids.get(index).and_then(Option::as_deref)
            .map(str::trim).filter(|id| !read_only && !id.is_empty() && !crate::yandex_collection::is_yandex_id(id));
        spans.push(match id {
            Some(id) => CaptionSpan::new(name.replace(char::is_whitespace, "\u{a0}")).link(id.to_owned()),
            None => CaptionSpan::new(name.replace(char::is_whitespace, "\u{a0}")),
        });
    }
    spans
}

fn subtitle_view<'a>(spans: Vec<CaptionSpan<'a>>, palette: DeckPalette, height: f32) -> Element<'a, Message> {
    container(iced::widget::rich_text(spans)
        .size(12)
        .line_height(iced::Pixels(SUBTITLE_LINE_HEIGHT))
        .color(palette.text_sub)
        .width(FillLen)
        .height(height)
        .wrapping(text::Wrapping::WordOrGlyph)
        .on_link_click(|id| Message::OpenArtist { id }))
        .width(FillLen)
        .height(height)
        .clip(true)
        .into()
}

fn credits_fit(spans: &[CaptionSpan<'_>], width: f32, height: f32) -> bool {
    use iced::advanced::text::{self as text_layout, Paragraph as _};
    type Paragraph = <Renderer as text_layout::Renderer>::Paragraph;
    let paragraph = Paragraph::with_spans(text_layout::Text {
        content: spans,
        bounds: Size::new(width, f32::INFINITY),
        size: iced::Pixels(12.0),
        line_height: text::LineHeight::Absolute(iced::Pixels(SUBTITLE_LINE_HEIGHT)),
        font: Font::DEFAULT,
        align_x: text_layout::Alignment::Left,
        align_y: alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::WordOrGlyph,
    });
    paragraph.min_height() <= height + 0.5 && paragraph.min_width() <= width + 0.5
}

fn shortened_span(span: &CaptionSpan<'static>, width: f32, height: f32, more: bool) -> CaptionSpan<'static> {
    use unicode_segmentation::UnicodeSegmentation;

    if !more && credits_fit(std::slice::from_ref(span), width, height) {
        return span.clone();
    }
    let name: &str = span.text.as_ref();
    let indices: Vec<_> = name.grapheme_indices(true).map(|(index, _)| index)
        .chain(more.then_some(name.len())).collect();
    let candidate = |end: usize| {
        let mut candidate = span.clone();
        candidate.text = format!("{}…", name[..end].trim_end()).into();
        candidate
    };
    let mut best = candidate(0);
    let mut left = 0;
    let mut right = indices.len();
    while left < right {
        let middle = (left + right) / 2;
        let candidate = candidate(indices[middle]);
        if credits_fit(std::slice::from_ref(&candidate), width, height) {
            best = candidate;
            left = middle + 1;
        } else {
            right = middle;
        }
    }
    best
}

fn append_credit_section(spans: &mut Vec<CaptionSpan<'static>>, parts: impl IntoIterator<Item = CaptionSpan<'static>>) {
    if !spans.is_empty() { spans.push(CaptionSpan::new(" • ")); }
    spans.extend(parts);
}

fn fit_credits(item: &HomeItem, card: bool, width: f32) -> Vec<CaptionSpan<'static>> {
    let height = if card { CARD_SUBTITLE_HEIGHT } else { SUBTITLE_LINE_HEIGHT };
    let mut names = artist_spans(item);
    let kind = item.display_type.as_deref().map(str::trim).filter(|value| !value.is_empty());
    if card {
        let mut full: Vec<_> = kind.map(|kind| CaptionSpan::new(kind.to_owned())).into_iter().collect();
        if !names.is_empty() {
            append_credit_section(&mut full, names.iter().cloned());
        } else if let Some(description) = item.description.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
            let description = description.replace(['\n', '\r', '\t'], " ");
            append_credit_section(&mut full, [CaptionSpan::new(description.clone())]);
            names.push(CaptionSpan::new(description));
        }
        if let Some(year) = item.year.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
            let mut with_year = full.clone();
            append_credit_section(&mut with_year, [CaptionSpan::new(year.to_owned()).font(STRONG)]);
            if credits_fit(&with_year, width, height) { return with_year; }
        }
        if credits_fit(&full, width, height) { return full; }
        if names.is_empty() { names = full; }
    }
    if credits_fit(&names, width, height) { return names; }

    match names.as_slice() {
        [first, _, second, rest @ ..] if card => {
            vec![
                shortened_span(first, width, SUBTITLE_LINE_HEIGHT, false),
                CaptionSpan::new("\n"),
                shortened_span(second, width, SUBTITLE_LINE_HEIGHT, !rest.is_empty()),
            ]
        }
        [first, _, second, rest @ ..] => {
            let limit = (width - 10.0) / 2.0;
            vec![shortened_span(first, limit, height, false), CaptionSpan::new(", "), shortened_span(second, limit, height, !rest.is_empty())]
        }
        [first, ..] => vec![shortened_span(first, width, height, false)],
        [] => Vec::new(),
    }
}

struct CachedCredits {
    width: f32,
    artists: Vec<Option<String>>,
    ids: Vec<Option<String>>,
    display_type: Option<String>,
    description: Option<String>,
    year: Option<String>,
    read_only: bool,
    spans: Vec<CaptionSpan<'static>>,
}

fn cached_credits(item: &HomeItem, card_width: Option<f32>) -> Vec<CaptionSpan<'static>> {
    thread_local! {
        static CREDIT_CACHE: std::cell::RefCell<[HashMap<String, Vec<CachedCredits>>; 2]> = Default::default();
    }
    let card = card_width.is_some();
    let width = card_width.unwrap_or(SONG_COL_WIDTH - SONG_COVER_SIZE - 26.0);
    CREDIT_CACHE.with_borrow_mut(|cache| {
        let cache = &mut cache[usize::from(card)];
        let kind = card.then_some(item.display_type.as_ref()).flatten();
        let description = card.then_some(item.description.as_ref()).flatten();
        let year = card.then_some(item.year.as_ref()).flatten();
        let read_only = crate::yandex_collection::is_yandex_item(item);
        if let Some(cached) = cache.get(&item.id).and_then(|entries| entries.iter().find(|cached| {
            cached.width == width && cached.artists == item.artists && cached.ids == item.artist_ids
                && cached.display_type.as_ref() == kind && cached.description.as_ref() == description
                && cached.year.as_ref() == year && cached.read_only == read_only
        })) {
            return cached.spans.clone();
        }
        if cache.len() >= 2048 { cache.clear(); }
        let spans = fit_credits(item, card, width);
        let entries = cache.entry(item.id.clone()).or_default();
        if entries.len() == 4 { entries.remove(0); }
        entries.push(CachedCredits {
            width, artists: item.artists.clone(), ids: item.artist_ids.clone(),
            display_type: kind.cloned(), description: description.cloned(), year: year.cloned(), read_only,
            spans: spans.clone(),
        });
        spans
    })
}

fn card_subtitle<'a>(item: &HomeItem, palette: DeckPalette, width: f32) -> Element<'a, Message> {
    let mut spans = cached_credits(item, Some(width));
    if let Some(year) = spans.last_mut().filter(|span| span.font == Some(STRONG)) {
        year.color = Some(with_alpha(palette.text_sub, palette.text_sub.a * 0.4));
    }
    subtitle_view(spans, palette, CARD_SUBTITLE_HEIGHT)
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

fn primary_button_style(palette: DeckPalette, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => palette.accent_hover,
        button::Status::Pressed => with_alpha(palette.accent, 0.8),
        button::Status::Disabled => with_alpha(palette.text_main, 0.12),
        button::Status::Active => palette.accent,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: if status == button::Status::Disabled {
            palette.text_dim
        } else {
            palette.on_accent
        },
        border: border::rounded(5.0),
        ..Default::default()
    }
}

fn ghost_button_style(palette: DeckPalette, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Some(with_alpha(palette.accent, 0.18)),
        button::Status::Pressed => Some(with_alpha(palette.accent, 0.26)),
        button::Status::Active => Some(with_alpha(palette.text_main, 0.06)),
        button::Status::Disabled => Some(with_alpha(palette.text_main, 0.03)),
    };
    button::Style {
        background: bg.map(Background::Color),
        text_color: if status == button::Status::Disabled {
            palette.text_dim
        } else {
            palette.text_main
        },
        border: border::rounded(5.0).width(1).color(palette.border),
        ..Default::default()
    }
}

fn source_icon_style(active: bool, status: button::Status) -> button::Style {
    let bg = if active {
        None
    } else {
        match status {
            button::Status::Hovered => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.06)),
            button::Status::Pressed => Some(Color::from_rgba(1.0, 1.0, 1.0, 0.10)),
            _ => None,
        }
    };
    button::Style {
        background: bg.map(Background::Color),
        text_color: if active {
            Color::WHITE
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.45)
        },
        border: border::rounded(12.0),
        ..Default::default()
    }
}

fn card_caption_style(palette: DeckPalette, _status: button::Status) -> button::Style {
    button::Style {
        background: None,
        text_color: palette.text_main,
        ..Default::default()
    }
}

fn deck_scroll_style(
    theme: &Theme,
    status: scrollable::Status,
    _palette: DeckPalette,
) -> scrollable::Style {
    let mut style = scrollable::default(theme, status);
    let scroller_color = match status {
        scrollable::Status::Hovered { .. } | scrollable::Status::Dragged { .. } => {
            Color::from_rgba(1.0, 1.0, 1.0, 0.28)
        }
        _ => Color::from_rgba(1.0, 1.0, 1.0, 0.11),
    };
    let rail = scrollable::Rail {
        background: None,
        border: border::rounded(3.0),
        scroller: scrollable::Scroller {
            background: Background::Color(scroller_color),
            border: border::rounded(3.0),
        },
    };
    style.vertical_rail = rail;
    style.horizontal_rail = rail;
    style
}

// --- Локальные векторные иконки (без привязки к crate::Message) ---

fn hover_motion_step(state: &mut Option<anim::Motion>, event: &canvas::Event, target: f32) -> Option<canvas::Action<Message>> {
    let canvas::Event::Window(iced::window::Event::RedrawRequested(now)) = event else { return None; };
    static MOTION_ENABLED: OnceLock<bool> = OnceLock::new();
    let duration = if *MOTION_ENABLED.get_or_init(crate::animations_enabled) { 0.3 } else { 0.0 };
    state.get_or_insert_with(|| anim::Motion::at(target))
        .step(*now, target, duration)
        .then(canvas::Action::request_redraw)
}

struct FadeSurface {
    color: Color,
    radius: f32,
    alpha: f32,
}

fn fade_surface(color: Color, radius: f32, alpha: f32, width: f32, height: f32) -> Element<'static, Message> {
    canvas::Canvas::new(FadeSurface { color, radius, alpha }).width(width).height(height).into()
}

impl canvas::Program<Message> for FadeSurface {
    type State = Option<anim::Motion>;

    fn update(&self, state: &mut Self::State, event: &canvas::Event, _: Rectangle, _: mouse::Cursor)
        -> Option<canvas::Action<Message>>
    {
        hover_motion_step(state, event, self.alpha)
    }

    fn draw(&self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let alpha = state.as_ref().map_or(self.alpha, |motion| motion.value);
        if alpha <= 0.0 { return Vec::new(); }
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill(
            &Path::rounded_rectangle(Point::ORIGIN, bounds.size(), self.radius.into()),
            with_alpha(self.color, alpha),
        );
        vec![frame.into_geometry()]
    }
}

struct PlaybackIcon {
    color: Color,
    size: f32,
    visible: bool,
    playing: bool,
}

fn playback_icon(side: f32, size: f32, color: Color, visible: bool, playing: bool) -> Element<'static, Message> {
    canvas::Canvas::new(PlaybackIcon { color, size, visible, playing }).width(side).height(side).into()
}

impl canvas::Program<Message> for PlaybackIcon {
    type State = Option<anim::Motion>;

    fn update(&self, state: &mut Self::State, event: &canvas::Event, _: Rectangle, _: mouse::Cursor)
        -> Option<canvas::Action<Message>>
    {
        hover_motion_step(state, event, f32::from(self.visible))
    }

    fn draw(&self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let opacity = state.as_ref().map_or(f32::from(self.visible), |motion| motion.value);
        if opacity <= 0.0 { return Vec::new(); }
        let size = self.size * (0.8 + 0.3 * opacity);
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.translate(iced::Vector::new((bounds.width - size) * 0.5, (bounds.height - size) * 0.5));
        frame.scale(size / 24.0);
        let color = with_alpha(self.color, opacity);
        if self.playing {
            for x in [5.0, 14.0] {
                frame.fill_rectangle(Point::new(x, 4.0), iced::Size::new(5.0, 16.0), color);
            }
            return vec![frame.into_geometry()];
        }
        let play = Path::new(|path| {
            path.move_to(Point::new(7.0, 4.4));
            path.quadratic_curve_to(Point::new(7.0, 2.6), Point::new(8.6, 3.6));
            path.line_to(Point::new(20.4, 10.8));
            path.quadratic_curve_to(Point::new(22.0, 12.0), Point::new(20.4, 13.2));
            path.line_to(Point::new(8.6, 20.4));
            path.quadratic_curve_to(Point::new(7.0, 21.4), Point::new(7.0, 19.6));
            path.close();
        });
        frame.fill(&play, color);
        vec![frame.into_geometry()]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum MiniIcon {
    Pin,
    ChevronLeft,
    ChevronRight,
    Note,
    YouTube,
    Yandex,
}

#[derive(Clone, Copy, PartialEq)]
struct MiniGlyph(MiniIcon, Color);

fn mini_icon(kind: MiniIcon, color: Color, size: f32) -> Element<'static, Message> {
    canvas::Canvas::new(MiniGlyph(kind, color)).width(size).height(size).into()
}

fn rounded_stroke(color: Color, width: f32) -> Stroke<'static> {
    Stroke::default()
        .with_width(width)
        .with_color(color)
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round)
}

impl canvas::Program<Message> for MiniGlyph {
    type State = (Cell<Option<(u8, u32)>>, Cache);

    fn draw(
        &self,
        (last, cache): &Self::State,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let key = (
            self.0 as u8,
            ((self.1.r * 255.0) as u32) << 24
                | ((self.1.g * 255.0) as u32) << 16
                | ((self.1.b * 255.0) as u32) << 8
                | ((self.1.a * 255.0) as u32),
        );
        if last.replace(Some(key)) != Some(key) {
            cache.clear();
        }
        vec![cache.draw(renderer, bounds.size(), |f| {
            f.scale(bounds.width / 24.0);
            let c = self.1;
            let stroke = rounded_stroke(c, 1.9);
            match self.0 {
                MiniIcon::Pin => crate::glyph::draw_pin(f, crate::glyph::Shape::Pin, c, bounds.width / 24.0),
                MiniIcon::ChevronLeft => {
                    let p = Path::new(|b| {
                        b.move_to(Point::new(15.0, 5.5));
                        b.line_to(Point::new(8.5, 12.0));
                        b.line_to(Point::new(15.0, 18.5));
                    });
                    f.stroke(&p, rounded_stroke(c, 2.1));
                }
                MiniIcon::ChevronRight => {
                    let p = Path::new(|b| {
                        b.move_to(Point::new(9.0, 5.5));
                        b.line_to(Point::new(15.5, 12.0));
                        b.line_to(Point::new(9.0, 18.5));
                    });
                    f.stroke(&p, rounded_stroke(c, 2.1));
                }
                MiniIcon::Note => {
                    let stem = Path::new(|b| {
                        b.move_to(Point::new(9.0, 18.0));
                        b.line_to(Point::new(9.0, 6.0));
                        b.line_to(Point::new(20.0, 3.8));
                        b.line_to(Point::new(20.0, 16.0));
                    });
                    f.stroke(&stem, stroke);
                    f.stroke(&Path::circle(Point::new(6.2, 18.0), 2.8), stroke);
                    f.stroke(&Path::circle(Point::new(17.2, 16.0), 2.8), stroke);
                }
                MiniIcon::YouTube => {
                    let bg = Color::from_rgba(1.0, 0.0, 0.0, c.a);
                    let fg = Color::from_rgba(1.0, 1.0, 1.0, c.a);
                    f.fill(
                        &Path::rounded_rectangle(
                            Point::new(1.5, 4.2),
                            Size::new(21.0, 15.6),
                            4.5.into(),
                        ),
                        bg,
                    );
                    let tri = Path::new(|b| {
                        b.move_to(Point::new(9.8, 8.2));
                        b.line_to(Point::new(16.6, 12.0));
                        b.line_to(Point::new(9.8, 15.8));
                        b.close();
                    });
                    f.fill(&tri, fg);
                }
                MiniIcon::Yandex => {
                    let bg = Color::from_rgba(
                        0x14 as f32 / 255.0,
                        0x10 as f32 / 255.0,
                        0x0c as f32 / 255.0,
                        c.a,
                    );
                    let fg = Color::from_rgba(1.0, 0xee as f32 / 255.0, 0.0, c.a);
                    f.fill(
                        &Path::rounded_rectangle(
                            Point::new(1.5, 1.5),
                            Size::new(21.0, 21.0),
                            6.0.into(),
                        ),
                        bg,
                    );
                    let center = Point::new(12.0, 12.0);
                    let rays = 9;
                    let star = Path::new(|b| {
                        for i in 0..(rays * 2) {
                            let angle = -std::f32::consts::FRAC_PI_2
                                + (i as f32 * std::f32::consts::PI / rays as f32);
                            let radius = if i % 2 == 0 {
                                if i % 4 == 0 { 8.6 } else { 7.2 }
                            } else {
                                2.4
                            };
                            let pt = Point::new(
                                center.x + angle.cos() * radius,
                                center.y + angle.sin() * radius,
                            );
                            if i == 0 { b.move_to(pt); } else { b.line_to(pt); }
                        }
                        b.close();
                    });
                    f.fill(&star, fg);
                }
            }
        })]
    }
}
