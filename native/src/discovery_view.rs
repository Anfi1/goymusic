use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc as Shared;

use iced::widget::canvas::{self, path::Arc, Cache, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::widget::{
    button, column, container, image, mouse_area, pick_list, row, scrollable, slider, stack, text,
    text_input, Column, Row, Space,
};
use iced::{
    alignment, border, font, gradient, mouse, Alignment, Background, Color, ContentFit, Element,
    Fill as FillLen, Font, Gradient, Length, Point, Radians, Rectangle, Renderer, Size, Theme,
};

use crate::anim;
use crate::appearance::{DeckPalette, Language};
use crate::catalog::{EntityTrack, HomeItem, HomeSection, LikeStatus, Track, WaveStation};
use crate::home_view::{HomeSource, ShelfViewport};
use crate::i18n::tr;
use crate::liked_index::LikedIndex;
use crate::pictures::Picture;

mod wave_scroll;
mod history_charts;
pub use history_charts::{history_chart_artwork, history_charts, ChartPlayback};
pub(crate) use history_charts::{chart_portrait_key, history_chart_artist_ids};
mod history_virtual;
use history_virtual::{HistoryRow, HistoryRows, ObserveHistory};
pub use history_virtual::HistoryViewport;
mod history_calendar;
pub use history_calendar::{CalendarDate, HistoryCalendarAction};

const STRONG: Font = Font { weight: font::Weight::Bold, ..crate::ui::BODY };
const MEDIUM: Font = Font { weight: font::Weight::Semibold, ..crate::ui::BODY };
const HISTORY_HEADING: Font = Font { weight: font::Weight::ExtraBold, ..crate::ui::BODY };

const CARD_RADIUS: f32 = 5.0;
const ROW_HEIGHT: f32 = 54.0;
const LOCAL_ROW_HEIGHT: f32 = 50.0;
const LOCAL_ROW_GAP: f32 = 2.0;
const LOCAL_ROW_STRIDE: f32 = LOCAL_ROW_HEIGHT + LOCAL_ROW_GAP;
const LOCAL_BOTTOM_PAD: f32 = 24.0;
const LOCAL_OVERSCAN: usize = 3;
const ROW_COVER: f32 = 40.0;
const LOCAL_COVER: f32 = 36.0;
const DURATION_SLOT_W: f32 = 54.0;
const HISTORY_FILTER_H: f32 = 37.0;
const HISTORY_RATING_W: f32 = 44.0;
const HISTORY_DURATION_W: f32 = 44.0;
const WAVE_RIGHT_PANEL_W: f32 = 290.0;
const ASSUMED_SIDEBAR_W: f32 = 268.0;

// --- Enums ---

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WaveSource {
    #[default]
    YouTube,
    Yandex,
    SoundCloud,
}

impl WaveSource {
    pub const ALL: [Self; 3] = [Self::YouTube, Self::Yandex, Self::SoundCloud];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::YouTube => tr(lang, "settings.youtube"),
            Self::Yandex => tr(lang, "settings.yandex"),
            Self::SoundCloud => tr(lang, "settings.soundcloud"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WaveMood {
    #[default]
    Any,
    Energetic,
    Chill,
    Sad,
    Focus,
    Workout,
}

impl WaveMood {
    pub const ALL: [Self; 6] = [
        Self::Any,
        Self::Energetic,
        Self::Chill,
        Self::Sad,
        Self::Focus,
        Self::Workout,
    ];

    pub fn as_param(self) -> Option<&'static str> {
        match self {
            Self::Any => None,
            Self::Energetic => Some("energetic"),
            Self::Chill => Some("chill"),
            Self::Sad => Some("sad"),
            Self::Focus => Some("focus"),
            Self::Workout => Some("workout"),
        }
    }

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Any => loc(lang, "Any mood", "Любое"),
            Self::Energetic => loc(lang, "Energetic", "Энергичное"),
            Self::Chill => loc(lang, "Chill", "Спокойное"),
            Self::Sad => loc(lang, "Sad", "Грустное"),
            Self::Focus => loc(lang, "Focus", "Фокус"),
            Self::Workout => loc(lang, "Workout", "Тренировка"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum WaveFilter {
    #[default]
    All,
    MyMix,
    GoodMood,
    Sad,
    Sleep,
    Chill,
    Energy,
    Party,
    Focus,
    Throwback,
    Discovery,
    Genres,
    SoundCloud,
    Yandex,
}

impl WaveFilter {
    pub const BASE: [Self; 12] = [
        Self::All,
        Self::MyMix,
        Self::GoodMood,
        Self::Sad,
        Self::Sleep,
        Self::Chill,
        Self::Energy,
        Self::Party,
        Self::Focus,
        Self::Throwback,
        Self::Discovery,
        Self::Genres,
    ];

    pub const CURATE_POOL: [Self; 10] = [
        Self::MyMix,
        Self::GoodMood,
        Self::Sad,
        Self::Sleep,
        Self::Chill,
        Self::Energy,
        Self::Party,
        Self::Focus,
        Self::Throwback,
        Self::Discovery,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::All => tr(lang, "wave.all"),
            Self::MyMix => tr(lang, "wave.my_mix"),
            Self::GoodMood => tr(lang, "wave.good_mood"),
            Self::Sad => tr(lang, "wave.sad"),
            Self::Sleep => tr(lang, "wave.sleep"),
            Self::Chill => tr(lang, "wave.chill"),
            Self::Energy => tr(lang, "wave.energy"),
            Self::Party => tr(lang, "wave.party"),
            Self::Focus => tr(lang, "wave.focus"),
            Self::Throwback => tr(lang, "wave.throwback"),
            Self::Discovery => tr(lang, "wave.discovery"),
            Self::Genres => tr(lang, "wave.genres"),
            Self::SoundCloud => tr(lang, "settings.soundcloud"),
            Self::Yandex => tr(lang, "settings.yandex"),
        }
    }

    pub fn emoji(self) -> &'static str {
        match self {
            Self::All => "✨",
            Self::MyMix => "🎵",
            Self::GoodMood => "😊",
            Self::Sad => "🌧",
            Self::Sleep => "🌙",
            Self::Chill => "🌊",
            Self::Energy => "⚡",
            Self::Party => "🎉",
            Self::Focus => "🎯",
            Self::Throwback => "📼",
            Self::Discovery => "🧭",
            Self::Genres => "🎛",
            Self::SoundCloud => "☁",
            Self::Yandex => "★",
        }
    }

    pub fn accent(self, palette: DeckPalette) -> Color {
        match self {
            Self::All => Color::from_rgb8(0xf9, 0xe2, 0xaf),
            Self::MyMix => palette.accent,
            Self::GoodMood => Color::from_rgb8(0xf9, 0xe2, 0xaf),
            Self::Sad => Color::from_rgb8(0x89, 0xb4, 0xfa),
            Self::Sleep => Color::from_rgb8(0xb4, 0xbe, 0xfe),
            Self::Chill => Color::from_rgb8(0x94, 0xe2, 0xd5),
            Self::Energy => Color::from_rgb8(0xfa, 0xb3, 0x87),
            Self::Party => Color::from_rgb8(0xf3, 0x8b, 0xa8),
            Self::Focus => Color::from_rgb8(0xa6, 0xe3, 0xa1),
            Self::Throwback => Color::from_rgb8(0xcb, 0xa6, 0xf7),
            Self::Discovery => Color::from_rgb8(0x89, 0xdc, 0xeb),
            Self::Genres => Color::from_rgb8(0xf5, 0xc2, 0xe7),
            Self::SoundCloud => palette.brand_soundcloud,
            Self::Yandex => palette.brand_yandex,
        }
    }
}

#[derive(Default)]
pub struct WaveRefresh {
    waiting: Vec<&'static str>,
    first_error: Option<String>,
}

impl WaveRefresh {
    pub fn start(stations: &mut Vec<WaveStation>, soundcloud: bool, yandex: bool) -> Self {
        let mut waiting = vec!["youtube"];
        if soundcloud { waiting.push("soundcloud"); }
        if yandex { waiting.push("yandex"); }
        stations.retain(|station| waiting.contains(&station.source.as_str()));
        Self { waiting, first_error: None }
    }

    pub fn pending(&self) -> bool { !self.waiting.is_empty() }

    pub fn pending_source(&self, source: &str) -> bool { self.waiting.iter().any(|waiting| *waiting == source) }

    pub fn failure(&self, empty: bool) -> Option<String> {
        if self.pending() || !empty { None } else { self.first_error.clone() }
    }

    pub fn receive(&mut self, stations: &mut Vec<WaveStation>, source: &'static str,
        result: Result<Vec<WaveStation>, String>) -> bool
    {
        let Some(index) = self.waiting.iter().position(|key| *key == source) else { return false; };
        self.waiting.swap_remove(index);
        match result {
            Ok(items) => {
                stations.retain(|station| station.source != source);
                stations.extend(items);
                // Порядок станций одинаков при любой очередности ответов.
                stations.sort_by_key(|s| match s.source.as_str() {
                    "soundcloud" => 0, "youtube" => 1, _ => 2,
                });
            }
            Err(error) => { self.first_error.get_or_insert(error); }
        }
        true
    }
}

pub(crate) fn wave_category(title: &str) -> Option<WaveFilter> {
    use WaveFilter::*;
    let title = title.trim();
    let title = title.rsplit_once(char::is_whitespace)
        .filter(|(_, suffix)| suffix.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(title, |(stem, _)| stem);
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().replace("супермикс", "микс");
    [
        (MyMix, &["мой микс", "my mix"][..]),
        (GoodMood, &["хорошего настроен", "good mood"]),
        (Sad, &["грустн", "sad"]),
        (Sleep, &["для сна", "sleep"]),
        (Chill, &["отдых", "chill", "романтич", "romantic"]),
        (Energy, &["фитнес", "бодрост", "fitness", "energy"]),
        (Party, &["вечеринк", "party", "коачелл"]),
        (Focus, &["концентрац", "focus"]),
        (Throwback, &["архивн", "риплей", "replay", "archiv"]),
        (Discovery, &["рекоменд", "новых релизов", "new release", "discover"]),
    ].into_iter().find(|(_, words)| words.iter().any(|word| title.contains(*word))).map(|(filter, _)| filter)
}

fn visible_wave_stations<'a>(
    stations: &'a [WaveStation], filter: WaveFilter, selected: Option<&str>, soundcloud: bool, yandex: bool,
) -> Vec<&'a WaveStation> {
    let enabled = |s: &&WaveStation| match s.source.as_str() {
        "soundcloud" => soundcloud,
        "yandex" => yandex,
        _ => true,
    };
    let mut visible: Vec<_> = stations.iter().filter(enabled).filter(|station| {
        match filter {
            WaveFilter::All => station.source != "youtube" || {
                let title = station.title.to_lowercase();
                ["супер", "super", "рекоменд", "новых релизов", "new release", "архив", "replay", "риплей"]
                    .iter().any(|word| title.contains(*word))
            },
            WaveFilter::Genres | WaveFilter::SoundCloud => station.source == "soundcloud",
            WaveFilter::Yandex => station.source == "yandex",
            category => station.source == "youtube" && wave_category(&station.title) == Some(category),
        }
    }).collect();
    if filter == WaveFilter::All {
        if !visible.iter().any(|station| station.source == "youtube") {
            visible.extend(stations.iter().filter(|station| station.source == "youtube"));
        }
        visible.sort_by_key(|station| match station.source.as_str() {
            "youtube" => 0, "soundcloud" => 1, _ => 2,
        });
    }
    if let Some(id) = selected {
        if !visible.iter().any(|station| station.id == id) {
            if let Some(station) = stations.iter().filter(enabled)
                .find(|station| station.id == id && (filter != WaveFilter::Yandex || station.source == "yandex"))
            {
                visible.insert(0, station);
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    visible.retain(|station| seen.insert(station.id.as_str()));
    visible
}

fn visible_wave_artwork(stations: &[&WaveStation], synthetic_count: usize, window: wave_scroll::StationWindow) -> Vec<(String, String)> {
    let count = stations.len() + synthetic_count;
    if count == 0 { return Vec::new(); }
    let visible = window.visible_first..window.visible_end;
    let ordered = visible.clone().chain((window.first..window.end).filter(|index| !visible.contains(index)));
    let mut artwork = Vec::new();
    for row in ordered {
        let position = row % count;
        let Some(station) = position.checked_sub(synthetic_count).and_then(|index| stations.get(index)) else {
            continue;
        };
        let Some(url) = station.thumb_url.as_ref().filter(|url| !url.is_empty()) else { continue; };
        if !artwork.iter().any(|(id, _)| id == &station.id) {
            artwork.push((station.id.clone(), url.clone()));
        }
    }
    artwork
}

impl DiscoveryState {
    pub fn select_wave_filter_station(&mut self) -> Option<(String, String)> {
        let source = match self.wave_filter {
            WaveFilter::SoundCloud | WaveFilter::Genres => "soundcloud",
            WaveFilter::Yandex => "yandex",
            _ => return None,
        };
        if self.wave_stations.iter().any(|station| {
            station.source == source && self.wave_selected_id.as_deref() == Some(station.id.as_str())
        }) {
            return None;
        }
        let candidate = self.wave_stations.iter().find(|station| station.source == source);
        self.wave_selected_id = candidate.map(|station| station.id.clone());
        candidate.map(|station| (station.id.clone(), station.source.clone()))
    }
}

fn wave_cover_size(width: f32, height: f32, available: f32) -> f32 {
    let edge = if width <= 1150.0 { (width * 0.21).clamp(118.0, 210.0) }
        else { (width * 0.26).clamp(140.0, 300.0) };
    edge.min(height * 0.42).min(available)
}

struct WaveStage {
    left: f32,
    content: f32,
    button: f32,
    play: f32,
    spacing: f32,
}

fn wave_stage(width: f32, viewport: f32, pane: f32, panel_t: f32, focus: f32) -> WaveStage {
    let base = if width <= 1150.0 {
        (viewport * 0.36).clamp(300.0, 440.0)
    } else {
        (viewport * 0.38).clamp(260.0, 560.0)
    }.min((viewport - 232.0).max(0.0));
    let left = (base + (focus - base) * panel_t).min(pane.max(0.0));
    let available = (pane - left).max(0.0);
    let inset = (viewport * 0.022).clamp(16.0, 32.0).min(available * 0.04);
    let content = (available.min(560.0) - 2.0 * inset).max(0.0);
    let (button, play, spacing) = if content <= 470.0 {
        ((content * 0.10).clamp(36.0, 46.0), (content * 0.135).clamp(48.0, 60.0),
            (content * 0.025).clamp(6.0, 16.0))
    } else {
        ((width * 0.055).clamp(40.0, 48.0), (width * 0.07).clamp(52.0, 64.0),
            (width * 0.02).clamp(10.0, 20.0))
    };
    // При крупном масштабе интерфейса доступно меньше ширины, чем у минимального ряда CSS.
    let scale = (content / (5.0 * (button + spacing) + play)).min(1.0);
    WaveStage { left, content, button: button * scale, play: play * scale, spacing: spacing * scale }
}

#[cfg(test)]
#[test]
fn wave_stage_controls_fit_with_and_without_inline_panel() {
    let wide = wave_stage(1920.0, 1708.0, 1708.0, 0.0, 0.0);
    assert_eq!(wide.left, 560.0);
    assert_eq!(wide.play + 5.0 * (wide.button + wide.spacing), 404.0);
    for (width, pane, open) in [(1024.0, 812.0, false), (1024.0, 358.0, true), (683.0, 192.0, true)] {
        let stage = wave_stage(width, pane, pane, if open { 1.0 } else { 0.0 }, 0.0);
        assert!(stage.content <= pane - stage.left);
        assert!(stage.play + 5.0 * (stage.button + stage.spacing) <= stage.content + 0.001);
    }
}

pub fn wave_panel_width(window: f32, width: f32, lyrics: bool) -> f32 {
    let recommended = if lyrics && width <= 1180.0 { (width * 0.50).clamp(360.0, 590.0) }
        else if lyrics { (width * 0.56).clamp(440.0, 860.0) }
        else if window <= 1150.0 { (width * 0.32).clamp(260.0, 340.0) }
        else { (width * 0.34).clamp(300.0, 440.0) };
    recommended.min((width - 228.0).max(width * 0.44))
}

#[cfg(test)]
#[test]
fn narrow_wave_panels_leave_enough_room_for_controls() {
    assert_eq!(wave_panel_width(1024.0, 812.0, false), 260.0);
    assert_eq!(wave_panel_width(1024.0, 812.0, true), 406.0);
    assert!(471.0 - wave_panel_width(683.0, 471.0, true) >= 228.0);
}

#[cfg(test)]
mod wave_station_tests {
    use super::*;

    #[test]
    fn wave_platform_selects_its_first_station_and_keeps_a_matching_selection() {
        let mut state = DiscoveryState::default();
        state.wave_stations = vec![station("yt", "YouTube", "youtube"),
            station("sc", "SoundCloud", "soundcloud")];
        state.wave_selected_id = Some("yt".into());
        state.wave_filter = WaveFilter::Genres;
        assert_eq!(state.select_wave_filter_station(), Some(("sc".into(), "soundcloud".into())));
        assert_eq!(state.select_wave_filter_station(), None);
        state.wave_filter = WaveFilter::Yandex;
        assert_eq!(state.select_wave_filter_station(), None);
        assert!(state.wave_selected_id.is_none());
    }

    #[test]
    fn cover_obeys_deck_viewport_limits() {
        assert_eq!(wave_cover_size(1920.0, 1046.0, 600.0), 300.0);
        assert_eq!(wave_cover_size(1024.0, 700.0, 400.0), 210.0);
        assert_eq!(wave_cover_size(1920.0, 400.0, 600.0), 168.0);
    }

    fn station(id: &str, title: &str, source: &str) -> WaveStation {
        WaveStation { id: id.into(), title: title.into(), thumb_url: None, source: source.into() }
    }

    #[test]
    fn filters_keep_the_active_mix_and_do_not_mix_disabled_sources() {
        let rows = [
            station("sc", "Genres", "soundcloud"),
            station("ya", "Моя волна", "yandex"),
            station("gold", "My Supermix", "youtube"),
            station("sleep", "Микс для сна 1", "youtube"),
        ];
        let ids = |filter, sc, ya| visible_wave_stations(&rows, filter, Some("sleep"), sc, ya)
            .into_iter().map(|s| s.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids(WaveFilter::All, true, true), ["sleep", "gold", "sc", "ya"]);
        assert_eq!(ids(WaveFilter::Sleep, false, false), ["sleep"]);
        assert_eq!(ids(WaveFilter::Yandex, true, true), ["ya"]);
        assert!(ids(WaveFilter::Yandex, true, false).is_empty());
        assert_eq!(visible_wave_stations(&rows[3..], WaveFilter::All, None, false, false)[0].id, "sleep");
    }

    #[test]
    fn loop_artwork_prioritizes_visible_stations_skipping_for_you_and_duplicate_copies() {
        let stations = (0..24).map(|index| {
            let mut item = station(&format!("asset-{index}"), "Station", "youtube");
            item.thumb_url = Some(format!("https://example.test/cover-{index}"));
            item
        }).collect::<Vec<_>>();
        let stations = stations.iter().collect::<Vec<_>>();
        let window = wave_scroll::StationWindow {
            first: 20, end: 29, visible_first: 23, visible_end: 28, shift: -100,
        };
        let art = visible_wave_artwork(&stations, 1, window);
        assert_eq!(art.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["asset-22", "asset-23", "asset-0", "asset-1", "asset-19", "asset-20", "asset-21", "asset-2"]);
        let window = wave_scroll::StationWindow { first: 0, end: 24, visible_first: 6, visible_end: 11, shift: 0 };
        let art = visible_wave_artwork(&stations[..3], 1, window);
        assert_eq!(art.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["asset-1", "asset-2", "asset-0"]);
        let window = wave_scroll::StationWindow { first: 0, end: 10, visible_first: 5, visible_end: 9, shift: 0 };
        let curated_and_for_you = visible_wave_artwork(&stations[..3], 2, window);
        assert_eq!(curated_and_for_you.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["asset-0", "asset-1", "asset-2"]);
    }

    #[test]
    fn fast_wave_stations_are_visible_while_independent_providers_are_waiting() {
        let mut rows = Vec::new();
        let mut refresh = WaveRefresh::start(&mut rows, true, true);
        assert!(refresh.receive(&mut rows, "youtube", Ok(vec![station("yt", "Mix", "youtube")])));
        assert_eq!(rows[0].id, "yt");
        assert!(refresh.pending());
        assert!(!refresh.receive(&mut rows, "youtube", Ok(vec![])));
        assert!(refresh.receive(&mut rows, "yandex", Err("failed".into())));
        assert!(refresh.receive(&mut rows, "soundcloud", Ok(vec![station("sc", "SC", "soundcloud")])));
        assert_eq!(rows.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["sc", "yt"]);
        assert!(!refresh.pending());
    }

    #[test]
    fn a_failed_provider_preserves_its_previous_stations_only_while_enabled() {
        let previous = vec![station("yt", "YouTube", "youtube"), station("sc", "SoundCloud", "soundcloud")];
        let mut rows = previous;
        let mut refresh = WaveRefresh::start(&mut rows, false, true);
        assert!(refresh.receive(&mut rows, "youtube", Err("temporarily unavailable".into())));
        assert!(refresh.pending() && refresh.failure(true).is_none());
        assert!(!refresh.receive(&mut rows, "soundcloud", Ok(vec![])));
        assert!(refresh.receive(&mut rows, "yandex", Ok(vec![station("ya", "Yandex", "yandex")])));
        assert!(!refresh.pending() && refresh.failure(rows.is_empty()).is_none());
        assert_eq!(rows.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["yt", "ya"]);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryDateRange {
    #[default]
    AllTime,
    Today,
    Last7Days,
    Last30Days,
    Custom { start: CalendarDate, end: Option<CalendarDate> },
}

impl HistoryDateRange {
    pub const ALL: [Self; 4] = [Self::AllTime, Self::Today, Self::Last7Days, Self::Last30Days];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::AllTime => loc(lang, "All Time", tr(lang, "history.all_time")),
            Self::Today => tr(lang, "history.today"),
            Self::Last7Days => tr(lang, "history.last_7d"),
            Self::Last30Days => tr(lang, "history.last_30d"),
            Self::Custom { .. } => tr(lang, "history.calendar.range"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryChartPeriod {
    Week,
    Month,
    Season,
    Year,
    #[default]
    All,
}

impl HistoryChartPeriod {
    pub const ALL: [Self; 5] = [Self::Week, Self::Month, Self::Season, Self::Year, Self::All];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Week => tr(lang, "history.week"),
            Self::Month => tr(lang, "history.month"),
            Self::Season => loc(lang, "Season", "Сезон"),
            Self::Year => tr(lang, "history.year"),
            Self::All => loc(lang, "All", "Все"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryChartMetric {
    #[default]
    Artists,
    Tracks,
    Albums,
}

impl HistoryChartMetric {
    pub const ALL: [Self; 3] = [Self::Artists, Self::Tracks, Self::Albums];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Artists => loc(lang, "Artists", "Артисты"),
            Self::Tracks => loc(lang, "Tracks", "Треки"),
            Self::Albums => loc(lang, "Albums", "Альбомы"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LibraryViewTab {
    #[default]
    Playlists,
    Albums,
    Artists,
    Songs,
    Subscriptions,
}

impl LibraryViewTab {
    pub const ALL: [Self; 5] = [
        Self::Playlists,
        Self::Albums,
        Self::Artists,
        Self::Songs,
        Self::Subscriptions,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Playlists => tr(lang, "collection.playlists"),
            Self::Albums => tr(lang, "collection.albums"),
            Self::Artists => tr(lang, "collection.artists"),
            Self::Songs => tr(lang, "library.tab_songs"),
            Self::Subscriptions => tr(lang, "library.tab_subscriptions"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LibrarySort {
    #[default]
    RecentlyAdded,
    TitleAsc,
    TitleDesc,
    MostSongs,
}

impl LibrarySort {
    pub const ALL: [Self; 4] = [
        Self::RecentlyAdded,
        Self::TitleAsc,
        Self::TitleDesc,
        Self::MostSongs,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        match self {
            Self::RecentlyAdded => tr(lang, "library.sort_recent"),
            Self::TitleAsc => tr(lang, "library.sort_az"),
            Self::TitleDesc => tr(lang, "library.sort_za"),
            Self::MostSongs => tr(lang, "library.sort_most_songs"),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct LocOpt<T: Copy + Eq> {
    value: T,
    label: &'static str,
}

impl<T: Copy + Eq> fmt::Display for LocOpt<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label)
    }
}

// --- State ---

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub key: crate::history_store::HistoryKey,
    pub track: EntityTrack,
    pub played_today: bool,
    pub played_at_ms: u64,
    pub listened_seconds: u64,
    pub day_label: String,
    pub time_label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HistoryRowAction {
    pub route: u64,
    pub filters: u64,
    pub key: crate::history_store::HistoryKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HistoryRatingControls {
    pub rating: LikeStatus,
    pub pending: Option<LikeStatus>,
    pub provider_epoch: Option<u64>,
    pub like: bool,
    pub dislike: bool,
}

impl HistoryRatingControls {
    fn supports(self, action: LikeStatus) -> bool {
        match action {
            LikeStatus::Like => self.like,
            LikeStatus::Dislike => self.dislike,
            LikeStatus::Indifferent => false,
        }
    }

    fn visible(self, action: LikeStatus, hovered: bool) -> bool {
        self.supports(action) && (self.rating == action || self.pending == Some(action)
            || (hovered && self.provider_epoch.is_some()))
    }

    pub(crate) fn toggle(self, action: LikeStatus, expected: LikeStatus, epoch: Option<u64>) -> Option<LikeStatus> {
        (self.supports(action) && self.pending.is_none() && self.provider_epoch.is_some()
            && self.provider_epoch == epoch && self.rating == expected)
            .then_some(if self.rating == action { LikeStatus::Indifferent } else { action })
    }
}

#[derive(Clone, Debug)]
struct HistoryIndexCache {
    key: (u64, u64, Option<u64>, Language, Option<CalendarDate>),
    rows: Shared<HistoryRows>,
}

#[derive(Clone, Debug)]
pub struct DiscoveryState {
    // New Releases
    pub releases: Vec<HomeItem>,
    pub releases_sections: Vec<HomeSection>,
    pub releases_viewports: HashMap<u64, ReleasesViewport>,
    pub releases_hovered: Option<String>,
    pub releases_artwork_hovered: Option<String>,
    pub releases_source: HomeSource,
    pub releases_toggle_t: f32,
    pub releases_loading: bool,
    pub releases_error: Option<String>,
    // My Wave
    pub wave_source: WaveSource,
    pub wave_mood: WaveMood,
    pub wave_filter: WaveFilter,
    pub wave_filter_viewport: ShelfViewport,
    pub wave_filter_scroll: Option<(u64, f32)>,
    pub wave_stations: Vec<WaveStation>,
    pub wave_yandex_genre: Option<(String, String)>,
    pub wave_station_artwork: Vec<(String, String)>,
    pub wave_selected_id: Option<String>,
    pub wave_loading: bool,
    pub wave_error: Option<String>,
    pub wave_active: bool,
    pub wave_curate_open: bool,
    pub wave_curate_moods: Vec<WaveFilter>,
    pub wave_curate_building: bool,
    pub wave_curate_error: Option<&'static str>,
    pub wave_curate_focus_index: usize,
    pub wave_curated: Option<crate::wave_curate::CuratedMix>,
    // History
    pub history: Vec<HistoryEntry>,
    pub(crate) history_materialized: bool,
    pub history_loading: bool,
    pub history_error: Option<String>,
    pub history_load_issue: Option<crate::history_store::HistoryLoadIssue>,
    pub history_search: String,
    pub history_liked_only: bool,
    pub history_date_range: HistoryDateRange,
    history_calendar: Option<history_calendar::Calendar>,
    pub history_route: u64,
    pub history_filter_revision: u64,
    history_hover: Option<HistoryRowAction>,
    history_data_revision: u64,
    history_listening_revision: u64,
    history_chart_cache: RefCell<Option<history_charts::ChartCache>>,
    pub(crate) history_chart_portraits: history_charts::ChartPortraits,
    history_index: RefCell<Option<HistoryIndexCache>>,
    pub history_viewports: HashMap<u64, HistoryViewport>,
    pub history_charts_open: bool,
    pub history_chart_period: HistoryChartPeriod,
    pub history_chart_metric: HistoryChartMetric,
    pub history_chart_selected: Option<usize>,
    pub history_confirm_clear: bool,
    // Library
    pub library_view_tab: LibraryViewTab,
    pub library_sort: LibrarySort,
    pub library_items: Vec<HomeItem>,
    pub library_songs: Vec<EntityTrack>,
    library_order: Vec<usize>,
    pub library_viewport: LibraryViewport,
    pub library_revision: u64,
    pub library_loading: bool,
    pub library_error: Option<String>,
    pub new_playlist_title: String,
    pub creating_playlist: bool,
    // Local
    pub local_folder: Option<PathBuf>,
    pub local_tracks: Vec<Track>,
    pub local_viewports: HashMap<u64, std::ops::Range<usize>>,
    pub local_view_generation: u64,
    pub local_scanning: bool,
    pub local_error: Option<String>,
}

impl Default for DiscoveryState {
    fn default() -> Self {
        Self {
            releases: Vec::new(),
            releases_sections: Vec::new(),
            releases_viewports: HashMap::new(),
            releases_hovered: None,
            releases_artwork_hovered: None,
            releases_source: HomeSource::YouTube,
            releases_toggle_t: 0.0,
            releases_loading: false,
            releases_error: None,
            wave_source: WaveSource::YouTube,
            wave_mood: WaveMood::Any,
            wave_filter: WaveFilter::All,
            wave_filter_viewport: ShelfViewport::default(),
            wave_filter_scroll: None,
            wave_stations: Vec::new(),
            wave_yandex_genre: None,
            wave_station_artwork: Vec::new(),
            wave_selected_id: None,
            wave_loading: false,
            wave_error: None,
            wave_active: false,
            wave_curate_open: false,
            wave_curate_moods: Vec::new(),
            wave_curate_building: false,
            wave_curate_error: None,
            wave_curate_focus_index: 0,
            wave_curated: None,
            history: Vec::new(),
            history_materialized: false,
            history_loading: false,
            history_error: None,
            history_load_issue: None,
            history_search: String::new(),
            history_liked_only: false,
            history_date_range: HistoryDateRange::AllTime,
            history_calendar: None,
            history_route: 0,
            history_filter_revision: 0,
            history_hover: None,
            history_data_revision: 0,
            history_listening_revision: 0,
            history_chart_cache: RefCell::new(None),
            history_chart_portraits: history_charts::ChartPortraits::default(),
            history_index: RefCell::new(None),
            history_viewports: HashMap::new(),
            history_charts_open: false,
            history_chart_period: HistoryChartPeriod::All,
            history_chart_metric: HistoryChartMetric::Artists,
            history_chart_selected: None,
            history_confirm_clear: false,
            library_view_tab: LibraryViewTab::Playlists,
            library_sort: LibrarySort::RecentlyAdded,
            library_items: Vec::new(),
            library_songs: Vec::new(),
            library_order: Vec::new(),
            library_viewport: LibraryViewport::default(),
            library_revision: 0,
            library_loading: false,
            library_error: None,
            new_playlist_title: String::new(),
            creating_playlist: false,
            local_folder: None,
            local_tracks: Vec::new(),
            local_viewports: HashMap::new(),
            local_view_generation: 0,
            local_scanning: false,
            local_error: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Message {
    // New Releases
    SwitchReleasesSource(HomeSource),
    OpenRelease(HomeItem),
    PlayRelease(HomeItem),
    ReleaseCard { route: u64, key: String, message: Box<crate::home_view::Message> },
    ReleasesViewport(u64, ReleasesViewport),
    ReleasesSize(u64, Size),
    RetryReleases,
    // My Wave
    SelectWaveSource(WaveSource),
    SelectWaveMood(WaveMood),
    SelectWaveFilter(WaveFilter),
    ScrollWaveFilters(f32),
    WaveFilterViewport(ShelfViewport),
    WaveStationArtwork(WaveFilter, Vec<(String, String)>),
    SelectWaveStation(WaveStation),
    PlayWaveStation(String),
    ToggleCuratePanel,
    ToggleCurateMood(WaveFilter),
    BuildCuratedMix,
    CloseCuratePanel,
    CuratePanelSurface,
    StartWave,
    StartPersonalWave,
    PrevWaveTrack,
    NextWaveTrack,
    ToggleWavePlay,
    ToggleWaveShuffle,
    CycleWaveRepeat,
    ToggleWaveLike,
    ToggleWaveDislike,
    ToggleWaveMute,
    SetWaveVolume(f32),
    AdjustWaveVolume(f32),
    OpenWaveVolumeInput,
    ToggleWaveQueue,
    ToggleWaveLyrics,
    DownloadCurrentTrack,
    OpenCoverViewer,
    RetryWave,
    // History
    PlayHistory(Track),
    PlayHistoryRow(crate::history_store::HistoryKey),
    HoverHistoryRow(HistoryRowAction, bool),
    RateHistoryRow(HistoryRowAction, LikeStatus, LikeStatus, Option<u64>),
    HistorySearchInput(String),
    ToggleHistoryLikedOnly,
    SetHistoryDateRange(HistoryDateRange),
    HistoryCalendar(HistoryCalendarAction),
    HistoryViewport(u64, u64, HistoryViewport),
    ToggleHistoryCharts,
    SetHistoryChartPeriod(HistoryChartPeriod),
    SetHistoryChartMetric(HistoryChartMetric),
    HoverHistoryChartSlice { index: usize, entered: bool },
    OpenHistoryChartAlbum(String),
    RequestClearHistory,
    CancelClearHistory,
    ClearHistory,
    RefreshHistory,
    // Library
    SelectLibraryViewTab(LibraryViewTab),
    LibraryViewport(u64, LibraryViewport),
    SetLibrarySort(LibrarySort),
    ShuffleLibrarySongs,
    OpenLibraryItem(HomeItem),
    PlayLibraryItem(HomeItem),
    PlayLibrarySong(usize, String),
    NewPlaylistInput(String),
    CreatePlaylist,
    RetryLibrary,
    // Local
    ChooseLocalFolder,
    OpenLocalFiles,
    RescanLocal,
    PlayLocal(usize, String),
    LocalViewport { route: u64, generation: u64, rows: usize, range: std::ops::Range<usize> },
    // Shared
    OpenArtist { id: String },
    ContextMenuItem(HomeItem),
    TrackContextMenu {
        track: Track,
        remove_history_entry: Option<crate::history_store::HistoryKey>,
    },
}

// --- 1. New Releases (02_new_releases.png) ---

const RELEASES_GUTTER: f32 = 24.0;
const RELEASES_GRID_GAP: f32 = 20.0;
const RELEASES_SECTION_GAP: f32 = 40.0;
const RELEASES_TOP_PAD: f32 = 16.0;
const RELEASES_BOTTOM_PAD: f32 = 24.0;
const RELEASES_HEADER_HEIGHT: f32 = 40.0;
const RELEASES_HEADER_GAP: f32 = 24.0;
const RELEASES_BODY_TOP: f32 = RELEASES_TOP_PAD + RELEASES_HEADER_HEIGHT + RELEASES_HEADER_GAP;

pub fn new_releases_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("discovery-new-releases")
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReleasesViewport {
    pub offset: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy)]
pub struct ReleasePlayback<'a> {
    pub track: Option<&'a str>,
    pub collection: Option<&'a str>,
    pub loading_card: Option<&'a str>,
    pub playing: bool,
    pub loading: bool,
}

fn releases_grid(width: f32) -> (usize, f32) {
    let inner = (width - 2.0 * RELEASES_GUTTER).max(1.0);
    let columns = ((inner + RELEASES_GRID_GAP) / (140.0 + RELEASES_GRID_GAP)).floor().max(1.0);
    let card = (inner - (columns - 1.0) * RELEASES_GRID_GAP) / columns;
    (columns as usize, card.max(1.0))
}

pub fn releases_viewport(state: &DiscoveryState, route: u64) -> ReleasesViewport {
    state.releases_viewports.get(&route).copied().unwrap_or_default()
}

pub fn release_artwork_edge(state: &DiscoveryState, route: u64, fallback_width: f32) -> f32 {
    let measured = releases_viewport(state, route).width;
    let width = if measured > 0.0 { measured } else { fallback_width - ASSUMED_SIDEBAR_W };
    (releases_grid(width).1 - 2.0 * crate::home_view::CARD_PADDING).max(1.0)
}

pub(crate) fn release_slices(state: &DiscoveryState) -> impl Iterator<Item = &[HomeItem]> {
    state.releases_sections.iter().map(|section| section.items.as_slice())
        .chain(state.releases_sections.is_empty().then_some(state.releases.as_slice()))
        .filter(|items| !items.is_empty())
}

#[derive(Clone, Copy)]
struct ReleaseGrid {
    columns: usize,
    card: f32,
    row: f32,
}

impl ReleaseGrid {
    fn new(width: f32) -> Self {
        let (columns, card) = releases_grid(width);
        Self { columns, card, row: crate::home_view::card_height(card) }
    }

    fn step(self) -> f32 { self.row + RELEASES_GRID_GAP }

    fn sections(self, state: &DiscoveryState) -> impl Iterator<Item = (f32, &[HomeItem])> {
        release_slices(state).scan(0.0, move |top, items| {
            let current = *top;
            *top += items.len().div_ceil(self.columns) as f32 * self.step()
                - RELEASES_GRID_GAP + RELEASES_SECTION_GAP;
            Some((current, items))
        })
    }

    fn height(self, state: &DiscoveryState) -> f32 {
        self.sections(state).last().map_or(0.0, |(top, items)| {
            top + items.len().div_ceil(self.columns) as f32 * self.step() - RELEASES_GRID_GAP
        })
    }

    fn max_offset(self, state: &DiscoveryState, height: f32) -> f32 {
        let total = RELEASES_BODY_TOP + self.height(state) + RELEASES_BOTTOM_PAD;
        (total - height).max(0.0)
    }

    fn view(self, state: &DiscoveryState, viewport: ReleasesViewport) -> std::ops::Range<f32> {
        let height = viewport.height.max(0.0);
        let top = viewport.offset.clamp(0.0, self.max_offset(state, height)) - RELEASES_BODY_TOP;
        top..top + height
    }

    fn rows(self, top: f32, count: usize, view: &std::ops::Range<f32>) -> std::ops::Range<usize> {
        let count = count.div_ceil(self.columns);
        let step = self.step();
        let start = ((view.start - top) / step).floor().max(0.0) as usize;
        let start = start + usize::from(top + start as f32 * step + self.row <= view.start);
        let end = ((view.end - top) / step).ceil().max(0.0) as usize;
        start.min(end).min(count)..end.min(count)
    }

    fn overscan(self, view: &std::ops::Range<f32>) -> std::ops::Range<f32> {
        view.start - self.step()..view.end + self.step()
    }
}

fn release_card_key(columns: usize, section: usize, index: usize, item: &HomeItem) -> String {
    format!("new-release:{columns}:{section}:{index}:{}", item.id)
}

fn release_card_is_mounted(key: &str, state: &DiscoveryState, grid: ReleaseGrid, view: &std::ops::Range<f32>) -> bool {
    let mut parts = key.splitn(5, ':');
    let (Some("new-release"), Some(columns), Some(section), Some(index), Some(id)) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
    if columns.parse::<usize>() != Ok(grid.columns) { return false; }
    let (Ok(section), Ok(index)) = (section.parse::<usize>(), index.parse::<usize>()) else { return false };
    grid.sections(state).nth(section).is_some_and(|(top, items)| {
        grid.rows(top, items.len(), view).contains(&(index / grid.columns))
            && items.get(index).is_some_and(|item| item.id == id)
    })
}

pub fn update_releases_viewport(state: &mut DiscoveryState, route: u64, mut next: ReleasesViewport) -> bool {
    let previous = releases_viewport(state, route);
    if next == previous || next.width <= 0.0 || next.height <= 0.0 { return false; }
    let before = ReleaseGrid::new(previous.width);
    let grid = ReleaseGrid::new(next.width);
    next.offset = next.offset.clamp(0.0, grid.max_offset(state, next.height));
    if next == previous { return false; }
    let view = grid.view(state, next);
    let view_before = before.view(state, previous);
    let near = grid.overscan(&view);
    let near_before = before.overscan(&view_before);
    let fetch_changed = before.columns != grid.columns || before.card != grid.card
        || grid.sections(state).any(|(top, items)| {
            grid.rows(top, items.len(), &view) != before.rows(top, items.len(), &view_before)
                || grid.rows(top, items.len(), &near) != before.rows(top, items.len(), &near_before)
        });
    state.releases_viewports.insert(route, next);
    if state.releases_viewports.len() > 52 {
        if let Some(oldest) = state.releases_viewports.keys().min().copied() {
            state.releases_viewports.remove(&oldest);
        }
    }
    if state.releases_hovered.as_deref().is_some_and(|key| !release_card_is_mounted(key, state, grid, &near)) {
        state.releases_hovered = None;
    }
    if state.releases_artwork_hovered.as_deref().is_some_and(|key| !release_card_is_mounted(key, state, grid, &near)) {
        state.releases_artwork_hovered = None;
    }
    fetch_changed
}

pub fn visible_releases_artwork(
    state: &DiscoveryState, route: u64, fallback_width: f32, fallback_height: f32,
) -> Vec<&HomeItem> {
    let viewport = releases_viewport(state, route);
    let width = if viewport.width > 0.0 { viewport.width } else { fallback_width - ASSUMED_SIDEBAR_W };
    let height = if viewport.height > 0.0 { viewport.height } else { fallback_height };
    let grid = ReleaseGrid::new(width);
    let view = grid.view(state, ReleasesViewport { width, height, ..viewport });
    let overscan = grid.overscan(&view);
    let mut visible = Vec::new();
    let mut near = Vec::new();
    for (top, items) in grid.sections(state) {
        if top >= overscan.end { break; }
        let rows = grid.rows(top, items.len(), &view);
        for index in grid.rows(top, items.len(), &overscan) {
            let start = index * grid.columns;
            let row = &items[start..(start + grid.columns).min(items.len())];
            if rows.contains(&index) {
                visible.extend(row);
            } else {
                near.extend(row);
            }
        }
    }
    visible.extend(near);
    visible
}


#[allow(clippy::too_many_arguments)]
pub fn new_releases_view<'a>(
    state: &'a DiscoveryState,
    route: u64,
    palette: DeckPalette,
    lang: Language,
    yandex_enabled: bool,
    playback: ReleasePlayback<'a>,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: impl Fn(&str) -> Option<&'a Picture> + 'a,
) -> Element<'a, Message> {
    let view = iced::widget::responsive(move |size| {
        new_releases_layout(state, route, palette, lang, yandex_enabled, size, playback, anim_phase, smooth_wheel, &pictures)
    });
    iced::widget::sensor(view)
        .on_show(move |size| Message::ReleasesSize(route, size))
        .on_resize(move |size| Message::ReleasesSize(route, size))
        .into()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ReleaseSlot {
    Gap(usize, usize),
    Row { columns: usize, section: usize, row: usize },
    Trailing,
}

fn release_rows<'a>(
    state: &DiscoveryState,
    route: u64,
    viewport: ReleasesViewport,
    palette: DeckPalette,
    playback: ReleasePlayback<'_>,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let grid = ReleaseGrid::new(viewport.width);
    let near = grid.overscan(&grid.view(state, viewport));
    let mut children = Vec::new();
    let mut end = 0.0;
    for (section, (top, items)) in grid.sections(state).enumerate() {
        if top >= near.end { break; }
        for row_index in grid.rows(top, items.len(), &near) {
            let row_top = top + row_index as f32 * grid.step();
            if row_top > end {
                children.push((ReleaseSlot::Gap(section, row_index), Space::new().height(row_top - end).into()));
            }
            let start = row_index * grid.columns;
            let row_items = &items[start..(start + grid.columns).min(items.len())];
            let mut keys = Vec::with_capacity(row_items.len());
            let mut row = Row::new().spacing(RELEASES_GRID_GAP).width(FillLen);
            for (column, item) in row_items.iter().enumerate() {
                let key = release_card_key(grid.columns, section, start + column, item);
                let id = Some(item.id.as_str());
                let active = playback.track == id || playback.collection == id;
                let loading = (active && playback.loading) || playback.loading_card == id;
                let card = crate::home_view::media_card(
                    item, grid.card, !item.is_yandex(), &key,
                    state.releases_hovered.as_deref() == Some(key.as_str()),
                    state.releases_artwork_hovered.as_deref() == Some(key.as_str()),
                    active, playback.playing, loading, palette, anim_phase, pictures,
                );
                keys.push(key.clone());
                row = row.push(card.map(move |message| Message::ReleaseCard {
                    route, key: key.clone(), message: Box::new(message),
                }));
            }
            end = row_top + grid.row;
            let slot = ReleaseSlot::Row { columns: grid.columns, section, row: row_index };
            children.push((slot, container(crate::keyed::row(keys, row)).height(grid.row).into()));
        }
    }
    let trailing = (grid.height(state) - end).max(0.0);
    children.push((ReleaseSlot::Trailing, Space::new().height(trailing).into()));
    crate::keyed::column(children)
}

#[allow(clippy::too_many_arguments)]
fn new_releases_layout<'a>(
    state: &'a DiscoveryState,
    route: u64,
    palette: DeckPalette,
    lang: Language,
    yandex_enabled: bool,
    size: Size,
    playback: ReleasePlayback<'a>,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let mut header = Row::new()
        .spacing(16.0)
        .align_y(Alignment::Center)
        .width(FillLen)
        .push(d_icon(DIcon::Sparkles, palette.accent, 28.0))
        .push(
            text(tr(lang, "discovery.new_releases"))
                .size(32)
                .font(STRONG)
                .color(palette.text_main)
                .wrapping(text::Wrapping::None),
        );

    if yandex_enabled {
        header = header.push(releases_source_toggle(state.releases_source, state.releases_toggle_t));
    }

    if state.releases_loading {
        header = header.push(
            container(
                row![
                    anim::spinner(12.0, palette.accent, anim_phase),
                    text(tr(lang, "home.updating"))
                        .size(10)
                        .font(STRONG)
                        .color(palette.accent),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([4, 10])
            .style(move |_| container::Style {
                background: Some(palette.accent_soft().into()),
                border: border::rounded(12.0)
                    .width(1.0)
                    .color(with_alpha(palette.accent, 0.3)),
                ..Default::default()
            }),
        );
    }

    header = header.push(Space::new().width(FillLen));

    let pad = iced::Padding {
        top: RELEASES_TOP_PAD,
        right: RELEASES_GUTTER,
        bottom: RELEASES_BOTTOM_PAD,
        left: RELEASES_GUTTER,
    };
    let (_, card_w) = releases_grid(size.width);

    let has_content = !state.releases_sections.is_empty() || !state.releases.is_empty();
    let body: Element<'a, Message> = if state.releases_loading && !has_content {
        card_grid_skeleton(12, card_w, 20.0, 20.0, palette, anim_phase)
    } else if let Some(err) = state.releases_error.as_deref().filter(|_| !has_content) {
        error_panel(err, Message::RetryReleases, palette, lang)
    } else if !has_content {
        empty_panel(tr(lang, "home.empty"), Some(Message::RetryReleases), palette, lang)
    } else {
        release_rows(state, route, ReleasesViewport {
            width: size.width, height: size.height, offset: releases_viewport(state, route).offset,
        }, palette, playback, anim_phase, pictures)
    };

    let header = header.height(RELEASES_HEADER_HEIGHT);
    crate::wheel_scroll::smooth(scrollable(column![header, body].spacing(RELEASES_HEADER_GAP).padding(pad))
        .id(new_releases_scroll_id())
        .direction(thin_vertical_direction())
        .width(FillLen)
        .height(FillLen)
        .on_scroll(move |viewport| Message::ReleasesViewport(route, ReleasesViewport {
            offset: viewport.absolute_offset().y,
            width: viewport.bounds().width,
            height: viewport.bounds().height,
        }))
        .style(move |theme, status| deck_scroll_style(theme, status, palette)), smooth_wheel)
}

#[cfg(test)]
mod new_releases_tests {
    use super::*;

    fn release_item(index: usize) -> HomeItem {
        HomeItem {
            id: index.to_string(), item_type: "album".into(), display_type: None, title: index.to_string(),
            artists: Vec::new(), artist_ids: Vec::new(), thumb_url: None, album_id: None,
            playlist_id: None, year: None, description: None, is_pinned: false, duration: None,
            views: None, source: None,
        }
    }

    #[test]
    fn release_grid_keeps_the_same_gutter_on_both_sides() {
        for width in [485.0, 1000.0, 1388.0, 1681.0] {
            let (columns, side) = releases_grid(width);
            let row = side * columns as f32 + RELEASES_GRID_GAP * (columns - 1) as f32;
            assert!((width - row - 2.0 * RELEASES_GUTTER).abs() < 0.001);
        }
    }

    #[test]
    fn artwork_working_set_reaches_the_fourth_row_and_follows_scroll() {
        let route = 4;
        let mut state = DiscoveryState::default();
        state.releases = (0..100).map(release_item).collect();
        update_releases_viewport(&mut state, route, ReleasesViewport { offset: 0.0, width: 1680.0, height: 900.0 });
        let (columns, _) = releases_grid(1680.0);
        let fourth_row = (columns * 3).to_string();
        assert!(visible_releases_artwork(&state, route, 1920.0, 1046.0).iter().any(|item| item.id == fourth_row));

        update_releases_viewport(&mut state, route, ReleasesViewport { offset: 1300.0, width: 1680.0, height: 900.0 });
        let fetched = visible_releases_artwork(&state, route, 1920.0, 1046.0);
        assert!(fetched.iter().all(|item| item.id != "0"));
        assert!(fetched.iter().any(|item| item.id == "80"));
    }

    #[test]
    fn exact_scroll_offset_keeps_visible_art_first_and_separates_routes() {
        let mut state = DiscoveryState::default();
        state.releases = (0..300).map(release_item).collect();
        let grid = ReleaseGrid::new(700.0);
        let offset = RELEASES_BODY_TOP + grid.step() * 20.0 + 0.25;
        let viewport = ReleasesViewport { offset, width: 700.0, height: 500.0 };
        assert!(update_releases_viewport(&mut state, 1, viewport));
        let next = ReleasesViewport { offset: offset + 0.5, ..viewport };
        assert!(!update_releases_viewport(&mut state, 1, next));
        assert_eq!(releases_viewport(&state, 1), next);
        assert_eq!(releases_viewport(&state, 2).offset, 0.0);
        let first = (grid.columns * 20).to_string();
        let artworks = visible_releases_artwork(&state, 1, 700.0, 500.0);
        assert_eq!(artworks[0].id, first);
        assert!(artworks.len() <= grid.columns * 6);
    }

    #[test]
    fn resize_preserves_offset_and_releases_old_hover_keys() {
        let mut state = DiscoveryState::default();
        state.releases = (0..300).map(release_item).collect();
        let viewport = ReleasesViewport { offset: 180.25, width: 800.0, height: 600.0 };
        update_releases_viewport(&mut state, 1, viewport);
        let first_key = release_card_key(releases_grid(viewport.width).0, 0, 0, &state.releases[0]);
        state.releases_hovered = Some(first_key.clone());
        state.releases_artwork_hovered = Some(first_key);
        let narrow = ReleasesViewport { width: 490.0, ..viewport };
        assert!(update_releases_viewport(&mut state, 1, narrow));
        assert_eq!(releases_viewport(&state, 1), narrow);
        assert!(state.releases_hovered.is_none());
        assert!(state.releases_artwork_hovered.is_none());
    }
}

fn releases_source_toggle(active: HomeSource, toggle_t: f32) -> Element<'static, Message> {
    let yt_active = active == HomeSource::YouTube;
    let ya_active = active == HomeSource::Yandex;
    let t = if toggle_t.is_finite() {
        toggle_t.clamp(0.0, 1.0)
    } else if ya_active {
        1.0
    } else {
        0.0
    };

    let thumb_offset = t * 32.0;
    let sliding_thumb = container(Space::new().width(30.0).height(26.0))
        .width(30.0)
        .height(26.0)
        .style(|_| container::Style {
            background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.14).into()),
            border: border::rounded(13.0),
            ..Default::default()
        });
    let thumb_layer = row![Space::new().width(thumb_offset), sliding_thumb];

    let yt = button(
        container(d_icon(
            DIcon::YouTube,
            Color::from_rgba(1.0, 1.0, 1.0, if yt_active { 1.0 } else { 0.45 }),
            14.0,
        ))
        .center(26),
    )
    .width(30)
    .height(26)
    .padding(0)
    .on_press(Message::SwitchReleasesSource(HomeSource::YouTube))
    .style(move |_, status| source_icon_style(yt_active, status));

    let ya = button(
        container(d_icon(
            DIcon::Yandex,
            Color::from_rgba(1.0, 1.0, 1.0, if ya_active { 1.0 } else { 0.45 }),
            14.0,
        ))
        .center(26),
    )
    .width(30)
    .height(26)
    .padding(0)
    .on_press(Message::SwitchReleasesSource(HomeSource::Yandex))
    .style(move |_, status| source_icon_style(ya_active, status));

    container(
        stack![
            thumb_layer,
            row![yt, ya].spacing(2).align_y(Alignment::Center),
        ]
        .width(62.0)
        .height(26.0),
    )
    .padding(3)
    .style(|_| container::Style {
        background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.05).into()),
        border: border::rounded(16.0)
            .width(1.0)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.08)),
        ..Default::default()
    })
    .into()
}

// --- 2. My Wave (05_my_wave.png) ---

pub fn wave_filters_id() -> iced::widget::Id {
    iced::widget::Id::new("wave-filters")
}

pub const CURATE_CANCEL_INDEX: usize = WaveFilter::CURATE_POOL.len();
pub const CURATE_BUILD_INDEX: usize = CURATE_CANCEL_INDEX + 1;

pub fn curate_focus_id(index: usize) -> iced::widget::Id {
    iced::widget::Id::from(format!("wave-curate:{index}"))
}

pub fn curate_launcher_id() -> iced::widget::Id {
    iced::widget::Id::new("wave-curate-launcher")
}

pub fn curate_list_id() -> iced::widget::Id {
    iced::widget::Id::new("wave-curate-list")
}

impl DiscoveryState {
    pub fn curate_control_enabled(&self, index: usize) -> bool {
        if index == CURATE_CANCEL_INDEX { return true; }
        !self.wave_curate_building && (index < CURATE_CANCEL_INDEX
            || (index == CURATE_BUILD_INDEX && !self.wave_curate_moods.is_empty()))
    }
}

#[allow(clippy::too_many_arguments)]
pub const WAVE_PERSONAL_START_ID: &str = "@wave-personal";

pub fn my_wave_view<'a>(
    state: &'a DiscoveryState,
    palette: DeckPalette,
    lang: Language,
    yandex_enabled: bool,
    soundcloud_enabled: bool,
    viewport_w: f32,
    viewport_h: f32,
    viewport: f32,
    pane_width: f32,
    panel_t: f32,
    focus: f32,
    active_panel: Option<crate::RightPanel>,
    current_track: Option<&'a Track>,
    artist_links: Option<Element<'a, crate::Message>>,
    is_playing: bool,
    is_loading: bool,
    pending_start: Option<&'a str>,
    playing_yandex_station: Option<&'a str>,
    position_s: f64,
    duration_s: f64,
    volume: f32,
    muted: bool,
    shuffle: bool,
    repeat_mode: u8,
    liked: bool,
    disliked: bool,
    seek_bar: Element<'a, crate::Message>,
    right_panel: Option<Element<'a, crate::Message>>,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: impl Fn(&str) -> Option<&'a Picture> + 'a,
) -> Element<'a, crate::Message> {
    // Верхняя полоса фильтров настроений/источников + "+ Curate"
    let mut chips = Row::new().spacing(8.0).align_y(Alignment::Center);
    for filter in WaveFilter::BASE {
        let selected = state.wave_filter == filter;
        let accent = filter.accent(palette);
        chips = chips.push(
            button(
                row![
                    text(filter.emoji()).size(12),
                    text(filter.label(lang))
                        .size(12)
                        .font(if selected { STRONG } else { MEDIUM }),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .on_press(Message::SelectWaveFilter(filter))
            .style(move |_, status| wave_chip_style(accent, selected, status)),
        );
    }
    if soundcloud_enabled {
        let selected = state.wave_filter == WaveFilter::SoundCloud;
        let accent = palette.brand_soundcloud;
        chips = chips.push(
            button(
                row![
                    d_icon(DIcon::SoundCloud, accent, 13.0),
                    text(tr(lang, "settings.soundcloud")).size(12).font(MEDIUM),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .on_press(Message::SelectWaveFilter(WaveFilter::SoundCloud))
            .style(move |_, status| wave_chip_style(accent, selected, status)),
        );
    }
    if yandex_enabled {
        let selected = state.wave_filter == WaveFilter::Yandex;
        let accent = palette.brand_yandex;
        chips = chips.push(
            button(
                row![
                    d_icon(DIcon::Yandex, accent, 13.0),
                    text(tr(lang, "settings.yandex")).size(12).font(MEDIUM),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([6, 12])
            .on_press(Message::SelectWaveFilter(WaveFilter::Yandex))
            .style(move |_, status| wave_chip_style(accent, selected, status)),
        );
    }

    let curate_active = state.wave_curate_open;
    let curate_btn = button(
        row![
            d_icon(DIcon::Plus, if curate_active { palette.accent } else { palette.text_main }, 13.0),
            text(tr(lang, "wave.curate")).size(12).font(MEDIUM),
        ]
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .padding([6, 12])
    .on_press(Message::ToggleCuratePanel)
    .style(move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if curate_active || hovered {
                palette.accent_soft()
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.04)
            })),
            text_color: if curate_active { palette.accent } else { palette.text_main },
            border: border::rounded(5.0)
                .width(1.0)
                .color(if curate_active {
                    palette.accent
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.24)
                }),
            ..Default::default()
        }
    });

    let filter_view = state.wave_filter_viewport;
    let arrow = |left: bool, available: bool| -> Element<'_, Message> {
        if !available {
            return Space::new().width(26).into();
        }
        let icon = if left { DIcon::ChevronLeft } else { DIcon::ChevronRight };
        button(container(d_icon(icon, palette.text_main, 14.0)).center(26))
            .width(26).height(26).padding(0)
            .on_press(Message::ScrollWaveFilters(if left { -1.0 } else { 1.0 }))
            .style(move |_, status| wave_arrow_style(palette, status))
            .into()
    };
    let filter_scroll = wave_scroll::view(
        crate::wheel_scroll::horizontal(scrollable(chips)
            .id(wave_filters_id())
            .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden()))
            .width(FillLen)),
        wave_scroll::Mode::Ribbon(state.wave_filter_scroll),
        crate::animations_enabled(),
        Some(Message::WaveFilterViewport),
    );
    let curate_btn = crate::focus_button::control_for(curate_btn.into(), curate_launcher_id(),
        Message::ToggleCuratePanel, palette.accent, true);
    let filter_bar = row![
        arrow(true, filter_view.offset > 1.0),
        filter_scroll,
        container(arrow(false, filter_view.max_offset - filter_view.offset > 1.0)).padding(iced::Padding {
            top: 0.0,
            right: 8.0,
            bottom: 0.0,
            left: 10.0,
        }),
        curate_btn,
    ]
    .spacing(6.0)
    .padding(iced::Padding {
        top: 10.0,
        right: 16.0,
        bottom: 6.0,
        left: 16.0,
    })
    .align_y(Alignment::Center)
    .width(FillLen);

    // Левое колесо станций (скрывается при открытой встроенной или правой панели Queue/Lyrics)
    let hide_wheel = panel_t > 0.0 || active_panel.is_some() || right_panel.is_some();
    let layout = wave_stage(viewport_w, viewport, pane_width, panel_t, focus);
    let wheel_w = (viewport_w * 0.36).clamp(340.0, 520.0).min(layout.left);
    const STATION_TOP: f32 = 12.0;
    const STATION_HEIGHT: f32 = 100.0;
    const STATION_STEP: f32 = STATION_HEIGHT + 4.0;
    let current_picture = current_track.and_then(|track| pictures(&track.id));
    let wheel: Option<Element<'a, Message>> = if hide_wheel {
        None
    } else {
        let station_padding = iced::Padding {
            top: STATION_TOP,
            right: 10.0,
            bottom: 80.0,
            left: 10.0,
        };
        let scroll_wheel = move |cards: Element<'a, Message>| {
            scrollable(cards)
                .id(iced::widget::Id::new("wave-stations"))
                .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::hidden()))
                .width(Length::Fixed(wheel_w))
                .height(FillLen)
        };
        let fade = wave_scroll::Fade::default();
        let mut revision = std::collections::hash_map::DefaultHasher::new();
        if state.wave_loading && state.wave_stations.is_empty() && state.wave_curated.is_none() {
            let mut cards = Column::new().spacing(4.0).padding(station_padding);
            let text_w = (wheel_w - 142.0).max(0.0);
            for _ in 0..6 {
                let skeleton = container(row![
                    anim::wave_shimmer_box(76.0, 76.0, 7.0, palette),
                    column![
                        anim::wave_shimmer_box(text_w * 0.68, 12.0, 3.0, palette),
                        anim::wave_shimmer_box(text_w * 0.42, 10.0, 3.0, palette),
                    ].spacing(9.0).width(FillLen),
                ].spacing(16.0).align_y(Alignment::Center).width(FillLen))
                    .width(FillLen).height(STATION_HEIGHT)
                    .padding(iced::Padding { top: 12.0, right: 16.0, bottom: 12.0, left: 14.0 });
                cards = cards.push(wave_scroll::bend(skeleton.into(), viewport_w, fade.clone()));
            }
            Some(wave_scroll::view(crate::wheel_scroll::smooth(scroll_wheel(cards.into()), smooth_wheel),
                wave_scroll::Mode::Stations {
                    selectable: false, count: 0, selected: None, looped: None, revision: revision.finish(),
                    row_height: STATION_STEP, top: STATION_TOP,
                }, crate::animations_enabled(), None))
        } else {
            // Персональная станция "For You": спиннер только на выбранной/активной станции
            let filter = match state.wave_filter {
                WaveFilter::SoundCloud if !soundcloud_enabled => WaveFilter::All,
                WaveFilter::Yandex if !yandex_enabled => WaveFilter::All,
                filter => filter,
            };
            let selected = state.wave_selected_id.as_deref();
            let stations = std::rc::Rc::new(visible_wave_stations(
                &state.wave_stations, filter, selected, soundcloud_enabled, yandex_enabled,
            ));
            let for_you = filter != WaveFilter::Yandex;
            let curated = state.wave_curated.is_some() && state.wave_yandex_genre.is_none();
            let synthetic_count = usize::from(for_you) + usize::from(curated);
            filter.hash(&mut revision);
            curated.hash(&mut revision);
            for_you.hash(&mut revision);
            for station in stations.iter() {
                station.id.hash(&mut revision);
                station.source.hash(&mut revision);
            }
            let revision = revision.finish();
            let count = stations.len() + synthetic_count;
            let active_idx = selected.and_then(|id| stations.iter().position(|station| station.id == id));
            let active = if curated && selected == Some(crate::wave_curate::STATION_ID) {
                Some(0)
            } else {
                active_idx.map(|index| index + synthetic_count)
            };
            let looped = wave_scroll::Loop::new(count, STATION_STEP, viewport_h);
            let total = count * looped.map_or(1, wave_scroll::Loop::copies);
            let mode = wave_scroll::Mode::Stations {
                selectable: pending_start.is_none(), count, selected: active, looped, revision,
                row_height: STATION_STEP, top: STATION_TOP,
            };
            let artwork_stations = stations.clone();
            let requested_filter = state.wave_filter;
            Some(wave_scroll::virtual_stations(mode, crate::animations_enabled(), wheel_w, smooth_wheel, move |window| {
                #[derive(Clone, Copy, PartialEq, Eq, Hash)]
                enum Slot { Leading, Station(u64, i64), Trailing }
                let mut visible = Vec::with_capacity(window.end.saturating_sub(window.first) + 2);
                visible.push((Slot::Leading, Space::new().height(window.first as f32 * STATION_STEP).into()));
                for index in window.first..window.end {
                    let position = index % count;
                    let enabled = pending_start.is_none();
                    let (card, action, selected_row) = if position == 0 && curated {
                        let curated_active = playing_yandex_station.is_none() && active == Some(position) && state.wave_active;
                        let moods = state.wave_curated.as_ref().map(|mix|
                            mix.moods.iter().map(|mood| mood.label(lang)).collect::<Vec<_>>().join(", ")
                        ).unwrap_or_default();
                        let subtitle = tr(lang, "wave.curated_moods").replace("{moods}", &moods);
                        let action = Message::PlayWaveStation(crate::wave_curate::STATION_ID.into());
                        (wave_special_card(tr(lang, "wave.custom_mix"), subtitle.into(), action.clone(),
                            enabled, is_playing && curated_active, pending_start == Some(crate::wave_curate::STATION_ID),
                            palette, anim_phase, fade.clone()), action, curated_active)
                    } else if for_you && position == usize::from(curated) {
                        let for_you_active = playing_yandex_station.is_none() && selected.is_none() && state.wave_active;
                        (wave_special_card(tr(lang, "wave.my_mix"), tr(lang, "wave.personal").into(), Message::StartPersonalWave,
                            enabled, is_playing && for_you_active, pending_start == Some(WAVE_PERSONAL_START_ID),
                            palette, anim_phase, fade.clone()), Message::StartPersonalWave, for_you_active)
                    } else {
                        let station = stations[position - synthetic_count];
                        let active = playing_yandex_station.map_or(active == Some(position) && state.wave_active,
                            |id| id == station.id);
                        let loading = pending_start == Some(station.id.as_str());
                        (wave_station_card(station, enabled, is_playing && active, loading,
                            palette, anim_phase, &pictures, fade.clone()), Message::PlayWaveStation(station.id.clone()), active)
                    };
                    let logical = window.logical_index(index);
                    let card = crate::focus_button::control_for(card,
                        iced::widget::Id::from(format!("wave-station:{revision}:{logical}")),
                        action, palette.accent, enabled);
                    let station = container(card).height(STATION_HEIGHT);
                    let row_height = if index + 1 == total { STATION_HEIGHT } else { STATION_STEP };
                    let row = container(wave_scroll::station(station.into(), viewport_w, fade.clone(), selected_row, enabled))
                        .height(row_height);
                    visible.push((Slot::Station(revision, logical), row.into()));
                }
                let hidden = total.saturating_sub(window.end);
                let tail = if hidden > 0 { hidden as f32 * STATION_STEP - 4.0 } else { 0.0 };
                visible.push((Slot::Trailing, Space::new().height(tail).into()));
                let mut cards = column![crate::keyed::column(visible)].padding(station_padding);
                if stations.is_empty() && !curated {
                    let message = if matches!(filter, WaveFilter::All | WaveFilter::Genres | WaveFilter::SoundCloud)
                        && !soundcloud_enabled
                    {
                        loc(lang, "Enable SoundCloud in Settings to add genre stations.",
                            "Включите SoundCloud в настройках, чтобы добавить жанровые станции.")
                    } else {
                        loc(lang, "No stations for this filter", "Для этого фильтра нет станций")
                    };
                    if total > 0 { cards = cards.push(Space::new().height(4.0)); }
                    cards = cards.push(text(message).size(12).color(palette.text_sub));
                }
                scroll_wheel(cards.into()).into()
            }, move |window| Message::WaveStationArtwork(
                requested_filter,
                visible_wave_artwork(&artwork_stations, synthetic_count, window),
            )))
        }
    };

    // Центральная сцена (адаптивный размер обложки для 1024x700..1920x1080)
    let wave_seek_w = layout.content.min(420.0);
    let tight = layout.content <= 470.0;
    let button_size = layout.button;
    let play_size = layout.play;
    let title_size = (viewport_w * 0.023).clamp(19.0, 27.0);
    let preferred_cover = wave_cover_size(viewport_w, viewport_h, layout.content);
    let spare = viewport_h - 272.0 - play_size - button_size;
    let gap = ((spare - preferred_cover) / 5.0).clamp(6.0, (viewport_w * 0.024).clamp(14.0, 22.0));
    let wave_cover = preferred_cover.min((spare - 5.0 * gap).max(68.0));
    let stage_loading = is_loading;
    let base_cover: Element<'a, Message> = match current_picture {
        Some(pic) => mouse_area(
            container(
                image(&pic.cover)
                    .width(wave_cover)
                    .height(wave_cover)
                    .content_fit(ContentFit::Cover)
                    .border_radius(7.0),
            )
            .width(wave_cover)
            .height(wave_cover)
            .clip(true)
            .style(|_| container::Style {
                border: border::rounded(7.0),
                ..Default::default()
            }),
        )
        .on_press(Message::OpenCoverViewer)
        .interaction(mouse::Interaction::Pointer)
        .into(),
        None => vinyl_stage(palette.accent, wave_cover),
    };
    let cover_art: Element<'a, Message> = if stage_loading {
        stack![
            base_cover,
            container(anim::spinner(36.0, palette.accent, anim_phase))
                .width(wave_cover)
                .height(wave_cover)
                .center(wave_cover)
                .style(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.48).into()),
                    border: border::rounded(7.0),
                    ..Default::default()
                }),
        ]
        .width(wave_cover)
        .height(wave_cover)
        .into()
    } else {
        base_cover
    };

    let title_str = current_track
        .map(|t| t.title.as_str())
        .unwrap_or_else(|| tr(lang, "wave.now_playing"));
    let artist_str = current_track
        .map(|t| {
            if t.artist.trim().is_empty() {
                tr(lang, "player.unknown_artist")
            } else {
                t.artist.as_str()
            }
        })
        .unwrap_or_else(|| tr(lang, "wave.start_hint"));

    let badge = if let Some(id) = playing_yandex_station {
        state.wave_stations.iter().find(|station| station.id == id)
            .map_or_else(|| loc(lang, "Yandex Music", "Яндекс Музыка"), |station| station.title.as_str())
    } else if state.wave_active {
        if state.wave_selected_id.as_deref() == Some(crate::wave_curate::STATION_ID) {
            tr(lang, "wave.custom_mix")
        } else {
            state.wave_selected_id.as_deref().and_then(|id| state.wave_stations.iter().find(|s| s.id == id))
                .map_or_else(|| loc(lang, "For You", "Для тебя"), |station| station.title.as_str())
        }
    } else if let Some((_, title)) = &state.wave_yandex_genre {
        title.as_str()
    } else {
        tr(lang, "wave.now_playing")
    };
    let now_playing_pill = container(
        text(truncate_ellipsis(badge, ((layout.content - 36.0) / 8.0) as usize))
            .size(13)
            .font(STRONG)
            .color(palette.text_main),
    )
    .padding([8, 18])
    .style(|_| container::Style {
        background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.38).into()),
        border: border::rounded(999.0),
        ..Default::default()
    });

    let mode_chip = |icon, label: &'static str, color, alpha| {
        container(row![d_icon(icon, color, 11.0), text(label).size(10).font(STRONG).color(color)]
            .spacing(3).align_y(Alignment::Center))
            .padding([2, 7])
            .style(move |_| container::Style {
                background: Some(Background::Color(with_alpha(color, alpha))),
                border: border::rounded(2.0),
                ..Default::default()
            })
    };
    let mut modes = Row::new().height(18).align_y(Alignment::Center).spacing(5).width(wave_seek_w);
    if shuffle {
        modes = modes.push(mode_chip(DIcon::Shuffle, loc(lang, "SHUF", "СЛУЧ"), palette.danger, 0.18));
    }
    if repeat_mode != 0 {
        let (icon, label) = if repeat_mode == 2 { (DIcon::RepeatOne, loc(lang, "ONE", "ОДИН")) }
            else { (DIcon::Repeat, loc(lang, "ALL", "ВСЕ")) };
        modes = modes.push(mode_chip(icon, label, palette.accent, 0.15));
    }
    let modes: Element<'a, crate::Message> = Element::from(modes).map(crate::Message::Discovery);
    let time_row = row![
        text(format_mmss(position_s)).size(11).font(MEDIUM).color(palette.text_sub),
        Space::new().width(FillLen),
        text(format_mmss(duration_s)).size(11).font(MEDIUM).color(palette.text_sub),
    ]
    .width(Length::Fixed(wave_seek_w));

    let seek_slot: Element<'a, crate::Message> =
        container(seek_bar).width(Length::Fixed(wave_seek_w)).into();

    let main_play_icon = if is_playing { DIcon::Pause } else { DIcon::Play };
    let main_play_glyph: Element<'a, Message> = if pending_start.is_some() {
        anim::spinner(28.0, palette.on_accent, anim_phase)
    } else {
        d_icon(main_play_icon, palette.on_accent, 28.0)
    };
    let main_play_msg = if current_track.is_some() {
        Message::ToggleWavePlay
    } else {
        Message::StartWave
    };

    let primary_controls = row![
        wave_circle_btn(
            DIcon::Shuffle,
            if shuffle { palette.danger } else { palette.text_sub },
            18.0,
            button_size,
            shuffle,
            palette,
            Message::ToggleWaveShuffle,
        ),
        wave_circle_btn(
            DIcon::Prev,
            palette.text_main,
            20.0,
            button_size,
            false,
            palette,
            Message::PrevWaveTrack,
        ),
        button(container(main_play_glyph).center(play_size))
            .width(play_size)
            .height(play_size)
            .padding(0)
            .on_press(main_play_msg)
            .style(move |_, status| {
                let bg = match status {
                    button::Status::Hovered => palette.accent_hover,
                    button::Status::Pressed => with_alpha(palette.accent, 0.8),
                    _ => palette.accent,
                };
                button::Style {
                    background: Some(Background::Color(bg)),
                    text_color: palette.on_accent,
                    border: border::rounded(play_size / 2.0),
                    ..Default::default()
                }
            }),
        wave_circle_btn(
            DIcon::Next,
            palette.text_main,
            20.0,
            button_size,
            false,
            palette,
            Message::NextWaveTrack,
        ),
        wave_circle_btn(
            if liked { DIcon::HeartFilled } else { DIcon::Heart },
            if liked { palette.danger } else { palette.text_sub },
            18.0,
            button_size,
            liked,
            palette,
            Message::ToggleWaveLike,
        ),
        wave_circle_btn(
            if repeat_mode == 2 { DIcon::RepeatOne } else { DIcon::Repeat },
            if repeat_mode > 0 { palette.accent } else { palette.text_sub },
            18.0,
            button_size,
            repeat_mode > 0,
            palette,
            Message::CycleWaveRepeat,
        ),
    ]
    .spacing(layout.spacing)
    .align_y(Alignment::Center);

    let effective_vol = if muted { 0.0 } else { volume.clamp(0.0, 1.0) };
    let volume_width = if tight { (layout.content * 0.13).clamp(48.0, 64.0) } else { 64.0 };
    let fixed = if tight { 75.0 } else { 81.0 };
    let secondary_scale = ((layout.content - fixed) / (4.0 * button_size + volume_width)).clamp(0.0, 1.0);
    let secondary_size = button_size * secondary_scale;
    let vol_controls = container(row![
        button(
            container(d_icon(
                if muted || effective_vol <= 0.001 {
                    DIcon::Muted
                } else {
                    DIcon::Volume
                },
                palette.text_main,
                16.0,
            ))
            .center(28),
        )
        .padding(0)
        .on_press(Message::ToggleWaveMute)
        .style(|_, _| button::Style {
            background: None,
            text_color: Color::WHITE,
            ..Default::default()
        }),
        slider(0.0..=1.0, effective_vol, Message::SetWaveVolume)
            .step(0.01_f32)
            .width(Length::Fixed((volume_width * secondary_scale).max(18.0)))
            .style(move |_, _| wave_slider_style(palette)),
    ]
    .spacing(if tight { 6.0 } else { 8.0 })
    .align_y(Alignment::Center))
    .padding(if tight { [5, 10] } else { [6, 12] })
    .style(|_| container::Style {
        background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.35).into()),
        border: border::rounded(999.0),
        ..Default::default()
    });

    let unavailable_dislike = current_track.and_then(wave_dislike_unavailable);
    let dislike = wave_circle_btn(
        DIcon::HeartCrack,
        if unavailable_dislike.is_some() { with_alpha(palette.text_sub, 0.38) }
            else if disliked { palette.warning } else { palette.text_sub },
        18.0, secondary_size, disliked && unavailable_dislike.is_none(), palette,
        unavailable_dislike.is_none().then_some(Message::ToggleWaveDislike),
    );
    let dislike = if let Some(source) = unavailable_dislike {
        crate::ui::tip(palette, dislike, match lang {
            Language::En => format!("{source} does not support dislikes"),
            Language::Ru => format!("Источник {source} не поддерживает дизлайки"),
        })
    } else { dislike };
    let secondary_controls = row![
        dislike,
        wave_circle_btn(
            DIcon::Queue,
            if active_panel == Some(crate::RightPanel::Queue) { palette.accent } else { palette.text_sub },
            18.0,
            secondary_size,
            active_panel == Some(crate::RightPanel::Queue),
            palette,
            Message::ToggleWaveQueue,
        ),
        wave_circle_btn(
            DIcon::Mic,
            if active_panel == Some(crate::RightPanel::Lyrics) { palette.accent } else { palette.text_sub },
            18.0,
            secondary_size,
            active_panel == Some(crate::RightPanel::Lyrics),
            palette,
            Message::ToggleWaveLyrics,
        ),
        wave_circle_btn(
            DIcon::Download,
            palette.text_sub,
            18.0,
            secondary_size,
            false,
            palette,
            Message::DownloadCurrentTrack,
        ),
        container(Space::new().width(1.0).height(18.0)).style(|_| container::Style {
            background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.14).into()),
            ..Default::default()
        }),
        mouse_area(vol_controls)
            .on_right_press(Message::OpenWaveVolumeInput)
            .on_scroll(|delta| {
                let y = match delta {
                    mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => y,
                };
                Message::AdjustWaveVolume(if y == 0.0 { 0.0 } else { y.signum() * 0.05 })
            }),
    ]
    .spacing(4.0)
    .align_y(Alignment::Center);

    let now_playing_el: Element<'a, crate::Message> =
        Element::from(now_playing_pill).map(crate::Message::Discovery);
    let cover_el: Element<'a, crate::Message> = cover_art.map(crate::Message::Discovery);
    let title_block: Element<'a, crate::Message> = Element::from(
        column![
            Element::from(text(truncate_ellipsis(title_str, (layout.content.min(480.0) / (title_size * 0.58)) as usize))
                .size(title_size)
                .font(STRONG)
                .color(palette.text_main)
                .align_x(alignment::Horizontal::Center)).map(crate::Message::Discovery),
            artist_links.unwrap_or_else(|| Element::from(text(truncate_ellipsis(artist_str, 40))
                .size(14)
                .color(palette.text_sub)
                .align_x(alignment::Horizontal::Center)).map(crate::Message::Discovery)),
        ]
        .spacing(4)
        .align_x(Alignment::Center),
    );
    let time_el: Element<'a, crate::Message> =
        Element::from(time_row).map(crate::Message::Discovery);
    let primary_el: Element<'a, crate::Message> =
        Element::from(primary_controls).map(crate::Message::Discovery);
    let secondary_el: Element<'a, crate::Message> =
        Element::from(secondary_controls).map(crate::Message::Discovery);

    let mut stage = column![
        now_playing_el,
        cover_el,
        title_block,
        column![modes, seek_slot, time_el].spacing(6),
        column![primary_el, secondary_el].spacing(gap - 4.0).align_x(Alignment::Center),
    ]
    .spacing(gap)
    .align_x(Alignment::Center)
    .padding(iced::Padding {
        top: 0.0,
        right: 0.0,
        bottom: 32.0,
        left: 0.0,
    })
    .width(layout.content);

    if current_track.is_none() {
        let hint = state.wave_error.as_deref().or_else(|| state.wave_yandex_genre.as_ref().map(|(_, title)| title.as_str()))
            .unwrap_or_else(|| tr(lang, "wave.start_hint"));
        let start = button(container(if pending_start.is_some() {
            anim::spinner(30.0, palette.on_accent, anim_phase)
        } else {
            d_icon(DIcon::Play, palette.on_accent, 30.0)
        }).center(70))
            .width(70).height(70).padding(0)
            .on_press_maybe((pending_start.is_none() && !state.wave_loading).then_some(Message::StartWave))
            .style(move |_, status| {
                let fill = if status == button::Status::Hovered { palette.accent_hover } else { palette.accent };
                button::Style {
                    background: Some(fill.into()), border: border::rounded(35),
                    text_color: palette.on_accent, ..Default::default()
                }
            });
        stage = column![
            Element::from(start).map(crate::Message::Discovery),
            text(hint).size(14).color(palette.text_sub).align_x(alignment::Horizontal::Center)
                .width(Length::Fixed(wave_seek_w)),
        ].spacing(18).align_x(Alignment::Center).width(FillLen);
    } else if let Some(err) = state.wave_error.as_deref() {
        let err_row: Element<'a, crate::Message> = Element::from(
            row![
                text(err).size(12).color(palette.danger),
                button(text(tr(lang, "action.retry")).size(12).font(MEDIUM))
                    .padding([5, 10])
                    .on_press(Message::RetryWave)
                    .style(move |_, status| ghost_button_style(palette, status)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .map(crate::Message::Discovery);
        stage = stage.push(err_row);
    }

    let mut main_row: Row<'a, crate::Message> =
        Row::new().spacing(0).width(FillLen).height(FillLen);
    if let Some(w) = wheel {
        main_row = main_row.push(w.map(crate::Message::Discovery))
            .push(Space::new().width((layout.left - wheel_w).max(0.0)));
    } else {
        main_row = main_row.push(Space::new().width(layout.left));
    }
    main_row = main_row.push(container(stage).center(FillLen).width(FillLen).height(FillLen));
    if let Some(rp) = right_panel {
        main_row = main_row.push(
            container(rp)
                .width(Length::Fixed(WAVE_RIGHT_PANEL_W))
                .height(FillLen)
                .style(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.36).into()),
                    border: border::rounded(0.0)
                        .width(1.0)
                        .color(Color::from_rgba(1.0, 1.0, 1.0, 0.06)),
                    ..Default::default()
                }),
        );
    }

    let filter_el: Element<'a, crate::Message> =
        Element::from(filter_bar).map(crate::Message::Discovery);
    let fg = column![filter_el, main_row]
        .width(FillLen)
        .height(FillLen);

    let vignette_grad = gradient::Linear::new(Radians(std::f32::consts::FRAC_PI_2))
        .add_stop(0.0, Color::from_rgba(0.0, 0.0, 0.0, 0.74))
        .add_stop(0.32, Color::from_rgba(0.0, 0.0, 0.0, 0.34))
        .add_stop(0.68, Color::from_rgba(0.0, 0.0, 0.0, 0.30))
        .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.52));

    let bg_art: Element<'a, crate::Message> = match current_picture {
        Some(pic) => image(&pic.ambient)
            .width(FillLen)
            .height(FillLen)
            .content_fit(ContentFit::Cover)
            .scale(1.612_f32)
            .into(),
        None => Space::new().width(FillLen).height(FillLen).into(),
    };

    let mut layers = stack![
        container(bg_art)
            .width(FillLen)
            .height(FillLen)
            .clip(true)
            .style(|_| container::Style {
                background: Some(Color::TRANSPARENT.into()),
                ..Default::default()
            }),
        container(Space::new().width(FillLen).height(FillLen)).style(move |_| container::Style {
            background: Some(Background::Gradient(Gradient::Linear(vignette_grad))),
            ..Default::default()
        }),
        canvas::Canvas::new(WaveVignette).width(FillLen).height(FillLen),
        fg,
    ]
    .width(FillLen)
    .height(FillLen);

    if state.wave_curate_open {
        layers = layers.push(curate_panel(state, palette, lang, viewport_h, anim_phase).map(crate::Message::Discovery));
    }

    layers.into()
}

