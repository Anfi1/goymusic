use super::*;
use iced::advanced::{layout, overlay, renderer, widget::{tree, Operation, Tree}, Clipboard, Layout, Shell, Widget};

const DAY_HEIGHT: f32 = 32.0;
pub(super) const ROW_GAP: f32 = 0.0;
const OVERSCAN: f32 = ROW_HEIGHT * 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistoryViewport {
    start: f32,
    end: f32,
}

impl Default for HistoryViewport {
    fn default() -> Self {
        Self { start: 0.0, end: 768.0 }
    }
}

impl HistoryViewport {
    fn from_bounds(bounds: Rectangle, viewport: Rectangle) -> Self {
        if !bounds.height.is_finite() || !viewport.height.is_finite() {
            return Self::default();
        }
        let start = (viewport.y - bounds.y).clamp(0.0, bounds.height);
        let end = (viewport.y + viewport.height - bounds.y).clamp(start, bounds.height);
        Self {
            start: (start / ROW_HEIGHT).floor() * ROW_HEIGHT,
            end: (end / ROW_HEIGHT).ceil() * ROW_HEIGHT,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(day: &str) -> HistoryEntry {
        HistoryEntry {
            key: crate::history_store::HistoryKey::new(),
            track: EntityTrack::new(crate::catalog::EntityTrackData {
                track: Track::from_saved_catalog("fixture".into(), "Title".into(), "Artist".into()),
                artists: vec![], artist_ids: vec![], album: None, album_id: None, playlist_id: None,
                audio_playlist_id: None, duration: None, views: None, is_popular: false,
                like_status: None, is_available: None,
            }),
            played_today: false,
            played_at_ms: 0,
            listened_seconds: 0,
            day_label: day.into(),
            time_label: String::new(),
        }
    }

    #[test]
    fn row_window_bounds_layout_and_preserves_original_indices_across_day_headers() {
        let entries: Vec<_> = (0..200).map(|index| play(if index < 80 { "A" } else { "B" })).collect();
        let filtered: Vec<_> = (0..entries.len()).step_by(2).collect();
        let history = HistoryRows::from_filtered(&entries, filtered, Language::En);
        assert_eq!(history.rows.len(), 102);
        let viewport = HistoryViewport { start: 56.0 * 40.0, end: 56.0 * 40.0 + 300.0 };
        let (range, top, bottom) = history.layout(viewport);
        assert!(range.len() < 15);
        assert!(matches!(history.rows[41], HistoryRow::Day { original: 80 }));
        assert!(matches!(history.rows[42], HistoryRow::Track { number: 41, original: 80, .. }));
        assert_eq!(top + history.rows[range].iter().map(|row| row.height() + ROW_GAP).sum::<f32>() + bottom,
            history.offsets[history.rows.len()]);
    }

    #[test]
    fn viewport_tracks_table_origin_without_reporting_each_pixel_of_scroll() {
        let bounds = Rectangle { x: 0.0, y: 240.0, width: 400.0, height: 9000.0 };
        let viewport = Rectangle { x: 0.0, y: 300.0, width: 400.0, height: 210.0 };
        let first = HistoryViewport::from_bounds(bounds, viewport);
        assert_eq!(first, HistoryViewport { start: 54.0, end: 270.0 });
        assert_eq!(first, HistoryViewport::from_bounds(bounds, Rectangle { y: 299.0, ..viewport }));
        assert_ne!(first, HistoryViewport::from_bounds(bounds, Rectangle { y: 359.0, ..viewport }));
    }

    #[test]
    fn history_index_is_shared_and_rebuilt_on_ratings_rollback_and_replacement() {
        let mut state = DiscoveryState::default();
        state.replace_history(vec![play("A")]);
        state.history_liked_only = true;
        let mut likes = LikedIndex::new();
        let empty = history_rows(&state, &likes, Language::En);
        assert!(empty.indices.is_empty());
        assert!(Shared::ptr_eq(&empty, &history_rows(&state, &likes, Language::En)));

        let seq = likes.begin_rating("fixture", crate::catalog::LikeStatus::Like).unwrap();
        let filtered = history_rows(&state, &likes, Language::En);
        assert_eq!(filtered.indices, [0]);
        let selected = state.history[0].key;
        let (batch, start) = history_playback_rows(&state, &likes, Language::En, selected).unwrap();
        assert_eq!((batch.len(), start), (1, 0));
        assert!(Shared::ptr_eq(&filtered, &history_rows(&state, &likes, Language::En)));

        assert!(likes.finish_rating("fixture", seq, false));
        assert!(history_playback_rows(&state, &likes, Language::En, selected).is_none());
        assert!(history_rows(&state, &likes, Language::En).indices.is_empty());
        likes.hydrate_ids(["fixture"]);
        assert_eq!(history_rows(&state, &likes, Language::En).indices, [0]);
        state.replace_history(Vec::new());
        assert!(history_rows(&state, &likes, Language::En).indices.is_empty());
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum HistoryRow {
    Day { original: usize },
    Track { number: usize, original: usize },
}

impl HistoryRow {
    fn height(self) -> f32 {
        match self {
            Self::Day { .. } => DAY_HEIGHT,
            Self::Track { .. } => ROW_HEIGHT,
        }
    }
}

#[derive(Debug)]
pub(super) struct HistoryRows {
    pub indices: Vec<usize>,
    pub rows: Vec<HistoryRow>,
    offsets: Vec<f32>,
}

impl HistoryRows {
    pub fn from_filtered(entries: &[HistoryEntry], indices: Vec<usize>, lang: Language) -> Self {
        let mut rows = Vec::with_capacity(indices.len());
        let mut last_day = None;
        for (index, &original) in indices.iter().enumerate() {
            let label = day_label(&entries[original], lang);
            if last_day != Some(label) {
                rows.push(HistoryRow::Day { original });
                last_day = Some(label);
            }
            rows.push(HistoryRow::Track { number: index + 1, original });
        }
        let mut total = 0.0;
        let offsets = std::iter::once(0.0).chain(rows.iter().map(|row| {
            total += row.height() + ROW_GAP;
            total
        })).collect();
        Self { indices, rows, offsets }
    }

    pub fn range(&self, viewport: HistoryViewport) -> std::ops::Range<usize> {
        let start = self.offsets.partition_point(|offset| *offset <= viewport.start - OVERSCAN)
            .saturating_sub(1).min(self.rows.len());
        let end = self.offsets.partition_point(|offset| *offset < viewport.end + OVERSCAN)
            .min(self.rows.len()).max(start);
        start..end
    }

    pub fn layout(&self, viewport: HistoryViewport) -> (std::ops::Range<usize>, f32, f32) {
        let range = self.range(viewport);
        let top = self.offsets[range.start];
        let bottom = self.offsets[self.rows.len()] - self.offsets[range.end];
        (range, top, bottom)
    }
}

pub(super) fn day_label(entry: &HistoryEntry, lang: Language) -> &str {
    if !entry.day_label.trim().is_empty() {
        entry.day_label.as_str()
    } else if entry.played_today {
        tr(lang, "history.today")
    } else {
        loc(lang, "EARLIER", "РАНЕЕ")
    }
}

pub(super) fn day_heading<'a>(label: &str, palette: DeckPalette) -> Element<'a, Message> {
    day_bar(text(label.to_uppercase()).size(11).font(HISTORY_HEADING).color(palette.accent), palette)
}

pub(super) fn day_bar<'a>(content: impl Into<Element<'a, Message>>, palette: DeckPalette) -> Element<'a, Message> {
    iced::widget::column![
        container(content).width(FillLen).center_y(DAY_HEIGHT - 1.0).padding([0, 16])
            .style(|_| container::Style {
                background: Some(with_alpha(Color::WHITE, 0.02).into()),
                ..Default::default()
            }),
        container(Space::new().width(FillLen).height(1.0)).style(move |_| container::Style {
            background: Some(palette.border_subtle.into()),
            ..Default::default()
        }),
    ]
        .into()
}

pub(super) struct ObserveHistory<'a> {
    pub content: Element<'a, Message>,
    pub route: u64,
    pub filters: u64,
}

#[derive(Default)]
struct ObservedViewport(Option<(u64, u64, HistoryViewport)>);

impl Widget<Message, Theme, Renderer> for ObserveHistory<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<ObservedViewport>() }
    fn state(&self) -> tree::State { tree::State::new(ObservedViewport::default()) }
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.content)); }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        if matches!(event, iced::Event::Window(iced::window::Event::RedrawRequested(_))) {
            let reported = HistoryViewport::from_bounds(layout.bounds(), *viewport);
            let state = tree.state.downcast_mut::<ObservedViewport>();
            let current = (self.route, self.filters, reported);
            if state.0 != Some(current) {
                state.0 = Some(current);
                shell.publish(Message::HistoryViewport(self.route, self.filters, reported));
            }
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: iced::Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}
