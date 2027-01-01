mod choice;
use iced::advanced::{layout, overlay, renderer, text as text_layout, widget::{tree, Operation, Tree}, Clipboard, Layout, Shell, Widget};
use iced::advanced::text::{Paragraph as _, Renderer as _};
use iced::widget::{
    button, canvas, column, container, image, lazy, mouse_area, row, scrollable,
    slider, stack, text, text_input, tooltip, Space,
};
use iced::window::Direction;
use iced::{
    border, font, mouse, Alignment, Background, Color, ContentFit, Element,
    Fill, Font, Length, Padding, Rectangle, Renderer, Size, Theme, Vector,
};

#[cfg(windows)]
use crate::appearance::WindowMaterial;
use crate::appearance::{
    Appearance, DeckDimming, DeckPalette, InterfaceScale, Language, PlaybackTimeMode,
    ShellMetrics, SidebarStyle, TransitionSpeed,
};
use crate::catalog::{Album, Artist, LikeStatus, Playlist, SearchResult, SoundCloudEntityKind, SoundCloudSearchEntity, Track};
use crate::glyph::{icon, Ink, Shape};
use crate::i18n::tr;
use crate::queue::Repeat;
use crate::search::{PageState, SearchState, SearchTrack, Tab};
use crate::seek::Rail;
use crate::{anim, Deck, List, Message, Page, Phase, RightPanel, ROW};

pub(crate) const BODY: Font = Font::with_name("Segoe UI");
const STRONG: Font = Font { weight: font::Weight::Bold, ..BODY };
const MEDIUM: Font = Font { weight: font::Weight::Semibold, ..BODY };
const FORM_FONT: Font = Font::with_name("Arial");
const QUEUE_ROW_H: f32 = 50.0;
const QUEUE_HEADER_H: f32 = 24.0;
const QUEUE_SUGGESTED_HEADER_H: f32 = 31.0;
const QUEUE_BOTTOM_PAD: f32 = 32.0;
const QUEUE_OVERSCAN: usize = 6;

struct SidebarMenuDismiss {
    sidebar_width: f32,
    trigger_bottom: f32,
}

impl SidebarMenuDismiss {
    fn over_trigger(&self, x: f32, from_bottom: f32) -> bool {
        (8.0..self.sidebar_width - 8.0).contains(&x)
            && (self.trigger_bottom..self.trigger_bottom + 36.0).contains(&from_bottom)
    }
}

impl canvas::Program<Message> for SidebarMenuDismiss {
    type State = ();

    fn update(
        &self,
        _: &mut (),
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let point = cursor.position_in(bounds)?;
        let over_trigger = self.over_trigger(point.x, bounds.height - point.y);
        matches!(event, canvas::Event::Mouse(mouse::Event::ButtonPressed(button))
            if !over_trigger || *button != mouse::Button::Left)
            .then(|| canvas::Action::publish(Message::CloseUserMenu))
    }

    fn draw(&self, _: &(), _: &Renderer, _: &Theme, _: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        Vec::new()
    }
}

struct SidebarProfileChevron {
    color: Color,
    open: bool,
}

type FittedParagraph = <Renderer as text_layout::Renderer>::Paragraph;

pub(crate) fn fitted_label(
    text: &str, font: Font, size: f32, width: f32, line_height: text_layout::LineHeight,
) -> FittedParagraph {
    let value = text.replace(['\r', '\n', '\t'], " ");
    let shape = |content: &str| FittedParagraph::with_text(text_layout::Text {
        content,
        bounds: Size::INFINITE,
        size: iced::Pixels(size),
        line_height,
        font,
        align_x: text_layout::Alignment::Left,
        align_y: iced::alignment::Vertical::Top,
        shaping: text_layout::Shaping::Advanced,
        wrapping: text_layout::Wrapping::None,
    });
    let full = shape(&value);
    if full.min_width() <= width {
        full
    } else {
        let mut fitted = shape("…");
        if fitted.min_width() > width {
            fitted = shape("");
        } else {
            let ends: Vec<_> = unicode_segmentation::UnicodeSegmentation::grapheme_indices(
                value.as_str(),
                true,
            )
            .skip(1)
            .map(|(index, _)| index)
            .collect();
            let mut lower = 0;
            let mut upper = ends.len();
            while lower < upper {
                let middle = (lower + upper) / 2;
                let candidate = shape(&format!("{}…", value[..ends[middle]].trim_end()));
                if candidate.min_width() <= width {
                    fitted = candidate;
                    lower = middle + 1;
                } else {
                    upper = middle;
                }
            }
        }
        fitted
    }
}

pub(crate) struct FittedLabel<'a> {
    pub(crate) value: std::borrow::Cow<'a, str>,
    pub(crate) size: f32,
    pub(crate) font: Font,
    pub(crate) color: Option<Color>,
    pub(crate) width: Length,
    pub(crate) line_height: text_layout::LineHeight,
}

#[derive(Default)]
struct FittedLabelState {
    key: Option<(String, Font, f32, text_layout::LineHeight, f32)>,
    paragraph: FittedParagraph,
}

impl<M> Widget<M, Theme, Renderer> for FittedLabel<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<FittedLabelState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(FittedLabelState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<FittedLabelState>();
        let limits = limits.width(self.width);
        let width = limits.max().width;
        let text: &str = &self.value;
        if !state.key.as_ref().is_some_and(|(value, font, size, line_height, old_width)| {
            value == text
                && *font == self.font
                && *size == self.size
                && *line_height == self.line_height
                && *old_width == width
        }) {
            state.paragraph = fitted_label(text, self.font, self.size, width, self.line_height);
            state.key = Some((text.to_owned(), self.font, self.size, self.line_height, width));
        }
        layout::Node::new(limits.resolve(self.width, Length::Shrink, state.paragraph.min_bounds()))
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, _: &Theme, style: &renderer::Style,
        layout: Layout<'_>, _: mouse::Cursor, viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if let Some(clip) = bounds.intersection(viewport) {
            let state = tree.state.downcast_ref::<FittedLabelState>();
            renderer.fill_paragraph(
                &state.paragraph,
                iced::Point::new(bounds.x, bounds.y),
                self.color.unwrap_or(style.text_color),
                clip,
            );
        }
    }
}

#[cfg(test)]
#[test]
fn sidebar_profile_trigger_excludes_menu_and_adjacent_controls() {
    let surface = SidebarMenuDismiss { sidebar_width: 179.0, trigger_bottom: 75.0 };
    assert!(surface.over_trigger(20.0, 100.0));
    assert!(!surface.over_trigger(20.0, 112.0));
    assert!(!surface.over_trigger(20.0, 74.0));
    assert!(!surface.over_trigger(171.0, 100.0));
}

impl canvas::Program<Message> for SidebarProfileChevron {
    type State = anim::Motion;

    fn update(
        &self, state: &mut Self::State, event: &canvas::Event, _: Rectangle, _: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if let canvas::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let duration = if crate::animations_enabled() { 0.2 } else { 0.0 };
            return state.step_with(*now, f32::from(self.open), duration, anim::css_ease)
                .then(canvas::Action::request_redraw);
        }
        None
    }

    fn draw(&self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.translate(Vector::new(7.0, 7.0));
        frame.rotate(std::f32::consts::PI * state.value);
        frame.translate(Vector::new(-7.0, -7.0));
        let (outer, middle) = (5.25, 8.75);
        let outline = canvas::Path::new(|path| {
            path.move_to(iced::Point::new(3.5, outer));
            path.line_to(iced::Point::new(7.0, middle));
            path.line_to(iced::Point::new(10.5, outer));
        });
        frame.stroke(&outline, canvas::Stroke::default()
            .with_width(1.2)
            .with_color(self.color)
            .with_line_join(canvas::LineJoin::Round)
            .with_line_cap(canvas::LineCap::Round));
        vec![frame.into_geometry()]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Clone, Debug)]
pub struct ToastState {
    pub message: String,
    pub kind: ToastKind,
}

#[derive(Clone, Debug)]
pub struct CoverViewerState {
    pub title: String,
    pub subtitle: String,
    pub track_id: String,
}

#[derive(Clone, Copy, Debug)]
pub enum TrackMenuSource {
    List,
    Queue(crate::queue::QueueEntryId),
    NowPlaying(crate::queue::QueueEntryId),
    Suggested(usize),
    History(crate::history_store::HistoryKey),
}

#[derive(Clone, Debug)]
pub enum ContextMenuTarget {
    Track {
        track: Track,
        source: TrackMenuSource,
        artist_id: Option<String>,
        album_id: Option<String>,
    },
    Playlist {
        id: String,
        owned: bool,
    },
    HomeItem(crate::catalog::HomeItem),
    YouTubeHome(crate::home_view::MenuScope),
    SoundCloudSearch(String),
}

#[derive(Clone, Debug)]
pub struct ContextMenuState {
    pub scroll_y: f32,
    pub generation: u64,
    pub target: ContextMenuTarget,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug)]
enum QueueRowDesc {
    Header(&'static str, bool), // (i18n key, has_refresh)
    QueueTrack { index: usize, entry_id: crate::queue::QueueEntryId, is_active: bool },
    SuggestedTrack { index: usize },
    Empty(&'static str),
    Skeleton(usize),
}

impl QueueRowDesc {
    fn height(&self) -> f32 {
        match self {
            Self::Header(_, true) => QUEUE_SUGGESTED_HEADER_H,
            Self::Header(_, false) => QUEUE_HEADER_H,
            Self::Empty(_) => 34.0,
            Self::QueueTrack { .. } | Self::SuggestedTrack { .. } | Self::Skeleton(_) => QUEUE_ROW_H,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct QueueGeometryKey {
    structure: (u64, u64),
    current_index: Option<usize>,
    recs_len: usize,
    recs_loading: bool,
}

struct QueueGeometry {
    descs: Vec<QueueRowDesc>,
    offsets: std::sync::Arc<Vec<f32>>,
    hit_rows: std::sync::Arc<Vec<Option<crate::queue::QueueEntryId>>>,
}

#[derive(Default)]
pub(super) struct QueueGeometryCache {
    plan: std::cell::RefCell<Option<(QueueGeometryKey, std::sync::Arc<QueueGeometry>)>>,
}

impl QueueGeometryCache {
    fn get<T>(&self, queue: &crate::queue::PlaybackQueue<T>, recs_len: usize, recs_loading: bool)
        -> std::sync::Arc<QueueGeometry>
    {
        let key = QueueGeometryKey {
            structure: queue.structure_key(),
            current_index: queue.current_index(),
            recs_len,
            recs_loading,
        };
        let mut plan = self.plan.borrow_mut();
        if let Some((_, geometry)) = plan.as_ref().filter(|(cached, _)| *cached == key) {
            return std::sync::Arc::clone(geometry);
        }
        let geometry = std::sync::Arc::new(QueueGeometry::build(queue, key));
        *plan = Some((key, std::sync::Arc::clone(&geometry)));
        geometry
    }
}

impl QueueGeometry {
    fn viewport(&self, offset: f32, height: f32) -> (usize, f32, f32) {
        let maximum = (self.offsets.last().copied().unwrap_or_default() + QUEUE_BOTTOM_PAD - height).max(0.0);
        let offset = offset.clamp(0.0, maximum);
        let start = self.offsets.partition_point(|edge| *edge <= offset).saturating_sub(1);
        (start.min(self.descs.len().saturating_sub(1)), offset, maximum)
    }

    fn build<T>(queue: &crate::queue::PlaybackQueue<T>, key: QueueGeometryKey) -> Self {
        let QueueGeometryKey { current_index: current_idx, recs_len, recs_loading, .. } = key;
        let mut descs: Vec<QueueRowDesc> = Vec::with_capacity(queue.len() + 30);
        let qlen = queue.len();

        if let Some(cidx) = current_idx {
            if cidx > 0 {
                descs.push(QueueRowDesc::Header("queue.previous", false));
                for i in 0..cidx {
                    if let Some((entry_id, _)) = queue.get_at(i) {
                        descs.push(QueueRowDesc::QueueTrack { index: i, entry_id, is_active: false });
                    }
                }
            }
            if let Some((entry_id, _)) = queue.get_at(cidx) {
                descs.push(QueueRowDesc::Header("queue.now_playing", false));
                descs.push(QueueRowDesc::QueueTrack { index: cidx, entry_id, is_active: true });
            }
        }

        let next_start = current_idx.map_or(0, |i| i + 1);
        if next_start < qlen {
            descs.push(QueueRowDesc::Header("queue.up_next", false));
            for i in next_start..qlen {
                if let Some((entry_id, _)) = queue.get_at(i) {
                    descs.push(QueueRowDesc::QueueTrack { index: i, entry_id, is_active: false });
                }
            }
        } else if qlen == 0 {
            descs.push(QueueRowDesc::Empty("queue.empty"));
        }

        if recs_loading || recs_len != 0 {
            descs.push(QueueRowDesc::Header("queue.suggested", true));
        }
        if recs_loading && recs_len == 0 {
            for i in 0..5 {
                descs.push(QueueRowDesc::Skeleton(i));
            }
        } else {
            for idx in 0..recs_len {
                descs.push(QueueRowDesc::SuggestedTrack { index: idx });
            }
            if recs_loading {
                descs.push(QueueRowDesc::Skeleton(recs_len));
            }
        }

        let mut offsets = Vec::with_capacity(descs.len() + 1);
        let mut hit_rows = Vec::with_capacity(descs.len());
        let mut height = 0.0;
        offsets.push(height);
        for desc in &descs {
            height += desc.height();
            offsets.push(height);
            hit_rows.push(match desc {
                QueueRowDesc::QueueTrack { entry_id, .. } => Some(*entry_id),
                _ => None,
            });
        }
        Self {
            descs,
            offsets: std::sync::Arc::new(offsets),
            hit_rows: std::sync::Arc::new(hit_rows),
        }
    }
}

#[cfg(test)]
mod queue_geometry_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn shortened_queue_uses_the_same_visible_origin_for_rows_and_hit_testing() {
        let cache = QueueGeometryCache::default();
        let mut queue = crate::queue::PlaybackQueue::new();
        let first = queue.append(0);
        for i in 1..12 {
            queue.append(i);
        }
        let geometry = cache.get(&queue, 0, false);
        assert_eq!(geometry.viewport(15_000.0, 720.0), (0, 0.0, 0.0));
        assert_eq!(geometry.hit_rows[1], Some(first));
        assert_eq!(geometry.offsets[1], QUEUE_HEADER_H);

        let (start, offset, maximum) = geometry.viewport(15_000.0, 440.0);
        assert_eq!(offset, maximum);
        assert!(geometry.offsets[start] <= offset && offset < geometry.offsets[start + 1]);
    }

    #[test]
    fn reuses_offsets_and_drag_rows_until_the_geometry_changes() {
        let cache = QueueGeometryCache::default();
        let mut queue = crate::queue::PlaybackQueue::new();
        let first = queue.append(1);
        let second = queue.append(2);
        let initial = cache.get(&queue, 0, false);
        assert!(Arc::ptr_eq(&initial, &cache.get(&queue, 0, false)));
        *queue.current_track_mut().unwrap() = 3;
        assert!(Arc::ptr_eq(&initial, &cache.get(&queue, 0, false)));
        assert_eq!(&*initial.hit_rows, &[None, Some(first), None, Some(second)]);

        assert!(queue.select(second));
        let selected = cache.get(&queue, 0, false);
        assert!(!Arc::ptr_eq(&initial, &selected));
        assert_eq!(&*selected.hit_rows, &[None, Some(first), None, Some(second)]);
        assert!(matches!(selected.descs[3], QueueRowDesc::QueueTrack { is_active: true, .. }));
        assert!(queue.move_entry(0, 1));
        let reordered = cache.get(&queue, 0, false);
        assert_eq!(&*reordered.hit_rows, &[None, Some(second), None, Some(first)]);

        let loading = cache.get(&queue, 0, true);
        assert_eq!(loading.descs.len(), reordered.descs.len() + 6);
        let recommendations = cache.get(&queue, 2, false);
        assert_eq!(recommendations.descs.len(), reordered.descs.len() + 3);
        assert_eq!(recommendations.offsets.len(), recommendations.hit_rows.len() + 1);
        assert!(Arc::ptr_eq(&recommendations, &cache.get(&queue, 2, false)));
    }

    #[test]
    fn replacing_queue_invalidates_even_with_identical_entry_ids() {
        let cache = QueueGeometryCache::default();
        let mut first = crate::queue::PlaybackQueue::new();
        let mut replacement = crate::queue::PlaybackQueue::new();
        assert_eq!(first.append("before"), replacement.append("after"));
        let old = cache.get(&first, 0, false);
        let new = cache.get(&replacement, 0, false);
        assert!(!Arc::ptr_eq(&old, &new));
        replacement.shuffle(|upper| upper);
        assert!(!Arc::ptr_eq(&new, &cache.get(&replacement, 0, false)));
        let shuffled = cache.get(&replacement, 0, false);
        replacement.restore_order();
        assert!(!Arc::ptr_eq(&shuffled, &cache.get(&replacement, 0, false)));
    }
}

pub fn theme(appearance: Appearance) -> Theme {
    let p = appearance.palette();
    let name = match appearance.deck_dimming {
        DeckDimming::Light => "Deck Light",
        DeckDimming::Dim => "Deck Darker",
        DeckDimming::Original => "Deck Classic",
    };
    Theme::custom(
        name,
        iced::theme::Palette {
            background: p.base,
            text: p.text_main,
            primary: p.accent,
            success: p.success,
            danger: p.danger,
            warning: p.warning,
        },
    )
}

const MENU_GUTTER: f32 = 10.0;

fn context_menu_row_height(viewport: f32) -> f32 {
    if viewport <= 480.0 { 28.0 } else { 34.0 }
}

fn visible_menu_row(row_y: f32, row_height: f32, scroll_y: f32, viewport: f32) -> Option<(f32, f32)> {
    let start = (row_y - scroll_y).max(0.0);
    let end = (row_y + row_height - scroll_y).min(viewport);
    (start < end).then_some((start, end))
}

fn submenu_horizontal(entry_left: f32, entry_right: f32, desired: f32, viewport: f32) -> (f32, f32, bool) {
    let left_space = (entry_left - MENU_GUTTER).max(0.0);
    let right_space = (viewport - MENU_GUTTER - entry_right).max(0.0);
    let preferred_left = context_submenu_opens_left(entry_right, viewport);
    let minimum = desired.min(200.0);
    let opens_left = if preferred_left {
        left_space >= minimum || left_space >= right_space
    } else {
        right_space < minimum && left_space > right_space
    };
    let available = if opens_left { left_space } else { right_space };
    let width = menu_extent(desired.min(available.max(minimum)), viewport);
    let x = if opens_left { entry_left - width } else { entry_right };
    (menu_edge(x, width, viewport), width, opens_left)
}

fn menu_extent(desired: f32, viewport: f32) -> f32 {
    desired.min((viewport - 2.0 * MENU_GUTTER).max(0.0))
}

fn menu_edge(position: f32, extent: f32, viewport: f32) -> f32 {
    let gutter = (viewport * 0.5).min(MENU_GUTTER);
    position.clamp(gutter, (viewport - extent - gutter).max(gutter))
}

fn context_menu_left(anchor: f32, extent: f32, viewport: f32) -> f32 {
    let left = if anchor + extent > viewport {
        anchor - extent
    } else {
        anchor
    };
    menu_edge(left, extent, viewport)
}

mod title_search;
mod settings_row;
pub(crate) mod track_credits;
pub(super) use title_search::SuggestionMotion;

const TITLE_SUGGESTION_ROW: f32 = 38.0;
const TITLE_SEARCH_INPUT: f32 = 24.0;

pub(super) struct TitleSuggestion<'a> {
    pub query: &'a str,
    recent: bool,
}

pub(super) fn record_title_search(history: &mut Vec<String>, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() || history.first().is_some_and(|item| item == query) {
        return false;
    }
    let folded = query.to_lowercase();
    history.retain(|entry| entry.to_lowercase() != folded);
    history.insert(0, query.to_owned());
    history.truncate(3);
    true
}

fn merge_title_suggestions<'a>(
    history: &'a [String],
    suggestions: &'a [String],
    query: &str,
) -> Vec<TitleSuggestion<'a>> {
    let folded = query.trim().to_lowercase();
    let mut seen = std::collections::HashSet::new();
    history.iter()
        .filter(|entry| entry.to_lowercase().contains(&folded))
        .map(|entry| (entry, true))
        .chain(suggestions.iter().filter(|_| !folded.is_empty()).map(|entry| (entry, false)))
        .filter_map(|(entry, recent)| seen.insert(entry.to_lowercase()).then_some(
            TitleSuggestion { query: entry.as_str(), recent },
        ))
        .collect()
}

pub(super) fn step_title_suggestion(
    current: Option<usize>,
    down: bool,
    count: usize,
) -> Option<usize> {
    let last = count.checked_sub(1)?;
    if down {
        Some(current.map_or(0, |index| (index + 1).min(last)))
    } else {
        current.and_then(|index| index.min(last).checked_sub(1))
    }
}

fn window_control_width(width: f32) -> f32 {
    (width * 0.038).clamp(32.0, 46.0)
}

fn title_search_width(width: f32) -> f32 {
    if width <= 899.0 {
        (width * 0.32).min(280.0)
    } else {
        (width * 0.36).min(360.0)
    }
}

pub fn search_id() -> iced::widget::Id {
    iced::widget::Id::new("catalog-search")
}

pub fn volume_input_id() -> iced::widget::Id {
    iced::widget::Id::new("volume-percent-input")
}

pub fn playlist_dialog_input_id() -> iced::widget::Id {
    iced::widget::Id::new("create-playlist-title")
}

pub fn list_id(list: List) -> iced::widget::Id {
    iced::widget::Id::new(match list {
        List::Queue => "up-next",
        List::Results => "search-results",
    })
}

type CenterRouteKey = (u64, Option<u64>);

struct OutgoingRoute<'a> {
    key: CenterRouteKey,
    back: bool,
    edge: f32,
    artist_sheet: bool,
    content: Element<'a, Message>,
}

fn route_edge(height: f32, fraction: f32) -> f32 {
    (height * fraction).round().clamp(0.0, height)
}

struct CenterRoute<'a> {
    outgoing: Option<OutgoingRoute<'a>>,
    key: CenterRouteKey,
    history: &'a [crate::NavigationEntry],
    entity: Option<&'a crate::entity_state::EntityState>,
    content: Element<'a, Message>,
}

struct CenterRouteState {
    current: CenterRouteKey,
    history: Vec<(CenterRouteKey, Tree)>,
}

impl CenterRoute<'_> {
    fn closing_artist_sheet(&self) -> bool {
        self.outgoing.as_ref().is_some_and(|route| route.back && route.artist_sheet)
    }

    fn pointer(&self, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Cursor {
        let Some(old) = &self.outgoing else { return cursor };
        if self.closing_artist_sheet() { return mouse::Cursor::Unavailable; }
        let edge = route_edge(bounds.height, old.edge);
        let Some(point) = cursor.position_in(bounds) else { return cursor };
        if (point.y < edge) != old.back {
            mouse::Cursor::Unavailable
        } else if old.back {
            cursor
        } else {
            cursor - Vector::new(0.0, edge)
        }
    }

    fn translation(&self, height: f32) -> Vector {
        let y = self.outgoing.as_ref().filter(|old| !old.back)
            .map_or(0.0, |old| route_edge(height, old.edge));
        Vector::new(0.0, y)
    }
}

impl Widget<Message, Theme, Renderer> for CenterRoute<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<CenterRouteState>() }
    fn state(&self) -> tree::State {
        tree::State::new(CenterRouteState { current: self.key, history: Vec::new() })
    }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<CenterRouteState>();
        let outgoing = self.outgoing.as_ref().map(|old| old.key);
        let keep = |key: CenterRouteKey| {
            Some(key) == outgoing || self.history.iter().any(|e| e.instance == key.0)
                || (key.0 == self.key.0 && key.1.and_then(|route| self.entity?.model_at(route))
                    .is_some_and(|model| matches!(model.kind, crate::entity_view::PageKind::Artist | crate::entity_view::PageKind::Channel)))
        };
        if state.current != self.key {
            let previous = std::mem::replace(&mut state.current, self.key);
            let next = state.history.iter().position(|(key, _)| *key == self.key)
                .map(|index| state.history.swap_remove(index).1)
                .unwrap_or_else(|| Tree::new(&self.content));
            let old = std::mem::replace(&mut tree.children[0], next);
            if keep(previous) {
                state.history.push((previous, old));
            }
        }
        state.history.retain(|(key, _)| keep(*key));
        if let Some(old) = &self.outgoing {
            if let Some((_, saved)) = state.history.iter_mut().find(|(key, _)| *key == old.key) {
                saved.diff(&old.content);
            } else {
                state.history.push((old.key, Tree::new(&old.content)));
            }
        }
        tree.children[0].diff(&self.content);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let current = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let mut children = vec![current];
        if let Some(old) = &mut self.outgoing {
            let state = tree.state.downcast_mut::<CenterRouteState>();
            let saved = match state.history.iter_mut().find(|(key, _)| *key == old.key) {
                Some((_, saved)) => saved,
                None => {
                    state.history.push((old.key, Tree::new(&old.content)));
                    &mut state.history.last_mut().unwrap().1
                }
            };
            children.push(old.content.as_widget_mut().layout(saved, renderer, limits));
        }
        layout::Node::with_children(limits.max(), children)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let mut children = layout.children();
        let current = children.next().unwrap();
        let state = tree.state.downcast_ref::<CenterRouteState>();
        let outgoing = self.outgoing.as_ref().and_then(|old| {
            let (_, saved) = state.history.iter().find(|(key, _)| *key == old.key)?;
            Some((old, saved, children.next()?))
        });
        let Some((old, saved, previous)) = outgoing else {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, current, cursor, viewport);
            return;
        };

        // Две неперекрывающиеся области сохраняют прозрачный фон и размеры обеих страниц.
        let bounds = layout.bounds();
        let edge = route_edge(bounds.height, old.edge);
        let top = Rectangle { height: edge, ..bounds };
        let bottom = Rectangle { y: bounds.y + edge, height: bounds.height - edge, ..bounds };
        let live = (&self.content, &tree.children[0], current, self.pointer(bounds, cursor));
        let frozen = (&old.content, saved, previous, mouse::Cursor::Unavailable);
        let (stationary, sliding) = if old.back { (live, frozen) } else { (frozen, live) };
        if let Some(clip) = top.intersection(viewport) {
            let (page, state, layout, cursor) = stationary;
            renderer.with_layer(clip, |r| page.as_widget().draw(state, r, theme, style, layout, cursor, &clip));
        }
        if let Some(clip) = bottom.intersection(viewport) {
            let (page, state, layout, cursor) = sliding;
            let source = Rectangle { y: clip.y - edge, ..clip };
            renderer.with_layer(clip, |r| {
                r.with_translation(Vector::new(0.0, edge), |r| {
                    page.as_widget().draw(state, r, theme, style, layout, cursor, &source);
                });
            });
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        if self.closing_artist_sheet() && matches!(event, iced::Event::Mouse(_) | iced::Event::Touch(_) | iced::Event::Keyboard(_)) {
            use iced::keyboard::{key::Named, Key};
            if matches!(event, iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. })
                if matches!(key.as_ref(), Key::Named(Named::Tab))
                    || (modifiers.is_empty() && matches!(key.as_ref(), Key::Named(Named::Enter | Named::Space))))
            {
                shell.capture_event();
            }
            return;
        }
        let cursor = self.pointer(layout.bounds(), cursor);
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(), cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let cursor = self.pointer(layout.bounds(), cursor);
        self.content.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, viewport, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if self.closing_artist_sheet() { return None; }
        let translation = translation + self.translation(layout.bounds().height);
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

fn shell_layers<'a>(
    background: iced::widget::Stack<'a, Message>,
    shell: impl Into<Element<'a, Message>>,
) -> iced::widget::Stack<'a, Message> {
    // Iced сопоставляет дочерние виджеты по позиции. Обложки меняются внутри фона.
    stack![background].push(shell).width(Fill).height(Fill)
}

#[cfg(test)]
mod center_route_tests {
    use super::*;

    struct ScrollState;

    impl Widget<Message, Theme, Renderer> for ScrollState {
        fn tag(&self) -> tree::Tag { tree::Tag::of::<u32>() }
        fn state(&self) -> tree::State { tree::State::new(0_u32) }
        fn size(&self) -> Size<Length> { Size::new(Length::Fill, Length::Fill) }
        fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
            layout::Node::new(limits.max())
        }
        fn draw(&self, _: &Tree, _: &mut Renderer, _: &Theme, _: &renderer::Style,
            _: Layout<'_>, _: mouse::Cursor, _: &Rectangle,
        ) {}
    }

    fn route(key: CenterRouteKey, history: &[crate::NavigationEntry]) -> Element<'_, Message> {
        Element::new(CenterRoute { key, history, entity: None, content: Element::new(ScrollState), outgoing: None })
    }

    #[test]
    fn slide_matches_the_deck_navigation_rules_and_clips_at_a_single_edge() {
        use crate::{entity_view::PageKind, RouteSlide};
        assert!(RouteSlide::begins(true, None, true));
        assert!(RouteSlide::begins(false, Some(PageKind::Album), true));
        assert!(RouteSlide::begins(false, Some(PageKind::Artist), true));
        assert!(!RouteSlide::begins(false, Some(PageKind::Playlist), true));
        assert!(!RouteSlide::begins(false, None, true));
        assert!(!RouteSlide::begins(true, Some(PageKind::Album), false));
        assert_eq!(route_edge(926.0, 1.0), 926.0);
        assert_eq!(route_edge(926.0, 0.5), 463.0);
        assert_eq!(route_edge(926.0, 0.0), 0.0);
        for frame in 0..=120 {
            let t = frame as f32 / 120.0;
            assert_eq!(route_edge(926.0, 1.0 - anim::route_ease(t)) + route_edge(926.0, anim::route_ease(t)), 926.0);
        }
    }

    #[test]
    fn artist_sheet_reverse_keeps_the_current_edge_and_blocks_overview_clicks() {
        use crate::{entity_view::PageKind, CenterPage, RouteSlide};
        let kind = Some(PageKind::Songs);
        assert_eq!(RouteSlide::artist_sheet_between(Some(PageKind::Artist), kind, false), kind);
        assert_eq!(RouteSlide::artist_sheet_between(kind, Some(PageKind::Artist), true), kind);
        assert_eq!(RouteSlide::artist_sheet_between(Some(PageKind::Album), kind, false), None);

        let opening = RouteSlide {
            outgoing: CenterPage { page: Page::Entity, instance: 1, entity: Some(11) },
            back: false, artist_sheet: kind, edge_from: 1.0, started: std::time::Instant::now(), progress: 0.35,
        };
        let edge = opening.edge_fraction();
        let closing = RouteSlide { back: true, edge_from: edge, progress: 0.0, ..opening };
        assert_eq!(closing.edge_fraction(), edge);
        assert!(RouteSlide { progress: 0.5, ..closing }.edge_fraction() > edge);
        assert_eq!(RouteSlide { progress: 1.0, ..closing }.edge_fraction(), 1.0);

        let mut center = CenterRoute {
            key: (1, Some(12)), history: &[], entity: None, content: Element::new(ScrollState),
            outgoing: Some(OutgoingRoute { key: (1, Some(11)), back: false, edge: 0.5,
                artist_sheet: true, content: Element::new(ScrollState) }),
        };
        let bounds = Rectangle { x: 0.0, y: 0.0, width: 400.0, height: 600.0 };
        let cursor = mouse::Cursor::Available(iced::Point::new(20.0, 100.0));
        assert_eq!(center.pointer(bounds, cursor), mouse::Cursor::Unavailable);
        let cursor = mouse::Cursor::Available(iced::Point::new(20.0, 340.0));
        assert_eq!(center.pointer(bounds, cursor), mouse::Cursor::Available(iced::Point::new(20.0, 40.0)));
        center.outgoing.as_mut().unwrap().back = true;
        assert_eq!(center.pointer(bounds, cursor), mouse::Cursor::Unavailable);
    }

    fn position(tree: &Tree) -> u32 {
        *tree.children[0].state.downcast_ref()
    }

    #[test]
    fn ambient_cover_layers_keep_the_center_route_tree() {
        let view = |cover_layers| -> Element<'static, Message> {
            let mut background = stack![Space::new().width(Fill).height(Fill)];
            for _ in 0..cover_layers {
                background = background.push(Space::new().width(Fill).height(Fill));
            }
            Element::from(shell_layers(background, route((1, Some(11)), &[])))
        };
        let mut tree = Tree::new(&view(0));
        *tree.children[1].children[0].state.downcast_mut::<u32>() = 793;
        for covers in [1, 2, 1, 0] {
            tree.diff(&view(covers));
            assert_eq!(position(&tree.children[1]), 793);
        }
    }

    #[test]
    fn center_route_starts_fresh_and_restores_only_the_saved_navigation_instance() {
        let settings = crate::NavigationEntry { page: Page::Settings, instance: 1 };
        let mut tree = Tree::new(&route((1, None), &[]));
        *tree.children[0].state.downcast_mut::<u32>() = 320;
        tree.diff(&route((1, None), &[]));
        assert_eq!(position(&tree), 320);

        tree.diff(&route((2, Some(11)), &[settings]));
        assert_eq!(position(&tree), 0);
        *tree.children[0].state.downcast_mut::<u32>() = 160;
        tree.diff(&route((2, Some(12)), &[settings]));
        assert_eq!(position(&tree), 0);

        tree.diff(&route((1, None), &[]));
        assert_eq!(position(&tree), 320);
        tree.diff(&route((3, None), &[]));
        assert_eq!(position(&tree), 0);
    }
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

fn selected_bg(p: DeckPalette) -> Color {
    with_alpha(p.accent, 0.14)
}

fn hover_bg(p: DeckPalette) -> Color {
    with_alpha(p.text_main, 0.07)
}

fn space() -> Space {
    Space::new().width(Fill)
}

const DECK_COVER_RADIUS: f32 = 5.0;

fn scrim_box(bg: Color, border_color: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: border::rounded(radius).width(1).color(border_color),
        ..Default::default()
    }
}

fn panel(p: DeckPalette, alpha: f32, radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(with_alpha(p.scrim, alpha))),
        border: border::rounded(radius).width(1).color(p.border_subtle),
        ..Default::default()
    }
}

fn hint<'a>(p: DeckPalette, s: &'a str) -> iced::widget::Text<'a> {
    text(s).size(13).color(p.text_sub)
}

fn oneline<'a>(
    s: impl iced::advanced::text::IntoFragment<'a>,
    size: u32,
    color: Color,
    font: Font,
) -> iced::widget::Text<'a> {
    text(s)
        .size(size)
        .font(Font { family: BODY.family, ..font })
        .color(color)
        .wrapping(iced::widget::text::Wrapping::None)
        .shaping(iced::widget::text::Shaping::Advanced)
}

fn oneline_inherit<'a>(
    s: impl iced::advanced::text::IntoFragment<'a>,
    size: u32,
    font: Font,
) -> iced::widget::Text<'a> {
    text(s)
        .size(size)
        .font(Font { family: BODY.family, ..font })
        .wrapping(iced::widget::text::Wrapping::None)
        .shaping(iced::widget::text::Shaping::Advanced)
}