fn curate_panel<'a>(
    state: &DiscoveryState,
    palette: DeckPalette,
    lang: Language,
    viewport_h: f32,
    anim_phase: f32,
) -> Element<'a, Message> {
    let mut list = Column::new().spacing(2);
    for (index, mood) in WaveFilter::CURATE_POOL.into_iter().enumerate() {
        let picked = state.wave_curate_moods.contains(&mood);
        let accent = mood.accent(palette);
        let enabled = state.curate_control_enabled(index);
        let mark = container(text(if picked { "✓" } else { "" }).size(13).color(accent)).center(18)
            .style(move |_| container::Style {
                background: picked.then(|| with_alpha(accent, 0.3).into()),
                border: border::rounded(4).width(1).color(if picked { accent } else { with_alpha(palette.text_main, 0.25) }),
                ..Default::default()
            });
        let choice = button(row![mark, text(mood.emoji()).size(13), text(mood.label(lang)).size(13)]
            .align_y(Alignment::Center).spacing(8))
            .width(FillLen).padding([8, 10])
            .on_press_maybe(enabled.then_some(Message::ToggleCurateMood(mood)))
            .style(move |_, status| button::Style {
                background: (picked || status == button::Status::Hovered)
                    .then(|| with_alpha(if picked { accent } else { palette.text_main }, if picked { 0.18 } else { 0.05 }).into()),
                text_color: if picked { palette.text_main } else { palette.text_sub },
                border: border::rounded(4),
                ..Default::default()
            });
        list = list.push(crate::focus_button::control_for(choice.into(), curate_focus_id(index),
            Message::ToggleCurateMood(mood), palette.accent, enabled));
    }
    let max_height = (viewport_h - 154.0).clamp(48.0, 280.0);
    let list = container(crate::wheel_scroll::smooth(scrollable(list)
        .id(curate_list_id())
        .direction(thin_vertical_direction()).height(Length::Shrink)
        .style(move |theme, status| deck_scroll_style(theme, status, palette)), crate::animations_enabled()))
        .max_height(max_height).width(FillLen);
    let cancel = button(container(text(tr(lang, "action.cancel")).size(13)).center_x(FillLen))
        .padding([9, 4]).width(FillLen).on_press(Message::CloseCuratePanel)
        .style(move |_, status| ghost_button_style(palette, status));
    let cancel = crate::focus_button::control_for(cancel.into(), curate_focus_id(CURATE_CANCEL_INDEX),
        Message::CloseCuratePanel, palette.accent, true);
    let count = state.wave_curate_moods.len();
    let building = state.wave_curate_building;
    let enabled = state.curate_control_enabled(CURATE_BUILD_INDEX);
    let build_content = if building {
        let spinner = anim::spinner(15.0, Color::WHITE, anim_phase);
        row![spinner, text(tr(lang, "wave.curate_building")).size(13)].spacing(5).align_y(Alignment::Center)
    } else {
        let label = if count == 0 { tr(lang, "wave.build_mix").to_owned() }
            else { tr(lang, "wave.curate_build_count").replace("{count}", &count.to_string()) };
        row![text(label).size(13).font(STRONG)]
    };
    let build = button(container(build_content).center_x(FillLen))
        .padding([9, 4]).width(FillLen).on_press_maybe(enabled.then_some(Message::BuildCuratedMix))
        .style(move |_, status| {
            let alpha = if status == button::Status::Disabled && !building { 0.50 } else { 1.0 };
            let grad = gradient::Linear::new(Radians(2.36))
                .add_stop(0.0, with_alpha(Color::from_rgb8(0x8e, 0x44, 0xad), alpha))
                .add_stop(0.9, with_alpha(Color::from_rgb8(0xe0, 0x56, 0xa0), alpha));
            button::Style { background: Some(Background::Gradient(Gradient::Linear(grad))),
                text_color: Color::WHITE, border: border::rounded(5), ..Default::default() }
        });
    let build = crate::focus_button::control_for(build.into(), curate_focus_id(CURATE_BUILD_INDEX),
        Message::BuildCuratedMix, palette.accent, enabled);
    let mut content = column![list].spacing(8);
    if let Some(error) = state.wave_curate_error {
        content = content.push(text(tr(lang, error)).size(12).color(palette.warning));
    }
    let dialog = mouse_area(container(content.push(row![cancel, build].spacing(8)))
        .width(Length::Fixed(240.0)).padding(8)
        .style(move |_| container::Style {
            background: Some(palette.popover().into()),
            border: border::rounded(8).width(1).color(with_alpha(palette.text_main, 0.08)),
            shadow: iced::Shadow { color: with_alpha(Color::BLACK, 0.5), offset: iced::Vector::new(0.0, 16.0), blur_radius: 40.0 },
            ..Default::default()
        }))
        .on_press(Message::CuratePanelSurface)
        .on_right_press(Message::CuratePanelSurface)
        .on_scroll(|_| Message::CuratePanelSurface);
    let backdrop = mouse_area(Space::new().width(FillLen).height(FillLen))
        .on_press(Message::CloseCuratePanel).on_right_press(Message::CuratePanelSurface)
        .on_scroll(|_| Message::CuratePanelSurface).interaction(mouse::Interaction::Idle);
    stack![backdrop, container(dialog).width(FillLen).height(FillLen)
        .padding(iced::Padding { top: 52.0, right: 18.0, ..Default::default() })
        .align_x(alignment::Horizontal::Right).align_y(Alignment::Start)].into()
}