pub(crate) fn fitted_text<'a, M: 'a>(
    p: DeckPalette, value: impl Into<std::borrow::Cow<'a, str>>, size: u32,
    color: impl Into<Option<Color>>, font: Font, width: Length,
) -> Element<'a, M> {
    let value = value.into();
    let label = FittedLabel {
        value: value.clone(),
        size: size as f32,
        font,
        color: color.into(),
        width,
        line_height: text_layout::LineHeight::Relative(1.3),
    };
    overflow_tip(p, Element::new(label), value, font, size as f32)
}

fn thin_scrollbar_style(
    _p: DeckPalette,
    _theme: &Theme,
    status: scrollable::Status,
) -> scrollable::Style {
    let hovered = matches!(
        status,
        scrollable::Status::Hovered { is_vertical_scrollbar_hovered: true, .. }
            | scrollable::Status::Dragged { is_vertical_scrollbar_dragged: true, .. }
    );
    let rail = scrollable::Rail {
        background: None,
        border: border::rounded(2),
        scroller: scrollable::Scroller {
            background: Background::Color(Color::from_rgba(1.0, 1.0, 1.0, if hovered { 0.20 } else { 0.10 })),
            border: border::rounded(2),
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(Color::TRANSPARENT),
            border: border::rounded(0),
            shadow: iced::Shadow::default(),
            icon: Color::TRANSPARENT,
        },
    }
}

fn action_style(
    p: DeckPalette,
    active: bool,
    primary: bool,
    status: button::Status,
) -> button::Style {
    let bg = if primary {
        Some(match status {
            button::Status::Disabled => with_alpha(p.text_dim, 0.25),
            button::Status::Pressed => with_alpha(p.accent, 0.78),
            button::Status::Hovered => p.accent_hover,
            _ => p.accent,
        })
    } else {
        match status {
            button::Status::Hovered => Some(hover_bg(p)),
            button::Status::Pressed => Some(with_alpha(p.accent, 0.22)),
            _ if active => Some(selected_bg(p)),
            _ => None,
        }
    };
    button::Style {
        background: bg.map(Background::Color),
        text_color: if primary {
            p.on_accent
        } else if status == button::Status::Disabled {
            with_alpha(p.text_dim, 0.48)
        } else if active {
            p.accent
        } else {
            p.text_sub
        },
        border: border::rounded(4),
        ..Default::default()
    }
}

fn ghost_text_style(p: DeckPalette, active: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: None,
        text_color: if active || hovered { p.accent } else { p.text_dim },
        border: border::rounded(0),
        ..Default::default()
    }
}

pub(super) use crate::deck_tooltip::{badge_tip, overflow_tip, tip};

fn window_tip<'a>(
    p: DeckPalette, content: impl Into<Element<'a, Message>>, label: &'static str,
) -> Element<'a, Message> {
    let bubble = container(text(label).size(12).color(p.text_main))
        .padding([5, 8])
        .style(move |_| scrim_box(p.raised, p.border, 3.0));
    tooltip(content, bubble, tooltip::Position::Bottom)
        .delay(std::time::Duration::from_millis(450))
        .gap(6)
        .into()
}

fn transparent_icon_btn(
    p: DeckPalette,
    shape: Shape,
    ink: Ink,
    label: &'static str,
    msg: Option<Message>,
    box_size: u32,
    glyph_size: f32,
) -> Element<'static, Message> {
    let enabled = msg.is_some();
    let effective_ink = if enabled { ink } else { Ink::Custom(with_alpha(p.text_dim, 0.45)) };
    let glyph = container(icon(shape, effective_ink, glyph_size)).center(Fill);
    let btn = button(glyph)
        .width(box_size)
        .height(box_size)
        .padding(0)
        .on_press_maybe(msg)
        .style(|_, status| {
            let bg = match status {
                button::Status::Hovered => Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                button::Status::Pressed => Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))),
                _ => None,
            };
            button::Style {
                background: bg,
                border: border::rounded(4),
                ..Default::default()
            }
        });
    tip(p, btn, label)
}


pub(super) fn sidebar_navigation_id() -> iced::widget::Id {
    iced::widget::Id::new("sidebar-navigation")
}

const VOLUME_POPOVER_ARROW_WIDTH: f32 = 12.0;
const VOLUME_POPOVER_ARROW_HEIGHT: f32 = 6.0;

struct VolumePopoverArrow {
    fill: Color,
}

impl iced::widget::canvas::Program<Message> for VolumePopoverArrow {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: iced::Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<iced::widget::canvas::Geometry> {
        let mut frame = iced::widget::canvas::Frame::new(renderer, bounds.size());
        let tip = iced::widget::canvas::Path::new(|b| {
            b.move_to(iced::Point::new(0.0, 0.0));
            b.line_to(iced::Point::new(bounds.width, 0.0));
            b.line_to(iced::Point::new(bounds.width * 0.5, bounds.height));
            b.close();
        });
        frame.fill(&tip, self.fill);
        vec![frame.into_geometry()]
    }
}

fn volume_rail_width(width: f32) -> u32 {
    (width * 0.065).clamp(72.0, 104.0).round() as u32
}

fn volume_input_bottom(metrics: ShellMetrics, clock: PlaybackTimeMode) -> f32 {
    if metrics.right_panel_overlay {
        let clock_height = if clock == PlaybackTimeMode::Right { 17.0 } else { 0.0 };
        (metrics.player_height - clock_height) * 0.5 + 12.0
    } else {
        (metrics.player_height + 34.0) * 0.5 + 12.0
    }
}

fn player_icon_btn(
    p: DeckPalette,
    shape: Shape,
    color: Option<Color>,
    label: &'static str,
    message: Option<Message>,
    box_size: u32,
    glyph_size: f32,
) -> Element<'static, Message> {
    let ink = match (message.is_some(), color) {
        (false, _) => with_alpha(p.text_main, 0.3),
        (true, Some(color)) => color,
        (true, None) => with_alpha(p.text_main, 0.6),
    };
    let hover = if message.is_some() { color.unwrap_or(p.text_main) } else { ink };
    let glyph = crate::glyph::player_button_icon(
        shape,
        Ink::Custom(ink),
        Ink::Custom(hover),
        glyph_size,
        box_size,
        message.is_some(),
    );
    player_button(p, glyph, box_size as f32, crate::glyph::player_button_side(shape, box_size), label, message)
}

fn player_button(
    p: DeckPalette, glyph: Element<'static, Message>, side: f32, canvas_side: f32,
    label: &'static str, action: Option<Message>,
) -> Element<'static, Message> {
    let control = button(Space::new().width(side).height(side))
        .padding(0)
        .on_press_maybe(action)
        .style(|_, _| button::Style::default());
    // На расширенном холсте помещается анимация, а область нажатия остается размером с кнопку.
    stack![container(tip(p, control, label)).center(canvas_side), glyph].into()
}

fn control(
    p: DeckPalette,
    shape: Shape,
    label: &'static str,
    msg: Option<Message>,
    primary: bool,
    size: u32,
) -> Element<'static, Message> {
    let ink = if msg.is_none() {
        Ink::Custom(with_alpha(p.text_dim, 0.45))
    } else if primary {
        Ink::Custom(p.on_accent)
    } else {
        Ink::Custom(p.text_main)
    };
    let glyph_size = if primary { 20.0 } else { 17.0 };
    let glyph = container(icon(shape, ink, glyph_size)).center(Fill);
    let btn = button(glyph)
        .width(size)
        .height(size)
        .padding(0)
        .on_press_maybe(msg)
        .style(move |_, s| action_style(p, false, primary, s));
    tip(p, btn, label)
}

fn vertical_hairline(p: DeckPalette) -> Element<'static, Message> {
    container(Space::new().width(1).height(Fill))
        .style(move |_| container::Style {
            background: Some(Background::Color(p.panel_divider())),
            ..Default::default()
        })
        .into()
}

fn collection_gutter(width: f32) -> f32 {
    (width * 0.03).clamp(18.0, 44.0)
}

fn track_source_badge(track: &Track, p: DeckPalette) -> Option<Element<'static, Message>> {
    let id = track.id.as_str();
    let (shape, color) = if id.starts_with("sc:") || id.starts_with("soundcloud:") || crate::catalog::is_soundcloud_url(id) {
        (Shape::SoundCloud, p.brand_soundcloud)
    } else if id.starts_with("ya:") || id.starts_with("yandex:") {
        (Shape::Yandex, p.brand_yandex)
    } else {
        return None;
    };
    let label = if shape == Shape::SoundCloud { "SoundCloud" } else { "Yandex Music" };
    let badge = container(icon(shape, Ink::Custom(color), 12.0))
        .padding([1, 2])
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.55))),
            border: border::rounded(4),
            ..Default::default()
        });
    Some(tip(p, badge, label))
}

fn titlebar_icon_button(
    p: DeckPalette,
    shape: Shape,
    label: &'static str,
    msg: Option<Message>,
    active: bool,
    box_size: u32,
    glyph_size: f32,
) -> Element<'static, Message> {
    let enabled = msg.is_some();
    let color = if active { p.accent } else { p.text_main };
    let opacity = if enabled { 0.6 } else { 0.3 };
    let glyph = crate::glyph::player_button_icon(
        shape,
        Ink::Custom(with_alpha(color, color.a * opacity)),
        Ink::Custom(color),
        glyph_size,
        box_size,
        enabled,
    );
    let btn = button(glyph)
        .width(box_size)
        .height(box_size)
        .padding(0)
        .on_press_maybe(msg)
        .style(move |_, status| button::Style {
            background: active.then(|| {
                let bg = selected_bg(p);
                let opacity = if status == button::Status::Hovered { 1.0 } else { opacity };
                Background::Color(with_alpha(bg, bg.a * opacity))
            }),
            border: border::rounded(box_size as f32 * 0.5),
            ..Default::default()
        });
    match shape {
        Shape::ChevronLeft | Shape::Refresh => window_tip(p, btn, label),
        _ => tip(p, btn, label),
    }
}

fn window_control(
    p: DeckPalette,
    shape: Shape,
    label: &'static str,
    msg: Message,
    close: bool,
    width: f32,
) -> Element<'static, Message> {
    let ink = Ink::Custom(with_alpha(p.text_sub, p.text_sub.a * 0.6));
    let size = match shape {
        Shape::WinRestore => 10.0,
        Shape::WinMaximize => 12.0,
        _ => 14.0,
    };
    let background = if close { p.danger } else { with_alpha(Color::WHITE, 0.10) };
    let glyph = crate::glyph::window_icon(shape, ink, Ink::Custom(p.text_main), background, size);
    let ctrl = button(glyph)
        .width(width)
        .height(Fill)
        .padding(0)
        .on_press(msg)
        .style(|_, _| button::Style::default());
    window_tip(p, ctrl, label)
}

struct ResizeFrame {
    scale: f32,
    title_height: f32,
}

impl ResizeFrame {
    fn hit(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<(Direction, mouse::Interaction)> {
        use mouse::Interaction::{ResizingDiagonallyDown as Down, ResizingDiagonallyUp as Up,
            ResizingHorizontally as Horizontal, ResizingVertically as Vertical};
        let pos = cursor.position_in(bounds)?;
        let x = pos.x * self.scale;
        let y = pos.y * self.scale;
        let right = (bounds.width - pos.x) * self.scale;
        let bottom = (bounds.height - pos.y) * self.scale;
        // Масштаб текста не расширяет границы окна и не отнимает углы у кнопок заголовка.
        let controls = window_control_width(bounds.width) * 3.0
            + if bounds.width <= 899.0 { 29.0 } else { 45.0 };
        match () {
            _ if x < 10.0 && y < 10.0 => Some((Direction::NorthWest, Down)),
            _ if right <= 2.0 && y < 2.0 => Some((Direction::NorthEast, Up)),
            _ if pos.y < self.title_height && pos.x >= bounds.width - controls => None,
            _ if x < 10.0 && bottom <= 10.0 => Some((Direction::SouthWest, Up)),
            _ if right <= 10.0 && bottom <= 10.0 => Some((Direction::SouthEast, Down)),
            _ if y < 3.0 => Some((Direction::North, Vertical)),
            _ if bottom <= 5.0 => Some((Direction::South, Vertical)),
            _ if x < 5.0 => Some((Direction::West, Horizontal)),
            _ if right <= 5.0 => Some((Direction::East, Horizontal)),
            _ => None,
        }
    }
}

impl canvas::Program<Message> for ResizeFrame {
    type State = ();

    fn update(&self, _: &mut (), event: &iced::Event, bounds: Rectangle, cursor: mouse::Cursor)
        -> Option<canvas::Action<Message>>
    {
        if let iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            let (direction, _) = self.hit(bounds, cursor)?;
            return Some(canvas::Action::publish(Message::DragResize(direction)).and_capture());
        }
        None
    }

    fn mouse_interaction(&self, _: &(), bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        self.hit(bounds, cursor).map_or(mouse::Interaction::None, |(_, interaction)| interaction)
    }

    fn draw(&self, _: &(), _: &Renderer, _: &Theme, _: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        Vec::new()
    }
}

#[test]
fn resize_hit_respects_title_buttons_and_interface_zoom() {
    let frame = ResizeFrame { scale: 1.5, title_height: 32.0 };
    let area = Rectangle::with_size(Size::new(700.0, 480.0));
    let hit = |x, y| frame.hit(area, mouse::Cursor::Available(iced::Point::new(x, y))).map(|(dir, _)| dir);
    assert!(matches!(hit(697.0, 2.0), None));
    assert!(matches!(hit(652.0, 1.0), None));
    assert!(matches!(hit(699.0, 1.0), Some(Direction::NorthEast)));
    assert!(matches!(hit(698.0, 80.0), Some(Direction::East)));
    assert!(matches!(hit(696.0, 80.0), None));
    assert!(matches!(hit(2.0, 476.0), Some(Direction::SouthWest)));
    assert!(matches!(hit(500.0, 1.0), Some(Direction::North)));
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

fn deck_row_highlight(p: DeckPalette, active: bool) -> Color {
    p.row_highlight(active)
}

#[derive(Default)]
pub(super) struct QueueHover {
    current: Option<String>,
    rows: Vec<(String, QueueHoverMotion)>,
    pub(super) revision: u64,
}

#[derive(Default)]
struct QueueHoverMotion {
    actions: anim::Motion,
    rating_open: anim::Motion,
    rating_alpha: anim::Motion,
    cover: anim::Motion,
    zoom: anim::Motion,
}

impl QueueHover {
    pub(super) fn set(&mut self, next: Option<String>, now: std::time::Instant, animate: bool) {
        if self.current == next {
            return;
        }
        self.current = next;
        if let Some(key) = &self.current {
            if !self.rows.iter().any(|(row, _)| row == key) {
                self.rows.push((key.clone(), QueueHoverMotion::default()));
            }
        }
        self.advance(now, animate);
    }

    pub(super) fn exit(&mut self, key: &str, now: std::time::Instant, animate: bool) {
        if self.current.as_deref() == Some(key) {
            self.set(None, now, animate);
        }
    }

    pub(super) fn advance(&mut self, now: std::time::Instant, animate: bool) {
        if self.is_moving() {
            self.revision = self.revision.wrapping_add(1);
        }
        self.rows.retain_mut(|(key, row)| {
            let hovered = self.current.as_deref() == Some(key.as_str());
            let target = f32::from(hovered);
            let duration = |seconds| if animate { seconds } else { 0.0 };
            row.actions.step_with(now, target, duration(0.15), anim::css_ease);
            let ease_out = |t| anim::cubic_bezier(t, 0.0, 0.0, 0.58, 1.0);
            row.rating_open.step_with(now, target, duration(0.15), ease_out);
            row.rating_alpha.step_with(now, target, duration(0.12), ease_out);
            row.cover.step_with(now, target, duration(0.2), anim::css_ease);
            row.zoom.step_with(now, target, duration(0.3), anim::css_ease);
            hovered || row.actions.value > 0.0 || row.cover.value > 0.0 || row.zoom.value > 0.0
        });
    }

    pub(super) fn is_moving(&self) -> bool {
        self.rows.iter().any(|(key, row)| {
            let target = f32::from(self.current.as_ref() == Some(key));
            row.actions.value != target || row.cover.value != target || row.zoom.value != target
        })
    }

    fn rating(&self, key: &str) -> (f32, f32) {
        self.rows.iter().find(|(row, _)| row == key)
            .map_or((0.0, 0.0), |(_, row)| (row.rating_open.value, row.rating_alpha.value))
    }

    pub(super) fn visual(&self, key: &str) -> (bool, f32, f32, f32) {
        let hovered = self.current.as_deref() == Some(key);
        self.rows.iter().find(|(row, _)| row == key).map_or(
            (false, 0.0, 0.0, 0.0),
            |(_, row)| (hovered, row.actions.value, row.cover.value, row.zoom.value),
        )
    }
}

pub(super) fn queue_row_key(id: crate::queue::QueueEntryId) -> String {
    format!("q:{}", id.as_u64())
}

pub(super) fn suggested_row_key(track: &Track) -> String {
    format!("r:{}", track.id)
}

#[test]
fn queue_hover_keeps_new_row_when_virtualized_old_row_exits() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut hover = QueueHover::default();
    hover.set(Some("q:9".into()), now, true);
    assert!(hover.is_moving());
    hover.advance(now + Duration::from_millis(120), true);
    let (width, alpha) = hover.rating("q:9");
    assert_eq!(alpha, 1.0);
    assert!((0.8..1.0).contains(&width));
    hover.advance(now + Duration::from_millis(300), true);
    assert_eq!(hover.visual("q:9"), (true, 1.0, 1.0, 1.0));
    let now = now + Duration::from_millis(300);
    hover.set(Some("q:10".into()), now, true);
    hover.exit("q:9", now, true);
    assert!(hover.visual("q:10").0);
    hover.advance(now + Duration::from_millis(80), true);
    assert!(hover.visual("q:9").2 > 0.0);
    assert!(hover.visual("q:10").2 > 0.0);
    hover.advance(now + Duration::from_millis(300), true);
    assert_eq!(hover.visual("q:9"), (false, 0.0, 0.0, 0.0));
    assert!(!hover.is_moving());
}

fn queue_cover_shade(active: bool, hover: f32) -> f32 {
    // В Electron даже на паузе под кнопкой остается затемнение активной обложки.
    let button = hover * 0.5;
    let playing = if active { (1.0 - hover) * 0.5 } else { 0.0 };
    button + playing * (1.0 - button)
}

fn queue_artwork_indices(
    start: usize,
    count: usize,
    tracks: usize,
    current: Option<usize>,
    suggested: usize,
) -> (Vec<usize>, std::ops::Range<usize>) {
    let end = start.saturating_add(count);
    let visible = |first_row: usize, len: usize| {
        start.saturating_sub(first_row).min(len)..end.saturating_sub(first_row).min(len)
    };
    let mut queued = Vec::new();
    let mut row = 0;
    let mut next = 0;
    if let Some(index) = current {
        if index > 0 {
            queued.extend(visible(1, index));
            row += 1 + index;
        }
        row += 2; // Заголовок текущего трека и сама строка.
        next = index + 1;
    }
    if next < tracks {
        row += 1;
        queued.extend(visible(row, tracks - next).map(|index| index + next));
        row += tracks - next;
    } else if tracks == 0 {
        row += 1;
    }
    (queued, visible(row + 1, suggested))
}

#[test]
fn queue_artwork_matches_visible_rows_across_headers_and_recommendations() {
    assert_eq!(queue_artwork_indices(4, 5, 6, Some(2), 3), (vec![3, 4, 5], 0..0));
    assert_eq!(queue_artwork_indices(9, 3, 6, Some(2), 3), (vec![], 0..2));
    assert_eq!(queue_artwork_indices(1, 2, 0, None, 3), (vec![], 0..1));
}

#[test]
fn queue_cover_stays_dimmed_on_pause_and_crossfades_on_hover() {
    assert_eq!(queue_cover_shade(false, 0.0), 0.0);
    assert_eq!(queue_cover_shade(true, 0.0), 0.5);
    assert_eq!(queue_cover_shade(true, 0.5), 0.4375);
    assert_eq!(queue_cover_shade(true, 1.0), 0.5);
    assert_eq!(queue_cover_shade(false, 1.0), 0.5);
}

#[derive(Default)]
struct SidebarTransition {
    key: Option<String>,
    selected: anim::Motion,
    hover: anim::Motion,
    emphasis: anim::Motion,
    zoom: anim::Motion,
}

impl SidebarTransition {
    fn step(
        &mut self, now: std::time::Instant, key: &str, active: bool, over: bool,
        with_icon: bool, motion: bool,
    ) -> bool {
        let target = f32::from(active);
        if self.key.as_deref() != Some(key) {
            // После сортировки другая строка может занять тот же узел Iced.
            *self = Self {
                key: Some(key.to_owned()),
                selected: anim::Motion::at(target),
                hover: anim::Motion::at(target),
                emphasis: anim::Motion::at(target),
                zoom: anim::Motion::at(target),
                ..Self::default()
            };
        }
        let time = if motion { 1.0 } else { 0.0 };
        let mut running = self.selected.step_with(now, target, 0.15 * time, anim::css_ease);
        running |= self.hover.step_with(now, f32::from(over || active), 0.15 * time, anim::css_ease);
        if with_icon {
            running |= self.emphasis.step_with(now, f32::from(over || active), 0.18 * time, anim::css_ease);
            running |= self.zoom.step_with(now, target, 0.22 * time, anim::nav_ease);
        }
        running
    }
}

#[derive(Clone, Copy, Default)]
struct SidebarPaint {
    selected: f32,
    emphasis: f32,
    zoom: f32,
}

struct SidebarRow<'a> {
    key: &'a str,
    active: bool,
    icon: bool,
    palette: DeckPalette,
    paint: std::rc::Rc<std::cell::Cell<SidebarPaint>>,
}

impl canvas::Program<Message> for SidebarRow<'_> {
    type State = SidebarTransition;

    fn update(
        &self, state: &mut Self::State, event: &canvas::Event, bounds: Rectangle, cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let over = cursor.is_over(bounds);
        if let canvas::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            state.step(*now, self.key, self.active, over, self.icon, crate::animations_enabled())
                .then(canvas::Action::request_redraw)
        } else {
            (state.hover.value != f32::from(over || self.active)).then(canvas::Action::request_redraw)
        }
    }

    fn draw(
        &self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let selected = state.selected.value;
        self.paint.set(SidebarPaint { selected, emphasis: state.emphasis.value, zoom: state.zoom.value });
        if !self.active && state.hover.value <= 0.0 && selected <= 0.0 {
            return Vec::new();
        }
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let p = self.palette;
        let color = anim::blend(p.row_highlight(false), p.row_highlight(true), selected);
        frame.fill(
            &canvas::Path::rounded_rectangle(iced::Point::ORIGIN, bounds.size(), 3.0.into()),
            menu_alpha(color, state.hover.value.max(selected)),
        );
        if self.active {
            frame.fill(
                &canvas::Path::rounded_rectangle(
                    iced::Point::new(0.0, 6.0), Size::new(3.0, (bounds.height - 12.0).max(0.0)),
                    border::Radius { top_right: 1.5, bottom_right: 1.5, ..Default::default() },
                ),
                p.text_main,
            );
        }
        vec![frame.into_geometry()]
    }
}

fn sidebar_button<'a>(
    p: DeckPalette, key: &'a str, active: bool, height: f32, msg: Message,
    icon: bool, build: impl FnOnce(std::rc::Rc<std::cell::Cell<SidebarPaint>>) -> Element<'a, Message>,
) -> Element<'a, Message> {
    let paint = std::rc::Rc::new(std::cell::Cell::new(SidebarPaint::default()));
    let backdrop = canvas::Canvas::new(SidebarRow { key, active, icon, palette: p, paint: paint.clone() })
        .width(Fill)
        .height(Fill);
    let content = container(build(paint.clone())).center_y(Fill).width(Fill).style(move |_| container::Style {
        text_color: Some(anim::blend(p.text_sub, p.text_main, paint.get().selected)),
        ..Default::default()
    });
    button(stack![backdrop, content].width(Fill).height(Fill))
        .width(Fill)
        .height(height)
        .padding(0)
        .on_press(msg)
        .style(|_, _| button::Style::default())
        .into()
}

fn nav_item(
    p: DeckPalette,
    buttons_style: SidebarStyle,
    collapsed: bool,
    outline: Shape,
    solid: Shape,
    label: &'static str,
    msg: Message,
    selected: bool,
    keys: bool,
) -> Element<'static, Message> {
    let shape = if selected { solid } else { outline };
    let height = if buttons_style == SidebarStyle::Classic { 31.0 } else { 36.0 };
    let btn = sidebar_button(p, label, selected, height, msg.clone(), true, |paint| {
        let glyph = crate::glyph::reactive_icon(shape, 22.0, move || {
            let frame = paint.get();
            let color = anim::blend(p.text_sub, p.text_main, frame.selected);
            (menu_alpha(color, 0.78 + 0.22 * frame.emphasis), 18.0 * (1.0 + 0.12 * frame.zoom))
        });
        let glyph = container(glyph).padding(Padding {
            top: if buttons_style == SidebarStyle::Classic { 3.0 } else { 0.0 },
            ..Padding::ZERO
        });
        if collapsed {
            container(glyph).center(Fill).into()
        } else {
            let label = oneline_inherit(label, 14, if selected { MEDIUM } else { Font::DEFAULT });
            row![glyph, container(label).padding(Padding::default().top(2)).width(Fill).clip(true)]
                .spacing(10)
                .align_y(Alignment::Center)
                .padding(Padding { top: 0.0, right: 12.0, bottom: 0.0, left: 10.0 })
                .width(Fill)
                .height(Fill)
                .into()
        }
    });
    let btn = crate::focus_button::control(btn, label, msg, p.accent, keys);
    if collapsed { tip(p, btn, label) } else { btn }
}

#[test]
fn sidebar_fades_reverse_and_recycled_playlists_do_not_inherit_selection() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut row = SidebarTransition::default();
    assert!(row.step(now, "home", false, true, true, true));
    row.step(now + Duration::from_millis(75), "home", false, true, true, true);
    assert!((row.hover.value - anim::css_ease(0.5)).abs() < 0.001);
    assert!(row.emphasis.value > 0.0 && row.emphasis.value < row.hover.value);
    let previous = row.hover.value;
    row.step(now + Duration::from_millis(76), "home", false, false, true, true);
    assert_eq!(row.hover.value, previous);
    row.step(now + Duration::from_millis(130), "home", true, true, true, true);
    row.step(now + Duration::from_millis(240), "home", true, true, true, true);
    assert!((row.zoom.value - anim::nav_ease(0.5)).abs() < 0.001);
    assert!(!row.step(now + Duration::from_millis(241), "playlist", false, false, false, true));
    assert_eq!(row.selected.value, 0.0);
    assert_eq!(row.hover.value, 0.0);
    assert!(!row.step(now + Duration::from_millis(242), "playlist", true, false, false, false));
    assert_eq!(row.selected.value, 1.0);
}

const SETTINGS_PICKER_HEIGHT: f32 = 37.2;

pub fn settings_scroll_id() -> iced::widget::Id { iced::widget::Id::new("settings-scroll") }

fn setting_row<'a>(
    p: DeckPalette,
    label: &'a str,
    description: impl Into<std::borrow::Cow<'a, str>>,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    setting_controls(setting_label(p, label, description), control)
}

fn setting_controls<'a>(label: Element<'a, Message>, control: Element<'a, Message>) -> Element<'a, Message> {
    container(settings_row::responsive_row(label, control))
        .width(Fill)
        .padding([12.8, 0.0])
        .into()
}

fn setting_inline_row<'a>(p: DeckPalette, label: &'a str, control: Element<'a, Message>) -> Element<'a, Message> {
    container(settings_row::intrinsic_row(setting_label_text(p, label).into(), control))
        .width(Fill)
        .padding([12.8, 0.0])
        .into()
}

fn setting_label_text<'a>(p: DeckPalette, label: impl Into<std::borrow::Cow<'a, str>>) -> iced::widget::Text<'a> {
    text(label.into()).size(16).line_height(iced::Pixels(22.0)).color(p.text_main)
}

fn setting_label<'a>(
    p: DeckPalette,
    label: impl Into<std::borrow::Cow<'a, str>>,
    description: impl Into<std::borrow::Cow<'a, str>>,
) -> Element<'a, Message> {
    let description = description.into();
    let mut col = column![setting_label_text(p, label)]
        .spacing(2.8)
        .width(Fill);
    if !description.is_empty() {
        col = col.push(text(description).size(14).line_height(iced::Pixels(18.4)).color(p.text_dim));
    }
    col.into()
}

fn sc_button_style(p: DeckPalette, primary: bool, status: button::Status) -> button::Style {
    let opacity = if matches!(status, button::Status::Disabled) { 0.6 } else { 1.0 };
    let tint = |color: Color| with_alpha(color, color.a * opacity);
    let (background, text_color, border) = if primary {
        (p.brand_soundcloud, Color::WHITE, border::rounded(6))
    } else {
        (with_alpha(Color::WHITE, 0.06), p.text_main, border::rounded(6).width(1).color(tint(p.border)))
    };
    button::Style {
        background: Some(Background::Color(tint(background))),
        text_color: tint(text_color),
        border,
        ..Default::default()
    }
}

fn settings_divider<'a>(p: DeckPalette) -> Element<'a, Message> {
    container(Space::new().width(Fill).height(1))
        .style(move |_| container::Style {
            background: Some(Background::Color(p.border)),
            ..Default::default()
        })
        .into()
}

fn settings_section<'a>(p: DeckPalette, title: &'a str, content: Element<'a, Message>) -> Element<'a, Message> {
    column![
        settings_divider(p),
        Space::new().height(16),
        text(title).size(16).line_height(iced::Pixels(21.0)).font(MEDIUM).color(p.text_sub),
        Space::new().height(12),
        content,
    ].width(Fill).into()
}

#[derive(Default)]
struct SettingsPickerState {
    open: std::cell::Cell<bool>,
    focused: bool,
    reveal: bool,
    focus_motion: anim::Motion,
    identity: Option<iced::widget::Id>,
    highlighted: Option<usize>,
    menu: iced::widget::overlay::menu::State,
    typed: String,
    last_type: Option<std::time::Instant>,
}

impl iced::advanced::widget::operation::Focusable for SettingsPickerState {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) {
        self.reveal = !self.focused;
        self.focused = true;
    }
    fn unfocus(&mut self) {
        self.focused = false;
        self.reveal = false;
        self.open.set(false);
        self.typed.clear();
    }
}

#[derive(Clone, Copy)]
struct SettingsPickerChoice {
    index: usize,
    label: &'static str,
}

impl std::fmt::Display for SettingsPickerChoice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label)
    }
}

struct SettingsPicker<const N: usize> {
    id: iced::widget::Id,
    control: Element<'static, Message>,
    choices: [SettingsPickerChoice; N],
    actions: [Message; N],
    selected: Option<usize>,
    palette: DeckPalette,
    menu_style: iced::widget::overlay::menu::StyleFn<'static, Theme>,
}

fn settings_picker<T: Copy + PartialEq + 'static, const N: usize>(
    id: &'static str,
    p: DeckPalette,
    width: u32,
    options: [(T, &'static str); N],
    selected: T,
    change: fn(T) -> Message,
) -> Element<'static, Message> {
    let choices = std::array::from_fn(|index| SettingsPickerChoice { index, label: options[index].1 });
    let selected = options.iter().position(|(value, _)| *value == selected);
    let actions = options.map(|(value, _)| change(value));
    let id = iced::widget::Id::new(id);
    let label = container(text(selected.map_or("", |index| choices[index].label)).font(FORM_FONT).size(14).line_height(iced::Pixels(19.0)).color(p.text_main))
        .padding(Padding { top: 2.0, right: 24.0, bottom: 0.0, left: 17.0 })
        .align_y(Alignment::Center)
        .width(width)
        .height(SETTINGS_PICKER_HEIGHT);

    Element::new(SettingsPicker {
        id,
        control: stack![anim::settings_picker_chrome(width as f32, SETTINGS_PICKER_HEIGHT, p), label].into(),
        choices,
        actions,
        selected,
        palette: p,
        menu_style: Box::new(move |_| iced::widget::overlay::menu::Style {
            background: Background::Color(p.raised),
            border: border::rounded(3).width(1).color(p.border),
            text_color: p.text_main,
            selected_text_color: p.on_accent,
            selected_background: Background::Color(p.accent),
            shadow: iced::Shadow::default(),
        }),
    })
}

fn step_picker(current: Option<usize>, len: usize, down: bool) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match (current, down) {
        (Some(index), true) => (index + 1).min(last),
        (Some(index), false) => index.saturating_sub(1),
        (None, true) => 0,
        (None, false) => last,
    })
}

fn matching_picker_option(
    labels: &[SettingsPickerChoice],
    current: Option<usize>,
    prefix: &str,
    cycle: bool,
) -> Option<usize> {
    let start = if cycle { current.map_or(0, |index| index + 1) } else { current.unwrap_or(0) };
    labels.iter().cycle().skip(start).take(labels.len())
        .find(|option| option.label.to_lowercase().starts_with(prefix))
        .map(|option| option.index)
}

fn settings_picker_popup_position(anchor: Rectangle, viewport: Size, size: Size) -> iced::Point {
    let below = anchor.y + anchor.height;
    let space_below = viewport.height - below;
    let preferred_y = if size.height <= space_below || space_below >= anchor.y {
        below
    } else {
        anchor.y - size.height
    };
    iced::Point::new(
        anchor.x.clamp(0.0, (viewport.width - size.width).max(0.0)),
        preferred_y.clamp(0.0, (viewport.height - size.height).max(0.0)),
    )
}

struct SettingsPickerPopup<'a> {
    menu: overlay::Element<'a, Message, Theme, Renderer>,
    anchor: Rectangle,
    open: &'a std::cell::Cell<bool>,
}

impl overlay::Overlay<Message, Theme, Renderer> for SettingsPickerPopup<'_> {
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        let limits = Size::new(bounds.width.max(self.anchor.x + self.anchor.width.min(bounds.width)), bounds.height);
        let node = self.menu.as_overlay_mut().layout(renderer, limits);
        let position = settings_picker_popup_position(self.anchor, bounds, node.size());
        node.move_to(position)
    }

    fn update(
        &mut self, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>,
    ) {
        if matches!(event, iced::Event::Mouse(mouse::Event::ButtonPressed(_)) | iced::Event::Touch(iced::touch::Event::FingerPressed { .. })) {
            if !cursor.is_over(layout.bounds()) {
                self.open.set(false);
                shell.request_redraw();
                if cursor.is_over(self.anchor) {
                    shell.capture_event();
                }
                return;
            }
            if let iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
                if let Some(position) = cursor.position() {
                    // Iced Menu выбирает последний подсвеченный пункт, а не позицию клика.
                    self.menu.as_overlay_mut().update(
                        &iced::Event::Mouse(mouse::Event::CursorMoved { position }),
                        layout, cursor, renderer, clipboard, shell,
                    );
                }
            }
        }
        self.menu.as_overlay_mut().update(event, layout, cursor, renderer, clipboard, shell);
        if matches!(event, iced::Event::Mouse(mouse::Event::WheelScrolled { .. })) {
            shell.capture_event();
        }
    }

    fn mouse_interaction(&self, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer) -> mouse::Interaction {
        self.menu.as_overlay().mouse_interaction(layout, cursor, renderer)
    }

    fn draw(&self, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor) {
        self.menu.as_overlay().draw(renderer, theme, style, layout, cursor);
    }
}