fn wave_special_card<'a>(
    title: &'static str,
    subtitle: std::borrow::Cow<'a, str>,
    action: Message,
    enabled: bool,
    playing: bool,
    loading: bool,
    palette: DeckPalette,
    anim_phase: f32,
    fade: wave_scroll::Fade,
) -> Element<'a, Message> {
    let badge_fade = fade.clone();
    let title_fade = fade.clone();
    let subtitle_fade = fade.clone();

    let base_badge: Element<'a, Message> = container(
        if !loading && playing {
            anim::visualizer_bars(24.0, Color::WHITE)
        } else {
            d_icon(DIcon::AudioLines, Color::WHITE, 28.0)
        },
    )
    .width(76)
    .height(76)
    .center(76)
    .style(move |_| container::Style {
        background: Some(Background::Gradient(Gradient::Linear(
            gradient::Linear::new(Radians(0.7))
                .add_stop(0.0, with_alpha(Color::from_rgb8(0x6c, 0x3b, 0xa2), badge_fade.art()))
                .add_stop(1.0, with_alpha(Color::from_rgb8(0xd6, 0x4b, 0x8a), badge_fade.art())),
        ))),
        border: border::rounded(7.0),
        ..Default::default()
    })
    .into();
    let badge: Element<'a, Message> = if loading {
        stack![
            base_badge,
            container(anim::spinner(20.0, palette.accent, anim_phase))
                .width(76)
                .height(76)
                .center(76)
                .style(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.48).into()),
                    border: border::rounded(7.0),
                    ..Default::default()
                }),
        ]
        .width(76)
        .height(76)
        .into()
    } else {
        base_badge
    };

    let body = Row::new().spacing(16.0).align_y(Alignment::Center);
    let body = body.push(wave_scroll::station_art(badge, fade)).push(
        column![
            text(title)
                .size(15)
                .font(STRONG)
                .style(move |_| text::Style { color: Some(with_alpha(palette.text_main, title_fade.text())) })
                .wrapping(text::Wrapping::None),
            text(subtitle)
                .size(11)
                .style(move |_| text::Style { color: Some(with_alpha(palette.text_sub, subtitle_fade.text())) })
                .wrapping(text::Wrapping::None),
        ]
        .spacing(4)
        .width(FillLen),
    );

    button(body)
        .width(FillLen)
        .padding(iced::Padding { top: 12.0, right: 16.0, bottom: 12.0, left: 14.0 })
        .on_press_maybe(enabled.then_some(action))
        .style(move |_, _| button::Style { text_color: palette.text_main, ..Default::default() })
        .into()
}

fn wave_station_card<'a>(
    station: &'a WaveStation,
    enabled: bool,
    playing: bool,
    loading: bool,
    palette: DeckPalette,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
    fade: wave_scroll::Fade,
) -> Element<'a, Message> {
    let title_fade = fade.clone();
    let subtitle_fade = fade.clone();
    let base_art = pictures(station.id.as_str()).map_or_else(
        || artwork_alpha(station.id.as_str(), 76.0, true, 7.0, 1.0, palette, pictures),
        |picture| wave_scroll::thumb(&picture.cover, fade.clone()),
    );
    let art: Element<'a, Message> = if loading {
        stack![
            base_art,
            container(anim::spinner(20.0, palette.accent, anim_phase))
                .width(76)
                .height(76)
                .center(76)
                .style(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.48).into()),
                    border: border::rounded(7.0),
                    ..Default::default()
                }),
        ]
        .width(76)
        .height(76)
        .into()
    } else if playing {
        stack![
            base_art,
            container(anim::visualizer_bars(22.0, palette.accent))
                .width(76)
                .height(76)
                .center(76)
                .style(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.45).into()),
                    border: border::rounded(7.0),
                    ..Default::default()
                }),
        ]
        .width(76)
        .height(76)
        .into()
    } else {
        base_art
    };

    let kind_upper = match station.source.to_ascii_lowercase().as_str() {
        "yandex" => "YANDEX MIX",
        "soundcloud" => "SOUNDCLOUD MIX",
        _ => "YOUTUBE MIX",
    };

    let content = Row::new().spacing(16.0).align_y(Alignment::Center);
    let content = content.push(wave_scroll::station_art(art, fade)).push(
        column![
            text(truncate_ellipsis(&station.title, 26))
                .size(15)
                .font(STRONG)
                .style(move |_| text::Style { color: Some(with_alpha(palette.text_main, title_fade.text())) })
                .wrapping(text::Wrapping::None),
            text(kind_upper).size(11)
                .style(move |_| text::Style { color: Some(with_alpha(palette.text_sub, subtitle_fade.text())) }),
        ]
        .spacing(4)
        .width(FillLen),
    );

    button(content)
        .width(FillLen)
        .padding(iced::Padding { top: 12.0, right: 16.0, bottom: 12.0, left: 14.0 })
        .on_press_maybe(enabled.then(|| Message::PlayWaveStation(station.id.clone())))
        .style(move |_, _| button::Style { text_color: palette.text_main, ..Default::default() })
        .into()
}

fn wave_dislike_unavailable(track: &Track) -> Option<&'static str> {
    let id = track.id.as_str();
    if id.starts_with("sc:") || id.starts_with("soundcloud:") || crate::catalog::is_soundcloud_url(id) {
        Some("SoundCloud")
    } else if id.starts_with("ya:") || id.starts_with("yandex:") {
        Some("Yandex Music")
    } else {
        None
    }
}

struct WaveVignette;

impl canvas::Program<crate::Message> for WaveVignette {
    type State = Cache;

    fn draw(&self, cache: &Cache, renderer: &Renderer, _: &Theme, bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        if bounds.width <= 0.0 || bounds.height <= 0.0 { return Vec::new(); }
        vec![cache.draw(renderer, bounds.size(), |frame| {
            let center = Point::new(bounds.width * 0.64, bounds.height * 0.5);
            let rx = bounds.width * 0.64 * std::f32::consts::SQRT_2;
            let ry = bounds.height * 0.5 * std::f32::consts::SQRT_2;
            let alpha = |r: f32| {
                if r <= 0.68 { 0.04 + r / 0.68 * 0.46 }
                else { 0.50 + ((r - 0.68) / 0.32).min(1.0) * 0.32 }
            };
            let point = |angle: f32, radius: f32| Point::new(
                center.x + angle.cos() * rx * radius, center.y + angle.sin() * ry * radius,
            );
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), with_alpha(Color::BLACK, 0.04));
            for band in 0..32 {
                let inner = band as f32 / 32.0;
                let outer = (band + 1) as f32 / 32.0;
                let ring = Path::new(|path| {
                    path.move_to(point(0.0, outer));
                    for step in 1..=64 {
                        path.line_to(point(step as f32 / 64.0 * std::f32::consts::TAU, outer));
                    }
                    path.close();
                    if inner > 0.0 {
                        path.move_to(point(0.0, inner));
                        for step in (0..64).rev() {
                            path.line_to(point(step as f32 / 64.0 * std::f32::consts::TAU, inner));
                        }
                        path.close();
                    }
                });
                frame.fill(&ring, with_alpha(Color::BLACK, (alpha((inner + outer) * 0.5) - 0.04) / 0.96));
            }
        })]
    }
}

fn wave_circle_btn(
    icon: DIcon,
    color: Color,
    icon_size: f32,
    btn_size: f32,
    active: bool,
    palette: DeckPalette,
    msg: impl Into<Option<Message>>,
) -> Element<'static, Message> {
    button(container(d_icon(icon, color, icon_size)).center(btn_size))
        .width(btn_size)
        .height(btn_size)
        .padding(0)
        .on_press_maybe(msg.into())
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(if active {
                    with_alpha(palette.accent, if hovered { 0.22 } else { 0.14 })
                } else if hovered {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.12)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.06)
                })),
                text_color: color,
                border: border::rounded(btn_size * 0.5),
                ..Default::default()
            }
        })
        .into()
}