impl<const N: usize> Widget<Message, Theme, Renderer> for SettingsPicker<N> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<SettingsPickerState>() }
    fn state(&self) -> tree::State {
        tree::State::new(SettingsPickerState { identity: Some(self.id.clone()), ..Default::default() })
    }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.control)] }
    fn size(&self) -> Size<Length> { self.control.as_widget().size() }

    fn diff(&self, tree: &mut Tree) {
        tree.children[0].diff(&self.control);
        let state = tree.state.downcast_mut::<SettingsPickerState>();
        if state.identity.as_ref() != Some(&self.id) {
            *state = SettingsPickerState { identity: Some(self.id.clone()), ..Default::default() };
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.control.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self, tree: &mut Tree, layout: Layout<'_>, _: &Renderer, operation: &mut dyn Operation,
    ) {
        if N > 0 {
            operation.focusable(Some(&self.id), layout.bounds(), tree.state.downcast_mut::<SettingsPickerState>());
        }
    }

    fn update(
        &mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        use iced::keyboard::{key::Named, Key, Modifiers};
        let state = tree.state.downcast_mut::<SettingsPickerState>();
        match event {
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | iced::Event::Touch(iced::touch::Event::FingerPressed { .. })
                if N > 0 && !shell.is_event_captured()
                    && cursor.is_over(layout.bounds()) && cursor.is_over(*viewport) =>
            {
                state.identity = Some(self.id.clone());
                state.focused = true;
                state.open.set(!state.open.get());
                state.highlighted = self.selected;
                state.typed.clear();
                shell.publish(Message::FocusSettingsPicker(self.id.clone()));
                shell.capture_event();
                shell.request_redraw();
            }
            iced::Event::Mouse(mouse::Event::ButtonPressed(_)) | iced::Event::Touch(iced::touch::Event::FingerPressed { .. })
            | iced::Event::Window(iced::window::Event::Unfocused) => {
                state.focused = false;
                state.reveal = false;
                state.open.set(false);
                if state.focus_motion.value > 0.0 {
                    shell.request_redraw();
                }
            }
            iced::Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if std::mem::take(&mut state.reveal) && state.focused {
                    let bounds = layout.bounds();
                    let top = bounds.y - viewport.y;
                    let delta = top.min(0.0) + (top + bounds.height - viewport.height).max(0.0);
                    if delta.abs() > f32::EPSILON {
                        shell.publish(Message::RevealSettingsPicker(delta));
                    }
                }
                let duration = if crate::animations_enabled() { 0.2 } else { 0.0 };
                if state.focus_motion.step_with(*now, f32::from(state.focused), duration, anim::css_ease) {
                    shell.request_redraw();
                }
            }
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, repeat, .. })
                if N > 0 && state.focused && !shell.is_event_captured() =>
            {
                let open = state.open.get();
                let plain = !modifiers.intersects(Modifiers::CTRL | Modifiers::ALT | Modifiers::LOGO);
                let alt_arrow = *modifiers == Modifiers::ALT
                    && matches!(key, Key::Named(Named::ArrowDown | Named::ArrowUp));
                let mut next = None;
                match key.as_ref() {
                    Key::Named(Named::Tab) => {
                        if open {
                            state.open.set(false);
                            shell.request_redraw();
                        }
                        return;
                    }
                    Key::Named(Named::Escape) if open => state.open.set(false),
                    Key::Named(Named::F4) if plain => {
                        if !*repeat {
                            state.open.set(!open);
                            state.highlighted = self.selected;
                            state.typed.clear();
                        }
                    }
                    Key::Named(Named::ArrowDown | Named::ArrowUp) if alt_arrow => {
                        if !*repeat {
                            if open {
                                next = state.highlighted;
                            }
                            state.open.set(!open);
                            if !open {
                                state.highlighted = self.selected;
                            }
                        }
                    }
                    Key::Named(Named::Enter | Named::Space) if plain => {
                        if !*repeat {
                            if open {
                                next = state.highlighted;
                            } else {
                                state.highlighted = self.selected;
                                state.typed.clear();
                            }
                            state.open.set(!open);
                        }
                    }
                    Key::Named(Named::ArrowUp | Named::ArrowDown | Named::Home | Named::End) if plain => {
                        let current = if open { state.highlighted } else { self.selected };
                        next = match key.as_ref() {
                            Key::Named(Named::Home) => Some(0),
                            Key::Named(Named::End) => N.checked_sub(1),
                            _ => step_picker(current, N, matches!(key, Key::Named(Named::ArrowDown))),
                        };
                    }
                    Key::Character(value) if plain && !value.is_empty() => {
                        let now = std::time::Instant::now();
                        if state.last_type.is_none_or(|last| now.duration_since(last) > std::time::Duration::from_millis(700)) {
                            state.typed.clear();
                        }
                        state.last_type = Some(now);
                        let typed = value.to_lowercase();
                        let cycle = state.typed.is_empty() || state.typed == typed;
                        if cycle { state.typed = typed; } else { state.typed.push_str(&typed); }
                        let current = if open { state.highlighted } else { self.selected };
                        next = matching_picker_option(&self.choices, current, &state.typed, cycle);
                    }
                    _ if open => {}
                    _ => return,
                }
                if let Some(index) = next {
                    if state.open.get() {
                        state.highlighted = Some(index);
                    } else if Some(index) != self.selected {
                        shell.publish(self.actions[index].clone());
                    }
                }
                shell.capture_event();
                shell.request_redraw();
            }
            _ => {}
        }
        self.control.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn draw(
        &self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.control.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        let focus = tree.state.downcast_ref::<SettingsPickerState>().focus_motion.value;
        if focus > 0.0 {
            use renderer::Renderer as _;
            let bounds = layout.bounds();
            renderer.with_layer(*viewport, |renderer| {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: bounds.expand(2.0),
                        border: border::rounded(5).width(2.0).color(with_alpha(self.palette.accent, 0.20 * focus)),
                        ..Default::default()
                    },
                    Color::TRANSPARENT,
                );
            });
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: border::rounded(3).width(1.0).color(with_alpha(self.palette.accent, focus)),
                    ..Default::default()
                },
                Color::TRANSPARENT,
            );
        }
    }

    fn mouse_interaction(
        &self, _: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _: &Rectangle, _: &Renderer,
    ) -> mouse::Interaction {
        if N > 0 && cursor.is_over(layout.bounds()) { mouse::Interaction::Pointer } else { mouse::Interaction::None }
    }

    fn overlay<'b>(
        &'b mut self, tree: &'b mut Tree, layout: Layout<'b>, _: &Renderer,
        viewport: &Rectangle, translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        use iced::widget::overlay::menu::Menu;
        let SettingsPickerState { open, highlighted, menu, .. } = tree.state.downcast_mut::<SettingsPickerState>();
        if !open.get() {
            return None;
        }
        let bounds = layout.bounds();
        let anchor = Rectangle { x: bounds.x + translation.x, y: bounds.y + translation.y, ..bounds };
        if anchor.intersection(viewport).is_none() {
            open.set(false);
            return None;
        }
        let open = &*open;
        let actions = &self.actions;
        let menu = Menu::new(menu, &self.choices, highlighted, move |choice| {
            open.set(false);
            actions[choice.index].clone()
        }, None, &self.menu_style)
        .width(bounds.width)
        .padding(Padding { top: 9.25, right: 24.0, bottom: 9.25, left: 16.0 })
        .text_line_height(iced::Pixels(19.0))
        .font(FORM_FONT)
        .text_size(14);
        Some(overlay::Element::new(Box::new(SettingsPickerPopup {
            menu: menu.overlay(iced::Point::new(anchor.x, anchor.y), *viewport, anchor.height, Length::Shrink),
            anchor,
            open,
        })))
    }
}

#[cfg(test)]
mod settings_picker_tests {
    use super::{matching_picker_option, settings_picker_popup_position, step_picker, SettingsPickerChoice};
    use iced::{Point, Rectangle, Size};

    #[test]
    fn arrows_step_from_selected_and_stay_within_options() {
        assert_eq!(step_picker(Some(1), 3, true), Some(2));
        assert_eq!(step_picker(Some(2), 3, true), Some(2));
        assert_eq!(step_picker(Some(0), 3, false), Some(0));
        assert_eq!(step_picker(None, 3, false), Some(2));
        assert_eq!(step_picker(None, 0, true), None);
    }

    #[test]
    fn picker_popup_prefers_below_if_it_fits_and_stays_inside_the_window() {
        let window = Size::new(683.0, 467.0);
        let list = Size::new(180.0, 150.0);
        let anchor = Rectangle { x: 490.0, y: 242.0, width: 180.0, height: 37.0 };
        assert_eq!(settings_picker_popup_position(anchor, window, list), Point::new(490.0, 279.0));
        let lower = Rectangle { x: 530.0, y: 345.0, ..anchor };
        assert_eq!(settings_picker_popup_position(lower, window, list), Point::new(503.0, 195.0));
    }

    #[test]
    fn picker_typeahead_cycles_matches_and_matches_cyrillic_prefixes() {
        let choices = [
            SettingsPickerChoice { index: 0, label: "Классический" },
            SettingsPickerChoice { index: 1, label: "Короткий" },
            SettingsPickerChoice { index: 2, label: "New" },
        ];
        assert_eq!(matching_picker_option(&choices, Some(0), "к", true), Some(1));
        assert_eq!(matching_picker_option(&choices, Some(1), "к", true), Some(0));
        assert_eq!(matching_picker_option(&choices, Some(0), "кор", false), Some(1));
        assert_eq!(matching_picker_option(&choices, Some(0), "не", false), None);
    }
}

fn transparent_input_style(
    p: DeckPalette,
    _theme: &Theme,
    status: text_input::Status,
) -> text_input::Style {
    let icon_color = if matches!(status, text_input::Status::Focused { .. }) {
        p.text_main
    } else {
        p.text_sub
    };
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: border::rounded(0).width(0).color(Color::TRANSPARENT),
        icon: icon_color,
        placeholder: p.text_dim,
        value: p.text_main,
        selection: with_alpha(p.accent, 0.32),
    }
}


fn transparent_volume_slider(_theme: &Theme, _status: slider::Status) -> slider::Style {
    let transparent = Background::Color(Color::TRANSPARENT);
    slider::Style {
        rail: slider::Rail {
            backgrounds: (transparent, transparent),
            width: 6.0,
            border: border::rounded(3.0),
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 5.0 },
            background: transparent,
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}

fn context_menu_label_width(label: &str) -> f32 {
    use iced::advanced::text::{Paragraph, Renderer, Text};
    type MenuLabel = <iced::Renderer as Renderer>::Paragraph;
    MenuLabel::with_text(Text {
        content: label,
        size: iced::Pixels(14.0),
        font: Font::DEFAULT,
        bounds: iced::Size::new(f32::INFINITY, 34.0),
        line_height: Default::default(),
        align_x: Default::default(),
        align_y: iced::alignment::Vertical::Center,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
    })
    .min_width()
}

pub(super) fn context_menu_progress(progress: f32, entering: bool, elapsed: f32, duration: f32) -> f32 {
    let step = elapsed / duration;
    if entering { (progress + step).min(1.0) } else { (progress - step).max(0.0) }
}

fn context_menu_ease_out(progress: f32) -> f32 {
    if progress <= 0.0 || progress >= 1.0 {
        return progress.clamp(0.0, 1.0);
    }
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..12 {
        let t = (low + high) * 0.5;
        let x = t * t * (1.74 - 0.74 * t);
        if x < progress {
            low = t;
        } else {
            high = t;
        }
    }
    let t = (low + high) * 0.5;
    t * t * (3.0 - 2.0 * t)
}

fn context_menu_transform(bounds: Rectangle, opacity: f32) -> iced::Transformation {
    menu_transform(bounds, opacity, 5.0 * (0.95 + 0.05 * opacity), 0.05)
}

fn menu_transform(bounds: Rectangle, opacity: f32, rise: f32, shrink: f32) -> iced::Transformation {
    let remaining = 1.0 - opacity;
    let scale = 1.0 - shrink * remaining;
    let center = bounds.center();
    iced::Transformation::translate(center.x, center.y - rise * remaining)
        * iced::Transformation::scale(scale)
        * iced::Transformation::translate(-center.x, -center.y)
}

fn context_submenu_opens_left(entry_right: f32, viewport_width: f32) -> bool {
    viewport_width - entry_right < 200.0
}

fn menu_alpha(color: Color, opacity: f32) -> Color {
    with_alpha(color, color.a * opacity)
}

fn context_menu_divider(mut p: DeckPalette, opacity: f32) -> Element<'static, Message> {
    p.border = menu_alpha(p.border, opacity);
    deck_menu_divider(p, 6.0)
}

#[derive(Default)]
struct SourceTabState {
    shape: Option<Shape>,
    active: anim::Motion,
    opacity: anim::Motion,
}

struct SourceTabBg {
    shape: Shape,
    color: Color,
    bg: Color,
    active: bool,
    icon_color: std::rc::Rc<std::cell::Cell<Color>>,
}

fn source_tab_opacity(active: bool, hovered: bool) -> f32 {
    if hovered { 0.75 } else if active { 1.0 } else { 0.35 }
}

fn source_tab_color(color: Color, active: f32, opacity: f32) -> Color {
    let gray = 0.213 * color.r + 0.715 * color.g + 0.072 * color.b;
    let original = anim::blend(Color::from_rgb(gray, gray, gray), color, active);
    menu_alpha(original, opacity)
}

pub(crate) fn source_pill<M: Clone + 'static>(
    p: DeckPalette, shape: Shape, color: Color, label: &'static str, active: bool, msg: M,
) -> Element<'static, M> {
    let icon_color = std::rc::Rc::new(std::cell::Cell::new(color));
    let bg = canvas::Canvas::new(SourceTabBg {
        shape, color, bg: p.row_highlight(true), active, icon_color: icon_color.clone(),
    }).width(Fill).height(Fill);
    let glyph = crate::glyph::reactive_icon(shape, 25.0, move || (icon_color.get(), 15.0));
    let btn = button(stack![bg, container(glyph).center(Fill)].width(Fill).height(Fill))
        .width(29)
        .height(25)
        .padding(0)
        .on_press(msg)
        .style(|_, _| button::Style::default());
    tip(p, btn, label)
}

impl<M> canvas::Program<M> for SourceTabBg {
    type State = SourceTabState;

    fn update(
        &self, state: &mut Self::State, event: &canvas::Event, bounds: Rectangle, cursor: mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        let active = f32::from(self.active);
        let opacity = source_tab_opacity(self.active, cursor.is_over(bounds));
        if state.shape != Some(self.shape) {
            state.shape = Some(self.shape);
            state.active = anim::Motion::at(active);
            state.opacity = anim::Motion::at(source_tab_opacity(self.active, false));
        }
        let redraw = if let canvas::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let duration = if crate::animations_enabled() { 0.15 } else { 0.0 };
            let changing = state.active.step_with(*now, active, duration, anim::css_ease);
            state.opacity.step_with(*now, opacity, duration, anim::css_ease) || changing
        } else {
            state.active.value != active || state.opacity.value != opacity
        };
        redraw.then(canvas::Action::request_redraw)
    }

    fn draw(
        &self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle, cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let (active, opacity) = if state.shape == Some(self.shape) {
            (state.active.value, state.opacity.value)
        } else {
            (f32::from(self.active), source_tab_opacity(self.active, cursor.is_over(bounds)))
        };
        self.icon_color.set(source_tab_color(self.color, active, opacity));
        if active <= 0.0 {
            return Vec::new();
        }
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill(
            &canvas::Path::rounded_rectangle(iced::Point::ORIGIN, bounds.size(), 2.0.into()),
            source_tab_color(self.bg, active, active * opacity),
        );
        vec![frame.into_geometry()]
    }
}

#[test]
fn radio_source_hover_affects_both_active_and_disabled_segments() {
    assert_eq!(source_tab_opacity(true, true), 0.75);
    assert_eq!(source_tab_opacity(false, true), 0.75);
    let brand = Color::from_rgb(1.0, 0.3, 0.0);
    let idle = source_tab_color(brand, 0.0, source_tab_opacity(false, false));
    assert_eq!(idle.r, idle.g);
    assert_eq!(idle.b, idle.g);
    assert_eq!(idle.a, 0.35);
    assert_eq!(source_tab_color(brand, 1.0, source_tab_opacity(true, false)), brand);
}

struct RowHover {
    color: Color,
    radius: f32,
    progress: std::rc::Rc<std::cell::Cell<f32>>,
    active: bool,
    motion: bool,
}

impl canvas::Program<Message> for RowHover {
    type State = anim::Motion;

    fn update(
        &self,
        state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let target = f32::from(self.active || cursor.is_over(bounds));
        if let canvas::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let duration = if self.motion { 0.2 } else { 0.0 };
            let running = state.step_with(*now, target, duration, anim::css_ease);
            self.progress.set(state.value);
            running.then(canvas::Action::request_redraw)
        } else if (target - state.value).abs() > f32::EPSILON {
            Some(canvas::Action::request_redraw())
        } else {
            None
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        self.progress.set(state.value);
        if state.value <= 0.0 {
            return Vec::new();
        }
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill(
            &canvas::Path::rounded_rectangle(iced::Point::ORIGIN, bounds.size(), self.radius.into()),
            menu_alpha(self.color, state.value),
        );
        vec![frame.into_geometry()]
    }
}

fn profile_button<'a>(
    inner: Element<'a, Message>, action: Message, height: f32, padding: [u16; 2],
    color: Color, highlight: Color, radius: f32,
) -> Element<'a, Message> {
    let backdrop = canvas::Canvas::new(RowHover {
        color: highlight,
        radius,
        progress: Default::default(),
        active: false,
        motion: crate::animations_enabled(),
    }).width(Fill).height(Fill);
    let content = container(inner).padding(padding).width(Fill).center_y(Fill);
    button(stack![backdrop, content].width(Fill).height(Fill))
        .width(Fill)
        .height(height)
        .padding(0)
        .on_press(action)
        .style(move |_, _| button::Style { text_color: color, ..Default::default() })
        .into()
}

fn context_hover_button<'a>(
    content: impl FnOnce(std::rc::Rc<std::cell::Cell<f32>>) -> Element<'a, Message>,
    p: DeckPalette,
    action: Message,
    danger: bool,
    active: bool,
    opacity: f32,
    motion: bool,
    height: f32,
) -> Element<'a, Message> {
    let progress = std::rc::Rc::new(std::cell::Cell::new(0.0));
    let highlight = if danger { with_alpha(p.danger, 0.15) } else { p.row_highlight(active) };
    let chrome = canvas::Canvas::new(RowHover {
        color: menu_alpha(highlight, opacity),
        radius: 3.0,
        progress: progress.clone(),
        active,
        motion,
    })
    .width(Fill)
    .height(height);
    let content = container(content(progress.clone())).width(Fill).center_y(height).padding([0, 12]);
    button(stack![chrome, content])
        .width(Fill)
        .height(height)
        .padding(0)
        .on_press(action)
        .style(move |_, _| button::Style {
            text_color: menu_alpha(
                anim::blend(p.text_main, if danger { p.danger } else { p.accent }, progress.get()),
                opacity,
            ),
            ..Default::default()
        })
        .into()
}

// Подменю продолжает рисоваться при уходе курсора, но перестает принимать события.
struct ContextMenuSurface<'a> {
    content: Element<'a, Message>,
    interactive: bool,
    generation: Option<u64>,
    opening: Option<MenuOpening>,
}

#[derive(Clone, Copy)]
enum MenuOpening {
    Context(f32),
    Profile(f32),
    Equalizer(f32),
}

struct ContextMenuSurfaceState(Option<u64>);

impl ContextMenuSurface<'_> {
    fn transform(&self, layout: Layout<'_>) -> iced::Transformation {
        match self.opening {
            Some(MenuOpening::Context(opacity)) if opacity < 1.0 => layout.children().nth(1)
                .and_then(|layer| layer.children().next())
                .map(|panel| context_menu_transform(panel.bounds(), opacity))
                .unwrap_or(iced::Transformation::IDENTITY),
            Some(MenuOpening::Profile(opacity)) if opacity < 1.0 => menu_transform(layout.bounds(), opacity, 10.0, 0.05),
            Some(MenuOpening::Equalizer(t)) if t < 1.0 => menu_transform(layout.bounds(), t, 8.0, 0.03),
            _ => iced::Transformation::IDENTITY,
        }
    }
}

impl Widget<Message, Theme, Renderer> for ContextMenuSurface<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<ContextMenuSurfaceState>() }

    fn state(&self) -> tree::State { tree::State::new(ContextMenuSurfaceState(self.generation)) }

    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<ContextMenuSurfaceState>();
        if state.0 == self.generation {
            tree.children[0].diff(&self.content);
        } else {
            state.0 = self.generation;
            tree.children[0] = Tree::new(&self.content);
        }
    }

    fn size(&self) -> Size<Length> { self.content.as_widget().size() }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation,
    ) {
        if self.interactive && matches!(self.opening, Some(MenuOpening::Profile(_) | MenuOpening::Equalizer(_))) {
            self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
        }
    }

    fn update(
        &mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if self.generation.is_some() && matches!(event, iced::Event::Keyboard(_)) {
            shell.capture_event();
            return;
        }
        if self.interactive || matches!(event, iced::Event::Window(iced::window::Event::RedrawRequested(_))) {
            let transform = self.transform(layout);
            let inverse = transform.inverse();
            let cursor = if self.interactive { cursor * inverse } else { mouse::Cursor::Unavailable };
            let local = (transform != iced::Transformation::IDENTITY).then(|| {
                use iced::touch::Event::{FingerPressed, FingerMoved, FingerLifted, FingerLost};
                let mut local = event.clone();
                match &mut local {
                    iced::Event::Mouse(mouse::Event::CursorMoved { position })
                    | iced::Event::Touch(FingerPressed { position, .. } | FingerMoved { position, .. }
                        | FingerLifted { position, .. } | FingerLost { position, .. }) => *position = *position * inverse,
                    _ => {}
                }
                local
            });
            self.content.as_widget_mut().update(
                &mut tree.children[0], local.as_ref().unwrap_or(event), layout, cursor, renderer, clipboard, shell, &(*viewport * inverse),
            );
        }
    }

    fn mouse_interaction(
        &self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.interactive {
            let inverse = self.transform(layout).inverse();
            self.content.as_widget().mouse_interaction(
                &tree.children[0], layout, cursor * inverse, &(*viewport * inverse), renderer,
            )
        } else {
            mouse::Interaction::None
        }
    }

    fn overlay<'b>(
        &'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if !matches!(self.opening, Some(MenuOpening::Equalizer(_))) { return None; }
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }

    fn draw(
        &self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let transform = self.transform(layout);
        let cursor = if self.interactive { cursor } else { mouse::Cursor::Unavailable };
        let draw = |renderer: &mut Renderer| {
            let inverse = transform.inverse();
            self.content.as_widget().draw(
                &tree.children[0], renderer, theme, style, layout, cursor * inverse, &(*viewport * inverse),
            );
        };
        if transform == iced::Transformation::IDENTITY {
            draw(renderer);
        } else {
            renderer.with_transformation(transform, draw);
        }
    }
}

fn playback_menu_items<'a>(
    mut items: iced::widget::Column<'a, Message>,
    p: DeckPalette,
    lang: Language,
    track: &Track,
    source: TrackMenuSource,
    can_move_next: bool,
    width: &std::cell::Cell<f32>,
    opacity: f32,
    motion: bool,
    height: f32,
) -> iced::widget::Column<'a, Message> {
    let now = match source {
        TrackMenuSource::Queue(id) => Message::Select(id),
        TrackMenuSource::NowPlaying(entry) => Message::RestartTrack(entry),
        TrackMenuSource::Suggested(index) => Message::PlaySuggested(index, track.id.clone()),
        _ => Message::Add(track.clone(), true),
    };
    let next = match source {
        TrackMenuSource::Queue(id) => Message::QueuePlayNext(id),
        _ => Message::PlayNext(track.clone()),
    };
    let add = (!matches!(source, TrackMenuSource::Queue(_)))
        .then(|| (Shape::Plus, "player.add_to_queue", Message::Add(track.clone(), false)));
    for (shape, label, action) in std::iter::once((Shape::Play, "player.play_now", now))
        .chain(can_move_next.then_some((Shape::ListVideo, "player.play_next", next))).chain(add)
    {
        let label = tr(lang, label);
        width.set(width.get().max(context_menu_label_width(label)));
        items = items.push(context_menu_sibling(context_menu_item(p, shape, label, false, action, opacity, motion, height)));
    }
    items
}

fn deck_popover_style(p: DeckPalette, radius: f32, shadow: f32) -> container::Style {
    container::Style {
        shadow: iced::Shadow {
            color: with_alpha(Color::BLACK, shadow),
            offset: iced::Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
        ..scrim_box(p.popover(), p.border, radius)
    }
}

fn menu_surface_style(p: DeckPalette, radius: f32, shadow: f32) -> container::Style {
    let mut style = deck_popover_style(p, radius, shadow);
    // В CSS фон остается под границей, а шейдер iced подмешивает ее вместо фона.
    style.border.color = anim::blend(p.popover(), Color::WHITE, p.border.a);
    style
}

fn deck_menu_divider(p: DeckPalette, inset: f32) -> Element<'static, Message> {
    container(settings_divider(p)).padding([4.0, inset]).into()
}

fn context_menu_item<'a>(
    p: DeckPalette,
    shape: Shape,
    label: impl iced::advanced::text::IntoFragment<'a>,
    danger: bool,
    msg: Message,
    opacity: f32,
    motion: bool,
    height: f32,
) -> Element<'a, Message> {
    let content = move |progress| {
        row![
            crate::glyph::context_menu_icon(
                shape,
                progress,
                menu_alpha(p.text_main, 0.7 * opacity),
                menu_alpha(if danger { p.danger } else { p.accent }, opacity),
                16.0,
            ),
            container(oneline_inherit(label, 14, Font::DEFAULT)).width(Fill).clip(true),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
    };
    context_hover_button(content, p, msg, danger, false, opacity, motion, height)
}