fn wave_slider_style(palette: DeckPalette) -> slider::Style {
    slider::Style {
        rail: slider::Rail {
            backgrounds: (
                Background::Color(palette.accent),
                Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.18)),
            ),
            width: 4.0,
            border: border::rounded(2.0),
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 5.5 },
            background: Background::Color(palette.accent),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}

// --- 3. History (06_history.png) ---

#[allow(clippy::too_many_arguments)]
pub(crate) fn history_view<'a>(
    state: &'a DiscoveryState,
    likes: &LikedIndex,
    palette: DeckPalette,
    lang: Language,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    smooth_wheel: bool,
    rating_controls: impl Fn(&HistoryEntry) -> HistoryRatingControls,
    pictures: impl Fn(&str) -> Option<&'a Picture> + 'a,
) -> Element<'a, Message> {
    let rows = history_rows(state, likes, lang);
    let count_subtitle = if state.history.is_empty() {
        tr(lang, "history.journal").to_owned()
    } else if rows.indices.len() == 1 {
        loc(lang, "1 track found", "Найден 1 трек").to_owned()
    } else {
        format!("{} {}", rows.indices.len(), tr(lang, "history.tracks_found"))
    };

    let clear_controls: Element<'a, Message> = if state.history_confirm_clear {
        row![
            button(text(tr(lang, "history.cancel")).size(12).font(MEDIUM))
                .padding([7, 12])
                .on_press(Message::CancelClearHistory)
                .style(move |_, status| ghost_button_style(palette, status)),
            button(
                row![
                    d_icon(DIcon::Trash, Color::WHITE, 16.0),
                    text(tr(lang, "history.confirm_clear")).size(12).font(STRONG),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([7, 14])
            .on_press(Message::ClearHistory)
            .style(move |_, _| button::Style {
                background: Some(Background::Color(palette.danger)),
                text_color: Color::WHITE,
                border: border::rounded(5.0),
                ..Default::default()
            }),
        ]
        .spacing(8)
        .into()
    } else {
        button(
            row![
                d_icon(DIcon::Trash, palette.danger, 16.0),
                text(loc(lang, "Clear All", "Очистить все")).size(14).font(MEDIUM),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([8, 16])
        .height(HISTORY_FILTER_H)
        .on_press_maybe((!state.history.is_empty()).then_some(Message::RequestClearHistory))
        .style(move |_, status| danger_outline_style(palette, status))
        .into()
    };

    let header = row![
        container(d_icon(DIcon::Clock, palette.accent, 24.0))
            .width(42)
            .height(42)
            .center(42)
            .style(move |_| container::Style {
                background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.04).into()),
                border: border::rounded(5.0).width(1.0).color(palette.border_subtle),
                ..Default::default()
            }),
        column![
            text(tr(lang, "collection.history_title"))
                .size(24)
                .font(HISTORY_HEADING)
                .color(palette.text_main),
            text(count_subtitle).size(14).color(with_alpha(palette.text_sub, 0.72)),
        ]
        .spacing(2),
        Space::new().width(FillLen),
        clear_controls,
    ]
    .spacing(16.0)
    .padding(iced::Padding {
        top: 0.0,
        right: 0.0,
        bottom: 4.0,
        left: 0.0,
    })
    .align_y(Alignment::Center)
    .width(FillLen);

    let date_filter = history_calendar::date_filter(state, palette, lang);

    let controls_bar = container(
        row![
            stack![
                text_input(tr(lang, "history.search_placeholder"), &state.history_search)
                    .on_input(Message::HistorySearchInput)
                    .padding(iced::Padding { top: 8.0, right: 12.0, bottom: 8.0, left: 36.0 })
                    .size(14)
                    .line_height(iced::Pixels(18.0))
                    .width(FillLen)
                    .style(move |_, status| {
                        let focused = matches!(status, text_input::Status::Focused { .. });
                        text_input::Style {
                            background: Background::Color(with_alpha(Color::BLACK, if focused { 0.25 } else { 0.15 })),
                            border: border::rounded(4.0).width(1.0)
                                .color(if focused { palette.accent } else { palette.border_subtle }),
                            ..flat_input_style(palette, status)
                        }
                    }),
                container(d_icon(DIcon::Search, with_alpha(palette.text_sub, 0.5), 16.0))
                    .padding(iced::Padding::default().left(12.0))
                    .center_y(34.0),
            ].width(FillLen).height(34.0),
            button(
                row![
                    d_icon(
                        if state.history_liked_only { DIcon::HeartFilled } else { DIcon::Heart },
                        if state.history_liked_only { palette.accent } else { palette.text_sub },
                        14.0,
                    ),
                    text(loc(lang, "Liked", "Лайки")).size(14).font(MEDIUM),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .height(HISTORY_FILTER_H)
            .on_press(Message::ToggleHistoryLikedOnly)
            .style(move |_, status| accent_toggle_style(palette, state.history_liked_only, status)),
            button(
                row![
                    d_icon(
                        DIcon::PieChart,
                        if state.history_charts_open { palette.accent } else { palette.text_sub },
                        14.0,
                    ),
                    text(tr(lang, "history.charts")).size(14).font(MEDIUM),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .height(HISTORY_FILTER_H)
            .on_press(Message::ToggleHistoryCharts)
            .style(move |_, status| accent_toggle_style(palette, state.history_charts_open, status)),
            date_filter,
        ]
        .spacing(8.0)
        .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .width(FillLen)
    .style(move |_| container::Style {
        background: Some(with_alpha(palette.crust, 0.55).into()),
        border: border::rounded(5.0).width(1.0).color(palette.border_subtle),
        ..Default::default()
    });

    let mut content = column![header, controls_bar].spacing(12.0).width(FillLen);

    let body: Element<'a, Message> = if state.history_loading && state.history.is_empty() {
        history_skeleton(palette, anim_phase)
    } else if let Some(err) = state.history_error.as_deref().filter(|_| state.history.is_empty()) {
        error_panel(err, Message::RefreshHistory, palette, lang)
    } else if state.history.is_empty() {
        empty_panel(tr(lang, "collection.history_empty"), None, palette, lang)
    } else if rows.indices.is_empty() {
        empty_panel(tr(lang, "history.nothing_found"), None, palette, lang)
    } else {
        // 5-колоночный заголовок таблицы (только для History, соответствует HistoryView.module.css)
        let head_color = with_alpha(palette.text_main, 0.90);
        let table_head = column![
            row![
                container(text("#").size(11).font(HISTORY_HEADING).color(head_color))
                    .width(34)
                    .align_x(alignment::Horizontal::Center),
                text(loc(lang, "TITLE", "НАЗВАНИЕ"))
                    .size(11)
                    .font(HISTORY_HEADING)
                    .color(head_color)
                    .width(Length::FillPortion(5)),
                text(tr(lang, "history.col_album").to_uppercase())
                    .size(11)
                    .font(HISTORY_HEADING)
                    .color(head_color)
                    .width(Length::FillPortion(3)),
                text(tr(lang, "history.col_played").to_uppercase())
                    .size(11)
                    .font(HISTORY_HEADING)
                    .color(head_color)
                    .width(Length::Fixed(64.0)),
                Space::new().width(HISTORY_RATING_W),
                container(text(loc(lang, "TIME", "ВРЕМЯ")).size(11).font(HISTORY_HEADING).color(head_color))
                    .width(HISTORY_DURATION_W)
                    .align_x(alignment::Horizontal::Right),
            ]
            .spacing(12.0)
            .padding([12, 12])
            .align_y(Alignment::Center)
            .width(FillLen),
            container(Space::new().width(FillLen).height(1.0)).style(move |_| {
                container::Style {
                    background: Some(palette.border_subtle.into()),
                    ..Default::default()
                }
            }),
        ]
        .width(FillLen);

        let viewport = state.history_viewports.get(&state.history_route).copied().unwrap_or_default();
        let (range, top, bottom) = rows.layout(viewport);
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        enum HistorySlot {
            Leading, Day(crate::history_store::HistoryKey), Track(crate::history_store::HistoryKey), Trailing,
        }
        let mut elements: Vec<(HistorySlot, Element<'_, Message>)> = Vec::with_capacity(range.len() + 2);
        if top > 0.0 { elements.push((HistorySlot::Leading, Space::new().height(top).into())); }
        for index in range {
            let (key, widget) = match rows.rows[index] {
                HistoryRow::Day { original } => (HistorySlot::Day(state.history[original].key),
                    history_virtual::day_heading(history_virtual::day_label(&state.history[original], lang), palette)),
                HistoryRow::Track { number, original } => {
                    let entry = &state.history[original];
                    let scope = HistoryRowAction { route: state.history_route, filters: state.history_filter_revision, key: entry.key };
                    (HistorySlot::Track(entry.key),
                        history_row(number, entry, scope, rating_controls(entry), state.history_hover == Some(scope),
                            current_track_id == Some(entry.track.track.id.as_str()), is_playing, is_loading, palette, anim_phase, &pictures))
                }
            };
            elements.push((key, container(widget).padding(iced::Padding::default().bottom(history_virtual::ROW_GAP)).into()));
        }
        if bottom > 0.0 { elements.push((HistorySlot::Trailing, Space::new().height(bottom).into())); }
        column![table_head, Element::new(ObserveHistory {
            content: crate::keyed::column(elements),
            route: state.history_route,
            filters: state.history_filter_revision,
        })].spacing(history_virtual::ROW_GAP).width(FillLen).into()
    };

    if let Some(issue) = state.history_load_issue {
        content = content.push(text(tr(lang, issue.message_key())).size(13).color(palette.warning));
    }
    content = content.push(body);

    let scroll = crate::wheel_scroll::smooth(scrollable(content.padding(iced::Padding {
        top: 16.0,
        right: 24.0,
        bottom: 24.0,
        left: 24.0,
    }))
        .id(iced::widget::Id::new("discovery-history"))
        .direction(thin_vertical_direction())
        .width(FillLen)
        .height(FillLen)
        .style(move |theme, status| deck_scroll_style(theme, status, palette)), smooth_wheel);
    crate::keyed::reset_on(state.history_filter_revision, scroll)
}

impl DiscoveryState {
    pub(crate) fn set_history_hover(&mut self, row: HistoryRowAction, entered: bool) {
        if row.route != self.history_route || row.filters != self.history_filter_revision { return; }
        if entered {
            self.history_hover = Some(row);
        } else if self.history_hover == Some(row) {
            self.history_hover = None;
        }
    }

    pub(crate) fn ensure_history(&mut self, project: impl FnOnce() -> Vec<HistoryEntry>) {
        if !self.history_materialized {
            self.replace_history(project());
        }
    }

    pub(crate) fn release_history_projection(&mut self) {
        self.history_hover = None;
        self.close_history_calendar();
        self.history_chart_cache.get_mut().take();
        self.history_index.get_mut().take();
        self.history = Vec::new();
        self.history_materialized = false;
    }

    pub(crate) fn update_materialized_history(&mut self, project: impl FnOnce() -> Vec<HistoryEntry>) {
        if self.history_materialized {
            self.replace_history(project());
        }
    }

    pub fn replace_history(&mut self, history: Vec<HistoryEntry>) {
        self.history_materialized = true;
        self.history = history;
        self.history_rows_changed();
    }

    pub(crate) fn history_listening_changed(&mut self) {
        self.history_listening_revision = self.history_listening_revision.wrapping_add(1);
    }

    pub fn history_rows_changed(&mut self) {
        self.history_data_revision = self.history_data_revision.wrapping_add(1);
        self.history_index.get_mut().take();
    }

    pub fn refresh_history_today(&mut self, today: u64) {
        let mut changed = false;
        for row in &mut self.history {
            let played_today = row.played_at_ms / 86_400_000 == today;
            changed |= played_today != row.played_today;
            row.played_today = played_today;
        }
        if changed {
            self.history_rows_changed();
        }
    }
}

fn history_rows(
    state: &DiscoveryState,
    likes: &LikedIndex,
    lang: Language,
) -> Shared<HistoryRows> {
    let today = (state.history_date_range == HistoryDateRange::Today).then(CalendarDate::today);
    let key = (state.history_data_revision, state.history_filter_revision, state.history_liked_only.then(|| likes.revision()), lang, today);
    let mut slot = state.history_index.borrow_mut();
    if slot.as_ref().is_none_or(|cached| cached.key != key) {
        let indices = filter_history(state, likes, today);
        *slot = Some(HistoryIndexCache {
            key, rows: Shared::new(HistoryRows::from_filtered(&state.history, indices, lang)),
        });
    }
    Shared::clone(&slot.as_ref().expect("history index initialized").rows)
}

pub(crate) fn history_playback_rows(
    state: &DiscoveryState,
    likes: &LikedIndex,
    lang: Language,
    selected: crate::history_store::HistoryKey,
) -> Option<(Vec<EntityTrack>, usize)> {
    let rows = history_rows(state, likes, lang);
    let start = rows.indices.iter().position(|&i| state.history[i].key == selected)?;
    Some((rows.indices.iter().map(|&i| state.history[i].track.clone()).collect(), start))
}

fn filter_history(state: &DiscoveryState, likes: &LikedIndex, today: Option<CalendarDate>) -> Vec<usize> {
    let needle = state.history_search.trim().to_lowercase();
    let days = match state.history_date_range {
        HistoryDateRange::Last7Days => Some(7),
        HistoryDateRange::Last30Days => Some(30),
        _ => None,
    };
    let cutoff = days.map(|days| {
        state.history.iter().map(|row| row.played_at_ms).max().unwrap_or(0).saturating_sub(days * 86_400_000)
    });
    let calendar_range = match state.history_date_range {
        HistoryDateRange::Today => today.map(|today| (today, Some(today))),
        HistoryDateRange::Custom { start, end } => Some((start, end)),
        _ => None,
    };
    let calendar_bounds = calendar_range.map(|(start, end)| history_calendar::timestamp_bounds(start, end));

    state
        .history
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            if state.history_liked_only && history_rating(&e.track.track.id, likes) != LikeStatus::Like {
                return false;
            }
            if cutoff.is_some_and(|cutoff| e.played_at_ms > 0 && e.played_at_ms < cutoff) {
                return false;
            }
            if calendar_bounds.is_some_and(|(first, last)| e.played_at_ms < first || e.played_at_ms > last) {
                return false;
            }
            if !needle.is_empty() {
                let t = e.track.track.title.to_lowercase();
                let a = e.track.track.artist.to_lowercase();
                if !t.contains(&needle) && !a.contains(&needle) {
                    return false;
                }
            }
            true
        })
        .map(|(index, _)| index).collect()
}

pub fn visible_history_artwork<'a>(state: &'a DiscoveryState, likes: &LikedIndex, lang: Language) -> Vec<&'a HistoryEntry> {
    let rows = history_rows(state, likes, lang);
    let viewport = state.history_viewports.get(&state.history_route).copied().unwrap_or_default();
    rows.rows[rows.range(viewport)].iter().filter_map(|row| match row {
        HistoryRow::Track { original, .. } => state.history.get(*original),
        HistoryRow::Day { .. } => None,
    }).collect()
}

#[allow(clippy::too_many_arguments)]
fn history_rating(id: &str, likes: &LikedIndex) -> LikeStatus {
    likes.status_of(id, None)
}

fn history_row<'a>(
    display_index: usize,
    entry: &'a HistoryEntry,
    scope: HistoryRowAction,
    rating: HistoryRatingControls,
    hovered: bool,
    active: bool,
    is_playing: bool,
    is_loading: bool,
    palette: DeckPalette,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let cover = artwork(entry.track.track.id.as_str(), ROW_COVER, false, 4.0, palette, pictures);
    let cover = if crate::entity_view::LikedSource::from_track_id(&entry.track.track.id)
        == crate::entity_view::LikedSource::SoundCloud
    {
        stack![
            cover,
            container(
                container(d_icon(DIcon::CloudOutline, palette.brand_soundcloud, 11.0))
                    .padding([1, 2])
                    .style(|_| container::Style {
                        background: Some(with_alpha(Color::BLACK, 0.60).into()),
                        border: border::rounded(3.0),
                        ..Default::default()
                    }),
            )
            .width(ROW_COVER)
            .height(ROW_COVER)
            .padding(2)
            .align_x(alignment::Horizontal::Right)
            .align_y(alignment::Vertical::Bottom),
        ].width(ROW_COVER).height(ROW_COVER).into()
    } else {
        cover
    };
    let title_color = if active { palette.accent } else { palette.text_main };
    let artist_text = if entry.track.track.artist.trim().is_empty() {
        entry
            .track
            .artists
            .iter()
            .filter_map(|a| a.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        entry.track.track.artist.clone()
    };
    let album_text = entry.track.album.as_deref().unwrap_or("");
    let played_text = if entry.time_label.trim().is_empty() {
        ""
    } else {
        entry.time_label.as_str()
    };
    let dur_text = entry
        .track
        .duration
        .as_deref()
        .or(entry.track.track.duration.as_deref())
        .unwrap_or("");

    let lead_cell: Element<'a, Message> = if active && is_loading {
        container(anim::spinner(15.0, palette.accent, anim_phase))
            .width(34)
            .align_x(alignment::Horizontal::Center)
            .into()
    } else if active && is_playing {
        container(anim::visualizer_bars(16.0, palette.accent))
            .width(34)
            .align_x(alignment::Horizontal::Center)
            .into()
    } else {
        container(text(display_index.to_string()).size(13)
            .font(if active { MEDIUM } else { crate::ui::BODY })
            .color(if active { palette.accent } else { palette.text_dim }))
            .width(34)
            .align_x(alignment::Horizontal::Center)
            .into()
    };

    let rate = |action| -> Element<'a, Message> {
        if !rating.visible(action, hovered) { return Space::new().width(20.0).into(); }
        let selected = rating.rating == action;
        let icon = match action {
            LikeStatus::Like if selected => DIcon::HeartFilled,
            LikeStatus::Like => DIcon::Heart,
            _ => DIcon::HeartCrack,
        };
        let color = match (selected, action) {
            (true, LikeStatus::Like) => palette.danger,
            (true, LikeStatus::Dislike) => palette.warning,
            _ => palette.text_sub,
        };
        let content = if rating.pending == Some(action) {
            anim::spinner(16.0, palette.accent, anim_phase)
        } else { d_icon(icon, color, 16.0) };
        // Пока оценка отправляется, клик в ее ячейке не должен запускать трек.
        button(content).padding(2)
            .on_press(Message::RateHistoryRow(scope, action, rating.rating, rating.provider_epoch))
            .style(|_, _| button::Style { background: None, text_color: Color::WHITE, ..Default::default() })
            .into()
    };
    let rate_slot: Element<'a, Message> = row![rate(LikeStatus::Like), rate(LikeStatus::Dislike)]
    .spacing(4)
    .align_y(Alignment::Center)
    .into();

    let row_content = row![
        lead_cell,
        row![
            cover,
            column![
                crate::ui::fitted_text(palette, entry.track.track.title.as_str(), 16, title_color, MEDIUM, FillLen),
                crate::ui::fitted_text(palette, artist_text, 12, palette.text_sub, crate::ui::BODY, FillLen),
            ]
            .spacing(2)
            .width(FillLen)
            .clip(true),
        ]
        .spacing(12.0)
        .align_y(Alignment::Center)
        .width(Length::FillPortion(5)),
        crate::ui::fitted_text(palette, album_text, 13, palette.text_sub, crate::ui::BODY, Length::FillPortion(3)),
        text(played_text)
            .size(13)
            .color(palette.text_sub)
            .width(Length::Fixed(64.0))
            .wrapping(text::Wrapping::None),
        rate_slot,
        container(
            text(dur_text)
                .size(13)
                .color(if active { palette.accent } else { palette.text_dim })
                .wrapping(text::Wrapping::None),
        )
        .width(HISTORY_DURATION_W)
        .align_x(alignment::Horizontal::Right),
    ]
    .spacing(12.0)
    .align_y(Alignment::Center)
    .width(FillLen);

    let row_btn = button(container(row_content).height(FillLen).center_y(FillLen))
        .width(FillLen)
        .height(ROW_HEIGHT)
        .padding([0, 10])
        .on_press(Message::PlayHistoryRow(entry.key))
    .style(move |_, status| button::Style {
        border: border::rounded(0.0),
        ..row_style(palette, active, status)
    });

    mouse_area(row_btn)
        .on_enter(Message::HoverHistoryRow(scope, true))
        .on_exit(Message::HoverHistoryRow(scope, false))
        .on_right_press(Message::TrackContextMenu {
            track: entry.track.track.clone(),
            remove_history_entry: Some(entry.key),
        })
        .into()
}

fn history_skeleton<'a>(palette: DeckPalette, phase: f32) -> Element<'a, Message> {
    let table_head = column![
        container(
            row![
                container(anim::shimmer_box(10.0, 10.0, 2.0, phase, palette))
                    .width(34.0)
                    .align_x(alignment::Horizontal::Center),
                container(anim::shimmer_box(52.0, 10.0, 2.0, phase + 0.02, palette))
                    .width(Length::FillPortion(5)),
                container(anim::shimmer_box(46.0, 10.0, 2.0, phase + 0.04, palette))
                    .width(Length::FillPortion(3)),
                container(anim::shimmer_box(44.0, 10.0, 2.0, phase + 0.06, palette))
                    .width(Length::Fixed(64.0)),
                Space::new().width(HISTORY_RATING_W),
                container(anim::shimmer_box(34.0, 10.0, 2.0, phase + 0.08, palette))
                    .width(HISTORY_DURATION_W)
                    .align_x(alignment::Horizontal::Right),
            ]
            .spacing(12.0)
            .padding([12, 12])
            .align_y(Alignment::Center)
            .width(FillLen),
        ),
        container(Space::new().width(FillLen).height(1.0)).style(move |_| container::Style {
            background: Some(palette.border_subtle.into()),
            ..Default::default()
        }),
    ]
    .width(FillLen);

    let day_bar = history_virtual::day_bar(anim::shimmer_box(116.0, 11.0, 3.0, phase + 0.03, palette), palette);

    let mut col = Column::new().spacing(history_virtual::ROW_GAP).width(FillLen).push(table_head).push(day_bar);
    for i in 0..8 {
        let ph = phase + i as f32 * 0.05;
        let row_body = row![
            container(anim::shimmer_box(14.0, 10.0, 2.0, ph, palette))
                .width(34.0)
                .align_x(alignment::Horizontal::Center),
            row![
                anim::shimmer_box(ROW_COVER, ROW_COVER, 4.0, ph + 0.02, palette),
                column![
                    anim::shimmer_box(Length::Fixed(186.0), 12.0, 3.0, ph + 0.04, palette),
                    anim::shimmer_box(Length::Fixed(118.0), 10.0, 3.0, ph + 0.06, palette),
                ]
                .spacing(5.0)
                .width(FillLen),
            ]
            .spacing(12.0)
            .align_y(Alignment::Center)
            .width(Length::FillPortion(5)),
            container(anim::shimmer_box(Length::Fixed(108.0), 10.0, 3.0, ph + 0.08, palette))
                .width(Length::FillPortion(3)),
            container(anim::shimmer_box(Length::Fixed(36.0), 10.0, 3.0, ph + 0.10, palette))
                .width(Length::Fixed(64.0)),
            Space::new().width(HISTORY_RATING_W),
            container(anim::shimmer_box(Length::Fixed(34.0), 10.0, 3.0, ph + 0.12, palette))
                .width(HISTORY_DURATION_W)
                .align_x(alignment::Horizontal::Right),
        ]
        .spacing(12.0)
        .align_y(Alignment::Center)
        .width(FillLen);

        col = col.push(
            container(row_body)
                .width(FillLen)
                .height(ROW_HEIGHT)
                .padding([0, 10])
                .center_y(ROW_HEIGHT),
        );
    }
    col.into()
}

// --- 4. Library (07_library.png) ---

const LIBRARY_NEAR_END: f32 = 700.0;
const LIBRARY_Y_GAP: f32 = 14.0;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct LibraryViewport {
    pub y: f32,
    columns: usize,
    step: f32,
    height: f32,
}

impl LibraryViewport {
    fn layout(cards: bool, width: f32, height: f32, gutter: f32, card: f32, y: f32) -> Self {
        let (columns, step) = if cards {
            let count = ((width - 2.0 * gutter + 12.0) / (card + 12.0))
                .floor()
                .max(1.0) as usize;
            (count, card + 6.0 + 15.0 * 1.3 + 2.0 + 34.0 + LIBRARY_Y_GAP)
        } else {
            (1, LOCAL_ROW_STRIDE)
        };
        Self {
            y,
            columns,
            step,
            height,
        }
    }

    fn visible(&self, len: usize) -> std::ops::Range<usize> {
        if len == 0 {
            return 0..0;
        }
        let cols = self.columns.max(1);
        let step = self.step.max(1.0);
        let height = self.height.max(0.0);
        let rows = len.div_ceil(cols);
        // До первого события после расширения окна смещение еще относится к старой сетке.
        let y = self.y.clamp(0.0, (rows as f32 * step - height).max(0.0));
        let start = (y / step).floor() as usize;
        let end = ((y + height) / step).ceil() as usize;
        let extra = if step <= LOCAL_ROW_STRIDE { 9 } else { 3 };
        let first = start.saturating_sub(extra).min(rows - 1);
        let last = end.saturating_add(extra).min(rows);
        first * cols..(last * cols).min(len)
    }
}

impl DiscoveryState {
    pub fn library_count(&self) -> usize {
        if self.library_view_tab == LibraryViewTab::Songs {
            self.library_songs.len()
        } else {
            self.library_items.len()
        }
    }

    pub fn reset_library_window(&mut self) {
        self.library_revision = self.library_revision.wrapping_add(1);
        self.library_viewport = LibraryViewport::default();
    }

    pub fn refresh_library_order(&mut self) {
        self.library_order.clear();
        let songs = self.library_view_tab == LibraryViewTab::Songs;
        let sort = self.library_sort;
        if sort == LibrarySort::RecentlyAdded || (sort == LibrarySort::MostSongs && songs) {
            return;
        }
        let count = self.library_count();
        self.library_order.extend(0..count);
        if sort == LibrarySort::MostSongs {
            self.library_order.sort_by_cached_key(|&i| {
                std::cmp::Reverse(parse_leading_num(
                    self.library_items[i].description.as_deref(),
                ))
            });
        } else {
            let title = |i: usize| {
                if songs {
                    self.library_songs[i].track.title.to_lowercase()
                } else {
                    self.library_items[i].title.to_lowercase()
                }
            };
            if sort == LibrarySort::TitleDesc {
                self.library_order
                    .sort_by_cached_key(|&i| std::cmp::Reverse(title(i)));
            } else {
                self.library_order.sort_by_cached_key(|&i| title(i));
            }
        }
    }

    pub fn library_index(&self, i: usize) -> usize {
        self.library_order.get(i).copied().unwrap_or(i)
    }

    pub fn library_song_position(&self, index: usize, id: &str) -> Option<usize> {
        let matches = |i: usize| {
            self.library_songs
                .get(self.library_index(i))
                .is_some_and(|row| row.track.id == id)
        };
        if matches(index) {
            Some(index)
        } else {
            (0..self.library_songs.len()).find(|&i| matches(i))
        }
    }

    fn library_layout(&self, width: f32, height: f32) -> LibraryViewport {
        if self.library_viewport.columns > 0 {
            return self.library_viewport;
        }
        let gutter = (width * 0.03).clamp(18.0, 44.0);
        let card = responsive_card_width(width, gutter, 12.0, 140.0);
        LibraryViewport::layout(
            self.library_view_tab != LibraryViewTab::Songs,
            width - ASSUMED_SIDEBAR_W,
            height,
            gutter,
            card,
            self.library_viewport.y,
        )
    }

    pub fn library_resized(&mut self) {
        self.library_viewport.columns = 0;
    }

    pub fn library_range(&self, width: f32, height: f32) -> std::ops::Range<usize> {
        self.library_layout(width, height)
            .visible(self.library_count())
    }

    pub fn library_near_end(&self, width: f32, height: f32) -> bool {
        let window = self.library_layout(width, height);
        let rows = self.library_count().div_ceil(window.columns);
        rows as f32 * window.step - window.y - window.height <= LIBRARY_NEAR_END
    }
}

#[cfg(test)]
mod library_window_tests {
    use super::*;
    #[test]
    fn library_mounted_window_is_bounded_at_both_ends_and_after_resize() {
        for cards in [false, true] {
            for width in [390.0, 720.0, 1440.0] {
                let mut viewport = LibraryViewport::layout(cards, width, 600., 28., 160., 0.);
                let first = viewport.visible(5000);
                assert_eq!(first.start, 0);
                assert!(first.len() < 100);
                viewport.y = 5000usize.div_ceil(viewport.columns) as f32 * viewport.step - 500.;
                let last = viewport.visible(5000);
                assert!(last.contains(&4999));
                assert!(last.len() < 100);
                assert_eq!(last.start % viewport.columns, 0);
            }
        }
    }

    #[test]
    fn stale_offset_after_resize_keeps_the_last_grid_row_visible() {
        let narrow = LibraryViewport::layout(true, 390., 500., 18., 140., 0.);
        let y = narrow.step * 65usize.div_ceil(narrow.columns) as f32;
        let wide = LibraryViewport::layout(true, 1440., 600., 44., 160., y);
        let visible = wide.visible(65);
        assert!(visible.contains(&64));
        assert_eq!(visible.start % wide.columns, 0);
        let tall = LibraryViewport::layout(true, 1440., 1400., 44., 160., y);
        assert_eq!(tall.visible(25), 0..25);
        assert!(tall.visible(0).is_empty());
    }

    #[test]
    fn near_end_observes_the_same_700_pixel_margin_for_songs() {
        let mut state = DiscoveryState::default();
        state.library_viewport = LibraryViewport::layout(false, 600., 600., 20., 150., 0.);
        let window = state.library_viewport;
        assert!(window.step == LOCAL_ROW_STRIDE);
        assert!(state.library_near_end(600., 600.));
        state.library_items = (0..26)
            .map(|i| HomeItem {
                id: format!("id{i}"),
                item_type: "album".into(),
                display_type: None,
                title: format!("row{i:02}"),
                artists: vec![],
                artist_ids: vec![],
                thumb_url: None,
                album_id: None,
                playlist_id: None,
                year: None,
                description: None,
                is_pinned: false,
                duration: None,
                views: None,
                source: None,
            })
            .collect();
        assert!(!state.library_near_end(600., 600.));
        state.library_viewport.y = 52.;
        assert!(state.library_near_end(600., 600.));
        state.library_sort = LibrarySort::TitleDesc;
        state.refresh_library_order();
        assert_eq!(state.library_index(0), 25);
        state.library_sort = LibrarySort::RecentlyAdded;
        state.refresh_library_order();
        assert_eq!(state.library_index(0), 0);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn library_view<'a>(
    state: &'a DiscoveryState,
    palette: DeckPalette,
    lang: Language,
    viewport_w: f32,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: impl Fn(&str) -> Option<&'a Picture> + 'a,
) -> Element<'a, Message> {
    iced::widget::responsive(move |size| {
        library_at_size(
            state,
            palette,
            lang,
            viewport_w,
            size,
            current_track_id,
            is_playing,
            is_loading,
            anim_phase,
            smooth_wheel,
            &pictures,
        )
    })
    .into()
}

#[allow(clippy::too_many_arguments)]
fn library_at_size<'a>(
    state: &'a DiscoveryState,
    palette: DeckPalette,
    lang: Language,
    viewport_w: f32,
    size: Size,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let gutter = (viewport_w * 0.03).clamp(18.0, 44.0);
    let card_w = responsive_card_width(viewport_w, gutter, 12.0, 140.0);
    let revision = state.library_revision;
    let window = LibraryViewport::layout(
        state.library_view_tab != LibraryViewTab::Songs,
        size.width,
        size.height,
        gutter,
        card_w,
        state.library_viewport.y,
    );
    let count = state.library_count();
    let visible = window.visible(count);
    let title_size = (viewport_w * 0.041).clamp(30.0, 62.0) as u32;
    let lib_padding = iced::Padding {
        top: 16.0,
        right: gutter,
        bottom: 24.0,
        left: gutter,
    };

    let sort_options: Vec<LocOpt<LibrarySort>> = LibrarySort::ALL
        .into_iter()
        .map(|value| LocOpt {
            value,
            label: value.label(lang),
        })
        .collect();
    let selected_sort = LocOpt {
        value: state.library_sort,
        label: state.library_sort.label(lang),
    };

    let mut right_controls = Row::new().spacing(10.0).align_y(Alignment::Center);
    if state.library_view_tab == LibraryViewTab::Songs && !state.library_songs.is_empty() {
        right_controls = right_controls.push(
            button(
                row![
                    d_icon(DIcon::Shuffle, palette.on_accent, 14.0),
                    text(tr(lang, "library.shuffle_all")).size(12).font(STRONG),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 14])
            .on_press(Message::ShuffleLibrarySongs)
            .style(move |_, status| primary_button_style(palette, status)),
        );
    }
    right_controls = right_controls.push(
        pick_list(sort_options, Some(selected_sort), |opt| {
            Message::SetLibrarySort(opt.value)
        })
        .padding([7, 12])
        .text_size(12)
        .width(Length::Fixed(164.0))
        .style(move |_, status| deck_pick_style(palette, status)),
    );

    let header = row![
        text(tr(lang, "library.title"))
            .size(title_size)
            .font(STRONG)
            .color(palette.text_main),
        Space::new().width(FillLen),
        right_controls,
    ]
    .align_y(Alignment::Center)
    .width(FillLen);

    let mut tabs = Row::new().spacing(4.0).align_y(Alignment::Center);
    for tab in LibraryViewTab::ALL {
        let selected = state.library_view_tab == tab;
        let icon = match tab {
            LibraryViewTab::Playlists => DIcon::ListMusic,
            LibraryViewTab::Albums => DIcon::Disc,
            LibraryViewTab::Artists => DIcon::Mic,
            LibraryViewTab::Songs => DIcon::Heart,
            LibraryViewTab::Subscriptions => DIcon::Users,
        };
        tabs = tabs.push(
            button(
                row![
                    d_icon(
                        icon,
                        if selected {
                            palette.accent
                        } else {
                            palette.text_sub
                        },
                        14.0,
                    ),
                    text(tab.label(lang))
                        .size(13)
                        .font(if selected { STRONG } else { MEDIUM }),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .on_press(Message::SelectLibraryViewTab(tab))
            .style(move |_, status| deck_tab_style(palette, selected, status)),
        );
    }

    let body: Element<'a, Message> = if state.library_view_tab == LibraryViewTab::Songs {
        if state.library_loading && state.library_songs.is_empty() {
            list_skeleton(true, palette, anim_phase)
        } else if let Some(err) = state
            .library_error
            .as_deref()
            .filter(|_| state.library_songs.is_empty())
        {
            error_panel(err, Message::RetryLibrary, palette, lang)
        } else if state.library_songs.is_empty() {
            empty_panel(
                tr(lang, "home.empty"),
                Some(Message::RetryLibrary),
                palette,
                lang,
            )
        } else {
            let (top, bottom) = local_row_spacers(count, &visible);
            let mut rows = Column::new().width(FillLen).push(Space::new().height(top));
            for idx in visible {
                let entry = &state.library_songs[state.library_index(idx)];
                let active = current_track_id.is_some_and(|id| id == entry.track.id);
                let song = library_song_row(
                    idx + 1,
                    entry,
                    active,
                    is_playing,
                    is_loading,
                    palette,
                    anim_phase,
                    pictures,
                );
                let gap = if idx + 1 < count { LOCAL_ROW_GAP } else { 0.0 };
                rows = rows.push(container(song).padding(iced::Padding::default().bottom(gap)));
            }
            rows.push(Space::new().height(bottom)).into()
        }
    } else if state.library_loading && state.library_items.is_empty() {
        card_grid_skeleton(12, card_w, 12.0, 14.0, palette, anim_phase)
    } else if let Some(err) = state
        .library_error
        .as_deref()
        .filter(|_| state.library_items.is_empty())
    {
        error_panel(err, Message::RetryLibrary, palette, lang)
    } else if state.library_items.is_empty() {
        let empty_msg = match state.library_view_tab {
            LibraryViewTab::Playlists => tr(lang, "collection.playlists_empty"),
            _ => tr(lang, "home.empty"),
        };
        empty_panel(empty_msg, Some(Message::RetryLibrary), palette, lang)
    } else {
        let cols = window.columns;
        let skip = visible.start / cols;
        let remaining = count.div_ceil(cols) - visible.end.div_ceil(cols);
        let mut grid = Column::new()
            .width(FillLen)
            .push(Space::new().height(skip as f32 * window.step));
        for start in visible.step_by(cols) {
            let mut row = Row::new().spacing(12.0);
            for idx in start..(start + cols).min(count) {
                let item = &state.library_items[state.library_index(idx)];
                row = row.push(media_card(
                    item,
                    card_w,
                    palette,
                    pictures,
                    Message::OpenLibraryItem,
                    Message::PlayLibraryItem,
                ));
            }
            let gap = if start + cols >= count {
                LIBRARY_Y_GAP
            } else {
                0.0
            };
            grid = grid.push(container(row).height(window.step - gap));
        }
        let tail = (remaining as f32 * window.step - LIBRARY_Y_GAP).max(0.0);
        grid.push(Space::new().height(tail)).into()
    };

    let body = if let Some(error) = state.library_error.as_deref().filter(|_| count > 0) {
        column![
            body,
            error_panel(error, Message::RetryLibrary, palette, lang)
        ]
        .into()
    } else {
        body
    };
    let scroll = crate::wheel_scroll::smooth(
        scrollable(
            column![header, tabs, body]
                .spacing(12.0)
                .padding(lib_padding),
        )
        .id(iced::widget::Id::new("discovery-library"))
        .direction(thin_vertical_direction())
        .on_scroll(move |viewport| {
            Message::LibraryViewport(
                revision,
                LibraryViewport {
                    y: viewport.absolute_offset().y,
                    ..window
                },
            )
        })
        .width(FillLen)
        .height(FillLen)
        .style(move |theme, status| deck_scroll_style(theme, status, palette)),
        smooth_wheel,
    );
    crate::keyed::reset_on(revision, scroll)
}

#[allow(clippy::too_many_arguments)]
fn library_song_row<'a>(
    index: usize,
    entry: &'a EntityTrack,
    active: bool,
    is_playing: bool,
    is_loading: bool,
    palette: DeckPalette,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let cover = artwork(entry.track.id.as_str(), LOCAL_COVER, false, crate::entity_view::TRACK_COVER_RADIUS, palette, pictures);
    let title_color = if active { palette.accent } else { palette.text_main };
    let lead: Element<'a, Message> = if active && is_loading {
        container(anim::spinner(15.0, palette.accent, anim_phase))
            .width(32)
            .align_x(alignment::Horizontal::Center)
            .into()
    } else if active && is_playing {
        container(anim::visualizer_bars(15.0, palette.accent))
            .width(32)
            .align_x(alignment::Horizontal::Center)
            .into()
    } else {
        container(text(index.to_string()).size(12).color(if active { palette.accent } else { palette.text_dim }))
            .width(32)
            .align_x(alignment::Horizontal::Center)
            .into()
    };

    let dur = entry.duration.as_deref().unwrap_or("");
    let content = row![
        lead,
        cover,
        column![
            crate::ui::overflow_tip(
                palette,
                text(truncate_ellipsis(&entry.track.title, 44))
                    .size(14)
                    .font(if active { STRONG } else { MEDIUM })
                    .color(title_color)
                    .wrapping(text::Wrapping::None),
                entry.track.title.as_str(), if active { STRONG } else { MEDIUM }, 14.0,
            ),
            text(truncate_ellipsis(&entry.track.artist, 42))
                .size(12)
                .color(palette.text_sub)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(2)
        .width(FillLen)
        .clip(true),
        crate::ui::overflow_tip(
            palette,
            text(truncate_ellipsis(entry.album.as_deref().unwrap_or(""), 26))
                .size(12)
                .color(palette.text_sub)
                .width(Length::FillPortion(1))
                .wrapping(text::Wrapping::None),
            entry.album.as_deref().unwrap_or(""), Font::DEFAULT, 12.0,
        ),
        container(
            text(dur)
                .size(12)
                .color(if active { palette.accent } else { palette.text_dim })
                .wrapping(text::Wrapping::None),
        )
        .width(Length::Fixed(DURATION_SLOT_W))
        .align_x(alignment::Horizontal::Right),
    ]
    .spacing(12.0)
    .align_y(Alignment::Center)
    .width(FillLen);

    let btn = button(container(content).height(FillLen).center_y(FillLen))
        .width(FillLen)
        .height(LOCAL_ROW_HEIGHT)
        .padding([0, 10])
        .on_press_with(move || Message::PlayLibrarySong(index - 1, entry.track.id.clone()))
        .style(move |_, status| row_style(palette, active, status));

    mouse_area(btn)
        .on_right_press(Message::TrackContextMenu {
            track: entry.track.clone(),
            remove_history_entry: None,
        })
        .into()
}

// --- 5. Local Files (04_local.png) ---

#[allow(clippy::too_many_arguments)]
pub fn local_view<'a>(
    state: &'a DiscoveryState,
    route: u64,
    palette: DeckPalette,
    lang: Language,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: impl Fn(&str) -> Option<&'a Picture> + 'a,
) -> Element<'a, Message> {
    iced::widget::responsive(move |size| local_view_at_height(
        state, route, size.height, palette, lang, current_track_id, is_playing, is_loading, anim_phase, smooth_wheel, &pictures,
    )).into()
}