fn context_menu_sibling(item: Element<'_, Message>) -> Element<'_, Message> {
    mouse_area(item).on_enter(Message::ContextMenuPlaylistSibling).into()
}

fn context_popover_style(p: DeckPalette, shadow: f32, opacity: f32) -> container::Style {
    let mut style = menu_surface_style(p, 5.0, shadow);
    style.background = Some(Background::Color(menu_alpha(p.popover(), opacity)));
    style.border.color = menu_alpha(style.border.color, opacity);
    style.shadow.color = menu_alpha(style.shadow.color, opacity);
    style.shadow.blur_radius = 32.0;
    style
}

impl Deck {
    pub fn view(&self) -> Element<'_, Message> {
        let cover_rgb = self.track()
            .and_then(|track| self.cache.get(&track.id))
            .and_then(|picture| picture.cover_rgb);
        let p = self.prefs.appearance.palette().with_cover_rgb(cover_rgb);
        let mut metrics = self.prefs.appearance.metrics(self.width, self.sidebar_collapsed);
        metrics.right_panel_width -= 1.0;
        let top = self.header(metrics, p);
        let immersive = self.page == Page::MyWave;

        let right_anim = if immersive { 0.0 } else { self.right_panel_anim };
        let right_open = !immersive && (self.right_panel_visible || right_anim > 0.01);
        let mut main_row = row![self.center(p, metrics)].width(Fill).height(Fill);
        if right_open && !metrics.right_panel_overlay {
            main_row = main_row.push(vertical_hairline(p)).push(self.right_sidebar(metrics, p, right_anim, self.smooth_wheel_enabled()));
        }
        let mut main = stack![main_row].width(Fill).height(Fill);
        if right_open && metrics.right_panel_overlay {
            main = main.push(
                container(iced::widget::opaque(
                    row![vertical_hairline(p), self.right_sidebar(metrics, p, right_anim, self.smooth_wheel_enabled())],
                ))
                    .width(Fill)
                    .height(Fill)
                    .align_right(Fill),
            );
        }

        let content = row![self.sidebar_lazy(metrics, p), vertical_hairline(p), main]
            .spacing(0)
            .height(Fill);
        let mut shell = column![top, content].spacing(0);

        if !self.runtime_status.all_ready() && !self.runtime_banner_dismissed {
            shell = shell.push(self.runtime_banner(p));
        }

        if let Some(err) = &self.notice {
            shell = shell.push(
                container(
                    row![
                        container(text(err.as_str()).size(13).color(p.danger))
                            .width(Fill)
                            .max_height(48)
                            .clip(true),
                        control(p, Shape::Cross, tr(self.prefs.appearance.language, "action.dismiss"), Some(Message::Dismiss), false, 26),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .width(Fill)
                .padding([4, 14])
                .style(move |_| panel(p, 0.55, 0.0)),
            );
        }

        if !immersive {
            shell = shell.push(self.footer(metrics, p));
        }
        let shell = shell.width(Fill).height(Fill);

        // Base color underneath smooth crossfaded ambient cover wash
        let base_bg = container(Space::new().width(Fill).height(Fill))
            .width(Fill)
            .height(Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(p.floor)),
                ..Default::default()
            });

        let mut background = stack![base_bg].width(Fill).height(Fill);

        if self.prefs.ambient {
            let fade = ease_in_out(self.ambient_fade);
            if fade < 1.0 {
                if let Some(prev) = self.ambient_prev.as_ref() {
                    background = background.push(
                        image(prev)
                            .scale(1.3_f32)
                            .content_fit(ContentFit::Cover)
                            .opacity(0.48_f32 * (1.0 - fade))
                            .width(Fill)
                            .height(Fill),
                    );
                }
            }
            if let Some(ambient) = self
                .track()
                .and_then(|t| self.cache.get_ambient(&t.id))
            {
                background = background.push(
                    image(ambient)
                        .scale(1.3_f32)
                        .content_fit(ContentFit::Cover)
                        .opacity(0.48_f32 * fade)
                        .width(Fill)
                        .height(Fill),
                );
            }
        }

        let mut layers = shell_layers(background, shell);

        if !immersive {
            let time_at_cursor = self.prefs.appearance.playback_time == PlaybackTimeMode::Tooltip;
            let rail_height = if time_at_cursor { 58 } else { 28 };
            let rail_overlay = container(self.seek(rail_height, Some((p, time_at_cursor))))
                .width(Fill)
                .height(Fill)
                .padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: (metrics.player_height - 14.0).max(0.0),
                    left: 0.0,
                })
                .align_bottom(Fill);
            layers = layers.push(rail_overlay);
        }

        if let Some(dropdown) = self.search_suggestions_overlay(metrics, p) {
            layers = layers.push(dropdown);
        }
        if self.user_menu_open {
            layers = layers.push(self.user_menu_overlay(metrics, p));
        }
        if self.eq_open || self.page == Page::Equalizer {
            layers = layers.push(self.equalizer_popover_overlay(metrics, p));
        }
        if self.volume_input_open {
            layers = layers.push(self.volume_input_overlay(metrics, p));
        }
        if let Some(menu) = self.context_menu.as_ref() {
            layers = layers.push(self.context_menu_overlay(menu, p));
        }
        if self.page == Page::History && self.discovery.history_charts_open {
            let album_id = self.current_album_id();
            layers = layers.push(crate::discovery_view::history_charts(
                &self.discovery, p, self.prefs.appearance.language, self.width, self.height,
                &|id| self.cache.get(id),
                crate::discovery_view::ChartPlayback {
                    track_id: self.track().map(|track| track.id.as_str()),
                    album_id: album_id.as_deref(),
                    playing: self.phase == Phase::Playing,
                },
            ).map(Message::Discovery));
        }
        if let Some(viewer) = self.cover_viewer.as_ref() {
            layers = layers.push(self.cover_viewer_overlay(viewer, p));
        }
        if self.creating_playlist {
            layers = layers.push(self.create_playlist_overlay(p));
        }
        if let Some(action) = self.settings_confirm {
            layers = layers.push(self.confirm_settings_overlay(p, action));
        }
        if let Some(browsers) = &self.browser_picker {
            layers = layers.push(self.browser_overlay(p, browsers));
        }
        if let Some(toast) = self.toast.as_ref() {
            layers = layers.push(self.toast_overlay(toast, p));
        }

        if !self.maximized && self.background_shortcuts_enabled() {
            layers = layers.push(canvas::Canvas::new(ResizeFrame {
                scale: self.prefs.appearance.interface_scale.factor(),
                title_height: metrics.title_height,
            }).width(Fill).height(Fill));
        }
        layers.into()
    }

    fn settings_action(&self, p: DeckPalette, action: crate::SettingsAction, label: &'static str, danger: bool) -> Element<'static, Message> {
        use crate::SettingsAction::*;
        let enabled = !self.restoring_overrides || !matches!(action, RestoreOverrides | ResetOverrides);
        button(text(label).size(14))
            .padding([10, 19])
            .on_press_maybe(enabled.then_some(Message::ConfirmSettings(Some(action))))
            .style(move |_, status| {
                if !danger { return action_style(p, false, false, status); }
                let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: Some(with_alpha(p.danger, if active { 0.30 } else { 0.20 }).into()),
                    border: border::rounded(4).width(1).color(with_alpha(p.danger, 0.50)),
                    text_color: p.danger,
                    ..Default::default()
                }
            })
            .into()
    }

    fn browser_overlay<'a>(&'a self, p: DeckPalette, picker: &'a crate::browser::Picker) -> Element<'a, Message> {
        let lang = self.prefs.appearance.language;
        let mut choices = column![].spacing(4);
        let browsers = picker.entries.as_deref().unwrap_or(&[]);
        for (index, browser) in browsers.iter().enumerate() {
            let selected = self.prefs.sc_browser.as_ref().map_or(browser.default, |path| path == &browser.path);
            let mode = if !crate::sc_oauth::enabled() && crate::browser::external(&browser.path) { "settings.sc_website" } else { "settings.sc_automatic" };
            let title = if browser.default {
                format!("{} ({})", browser.name, tr(lang, "settings.sc_default"))
            } else {
                browser.name.to_owned()
            };
            let action = Message::SoundCloudBrowserPicked(Some(browser.path.clone()));
            let row = choice::choice_row(p, title, tr(lang, mode), browser.icon.as_ref(), selected, action.clone());
            choices = choices.push(crate::focus_button::control_for(row, crate::browser::row_id(index), action, p.accent, true));
        }
        let list = if picker.entries.is_none() {
            anim::spinner(18.0, p.accent, self.anim_phase)
        } else if browsers.is_empty() {
            text(tr(lang, "settings.sc_missing")).size(14).color(p.text_sub).into()
        } else {
            crate::wheel_scroll::smooth(scrollable(choices)
                .id(iced::widget::Id::new(crate::browser::LIST_ID))
                .height(Length::Shrink)
                .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::new().width(4).scroller_width(4)))
                .style(move |t, s| thin_scrollbar_style(p, t, s)), false)
        };
        let cancel = button(text(tr(lang, "action.cancel")).size(14)).padding([8, 20])
            .on_press(Message::CloseBrowserPicker)
            .style(move |_, status| action_style(p, false, false, status));
        let cancel = crate::focus_button::control_for(cancel.into(), crate::browser::row_id(browsers.len()),
            Message::CloseBrowserPicker, p.accent, true);
        self.dialog_overlay(p, column![
            text(tr(lang, "settings.sc_choose")).size(19).font(MEDIUM).color(p.text_main),
            container(list).max_height((self.height - 185.0).clamp(72.0, 360.0)),
            container(cancel).align_x(iced::alignment::Horizontal::Right).width(Fill),
        ].spacing(14).into(), 0.0, Message::CloseBrowserPicker)
    }

    fn confirm_settings_overlay(&self, p: DeckPalette, action: crate::SettingsAction) -> Element<'_, Message> {
        use crate::SettingsAction::*;
        let lang = self.prefs.appearance.language;
        let key = match action {
            ClearLikes => "privacy.confirm_likes",
            ClearHistory => "privacy.confirm_history",
            RestoreOverrides => "privacy.confirm_restore",
            ResetOverrides => "privacy.confirm_reset",
            SyncSoundCloudLocal(_) => "settings.sc_local_sync_confirm",
        };
        let cancel = button(text(tr(lang, "action.cancel")).size(14))
            .padding([10, 20]).on_press(Message::ConfirmSettings(None))
            .style(move |_, status| action_style(p, false, false, status));
        let confirm = button(text("OK").size(14).font(STRONG))
            .padding([10, 20]).on_press(Message::AcceptSettings)
            .style(move |_, status| {
                let mut style = action_style(p, false, true, status);
                if !matches!(action, RestoreOverrides | SyncSoundCloudLocal(_)) {
                    style.background = Some(with_alpha(p.danger, if status == button::Status::Hovered { 0.85 } else { 1.0 }).into());
                    style.text_color = p.base;
                }
                style
            });
        self.dialog_overlay(p, column![
            text(tr(lang, key)).size(16).color(p.text_main),
            row![space(), cancel, confirm].spacing(12),
        ].spacing(20).into(), 0.0, Message::ConfirmSettings(None))
    }

    fn create_playlist_overlay(&self, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let (title, placeholder) = match (self.renaming_playlist.is_some(), lang) {
            (false, Language::En) => ("Create New Playlist", "Enter playlist title..."),
            (false, Language::Ru) => ("Создать плейлист", "Введите название плейлиста..."),
            (true, Language::En) => ("Rename Playlist", "Enter playlist title..."),
            (true, Language::Ru) => ("Переименовать плейлист", "Введите название плейлиста..."),
        };
        let can_submit = !self.new_playlist_name.trim().is_empty();
        let opening = 1.0 - self.sidebar_overlay_anim;
        let opening = opening * opening * opening;
        let input = text_input(placeholder, &self.new_playlist_name)
            .id(playlist_dialog_input_id())
            .on_input(Message::NewPlaylistName)
            .on_submit_maybe(can_submit.then_some(Message::CreatePlaylist))
            .padding([12, 16])
            .size(14)
            .style(move |theme, status| {
                let mut style = transparent_input_style(p, theme, status);
                style.border = border::rounded(4).width(1).color(match status {
                    text_input::Status::Focused { .. } => p.accent,
                    _ => p.border,
                });
                style
            });
        let cancel = button(text(tr(lang, "action.cancel")).size(14))
            .padding([10, 20])
            .on_press(Message::ToggleCreatePlaylist)
            .style(move |_, status| action_style(p, false, false, status));
        let accept = button(text("OK").size(14).font(STRONG))
            .padding([10, 20])
            .on_press_maybe(can_submit.then_some(Message::CreatePlaylist))
            .style(move |_, status| {
                let disabled = matches!(status, button::Status::Disabled);
                button::Style {
                    background: Some(with_alpha(p.accent, if disabled { 0.4 } else { 1.0 }).into()),
                    border: border::rounded(4),
                    text_color: p.base,
                    ..Default::default()
                }
            });
        self.dialog_overlay(p, column![
            text(title).size(18).font(STRONG).color(p.text_main),
            input,
            row![space(), cancel, accept].spacing(12),
        ].spacing(16).into(), opening, Message::ToggleCreatePlaylist)
    }

    fn dialog_overlay<'a>(&self, p: DeckPalette, content: Element<'a, Message>, opening: f32, close: Message) -> Element<'a, Message> {
        let dialog = mouse_area(
            container(content)
            .width(Fill)
            .max_width(400.0 - 40.0 * opening)
            .padding(24)
            .style(move |_| scrim_box(p.sheet(), with_alpha(Color::WHITE, 0.1), 7.0)),
        )
        .on_press(Message::PlaylistDialogSurface);
        let backdrop = mouse_area(
            container(Space::new()).width(Fill).height(Fill).style(move |_| container::Style {
                background: Some(with_alpha(Color::BLACK, 0.6 * (1.0 - opening)).into()),
                ..Default::default()
            }),
        )
        .interaction(mouse::Interaction::Idle)
        .on_press(close)
        .on_right_press(Message::PlaylistDialogSurface)
        .on_scroll(|_| Message::PlaylistDialogSurface);
        stack![backdrop, container(dialog)
            .padding(Padding { top: 20.0 * opening, ..Padding::ZERO })
            .center(Fill)]
        .into()
    }

    fn volume_input_overlay(&self, metrics: ShellMetrics, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let label = match lang {
            Language::En => "Volume %",
            Language::Ru => "Громкость %",
        };
        let input = text_input("0-100", &self.volume_input_text)
            .id(volume_input_id())
            .on_input(Message::VolumeInputChanged)
            .on_submit(Message::SubmitVolumeInput)
            .padding([4, 8])
            .size(13)
            .width(Fill)
            .align_x(iced::alignment::Horizontal::Center)
            .style(move |_, status| {
                let focused = matches!(status, text_input::Status::Focused { .. });
                text_input::Style {
                    background: Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.3)),
                    border: border::rounded(2)
                        .width(1)
                        .color(if focused { p.accent } else { p.border }),
                    icon: p.text_sub,
                    placeholder: p.text_dim,
                    value: p.text_main,
                    selection: with_alpha(p.accent, 0.32),
                }
            });

        let rail_width = volume_rail_width(self.width) as f32;
        let control_width = 34.0 + 8.0 + rail_width + 2.0 * crate::seek::VOLUME_RAIL_INSET as f32;
        let card_width = control_width.clamp(80.0, 156.0);

        let card = container(
            column![
                text(label.to_uppercase())
                    .size(10)
                    .font(MEDIUM)
                    .color(with_alpha(p.text_main, 0.6))
                    .width(Fill)
                    .align_x(iced::alignment::Horizontal::Center),
                input,
            ]
            .spacing(8),
        )
        .width(Length::Fixed(card_width))
        .padding(8)
        .style(move |_| menu_surface_style(p, 3.0, 0.3));

        let arrow = iced::widget::canvas(VolumePopoverArrow { fill: p.popover() })
            .width(Length::Fixed(VOLUME_POPOVER_ARROW_WIDTH))
            .height(Length::Fixed(VOLUME_POPOVER_ARROW_HEIGHT));

        let popover = column![
            card,
            arrow,
        ]
        .align_x(iced::alignment::Horizontal::Center);

        let positioned = container(mouse_area(popover).on_press(Message::Dismiss).on_right_press(Message::Dismiss))
            .width(Fill)
            .height(Fill)
            .padding(Padding {
                top: 0.0,
                right: (self.width * 0.02).clamp(12.0, 28.0),
                bottom: (volume_input_bottom(metrics, self.prefs.appearance.playback_time)
                    - VOLUME_POPOVER_ARROW_HEIGHT)
                    .max(0.0),
                left: 0.0,
            })
            .align_right(Fill)
            .align_bottom(Fill);

        mouse_area(positioned)
            .interaction(mouse::Interaction::Idle)
            .on_press(Message::CloseVolumeInput)
            .on_right_press(Message::CloseVolumeInput)
            .into()
    }

    fn equalizer_popover_overlay(&self, metrics: ShellMetrics, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let ease = if self.motion && self.eq_open { anim::dropdown_ease(self.eq_anim) } else { 1.0 };
        let narrow = self.width <= 899.0;
        let width = 720.0_f32.min(self.width - 16.0);
        let right = if narrow { 8.0 } else { 3.0 * window_control_width(self.width) + 17.0 };
        let card = container(crate::wheel_scroll::smooth(scrollable(
            crate::equalizer_view::view(
                &self.equalizer,
                &self.equalizer_view,
                &self.spectrum,
                self.spectrum_rate,
                p,
                lang,
                Some(self.height),
            )
            .map(Message::Equalizer),
        )
        .height(Length::Shrink)
        .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::new().width(5).scroller_width(5)))
        .style(move |t, s| thin_scrollbar_style(p, t, s)), false))
        .width(width)
        .max_height((self.height - metrics.title_height - 20.0).max(1.0))
        .style(move |_| {
            let mut style = context_popover_style(p, 0.6, ease);
            style.border = border::rounded(7).width(1).color(menu_alpha(p.border_subtle, ease));
            style.shadow.offset.y = 12.0;
            style.shadow.blur_radius = 48.0;
            style
        });
        let card = Element::new(ContextMenuSurface {
            content: mouse_area(card).on_press(Message::Dismiss).into(),
            interactive: true,
            generation: None,
            opening: Some(MenuOpening::Equalizer(ease)),
        });
        let backdrop = container(card)
            .width(Fill)
            .height(Fill)
            .padding(Padding {
                top: metrics.title_height + if narrow { 4.0 } else { 10.0 },
                right,
                bottom: 8.0,
                left: 0.0,
            })
            .align_right(Fill)
            .align_top(Fill);

        mouse_area(backdrop).interaction(mouse::Interaction::Idle).on_press(Message::ToggleEqualizer).into()
    }

    fn context_menu_overlay(&self, menu: &ContextMenuState, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let is_ru = lang == Language::Ru;
        let opacity = context_menu_ease_out(self.context_menu_anim);
        let submenu_progress = context_menu_ease_out(self.context_submenu_anim);
        let submenu_opacity = opacity * submenu_progress;
        let motion = self.motion;
        let row_height = context_menu_row_height(self.height);
        let row_pitch = row_height + 2.0;
        let mut items = column![].spacing(2);
        let label_width = std::cell::Cell::new(0.0_f32);
        let menu_item = |shape, label: &'static str, danger, action| {
            label_width.set(label_width.get().max(context_menu_label_width(label)));
            context_menu_sibling(context_menu_item(p, shape, label, danger, action, opacity, motion, row_height))
        };
        let owned_playlists: Vec<&Playlist> = self
            .playlists
            .iter()
            .filter(|pl| pl.owned && pl.can_add && pl.id != "LM" && pl.id != "SE")
            .collect();
        let mut row_count: usize = 0;
        let mut divider_count = 0;
        let mut submenu = None;
        let mut playlist_row = None;

        match &menu.target {
            ContextMenuTarget::Track {
                track,
                source,
                artist_id,
                album_id,
            } => {
                let can_move_next = match source {
                    TrackMenuSource::Queue(id) => self.queue.next_position_for(*id).is_some(),
                    _ => true,
                };
                items = playback_menu_items(items, p, lang, track, *source, can_move_next, &label_width, opacity, motion, row_height);
                row_count += 1 + usize::from(can_move_next) + usize::from(!matches!(source, TrackMenuSource::Queue(_)));

                items = items.push(menu_item(
                    Shape::Radio,
                    if is_ru { "Запустить радио" } else { "Start Radio" },
                    false,
                    Message::StartRadio(track.clone()),
                ));
                row_count += 1;

                if let Some(aid) = artist_id.as_ref().filter(|s| !s.trim().is_empty()) {
                    items = items.push(menu_item(
                        Shape::ListMusic,
                        if is_ru { "Перейти к артисту" } else { "Go to Artist" },
                        false,
                        Message::Entity(crate::entity_view::Message::OpenArtist { id: aid.clone() }),
                    ));
                    row_count += 1;
                }

                if let Some(alid) = album_id.as_ref().filter(|s| !s.trim().is_empty()) {
                    items = items.push(menu_item(
                        Shape::ListMusic,
                        if is_ru { "Перейти к альбому" } else { "Go to Album" },
                        false,
                        Message::Entity(crate::entity_view::Message::OpenAlbum { id: alid.clone() }),
                    ));
                    row_count += 1;
                }

                if matches!(source, TrackMenuSource::NowPlaying(_)) {
                    if !track.title.trim().is_empty() {
                        items = items.push(menu_item(
                            Shape::Copy,
                            if is_ru { "Копировать название" } else { "Copy Title" },
                            false,
                            Message::CopyText(track.title.clone()),
                        ));
                        row_count += 1;
                    }
                    if !track.artist.trim().is_empty() {
                        items = items.push(menu_item(
                            Shape::Copy,
                            if is_ru { "Копировать артиста" } else { "Copy Artist" },
                            false,
                            Message::CopyText(track.artist.clone()),
                        ));
                        row_count += 1;
                    }
                }

                let share_album = album_id.as_deref().or_else(|| {
                    self.track_album_ids.get(&track.id).map(String::as_str)
                });
                if let Some(url) = crate::links::track_share_url(track, share_album) {
                    items = items.push(menu_item(
                        Shape::Link,
                        if is_ru { "Копировать ссылку" } else { "Copy Link" },
                        false,
                        Message::CopyText(url),
                    ));
                    row_count += 1;
                }

                if !crate::sc_likes::is_track_id(&track.id) && !crate::catalog::is_soundcloud_url(&track.id) {
                    items = items.push(context_menu_divider(p, opacity));
                    divider_count += 1;
                    let playlist_row_y = row_count as f32 * row_pitch + divider_count as f32 * 11.0;
                    playlist_row = Some(playlist_row_y);

                    let expanded = self.context_menu_playlists_open;
                    let playlist_label = if is_ru { "Добавить в плейлист" } else { "Add to Playlist" };
                    label_width.set(label_width.get().max(context_menu_label_width(playlist_label) + 24.0));
                    let pl_toggle = context_hover_button(
                        move |progress| {
                            row![
                                crate::glyph::context_menu_icon(
                                    Shape::Plus,
                                    progress.clone(),
                                    menu_alpha(p.text_main, 0.7 * opacity),
                                    menu_alpha(p.accent, opacity),
                                    16.0,
                                ),
                                container(oneline_inherit(playlist_label, 14, Font::DEFAULT)).width(Fill).clip(true),
                                container(crate::glyph::context_menu_icon(
                                    Shape::ChevronRight,
                                    progress,
                                    menu_alpha(p.text_main, 0.5 * opacity),
                                    menu_alpha(p.accent, 0.5 * opacity),
                                    14.0,
                                )).padding(Padding::default().left(8)),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center)
                            .into()
                        },
                        p,
                        Message::ContextMenuPlaylistHover { panel: false, hovered: true },
                        false,
                        expanded,
                        opacity,
                        motion,
                        row_height,
                    );
                    items = items.push(
                        mouse_area(pl_toggle)
                            .on_enter(Message::ContextMenuPlaylistHover { panel: false, hovered: true })
                            .on_exit(Message::ContextMenuPlaylistHover { panel: false, hovered: false }),
                    );
                    row_count += 1;

                    if expanded || self.context_submenu_anim > 0.0 {
                        let mut pl_list = column![].spacing(2);
                        let mut widest_playlist = 0.0_f32;
                        for pl in &owned_playlists {
                            widest_playlist = widest_playlist.max(context_menu_label_width(&pl.title));
                            pl_list = pl_list.push(context_menu_item(
                                p,
                                Shape::ListMusic,
                                pl.title.as_str(),
                                false,
                                Message::AddTrackToPlaylist {
                                    playlist_id: pl.id.clone(),
                                    track_id: track.id.clone(),
                                },
                                submenu_opacity,
                                motion,
                                row_height,
                            ));
                        }
                        if owned_playlists.is_empty() {
                            pl_list = pl_list.push(
                                container(text(if is_ru { "Нет ваших плейлистов" } else { "No owned playlists" })
                                    .size(14)
                                    .color(menu_alpha(p.text_dim, submenu_opacity)))
                                    .height(row_height)
                                    .align_y(Alignment::Center)
                                    .padding([0, 12]),
                            );
                        }
                        let submenu_height = (owned_playlists.len().max(1) as f32 * row_pitch + 12.0).min(210.0);
                        submenu = Some((
                            scrollable(pl_list)
                                .direction(scrollable::Direction::Vertical(
                                    scrollable::Scrollbar::new().width(4).scroller_width(4).margin(0),
                                ))
                                .style(move |t, s| thin_scrollbar_style(p, t, s))
                                .height(Length::Shrink),
                            playlist_row_y,
                            submenu_height,
                            (widest_playlist + 64.0).clamp(200.0, 280.0),
                        ));
                    }
                }

                items = items.push(menu_item(
                    Shape::HardDriveDownload,
                    if is_ru { "Найти альтернативу" } else { "Find Alternative" },
                    false,
                    Message::PickLocalOverride(track.id.clone()),
                ));
                row_count += 1;

                if matches!(source, TrackMenuSource::Queue(_) | TrackMenuSource::History(_)) {
                    items = items.push(context_menu_divider(p, opacity));
                    divider_count += 1;
                }
                if let TrackMenuSource::Queue(entry_id) = source {
                    items = items.push(menu_item(
                        Shape::Trash,
                        tr(lang, "player.remove_from_queue"),
                        true,
                        Message::Remove(*entry_id),
                    ));
                    row_count += 1;
                }
                if let TrackMenuSource::History(key) = source {
                    items = items.push(menu_item(
                        Shape::Trash,
                        if is_ru { "Удалить из истории" } else { "Remove from History" },
                        true,
                        Message::RemoveHistoryEntry(*key),
                    ));
                    row_count += 1;
                }
            }
            ContextMenuTarget::Playlist { id, owned } => {
                items = items.push(menu_item(
                    Shape::Play,
                    tr(lang, "player.play_now"),
                    false,
                    Message::OpenPlaylist(id.clone()),
                ));
                row_count += 1;
                if let Some(url) = crate::catalog::soundcloud_entity_url(id, crate::catalog::SoundCloudEntityKind::Playlist) {
                    items = items.push(menu_item(
                        Shape::Copy,
                        if is_ru { "Копировать ссылку" } else { "Copy Link" },
                        false,
                        Message::Entity(crate::entity_view::Message::CopySoundCloudLink(url)),
                    ));
                    row_count += 1;
                }
                if *owned && crate::catalog::renamable_playlist_id(id) {
                    if !self.playlist_renames_pending.contains(id) {
                        items = items.push(menu_item(
                            Shape::Pencil,
                            if is_ru { "Переименовать" } else { "Rename" },
                            false,
                            Message::OpenRenamePlaylist(id.clone()),
                        ));
                        row_count += 1;
                    }
                    items = items.push(context_menu_divider(p, opacity));
                    divider_count += 1;
                    items = items.push(menu_item(
                        Shape::Trash,
                        if is_ru { "Удалить плейлист" } else { "Delete Playlist" },
                        true,
                        Message::DeletePlaylist(id.clone()),
                    ));
                    row_count += 1;
                }
            }
            ContextMenuTarget::SoundCloudSearch(url) => {
                if self.sc_connected && self.prefs.soundcloud_enabled {
                    if let Some(result) = self.search.results.soundcloud.iter().find(|r| r.url == *url) {
                        items = playback_menu_items(items, p, lang, &result.to_track(), TrackMenuSource::List, true, &label_width, opacity, motion, row_height);
                        row_count += 3;
                    }
                }
                items = items.push(menu_item(
                    Shape::Link,
                    if is_ru { "Открыть в SoundCloud" } else { "Open on SoundCloud" },
                    false,
                    Message::OpenSoundCloudTrack(url.clone()),
                ));
                row_count += 1;
                if let Some(url) = crate::links::soundcloud_track_share_url(url) {
                    items = items.push(menu_item(
                        Shape::Copy,
                        if is_ru { "Копировать ссылку" } else { "Copy Link" },
                        false,
                        Message::CopyText(url),
                    ));
                    row_count += 1;
                }
                if self.sc_connected {
                    let liked = self.liked_index.is_liked(url);
                    items = items.push(menu_item(
                        if liked { Shape::HeartSolid } else { Shape::HeartOutline },
                        if liked { tr(lang, "player.unlike") } else { tr(lang, "player.like") },
                        false,
                        Message::RateTrack(url.clone(), if liked { LikeStatus::Indifferent } else { LikeStatus::Like }),
                    ));
                    row_count += 1;
                }
            }
            ContextMenuTarget::YouTubeHome(scope) => {
                use crate::catalog::HomeFeedbackAction;
                use crate::home_view::MenuAction;
                if let Some((item, feedback)) = self.youtube_home_menu_card(*scope) {
                    let action = |action| Message::Home(crate::home_view::Message::MenuAction(menu.generation, action));
                    let primary = if crate::home_view::card_can_play(item) {
                        menu_item(Shape::Play, tr(lang, "player.play_now"), false, action(MenuAction::PlayNow))
                    } else {
                        menu_item(Shape::User, if is_ru { "Открыть" } else { "Open" }, false, action(MenuAction::OpenItem))
                    };
                    items = items.push(primary);
                    row_count += 1;
                    if item.album_id.is_some() {
                        items = items.push(menu_item(Shape::ListMusic, tr(lang, "home.go_album"), false,
                            action(MenuAction::OpenAlbum)));
                        row_count += 1;
                    }
                    if item.playlist_id.is_some() {
                        items = items.push(menu_item(Shape::ListMusic, tr(lang, "home.go_playlist"), false,
                            action(MenuAction::OpenPlaylist)));
                        row_count += 1;
                    }
                    if let Some(feedback) = feedback.filter(|_| self.user.is_some() && !self.yt_auth_pending
                        && !self.home.loading && self.home_feedback_pending.is_none())
                    {
                        for (choice, shape, label, danger) in [
                            (HomeFeedbackAction::Pin, Shape::PinOutline, "collection.pin", false),
                            (HomeFeedbackAction::Unpin, Shape::PinOff, "collection.unpin", false),
                            (HomeFeedbackAction::NotInterested, Shape::Trash, "home.not_interested", true),
                        ] {
                            if feedback.token(choice, item.is_pinned).is_some() {
                                items = items.push(menu_item(shape, tr(lang, label), danger,
                                    action(MenuAction::Feedback(choice))));
                                row_count += 1;
                            }
                        }
                    }
                }
            }
            ContextMenuTarget::HomeItem(item) => {
                if let Some(track) = item.to_track().filter(|_| !crate::yandex_collection::is_yandex_item(item)) {
                    items = playback_menu_items(items, p, lang, &track, TrackMenuSource::List, true, &label_width, opacity, motion, row_height);
                    items = items.push(menu_item(
                        Shape::Radio,
                        if is_ru { "Запустить радио" } else { "Start Radio" },
                        false,
                        Message::StartRadio(track),
                    ));
                    row_count += 4;
                } else {
                    let play = crate::home_view::card_play_action(item);
                    let label = if play.is_some() {
                        tr(lang, "player.play_now")
                    } else if is_ru {
                        "Открыть"
                    } else {
                        "Open"
                    };
                    items = items.push(menu_item(
                        Shape::Play,
                        label,
                        false,
                        Message::Home(play.unwrap_or_else(|| crate::home_view::Message::OpenItem(item.clone()))),
                    ));
                    row_count += 1;
                }
            }
        }

        let menu_w = menu_extent((label_width.get() + 64.0).clamp(200.0, 320.0), self.width);
        let menu_h = menu_extent(
            row_count as f32 * row_pitch + divider_count as f32 * 11.0 + 12.0,
            self.height,
        );
        let generation = menu.generation;
        let list_height = (menu_h - 14.0).max(0.0);
        let popover = container(crate::wheel_scroll::smooth(scrollable(items).height(Length::Shrink)
            .on_scroll(move |viewport| {
                let offset = viewport.absolute_offset().y;
                let playlist_visible = playlist_row.and_then(|row| visible_menu_row(row, row_height, offset, list_height)).is_some();
                Message::ContextMenuScrolled { generation, offset, playlist_visible }
            })
            .style(move |t, s| thin_scrollbar_style(p, t, s)), false)).max_height(menu_h)
            .width(Length::Fixed(menu_w))
            .padding(7)
            .style(move |_| context_popover_style(p, 0.5, opacity));

        let left = context_menu_left(menu.x, menu_w, self.width);
        let top = menu_edge(menu.y, menu_h, self.height);

        let place = |top, left| Padding { top, right: 0.0, bottom: 0.0, left };
        let outside = mouse_area(Space::new().width(Fill).height(Fill))
            .interaction(mouse::Interaction::Idle)
            .on_press(Message::CloseContextMenu)
            .on_right_press(Message::CloseContextMenu)
            .on_scroll(|_| Message::ContextMenuInside);
        let mut layers = stack![
            Space::new().width(Fill).height(Fill),
            container(
                mouse_area(popover)
                    .on_press(Message::ContextMenuInside)
                    .on_right_press(Message::ContextMenuInside)
                    .on_scroll(|_| Message::ContextMenuInside),
            )
            .padding(place(top, left)),
        ];

        if let Some((list, (row_start, row_end), height, desired_width)) = submenu.and_then(|(list, row_y, height, width)| {
            visible_menu_row(row_y, row_height, menu.scroll_y, list_height)
                .map(|row| (list, row, height, width))
        }) {
            let height = menu_extent(height, self.height);
            let entry_left = left + 7.0;
            let entry_right = left + (menu_w - 7.0).max(7.0);
            let (x, width, opens_left) = submenu_horizontal(entry_left, entry_right, desired_width, self.width);
            let anchor = top + 7.0 + row_start;
            let y = if self.height - anchor < 300.0 { top + 13.0 + row_end - height } else { anchor - 6.0 };
            let panel = container(crate::wheel_scroll::smooth(list, false))
                .width(width)
                .max_height(height)
                .padding(Padding {
                    top: 7.0, right: if opens_left { 5.0 } else { 7.0 },
                    bottom: 7.0, left: if opens_left { 7.0 } else { 5.0 },
                })
                .style(move |_| context_popover_style(p, 0.6, submenu_opacity));
            let panel = Element::new(ContextMenuSurface {
                content: mouse_area(panel)
                    .on_enter(Message::ContextMenuPlaylistHover { panel: true, hovered: true })
                    .on_exit(Message::ContextMenuPlaylistHover { panel: true, hovered: false })
                    .on_press(Message::ContextMenuInside)
                    .on_right_press(Message::ContextMenuInside)
                    .on_scroll(|_| Message::ContextMenuInside)
                    .into(),
                interactive: self.context_menu_playlists_open,
                generation: None,
                opening: None,
            });
            layers = layers.push(container(panel).padding(place(
                menu_edge(y, height, self.height),
                menu_edge(x + 10.0 * (1.0 - submenu_progress), width, self.width),
            )));
        }
        let animated = Element::new(ContextMenuSurface {
            content: layers.into(),
            interactive: true,
            generation: None,
            opening: Some(MenuOpening::Context(opacity)),
        });
        Element::new(ContextMenuSurface {
            content: stack![outside, animated].into(),
            interactive: true,
            generation: Some(menu.generation),
            opening: None,
        })
    }

    fn cover_viewer_overlay<'a>(&'a self, viewer: &'a CoverViewerState, p: DeckPalette) -> Element<'a, Message> {
        let ease = ease_in_out(self.cover_viewer_anim);
        let scale = 0.94 + 0.06 * ease;
        let backdrop_a = 0.78 * ease;
        let max_side = (560.0_f32.min((self.height - 140.0).max(200.0)).min((self.width - 80.0).max(200.0))) * scale;
        let art: Element<'_, Message> = self.cache.get(&viewer.track_id).map_or_else(
            || {
                container(icon(Shape::Disc, Ink::Custom(p.text_dim), max_side * 0.45))
                    .width(max_side)
                    .height(max_side)
                    .center(max_side)
                    .style(move |_| scrim_box(p.mantle, p.border, DECK_COVER_RADIUS))
                    .into()
            },
            |pic| {
                container(
                    image(&pic.cover)
                        .width(max_side)
                        .height(max_side)
                        .border_radius(DECK_COVER_RADIUS)
                        .content_fit(ContentFit::Cover),
                )
                .width(max_side)
                .height(max_side)
                .style(|_| container::Style {
                    border: border::rounded(DECK_COVER_RADIUS),
                    ..Default::default()
                })
                .into()
            },
        );

        let body = column![
            art,
            text(viewer.title.as_str()).size(16).font(STRONG).color(p.text_main),
            text(viewer.subtitle.as_str()).size(13).color(p.text_sub),
        ]
        .spacing(8)
        .align_x(Alignment::Center);

        let backdrop = container(body)
            .width(Fill)
            .height(Fill)
            .center(Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, backdrop_a))),
                ..Default::default()
            });

        mouse_area(backdrop).interaction(mouse::Interaction::Idle).on_press(Message::CloseCoverViewer).into()
    }

    fn toast_overlay<'a>(&'a self, toast: &'a ToastState, p: DeckPalette) -> Element<'a, Message> {
        let ease = ease_in_out(self.toast_anim);
        let slide_y = (1.0 - ease) * 20.0;
        let accent = match toast.kind {
            ToastKind::Info => p.accent,
            ToastKind::Success => Color::from_rgb8(0x1d, 0xb9, 0x54),
            ToastKind::Error => p.danger,
        };
        let status_icon: Element<'_, Message> = match toast.kind {
            ToastKind::Info => text("ⓘ").size(18).color(accent).into(),
            ToastKind::Success => icon(Shape::CheckCircle, Ink::Custom(accent), 18.0),
            ToastKind::Error => text("⊗").size(18).color(accent).into(),
        };
        let message = text(toast.message.as_str()).size(14).font(MEDIUM).color(p.text_main);
        let message_width = (toast.message.chars().count() as f32 * 7.0 + 100.0)
            .clamp(300.0, (self.width - 32.0).max(300.0));
        let pill = container(
            row![
                status_icon,
                container(message).width(Fill),
                transparent_icon_btn(
                    p,
                    Shape::Cross,
                    Ink::Custom(p.text_dim),
                    tr(self.prefs.appearance.language, "action.dismiss"),
                    Some(Message::DismissToast),
                    22,
                    14.0,
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .width(message_width)
        .padding([12, 16])
        .style(move |_| {
            let mut style = deck_popover_style(p, 8.0, 0.5);
            if let Some(Background::Color(bg)) = style.background {
                let stripe = 4.0 / message_width;
                style.background = Some(
                    iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2))
                        .add_stop(0.0, accent)
                        .add_stop(stripe, accent)
                        .add_stop(stripe + 0.001, bg)
                        .add_stop(1.0, bg)
                        .into(),
                );
            }
            style
        });

        let bottom = if self.notice.is_some() { 156.0 } else { 100.0 };
        container(pill)
            .width(Fill)
            .height(Fill)
            .padding(Padding { top: 0.0, right: 0.0, bottom: (bottom - slide_y).max(0.0), left: 0.0 })
            .center_x(Fill)
            .align_bottom(Fill)
            .into()
    }

    fn runtime_banner(&self, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let missing = self.runtime_status.missing_list();
        let mut names = Vec::with_capacity(missing.len());
        for dep in missing {
            names.push(match dep {
                crate::runtime_deps::Dependency::Ffmpeg => "FFmpeg",
                crate::runtime_deps::Dependency::CaBundle => "CA bundle",
            });
        }
        let msg = match lang {
            Language::En => format!("Missing runtime components: {}", names.join(", ")),
            Language::Ru => format!("Не хватает компонентов: {}", names.join(", ")),
        };
        let dl_label = if self.runtime_downloading {
            match lang {
                Language::En => "Downloading...",
                Language::Ru => "Загрузка...",
            }
        } else {
            match lang {
                Language::En => "Download",
                Language::Ru => "Скачать",
            }
        };
        let later_label = match lang {
            Language::En => "Later",
            Language::Ru => "Позже",
        };
        let dl_content: Element<'_, Message> = if self.runtime_downloading {
            row![anim::spinner(12.0, p.on_accent, self.anim_phase), text(dl_label).size(12).font(MEDIUM)]
                .spacing(6)
                .align_y(Alignment::Center)
                .into()
        } else {
            text(dl_label).size(12).font(MEDIUM).into()
        };
        container(
            row![
                container(text(msg).size(13).color(p.warning))
                    .width(Fill)
                    .clip(true),
                button(dl_content)
                    .padding([5, 12])
                    .on_press_maybe((!self.runtime_downloading).then_some(Message::DownloadMissingDeps))
                    .style(move |_, s| action_style(p, false, true, s)),
                button(text(later_label).size(12))
                    .padding([5, 10])
                    .on_press(Message::DismissRuntimeBanner)
                    .style(move |_, s| action_style(p, false, false, s)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .width(Fill)
        .padding([6, 14])
        .style(move |_| panel(p, 0.58, 0.0))
        .into()
    }

    fn header(&self, metrics: ShellMetrics, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let narrow = self.width <= 899.0;

        let nav_controls = row![
            titlebar_icon_button(
                p,
                Shape::ChevronLeft,
                tr(lang, "window.back"),
                self.can_go_back().then_some(Message::GoBack),
                false,
                24,
                16.0,
            ),
            titlebar_icon_button(
                p,
                Shape::Refresh,
                tr(lang, "action.refresh"),
                Some(Message::RefreshPage),
                false,
                24,
                14.0,
            ),
        ]
        .spacing(8)
        .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: 16.0 })
        .align_y(Alignment::Center);

        let search_focused = self.search_focused;
        let input = text_input(tr(lang, "search.placeholder"), &self.search.query)
            .id(search_id())
            .on_input(Message::Input)
            .on_submit_maybe(self.context_menu.is_none().then_some(Message::SubmitTitleSearch))
            .padding(Padding { top: 3.0, bottom: 1.0, ..Padding::ZERO })
            .font(FORM_FONT)
            .size(14)
            .width(Fill)
            .style(move |theme, status| text_input::Style {
                placeholder: Color::from_rgb8(0x75, 0x75, 0x75),
                ..transparent_input_style(p, theme, status)
            });

        let search_leading: Element<'_, Message> =
            if self.search.suggestions_loading {
                anim::spinner(13.0, p.text_sub, self.anim_phase)
            } else {
                icon(Shape::Search, Ink::Custom(p.text_sub), 14.0)
            };

        let search_inner = row![search_leading, input].spacing(8).align_y(Alignment::Center);
        let search_w = title_search_width(self.width);
        let search_box = container(search_inner)
            .height(TITLE_SEARCH_INPUT)
            .width(search_w)
            .padding([0, 11])
            .align_y(Alignment::Center);
        let search_background = canvas::Canvas::new(title_search::SearchChrome { palette: p, focused: search_focused })
            .width(search_w + 6.0)
            .height(TITLE_SEARCH_INPUT + 6.0);
        let search_region = stack![
            search_background,
            container(mouse_area(search_box).on_press(Message::FocusSearch)).center(Fill),
        ];

        let eq_active = self.eq_open || self.page == Page::Equalizer;
        let eq_btn = titlebar_icon_button(
            p,
            Shape::Equalizer,
            tr(lang, "player.equalizer"),
            Some(Message::ToggleEqualizer),
            eq_active,
            28,
            14.0,
        );

        let divider = container(Space::new().width(1).height(16))
            .style(move |_| container::Style {
                background: Some(Background::Color(p.border_subtle)),
                ..Default::default()
            });

        let win_btn_w = window_control_width(self.width);
        let win_controls = row![
            window_control(p, Shape::WinMinimize, tr(lang, "window.minimize"), Message::Minimize, false, win_btn_w),
            window_control(
                p,
                if self.maximized { Shape::WinRestore } else { Shape::WinMaximize },
                if self.maximized { tr(lang, "window.restore") } else { tr(lang, "window.maximize") },
                Message::ToggleMaximize,
                false,
                win_btn_w,
            ),
            window_control(p, Shape::WinClose, tr(lang, "window.close"), Message::CloseWindow, true, win_btn_w),
        ]
        .height(Fill);

        let drag_zone = || -> Element<'static, Message> {
            mouse_area(Space::new().width(Fill).height(Fill))
                .on_press(Message::Drag)
                .into()
        };

        let right_controls = row![eq_btn, divider, win_controls]
            .spacing(if narrow { 0 } else { 8 })
            .height(Fill)
            .align_y(Alignment::Center);

        let bar = container(
            row![
                row![nav_controls, drag_zone()]
                    .width(Fill)
                    .height(Fill)
                    .align_y(Alignment::Center),
                container(search_region)
                    .width(search_w + 6.0)
                    .height(Fill)
                    .align_y(Alignment::Center),
                row![drag_zone(), right_controls]
                    .width(Fill)
                    .height(Fill)
                    .align_y(Alignment::Center),
            ]
            .spacing(8)
            .height(metrics.title_height - 1.0)
            .align_y(Alignment::Center),
        )
        .width(Fill)
        .height(metrics.title_height - 1.0)
        .style(move |_| container::Style {
            background: Some(Background::Color(p.scrim_panel())),
            border: border::Border {
                color: p.border_subtle,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        });

        let bottom_hairline = container(Space::new().width(Fill).height(1))
            .style(move |_| container::Style {
                background: Some(Background::Color(p.panel_divider())),
                ..Default::default()
            });

        column![bar, bottom_hairline]
            .width(Fill)
            .height(metrics.title_height)
            .into()
    }

    pub(super) fn title_suggestions(&self) -> Vec<TitleSuggestion<'_>> {
        merge_title_suggestions(&self.prefs.search_history, &self.search.suggestions, &self.search.query)
    }

    pub(super) fn title_suggestions_visible(&self) -> bool {
        self.search_focused && !self.title_suggestions_dismissed
            && (self.search.suggestions_loading || !self.title_suggestions().is_empty())
    }

    fn sidebar_lazy(&self, metrics: ShellMetrics, p: DeckPalette) -> Element<'_, Message> {
        let sidebar_width = if self.sidebar_anim_width > 0.0 {
            self.sidebar_anim_width
        } else {
            metrics.sidebar_width
        };
        let player = if self.page == Page::MyWave { 0.0 } else { metrics.player_height };
        self.sidebar((sidebar_width - 1.0).max(1.0), self.height - metrics.title_height - player, p)
    }

    fn sidebar(&self, sidebar_width: f32, height: f32, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let buttons_style = self.prefs.appearance.sidebar_buttons;
        let collapsed = self.sidebar_collapsed;
        let classic = buttons_style == SidebarStyle::Classic;
        let classic_narrow = classic && self.prefs.appearance.sidebar_width == SidebarStyle::New;
        let header_left = if classic_narrow { 4.0 } else if classic { 12.0 } else { 0.0 };
        let header_gap = if classic_narrow { 4.0 } else if classic { 8.0 } else { 0.0 };
        let title_size = if classic { 24 } else { 20 };

        let toggle = tip(
            p,
            button(
                container(icon(
                    if collapsed { Shape::PanelLeftOpen } else { Shape::PanelLeftClose },
                    Ink::Custom(p.text_main),
                    18.0,
                ))
                .center(Fill),
            )
            .width(if classic { 32 } else { 42 })
            .height(if classic { 32 } else { 28 })
            .padding(0)
            .on_press(Message::ToggleSidebar)
            .style(move |_, status| button::Style {
                background: matches!(status, button::Status::Hovered | button::Status::Pressed)
                    .then(|| Background::Color(deck_row_highlight(p, false))),
                text_color: p.text_main,
                border: border::rounded(3),
                ..Default::default()
            }),
            if collapsed { tr(lang, "nav.expand_sidebar") } else { tr(lang, "nav.collapse_sidebar") },
        );

        let header: Element<'_, Message> = if collapsed {
            column![
                toggle,
                button(
                    container(text("G").size(title_size).font(STRONG).color(p.text_main))
                        .center(24),
                )
                .padding(0)
                .on_press(Message::LogoClick)
                .style(move |_, s| ghost_text_style(p, false, s)),
            ]
            .spacing(4)
            .align_x(Alignment::Center)
            .width(Fill)
            .into()
        } else {
            let wordmark = button(
                container(oneline(tr(lang, "app.title"), title_size, p.text_main, STRONG)
                    .size(if classic { 22.5_f32 } else { 19.0_f32 }))
                    .padding(Padding::default().top(2))
                    .clip(true),
            )
            .padding(0)
            .on_press(Message::LogoClick)
            .style(move |_, _| button::Style {
                background: None,
                text_color: p.text_main,
                border: border::rounded(0),
                ..Default::default()
            });
            row![toggle, wordmark]
                .spacing(header_gap)
                .height(if classic { 44 } else { 36 })
                .padding(Padding { left: header_left, ..Padding::ZERO })
                .align_y(Alignment::Center)
                .width(Fill)
                .clip(true)
                .into()
        };

        let keys = self.sidebar_keys_enabled();
        let navs = column![
            nav_item(p, buttons_style, collapsed, Shape::HomeOutline, Shape::HomeSolid, tr(lang, "nav.home"), Message::Page(Page::Home), self.page == Page::Home, keys),
            nav_item(p, buttons_style, collapsed, Shape::ZapOutline, Shape::ZapSolid, tr(lang, "nav.discovery"), Message::Page(Page::NewReleases), self.page == Page::NewReleases, keys),
            nav_item(p, buttons_style, collapsed, Shape::HeartOutline, Shape::HeartSolid, tr(lang, "nav.liked"), Message::Page(Page::LikedSongs), self.page == Page::LikedSongs, keys),
            nav_item(p, buttons_style, collapsed, Shape::HardDriveOutline, Shape::HardDriveSolid, tr(lang, "nav.local"), Message::Page(Page::Local), self.page == Page::Local, keys),
            nav_item(p, buttons_style, collapsed, Shape::AudioLinesOutline, Shape::AudioLinesSolid, tr(lang, "nav.wave"), Message::Page(Page::MyWave), self.page == Page::MyWave, keys),
            nav_item(p, buttons_style, collapsed, Shape::HistoryOutline, Shape::HistorySolid, tr(lang, "nav.history"), Message::Page(Page::History), self.page == Page::History, keys),
        ]
        .spacing(2);

        // При крупном масштабе прокрутка навигации оставляет место коллекции и профилю.
        let navs: Element<'_, Message> = if self.height <= 620.0 {
            let header_height = match (classic, collapsed) {
                (true, true) => 60.0,
                (true, false) => 44.0,
                (false, true) => 56.0,
                (false, false) => 36.0,
            };
            let margin = if classic { 32.0 } else { 12.0 };
            let available = (height - margin - header_height - 8.0 - 6.0 - 36.0 - 72.0).max(36.0);
            let full = if classic { 196.0 } else { 226.0 };
            crate::wheel_scroll::smooth(scrollable(navs)
                .id(sidebar_navigation_id())
                .height(available.min(full))
                .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::new().width(4).scroller_width(4)))
                .style(move |t, s| thin_scrollbar_style(p, t, s)), false)
        } else {
            navs.into()
        };
        let collection_section = self.sidebar_collection(p, collapsed);
        let user_row = self.sidebar_user_row(p, collapsed);

        container(
            column![
                header,
                Space::new().height(if classic { 16 } else { 6 }),
                navs,
                Space::new().height(if classic { 8 } else { 6 }),
                collection_section,
                user_row,
            ]
            .padding(Padding { top: if classic { 16.0 } else { 6.0 }, right: 8.0, bottom: 8.0, left: 8.0 })
            .height(Fill),
        )
        .width(sidebar_width)
        .height(Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(p.scrim_panel())),
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.1),
                offset: Vector::new(3.0, 0.0),
                blur_radius: 12.0,
            },
            ..Default::default()
        })
        .into()
    }

    fn sidebar_collection(&self, p: DeckPalette, collapsed: bool) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let collection_active = self.page == Page::Library;

        let header: Element<'_, Message> = if collapsed {
            tip(
                p,
                button(
                    container(icon(
                        Shape::ListMusic,
                        Ink::Custom(if collection_active { p.accent } else { p.text_dim }),
                        16.0,
                    ))
                    .center(36),
                )
                .width(Fill)
                .height(36)
                .padding(0)
                .on_press(Message::Page(Page::Library))
                .style(move |_, _| button::Style::default()),
                tr(lang, "library.title"),
            )
        } else {
            let collection = tr(lang, "nav.collection").to_uppercase();
            let letters = collection.chars().fold(row![].spacing(1.5), |letters, letter| {
                letters.push(oneline_inherit(letter.to_string(), 11, STRONG))
            });
            let label = button(letters)
                .padding(Padding::default().top(2))
                .on_press(Message::Page(Page::Library))
                .style(move |_, status| button::Style {
                    text_color: if collection_active || matches!(status, button::Status::Hovered | button::Status::Pressed) {
                        p.accent
                    } else {
                        p.text_dim
                    },
                    ..Default::default()
                });

            let add_btn = tip(
                p,
                button(crate::glyph::player_icon(
                    Shape::Plus,
                    Ink::Custom(with_alpha(p.text_main, 0.4)),
                    Ink::Custom(p.text_main),
                    14.0,
                    24,
                    1.0,
                ))
                    .width(24)
                    .height(24)
                    .padding(0)
                    .on_press(Message::ToggleCreatePlaylist)
                    .style(move |_, status| {
                        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                        button::Style {
                            text_color: if hovered { p.text_main } else { with_alpha(p.text_main, 0.4) },
                            background: hovered.then_some(with_alpha(Color::WHITE, 0.1).into()),
                            border: border::rounded(4),
                            ..Default::default()
                        }
                    }),
                tr(lang, "collection.playlist_new"),
            );

            row![label, space(), add_btn]
                .padding([0, 12])
                .align_y(Alignment::Center)
                .width(Fill)
                .into()
        };

        let mut body = column![header].spacing(4);
        if collapsed {
            return body.height(Fill).into();
        }

        let mut playlists_col = column![].spacing(2);
        if self.sidebar_playlists_loading {
            for _ in 0..8 {
                playlists_col = playlists_col.push(
                    container(container(Space::new())
                        .width(Fill)
                        .height(20)
                        .style(move |_| container::Style {
                            background: Some(with_alpha(Color::WHITE, 0.05).into()),
                            border: border::rounded(6),
                            ..Default::default()
                        }))
                        .padding([6, 12]),
                );
            }
        }
        for pl in self.playlists.iter().filter(|pl| pl.id != "LM") {
            let active = self.active_playlist_id.as_deref() == Some(pl.id.as_str())
                && self.page == Page::Playlist;
            let thumb: Element<'_, Message> = match self.cache.get(&pl.id) {
                Some(pic) => container(
                    image(&pic.thumbnail)
                        .width(24)
                        .height(24)
                        .border_radius(3.0)
                        .content_fit(ContentFit::Cover),
                )
                .width(24)
                .height(24)
                .style(|_| container::Style {
                    border: border::rounded(3),
                    ..Default::default()
                })
                .into(),
                None => container(icon(Shape::MusicNote, Ink::Custom(p.text_dim), 14.0))
                    .width(24)
                    .height(24)
                    .center(24)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(p.raised)),
                        border: border::rounded(3),
                        ..Default::default()
                    })
                    .into(),
            };

            let row_content = row![
                thumb,
                container(fitted_text(p, pl.title.as_str(), 14, None, if active { MEDIUM } else { BODY }, Fill))
                    .padding(Padding::default().top(2)).width(Fill),
            ]
            .spacing(10)
            .align_y(Alignment::Center);

            let height = if self.prefs.appearance.sidebar_buttons == SidebarStyle::New { 36.0 } else { 34.0 };
            let btn = sidebar_button(
                p, &pl.id, active, height, Message::OpenPlaylist(pl.id.clone()), false,
                |_| row_content.width(Fill).padding([0, 10]).into(),
            );

            let target = ContextMenuTarget::Playlist {
                id: pl.id.clone(),
                owned: pl.owned,
            };
            playlists_col = playlists_col.push(if pl.owned && !pl.id.starts_with("LRYR") {
                Element::from(mouse_area(btn).on_right_press(Message::OpenContextMenu(target)))
            } else {
                btn
            });
        }

        body = body.push(crate::wheel_scroll::smooth(
            scrollable(
                container(playlists_col).padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                }),
            )
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(4).scroller_width(4).margin(0),
            ))
            .style(move |t, s| thin_scrollbar_style(p, t, s))
            .height(Fill),
            self.smooth_wheel_enabled(),
        ));
        body.height(Fill).into()
    }

    fn sidebar_user_row(&self, p: DeckPalette, collapsed: bool) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let avatar: Element<'_, Message> = match self
            .user
            .as_ref()
            .and_then(|u| u.thumb_url.as_deref())
            .and_then(|_| self.cache.get("user-avatar"))
        {
            Some(pic) => container(
                image(&pic.thumbnail)
                    .width(24)
                    .height(24)
                    .border_radius(12.0)
                    .content_fit(ContentFit::Cover),
            )
            .width(24)
            .height(24)
            .style(move |_| container::Style {
                border: border::rounded(12).width(1).color(p.border),
                ..Default::default()
            })
            .into(),
            None => container(icon(Shape::User, Ink::Custom(p.text_sub), 16.0))
                .width(24)
                .height(24)
                .center(24)
                .style(move |_| container::Style {
                    background: Some(Background::Color(p.raised)),
                    border: border::rounded(12).width(1).color(p.border),
                    ..Default::default()
                })
                .into(),
        };

        let name = self
            .user
            .as_ref()
            .map(|u| match u.name.trim() {
                "" | "Account" => match lang { Language::En => "Account", Language::Ru => "Аккаунт" },
                name => name,
            })
            .unwrap_or_else(|| tr(lang, "action.sign_in"));

        let user_menu_open = self.user_menu_open;
        let inner: Element<'_, Message> = if collapsed {
            container(avatar).center(Fill).into()
        } else {
            row![
                avatar,
                fitted_text(p, name, 13, None, MEDIUM, Fill),
                canvas::Canvas::new(SidebarProfileChevron { color: with_alpha(p.text_sub, 0.5), open: user_menu_open })
                    .width(14)
                    .height(14),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into()
        };

        let trigger = profile_button(
            inner, Message::ToggleUserMenu, 36.0, if collapsed { [6, 0] } else { [6, 12] },
            p.text_main, p.row_highlight(false), 4.0,
        );
        crate::focus_button::control(
            trigger, "sidebar-profile", Message::OpenProfileFromKeyboard, p.accent, self.sidebar_keys_enabled(),
        )
    }

    fn user_menu_overlay(&self, metrics: ShellMetrics, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let opacity = anim::dropdown_ease(self.sidebar_overlay_anim);
        let menu_item = |shape, label, danger, action: Message| {
            let color = menu_alpha(if danger { p.danger } else { p.text_main }, opacity);
            let hover = if danger { with_alpha(p.danger, 0.1) } else { p.row_highlight(false) };
            let inner = row![
                icon(shape, Ink::Custom(color), 14.0),
                oneline_inherit(label, 13, MEDIUM),
            ].spacing(10).align_y(Alignment::Center);
            let id = if shape == Shape::Settings { "sidebar-settings" } else { "sidebar-auth" };
            let btn = profile_button(inner.into(), action.clone(), 37.0, [0, 12], color, menu_alpha(hover, opacity), 3.0);
            crate::focus_button::control(btn, id, action, p.accent, self.context_menu.is_none() && self.settings_confirm.is_none())
        };
        let settings_item = menu_item(Shape::Settings, tr(lang, "nav.settings"), false, Message::Page(Page::Settings));
        let auth_item = if self.user.is_some() {
            menu_item(Shape::LogOut, tr(lang, "action.sign_out"), true, Message::Logout)
        } else {
            menu_item(Shape::User, tr(lang, "action.sign_in"), false, Message::RefreshAuth)
        };

        let trigger_bottom = if self.page == Page::MyWave { 8.0 } else { metrics.player_height + 8.0 };
        let sidebar_width = (self.sidebar_anim_width - 1.0).max(1.0);
        let popup_width = if self.sidebar_collapsed { 160.0 } else { (sidebar_width - 32.0).max(0.0) };
        let mut divider = p;
        divider.border = menu_alpha(p.border, opacity);
        let popover = mouse_area(
            container(column![settings_item, deck_menu_divider(divider, 8.0), auth_item])
                .width(popup_width)
                .padding(5)
                .style(move |_| {
                    let mut style = context_popover_style(p, 0.6, opacity);
                    style.shadow.offset.y = 10.0;
                    style.shadow.blur_radius = 40.0;
                    style
                }),
        )
        .on_press(Message::PlaylistDialogSurface);
        let popover = Element::new(ContextMenuSurface {
            content: popover.into(),
            interactive: true,
            generation: None,
            opening: Some(MenuOpening::Profile(opacity)),
        });

        let positioned = container(popover)
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: trigger_bottom + 42.0,
                left: 16.0,
            })
            .width(Fill)
            .height(Fill)
            .align_bottom(Fill)
            .align_left(Fill);

        stack![
            canvas::Canvas::new(SidebarMenuDismiss { sidebar_width, trigger_bottom })
                .width(Fill)
                .height(Fill),
            positioned,
        ]
        .into()
    }

    fn page_content(&self, p: DeckPalette, metrics: ShellMetrics, page: crate::CenterPage) -> Element<'_, Message> {
        let is_playing = self.phase == Phase::Playing;
        let is_loading = self.phase == Phase::Loading;
        let smooth_wheel = page == self.center_page() && self.smooth_wheel_enabled();
        match page.page {
            Page::Home | Page::Equalizer => crate::home_view::view(
                &self.home,
                page.instance,
                p,
                self.prefs.appearance.language,
                self.prefs.yandex_enabled,
                self.width,
                self.track().map(|t| t.id.as_str()),
                self.queue.source_id(),
                is_playing,
                is_loading,
                self.anim_phase,
                smooth_wheel,
                |id| self.cache.get(id),
            )
            .map(Message::Home),
            Page::NewReleases => crate::discovery_view::new_releases_view(
                &self.discovery,
                page.instance,
                p,
                self.prefs.appearance.language,
                self.prefs.yandex_enabled,
                crate::discovery_view::ReleasePlayback {
                    track: self.track().map(|track| track.id.as_str()),
                    collection: self.queue.source_id(),
                    loading_card: self.home.loading_card_id.as_deref(),
                    playing: is_playing,
                    loading: is_loading,
                },
                self.anim_phase,
                smooth_wheel,
                |id| self.cache.get(id),
            )
            .map(Message::Discovery),
            Page::MyWave => {
                let viewport = (self.width - self.sidebar_anim_width).max(0.0);
                let mut wave_metrics = metrics;
                wave_metrics.right_panel_width = crate::discovery_view::wave_panel_width(
                    self.width, viewport, self.right_panel == RightPanel::Lyrics,
                );
                if self.lyrics_expanded && self.right_panel == RightPanel::Lyrics {
                    wave_metrics.right_panel_width = wave_metrics.right_panel_width.max((viewport * 0.68).min(viewport - 228.0));
                }
                let panel_t = self.right_panel_anim.clamp(0.0, 1.0);
                let inline_right = (panel_t > 0.0)
                    .then(|| self.right_sidebar(wave_metrics, p, panel_t, smooth_wheel));
                let pane_width = if inline_right.is_some() {
                    viewport - self.right_sidebar_width(wave_metrics, panel_t)
                } else { viewport };
                let focus = if self.right_panel == RightPanel::Lyrics {
                    (0.16 * viewport - 180.0).clamp(0.0, 110.0)
                } else { 0.0 };
                let dur = self.duration.unwrap_or(0.0);
                let wave_seek: Element<'_, Message> = self.seek(crate::seek::RAIL_HEIGHT, None);
                let repeat_u8 = match self.queue.repeat() {
                    Repeat::Off => 0,
                    Repeat::All => 1,
                    Repeat::One => 2,
                };
                let like = self.current_like_status();
                let artist_links = self.track().and_then(|track| self.track_credits_for(track))
                    .and_then(|(names, ids)| track_credits::view(p, names, ids, 14, p.text_sub))
                    .map(|credits| credits.map(Message::Entity));
                let wave_el: Element<'_, Message> = crate::discovery_view::my_wave_view(
                    &self.discovery,
                    p,
                    self.prefs.appearance.language,
                    self.prefs.yandex_enabled,
                    self.prefs.soundcloud_enabled,
                    self.width,
                    self.height,
                    viewport,
                    pane_width,
                    panel_t,
                    focus,
                    self.right_panel_visible.then_some(self.right_panel),
                    self.track(),
                    artist_links,
                    is_playing,
                    is_loading || self.soundcloud_station_loading || self.yandex_station_waiting(),
                    self.wave_start.as_ref().map(|start| start.id.as_str()),
                    self.yandex_station_playing_id(),
                    self.position,
                    dur,
                    self.prefs.volume,
                    self.prefs.volume <= 0.0,
                    self.queue.is_shuffled(),
                    repeat_u8,
                    like == LikeStatus::Like,
                    like == LikeStatus::Dislike,
                    wave_seek,
                    None,
                    self.anim_phase,
                    smooth_wheel,
                    |id| self.cache.get(id),
                );
                wave_el.pipe_inline(inline_right)
            }
            Page::History => crate::discovery_view::history_view(
                &self.discovery,
                &self.liked_index,
                p,
                self.prefs.appearance.language,
                self.track().map(|t| t.id.as_str()),
                is_playing,
                is_loading,
                self.anim_phase,
                smooth_wheel,
                |entry| self.history_rating_controls(entry),
                |id| self.cache.get(id),
            )
            .map(Message::Discovery),
            Page::Library => crate::discovery_view::library_view(
                &self.discovery,
                p,
                self.prefs.appearance.language,
                self.width,
                self.track().map(|t| t.id.as_str()),
                is_playing,
                is_loading,
                self.anim_phase,
                smooth_wheel,
                |id| self.cache.get(id),
            )
            .map(Message::Discovery),
            Page::Local => crate::discovery_view::local_view(
                &self.discovery,
                page.instance,
                p,
                self.prefs.appearance.language,
                self.track().map(|t| t.id.as_str()),
                is_playing,
                is_loading,
                self.anim_phase,
                smooth_wheel,
                |id| self.cache.get(id),
            )
            .map(Message::Discovery),
            Page::Catalog | Page::Playlist | Page::LikedSongs | Page::Entity => {
                let search = if page.instance != self.page_instance {
                    self.outgoing_search.as_deref().unwrap_or(&self.search)
                } else {
                    &self.search
                };
                self.catalog(p, page.entity, search, smooth_wheel)
            }
            Page::Settings => self.settings(p, smooth_wheel),
        }
    }

    fn center(&self, p: DeckPalette, metrics: ShellMetrics) -> Element<'_, Message> {
        let current = self.center_page();
        let animated_content = Element::new(CenterRoute {
            key: (current.instance, current.entity),
            history: &self.nav_history,
            entity: Some(&self.entity),
            content: self.page_content(p, metrics, current),
            outgoing: self.route_slide.map(|slide| OutgoingRoute {
                key: (slide.outgoing.instance, slide.outgoing.entity),
                back: slide.back,
                edge: slide.edge_fraction(),
                artist_sheet: slide.artist_sheet.is_some(),
                content: self.page_content(p, metrics, slide.outgoing),
            }),
        });

        container(animated_content)
            .height(Fill)
            .width(Fill)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(p.scrim_main())),
                ..Default::default()
            })
            .into()
    }

    fn catalog<'a>(&'a self, p: DeckPalette, entity: Option<u64>, search: &'a SearchState, smooth_wheel: bool) -> Element<'a, Message> {
        let lang = self.prefs.appearance.language;
        if let Some(model) = entity.and_then(|id| self.entity.model_at(id)) {
            return crate::entity_view::view(
                &model,
                p,
                lang,
                |id| self.cache.get(id),
                &self.liked_index,
                |id| self.override_badge(id),
                self.prefs.yandex_enabled,
                self.collection_pin_state(),
                self.width,
                self.entity_hovered_row,
                &self.track_hover,
                self.anim_phase,
                self.track().map(|t| t.id.as_str()),
                self.phase == Phase::Playing,
                self.phase == Phase::Loading,
                smooth_wheel,
                self.artist_keyboard_focus_visible,
                self.prefs.appearance.transition_speed.millis(),
                self.album_reveal.filter(|(route, _)| self.motion && *route == model.route)
                    .map(|(_, start)| start.elapsed()),
                crate::entity_view::ReleaseCards {
                    hovered: self.release_hovered.as_deref(),
                    artwork: self.release_art_hovered.as_deref(),
                    loading: self.home.loading_card_id.as_deref(),
                    active: self.queue.source_id(),
                },
                self.album_blur.as_ref().and_then(|(id, levels)| Some((id.as_str(), levels.as_ref()?))),
            )
            .map(Message::Entity);
        }

        // Clean Deck tabBar matching 11_search.png (NO "Search" heading!)
        let gutter = collection_gutter(self.width);
        let mut tabs = row![].spacing(4).align_y(Alignment::Center);
        for tab in Tab::TABS {
            let label_key = match tab {
                Tab::All => "search.tab_all",
                Tab::Songs => "search.tab_songs",
                Tab::Videos => "search.tab_videos",
                Tab::Albums => "search.tab_albums",
                Tab::Artists => "search.tab_artists",
                Tab::Playlists => "search.tab_playlists",
            };
            let active = search.tab == tab;
            tabs = tabs.push(
                button(text(tr(lang, label_key)).size(13).font(if active { MEDIUM } else { Font::DEFAULT }))
                    .padding([6, 12])
                    .on_press(Message::SearchTab(tab))
                    .style(move |_, s| button::Style {
                        background: if active {
                            Some(Background::Color(selected_bg(p)))
                        } else if matches!(s, button::Status::Hovered | button::Status::Pressed) {
                            Some(Background::Color(hover_bg(p)))
                        } else {
                            None
                        },
                        text_color: if active { p.accent } else { p.text_sub },
                        border: border::rounded(5),
                        ..Default::default()
                    }),
            );
        }

        let mut header_row = row![tabs].spacing(12).align_y(Alignment::Center);
        if let Some(correction) = search.results.correction.as_deref() {
            header_row = header_row.push(space()).push(
                row![
                    hint(p, tr(lang, "search.did_you_mean")),
                    button(oneline(correction, 13, p.accent, MEDIUM))
                        .padding([2, 6])
                        .on_press(Message::UseSuggestion(correction.to_owned()))
                        .style(move |_, s| action_style(p, false, false, s)),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            );
        }

        let body = match search.tab {
            Tab::All => self.search_all(p, search, smooth_wheel),
            Tab::Songs | Tab::Videos => self.search_track_page(p, search, smooth_wheel),
            _ => self.search_entity_page(p, search, smooth_wheel),
        };
        let content = if search.link_provider().is_some() { column![body] } else { column![header_row, body] };
        content
            .spacing(16)
            .padding(Padding { top: 16.0, right: gutter, bottom: 24.0, left: gutter })
            .height(Fill)
            .width(Fill)
            .into()
    }

    fn retry_search(&self, p: DeckPalette, search: &SearchState) -> Element<'static, Message> {
        let lang = self.prefs.appearance.language;
        button(text(tr(lang, "action.retry")).size(13))
            .padding([7, 14])
            .on_press_maybe(
                (!search.submitted.is_empty())
                    .then_some(Message::UseSuggestion(search.submitted.clone())),
            )
            .style(move |_, s| action_style(p, false, true, s))
            .into()
    }

    fn search_all<'a>(&'a self, p: DeckPalette, search: &'a SearchState, smooth_wheel: bool) -> Element<'a, Message> {
        let lang = self.prefs.appearance.language;
        if search.searching {
            let phase = self.anim_phase;
            let top_card = container(
                row![
                    anim::shimmer_box(Length::Fixed(88.0), Length::Fixed(88.0), 6.0, phase, p),
                    column![
                        anim::shimmer_box(Length::Fixed(164.0), Length::Fixed(16.0), 4.0, phase + 0.05, p),
                        anim::shimmer_box(Length::Fixed(112.0), Length::Fixed(12.0), 4.0, phase + 0.10, p),
                    ]
                    .spacing(6)
                    .width(Fill),
                    anim::shimmer_box(Length::Fixed(38.0), Length::Fixed(38.0), 19.0, phase + 0.14, p),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
            )
            .width(Fill)
            .padding(12)
            .style(move |_| scrim_box(with_alpha(p.scrim, 0.24), p.border_subtle, 6.0));

            let mut songs_col = column![].spacing(2);
            for i in 0..5 {
                let ph = phase + i as f32 * 0.06;
                songs_col = songs_col.push(
                    container(
                        row![
                            container(anim::shimmer_box(Length::Fixed(12.0), Length::Fixed(12.0), 3.0, ph, p))
                                .width(24)
                                .center_x(24),
                            anim::shimmer_box(Length::Fixed(40.0), Length::Fixed(40.0), 4.0, ph + 0.02, p),
                            column![
                                row![
                                    anim::shimmer_box(Length::FillPortion(7), Length::Fixed(12.0), 4.0, ph + 0.04, p),
                                    Space::new().width(Length::FillPortion(3)),
                                ]
                                .width(Fill),
                                row![
                                    anim::shimmer_box(Length::FillPortion(5), Length::Fixed(10.0), 4.0, ph + 0.08, p),
                                    Space::new().width(Length::FillPortion(5)),
                                ]
                                .width(Fill),
                            ]
                            .spacing(4)
                            .width(Length::FillPortion(3)),
                            row![
                                anim::shimmer_box(Length::FillPortion(6), Length::Fixed(11.0), 4.0, ph + 0.10, p),
                                Space::new().width(Length::FillPortion(4)),
                            ]
                            .width(Length::FillPortion(2)),
                            Space::new().width(22),
                            container(anim::shimmer_box(Length::Fixed(36.0), Length::Fixed(11.0), 3.0, ph + 0.12, p))
                                .width(56)
                                .align_right(56),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .width(Fill)
                    .height(50)
                    .padding([4, 10]),
                );
            }
            for (index, track) in search.results.soundcloud.iter().enumerate() {
                songs_col = songs_col.push(self.soundcloud_search_row(index + 1, track, p));
            }
            if let Some(status) = self.soundcloud_search_status(p, search) {
                songs_col = songs_col.push(status);
            }

            let mut artists_strip = row![].spacing(24);
            for i in 0..5 {
                let ph = phase + 0.15 + i as f32 * 0.05;
                artists_strip = artists_strip.push(
                    container(
                        column![
                            anim::shimmer_box(Length::Fixed(112.0), Length::Fixed(112.0), 56.0, ph, p),
                            anim::shimmer_box(Length::Fixed(80.0), Length::Fixed(12.0), 4.0, ph + 0.05, p),
                        ]
                        .spacing(8)
                        .align_x(Alignment::Center),
                    )
                    .padding(6),
                );
            }

            let sections = column![
                column![
                    anim::shimmer_box(Length::Fixed(96.0), Length::Fixed(18.0), 4.0, phase, p),
                    container(top_card).max_width(420.0),
                ]
                .spacing(10),
                column![
                    anim::shimmer_box(Length::Fixed(64.0), Length::Fixed(18.0), 4.0, phase + 0.04, p),
                    songs_col,
                ]
                .spacing(8),
                column![
                    anim::shimmer_box(Length::Fixed(68.0), Length::Fixed(18.0), 4.0, phase + 0.12, p),
                    crate::wheel_scroll::horizontal(scrollable(artists_strip)
                        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))),
                ]
                .spacing(10),
            ]
            .spacing(22);

            return crate::wheel_scroll::smooth(scrollable(sections)
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new().width(5).scroller_width(5).margin(0),
                ))
                .style(move |t, s| thin_scrollbar_style(p, t, s))
                .height(Fill), smooth_wheel);
        }
        if !search.searched {
            return hint(p, tr(lang, "discovery.search_empty")).into();
        }
        let soundcloud_status = self.soundcloud_search_status(p, search);
        if !search.has_results()
            && soundcloud_status.is_none()
            && search.search_error.is_none()
            && !search.cancelled
        {
            if search.soundcloud_entities_loading() {
                return row![anim::spinner(14.0, p.text_sub, self.anim_phase), hint(p, tr(lang, "home.loading"))]
                    .spacing(8).align_y(Alignment::Center).into();
            }
            return hint(p, tr(lang, "discovery.search_no_results")).into();
        }

        let mut sections = column![].spacing(22);
        if let Some(error) = search.search_error.as_deref() {
            sections = sections.push(column![text(error).size(14).color(p.danger), self.retry_search(p, search)].spacing(12));
        } else if search.cancelled {
            sections = sections.push(column![hint(p, "Search cancelled."), self.retry_search(p, search)].spacing(12));
        }
        if let Some(top) = search.results.top.as_ref() {
            sections = sections.push(
                column![
                    text(tr(lang, "search.top_result")).size(18).font(STRONG).color(p.text_main),
                    container(self.top_result(top, p)).max_width(420.0),
                ]
                .spacing(10),
            );
        }
        if search.visible_track_count() > 0 || soundcloud_status.is_some() {
            let mut songs_col = column![].spacing(2);
            for index in 0..search.visible_track_count() {
                songs_col = songs_col.push(match search.visible_track(index).unwrap() {
                    SearchTrack::YouTube(track) => self.search_song_row(index + 1, track, p),
                    SearchTrack::SoundCloud(track) => self.soundcloud_search_row(index + 1, track, p),
                });
            }
            if let Some(status) = soundcloud_status {
                songs_col = songs_col.push(status);
            }
            let title: Element<'_, Message> = if let Some(provider) = search.link_provider() {
                text(provider).size(18).font(STRONG).color(p.text_main).into()
            } else {
                button(row![
                    text(tr(lang, "search.tab_songs")).size(18).font(STRONG).color(p.text_main),
                    icon(Shape::ChevronRight, Ink::Custom(p.text_dim), 16.0),
                ].spacing(4).align_y(Alignment::Center))
                    .padding(0)
                    .on_press(Message::SearchTab(Tab::Songs))
                    .style(|_, _| button::Style { background: None, ..Default::default() })
                    .into()
            };
            sections = sections.push(column![title, songs_col].spacing(8));
        }
        if !search.results.artists.is_empty() || !search.soundcloud_extra.artists.is_empty() {
            let mut strip = row![].spacing(24);
            for artist in &search.results.artists {
                strip = strip.push(self.search_artist_card(artist, p));
            }
            for artist in &search.soundcloud_extra.artists {
                strip = strip.push(self.soundcloud_entity_card(artist, SoundCloudEntityKind::Artist, p));
            }
            sections = sections.push(
                column![
                    text(tr(lang, "search.tab_artists")).size(18).font(STRONG).color(p.text_main),
                    crate::wheel_scroll::horizontal(scrollable(strip)
                        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))),
                ]
                .spacing(10),
            );
        }
        if !search.results.albums.is_empty() || !search.soundcloud_extra.albums.is_empty() {
            let mut strip = row![].spacing(14);
            for album in &search.results.albums {
                strip = strip.push(self.search_album_card(album, p));
            }
            for album in &search.soundcloud_extra.albums {
                strip = strip.push(self.soundcloud_entity_card(album, SoundCloudEntityKind::Album, p));
            }
            sections = sections.push(
                column![
                    button(
                        row![
                            text(tr(lang, "search.tab_albums")).size(18).font(STRONG).color(p.text_main),
                            icon(Shape::ChevronRight, Ink::Custom(p.text_dim), 16.0),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    )
                    .padding(0)
                    .on_press(Message::SearchTab(Tab::Albums))
                    .style(|_, _| button::Style { background: None, ..Default::default() }),
                    crate::wheel_scroll::horizontal(scrollable(strip)
                        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))),
                ]
                .spacing(10),
            );
        }
        if !search.results.playlists.is_empty() {
            let mut strip = row![].spacing(14);
            for playlist in &search.results.playlists {
                strip = strip.push(self.search_playlist_card(playlist, p));
            }
            sections = sections.push(
                column![
                    text(tr(lang, "search.tab_playlists")).size(18).font(STRONG).color(p.text_main),
                    crate::wheel_scroll::horizontal(scrollable(strip)
                        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))),
                ]
                .spacing(10),
            );
        }
        crate::wheel_scroll::smooth(scrollable(sections)
            .id(list_id(List::Results))
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(5).scroller_width(5).margin(0),
            ))
            .style(move |t, s| thin_scrollbar_style(p, t, s))
            .height(Fill)
            .on_scroll(|viewport| {
                Message::Scroll(
                    List::Results,
                    (viewport.absolute_offset().y / ROW).floor() as usize,
                    viewport.relative_offset().y,
                )
            }), smooth_wheel)
    }

    fn top_result<'a>(&'a self, result: &'a SearchResult, p: DeckPalette) -> Element<'a, Message> {
        let lang = self.prefs.appearance.language;
        match result {
            SearchResult::Song(track) | SearchResult::Video(track) => {
                let kind = if matches!(result, SearchResult::Song(_)) { "Song" } else { "Video" };
                let metadata = if track.artist.is_empty() {
                    kind.to_owned()
                } else {
                    format!("{kind} - {}", track.artist)
                };
                let thumbnail = self.cache.get(&track.id).map_or_else(
                    || icon(Shape::Disc, Ink::Custom(p.text_dim), 88.0),
                    |pic| image(&pic.cover).width(88).height(88).border_radius(DECK_COVER_RADIUS).content_fit(ContentFit::Cover).into(),
                );
                let info = container(
                    column![
                        fitted_text(p, track.title.as_str(), 18, p.text_main, STRONG, Length::Shrink),
                        fitted_text(p, metadata, 13, p.text_sub, BODY, Length::Shrink),
                    ]
                    .spacing(4),
                )
                .clip(true)
                .width(Fill);
                let card = container(
                    row![
                        thumbnail,
                        info,
                        control(p, Shape::Play, tr(lang, "player.play_now"), Some(Message::PlaySingle(track.clone())), true, 38),
                    ]
                    .spacing(14)
                    .align_y(Alignment::Center),
                )
                .width(Fill)
                .padding(12)
                .style(move |_| scrim_box(with_alpha(p.scrim, 0.24), p.border_subtle, 6.0));
                mouse_area(card)
                    .on_right_press(Message::OpenContextMenu(ContextMenuTarget::Track {
                        track: track.clone(),
                        source: TrackMenuSource::List,
                        artist_id: None,
                        album_id: None,
                    }))
                    .into()
            }
            SearchResult::Artist(artist) => {
                let artist_label = match lang {
                    Language::En => "Artist",
                    Language::Ru => "Исполнитель",
                };
                let circle_key = format!("artist-circle:{}", artist.id);
                let pic = self.cache.get(&circle_key).or_else(|| self.cache.get(&artist.id));
                let thumbnail: Element<'_, Message> = pic.map_or_else(
                    || {
                        container(icon(Shape::User, Ink::Custom(p.text_dim), 40.0))
                            .width(88)
                            .height(88)
                            .center(88)
                            .style(move |_| container::Style {
                                background: Some(Background::Color(p.raised)),
                                border: border::rounded(44),
                                ..Default::default()
                            })
                            .into()
                    },
                    |pic| image(&pic.cover).width(88).height(88).border_radius(44.0).content_fit(ContentFit::Cover).into(),
                );
                button(
                    row![
                        thumbnail,
                        column![
                            fitted_text(p, artist.name.as_str(), 20, p.text_main, STRONG, Length::Shrink),
                            text(artist_label).size(12).color(p.text_sub),
                        ]
                        .spacing(4),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .width(Fill)
                .padding(10)
                .on_press(Message::Entity(crate::entity_view::Message::OpenArtist { id: artist.id.clone() }))
                .style(move |_, s| action_style(p, false, false, s))
                .into()
            }
            SearchResult::Album(album) => self.album_result(album, p),
            SearchResult::Playlist(playlist) => self.playlist_result(playlist, p),
        }
    }

    fn soundcloud_search_row(&self, number: usize, track: &crate::catalog::SoundCloudSearchTrack, p: DeckPalette) -> Element<'static, Message> {
        let lang = self.prefs.appearance.language;
        let open_label = match lang {
            Language::Ru => "Открыть в SoundCloud",
            Language::En => "Open on SoundCloud",
        };
        let thumbnail: Element<'static, Message> = if let Some(pic) = self.cache.get(&track.url) {
            stack![
                image(&pic.thumbnail).width(40).height(40).border_radius(4.0).content_fit(ContentFit::Cover),
                container(icon(Shape::SoundCloud, Ink::Custom(p.brand_soundcloud), 12.0))
                    .padding(2)
                    .style(move |_| scrim_box(with_alpha(Color::BLACK, 0.65), Color::TRANSPARENT, 4.0)),
            ].width(40).height(40).into()
        } else {
            container(icon(Shape::SoundCloud, Ink::Custom(p.brand_soundcloud), 22.0))
                .center(40)
                .style(move |_| scrim_box(p.raised, p.border_subtle, 4.0))
                .into()
        };
        let active = self.track().is_some_and(|current| current.id == track.url);
        let index: Element<'static, Message> = if active && self.phase == Phase::Playing {
            anim::visualizer_bars(14.0, p.accent)
        } else {
            text(number.to_string()).size(12).color(if active { p.accent } else { p.text_dim }).into()
        };
        let details = column![
            fitted_text(p, track.title.clone(), 14, if active { p.accent } else { p.text_main }, MEDIUM, Fill),
            fitted_text(p, track.artist.clone(), 12, p.text_sub, BODY, Fill),
        ].spacing(1).width(Fill);
        let duration = container(text(track.duration.clone().unwrap_or_default()).size(12).color(p.text_sub))
            .width(56)
            .align_right(56);
        let main = button(row![
            container(index).center(24),
            thumbnail,
            details,
            duration,
        ].spacing(12).align_y(Alignment::Center))
            .width(Fill)
            .height(50)
            .padding([4, 10])
            .on_press(if self.sc_connected && self.prefs.soundcloud_enabled {
                Message::PlaySearchRow(number - 1, track.url.clone())
            } else {
                Message::OpenSoundCloudTrack(track.url.clone())
            })
            .style(move |_, status| action_style(p, active, false, status));
        let mut cells = row![main].width(Fill).spacing(6).align_y(Alignment::Center);
        if self.sc_connected && self.prefs.soundcloud_enabled {
            let liked = self.liked_index.is_liked(&track.url);
            cells = cells.push(transparent_icon_btn(
                p,
                if liked { Shape::HeartSolid } else { Shape::HeartOutline },
                Ink::Custom(if liked { p.danger } else { p.text_sub }),
                if liked { tr(lang, "player.unlike") } else { tr(lang, "player.like") },
                Some(Message::RateTrack(track.url.clone(), if liked { LikeStatus::Indifferent } else { LikeStatus::Like })),
                28,
                16.0,
            ));
        }
        cells = cells.push(transparent_icon_btn(
            p,
            Shape::Link,
            Ink::Custom(p.text_sub),
            open_label,
            Some(Message::OpenSoundCloudTrack(track.url.clone())),
            28,
            16.0,
        ));
        mouse_area(cells).on_right_press(Message::OpenContextMenu(
            ContextMenuTarget::SoundCloudSearch(track.url.clone()),
        )).into()
    }

    fn soundcloud_search_status(&self, p: DeckPalette, search: &SearchState) -> Option<Element<'_, Message>> {
        let lang = self.prefs.appearance.language;
        if search.soundcloud_loading {
            let status = match lang {
                Language::Ru => "Поиск в SoundCloud",
                Language::En => "Searching SoundCloud",
            };
            return Some(row![anim::spinner(14.0, p.text_sub, self.anim_phase), hint(p, status)]
                .spacing(8).align_y(Alignment::Center).into());
        }
        if search.soundcloud_error {
            let error = match lang {
                Language::Ru => "Не удалось получить данные SoundCloud.",
                Language::En => "Couldn't load SoundCloud results.",
            };
            return Some(hint(p, error).into());
        }
        None
    }

    fn artist_credits(&self, track: &Track, p: DeckPalette, size: u32) -> Option<Element<'static, Message>> {
        let (names, ids) = self.track_credits_for(track)?;
        track_credits::view(p, names, ids, size, p.text_sub).map(|credits| credits.map(Message::Entity))
    }

    fn search_song_row(&self, num: usize, track: &Track, p: DeckPalette) -> Element<'static, Message> {
        let liked = self.liked_index.status_of(&track.id, None) == LikeStatus::Like;
        let is_active = self.track().is_some_and(|t| t.id == track.id);
        let hover_key = format!("search:{num}:{}", track.id);
        let (hovered, actions_alpha, cover_alpha, _) = self.track_hover.visual(&hover_key);
        let thumbnail: Element<'_, Message> = self.cache.get(&track.id).map_or_else(
            || {
                container(icon(Shape::Disc, Ink::Custom(p.text_dim), 20.0))
                    .width(40)
                    .height(40)
                    .center(40)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(p.raised)),
                        border: border::rounded(4),
                        ..Default::default()
                    })
                    .into()
            },
            |pic| image(pic.thumbnail.clone()).width(40).height(40).border_radius(4.0).content_fit(ContentFit::Cover).into(),
        );
        let playing = is_active && self.phase == Phase::Playing;
        let idle_color = if is_active { p.accent } else { p.text_sub };
        let idle_ink = with_alpha(idle_color, idle_color.a * (1.0 - cover_alpha));
        let index: Element<'_, Message> = if playing {
            anim::visualizer_bars(14.0, idle_ink)
        } else {
            text(num.to_string()).size(12).color(idle_ink).into()
        };
        let play_color = if is_active { p.accent } else { p.text_main };
        let play_ink = with_alpha(play_color, play_color.a * cover_alpha);
        let num_cell = stack![
            container(index).center(24),
            container(icon(if playing { Shape::Pause } else { Shape::Play }, Ink::Custom(play_ink), 14.0))
                .center(24),
        ].width(24).height(24);
        let title_col = container(
            column![
                fitted_text(p, track.title.clone(), 14, if is_active { p.accent } else { p.text_main }, MEDIUM, Fill),
                self.artist_credits(track, p, 12)
                    .unwrap_or_else(|| fitted_text(p, track.artist.clone(), 12, p.text_sub, BODY, Fill)),
            ]
            .spacing(1),
        )
        .width(Length::FillPortion(3))
        .clip(true);
        let album_col = container(fitted_text(
            p, track.album.clone().unwrap_or_default(), 12, p.text_sub, BODY, Fill,
        ))
        .width(Length::FillPortion(2))
        .clip(true);
        let alpha = if liked { 1.0 } else { actions_alpha };
        let heart: Element<'_, Message> = if alpha > 0.0 {
            let ink = if liked { p.danger } else { p.text_sub };
            tip(
                p,
                button(container(icon(
                    if liked { Shape::HeartSolid } else { Shape::HeartOutline },
                    Ink::Custom(with_alpha(ink, ink.a * alpha)), 14.0 * (0.72 + 0.28 * alpha),
                )).center(Fill))
                    .width(22.0 * alpha)
                    .height(22)
                    .padding(0)
                    .clip(true)
                    .on_press_maybe((liked || hovered).then(|| Message::RateTrack(
                        track.id.clone(), if liked { LikeStatus::Indifferent } else { LikeStatus::Like },
                    )))
                    .style(|_, _| button::Style::default()),
                tr(self.prefs.appearance.language, if liked { "player.unlike" } else { "player.like" }),
            )
        } else {
            Space::new().width(0).into()
        };
        let dur = container(
            text(track.duration.clone().unwrap_or_default())
                .size(12)
                .color(p.text_sub)
                .wrapping(iced::widget::text::Wrapping::None),
        )
        .width(56)
        .align_right(56);

        let play_btn = button(
            row![num_cell, thumbnail, title_col, album_col, heart, dur]
                .spacing(12)
                .align_y(Alignment::Center),
        )
        .width(Fill)
        .height(50)
        .padding([4, 10])
        .on_press(Message::PlaySearchRow(num - 1, track.id.clone()))
        .style(move |_, _| {
            let hover = p.row_highlight(false);
            let idle = if is_active { p.row_highlight(true) } else { with_alpha(hover, 0.0) };
            button::Style {
                background: Some(anim::blend(idle, hover, actions_alpha).into()),
                border: border::rounded(4),
                ..Default::default()
            }
        });

        mouse_area(play_btn)
            .on_enter(Message::HoverTrackItem(hover_key.clone(), true))
            .on_move({
                let hover_key = hover_key.clone();
                move |_| Message::HoverTrackItem(hover_key.clone(), true)
            })
            .on_exit(Message::HoverTrackItem(hover_key, false))
            .on_right_press(Message::OpenContextMenu(ContextMenuTarget::Track {
                track: track.clone(),
                source: TrackMenuSource::List,
                artist_id: None,
                album_id: None,
            }))
            .into()
    }

    fn soundcloud_entity_art(&self, entity: &SoundCloudSearchEntity, size: f32, radius: f32, p: DeckPalette) -> Element<'_, Message> {
        let Some(pic) = self.cache.get(&entity.url) else {
            return container(icon(Shape::SoundCloud, Ink::Custom(p.brand_soundcloud), size * 0.4))
                .center(size)
                .style(move |_| scrim_box(p.raised, p.border_subtle, radius))
                .into();
        };
        stack![
            image(&pic.cover).width(size).height(size).border_radius(radius).content_fit(ContentFit::Cover),
            container(
                container(icon(Shape::SoundCloud, Ink::Custom(p.brand_soundcloud), 12.0))
                    .padding(3)
                    .style(move |_| scrim_box(p.raised, p.border_subtle, 4.0)),
            ).width(Fill).height(Fill).align_right(Fill).align_bottom(Fill),
        ].width(size).height(size).into()
    }

    fn soundcloud_entity_card<'a>(&'a self, entity: &'a SoundCloudSearchEntity, kind: SoundCloudEntityKind, p: DeckPalette) -> Element<'a, Message> {
        let (size, radius) = match kind {
            SoundCloudEntityKind::Artist => (112.0, 56.0),
            SoundCloudEntityKind::Album | SoundCloudEntityKind::Playlist => (140.0, 6.0),
        };
        let metadata = entity.artist.as_deref().unwrap_or("SoundCloud");
        button(column![
            self.soundcloud_entity_art(entity, size, radius, p),
            container(oneline(entity.title.as_str(), 13, p.text_main, MEDIUM)).width(size).clip(true),
            container(oneline(metadata, 11, p.text_sub, Font::DEFAULT)).width(size).clip(true),
        ].spacing(6))
        .padding(6)
        .on_press(Message::OpenSoundCloudEntity(entity.url.clone(), kind))
        .style(move |_, status| action_style(p, false, false, status))
        .into()
    }

    fn search_artist_card<'a>(&self, artist: &'a Artist, p: DeckPalette) -> Element<'a, Message> {
        let circle_key = format!("artist-circle:{}", artist.id);
        let pic = self.cache.get(&circle_key).or_else(|| self.cache.get(&artist.id));
        let art: Element<'_, Message> = pic.map_or_else(
            || {
                container(icon(Shape::User, Ink::Custom(p.text_dim), 42.0))
                    .width(112)
                    .height(112)
                    .center(112)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(p.raised)),
                        border: border::rounded(56),
                        ..Default::default()
                    })
                    .into()
            },
            |pic| image(&pic.cover).width(112).height(112).border_radius(56.0).content_fit(ContentFit::Cover).into(),
        );
        button(
            column![
                art,
                container(fitted_text(p, artist.name.as_str(), 13, p.text_main, MEDIUM, Length::Shrink))
                    .width(112)
                    .center_x(112)
                    .clip(true),
            ]
            .spacing(8)
            .align_x(Alignment::Center),
        )
        .padding(6)
        .on_press(Message::Entity(crate::entity_view::Message::OpenArtist { id: artist.id.clone() }))
        .style(move |_, s| action_style(p, false, false, s))
        .into()
    }

    fn search_album_card<'a>(&self, album: &'a Album, p: DeckPalette) -> Element<'a, Message> {
        let art: Element<'_, Message> = self.cache.get(&album.id).map_or_else(
            || {
                container(icon(Shape::Disc, Ink::Custom(p.text_dim), 48.0))
                    .width(140)
                    .height(140)
                    .center(140)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(p.raised)),
                        border: border::rounded(DECK_COVER_RADIUS),
                        ..Default::default()
                    })
                    .into()
            },
            |pic| image(&pic.cover).width(140).height(140).border_radius(DECK_COVER_RADIUS).content_fit(ContentFit::Cover).into(),
        );
        button(
            column![
                art,
                container(fitted_text(p, album.title.as_str(), 13, p.text_main, STRONG, Length::Shrink))
                    .width(140)
                    .clip(true),
                container(fitted_text(p, album.artist.as_str(), 11, p.text_sub, BODY, Length::Shrink))
                    .width(140)
                    .clip(true),
            ]
            .spacing(4),
        )
        .padding(6)
        .on_press(Message::Entity(crate::entity_view::Message::OpenAlbum { id: album.id.clone() }))
        .style(move |_, s| action_style(p, false, false, s))
        .into()
    }

    fn search_playlist_card<'a>(&self, playlist: &'a Playlist, p: DeckPalette) -> Element<'a, Message> {
        let art: Element<'_, Message> = self.cache.get(&playlist.id).map_or_else(
            || {
                container(icon(Shape::MusicNote, Ink::Custom(p.text_dim), 48.0))
                    .width(140)
                    .height(140)
                    .center(140)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(p.raised)),
                        border: border::rounded(DECK_COVER_RADIUS),
                        ..Default::default()
                    })
                    .into()
            },
            |pic| image(&pic.cover).width(140).height(140).border_radius(DECK_COVER_RADIUS).content_fit(ContentFit::Cover).into(),
        );
        let author = playlist.author.as_deref().unwrap_or("");
        button(
            column![
                art,
                container(fitted_text(p, playlist.title.as_str(), 13, p.text_main, STRONG, Length::Shrink))
                    .width(140)
                    .clip(true),
                container(fitted_text(p, author, 11, p.text_sub, BODY, Length::Shrink))
                    .width(140)
                    .clip(true),
            ]
            .spacing(4),
        )
        .padding(6)
        .on_press(Message::OpenPlaylist(playlist.id.clone()))
        .style(move |_, s| action_style(p, false, false, s))
        .into()
    }

    fn entity_row<'a>(
        p: DeckPalette,
        title: impl iced::advanced::text::IntoFragment<'a>,
        metadata: impl iced::advanced::text::IntoFragment<'a>,
        artwork: Element<'a, Message>,
        message: Option<Message>,
    ) -> Element<'a, Message> {
        let content = container(
            row![
                artwork,
                container(
                    column![
                        oneline(title, 14, p.text_main, MEDIUM),
                        oneline(metadata, 12, p.text_sub, Font::DEFAULT),
                    ]
                    .spacing(2),
                )
                .clip(true)
                .width(Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .width(Fill)
        .padding([8, 10])
        .style(move |_| scrim_box(with_alpha(p.scrim, 0.16), p.border_subtle, 4.0));
        if let Some(message) = message {
            button(content)
                .width(Fill)
                .padding(0)
                .on_press(message)
                .style(move |_, status| action_style(p, false, false, status))
                .into()
        } else {
            content.into()
        }
    }

    fn artist_result<'a>(&self, artist: &'a Artist, p: DeckPalette) -> Element<'a, Message> {
        let artwork = self.cache.get(&artist.id).map_or_else(
            || icon(Shape::User, Ink::Custom(p.text_dim), 40.0),
            |pic| image(&pic.thumbnail).width(40).height(40).border_radius(20.0).content_fit(ContentFit::Cover).into(),
        );
        Self::entity_row(
            p,
            artist.name.as_str(),
            "Artist",
            artwork,
            Some(Message::Entity(crate::entity_view::Message::OpenArtist {
                id: artist.id.clone(),
            })),
        )
    }

    fn album_result<'a>(&self, album: &'a Album, p: DeckPalette) -> Element<'a, Message> {
        let mut metadata = "Album".to_owned();
        if !album.artist.is_empty() {
            metadata.push_str(" - ");
            metadata.push_str(&album.artist);
        }
        if let Some(year) = album.year.as_deref().filter(|year| !year.is_empty()) {
            metadata.push_str(" - ");
            metadata.push_str(year);
        }
        let artwork = self.cache.get(&album.id).map_or_else(
            || icon(Shape::Disc, Ink::Custom(p.text_dim), 40.0),
            |pic| image(&pic.thumbnail).width(40).height(40).border_radius(4.0).content_fit(ContentFit::Cover).into(),
        );
        Self::entity_row(
            p,
            album.title.as_str(),
            metadata,
            artwork,
            Some(Message::Entity(crate::entity_view::Message::OpenAlbum {
                id: album.id.clone(),
            })),
        )
    }

    fn playlist_result<'a>(&self, playlist: &'a Playlist, p: DeckPalette) -> Element<'a, Message> {
        let metadata = playlist
            .author
            .as_deref()
            .filter(|author| !author.is_empty())
            .map_or_else(|| "Playlist".to_owned(), |author| format!("Playlist - {author}"));
        let artwork = self.cache.get(&playlist.id).map_or_else(
            || icon(Shape::MusicNote, Ink::Custom(p.text_dim), 40.0),
            |pic| image(&pic.thumbnail).width(40).height(40).border_radius(4.0).content_fit(ContentFit::Cover).into(),
        );
        Self::entity_row(
            p,
            playlist.title.as_str(),
            metadata,
            artwork,
            Some(Message::OpenPlaylist(playlist.id.clone())),
        )
    }

    fn search_track_page<'a>(&'a self, p: DeckPalette, search: &'a SearchState, smooth_wheel: bool) -> Element<'a, Message> {
        let page = search.page(search.tab);
        let body = if search.visible_track_count() == 0 {
            self.page_empty(search, page, p)
        } else {
            self.track_list(List::Results, p, search, smooth_wheel)
        };
        let mut sections = column![body, self.page_footer(search, page, search.tab, p)].width(Fill);
        if search.tab == Tab::Songs {
            if let Some(status) = self.soundcloud_search_status(p, search) {
                sections = sections.push(status);
            }
        }
        sections
            .spacing(10)
            .height(Fill)
            .into()
    }

    fn search_entity_page<'a>(&'a self, p: DeckPalette, search: &'a SearchState, smooth_wheel: bool) -> Element<'a, Message> {
        let mut items = column![].spacing(6);
        match search.tab {
            Tab::Artists => {
                for artist in search.visible_artists() {
                    items = items.push(self.artist_result(artist, p));
                }
            }
            Tab::Albums => {
                for album in search.visible_albums() {
                    items = items.push(self.album_result(album, p));
                }
            }
            Tab::Playlists => {
                for playlist in search.visible_playlists() {
                    items = items.push(self.playlist_result(playlist, p));
                }
            }
            _ => {}
        }
        let external = search.visible_soundcloud_entities();
        let kind = match search.tab {
            Tab::Artists => SoundCloudEntityKind::Artist,
            _ => SoundCloudEntityKind::Album,
        };
        for entity in external {
            let metadata = entity.artist.as_ref().map_or_else(
                || "SoundCloud".to_owned(),
                |artist| format!("{artist} / SoundCloud"),
            );
            items = items.push(Self::entity_row(
                p,
                &entity.title,
                metadata,
                self.soundcloud_entity_art(entity, 40.0, if kind == SoundCloudEntityKind::Artist { 20.0 } else { 4.0 }, p),
                Some(Message::OpenSoundCloudEntity(entity.url.clone(), kind)),
            ));
        }
        let page = search.page(search.tab);
        let body: Element<'_, Message> = if page.is_empty() && external.is_empty() {
            if search.soundcloud_entities_loading() && !page.loading && page.error.is_none() {
                return row![anim::spinner(14.0, p.text_sub, self.anim_phase), hint(p, tr(self.prefs.appearance.language, "home.loading"))]
                    .spacing(8).align_y(Alignment::Center).into();
            }
            self.page_empty(search, page, p)
        } else {
            crate::wheel_scroll::smooth(scrollable(items)
                .id(list_id(List::Results))
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new().width(5).scroller_width(5).margin(0),
                ))
                .style(move |t, s| thin_scrollbar_style(p, t, s))
                .height(Fill)
                .on_scroll(|viewport| {
                    Message::Scroll(
                        List::Results,
                        (viewport.absolute_offset().y / ROW).floor() as usize,
                        viewport.relative_offset().y,
                    )
                }), smooth_wheel)
        };
        column![body, self.page_footer(search, page, search.tab, p)]
            .spacing(10)
            .height(Fill)
            .into()
    }

    fn page_empty<'a>(&'a self, search: &SearchState, page: &'a PageState, p: DeckPalette) -> Element<'a, Message> {
        let lang = self.prefs.appearance.language;
        if search.submitted.is_empty() {
            return hint(p, tr(lang, "discovery.search_empty")).into();
        }
        if page.loading {
            row![anim::spinner(14.0, p.accent, self.anim_phase), hint(p, tr(lang, "home.loading"))]
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
        } else if let Some(error) = page.error.as_deref() {
            text(error).size(14).color(p.danger).into()
        } else if page.cancelled {
            hint(p, "Loading cancelled.").into()
        } else {
            hint(p, tr(lang, "discovery.search_no_results")).into()
        }
    }

    fn page_footer<'a>(
        &'a self,
        search: &SearchState,
        page: &'a PageState,
        tab: Tab,
        p: DeckPalette,
    ) -> Element<'a, Message> {
        let lang = self.prefs.appearance.language;
        let mut footer = column![].spacing(8);
        if search.submitted.is_empty() {
            return footer.into();
        }
        if !page.is_empty() {
            if let Some(error) = page.error.as_deref() {
                footer = footer.push(text(error).size(13).color(p.danger));
            }
            if page.cancelled {
                footer = footer.push(hint(p, "Loading cancelled."));
            }
            if page.loading {
                footer = footer.push(
                    row![anim::spinner(13.0, p.accent, self.anim_phase), hint(p, tr(lang, "home.loading"))]
                        .spacing(8)
                        .align_y(Alignment::Center),
                );
            }
        }
        if (page.error.is_some() || page.cancelled) && !page.loading {
            footer = footer.push(
                button(text(tr(lang, "action.retry")).size(13))
                    .padding([7, 14])
                    .on_press(Message::LoadSearchPage(tab))
                    .style(move |_, s| action_style(p, false, true, s)),
            );
        } else if page.has_more && !page.loading {
            footer = footer.push(
                button(text(tr(lang, "discovery.load_more")).size(13))
                    .padding([7, 14])
                    .on_press(Message::LoadSearchPage(tab))
                    .style(move |_, s| action_style(p, false, false, s)),
            );
        }
        footer.into()
    }

    fn settings(&self, p: DeckPalette, smooth_wheel: bool) -> Element<'_, Message> {
        let ap = &self.prefs.appearance;
        let lang = ap.language;
        let general_section = settings_section(
            p,
            tr(lang, "settings.general"),
            column![
                setting_row(p, tr(lang, "settings.language"), tr(lang, "settings.language_desc"),
                    settings_picker("settings-language", p, 180, Language::ALL.map(|v| (v, v.label())), lang, Message::Language)),
                setting_row(p, tr(lang, "settings.close_to_tray"), tr(lang, "settings.close_to_tray_desc"),
                    anim::pill_switch(!self.prefs.close_to_tray, p, Message::CloseToTray(!self.prefs.close_to_tray))),
            ].into(),
        );

        let styles = [
            (SidebarStyle::Classic, tr(lang, "settings.style_classic")),
            (SidebarStyle::New, tr(lang, "settings.style_new")),
        ];
        let dimming = [
            (DeckDimming::Light, tr(lang, "settings.dim_light")),
            (DeckDimming::Dim, tr(lang, "settings.dim_dim")),
            (DeckDimming::Original, tr(lang, "settings.dim_original")),
        ];
        let speeds = [
            (TransitionSpeed::UltraFast, tr(lang, "settings.speed_ultra")),
            (TransitionSpeed::Fast, tr(lang, "settings.speed_fast")),
            (TransitionSpeed::Medium, tr(lang, "settings.speed_medium")),
            (TransitionSpeed::Slow, tr(lang, "settings.speed_slow")),
        ];
        let time_modes = [
            (PlaybackTimeMode::Right, tr(lang, "settings.time_right")),
            (PlaybackTimeMode::Tooltip, tr(lang, "settings.time_tooltip")),
        ];
        let return_to_electron = if crate::electron_handoff::available() {
            let action = Message::ReturnToElectron;
            let control = button(text(tr(lang, "settings.return_to_electron")).size(13).font(MEDIUM))
                .padding([6, 12])
                .on_press_maybe(self.update_job.is_none().then(|| action.clone()))
                .style(move |_, status| action_style(p, false, false, status));
            setting_controls(
                text(tr(lang, "settings.return_to_electron_desc")).size(14).color(p.text_dim).width(Fill).into(),
                crate::focus_button::control_for(
                    control.into(), iced::widget::Id::new("settings-return-to-electron"), action, p.accent, true,
                ),
            )
        } else {
            Space::new().height(0).into()
        };
        let appearance_body = column![
            return_to_electron,
            setting_inline_row(p, tr(lang, "settings.sidebar_buttons"),
                settings_picker("settings-sidebar-buttons", p, 180, styles, ap.sidebar_buttons, Message::SidebarButtons)),
            setting_inline_row(p, tr(lang, "settings.sidebar_width"),
                settings_picker("settings-sidebar-width", p, 180, styles, ap.sidebar_width, Message::SidebarWidth)),
            setting_inline_row(p, tr(lang, "settings.deck_dimming"),
                settings_picker("settings-dimming", p, 180, dimming, ap.deck_dimming, Message::DeckDimming)),
            setting_inline_row(p, tr(lang, "settings.transition_speed"),
                settings_picker("settings-speed", p, 180, speeds, ap.transition_speed, Message::TransitionSpeed)),
            setting_inline_row(p, tr(lang, "settings.playback_time"),
                settings_picker("settings-playback-time", p, 180, time_modes, ap.playback_time, Message::PlaybackTimeMode)),
            Space::new().height(11.5),
            anim::toggle_card(tr(lang, "settings.nyan"), tr(lang, "settings.on"), tr(lang, "settings.off"),
                self.prefs.nyan, p, Message::Nyan(!self.prefs.nyan)),
            Space::new().height(8),
        ];
        let appearance_section = settings_section(p, tr(lang, "settings.section_appearance"), appearance_body.into());

        // System (Runtime components)
        let dep_chip = |label: &'static str, ready: bool| -> Element<'static, Message> {
            let color = if ready { p.success } else { p.warning };
            let state_text = match (lang, ready) {
                (Language::En, true) => "Ready",
                (Language::En, false) => "Missing",
                (Language::Ru, true) => "Готово",
                (Language::Ru, false) => "Нет",
            };
            container(text(format!("{label}: {state_text}")).size(11).color(color))
                .padding([3, 8])
                .style(move |_| container::Style {
                    background: Some(Background::Color(with_alpha(color, 0.12))),
                    border: border::rounded(3).width(1).color(with_alpha(color, 0.25)),
                    ..Default::default()
                })
                .into()
        };
        let rt_title = match lang {
            Language::En => "Runtime components",
            Language::Ru => "Компоненты среды",
        };
        let rt_desc = row![
            dep_chip("FFmpeg", self.runtime_status.ffmpeg.is_some()),
            dep_chip("CA bundle", self.runtime_status.ca_bundle.is_some()),
        ]
        .spacing(6);
        let rt_btn_label = if self.runtime_downloading {
            match lang {
                Language::En => "Downloading...",
                Language::Ru => "Загрузка...",
            }
        } else {
            match lang {
                Language::En => "Check & download missing",
                Language::Ru => "Проверить и скачать недостающие",
            }
        };
        let rt_btn_content: Element<'_, Message> = if self.runtime_downloading {
            row![anim::spinner(12.0, p.text_main, self.anim_phase), text(rt_btn_label).size(12).font(MEDIUM)]
                .spacing(6)
                .align_y(Alignment::Center)
                .into()
        } else {
            text(rt_btn_label).size(12).font(MEDIUM).into()
        };
        let rt_btn = button(rt_btn_content)
            .padding([6, 12])
            .on_press_maybe((!self.runtime_downloading).then_some(Message::DownloadMissingDeps))
            .style(move |_, s| action_style(p, false, !self.runtime_status.all_ready(), s));

        let runtime = column![text(rt_title).size(14).color(p.text_main), rt_desc].spacing(5).width(Fill);
        let version_value = text(crate::release_check::VERSION).size(14).color(p.text_sub);
        let (release_status, version_control): (String, Element<'_, Message>) =
            if crate::release_check::supported() {
                use crate::release_check::State;

                let localized = |en: &'static str, ru: &'static str| match lang {
                    Language::En => en,
                    Language::Ru => ru,
                };
                let check_label = localized("Check for updates", "Проверить обновления");
                let (status, label, action) = match &self.release {
                    State::Idle => (String::new(), check_label.into(), Some(Message::CheckRelease)),
                    State::Checking => (String::new(), localized("Checking...", "Проверка...").into(), None),
                    State::Current => (
                        localized("Up to date", "Версия актуальна").into(),
                        check_label.into(),
                        Some(Message::CheckRelease),
                    ),
                    State::Available(version) => (
                        format!("{} {version}", localized("New version", "Доступна версия")),
                        localized("Update and restart", "Обновить и перезапустить").into(),
                        Some(Message::InstallRelease),
                    ),
                    State::Downloading(progress) => (
                        String::new(),
                        format!("{} {progress}%", localized("Downloading", "Загрузка")),
                        None,
                    ),
                    State::Installing => (String::new(), localized("Installing...", "Установка...").into(), None),
                    State::Failed => (
                        localized("Update failed", "Ошибка обновления").into(),
                        localized("Retry", "Повторить").into(),
                        Some(Message::CheckRelease),
                    ),
                };
                let control = button(text(label).size(13).font(MEDIUM))
                    .padding([6, 12])
                    .on_press_maybe(action.clone())
                    .style(move |_, s| action_style(p, false, false, s));
                let control = if let Some(action) = action {
                    crate::focus_button::control_for(
                        control.into(), iced::widget::Id::new("settings-release-update"), action, p.accent, true,
                    )
                } else {
                    control.into()
                };
                let version_control = row![version_value, control]
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .into();
                (status, version_control)
            } else {
                (String::new(), version_value.into())
            };
        let version = setting_row(
            p,
            match lang {
                Language::En => "Current version",
                Language::Ru => "Текущая версия",
            },
            release_status,
            version_control,
        );
        let runtime_row: Element<'_, Message> = if self.width <= 1100.0 {
            column![runtime, rt_btn].spacing(10).padding([8, 0]).into()
        } else {
            row![runtime, rt_btn].spacing(16).align_y(Alignment::Center).padding([8, 0]).into()
        };
        let system_section = settings_section(
            p,
            tr(lang, "settings.section_system"),
            column![version, runtime_row].into(),
        );

        let mut accessibility = column![
            setting_row(p, tr(lang, "settings.interface_scale"), tr(lang, "settings.interface_scale_desc"),
                settings_picker("settings-scale", p, 112, InterfaceScale::ALL.map(|v| (v, v.label())), ap.interface_scale, Message::Scale)),
        ];
        #[cfg(windows)]
        {
            let materials = [
                (WindowMaterial::Mica, tr(lang, "settings.material_mica")),
                (WindowMaterial::Acrylic, tr(lang, "settings.material_acrylic")),
                (WindowMaterial::Solid, tr(lang, "settings.material_solid")),
            ];
            accessibility = accessibility.push(setting_row(
                p, tr(lang, "settings.window_material"), tr(lang, "settings.window_material_desc"),
                settings_picker("settings-material", p, 180, materials, ap.window_material, Message::Material),
            ));
        }
        let accessibility_section = settings_section(p, tr(lang, "settings.section_accessibility"),
            accessibility.push(anim::toggle_card(tr(lang, "settings.ambient"), tr(lang, "settings.on"), tr(lang, "settings.off"),
                self.prefs.ambient, p, Message::Ambient(!self.prefs.ambient))).into());

        // Integrations (YouTube + SoundCloud + Yandex auth & OAuth tokens)
        let is_ru = lang == Language::Ru;
        let yt_status = if self.user.is_some() {
            text(tr(lang, "settings.connected")).size(12).color(p.success)
        } else {
            text(tr(lang, "settings.not_connected")).size(12).color(p.text_dim)
        };
        let yt_action = if self.user.is_some() {
            row![
                yt_status,
                button(text(tr(lang, "action.refresh")).size(12))
                    .padding([5, 10])
                    .on_press(Message::RefreshAuth)
                    .style(move |_, s| action_style(p, false, false, s)),
                button(text(tr(lang, "action.sign_out")).size(12).color(p.danger))
                    .padding([5, 10])
                    .on_press(Message::Logout)
                    .style(move |_, s| action_style(p, false, false, s)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
        } else if self.yt_browser_attempt.is_some() {
            row![
                text(tr(lang, "settings.sc_busy")).size(12).color(p.text_dim),
                button(text(tr(lang, "action.cancel")).size(12))
                    .padding([5, 10])
                    .on_press(Message::CancelYouTubeAuth)
                    .style(move |_, s| action_style(p, false, false, s)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
        } else {
            row![
                yt_status,
                button(text(tr(lang, "action.sign_in")).size(12))
                    .padding([5, 12])
                    .on_press(Message::StartYouTubeAuth)
                    .style(move |_, s| action_style(p, false, true, s)),
                button(text(tr(lang, "action.refresh")).size(12))
                    .padding([5, 10])
                    .on_press(Message::RefreshAuth)
                    .style(move |_, s| action_style(p, false, false, s)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
        };

        let mut sc_rows = column![setting_row(
            p, tr(lang, "settings.soundcloud"), tr(lang, "settings.soundcloud_desc"),
            anim::pill_switch(self.prefs.soundcloud_enabled, p, Message::SoundCloudEnabled(!self.prefs.soundcloud_enabled)),
        )];
        if self.prefs.soundcloud_enabled {
            let busy = self.sc_sign_in.busy();
            let account = if self.sc_connected {
                let label = tr(lang, "settings.sc_linked");
                match self.sc_username.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
                    Some(name) => format!("{label} - {name}"),
                    None => label.to_owned(),
                }
            } else {
                tr(lang, "settings.sc_account").to_owned()
            };
            let (description, notice) = if self.sc_connected {
                let key = if self.sc_refreshing { "settings.sc_renewing" } else { "settings.sc_connected_desc" };
                let notice = if crate::sc_auth::unsaved() { Some(("settings.sc_unsaved", true)) }
                    else { self.sc_sign_in.notice(false) };
                (key, notice)
            } else {
                let retry = self.sc_recheck_at.is_some();
                let notice = self.sc_sign_in.notice(retry).or_else(|| {
                    if crate::sc_auth::needs_login() { Some(("settings.sc_expired", true)) }
                    else if retry { Some(("settings.sc_retry", true)) }
                    else if self.sc_uses_external_browser() { Some(("settings.sc_manual_site", false)) }
                    else { None }
                });
                ("settings.sc_account_desc", notice)
            };
            let mut label = column![setting_label(p, account, tr(lang, description))].width(Fill).spacing(2.8);
            if let Some((key, error)) = notice {
                label = label.push(text(tr(lang, key)).size(14).line_height(iced::Pixels(18.4))
                    .color(if error { p.danger } else { p.text_sub }));
            }
            let controls: Element<'_, Message> = if self.sc_connected {
                button(text(tr(lang, "action.sign_out")).size(13))
                    .padding([6, 14])
                    .on_press_maybe((!busy).then_some(Message::ClearSoundCloudToken))
                    .style(move |_, s| sc_button_style(p, false, s)).into()
            } else {
                use crate::sc_auth::Edit;
                let external = self.sc_uses_external_browser();
                let alternate = self.sc_integrated_browser.as_deref().filter(|_| external && !busy);
                let (caption, action) = if let Some(path) = alternate {
                    (tr(lang, "settings.sc_connect_via").replace("{browser}", crate::browser::display_name(path)),
                        Message::ConnectSoundCloudAlternate)
                } else {
                    let key = if busy { "settings.sc_busy" }
                        else if external { "settings.sc_open_website" }
                        else { "settings.sc_login" };
                    (tr(lang, key).to_owned(), Message::ConnectSoundCloud)
                };
                let login = button(text(caption).size(13))
                    .padding([6, 14])
                    .on_press_maybe((!busy).then_some(action.clone()))
                    .style(move |_, s| sc_button_style(p, true, s));
                let login: Element<'_, Message> = if busy { login.into() } else {
                    crate::focus_button::control_for(login.into(), iced::widget::Id::new(crate::browser::SIGN_IN_ID),
                        action, p.accent, true)
                };
                let mut actions = row![login].spacing(8).align_y(Alignment::Center);
                if alternate.is_some() {
                    actions = actions.push(button(text(tr(lang, "settings.sc_site")).size(13))
                        .padding([6, 10]).on_press(Message::ConnectSoundCloud)
                        .style(move |_, s| sc_button_style(p, false, s)));
                }
                if let Some(attempt) = &self.sc_browser_attempt {
                    let cancel = button(text(tr(lang, "action.cancel")).size(13))
                        .padding([6, 10])
                        .on_press_maybe(attempt.can_cancel().then_some(Message::CancelSoundCloudLogin))
                        .style(move |_, s| sc_button_style(p, false, s));
                    let cancel: Element<'_, Message> = if attempt.can_cancel() {
                        crate::focus_button::control_for(cancel.into(), iced::widget::Id::new(crate::browser::CANCEL_ID),
                            Message::CancelSoundCloudLogin, p.accent, true)
                    } else { cancel.into() };
                    actions = actions.push(cancel);
                }
                let field = |key: &'static str, value: &str, edit: fn(String) -> Edit| {
                    text_input(tr(lang, key), value)
                        .id(iced::widget::Id::new(key))
                        .secure(true)
                        .on_input_maybe((!busy).then_some(move |value| Message::SoundCloudTokenInput(edit(value))))
                        .on_submit(Message::SaveSoundCloudToken)
                        .padding([6, 10]).size(13).width(Fill)
                        .style(move |theme, s| {
                            let mut style = transparent_input_style(p, theme, s);
                            style.background = Background::Color(with_alpha(Color::BLACK, 0.25));
                            style.border = border::rounded(6).width(1).color(p.border);
                            style
                        })
                };
                let submit = button(text(tr(lang, "settings.sc_use")).size(13))
                    .padding([6, 14])
                    .on_press_maybe((!busy && !self.sc_draft.access.trim().is_empty()).then_some(Message::SaveSoundCloudToken))
                    .style(move |_, s| sc_button_style(p, false, s));
                let fields = column![
                    row![field("settings.sc_access", &self.sc_draft.access, Edit::Access).width(180), submit]
                        .spacing(8).align_y(Alignment::Center),
                    field("settings.sc_refresh", &self.sc_draft.refresh, Edit::Refresh).width(268),
                ].align_x(Alignment::End).spacing(6.4);
                column![actions, fields].align_x(Alignment::End).spacing(8).into()
            };
            sc_rows = sc_rows.push(setting_controls(label.into(), controls));
            if self.sc_connected && !crate::sc_auth::refreshable() {
                sc_rows = sc_rows.push(hint(p, tr(lang, "settings.sc_no_renewal")));
            }
        }
        sc_rows = sc_rows.push(button(text(tr(lang, "settings.sc_more")).size(13))
            .padding([6, 10]).on_press(Message::ToggleSoundCloudOptions)
            .style(move |_, s| action_style(p, self.sc_options_open, false, s)));
        if self.sc_options_open {
            if !self.sc_connected && crate::sc_auth::token().is_some() {
                sc_rows = sc_rows.push(button(text(tr(lang, "action.sign_out")).size(13).color(p.danger))
                    .padding([7, 12])
                    .on_press_maybe((!self.sc_sign_in.busy()).then_some(Message::ClearSoundCloudToken))
                    .style(move |_, s| action_style(p, false, false, s)));
            }
            if self.sc_connected && crate::sc_auth::refreshable() {
                let key = if self.sc_refreshing { "settings.sc_renewing" } else { "settings.sc_renew" };
                sc_rows = sc_rows.push(button(text(tr(lang, key)).size(13)).padding([7, 12])
                    .on_press_maybe((!self.sc_refreshing).then_some(Message::CheckSoundCloudSession(true)))
                    .style(move |_, s| action_style(p, false, false, s)));
            }
            if self.prefs.soundcloud_enabled {
                sc_rows = sc_rows.push(setting_row(
                    p,
                    tr(lang, "settings.sc_local_likes"),
                    tr(lang, "settings.sc_local_likes_desc"),
                    anim::pill_switch(
                        self.prefs.sc_local_likes,
                        p,
                        Message::SoundCloudLocalLikes(!self.prefs.sc_local_likes),
                    ),
                ));
                if self.sc_local_cache_error {
                    let retry = button(text(tr(lang, "action.retry")).size(13))
                        .padding([6, 10])
                        .on_press(Message::RetrySoundCloudLocalCache)
                        .style(move |_, status| action_style(p, false, false, status));
                    sc_rows = sc_rows.push(setting_row(
                        p, tr(lang, "settings.sc_local_likes"), tr(lang, "settings.sc_local_cache_error"), retry.into(),
                    ));
                }
                let count = self.sc_likes.local_count();
                let pending = self.sc_likes.local_available_count();
                if count > 0 {
                    let mut description = tr(lang, "settings.sc_local_pending").replace("{count}", &pending.to_string());
                    if pending != count {
                        description.push(' ');
                        description.push_str(&tr(lang, "settings.sc_local_unavailable").replace("{count}", &(count - pending).to_string()));
                    }
                    let available = pending > 0 && self.sc_local_owner().is_some()
                        && self.sc_local_sync.is_none() && !self.sc_likes.has_pending_ratings();
                    let action = crate::SettingsAction::SyncSoundCloudLocal(self.sc_likes.account_epoch);
                    let label = if self.sc_local_sync.is_some() { "settings.sc_local_sync_running" }
                        else { "settings.sc_local_sync_button" };
                    let sync = button(text(tr(lang, label)).size(13))
                        .padding([6, 10])
                        .on_press_maybe(available.then_some(Message::ConfirmSettings(Some(action))))
                        .style(move |_, status| action_style(p, false, false, status));
                    sc_rows = sc_rows.push(setting_row(
                        p, tr(lang, "settings.sc_local_sync_title"), description, sync.into(),
                    ));
                }
            }
            let browser_name = self.prefs.sc_browser.as_deref().map(|path| crate::browser::display_name(path).to_owned())
                .unwrap_or_else(|| match self.sc_default_browser {
                    Some(crate::browser::DefaultChoice::System { name, .. }) =>
                        format!("{} ({name})", tr(lang, "settings.sc_default")),
                    Some(crate::browser::DefaultChoice::Fallback { name, .. }) =>
                        tr(lang, "settings.sc_default_fallback").replace("{browser}", name),
                    Some(crate::browser::DefaultChoice::Unavailable) => tr(lang, "settings.sc_missing").to_owned(),
                    None => tr(lang, "settings.sc_default").to_owned(),
                });
            let choose = button(text(tr(lang, "settings.sc_choose")).size(13))
                .padding([6, 10]).on_press_maybe((!self.sc_sign_in.busy()).then_some(Message::ChooseSoundCloudBrowser))
                .style(move |_, s| action_style(p, false, false, s));
            let choose: Element<'_, Message> = if self.sc_sign_in.busy() { choose.into() } else {
                crate::focus_button::control_for(choose.into(), iced::widget::Id::new(crate::browser::CHOOSE_ID),
                    Message::ChooseSoundCloudBrowser, p.accent, true)
            };
            let mut buttons = row![choose].spacing(6);
            if self.prefs.sc_browser.is_some() {
                buttons = buttons.push(button(text(tr(lang, "settings.sc_default")).size(13))
                    .padding([6, 10]).on_press(Message::SoundCloudBrowserPicked(None))
                    .style(move |_, s| action_style(p, false, false, s)));
            }
            sc_rows = sc_rows.push(setting_row(p, tr(lang, "settings.sc_browser"), browser_name, buttons.into()));
        }

        let ya_status = if self.yandex_connected {
            text(tr(lang, "settings.connected")).size(12).color(p.success)
        } else {
            text(tr(lang, "settings.not_connected")).size(12).color(p.text_dim)
        };
        let ya_controls = row![
            ya_status,
            anim::pill_switch(self.prefs.yandex_enabled, p, Message::YandexEnabled(!self.prefs.yandex_enabled)),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let ya_input = text_input(
            if is_ru { "OAuth токен Яндекс Музыки..." } else { "Yandex Music OAuth token..." },
            &self.yandex_token_input,
        )
        .secure(true)
        .on_input(Message::YandexTokenInput)
        .on_submit(Message::SaveYandexToken)
        .padding([5, 8])
        .size(12)
        .width(Fill)
        .style(move |t, s| transparent_input_style(p, t, s));
        let mut ya_token_row = row![
            container(ya_input)
                .width(Fill)
                .style(move |_| scrim_box(Color::from_rgba(0.0, 0.0, 0.0, 0.24), p.border_subtle, 4.0)),
            button(text(tr(lang, "action.save")).size(12))
                .padding([5, 12])
                .on_press_maybe((!self.yandex_updating && !self.yandex_token_input.trim().is_empty()).then_some(Message::SaveYandexToken))
                .style(move |_, s| action_style(p, false, false, s)),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if self.yandex_connected {
            ya_token_row = ya_token_row.push(
                button(text(if is_ru { "Сбросить" } else { "Clear" }).size(12).color(p.danger))
                    .padding([5, 10])
                    .on_press_maybe((!self.yandex_updating).then_some(Message::ClearYandexToken))
                    .style(move |_, s| action_style(p, false, false, s)),
            );
        }

        let integrations_section = settings_section(
            p,
            tr(lang, "settings.section_integrations"),
            column![
                setting_row(p, tr(lang, "settings.youtube"), tr(lang, "settings.youtube_desc"), yt_action.into()),
                settings_divider(p),
                sc_rows,
                settings_divider(p),
                setting_row(p, tr(lang, "settings.yandex"), tr(lang, "settings.yandex_desc"), ya_controls.into()),
                ya_token_row,
            ]
            .spacing(6)
            .into(),
        );

        // Local Storage + Electron Sync
        let folder_label = self
            .discovery
            .local_folder
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr(lang, "settings.local_folder_unset").to_owned());
        let mut folder_actions = row![
            button(text(tr(lang, "collection.local_choose_folder")).size(12))
                .padding([6, 12])
                .on_press(Message::ChooseLocalFolder)
                .style(move |_, s| action_style(p, false, false, s)),
        ]
        .spacing(6);
        if self.prefs.local_folder.is_some() {
            folder_actions = folder_actions.push(
                button(text(tr(lang, "action.reset")).size(12))
                    .padding([6, 12])
                    .on_press(Message::ClearLocalFolder)
                    .style(move |_, s| action_style(p, false, false, s)),
            );
        }
        let sync_desc = self
            .electron_sync_status
            .as_deref()
            .unwrap_or(if is_ru {
                "Импортировать историю, лайки и путь к песням из Electron"
            } else {
                "Import history, likes, and songs folder from Electron"
            })
            .to_owned();
        let sync_btn_content: Element<'_, Message> = if self.electron_syncing {
            row![
                anim::spinner(12.0, p.text_main, self.anim_phase),
                text(if is_ru { "Синхронизация..." } else { "Syncing..." }).size(12),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        } else {
            text(if is_ru {
                "Синхронизировать"
            } else {
                "Sync"
            })
            .size(12)
            .into()
        };
        let imports_section = settings_section(
            p,
            tr(lang, "privacy.imports"),
            setting_row(
                p,
                if is_ru { "Синхронизация с Electron" } else { "Sync history & likes from Electron" },
                sync_desc,
                button(sync_btn_content)
                    .padding([6, 12])
                    .on_press_maybe((!self.electron_syncing).then_some(Message::SyncFromElectron))
                    .style(move |_, s| action_style(p, false, false, s))
                    .into(),
            ),
        );
        let storage_section = settings_section(
            p,
            tr(lang, "settings.section_library"),
            column![
                setting_row(p, tr(lang, "settings.local_folder"), folder_label, folder_actions.into()),
                setting_row(
                    p,
                    if is_ru { "Восстановить локальные замены" } else { "Restore Local Overrides" },
                    if self.restoring_overrides {
                        if is_ru { "Поиск файлов..." } else { "Scanning..." }
                    } else if is_ru {
                        "Найти загруженные треки и восстановить их привязки"
                    } else {
                        "Find downloaded tracks and restore their bindings"
                    },
                    self.settings_action(
                        p,
                        crate::SettingsAction::RestoreOverrides,
                        if is_ru { "Восстановить" } else { "Restore" },
                        false,
                    ),
                ),
                setting_row(
                    p,
                    if is_ru { "Сбросить локальные замены" } else { "Reset Local Overrides" },
                    if is_ru { "Удалить привязки. Файлы останутся в папке." } else { "Clear the bindings. Audio files stay in the folder." },
                    self.settings_action(
                        p,
                        crate::SettingsAction::ResetOverrides,
                        if is_ru { "Сбросить" } else { "Reset" },
                        true,
                    ),
                ),
            ]
            .spacing(6)
            .into(),
        );

        let audio_section = settings_section(
            p,
            tr(lang, "settings.section_audio"),
            setting_row(
                p,
                tr(lang, "settings.normalization"),
                tr(lang, "settings.normalization_desc"),
                anim::pill_switch(
                    self.prefs.normalization_enabled,
                    p,
                    Message::Normalization(!self.prefs.normalization_enabled),
                ),
            ),
        );

        let privacy = self.prefs.privacy;
        use crate::history_store::Retention;
        use crate::SettingsAction;
        let periods = [
            (Retention::None, tr(lang, "privacy.forever")),
            (Retention::Weekly, tr(lang, "privacy.week")),
            (Retention::Monthly, tr(lang, "privacy.month")),
            (Retention::Yearly, tr(lang, "privacy.year")),
        ];
        let period = settings_picker("settings-retention", p, 180, periods, privacy.retention, Message::Retention);
        let period = if privacy.history { period } else {
            iced::widget::opaque(container(text(periods.iter().find(|(k, _)| *k == privacy.retention)
                .map_or(periods[0].1, |(_, label)| *label)).size(14).color(p.text_dim))
                .width(180).height(SETTINGS_PICKER_HEIGHT).padding([9, 16])
                .style(move |_| scrim_box(with_alpha(p.mantle, 0.5), p.border_subtle, 4.0)))
        };
        let privacy_section = settings_section(p, tr(lang, "privacy.section"), column![
            setting_row(p, tr(lang, "privacy.mirror"), tr(lang, "privacy.mirror_desc"),
                anim::pill_switch(privacy.mirror_likes, p, Message::MirrorLikes(!privacy.mirror_likes))),
            setting_row(p, tr(lang, "privacy.clear_likes"), tr(lang, "privacy.likes_desc"),
                self.settings_action(p, SettingsAction::ClearLikes, tr(lang, "privacy.clear"), true)),
            setting_row(p, tr(lang, "privacy.history"), tr(lang, "privacy.history_desc"),
                anim::pill_switch(privacy.history, p, Message::HistoryEnabled(!privacy.history))),
            setting_row(p, tr(lang, "privacy.expire"), tr(lang, "privacy.expire_desc"), period),
            setting_row(p, tr(lang, "privacy.clear_history"), tr(lang, "privacy.clear_desc"),
                self.settings_action(p, SettingsAction::ClearHistory, tr(lang, "privacy.clear"), true)),
        ].into());

        let gutter = (self.width * 0.03).clamp(16.0, 48.0);
        let content = column![
            text(tr(lang, "settings.title")).size(32).line_height(iced::Pixels(43.0)).font(STRONG).color(p.text_main),
            general_section,
            appearance_section,
            accessibility_section,
            imports_section,
            integrations_section,
            audio_section,
            privacy_section,
            storage_section,
            system_section,
        ]
        .spacing(32)
        .padding(Padding { top: 16.0, right: gutter, bottom: 32.0, left: gutter })
        .width(Fill)
        .max_width(768);

        crate::wheel_scroll::smooth(scrollable(
            container(content)
                .width(Fill)
                .padding(Padding::default().right(8))
                .center_x(Fill),
        )
        .id(settings_scroll_id())
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new().width(6).scroller_width(4).margin(1),
        ))
        .style(move |t, s| thin_scrollbar_style(p, t, s))
        .width(Fill)
        .height(Fill), smooth_wheel)
    }

    fn smooth_wheel_enabled(&self) -> bool {
        self.motion && self.sidebar_keys_enabled()
    }

    pub(super) fn sidebar_keys_enabled(&self) -> bool {
        self.background_shortcuts_enabled() && !self.title_suggestions_visible()
    }

    pub(super) fn background_shortcuts_enabled(&self) -> bool {
        self.context_menu.is_none()
            && !self.user_menu_open
            && !self.volume_input_open
            && !self.creating_playlist
            && !self.eq_open
            && self.cover_viewer.is_none()
            && !self.discovery.history_charts_open
            && self.settings_confirm.is_none()
            && self.browser_picker.is_none()
            && !self.discovery.wave_curate_open
    }

    fn right_sidebar_width(&self, metrics: ShellMetrics, anim_t: f32) -> f32 {
        let target_width = if self.lyrics_expanded && self.right_panel == RightPanel::Lyrics && self.page != Page::MyWave {
            (self.width * 0.44).clamp(360.0, 560.0)
        } else {
            metrics.right_panel_width
        };
        (target_width * anim_t.clamp(0.0, 1.0)).max(1.0)
    }

    fn right_sidebar(&self, metrics: ShellMetrics, p: DeckPalette, anim_t: f32, smooth_wheel: bool) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let target_width = self.right_sidebar_width(metrics, 1.0);
        let panel_width = self.right_sidebar_width(metrics, anim_t);
        let panel_h = (self.height - metrics.title_height - metrics.player_height).max(200.0);
        let body: Element<'_, Message> = match self.right_panel {
            RightPanel::Queue => self.queue_panel_body(p, smooth_wheel),
            RightPanel::Lyrics => {
                let model = crate::lyrics_view::Model {
                    follow_visible: self.right_panel_visible,
                    follow_motion: self.motion,
                    revision: self.lyrics_seq,
                    data: self.lyrics.as_ref(),
                    loading: self.lyrics_loading,
                    error: self.lyrics_error.as_deref(),
                    has_track: self.track().is_some(),
                    position_ms: (self.position.max(0.0) * 1000.0) as u64,
                    mode: self.lyrics_mode,
                    comments: self.comments.as_ref(),
                    comments_loading: self.comments_call.is_some(),
                    comments_error: self.comments_error.as_deref(),
                    expanded: self.lyrics_expanded,
                    desc_expanded: self.lyrics_desc_expanded,
                    anim_phase: self.anim_phase,
                };
                crate::lyrics_view::view(model, target_width, panel_h, p, lang, smooth_wheel)
                    .map(Message::Lyrics)
            }
        };

        container(body)
            .width(panel_width)
            .height(Fill)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(if metrics.right_panel_overlay { p.sheet() } else { p.scrim_panel() })),
                shadow: iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0,
                        (if metrics.right_panel_overlay { 0.24 } else { 0.1 }) * anim_t.clamp(0.0, 1.0)),
                    offset: Vector::new(if metrics.right_panel_overlay { -6.0 } else { -3.0 }, 0.0),
                    blur_radius: if metrics.right_panel_overlay { 24.0 } else { 12.0 },
                },
                ..Default::default()
            })
            .into()
    }

    pub(super) fn focus_current_queue_track(&mut self) {
        if !self.right_panel_visible || self.right_panel != RightPanel::Queue {
            return;
        }
        let Some(index) = self.queue.current_index() else {
            self.queue_scroll.reset_focus();
            return;
        };
        let headers_height = QUEUE_HEADER_H * if index == 0 { 1.0 } else { 2.0 };
        let row_center = headers_height + (index as f32 + 0.5) * QUEUE_ROW_H;
        let offset = (row_center - self.queue_viewport_height() / 2.0).max(0.0);
        self.queue_scroll.focus(index, std::time::Instant::now(), offset);
    }

    fn queue_panel_header_height(&self) -> f32 {
        if self.prefs.soundcloud_enabled || self.prefs.yandex_enabled { 47.0 } else { 38.0 }
    }

    fn queue_list_height(&self) -> f32 {
        let metrics = self.prefs.appearance.metrics(self.width, self.sidebar_collapsed);
        (self.height - metrics.title_height - metrics.player_height - self.queue_panel_header_height()).max(0.0)
    }

    fn queue_viewport_height(&self) -> f32 {
        self.queue_scroll.height.filter(|height| *height > 0.0).unwrap_or_else(|| self.queue_list_height())
    }

    pub(super) fn visible_queue_artwork(&self) -> (Vec<usize>, std::ops::Range<usize>) {
        let geometry = self.queue_geometry.get(&self.queue, self.recommendations.len(), self.recommendations_loading);
        let height = self.queue_viewport_height();
        let (start, _, _) = geometry.viewport(self.queue_scroll.offset, height);
        let count = (height / QUEUE_ROW_H).ceil() as usize + 3;
        queue_artwork_indices(start, count, self.queue.len(), self.queue.current_index(), self.recommendations.len())
    }

    fn queue_panel_body(&self, p: DeckPalette, smooth_wheel: bool) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let mut header = row![
            text(tr(lang, "queue.title")).size(16).line_height(1.25).font(MEDIUM).color(p.text_main),
            space(),
        ]
        .spacing(6)
        .height(self.queue_panel_header_height())
        .padding(Padding { top: 12.0, right: 12.0, bottom: 6.0, left: 12.0 })
        .align_y(Alignment::Center);

        if self.prefs.soundcloud_enabled || self.prefs.yandex_enabled {
            let mut switcher = row![source_pill(p,
                Shape::YouTubeMusic,
                p.brand_youtube,
                "YouTube Music",
                self.queue_source_yt,
                Message::ToggleQueueSourceYouTube,
            )]
            .spacing(2);
            if self.prefs.soundcloud_enabled {
                switcher = switcher.push(source_pill(p,
                    Shape::CloudOutline,
                    p.brand_soundcloud,
                    "SoundCloud",
                    self.queue_source_sc,
                    Message::ToggleQueueSourceSoundCloud,
                ));
            }
            if self.prefs.yandex_enabled {
                switcher = switcher.push(source_pill(p,
                    Shape::Yandex,
                    p.brand_yandex,
                    "Yandex Music",
                    self.queue_source_ya,
                    Message::ToggleQueueSourceYandex,
                ));
            }

            let switcher_box = container(switcher)
                .padding(2)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
                    border: border::rounded(3),
                    ..Default::default()
                });
            header = header.push(switcher_box);
        }

        let body = iced::widget::responsive(move |size| self.queue_panel_rows(p, smooth_wheel, size.height));
        column![header, body].spacing(0).height(Fill).into()
    }

    fn queue_panel_rows(&self, p: DeckPalette, smooth_wheel: bool, height: f32) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let geometry = self.queue_geometry.get(&self.queue, self.recommendations.len(), self.recommendations_loading);
        let descs = &geometry.descs;
        let row_offsets = &geometry.offsets;
        let total_rows = descs.len();
        let visible_count = (height / QUEUE_ROW_H).ceil() as usize + 3;
        let (offset_idx, scroll_offset, scroll_maximum) = geometry.viewport(self.queue_scroll.offset, height);
        let start = offset_idx.saturating_sub(QUEUE_OVERSCAN);
        let end = (offset_idx + visible_count + QUEUE_OVERSCAN).min(total_rows);

        let top_space = row_offsets[start];
        let bot_space = row_offsets[total_rows] - row_offsets[end];

        {
            #[derive(Clone, PartialEq, Eq, Hash)]
            enum RowKey {
                Before, Header(&'static str), Empty(&'static str), Skeleton(usize),
                Entry(crate::queue::QueueEntryId), Suggested(String), After,
            }
            let mut rows = Vec::with_capacity(end - start + 2);
            let mut control_widths = std::collections::HashMap::with_capacity(end - start);
            let mut artist_links = std::collections::HashMap::with_capacity(end - start);
            if top_space > 0.0 {
                rows.push((RowKey::Before, Space::new().height(top_space).into()));
            }
            for desc in descs[start..end].iter().copied() {
                match desc {
                    QueueRowDesc::Header(key, has_refresh) => {
                        let mut hdr = row![
                            text(tr(lang, key)).size(11).font(MEDIUM).color(p.text_sub),
                            space(),
                        ]
                        .padding(Padding { top: 6.0, right: 6.0, bottom: 3.0, left: 6.0 })
                        .height(desc.height())
                        .align_y(Alignment::Center);
                        if has_refresh {
                            if self.recommendations_loading {
                                hdr = hdr.push(
                                    container(anim::spinner(13.0, p.accent, self.anim_phase))
                                        .width(22)
                                        .height(22)
                                        .center(22),
                                );
                            } else {
                                hdr = hdr.push(transparent_icon_btn(
                                    p,
                                    Shape::Refresh,
                                    Ink::Custom(p.text_sub),
                                    tr(lang, "action.refresh"),
                                    Some(Message::RefreshRecommendations),
                                    22,
                                    13.0,
                                ));
                            }
                        }
                        rows.push((RowKey::Header(key), hdr.into()));
                    }
                    QueueRowDesc::Empty(key) => {
                        rows.push((RowKey::Empty(key),
                            container(hint(p, tr(lang, key)))
                                .height(34.0)
                                .padding([6, 8]).into(),
                        ));
                    }
                    QueueRowDesc::Skeleton(i) => {
                        let ph = self.anim_phase + i as f32 * 0.07;
                        let skel_row = container(
                            row![
                                anim::shimmer_box(Length::Fixed(40.0), Length::Fixed(40.0), 3.0, ph, p),
                                column![
                                    row![
                                        anim::shimmer_box(Length::FillPortion(7), Length::Fixed(11.0), 4.0, ph + 0.05, p),
                                        Space::new().width(Length::FillPortion(3)),
                                    ]
                                    .width(Fill),
                                    row![
                                        anim::shimmer_box(Length::FillPortion(9), Length::Fixed(9.0), 4.0, ph + 0.10, p),
                                        Space::new().width(Length::FillPortion(11)),
                                    ]
                                    .width(Fill),
                                ]
                                .spacing(4)
                                .width(Fill),
                                container(anim::shimmer_box(Length::Fixed(32.0), Length::Fixed(10.0), 3.0, ph + 0.14, p))
                                    .padding(Padding { top: 0.0, right: 2.0, bottom: 0.0, left: 4.0 }),
                            ]
                            .spacing(9)
                            .align_y(Alignment::Center),
                        )
                        .width(Fill)
                        .height(QUEUE_ROW_H)
                        .padding([5, 7]);
                        rows.push((RowKey::Skeleton(i), skel_row.into()));
                    }
                    QueueRowDesc::QueueTrack { index, entry_id, is_active } => {
                        if let Some((_, track)) = self.queue.get_at(index) {
                            let controls = std::rc::Rc::new(std::cell::Cell::new(0.0));
                            control_widths.insert(entry_id, controls.clone());
                            let links = crate::queue_gesture::ArtistLinks::default();
                            artist_links.insert(entry_id, links.clone());
                            let is_playing = is_active && self.phase == Phase::Playing;
                            let dur = if is_active {
                                self.duration.map(clock).or_else(|| track.duration.clone())
                            } else {
                                track.duration.clone()
                            };
                            let on_press = Message::QueueRowActivate(entry_id);
                            let row_loading = is_active && self.phase == Phase::Loading;
                            rows.push((RowKey::Entry(entry_id), self.queue_item_row(
                                p,
                                track,
                                queue_row_key(entry_id),
                                is_active,
                                is_playing,
                                row_loading,
                                dur,
                                TrackMenuSource::Queue(entry_id),
                                Some(controls),
                                Some(links),
                                on_press,
                            )));
                        }
                    }
                    QueueRowDesc::SuggestedTrack { index } => {
                        if let Some(rec) = self.recommendations.get(index) {
                            rows.push((RowKey::Suggested(rec.id.clone()), self.queue_item_row(
                                p,
                                rec,
                                suggested_row_key(rec),
                                false,
                                false,
                                false,
                                rec.duration.clone(),
                                TrackMenuSource::Suggested(index),
                                None,
                                None,
                                Message::PlaySuggested(index, rec.id.clone()),
                            )));
                        }
                    }
                }
            }
            if bot_space > 0.0 {
                rows.push((RowKey::After, Space::new().height(bot_space).into()));
            }
            let items = crate::keyed::column(rows);
            let hit_offsets = std::sync::Arc::clone(row_offsets);
            let surface = canvas::Canvas::new(crate::queue_gesture::Surface {
                rows: std::sync::Arc::clone(&geometry.hit_rows),
                control_widths,
                artist_links,
                offsets: hit_offsets.clone(),
                scroll_offset,
                scroll_maximum,
                report_fitted_viewport: scroll_maximum == 0.0 && (self.queue_scroll.offset != 0.0
                    || self.queue_scroll.maximum != 0.0
                    || self.queue_scroll.height.is_none_or(|old| (old - height).abs() > 0.5)),
                auto_scrolling: self.queue_scroll.is_moving(),
                accent: p.accent,
                shade: with_alpha(p.scrim, 0.66),
            })
            .width(Fill)
            .height(Fill);
            let scroll = scrollable(
                container(items).padding(Padding {
                    top: 0.0,
                    right: crate::queue_gesture::RIGHT_INSET,
                    bottom: QUEUE_BOTTOM_PAD,
                    left: crate::queue_gesture::ROW_INSET,
                }),
            )
            .id(list_id(List::Queue))
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(4).scroller_width(4).margin(0),
            ))
            .style(move |t, s| thin_scrollbar_style(p, t, s))
            .height(Fill)
            .on_scroll(move |v| {
                let offset = v.absolute_offset().y;
                Message::QueueScrollViewport {
                    start: hit_offsets.partition_point(|bottom| *bottom <= offset).saturating_sub(1),
                    offset,
                    maximum: (v.content_bounds().height - v.bounds().height).max(0.0),
                    height: v.bounds().height,
                }
            });
            stack![crate::wheel_scroll::smooth(scroll, smooth_wheel), surface]
                .height(Fill).width(Fill).into()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn queue_item_row<'a>(
        &'a self,
        p: DeckPalette,
        track: &'a Track,
        hover_key: String,
        is_active: bool,
        is_playing: bool,
        is_loading: bool,
        duration_label: Option<String>,
        source: TrackMenuSource,
        control_width: Option<std::rc::Rc<std::cell::Cell<f32>>>,
        artist_links: Option<crate::queue_gesture::ArtistLinks>,
        on_press: Message,
    ) -> Element<'a, Message> {
        let like_status = self.liked_index.status_of(&track.id, None);
        let liked = like_status == LikeStatus::Like;
        let disliked = like_status == LikeStatus::Dislike;
        let (hovered, actions_alpha, cover_alpha, cover_zoom) = self.queue_hover.visual(&hover_key);
        let is_yandex = crate::yandex_collection::is_yandex_id(&track.id);
        let local_copy = self.override_badge(&track.id);
        let metadata_only = matches!(source, TrackMenuSource::Suggested(_))
            && !self.yandex_ready() && crate::sc_radio::yandex_metadata_only(track, local_copy);
        let can_rate = track.needs_catalog() && (!is_yandex || self.yandex_ready());
        let can_dislike = can_rate && !is_yandex
            && crate::entity_view::LikedSource::from_track_id(&track.id) == crate::entity_view::LikedSource::YouTube;

        const COVER_RADIUS: f32 = 3.0;
        let cover_alpha = cover_alpha.clamp(0.0, 1.0);
        let shade = queue_cover_shade(is_active, cover_alpha);
        let base_cover: Element<'_, Message> = self.cache.get(&track.id).map_or_else(
            || {
                let bg = deck_row_highlight(p, true);
                let dim = move |color: Color| Color { r: color.r * (1.0 - shade),
                    g: color.g * (1.0 - shade), b: color.b * (1.0 - shade), ..color };
                container(icon(Shape::Disc, Ink::Custom(dim(p.text_dim)), 22.0))
                    .width(40)
                    .height(40)
                    .center(40)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(dim(bg))),
                        border: border::rounded(COVER_RADIUS),
                        ..Default::default()
                    })
                    .into()
            },
            |pic| container(image(&pic.thumbnail)
                .width(40).height(40).scale(1.0 + 0.05 * cover_zoom)
                .opacity(1.0 - shade)
                .border_radius(COVER_RADIUS).content_fit(ContentFit::Cover))
                .width(40).height(40)
                .style(move |_| container::Style {
                    background: (shade > 0.0).then_some(Background::Color(Color::BLACK)),
                    border: border::rounded(COVER_RADIUS),
                    ..Default::default()
                }).into(),
        );

        let playback_overlay = is_active && (is_loading || is_playing);
        let mut cover_layers = stack![base_cover].width(40).height(40);
        if playback_overlay && cover_alpha < 1.0 {
            let ink = with_alpha(p.accent, p.accent.a * (1.0 - cover_alpha));
            let visual: Element<'_, Message> = if is_loading {
                anim::spinner(18.0, ink, self.anim_phase)
            } else {
                anim::visualizer_bars(16.0, ink)
            };
            cover_layers = cover_layers.push(container(visual).center(40));
        }
        if cover_alpha > 0.0 && !metadata_only {
            let glyph = if is_playing { Shape::Pause } else { Shape::Play };
            let ink = Ink::Custom(with_alpha(p.text_main, p.text_main.a * cover_alpha));
            cover_layers = cover_layers.push(container(icon(glyph, ink, 18.0)).center(40));
        }
        let cover_with_state: Element<'_, Message> = container(cover_layers).width(40).height(40).clip(true).into();

        let cover: Element<'_, Message> = if let Some(badge) = track_source_badge(track, p) {
            stack![
                cover_with_state,
                container(badge)
                    .width(40)
                    .height(40)
                    .align_right(40)
                    .align_bottom(40)
                    .padding(Padding { top: 0.0, right: 2.0, bottom: 2.0, left: 0.0 }),
            ]
            .width(40)
            .height(40)
            .into()
        } else {
            cover_with_state
        };

        let title_color = if is_active { p.accent } else { p.text_main };
        let credits = self.track_credits_for(track).and_then(|(names, ids)| {
            track_credits::view_with_measurement(p, names, ids, 11, p.text_sub, artist_links.as_ref())
                .map(|credits| credits.map(Message::Entity))
        });
        let info = column![
            fitted_text(p, track.title.as_str(), 14, title_color, MEDIUM, Fill),
            credits
                .unwrap_or_else(|| fitted_text(p, track.artist.clone(), 11, p.text_sub, BODY, Fill)),
        ].spacing(1).padding(Padding::default().top(1)).width(Fill);

        let lang = self.prefs.appearance.language;
        let mut right = row![].spacing(3).align_y(Alignment::Center);
        if metadata_only {
            let (label, explanation) = match lang {
                Language::En => ("Unavailable", "Yandex tracks can play here with a local copy"),
                Language::Ru => ("Недоступно", "Для воспроизведения трека Яндекса нужна локальная копия"),
            };
            right = right.push(tip(p, text(label).size(11).color(p.warning), explanation));
        }
        if local_copy {
            right = right.push(
                container(icon(Shape::HardDriveDownload, Ink::Custom(with_alpha(p.accent, 0.7)), 12.0))
                    .center(12),
            );
        }
        let pending = self.pending_rating_button(&track.id);
        let (rating_open, rating_alpha) = self.queue_hover.rating(&hover_key);
        let mut ratings = row![].spacing(0).align_y(Alignment::Center);
        let mut has_ratings = false;
        for (available, selected, shape, active_color, target, tip_key) in [
            (
                liked || can_rate,
                liked,
                if liked { Shape::HeartSolid } else { Shape::HeartOutline },
                p.danger,
                LikeStatus::Like,
                if liked { "player.unlike" } else { "player.like" },
            ),
            (
                can_dislike,
                disliked,
                Shape::HeartCrack,
                p.warning,
                LikeStatus::Dislike,
                if disliked { "player.undislike" } else { "player.dislike" },
            ),
        ] {
            let busy = pending == Some(target);
            let open = if selected || busy { 1.0 } else { rating_open };
            if available && open > 0.0 {
                let alpha = if selected { 1.0 } else { rating_alpha };
                let enabled = pending.is_none() && (hovered || selected);
                let color = if selected { active_color } else { p.text_sub };
                let next_status = if selected { LikeStatus::Indifferent } else { target };
                let glyph = if busy {
                    container(anim::spinner(14.0, menu_alpha(p.text_sub, 0.7), self.rating_spinner_phase))
                        .center(Fill).into()
                } else {
                    crate::glyph::queue_rating_icon(shape, Ink::Custom(menu_alpha(color, alpha)), open, enabled)
                };
                let btn = button(glyph)
                    .width(22.0 * open)
                    .height(24)
                    .padding(0)
                    .clip(true)
                    .on_press_maybe(enabled.then(|| Message::RateTrack(track.id.clone(), next_status)))
                    .style(|_, _| button::Style::default());
                ratings = ratings.push(if pending.is_some() {
                    // Блокируем повторный тап и левую кнопку, сохраняя контекстное меню строки.
                    mouse_area(btn).on_press(Message::QueueRatingBusy).into()
                } else {
                    tip(p, btn, tr(lang, tip_key))
                });
                has_ratings = true;
            }
        }
        if has_ratings {
            right = right.push(ratings);
        }
        if let Some(dur) = duration_label.filter(|d| !d.is_empty()) {
            right = right.push(
                container(
                    text(dur)
                        .size(11)
                        .color(with_alpha(p.text_sub, p.text_sub.a * (0.8 + 0.2 * actions_alpha)))
                        .wrapping(iced::widget::text::Wrapping::None),
                )
                .padding(Padding::default().top(2)),
            );
        }

        let right: Element<'_, Message> = match control_width {
            Some(width) => crate::queue_gesture::measured_controls(right, width),
            None => right.into(),
        };
        let content = row![cover, info, right].spacing(9).align_y(Alignment::Center).into();
        let content = match artist_links {
            Some(links) => links.place(content),
            None => content,
        };
        let row_btn = button(content)
        .width(Fill)
        .height(QUEUE_ROW_H)
        .padding([crate::queue_gesture::ROW_PADDING_Y, crate::queue_gesture::ROW_PADDING_X])
        .on_press_maybe((!metadata_only).then_some(on_press))
        .style(move |_, _| {
            let hover = deck_row_highlight(p, false);
            let idle = if is_active { deck_row_highlight(p, true) } else { with_alpha(hover, 0.0) };
            let bg = anim::blend(idle, hover, actions_alpha);
            button::Style {
                background: (bg.a > 0.0).then_some(Background::Color(bg)),
                border: border::rounded(3),
                ..Default::default()
            }
        });

        let area = mouse_area(row_btn)
            .on_move({
                let hover_key = hover_key.clone();
                move |_| Message::HoverQueueItem(hover_key.clone(), true)
            })
            .on_exit(Message::HoverQueueItem(hover_key, false));
        if metadata_only {
            return area.into();
        }
        area.on_right_press(Message::OpenContextMenu(ContextMenuTarget::Track {
                track: track.clone(),
                source,
                artist_id: self.matching_track_artist_id(track).map(str::to_owned),
                album_id: self.track_album_ids.get(&track.id).cloned(),
            }))
            .into()
    }

    fn track_list<'a>(&'a self, list: List, p: DeckPalette, search: &'a SearchState, smooth_wheel: bool) -> Element<'a, Message> {
        let shown = self.range_for(list, search);
        let len = search.visible_track_count();
        let dependencies = (
            list, shown.start, shown.end, self.revision, self.cache.revision, smooth_wheel,
            self.track_hover.revision, self.generation, self.phase == Phase::Playing,
        );
        lazy(dependencies, move |_| {
            let mut items = column![Space::new().height(shown.start as f32 * ROW)].width(Fill);
            for i in shown.clone() {
                let row = match search.visible_track(i).unwrap() {
                    SearchTrack::YouTube(track) => self.search_song_row(i + 1, track, p),
                    SearchTrack::SoundCloud(track) => self.soundcloud_search_row(i + 1, track, p),
                };
                items = items.push(container(row).width(Fill).height(ROW).align_y(Alignment::Center));
            }
            items = items.push(Space::new().height((len - shown.end) as f32 * ROW));
            crate::wheel_scroll::smooth(scrollable(items)
                .width(Fill)
                .id(list_id(list))
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new().width(5).scroller_width(5).margin(0),
                ))
                .style(move |t, s| thin_scrollbar_style(p, t, s))
                .height(Fill)
                .on_scroll(move |v| {
                    Message::Scroll(
                        list,
                        (v.absolute_offset().y / ROW).floor() as usize,
                        v.relative_offset().y,
                    )
                }), smooth_wheel)
        })
        .into()
    }

    fn footer(&self, metrics: ShellMetrics, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let position = self.preview
            .or_else(|| self.seek_hover.map(|seconds| seconds as f64))
            .unwrap_or(self.position);
        let time_mode = self.prefs.appearance.playback_time;

        let vol_width = volume_rail_width(self.width);
        let clock_size = (self.width * 0.011).clamp(13.0, 17.0);
        let footer_pad_x = (self.width * 0.02).clamp(12.0, 28.0);

        let right_tools: Element<'_, Message> = {
            let autoplay = self.queue.autoplay();
            let lyrics_active = self.right_panel_visible && self.right_panel == RightPanel::Lyrics;
            let queue_active = self.right_panel_visible && self.right_panel == RightPanel::Queue;

            let tools = row![
                player_icon_btn(
                    p,
                    Shape::Infinity,
                    autoplay.then_some(p.accent),
                    tr(lang, "player.autoplay"),
                    Some(Message::ToggleAutoplay),
                    28,
                    15.0,
                ),
                player_icon_btn(
                    p,
                    Shape::Mic2,
                    lyrics_active.then_some(p.accent),
                    tr(lang, "player.lyrics"),
                    Some(Message::ToggleLyrics),
                    28,
                    15.0,
                ),
                player_icon_btn(
                    p,
                    Shape::ListMusic,
                    queue_active.then_some(p.accent),
                    tr(lang, "player.queue"),
                    Some(Message::ToggleQueue),
                    28,
                    15.0,
                ),
            ]
            .spacing(3.2)
            .align_y(Alignment::Center);

            let clock = (time_mode == PlaybackTimeMode::Right).then(|| {
                let value = format!(
                    "{} / {}",
                    crate::seek::deck_clock(position),
                    crate::seek::deck_clock(crate::seek::display_duration(
                        self.duration, self.track().and_then(|track| track.duration.as_deref()),
                    ).unwrap_or_default()),
                );
                container(text(value).size(clock_size).color(p.text_sub)).padding([0, 4])
            });
            let volume = self.volume_controls(p, vol_width);
            if metrics.right_panel_overlay {
                column![tools]
                    .extend(clock.map(Element::from))
                    .push(volume)
                    .align_x(Alignment::End)
                    .into()
            } else {
                tools.extend(clock.map(Element::from)).push(volume).into()
            }
        };

        let transport = row![
            container(self.track_summary(p, 58)).width(Length::FillPortion(1)),
            self.playback_controls(p),
            container(right_tools).align_right(Length::FillPortion(1)),
        ]
        .align_y(Alignment::Center)
        .spacing(8);

        let transport = container(transport)
            .padding(Padding { top: 0.0, right: footer_pad_x, bottom: 0.0, left: footer_pad_x })
            .width(Fill)
            .height(metrics.player_height)
            .align_y(Alignment::Center)
            .style(move |_| container::Style {
                background: Some(Background::Color(p.scrim_player())),
                ..Default::default()
            });
        if self.phase == Phase::Failed {
            let error = match lang {
                Language::En => "Playback error",
                Language::Ru => "Ошибка воспроизведения",
            };
            let feedback = row![
                icon(Shape::AlertCircle, Ink::Custom(p.danger), 8.0),
                text(error).size(9).color(p.danger),
            ]
            .spacing(2)
            .align_y(Alignment::Center);
            stack![
                transport,
                container(feedback)
                    .padding(Padding { bottom: (metrics.player_height * 0.5 - 35.0).max(0.0), ..Padding::ZERO })
                    .align_x(iced::alignment::Horizontal::Center)
                    .align_bottom(Fill)
                    .width(Fill),
            ]
            .width(Fill)
            .height(metrics.player_height)
            .into()
        } else {
            transport.into()
        }
    }

    fn track_summary(&self, p: DeckPalette, artwork: u32) -> Element<'_, Message> {
        container(iced::widget::responsive(move |size| self.track_summary_at_width(p, artwork, size.width)))
            .width(Fill).height(artwork + 8).into()
    }

    fn track_summary_at_width(&self, p: DeckPalette, artwork: u32, width: f32) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let active = self.track();
        let art = active.and_then(|track| self.cache.get(&track.id));
        let base_thumb: Element<'_, Message> = match art {
            Some(pic) => container(
                image(&pic.thumbnail)
                    .width(artwork)
                    .height(artwork)
                    .border_radius(DECK_COVER_RADIUS)
                    .content_fit(ContentFit::Cover),
            )
            .width(artwork)
            .height(artwork)
            .style(|_| container::Style {
                border: border::rounded(DECK_COVER_RADIUS),
                ..Default::default()
            })
            .into(),
            None => container(if active.is_some() {
                icon(Shape::MusicNote, Ink::Custom(p.text_dim), 22.0)
            } else {
                Space::new().into()
            })
                .width(artwork)
                .height(artwork)
                .center(artwork)
                .style(move |_| scrim_box(p.raised, Color::TRANSPARENT, DECK_COVER_RADIUS))
                .into(),
        };

        let base_thumb = if let Some(badge) = active.and_then(|track| track_source_badge(track, p)) {
            stack![
                base_thumb,
                container(badge).padding(2).align_right(Fill).align_bottom(Fill),
            ]
            .width(artwork)
            .height(artwork)
            .into()
        } else {
            base_thumb
        };

        let thumb_inner: Element<'_, Message> = if self.phase == Phase::Loading && active.is_some() {
            let veil = container(anim::spinner(20.0, p.accent, self.anim_phase))
                .width(artwork)
                .height(artwork)
                .center(artwork)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.52))),
                    border: border::rounded(DECK_COVER_RADIUS),
                    ..Default::default()
                });
            stack![base_thumb, veil].width(artwork).height(artwork).into()
        } else {
            base_thumb
        };

        let thumb: Element<'_, Message> = if art.is_some() {
            button(thumb_inner)
                .padding(0)
                .on_press(Message::OpenCoverViewer)
                .style(|_, _| button::Style { background: None, ..Default::default() })
                .into()
        } else {
            thumb_inner
        };

        let title = active.map_or_else(|| tr(lang, "player.nothing_playing"), |t| t.title.as_str());
        let artist = active.map_or("", |t| t.artist.as_str());
        let title_el = fitted_text(p, title, 13, p.text_main, MEDIUM, Length::Shrink);
        let mut info = column![title_el].spacing(2);
        if let Some(links) = active.and_then(|track| self.artist_credits(track, p, 11)) {
            info = info.push(links);
        } else if !artist.is_empty() {
            let artist_el: Element<'_, Message> = if let Some(artist_id) = self.current_artist_id() {
                button(fitted_text(p, artist, 11, None, BODY, Length::Shrink))
                    .padding(0)
                    .on_press(Message::Entity(crate::entity_view::Message::OpenArtist { id: artist_id }))
                    .style(move |_, s| button::Style {
                        text_color: if matches!(s, button::Status::Hovered | button::Status::Pressed) {
                            p.text_main
                        } else {
                            p.text_sub
                        },
                        ..Default::default()
                    })
                    .into()
            } else {
                fitted_text(p, artist, 11, p.text_sub, BODY, Length::Shrink)
            };
            info = info.push(artist_el);
        }

        let info_width = footer_track_info_width(width, artwork as f32, active.is_some());
        let mut card = row![thumb]
            .spacing(FOOTER_TRACK_GAP)
            .align_y(Alignment::Center)
            .width(Fill);
        if info_width > 0.0 {
            card = card.push(container(info).max_width(info_width).clip(true));
        }
        if let Some(track) = active {
            card = card.push(player_icon_btn(
                p,
                Shape::HardDriveDownload,
                self.override_badge(&track.id).then_some(p.accent),
                tr(lang, "player.download"),
                Some(Message::PickLocalOverride(track.id.clone())),
                FOOTER_DOWNLOAD_WIDTH,
                16.0,
            ));
        }
        let padding = Padding { top: 4.0, right: FOOTER_TRACK_RIGHT_PAD, bottom: 4.0, left: 0.0 };
        let summary: Element<'_, Message> = if self.current_album_id().is_some() {
            button(card)
                .width(Fill)
                .height(artwork + 8)
                .padding(padding)
                .on_press(Message::OpenCurrentAlbum)
                .style(move |_, status| {
                    let bg = matches!(status, button::Status::Hovered | button::Status::Pressed)
                        .then_some(Background::Color(hover_bg(p)));
                    button::Style {
                        background: bg,
                        border: border::rounded(8),
                        ..Default::default()
                    }
                })
                .into()
        } else {
            container(card).width(Fill).height(artwork + 8).padding(padding).into()
        };
        if let (Some(track), Some(entry)) = (active, self.queue.current_id()) {
            mouse_area(summary)
                .on_right_press(Message::OpenContextMenu(ContextMenuTarget::Track {
                    track: track.clone(),
                    source: TrackMenuSource::NowPlaying(entry),
                    artist_id: self.current_artist_id(),
                    album_id: self.current_album_id(),
                }))
                .into()
        } else {
            summary
        }
    }

    fn playback_controls(&self, p: DeckPalette) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let playing = self.phase == Phase::Playing;
        let has_track = self.track().is_some();
        let like_status = self.current_like_status();
        let liked = like_status == LikeStatus::Like;
        let disliked = like_status == LikeStatus::Dislike;
        let shuffled = self.queue.is_shuffled();
        let repeat = self.queue.repeat();
        let yandex_track = self.track().filter(|track| crate::yandex_collection::is_yandex_id(&track.id));

        let dislike_btn = player_icon_btn(
            p,
            Shape::HeartCrack,
            disliked.then_some(p.warning),
            tr(lang, if self.track().is_some_and(|track| crate::sc_likes::is_track_id(&track.id)) {
                "player.sc_no_dislike"
            } else if disliked { "player.undislike" } else { "player.dislike" }),
            self.track().filter(|track| yandex_track.is_none() && !crate::sc_likes::is_track_id(&track.id))
                .map(|_| Message::ToggleDislike),
            38,
            21.0,
        );

        let shuffle_btn = player_icon_btn(
            p,
            Shape::Shuffle,
            shuffled.then_some(p.accent),
            tr(lang, "player.shuffle"),
            (!self.queue.is_empty()).then_some(Message::ToggleShuffle),
            38,
            21.0,
        );

        let prev_btn = player_icon_btn(
            p,
            Shape::Previous,
            None,
            tr(lang, "player.previous"),
            self.track().map(|_| Message::Previous),
            38,
            21.0,
        );

        let loading = self.phase == Phase::Loading;
        let play_enabled = !self.queue.is_empty() && !loading;
        let play_glyph = crate::glyph::player_play_icon(
            if playing { Shape::Pause } else { Shape::Play },
            Ink::Custom(p.on_accent),
            p.text_main,
            play_enabled,
        );
        let play_btn = player_button(
            p, play_glyph, crate::glyph::PLAY_DIAMETER, crate::glyph::PLAY_CANVAS,
            if loading {
                tr(lang, "player.loading")
            } else if playing {
                tr(lang, "player.pause")
            } else {
                tr(lang, "player.play")
            },
            play_enabled.then_some(Message::Toggle),
        );

        let next_btn = player_icon_btn(
            p,
            Shape::Next,
            None,
            tr(lang, "player.next"),
            has_track.then_some(Message::Next),
            38,
            21.0,
        );

        let (repeat_shape, repeat_label) = match repeat {
            Repeat::Off => (Shape::Repeat, tr(lang, "player.repeat_off")),
            Repeat::All => (Shape::Repeat, tr(lang, "player.repeat_all")),
            Repeat::One => (Shape::RepeatOne, tr(lang, "player.repeat_one")),
        };
        let repeat_btn = player_icon_btn(
            p,
            repeat_shape,
            (repeat != Repeat::Off).then_some(p.accent),
            repeat_label,
            Some(Message::CycleRepeat),
            38,
            21.0,
        );

        let like_btn = player_icon_btn(
            p,
            if liked { Shape::PlayerHeartSolid } else { Shape::PlayerHeart },
            liked.then_some(p.danger),
            if liked { tr(lang, "player.unlike") } else { tr(lang, "player.like") },
            (has_track && yandex_track.is_none_or(|track| self.yandex_ready() && !self.yandex_like_pending(&track.id)))
                .then_some(Message::ToggleLike),
            38,
            21.0,
        );

        let gap = (self.width * 0.006).clamp(3.0, 9.0);
        let inset = (crate::glyph::PLAY_CANVAS - crate::glyph::PLAY_DIAMETER) * 0.5;
        let reaction_gap = gap - crate::glyph::REACTION_INSET;
        let mut left = row![].spacing(reaction_gap).align_y(Alignment::Center);
        if has_track {
            left = left.push(dislike_btn);
        }
        let left = left.push(row![shuffle_btn, prev_btn].spacing(gap));
        let mut right = row![row![next_btn, repeat_btn].spacing(gap)]
            .spacing(reaction_gap)
            .align_y(Alignment::Center);
        if has_track {
            right = right.push(like_btn);
        }
        row![left, play_btn, right]
        .spacing(gap - inset)
        .align_y(Alignment::Center)
        .into()
    }

    fn seek(&self, height: u32, deck: Option<(DeckPalette, bool)>) -> Element<'_, Message> {
        let active = self.track();
        let position = self.preview.unwrap_or(self.position);
        let playing = self.phase == Phase::Playing;
        let sample_time = (playing && !self.seeking && self.preview.is_none())
            .then_some(self.sample_time);
        let redraw_interval = (playing && !self.minimized && !self.hidden_to_tray)
            .then(|| std::time::Duration::from_micros(if self.focused && self.motion { 16_667 } else { 33_333 }));
        let cat = if self.prefs.nyan && active.is_some() {
            self.frames.image(if self.motion { self.frame } else { 0 })
        } else {
            None
        };
        let canvas = canvas(Rail {
            position,
            sample_time,
            redraw_interval,
            duration: self.duration,
            buffered: (!self.seeking && self.preview.is_none()).then_some(self.buffered).flatten(),
            seek_nonce: self.seek_nonce,
            interactive: self.ready(),
            cat,
            generation: self.generation,
            loop_range: self.loop_range,
            seeking: self.seeking && self.sample_time.elapsed().as_millis() >= 150,
            anim_phase: self.anim_phase,
            deck,
        })
        .height(height)
        .width(Fill)
        .into();
        let value = self.duration.filter(|duration| self.sidebar_keys_enabled() && self.ready() && duration.is_finite() && *duration > 0.0)
            .map(|duration| (self.position, duration));
        let palette = self.prefs.appearance.palette();
        let rail = Element::new(crate::seek::FocusRail::new(
            canvas, value, self.preview.is_some(), palette.accent, crate::seek::RailKind::Seek,
        ));
        let range = self.loop_range.filter(|_| self.ready() && self.preview.is_none());
        crate::deck_tooltip::loop_tips(rail, palette, range, self.duration, deck.is_some())
    }

    fn volume_controls(&self, p: DeckPalette, width: u32) -> Element<'_, Message> {
        let lang = self.prefs.appearance.language;
        let muted = self.prefs.volume <= 0.0;
        let controls = row![
            player_icon_btn(
                p,
                if muted {
                    Shape::Muted
                } else if self.prefs.volume < 0.5 {
                    Shape::VolumeLow
                } else {
                    Shape::Volume
                },
                None,
                if muted { tr(lang, "player.unmute") } else { tr(lang, "player.mute") },
                Some(Message::Mute),
                34,
                20.0,
            ),
            {
                let inset = crate::seek::VOLUME_RAIL_INSET;
                let widget_width = width + 2 * inset;
                let pointer = inset as f32 + self.prefs.volume * width as f32;
                let input = slider(0.0..=widget_width as f32, pointer, move |x| {
                    let ratio = crate::seek::volume_ratio(x, widget_width as f32);
                    Message::Volume((ratio * 100.0).round() / 100.0)
                })
                    .step(0.01_f32)
                    .on_release(Message::Save)
                    .width(widget_width)
                    .height(28)
                    .style(transparent_volume_slider);
                let paint = canvas(crate::seek::VolumeRail { value: self.prefs.volume, palette: p })
                    .width(widget_width)
                    .height(28);
                Element::new(crate::seek::FocusRail::new(
                    stack![input, paint].width(widget_width).height(28).into(),
                    self.sidebar_keys_enabled().then_some((self.prefs.volume.into(), 1.0)),
                    false, p.accent, crate::seek::RailKind::Volume,
                ))
            },
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        mouse_area(controls)
            .on_right_press(Message::OpenVolumeInput)
            .on_scroll(|delta| {
                let y = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y,
                    mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
                };
                Message::VolumeBy(if y == 0.0 { 0.0 } else { y.signum() * 0.05 })
            })
            .into()
    }
}

const FOOTER_DOWNLOAD_WIDTH: u32 = 32;
const FOOTER_TRACK_GAP: f32 = 10.0;
const FOOTER_TRACK_RIGHT_PAD: f32 = 8.0;

fn footer_track_info_width(width: f32, artwork: f32, has_action: bool) -> f32 {
    let action_space = if has_action { FOOTER_DOWNLOAD_WIDTH as f32 + FOOTER_TRACK_GAP } else { 0.0 };
    (width - artwork - FOOTER_TRACK_GAP - FOOTER_TRACK_RIGHT_PAD - action_space).max(0.0)
}

#[test]
fn footer_always_reserves_the_download_target_before_fitting_the_label() {
    assert_eq!(footer_track_info_width(240.0, 58.0, true), 122.0);
    assert_eq!(footer_track_info_width(240.0, 58.0, false), 164.0);
    assert_eq!(footer_track_info_width(100.0, 58.0, true), 0.0);
}

trait PipeInline<'a> {
    fn pipe_inline(self, right_panel: Option<Element<'a, Message>>) -> Element<'a, Message>;
}

impl<'a> PipeInline<'a> for Element<'a, Message> {
    fn pipe_inline(self, right_panel: Option<Element<'a, Message>>) -> Element<'a, Message> {
        if let Some(panel) = right_panel {
            row![self, panel].spacing(0).width(Fill).height(Fill).into()
        } else {
            self
        }
    }
}