#[allow(clippy::too_many_arguments)]
fn local_view_at_height<'a>(
    state: &'a DiscoveryState,
    route: u64,
    height: f32,
    palette: DeckPalette,
    lang: Language,
    current_track_id: Option<&'a str>,
    is_playing: bool,
    is_loading: bool,
    anim_phase: f32,
    smooth_wheel: bool,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let count_text = match lang {
        Language::En => {
            if state.local_tracks.len() == 1 {
                "1 song".to_owned()
            } else {
                format!("{} songs", state.local_tracks.len())
            }
        }
        Language::Ru => format!("{} {}", state.local_tracks.len(), loc(lang, "songs", "треков")),
    };

    let hero_image: Element<'_, Message> = state.local_tracks.first()
        .and_then(|track| pictures(&track.id))
        .map_or_else(
            || d_icon(DIcon::Note, palette.text_dim, 50.0),
            |picture| image(&picture.cover).width(164).height(164)
                .border_radius(5.0).content_fit(ContentFit::Cover).into(),
        );
    let hero_art = container(hero_image)
        .width(164)
        .height(164)
        .center(164)
        .style(|_| container::Style {
            background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.04).into()),
            border: border::rounded(5.0)
                .width(1.0)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.025)),
            ..Default::default()
        });

    let actions = row![
        button(
            row![
                d_icon(DIcon::Folder, palette.text_main, 12.0),
                text(tr(lang, "collection.local_choose_folder")).size(12).font(MEDIUM),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .on_press(Message::ChooseLocalFolder)
        .style(move |_, status| ghost_button_style(palette, status)),
        button(
            row![
                d_icon(DIcon::Plus, palette.text_main, 12.0),
                text(tr(lang, "collection.local_add_files")).size(12).font(MEDIUM),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .on_press(Message::OpenLocalFiles)
        .style(move |_, status| ghost_button_style(palette, status)),
        button(
            row![
                d_icon(DIcon::Refresh, palette.text_sub, 12.0),
                text(tr(lang, "collection.local_scan_folder")).size(12).font(MEDIUM),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([5, 10])
        .on_press_maybe((!state.local_scanning && state.local_folder.is_some()).then_some(Message::RescanLocal))
        .style(move |_, status| ghost_button_style(palette, status)),
    ]
    .spacing(6.0);

    let hero = row![
        hero_art,
        column![
            text(tr(lang, "local.eyebrow").to_uppercase())
                .size(11)
                .font(STRONG)
                .color(palette.text_sub),
            text(tr(lang, "nav.local"))
                .size(36)
                .font(STRONG)
                .color(palette.text_main),
            text(loc(
                lang,
                "Tracks that play from files in your Songs folder",
                "Треки, которые играют из файлов в папке Songs",
            ))
            .size(14)
            .color(palette.text_sub),
            text(count_text).size(13).color(palette.text_main),
            Space::new().height(4.0),
            actions,
        ]
        .spacing(6.0)
        .width(FillLen),
    ]
    .spacing(24.0)
    .align_y(Alignment::Center)
    .width(FillLen);

    let rows = state.local_tracks.len();
    let body: Element<'a, Message> = if state.local_scanning && rows == 0 {
        list_skeleton(false, palette, anim_phase)
    } else if let Some(err) = state.local_error.as_deref().filter(|_| state.local_tracks.is_empty()) {
        error_panel(err, Message::RescanLocal, palette, lang)
    } else if rows == 0 {
        empty_panel(tr(lang, "collection.local_empty"), None, palette, lang)
    } else {
        #[derive(Clone, PartialEq, Eq, Hash)]
        enum LocalSlot { Leading, Track(usize, String), Trailing }
        let visible = state.local_rows_in_view(route, height);
        let (top, bottom) = local_row_spacers(rows, &visible);
        let mut elements: Vec<(LocalSlot, Element<'_, Message>)> = Vec::with_capacity(visible.len() + 2);
        if top > 0.0 {
            elements.push((LocalSlot::Leading, Space::new().height(top).into()));
        }
        for index in visible {
            let track = &state.local_tracks[index];
            let active = current_track_id.is_some_and(|id| id == track.id);
            let widget = local_track_row(index, track, active, is_playing, is_loading, palette, anim_phase, pictures);
            let gap = if index + 1 < rows { LOCAL_ROW_GAP } else { 0.0 };
            elements.push((
                LocalSlot::Track(index, track.id.clone()),
                container(widget).padding(iced::Padding::default().bottom(gap)).into(),
            ));
        }
        if bottom > 0.0 {
            elements.push((LocalSlot::Trailing, Space::new().height(bottom).into()));
        }
        crate::keyed::column(elements)
    };

    let local_pad = iced::Padding {
        top: 24.0,
        right: 28.0,
        bottom: LOCAL_BOTTOM_PAD,
        left: 28.0,
    };
    let generation = state.local_view_generation;
    let scroll = crate::wheel_scroll::smooth(scrollable(column![hero, body].spacing(20.0).padding(local_pad))
        .id(iced::widget::Id::new("discovery-local"))
        .direction(thin_vertical_direction())
        .on_scroll(move |viewport| Message::LocalViewport {
            route, generation, rows,
            range: local_visible_range(
                rows, viewport.content_bounds().height, viewport.absolute_offset().y, viewport.bounds().height,
            ),
        })
        .width(FillLen)
        .height(FillLen)
        .style(move |theme, status| deck_scroll_style(theme, status, palette)), smooth_wheel);
    crate::keyed::reset_on(generation, scroll)
}

impl DiscoveryState {
    pub(crate) fn local_rows_in_view(&self, route: u64, height: f32) -> std::ops::Range<usize> {
        let rows = self.local_tracks.len();
        if local_rows_height(rows) <= height {
            return 0..rows;
        }
        let visible = (height.max(0.0) / LOCAL_ROW_STRIDE).ceil() as usize;
        let minimum = visible.saturating_add(LOCAL_OVERSCAN).min(rows);
        if let Some(range) = self.local_viewports.get(&route).filter(|range| !range.is_empty()) {
            // До первого события прокрутки после resize нужен запас для новой высоты окна.
            let count = range.len().max(minimum).min(rows);
            let start = range.start.min(rows - count);
            return start..start + count;
        }
        0..minimum
    }
}

fn local_rows_height(rows: usize) -> f32 {
    rows as f32 * LOCAL_ROW_HEIGHT + rows.saturating_sub(1) as f32 * LOCAL_ROW_GAP
}

fn local_row_spacers(rows: usize, range: &std::ops::Range<usize>) -> (f32, f32) {
    (range.start as f32 * LOCAL_ROW_STRIDE, local_rows_height(rows - range.end))
}

fn local_visible_range(rows: usize, total: f32, top: f32, height: f32) -> std::ops::Range<usize> {
    let body_start = total - LOCAL_BOTTOM_PAD - local_rows_height(rows);
    let first = ((top - body_start).max(0.0) / LOCAL_ROW_STRIDE).floor() as usize;
    let last = ((top + height - body_start).max(0.0) / LOCAL_ROW_STRIDE).ceil() as usize;
    first.saturating_sub(LOCAL_OVERSCAN).min(rows)..last.saturating_add(LOCAL_OVERSCAN).min(rows)
}

#[cfg(test)]
mod local_window_tests {
    use super::*;

    #[test]
    fn virtual_rows_keep_the_same_height_and_positions() {
        for (rows, range) in [(1, 0..1), (12, 0..5), (12, 3..8), (12, 6..12), (1500, 488..502)] {
            let (top, bottom) = local_row_spacers(rows, &range);
            let visible = local_rows_height(range.len())
                + if range.end < rows { LOCAL_ROW_GAP } else { 0.0 };
            assert_eq!(top, range.start as f32 * LOCAL_ROW_STRIDE);
            assert_eq!(top + visible + bottom, local_rows_height(rows));
        }
    }

    #[test]
    fn scroll_range_handles_header_middle_and_end_without_rendering_the_whole_list() {
        let rows = 1500;
        let header = 208.0;
        let total = header + local_rows_height(rows) + LOCAL_BOTTOM_PAD;
        assert_eq!(local_visible_range(rows, total, 0.0, 120.0), 0..3);
        assert_eq!(local_visible_range(rows, total, header + 500.0 * LOCAL_ROW_STRIDE, 208.0), 497..507);
        let bottom = total - 260.0;
        assert_eq!(local_visible_range(rows, total, bottom, 260.0), 1492..1500);
        assert_eq!(local_visible_range(0, header, 0.0, 260.0), 0..0);
    }

    #[test]
    fn local_back_uses_each_routes_range_and_rescan_clamps_it_to_the_new_length() {
        let mut state = DiscoveryState::default();
        state.local_tracks = (0..1500).map(|index| Track::local_path(format!("{index}.wav").into())).collect();
        state.local_viewports.insert(42, 1200..1211);
        state.local_viewports.insert(43, 220..235);
        assert_eq!(state.local_rows_in_view(42, 700.0), 1200..1217);
        assert_eq!(state.local_rows_in_view(42, 1046.0), 1200..1224);
        assert_eq!(state.local_rows_in_view(43, 700.0), 220..237);
        assert_eq!(state.local_rows_in_view(44, 700.0), 0..17);
        state.local_tracks.truncate(32);
        assert_eq!(state.local_rows_in_view(42, 700.0), 15..32);
        assert_eq!(state.local_rows_in_view(42, 2000.0), 0..32);
        state.local_tracks.clear();
        assert_eq!(state.local_rows_in_view(42, 700.0), 0..0);
    }
}

#[allow(clippy::too_many_arguments)]
fn local_track_row<'a>(
    index: usize,
    track: &'a Track,
    active: bool,
    is_playing: bool,
    is_loading: bool,
    palette: DeckPalette,
    anim_phase: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    let cover = artwork(track.id.as_str(), LOCAL_COVER, false, 4.0, palette, pictures);
    let title_color = if active { palette.accent } else { palette.text_main };
    let lead: Element<'a, Message> = if active && is_loading {
        container(anim::spinner(15.0, palette.accent, anim_phase))
            .width(32)
            .align_x(alignment::Horizontal::Center)
            .into()
    } else if active && is_playing {
        container(anim::visualizer_bars(15.0, palette.accent))
            .width(32)
            .align_x(alignment::Horizontal::Center)
            .into()
    } else {
        container(text((index + 1).to_string()).size(12).color(if active { palette.accent } else { palette.text_dim }))
            .width(32)
            .align_x(alignment::Horizontal::Center)
            .into()
    };

    let dur = track.duration.as_deref().unwrap_or("");
    let content = row![
        lead,
        cover,
        column![
            crate::ui::overflow_tip(palette, Element::new(crate::ui::FittedLabel {
                value: track.title.as_str().into(),
                size: 14.0, font: if active { STRONG } else { MEDIUM }, color: Some(title_color),
                width: FillLen, line_height: text::LineHeight::Relative(1.25),
            }), track.title.as_str(), if active { STRONG } else { MEDIUM }, 14.0),
            crate::ui::overflow_tip(palette, Element::new(crate::ui::FittedLabel {
                value: track.artist.as_str().into(),
                size: 12.0, font: Font::DEFAULT, color: Some(palette.text_sub),
                width: FillLen, line_height: text::LineHeight::Relative(1.25),
            }), track.artist.as_str(), Font::DEFAULT, 12.0),
        ]
        .spacing(2)
        .width(FillLen)
        .clip(true),
        container(
            text(dur)
                .size(12)
                .color(if active { palette.accent } else { palette.text_dim })
                .wrapping(text::Wrapping::None),
        )
        .width(Length::Fixed(DURATION_SLOT_W))
        .align_x(alignment::Horizontal::Right),
    ]
    .spacing(12.0)
    .align_y(Alignment::Center)
    .width(FillLen);

    let btn = button(container(content).height(FillLen).center_y(FillLen))
        .width(FillLen)
        .height(LOCAL_ROW_HEIGHT)
        .padding([0, 10])
        .on_press_with(move || Message::PlayLocal(index, track.id.clone()))
        .style(move |_, status| row_style(palette, active, status));

    mouse_area(btn)
        .on_right_press(Message::TrackContextMenu {
            track: track.clone(),
            remove_history_entry: None,
        })
        .into()
}

// --- Shared Widgets & Helpers ---

fn thin_vertical_direction() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new().width(5).scroller_width(5),
    )
}

fn responsive_card_width(viewport_w: f32, gutter: f32, gap: f32, min_tile: f32) -> f32 {
    let inner_w = (viewport_w - ASSUMED_SIDEBAR_W - 2.0 * gutter).max(min_tile * 2.0 + gap);
    let cols = ((inner_w + gap) / (min_tile + gap)).floor().max(2.0);
    ((inner_w - (cols - 1.0) * gap) / cols)
        .floor()
        .clamp(min_tile, 210.0)
}

fn media_card<'a>(
    item: &'a HomeItem,
    card_w: f32,
    palette: DeckPalette,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
    on_open: fn(HomeItem) -> Message,
    on_play: fn(HomeItem) -> Message,
) -> Element<'a, Message> {
    let is_artist = item.item_type.eq_ignore_ascii_case("artist");
    let radius = if is_artist { card_w / 2.0 } else { CARD_RADIUS };
    let art = artist_aware_artwork(
        item.id.as_str(),
        is_artist,
        card_w,
        true,
        radius,
        palette,
        pictures,
    );

    let visual: Element<'a, Message> = if item.is_pinned {
        let pin = container(d_icon(DIcon::Pin, palette.accent, 13.0))
            .width(24)
            .height(24)
            .center(24)
            .style(|_| container::Style {
                background: Some(Color::from_rgba(18.0 / 255.0, 18.0 / 255.0, 18.0 / 255.0, 0.86).into()),
                border: border::rounded(12.0)
                    .width(1.0)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.10)),
                ..Default::default()
            });
        stack![
            art,
            container(pin)
                .width(card_w)
                .height(card_w)
                .padding(6)
                .align_x(alignment::Horizontal::Right)
                .align_y(alignment::Vertical::Top),
        ]
        .width(card_w)
        .height(card_w)
        .into()
    } else {
        art
    };

    let title_max = (card_w / 9.2).floor().max(14.0) as usize;
    let title_text = truncate_ellipsis(&item.title, title_max);
    let sub = truncate_ellipsis(&item_subtitle(item), 46);
    let artists = item.artist_display();
    let subtitle = container(
        text(sub)
            .size(12)
            .line_height(1.35)
            .color(palette.text_sub)
            .wrapping(text::Wrapping::WordOrGlyph)
            .shaping(text::Shaping::Advanced),
    )
    .width(card_w)
    .height(Length::Fixed(34.0))
    .clip(true);
    let subtitle: Element<'_, Message> = if artists.trim().is_empty() {
        subtitle.into()
    } else {
        crate::ui::tip(palette, subtitle, artists)
    };
    let caption = column![
        crate::ui::overflow_tip(
            palette,
            text(title_text)
                .size(15)
                .font(MEDIUM)
                .color(palette.text_main)
                .wrapping(text::Wrapping::None)
                .shaping(text::Shaping::Advanced),
            item.title.as_str(), MEDIUM, 15.0,
        ),
        subtitle,
    ]
    .spacing(2)
    .width(card_w)
    .align_x(if is_artist {
        alignment::Horizontal::Center
    } else {
        alignment::Horizontal::Left
    })
    .clip(true);

    let msg = if matches!(item.item_type.as_str(), "song" | "video") {
        on_play(item.clone())
    } else {
        on_open(item.clone())
    };

    let card = button(column![visual, caption].spacing(6).width(card_w))
        .padding(0)
        .width(card_w)
        .on_press(msg)
        .style(move |_, status| card_button_style(palette, status));

    mouse_area(card)
        .on_right_press(Message::ContextMenuItem(item.clone()))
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
    artwork_from_pic(pic, size, use_cover, radius, palette)
}

fn artwork<'a>(
    id: &str,
    size: f32,
    use_cover: bool,
    radius: f32,
    palette: DeckPalette,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    artwork_from_pic(pictures(id), size, use_cover, radius, palette)
}

fn artwork_alpha<'a>(
    id: &str,
    size: f32,
    use_cover: bool,
    radius: f32,
    alpha: f32,
    palette: DeckPalette,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Element<'a, Message> {
    artwork_from_pic_alpha(pictures(id), size, use_cover, radius, alpha, palette)
}

fn artwork_from_pic<'a>(
    pic: Option<&'a Picture>,
    size: f32,
    use_cover: bool,
    radius: f32,
    palette: DeckPalette,
) -> Element<'a, Message> {
    artwork_from_pic_alpha(pic, size, use_cover, radius, 1.0, palette)
}

fn artwork_from_pic_alpha<'a>(
    pic: Option<&'a Picture>,
    size: f32,
    use_cover: bool,
    radius: f32,
    alpha: f32,
    palette: DeckPalette,
) -> Element<'a, Message> {
    let body: Element<'a, Message> = match pic {
        Some(pic) => {
            let handle = if use_cover { &pic.cover } else { &pic.thumbnail };
            image(handle)
                .width(size)
                .height(size)
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .opacity(alpha)
                .into()
        }
        None => container(d_icon(
            DIcon::Note,
            with_alpha(palette.text_dim, palette.text_dim.a * alpha),
            (size * 0.34).clamp(14.0, 42.0),
        ))
        .width(size)
        .height(size)
        .center(size)
        .into(),
    };
    container(body)
        .width(size)
        .height(size)
        .clip(true)
        .style(move |_| container::Style {
            background: Some(with_alpha(palette.raised, 0.72 * alpha).into()),
            border: border::rounded(radius),
            ..Default::default()
        })
        .into()
}

fn card_grid_skeleton<'a>(
    count: usize,
    card_w: f32,
    h_gap: f32,
    v_gap: f32,
    palette: DeckPalette,
    phase: f32,
) -> Element<'a, Message> {
    let mut grid = Row::new().spacing(h_gap);
    for i in 0..count {
        let ph = phase + i as f32 * 0.045;
        grid = grid.push(
            column![
                anim::shimmer_box(card_w, card_w, CARD_RADIUS, ph, palette),
                column![
                    container(anim::shimmer_box(card_w * 0.78, 13.0, 3.0, ph + 0.03, palette))
                        .height(Length::Fixed(19.0))
                        .center_y(Length::Fixed(19.0)),
                    container(
                        column![
                            anim::shimmer_box(card_w * 0.62, 11.0, 3.0, ph + 0.06, palette),
                            anim::shimmer_box(card_w * 0.42, 11.0, 3.0, ph + 0.09, palette),
                        ]
                        .spacing(4.0),
                    )
                    .width(card_w)
                    .height(Length::Fixed(34.0))
                    .clip(true),
                ]
                .spacing(2.0)
                .width(card_w),
            ]
            .spacing(6.0)
            .width(card_w),
        );
    }
    grid.wrap().vertical_spacing(v_gap).into()
}

fn list_skeleton<'a>(with_album: bool, palette: DeckPalette, phase: f32) -> Element<'a, Message> {
    let mut col = Column::new().spacing(2.0).width(FillLen);
    for i in 0..8 {
        let ph = phase + i as f32 * 0.05;
        let mut r = Row::new()
            .spacing(12.0)
            .align_y(Alignment::Center)
            .width(FillLen)
            .push(
                container(anim::shimmer_box(14.0, 10.0, 2.0, ph, palette))
                    .width(32.0)
                    .align_x(alignment::Horizontal::Center),
            )
            .push(anim::shimmer_box(LOCAL_COVER, LOCAL_COVER, 4.0, ph + 0.02, palette))
            .push(
                column![
                    anim::shimmer_box(Length::Fixed(200.0), 12.0, 3.0, ph + 0.04, palette),
                    anim::shimmer_box(Length::Fixed(128.0), 10.0, 3.0, ph + 0.06, palette),
                ]
                .spacing(5.0)
                .width(FillLen),
            );
        if with_album {
            r = r.push(
                container(anim::shimmer_box(Length::Fixed(104.0), 10.0, 3.0, ph + 0.08, palette))
                    .width(Length::FillPortion(1)),
            );
        }
        r = r.push(
            container(anim::shimmer_box(Length::Fixed(34.0), 10.0, 3.0, ph + 0.10, palette))
                .width(Length::Fixed(DURATION_SLOT_W))
                .align_x(alignment::Horizontal::Right),
        );
        col = col.push(
            container(r)
                .width(FillLen)
                .height(LOCAL_ROW_HEIGHT)
                .padding([0, 10])
                .center_y(LOCAL_ROW_HEIGHT),
        );
    }
    col.into()
}

fn error_panel<'a>(
    error: &'a str,
    retry: Message,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    container(
        column![
            text(error).size(13).color(palette.danger),
            button(text(tr(lang, "action.retry")).size(13).font(MEDIUM))
                .padding([8, 18])
                .on_press(retry)
                .style(move |_, status| primary_button_style(palette, status)),
        ]
        .spacing(12)
        .align_x(Alignment::Center),
    )
    .width(FillLen)
    .padding(40)
    .center_x(FillLen)
    .into()
}

fn empty_panel<'a>(
    label: &'a str,
    retry: Option<Message>,
    palette: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    let mut col = column![
        d_icon(DIcon::Note, palette.text_dim, 30.0),
        text(label).size(14).color(palette.text_sub),
    ]
    .spacing(12)
    .align_x(Alignment::Center);
    if let Some(msg) = retry {
        col = col.push(
            button(text(tr(lang, "action.refresh")).size(12).font(MEDIUM))
                .padding([7, 16])
                .on_press(msg)
                .style(move |_, status| ghost_button_style(palette, status)),
        );
    }
    container(col).width(FillLen).padding(48).center_x(FillLen).into()
}

fn item_subtitle(item: &HomeItem) -> String {
    let kind = item.display_type.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let artists = item.artist_display();
    match (kind, artists.is_empty()) {
        (Some(k), false) => format!("{k} - {artists}"),
        (None, false) => artists,
        (Some(k), true) => {
            if let Some(year) = item.year.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                format!("{k} - {year}")
            } else {
                k.to_owned()
            }
        }
        (None, true) => {
            if let Some(desc) = item.description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                desc.to_owned()
            } else if let Some(year) = item.year.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                year.to_owned()
            } else {
                String::new()
            }
        }
    }
}

fn parse_leading_num(s: Option<&str>) -> u32 {
    s.unwrap_or("")
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

fn format_mmss(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = s.chars().take(keep).collect();
    let trimmed = out.trim_end();
    if !trimmed.is_empty() {
        out.truncate(trimmed.len());
    }
    out.push_str("...");
    out
}

fn loc(lang: Language, en: &'static str, ru: &'static str) -> &'static str {
    match lang {
        Language::En => en,
        Language::Ru => ru,
    }
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

// --- Styles ---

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
        button::Status::Hovered => Some(with_alpha(palette.accent, 0.16)),
        button::Status::Pressed => Some(with_alpha(palette.accent, 0.24)),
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
        border: border::rounded(5.0).width(1.0).color(palette.border),
        ..Default::default()
    }
}

fn danger_outline_style(palette: DeckPalette, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: hovered.then_some(Background::Color(with_alpha(palette.danger, 0.1))),
        text_color: if status == button::Status::Disabled {
            palette.text_dim
        } else {
            palette.danger
        },
        border: border::rounded(4.0)
            .width(1.0)
            .color(with_alpha(palette.danger, if hovered { 0.25 } else { 0.1 })),
        ..Default::default()
    }
}

fn accent_toggle_style(palette: DeckPalette, active: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if active {
            with_alpha(palette.accent, if hovered { 0.20 } else { 0.14 })
        } else if hovered {
            Color::from_rgba(1.0, 1.0, 1.0, 0.08)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.04)
        })),
        text_color: if active { palette.accent } else { palette.text_sub },
        border: border::rounded(5.0).width(1.0).color(if active {
            with_alpha(palette.accent, 0.45)
        } else {
            palette.border_subtle
        }),
        ..Default::default()
    }
}

fn wave_arrow_style(palette: DeckPalette, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(Color::from_rgba(
            1.0,
            1.0,
            1.0,
            if hovered { 0.14 } else { 0.06 },
        ))),
        text_color: palette.text_main,
        border: border::rounded(13.0)
            .width(1.0)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.10)),
        ..Default::default()
    }
}

fn wave_chip_style(accent: Color, selected: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if selected {
            with_alpha(accent, if hovered { 0.24 } else { 0.16 })
        } else if hovered {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.35)
        })),
        text_color: if selected { accent } else { Color::from_rgba(1.0, 1.0, 1.0, 0.85) },
        border: border::rounded(5.0).width(1.0).color(if selected {
            with_alpha(accent, 0.65)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        }),
        ..Default::default()
    }
}

fn deck_tab_style(palette: DeckPalette, selected: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: if selected {
            Some(Background::Color(palette.accent_soft()))
        } else if hovered {
            Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06)))
        } else {
            None
        },
        text_color: if selected { palette.accent } else { palette.text_sub },
        border: border::rounded(5.0),
        ..Default::default()
    }
}

fn source_icon_style(active: bool, status: button::Status) -> button::Style {
    let bg = if active {
        None
    } else {
        match status {
            button::Status::Hovered => Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
            button::Status::Pressed => Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.10))),
            _ => None,
        }
    };
    button::Style {
        background: bg,
        text_color: if active {
            Color::WHITE
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.45)
        },
        border: border::rounded(13.0),
        ..Default::default()
    }
}

fn card_button_style(palette: DeckPalette, status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Some(with_alpha(palette.text_main, 0.06)),
        button::Status::Pressed => Some(with_alpha(palette.text_main, 0.10)),
        _ => None,
    };
    button::Style {
        background: bg.map(Background::Color),
        text_color: palette.text_main,
        border: border::rounded(6.0),
        ..Default::default()
    }
}

fn row_style(palette: DeckPalette, active: bool, status: button::Status) -> button::Style {
    let bg = if active {
        Some(match status {
            button::Status::Hovered => with_alpha(palette.accent, 0.14),
            button::Status::Pressed => with_alpha(palette.accent, 0.18),
            _ => with_alpha(palette.accent, 0.09),
        })
    } else {
        match status {
            button::Status::Hovered => Some(with_alpha(palette.text_main, 0.07)),
            button::Status::Pressed => Some(with_alpha(palette.text_main, 0.11)),
            _ => None,
        }
    };
    button::Style {
        background: bg.map(Background::Color),
        text_color: palette.text_main,
        border: border::rounded(5.0),
        ..Default::default()
    }
}

fn flat_input_style(palette: DeckPalette, _status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: border::rounded(0.0),
        icon: palette.text_sub,
        placeholder: palette.text_dim,
        value: palette.text_main,
        selection: with_alpha(palette.accent, 0.35),
    }
}

fn deck_pick_style(palette: DeckPalette, status: pick_list::Status) -> pick_list::Style {
    let border_color = match status {
        pick_list::Status::Opened { .. } => palette.accent,
        pick_list::Status::Hovered => palette.border,
        pick_list::Status::Active => palette.border_subtle,
    };
    pick_list::Style {
        text_color: palette.text_main,
        placeholder_color: palette.text_dim,
        handle_color: palette.text_sub,
        background: Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.04)),
        border: border::rounded(5.0).width(1.0).color(border_color),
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
        _ => Color::from_rgba(1.0, 1.0, 1.0, 0.12),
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

// --- Vinyl Stage and Icons ---

#[derive(Clone, Copy, PartialEq)]
struct VinylStage(Color);

fn vinyl_stage(accent: Color, size: f32) -> Element<'static, Message> {
    canvas::Canvas::new(VinylStage(accent)).width(size).height(size).into()
}

impl canvas::Program<Message> for VinylStage {
    type State = Cache;

    fn draw(
        &self,
        cache: &Self::State,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        vec![cache.draw(renderer, bounds.size(), |f| {
            let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
            let radius = bounds.width.min(bounds.height) / 2.0 - 2.0;
            f.fill(&Path::circle(center, radius), Color::from_rgb8(0x14, 0x15, 0x15));
            for i in 0..18 {
                let r = radius * (0.38 + i as f32 * 0.032);
                let tone = if i % 3 == 0 { 0x3b } else { 0x2a };
                f.stroke(
                    &Path::circle(center, r),
                    Stroke::default()
                        .with_width(0.8)
                        .with_color(Color::from_rgb8(tone, tone, tone)),
                );
            }
            f.fill(&Path::circle(center, radius * 0.34), with_alpha(self.0, 0.88));
            f.fill(&Path::circle(center, radius * 0.06), Color::from_rgb8(0x14, 0x14, 0x14));
        })]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DIcon {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
    HeartFilled,
    HeartCrack,
    Volume,
    Muted,
    Queue,
    Mic,
    Download,
    Pin,
    Note,
    Disc,
    Folder,
    Plus,
    Cross,
    Refresh,
    Trash,
    Clock,
    ChevronLeft,
    ChevronRight,
    Search,
    PieChart,
    Calendar,
    Sparkles,
    AudioLines,
    ListMusic,
    Users,
    YouTube,
    Yandex,
    SoundCloud,
    CloudOutline,
}

#[derive(Clone, Copy, PartialEq)]
struct DGlyph(DIcon, Color);

fn d_icon(kind: DIcon, color: Color, size: f32) -> Element<'static, Message> {
    canvas::Canvas::new(DGlyph(kind, color)).width(size).height(size).into()
}

fn rounded_stroke(color: Color, width: f32) -> Stroke<'static> {
    Stroke::default()
        .with_width(width)
        .with_color(color)
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round)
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