fn clock(seconds: f64) -> String {
    let s = seconds as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}


#[cfg(test)]
mod overlay_geometry_tests {
    use super::{context_menu_left, menu_edge, menu_extent, step_title_suggestion, title_search_width};

    #[test]
    fn deck_context_surfaces_keep_the_tinted_fill_and_composited_border() {
        use super::{context_popover_style, menu_surface_style, Background, DeckDimming, DeckPalette};

        let palette = DeckPalette::for_dimming(DeckDimming::Light).with_cover_rgb(Some([220, 48, 20]));
        let background = palette.popover();
        let root = context_popover_style(palette, 0.5, 1.0);
        assert_eq!(root.background, Some(Background::Color(background)));
        assert_eq!(root.border.width, 1.0);
        assert_eq!(root.border.color.a, 1.0);
        assert!((root.border.color.r - (background.r * 0.9 + 0.1)).abs() < 1e-6);
        assert_eq!(root.shadow.blur_radius, 32.0);
        assert_eq!(root.shadow.offset.y, 8.0);
        assert_eq!(root.shadow.color.a, 0.5);

        let submenu = context_popover_style(palette, 0.6, 0.5);
        assert_eq!(submenu.border.color.a, 0.5);
        assert_eq!(submenu.shadow.color.a, 0.3);
        assert_eq!(submenu.shadow.blur_radius, root.shadow.blur_radius);

        let volume = menu_surface_style(palette, 3.0, 0.3);
        assert_eq!(volume.background, root.background);
        assert_eq!(volume.border.color, root.border.color);
        assert_eq!(volume.shadow.blur_radius, 24.0);
        assert_eq!(volume.shadow.color.a, 0.3);
    }

    #[test]
    fn context_menu_scale_uses_its_placed_center_and_inverse_hit_test() {
        use super::{context_menu_transform, context_submenu_opens_left};
        for x in [10.0, 620.0] {
            let bounds = iced::Rectangle { x, y: 440.0, width: 220.0, height: 150.0 };
            let transform = context_menu_transform(bounds, 0.0);
            let point = iced::Point::new(x + 44.0, 469.0);
            let drawn = point * transform;
            let hit = drawn * transform.inverse();
            assert!((hit.x - point.x).abs() < 0.001 && (hit.y - point.y).abs() < 0.001);
            let center = bounds.center() * transform;
            assert!((center.x - bounds.center().x).abs() < 0.001);
            assert!((center.y - (bounds.center().y - 4.75)).abs() < 0.001);
            assert_eq!(context_menu_transform(bounds, 1.0), iced::Transformation::IDENTITY);
        }
        assert!(!context_submenu_opens_left(599.0, 800.0));
        assert!(context_submenu_opens_left(601.0, 800.0));
    }

    #[test]
    fn context_menu_fades_in_and_submenu_reverses_without_reset() {
        use super::{context_menu_ease_out, context_menu_progress};
        let root = context_menu_progress(0.0, true, 0.05, 0.1);
        assert!(context_menu_ease_out(root) > root);
        assert_eq!(context_menu_progress(root, true, 0.05, 0.1), 1.0);
        let submenu = context_menu_progress(1.0, false, 0.1, 0.2);
        assert!((submenu - 0.5).abs() < 0.0001);
        assert!(context_menu_progress(submenu, true, 0.01, 0.15) > submenu);
        assert_eq!(context_menu_progress(submenu, false, 0.1, 0.2), 0.0);
    }