impl canvas::Program<Message> for DGlyph {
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
            let stroke = rounded_stroke(c, 1.85);
            match self.0 {
                DIcon::Play => {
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
                DIcon::Pause => {
                    f.fill(&Path::rounded_rectangle(Point::new(5.0, 3.0), Size::new(5.0, 18.0), 1.6.into()), c);
                    f.fill(&Path::rounded_rectangle(Point::new(14.0, 3.0), Size::new(5.0, 18.0), 1.6.into()), c);
                }
                DIcon::Prev => {
                    f.fill(&Path::rounded_rectangle(Point::new(3.5, 3.5), Size::new(2.8, 17.0), 1.2.into()), c);
                    let tri = Path::new(|b| {
                        b.move_to(Point::new(20.5, 5.2));
                        b.quadratic_curve_to(Point::new(20.5, 3.6), Point::new(19.1, 4.5));
                        b.line_to(Point::new(9.2, 10.9));
                        b.quadratic_curve_to(Point::new(7.8, 12.0), Point::new(9.2, 13.1));
                        b.line_to(Point::new(19.1, 19.5));
                        b.quadratic_curve_to(Point::new(20.5, 20.4), Point::new(20.5, 18.8));
                        b.close();
                    });
                    f.fill(&tri, c);
                }
                DIcon::Next => {
                    f.fill(&Path::rounded_rectangle(Point::new(17.7, 3.5), Size::new(2.8, 17.0), 1.2.into()), c);
                    let tri = Path::new(|b| {
                        b.move_to(Point::new(3.5, 5.2));
                        b.quadratic_curve_to(Point::new(3.5, 3.6), Point::new(4.9, 4.5));
                        b.line_to(Point::new(14.8, 10.9));
                        b.quadratic_curve_to(Point::new(16.2, 12.0), Point::new(14.8, 13.1));
                        b.line_to(Point::new(4.9, 19.5));
                        b.quadratic_curve_to(Point::new(3.5, 20.4), Point::new(3.5, 18.8));
                        b.close();
                    });
                    f.fill(&tri, c);
                }
                DIcon::Shuffle => {
                    let s1 = Path::new(|b| {
                        b.move_to(Point::new(3.0, 17.5));
                        b.bezier_curve_to(Point::new(9.0, 17.5), Point::new(13.0, 6.5), Point::new(20.0, 6.5));
                    });
                    let s2 = Path::new(|b| {
                        b.move_to(Point::new(3.0, 6.5));
                        b.bezier_curve_to(Point::new(9.0, 6.5), Point::new(13.0, 17.5), Point::new(20.0, 17.5));
                    });
                    f.stroke(&s1, stroke);
                    f.stroke(&s2, stroke);
                    f.stroke(&Path::line(Point::new(17.5, 3.8), Point::new(20.5, 6.5)), stroke);
                    f.stroke(&Path::line(Point::new(20.5, 6.5), Point::new(17.5, 9.2)), stroke);
                    f.stroke(&Path::line(Point::new(17.5, 14.8), Point::new(20.5, 17.5)), stroke);
                    f.stroke(&Path::line(Point::new(20.5, 17.5), Point::new(17.5, 20.2)), stroke);
                }
                DIcon::Repeat | DIcon::RepeatOne => {
                    let top = Path::new(|b| {
                        b.move_to(Point::new(3.0, 11.0));
                        b.line_to(Point::new(3.0, 9.0));
                        b.quadratic_curve_to(Point::new(3.0, 6.0), Point::new(6.0, 6.0));
                        b.line_to(Point::new(20.5, 6.0));
                    });
                    let bot = Path::new(|b| {
                        b.move_to(Point::new(21.0, 13.0));
                        b.line_to(Point::new(21.0, 15.0));
                        b.quadratic_curve_to(Point::new(21.0, 18.0), Point::new(18.0, 18.0));
                        b.line_to(Point::new(3.5, 18.0));
                    });
                    f.stroke(&top, stroke);
                    f.stroke(&bot, stroke);
                    f.stroke(&Path::line(Point::new(17.5, 3.0), Point::new(20.5, 6.0)), stroke);
                    f.stroke(&Path::line(Point::new(20.5, 6.0), Point::new(17.5, 9.0)), stroke);
                    f.stroke(&Path::line(Point::new(6.5, 15.0), Point::new(3.5, 18.0)), stroke);
                    f.stroke(&Path::line(Point::new(3.5, 18.0), Point::new(6.5, 21.0)), stroke);
                    if self.0 == DIcon::RepeatOne {
                        f.stroke(&Path::line(Point::new(12.0, 9.5), Point::new(12.0, 14.5)), rounded_stroke(c, 1.8));
                    }
                }
                DIcon::Heart => f.stroke(&heart_path(), stroke),
                DIcon::HeartFilled => {
                    let hp = heart_path();
                    f.fill(&hp, c);
                }
                DIcon::HeartCrack => {
                    f.stroke(&heart_path(), stroke);
                    f.stroke(&Path::line(Point::new(12.0, 5.2), Point::new(10.3, 10.2)), stroke);
                    f.stroke(&Path::line(Point::new(10.3, 10.2), Point::new(13.4, 12.2)), stroke);
                    f.stroke(&Path::line(Point::new(13.4, 12.2), Point::new(11.5, 16.8)), stroke);
                }
                DIcon::Volume | DIcon::Muted => {
                    let sp = Path::new(|b| {
                        b.move_to(Point::new(3.0, 9.5));
                        b.line_to(Point::new(7.0, 9.5));
                        b.line_to(Point::new(12.0, 5.5));
                        b.line_to(Point::new(12.0, 18.5));
                        b.line_to(Point::new(7.0, 14.5));
                        b.line_to(Point::new(3.0, 14.5));
                        b.close();
                    });
                    f.stroke(&sp, stroke);
                    if self.0 == DIcon::Muted {
                        f.stroke(&Path::line(Point::new(16.0, 9.5), Point::new(21.0, 14.5)), stroke);
                        f.stroke(&Path::line(Point::new(21.0, 9.5), Point::new(16.0, 14.5)), stroke);
                    } else {
                        let w1 = Path::new(|b| b.arc(Arc { center: Point::new(12.0, 12.0), radius: 4.5, start_angle: Radians(-0.7), end_angle: Radians(0.7) }));
                        let w2 = Path::new(|b| b.arc(Arc { center: Point::new(12.0, 12.0), radius: 8.2, start_angle: Radians(-0.7), end_angle: Radians(0.7) }));
                        f.stroke(&w1, stroke);
                        f.stroke(&w2, stroke);
                    }
                }
                DIcon::Queue | DIcon::ListMusic => {
                    f.stroke(&Path::line(Point::new(3.5, 6.5), Point::new(20.5, 6.5)), stroke);
                    f.stroke(&Path::line(Point::new(3.5, 12.0), Point::new(14.5, 12.0)), stroke);
                    f.stroke(&Path::line(Point::new(3.5, 17.5), Point::new(11.5, 17.5)), stroke);
                    f.stroke(&Path::line(Point::new(18.0, 18.0), Point::new(18.0, 11.0)), stroke);
                    f.stroke(&Path::line(Point::new(18.0, 11.0), Point::new(21.5, 10.0)), stroke);
                    f.fill(&Path::circle(Point::new(16.2, 18.0), 2.2), c);
                }
                DIcon::Mic => {
                    f.stroke(&Path::rounded_rectangle(Point::new(9.0, 2.5), Size::new(6.0, 11.5), 3.0.into()), stroke);
                    let cradle = Path::new(|b| {
                        b.arc(Arc { center: Point::new(12.0, 11.5), radius: 6.5, start_angle: Radians(0.0), end_angle: Radians(std::f32::consts::PI) });
                    });
                    f.stroke(&cradle, stroke);
                    f.stroke(&Path::line(Point::new(12.0, 18.0), Point::new(12.0, 21.5)), stroke);
                }
                DIcon::Download => {
                    f.stroke(&Path::line(Point::new(12.0, 3.0), Point::new(12.0, 14.5)), stroke);
                    f.stroke(&Path::line(Point::new(7.5, 10.0), Point::new(12.0, 14.5)), stroke);
                    f.stroke(&Path::line(Point::new(12.0, 14.5), Point::new(16.5, 10.0)), stroke);
                    f.stroke(&Path::rounded_rectangle(Point::new(3.5, 15.5), Size::new(17.0, 5.5), 1.8.into()), stroke);
                }
                DIcon::Pin => {
                    // Точный заполненный силуэт Lucide Pin (соответствует MediaCard.tsx).
                    let pin = Path::new(|b| {
                        b.move_to(Point::new(8.0, 2.0));
                        b.line_to(Point::new(16.0, 2.0));
                        b.bezier_curve_to(Point::new(17.1, 2.0), Point::new(18.0, 2.9), Point::new(18.0, 4.0));
                        b.bezier_curve_to(Point::new(18.0, 5.1), Point::new(17.1, 6.0), Point::new(16.0, 6.0));
                        b.quadratic_curve_to(Point::new(15.0, 6.0), Point::new(15.0, 7.0));
                        b.line_to(Point::new(15.0, 10.76));
                        b.bezier_curve_to(Point::new(15.0, 11.5), Point::new(15.44, 12.19), Point::new(16.11, 12.55));
                        b.line_to(Point::new(17.89, 13.45));
                        b.bezier_curve_to(Point::new(18.56, 13.81), Point::new(19.0, 14.5), Point::new(19.0, 15.24));
                        b.line_to(Point::new(19.0, 16.0));
                        b.quadratic_curve_to(Point::new(19.0, 17.0), Point::new(18.0, 17.0));
                        b.line_to(Point::new(6.0, 17.0));
                        b.quadratic_curve_to(Point::new(5.0, 17.0), Point::new(5.0, 16.0));
                        b.line_to(Point::new(5.0, 15.24));
                        b.bezier_curve_to(Point::new(5.0, 14.5), Point::new(5.44, 13.81), Point::new(6.11, 13.45));
                        b.line_to(Point::new(7.89, 12.55));
                        b.bezier_curve_to(Point::new(8.56, 12.19), Point::new(9.0, 11.5), Point::new(9.0, 10.76));
                        b.line_to(Point::new(9.0, 7.0));
                        b.quadratic_curve_to(Point::new(9.0, 6.0), Point::new(8.0, 6.0));
                        b.bezier_curve_to(Point::new(6.9, 6.0), Point::new(6.0, 5.1), Point::new(6.0, 4.0));
                        b.bezier_curve_to(Point::new(6.0, 2.9), Point::new(6.9, 2.0), Point::new(8.0, 2.0));
                        b.close();
                    });
                    f.fill(&pin, c);
                    f.stroke(&Path::line(Point::new(12.0, 17.0), Point::new(12.0, 22.0)), rounded_stroke(c, 2.0));
                }
                DIcon::Note => {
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
                DIcon::Disc => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 9.0), stroke);
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 3.0), stroke);
                }
                DIcon::Folder => {
                    let folder = Path::new(|b| {
                        b.move_to(Point::new(3.0, 6.5));
                        b.quadratic_curve_to(Point::new(3.0, 5.0), Point::new(4.5, 5.0));
                        b.line_to(Point::new(9.5, 5.0));
                        b.line_to(Point::new(11.5, 7.5));
                        b.line_to(Point::new(19.5, 7.5));
                        b.quadratic_curve_to(Point::new(21.0, 7.5), Point::new(21.0, 9.0));
                        b.line_to(Point::new(21.0, 18.0));
                        b.quadratic_curve_to(Point::new(21.0, 19.5), Point::new(19.5, 19.5));
                        b.line_to(Point::new(4.5, 19.5));
                        b.quadratic_curve_to(Point::new(3.0, 19.5), Point::new(3.0, 18.0));
                        b.close();
                    });
                    f.stroke(&folder, stroke);
                }
                DIcon::Plus => {
                    f.stroke(&Path::line(Point::new(5.0, 12.0), Point::new(19.0, 12.0)), stroke);
                    f.stroke(&Path::line(Point::new(12.0, 5.0), Point::new(12.0, 19.0)), stroke);
                }
                DIcon::Cross => {
                    f.stroke(&Path::line(Point::new(6.5, 6.5), Point::new(17.5, 17.5)), stroke);
                    f.stroke(&Path::line(Point::new(17.5, 6.5), Point::new(6.5, 17.5)), stroke);
                }
                DIcon::Refresh => {
                    let top = Path::new(|b| b.arc(Arc { center: Point::new(12.0, 12.0), radius: 8.5, start_angle: Radians(-std::f32::consts::PI * 0.85), end_angle: Radians(-std::f32::consts::PI * 0.15) }));
                    let bot = Path::new(|b| b.arc(Arc { center: Point::new(12.0, 12.0), radius: 8.5, start_angle: Radians(std::f32::consts::PI * 0.15), end_angle: Radians(std::f32::consts::PI * 0.85) }));
                    f.stroke(&top, stroke);
                    f.stroke(&bot, stroke);
                }
                DIcon::Trash => {
                    f.stroke(&Path::line(Point::new(3.0, 6.0), Point::new(21.0, 6.0)), stroke);
                    let bin = Path::new(|b| {
                        b.move_to(Point::new(5.0, 6.0));
                        b.line_to(Point::new(5.0, 20.0));
                        b.quadratic_curve_to(Point::new(5.0, 22.0), Point::new(7.0, 22.0));
                        b.line_to(Point::new(17.0, 22.0));
                        b.quadratic_curve_to(Point::new(19.0, 22.0), Point::new(19.0, 20.0));
                        b.line_to(Point::new(19.0, 6.0));
                        b.move_to(Point::new(9.0, 6.0));
                        b.line_to(Point::new(9.0, 4.0));
                        b.quadratic_curve_to(Point::new(9.0, 2.0), Point::new(11.0, 2.0));
                        b.line_to(Point::new(13.0, 2.0));
                        b.quadratic_curve_to(Point::new(15.0, 2.0), Point::new(15.0, 4.0));
                        b.line_to(Point::new(15.0, 6.0));
                    });
                    f.stroke(&bin, stroke);
                    for x in [10.0, 14.0] {
                        f.stroke(&Path::line(Point::new(x, 11.0), Point::new(x, 17.0)), stroke);
                    }
                }
                DIcon::Clock => {
                    f.stroke(&Path::circle(Point::new(12.0, 12.0), 10.0), stroke);
                    let hands = Path::new(|b| {
                        b.move_to(Point::new(12.0, 6.0));
                        b.line_to(Point::new(12.0, 12.0));
                        b.line_to(Point::new(16.0, 14.0));
                    });
                    f.stroke(&hands, stroke);
                }
                DIcon::ChevronLeft => {
                    let p = Path::new(|b| {
                        b.move_to(Point::new(15.0, 5.5));
                        b.line_to(Point::new(8.5, 12.0));
                        b.line_to(Point::new(15.0, 18.5));
                    });
                    f.stroke(&p, rounded_stroke(c, 2.0));
                }
                DIcon::ChevronRight => {
                    let p = Path::new(|b| {
                        b.move_to(Point::new(9.0, 5.5));
                        b.line_to(Point::new(15.5, 12.0));
                        b.line_to(Point::new(9.0, 18.5));
                    });
                    f.stroke(&p, rounded_stroke(c, 2.0));
                }
                DIcon::Search => {
                    f.stroke(&Path::circle(Point::new(11.0, 11.0), 8.0), stroke);
                    f.stroke(&Path::line(Point::new(16.65, 16.65), Point::new(21.0, 21.0)), stroke);
                }
                DIcon::PieChart => {
                    let slice = Path::new(|b| {
                        b.arc(Arc { center: Point::new(13.0, 11.0), radius: 9.0,
                            start_angle: Radians(-std::f32::consts::FRAC_PI_2), end_angle: Radians(0.0) });
                        b.line_to(Point::new(13.0, 11.0));
                        b.close();
                    });
                    let rest = Path::new(|b| {
                        b.arc(Arc { center: Point::new(11.0, 13.0), radius: 9.0,
                            start_angle: Radians(0.0), end_angle: Radians(std::f32::consts::PI * 1.5) });
                        b.line_to(Point::new(11.0, 13.0));
                        b.close();
                    });
                    f.stroke(&slice, stroke);
                    f.stroke(&rest, stroke);
                }
                DIcon::Calendar => {
                    f.stroke(&Path::rounded_rectangle(Point::new(3.0, 4.0), Size::new(18.0, 18.0), 2.0.into()), stroke);
                    f.stroke(&Path::line(Point::new(3.0, 10.0), Point::new(21.0, 10.0)), stroke);
                    for x in [8.0, 16.0] {
                        f.stroke(&Path::line(Point::new(x, 2.0), Point::new(x, 6.0)), stroke);
                    }
                }
                DIcon::Sparkles => {
                    let main_star = Path::new(|b| {
                        b.move_to(Point::new(11.0, 2.5));
                        b.quadratic_curve_to(Point::new(11.5, 10.0), Point::new(19.0, 10.5));
                        b.quadratic_curve_to(Point::new(11.5, 11.0), Point::new(11.0, 18.5));
                        b.quadratic_curve_to(Point::new(10.5, 11.0), Point::new(3.0, 10.5));
                        b.quadratic_curve_to(Point::new(10.5, 10.0), Point::new(11.0, 2.5));
                        b.close();
                    });
                    f.stroke(&main_star, stroke);
                    f.stroke(&Path::line(Point::new(19.0, 15.0), Point::new(19.0, 21.0)), stroke);
                    f.stroke(&Path::line(Point::new(16.0, 18.0), Point::new(22.0, 18.0)), stroke);
                }
                DIcon::AudioLines => {
                    for (x, y0, y1) in [(3.5, 10.0, 14.0), (7.8, 6.5, 17.5), (12.0, 3.5, 20.5), (16.2, 7.5, 16.5), (20.5, 10.0, 14.0)] {
                        f.stroke(&Path::line(Point::new(x, y0), Point::new(x, y1)), stroke);
                    }
                }
                DIcon::Users => {
                    f.stroke(&Path::circle(Point::new(9.5, 8.5), 3.4), stroke);
                    let arc1 = Path::new(|b| {
                        b.move_to(Point::new(3.5, 19.5));
                        b.quadratic_curve_to(Point::new(3.5, 14.5), Point::new(9.5, 14.5));
                        b.quadratic_curve_to(Point::new(15.5, 14.5), Point::new(15.5, 19.5));
                    });
                    f.stroke(&arc1, stroke);
                    f.stroke(&Path::circle(Point::new(16.5, 9.0), 2.5), stroke);
                    let arc2 = Path::new(|b| {
                        b.move_to(Point::new(17.0, 14.5));
                        b.quadratic_curve_to(Point::new(21.0, 14.8), Point::new(21.0, 19.0));
                    });
                    f.stroke(&arc2, stroke);
                }
                DIcon::YouTube => {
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
                DIcon::Yandex => {
                    let bg = Color::from_rgba(0x14 as f32 / 255.0, 0x10 as f32 / 255.0, 0x0c as f32 / 255.0, c.a);
                    let fg = Color::from_rgba(1.0, 0xee as f32 / 255.0, 0.0, c.a);
                    f.fill(&Path::rounded_rectangle(Point::new(1.5, 1.5), Size::new(21.0, 21.0), 6.0.into()), bg);
                    let center = Point::new(12.0, 12.0);
                    let star = Path::new(|b| {
                        for i in 0..18 {
                            let angle = -std::f32::consts::FRAC_PI_2 + (i as f32 * std::f32::consts::PI / 9.0);
                            let radius = if i % 2 == 0 { if i % 4 == 0 { 8.6 } else { 7.2 } } else { 2.4 };
                            let pt = Point::new(center.x + angle.cos() * radius, center.y + angle.sin() * radius);
                            if i == 0 { b.move_to(pt); } else { b.line_to(pt); }
                        }
                        b.close();
                    });
                    f.fill(&star, fg);
                }
                DIcon::SoundCloud => {
                    for (x, y, h) in [(1.8, 13.0, 4.2), (3.9, 11.6, 5.6), (6.0, 10.0, 7.2), (8.1, 10.4, 6.8)] {
                        f.fill(&Path::rounded_rectangle(Point::new(x, y), Size::new(1.35, h), 0.65.into()), c);
                    }
                    let cloud = Path::new(|b| {
                        b.move_to(Point::new(10.6, 17.2));
                        b.line_to(Point::new(19.6, 17.2));
                        b.bezier_curve_to(Point::new(21.6, 17.2), Point::new(22.6, 15.7), Point::new(22.6, 14.0));
                        b.bezier_curve_to(Point::new(22.6, 12.1), Point::new(21.1, 10.8), Point::new(19.3, 10.8));
                        b.bezier_curve_to(Point::new(18.8, 7.5), Point::new(15.6, 5.6), Point::new(12.5, 6.8));
                        b.bezier_curve_to(Point::new(11.4, 7.2), Point::new(10.6, 8.2), Point::new(10.6, 9.5));
                        b.close();
                    });
                    f.fill(&cloud, c);
                }
                DIcon::CloudOutline => {
                    let cloud = Path::new(|b| {
                        b.move_to(Point::new(8.0, 19.0));
                        b.bezier_curve_to(Point::new(4.4, 19.0), Point::new(2.0, 16.0), Point::new(2.0, 12.0));
                        b.bezier_curve_to(Point::new(2.0, 3.8), Point::new(13.5, 2.0), Point::new(16.0, 10.0));
                        b.line_to(Point::new(17.5, 10.0));
                        b.bezier_curve_to(Point::new(23.5, 10.0), Point::new(23.5, 19.0), Point::new(17.5, 19.0));
                        b.close();
                    });
                    f.stroke(&cloud, rounded_stroke(c, 2.6));
                }
            }
        })]
    }
}

#[cfg(test)]
#[test]
fn cold_history_keeps_filters_and_rebuilds_on_return() {
    let mut state = DiscoveryState::default();
    state.history_search = "demo".into();
    state.history_liked_only = true;
    state.ensure_history(|| Vec::with_capacity(4000));
    let before = state.history_data_revision;
    state.release_history_projection();
    assert_eq!(state.history.capacity(), 0);
    assert!(!state.history_materialized);
    assert!(state.history_liked_only);
    assert_eq!(state.history_search, "demo");
    state.ensure_history(Vec::new);
    assert_ne!(before, state.history_data_revision);
}

#[cfg(test)]
#[test]
fn history_projection_is_built_once_even_when_empty() {
    let mut state = DiscoveryState::default();
    state.update_materialized_history(|| panic!("unused History must stay unloaded"));
    assert!(!state.history_materialized);
    state.ensure_history(Vec::new);
    let first_revision = state.history_data_revision;
    assert!(state.history_materialized);
    state.ensure_history(|| panic!("Back must reuse the projection"));
    assert_eq!(state.history_data_revision, first_revision);
    state.update_materialized_history(Vec::new);
    assert!(state.history_materialized);
    assert_ne!(state.history_data_revision, first_revision);
}


#[cfg(test)]
#[test]
fn history_rating_tracks_hydration_changes_and_failed_updates() {
    let mut likes = LikedIndex::default();
    let id = "history-test";
    assert_eq!(history_rating(id, &likes), LikeStatus::Indifferent);

    likes.hydrate_ids([id]);
    assert_eq!(history_rating(id, &likes), LikeStatus::Like);

    let seq = likes.begin_rating(id, LikeStatus::Indifferent).unwrap();
    assert_eq!(history_rating(id, &likes), LikeStatus::Indifferent);
    assert!(likes.finish_rating(id, seq, false));
    assert_eq!(history_rating(id, &likes), LikeStatus::Like);

    let seq = likes.begin_rating(id, LikeStatus::Dislike).unwrap();
    assert!(likes.finish_rating(id, seq, true));
    assert_eq!(history_rating(id, &likes), LikeStatus::Dislike);
}

#[test]
fn history_rating_controls_respect_hover_provider_pending_and_stale_state() {
    let controls = HistoryRatingControls {
        rating: LikeStatus::Indifferent, pending: None, provider_epoch: Some(4), like: true, dislike: true,
    };
    assert!(!controls.visible(LikeStatus::Like, false));
    assert!(controls.visible(LikeStatus::Like, true));
    assert!(controls.visible(LikeStatus::Dislike, true));
    assert_eq!(controls.toggle(LikeStatus::Dislike, LikeStatus::Indifferent, Some(4)), Some(LikeStatus::Dislike));
    assert_eq!(controls.toggle(LikeStatus::Like, LikeStatus::Indifferent, Some(3)), None);

    let like_only = HistoryRatingControls { rating: LikeStatus::Like, dislike: false, ..controls };
    assert!(like_only.visible(LikeStatus::Like, false));
    assert!(!like_only.visible(LikeStatus::Dislike, true));
    assert_eq!(like_only.toggle(LikeStatus::Like, LikeStatus::Like, Some(4)), Some(LikeStatus::Indifferent));
    assert_eq!(like_only.toggle(LikeStatus::Like, LikeStatus::Indifferent, Some(4)), None);
    assert_eq!(like_only.toggle(LikeStatus::Dislike, LikeStatus::Like, Some(4)), None);

    let pending = HistoryRatingControls { pending: Some(LikeStatus::Like), ..controls };
    assert!(pending.visible(LikeStatus::Like, false));
    assert_eq!(pending.toggle(LikeStatus::Dislike, LikeStatus::Indifferent, Some(4)), None);

    let offline = HistoryRatingControls { provider_epoch: None, ..controls };
    assert!(!offline.visible(LikeStatus::Like, true));
    assert_eq!(offline.toggle(LikeStatus::Like, LikeStatus::Indifferent, None), None);
}

#[test]
fn history_hover_ignores_previous_route_filter_and_row() {
    let mut state = DiscoveryState::default();
    let row = HistoryRowAction { route: 0, filters: 0, key: crate::history_store::HistoryKey::new() };
    let other = HistoryRowAction { key: crate::history_store::HistoryKey::new(), ..row };
    state.history_route = 7;
    state.set_history_hover(row, true);
    assert_eq!(state.history_hover, None);
    let row = HistoryRowAction { route: 7, ..row };
    let other = HistoryRowAction { route: 7, ..other };
    state.set_history_hover(row, true);
    state.set_history_hover(other, false);
    assert_eq!(state.history_hover, Some(row));
    state.history_filter_revision = 8;
    state.set_history_hover(other, true);
    assert_eq!(state.history_hover, Some(row));
    state.release_history_projection();
    assert_eq!(state.history_hover, None);
}