    #[test]
    fn search_history_deduplicates_case_and_keeps_three_recent_queries() {
        let mut history = vec!["Ambient".to_owned(), "Jazz".to_owned(), "Folk".to_owned()];
        assert!(!super::record_title_search(&mut history, "  "));
        assert!(super::record_title_search(&mut history, " jazz "));
        assert!(super::record_title_search(&mut history, "Classical"));
        assert_eq!(history, ["Classical", "jazz", "Ambient"]);
        let suggestions = vec!["Jazz".to_owned(), "Jazz piano".to_owned()];
        let merged = super::merge_title_suggestions(&history, &suggestions, "Ja");
        assert_eq!(merged.iter().map(|item| (item.query, item.recent)).collect::<Vec<_>>(),
            [("jazz", true), ("Jazz piano", false)]);
        let empty = super::merge_title_suggestions(&history, &suggestions, "");
        assert!(empty.iter().all(|item| item.recent));
    }

    #[test]
    fn context_menu_measures_rendered_labels() {
        assert!(super::context_menu_label_width("Find an alternative") > super::context_menu_label_width("Play"));
    }

    #[test]
    fn context_menu_flips_at_the_right_edge_and_fits_after_resize() {
        assert_eq!(context_menu_left(200.0, 224.0, 900.0), 200.0);
        assert_eq!(context_menu_left(880.0, 224.0, 900.0), 656.0);
        assert_eq!(context_menu_left(880.0, 224.0, 600.0), 366.0);
    }

    #[test]
    fn context_menu_and_submenu_fit_reduced_viewports() {
        assert_eq!(menu_edge(450.0, 210.0, 480.0), 260.0);
        assert_eq!(menu_edge(-100.0, 214.0, 480.0), 10.0);
        assert_eq!(menu_extent(258.0, 160.0), 140.0);
        assert_eq!(menu_edge(100.0, 140.0, 160.0), 10.0);
        assert_eq!(menu_extent(224.0, 5.0), 0.0);
    }

    #[test]
    fn context_submenu_tracks_the_visible_part_of_a_scrolled_anchor() {
        assert_eq!(super::context_menu_row_height(481.0), 34.0);
        assert_eq!(super::context_menu_row_height(480.0), 28.0);
        assert_eq!(super::visible_menu_row(120.0, 28.0, 65.0, 90.0), Some((55.0, 83.0)));
        assert_eq!(super::visible_menu_row(120.0, 28.0, 131.0, 90.0), Some((0.0, 17.0)));
        assert_eq!(super::visible_menu_row(120.0, 28.0, 148.0, 90.0), None);
    }

    #[test]
    fn context_submenu_uses_available_side_before_overlapping_the_parent() {
        assert_eq!(super::submenu_horizontal(400.0, 600.0, 240.0, 800.0), (160.0, 240.0, true));
        assert_eq!(super::submenu_horizontal(10.0, 210.0, 280.0, 470.0), (210.0, 250.0, false));
        let (x, width, _) = super::submenu_horizontal(10.0, 210.0, 260.0, 360.0);
        assert_eq!(menu_edge(x + 10.0, width, 360.0) + width, 350.0);
    }

    #[test]
    fn search_suggestion_selection_stops_at_the_first_and_last_option() {
        assert_eq!(step_title_suggestion(None, true, 0), None);
        assert_eq!(step_title_suggestion(None, true, 3), Some(0));
        assert_eq!(step_title_suggestion(Some(0), false, 3), None);
        assert_eq!(step_title_suggestion(Some(2), true, 3), Some(2));
        assert_eq!(step_title_suggestion(Some(2), false, 3), Some(1));
    }

    #[test]
    fn deck_search_uses_narrow_and_wide_width_limits() {
        assert_eq!(title_search_width(800.0), 256.0);
        assert_eq!(title_search_width(899.0), 280.0);
        assert!((title_search_width(900.0) - 324.0).abs() < 0.001);
        assert_eq!(title_search_width(1_200.0), 360.0);
    }
}
