use super::*;
use iced::widget::column;
use std::collections::{HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, TAU};

const COLORS: [(u8, u8, u8); 8] = [
    (96, 165, 250), (16, 185, 129), (249, 115, 22), (236, 72, 153),
    (14, 165, 233), (168, 85, 247), (34, 197, 94), (245, 158, 11),
];
const OUTER: f32 = 138.0;
const INNER: f32 = 92.0;
const ROTATION: f32 = -FRAC_PI_2 - std::f32::consts::FRAC_PI_3;
const GAP: f32 = 3.0 * TAU / 360.0;
const MIN_SWEEP: f32 = 0.5 * TAU / 360.0;
const DAY_MS: u64 = 86_400_000;
const PORTRAIT_CACHE_LIMIT: usize = 128;
const PORTRAIT_REQUEST_LIMIT: usize = 4;

#[derive(Clone, Debug, Default)]
pub(crate) struct ChartPortraits {
    pending: HashSet<String>,
    resolved: VecDeque<(String, Option<String>)>,
}

impl ChartPortraits {
    pub(crate) fn start(&mut self, ids: &[String]) -> Vec<String> {
        let mut requests = Vec::new();
        for id in ids {
            if let Some(position) = self.resolved.iter().position(|(key, _)| key == id) {
                if let Some(entry) = self.resolved.remove(position) {
                    self.resolved.push_front(entry);
                }
            } else if self.pending.len() < PORTRAIT_REQUEST_LIMIT && self.pending.insert(id.clone()) {
                requests.push(id.clone());
            }
        }
        requests
    }

    pub(crate) fn finish(&mut self, id: String, url: Option<String>) {
        if self.pending.remove(&id) {
            self.resolved.push_front((id, url));
            self.resolved.truncate(PORTRAIT_CACHE_LIMIT);
        }
    }

    pub(crate) fn reopen(&mut self) {
        self.resolved.retain(|(_, url)| url.is_some());
    }

    pub(crate) fn url(&self, id: &str) -> Option<&str> {
        self.resolved.iter().find(|(key, _)| key == id)?.1.as_deref()
    }
}

#[derive(Debug)]
struct ChartItem {
    identity: usize,
    group: Option<(Option<String>, String)>,
    title: String,
    subtitle: String,
    seconds: u64,
    track_index: Option<usize>,
    cover_index: Option<usize>,
}

impl ChartItem {
    fn track<'a>(&self, entries: &'a [HistoryEntry]) -> Option<&'a EntityTrack> {
        Some(&entries.get(self.track_index?)?.track)
    }

    fn cover<'a>(&self, entries: &'a [HistoryEntry]) -> Option<&'a Track> {
        Some(&entries.get(self.cover_index?)?.track.track)
    }

    fn action(&self, entries: &[HistoryEntry], metric: HistoryChartMetric) -> Option<Message> {
        let track = self.track(entries)?;
        match metric {
            HistoryChartMetric::Artists => first(&track.artist_ids)
                .map(|id| Message::OpenArtist { id: id.to_owned() }),
            HistoryChartMetric::Tracks => Some(Message::PlayHistory(track.track.clone())),
            HistoryChartMetric::Albums => Some(track.album_id.as_deref()
                .filter(|id| !id.trim().is_empty())
                .map_or_else(
                    || Message::PlayHistory(track.track.clone()),
                    |id| Message::OpenHistoryChartAlbum(id.to_owned()),
                )),
        }
    }
}

fn first(values: &[Option<String>]) -> Option<&str> {
    values.first()?.as_deref().filter(|value| !value.trim().is_empty())
}

fn album(track: &EntityTrack) -> Option<&str> {
    track.album.as_deref().or(track.track.album.as_deref())
        .filter(|name| !name.trim().is_empty() && !matches!(*name, "Unknown album" | "Unknown"))
}

fn period_width(period: HistoryChartPeriod) -> Option<u64> {
    Some(match period {
        HistoryChartPeriod::Week => 7 * DAY_MS,
        HistoryChartPeriod::Month => 30 * DAY_MS,
        HistoryChartPeriod::Season => 90 * DAY_MS,
        HistoryChartPeriod::Year => 365 * DAY_MS,
        HistoryChartPeriod::All => return None,
    })
}

#[derive(Debug)]
struct ChartSummary {
    items: Box<[ChartItem]>,
    total: u64,
    plays: usize,
    built_at: u64,
    expires_at: Option<u64>,
}

#[derive(Clone, Debug)]
pub(super) struct ChartCache {
    key: (u64, u64, HistoryChartPeriod, HistoryChartMetric, Language),
    summary: Shared<ChartSummary>,
    next_identity: usize,
}

fn chart_summary(state: &DiscoveryState, now: u64, lang: Language) -> Shared<ChartSummary> {
    let period = state.history_chart_period;
    let metric = state.history_chart_metric;
    let key = (state.history_data_revision, state.history_listening_revision, period, metric, lang);
    let mut cache = state.history_chart_cache.borrow_mut();
    if let Some(cached) = cache.as_ref().filter(|cached| {
        cached.key == key && now >= cached.summary.built_at
            && cached.summary.expires_at.is_none_or(|expires_at| now < expires_at)
    }) {
        return Shared::clone(&cached.summary);
    }
    let mut summary = aggregate(&state.history, period, metric, now, lang);
    let mut next_identity = cache.as_ref().map_or(0, |previous| previous.next_identity);
    let previous = cache.as_ref().filter(|previous| (previous.key.2, previous.key.3) == (period, metric));
    for item in &mut summary.items {
        item.identity = previous.and_then(|previous| {
            previous.summary.items.iter().find(|old| old.group == item.group).map(|old| old.identity)
        }).unwrap_or_else(|| {
            next_identity = next_identity.checked_add(1).expect("chart identity space exhausted");
            next_identity
        });
    }
    let summary = Shared::new(summary);
    *cache = Some(ChartCache { key, summary: Shared::clone(&summary), next_identity });
    summary
}

fn aggregate(
    entries: &[HistoryEntry],
    period: HistoryChartPeriod,
    metric: HistoryChartMetric,
    now: u64,
    lang: Language,
) -> ChartSummary {
    let width = period_width(period);
    let cutoff = width.map_or(0, |width| now.saturating_sub(width));
    let mut groups = Vec::<ChartItem>::new();
    let mut expires_at: Option<u64> = None;
    let mut indices = HashMap::new();
    let mut plays = 0;
    for (entry_index, entry) in entries.iter().enumerate().filter(|(_, entry)| entry.played_at_ms >= cutoff) {
        let track = &entry.track;
        let artist = first(&track.artists).unwrap_or_else(|| {
            let artist = track.track.artist.trim();
            if artist.is_empty() { tr(lang, "player.unknown_artist") } else { artist }
        });
        let album = album(track);
        let (key, title, subtitle) = match metric {
            HistoryChartMetric::Artists => {
                let key = first(&track.artist_ids).map_or_else(
                    || (None, artist.to_owned()), |id| (Some(id), String::new()),
                );
                (key, artist, album.unwrap_or_default())
            }
            HistoryChartMetric::Tracks => ((Some(track.track.id.as_str()), String::new()),
                track.track.title.as_str(), track.track.artist.as_str()),
            HistoryChartMetric::Albums => {
                let Some(album) = album else { continue };
                let key = track.album_id.as_deref().filter(|id| !id.trim().is_empty()).map_or_else(
                    || (None, format!("{album}\0{artist}")), |id| (Some(id), String::new()),
                );
                (key, album, track.track.artist.as_str())
            }
        };
        plays += 1;
        if let Some(expiry) = width.and_then(|width| entry.played_at_ms.checked_add(width)?.checked_add(1)) {
            expires_at = Some(expires_at.map_or(expiry, |previous| previous.min(expiry)));
        }
        let index = *indices.entry(key).or_insert_with(|| {
            let index = groups.len();
            groups.push(ChartItem {
                identity: index,
                group: None,
                title: title.to_owned(),
                subtitle: subtitle.to_owned(),
                seconds: 0,
                track_index: Some(entry_index),
                cover_index: None,
            });
            index
        });
        if groups[index].cover_index.is_none()
            && track.track.artwork.as_deref().is_some_and(|url| !url.trim().is_empty())
        {
            groups[index].cover_index = Some(entry_index);
        }
        groups[index].seconds = groups[index].seconds.saturating_add(entry.listened_seconds);
    }
    groups.sort_by_key(|item| std::cmp::Reverse(item.seconds));
    let total = groups.iter().fold(0_u64, |sum, item| sum.saturating_add(item.seconds));
    let top = groups.iter().enumerate().take_while(|(index, item)| {
        *index < 12 && (*index < 8 || item.seconds as f64 >= total.max(1) as f64 * 0.05)
    }).count();
    let remaining = groups[top..].iter().fold(0_u64, |sum, item| sum.saturating_add(item.seconds));
    let hidden = groups.len() - top;
    let top_groups: HashMap<_, _> = groups.iter().take(top).enumerate()
        .map(|(position, item)| (item.identity, position)).collect();
    groups.truncate(top);
    for ((id, label), ordinal) in indices {
        if let Some(&position) = top_groups.get(&ordinal) {
            groups[position].group = Some((id.map(str::to_owned), label));
        }
    }
    if remaining > 0 {
        let group = match metric {
            HistoryChartMetric::Artists => loc(lang, "artists", "артистов"),
            HistoryChartMetric::Tracks => loc(lang, "tracks", "треков"),
            HistoryChartMetric::Albums => loc(lang, "albums", "альбомов"),
        };
        groups.push(ChartItem {
            identity: 0,
            group: None,
            title: loc(lang, "Other", "Остальные").into(),
            subtitle: format!("{} {hidden} {group}", loc(lang, "More", "Еще")),
            seconds: remaining,
            track_index: None,
            cover_index: None,
        });
    }
    ChartSummary { items: groups.into_boxed_slice(), total, plays, built_at: now, expires_at }
}

fn time_label(seconds: u64, summary: bool, lang: Language) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let (day, hour, min, sec) = match lang {
        Language::En => ("d", "h", "m", "s"),
        Language::Ru => ("д", "ч", "м", "с"),
    };
    match (summary, h, m) {
        (true, 24.., _) if h % 24 != 0 => format!("{}{day} {}{hour}", h / 24, h % 24),
        (true, 24.., _) => format!("{}{day}", h / 24),
        (true, 1.., 0) => format!("{h}{hour}"),
        (_, 1.., _) => format!("{h}{hour} {m}{min}"),
        (true, 0, 1..) => format!("{m}{min}"),
        (false, 0, 1..) => format!("{m}{min} {s}{sec}"),
        _ => format!("{s}{sec}"),
    }
}

fn color(index: usize, alpha: f32) -> Color {
    let (r, g, b) = COLORS[index % COLORS.len()];
    Color::from_rgba8(r, g, b, alpha)
}

fn percent(seconds: u64, total: u64) -> u32 {
    (100.0 * seconds as f64 / total.max(1) as f64).round() as u32
}

fn hover(index: usize, entered: bool) -> Message {
    Message::HoverHistoryChartSlice { index, entered }
}

fn history_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

pub fn history_chart_artwork(state: &DiscoveryState, lang: Language) -> Vec<&Track> {
    let summary = chart_summary(state, history_now(), lang);
    summary.items.iter().filter_map(|item| item.cover(&state.history)
        .or_else(|| item.track(&state.history).map(|track| &track.track))).collect()
}

pub(crate) fn history_chart_artist_ids(state: &DiscoveryState, lang: Language) -> Vec<String> {
    if state.history_chart_metric != HistoryChartMetric::Artists {
        return Vec::new();
    }
    chart_summary(state, history_now(), lang).items.iter()
        .filter_map(|item| item.group.as_ref()?.0.clone())
        .collect()
}

pub(crate) fn chart_portrait_key(id: &str) -> String {
    format!("history-artist:{id}")
}

#[derive(Clone, Copy)]
pub struct ChartPlayback<'a> {
    pub track_id: Option<&'a str>,
    pub album_id: Option<&'a str>,
    pub playing: bool,
}

fn playback_status(item: &ChartItem, entries: &[HistoryEntry], metric: HistoryChartMetric, playback: ChartPlayback<'_>,
    lang: Language,
) -> Option<&'static str> {
    let track = item.track(entries)?;
    match metric {
        HistoryChartMetric::Tracks if playback.track_id == Some(track.track.id.as_str()) => {
            Some(if playback.playing { loc(lang, "Now playing", "Сейчас играет") }
                else { loc(lang, "Current", "Текущий") })
        }
        HistoryChartMetric::Albums if track.album_id.as_deref().filter(|id| !id.is_empty())
            .is_some_and(|id| playback.album_id == Some(id)) => Some(loc(lang, "Current", "Текущий")),
        _ => None,
    }
}

pub fn history_charts<'a>(
    state: &'a DiscoveryState,
    p: DeckPalette,
    lang: Language,
    width: f32,
    height: f32,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
    playback: ChartPlayback<'_>,
) -> Element<'a, Message> {
    let now = history_now();
    let metric = state.history_chart_metric;
    let period = state.history_chart_period;
    let summary = chart_summary(state, now, lang);
    let (items, total, plays) = (&summary.items, summary.total, summary.plays);
    let selected = state.history_chart_selected.filter(|id| items.iter().any(|item| item.identity == *id));
    let narrow = width <= 768.0;
    let compact = width <= 480.0;
    let padding = if width <= 480.0 { 16.0 } else if narrow { 20.0 } else { 28.0 };
    let modal_width = (width * if narrow { 0.98 } else { 0.92 }).min(1100.0);
    let max_height = (height * if narrow { 0.95 } else { 0.88 }).min(900.0);
    let legend_limit: f32 = if width >= 1200.0 { 480.0 } else { 434.0 };
    let chart_size = if width <= 480.0 {
        (width * 0.70).clamp(200.0, 260.0)
    } else if narrow {
        (width * 0.60).clamp(220.0, 300.0)
    } else {
        (width * 0.38).clamp(280.0, 440.0)
    }.min((modal_width - padding * 2.0).max(0.0));

    let backdrop = mouse_area(container(Space::new()).width(FillLen).height(FillLen)
        .style(move |_| container::Style {
            background: Some(with_alpha(p.base, 0.60).into()),
            ..Default::default()
        })).on_press(Message::ToggleHistoryCharts);
    let close = button(d_icon(DIcon::Cross, p.text_sub, 18.0))
        .width(38).height(38).padding(10)
        .on_press(Message::ToggleHistoryCharts)
        .style(move |_, status| ghost_button_style(p, status));
    let title = text(loc(lang, "Listening Charts", "Статистика прослушивания"))
        .font(STRONG).size(if narrow { 18 } else { 24 }).color(p.text_main);
    let mut periods = Row::new().spacing(4).align_y(Alignment::Center);
    for option in HistoryChartPeriod::ALL {
        let active = option == period;
        periods = periods.push(button(text(option.label(lang)).size(12).font(MEDIUM))
            .padding([7, if width <= 480.0 { 6 } else { 10 }])
            .on_press(Message::SetHistoryChartPeriod(option))
            .style(move |_, status| button::Style {
                background: active.then_some(Color::from_rgba(1.0, 1.0, 1.0, 0.12).into()),
                border: border::rounded(3),
                text_color: if active || status == button::Status::Hovered { p.text_main } else { p.text_sub },
                ..Default::default()
            }));
    }
    let periods = container(periods).padding(3).style(|_| container::Style {
        background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.25).into()),
        border: border::rounded(5).width(1).color(Color::from_rgba(1.0, 1.0, 1.0, 0.08)),
        ..Default::default()
    });
    let header: Element<'_, Message> = if narrow {
        column![row![title, Space::new().width(FillLen), close].align_y(Alignment::Center), periods]
            .spacing(8).into()
    } else {
        row![title, periods, Space::new().width(FillLen), close].spacing(16)
            .align_y(Alignment::Center).into()
    };
    let separator = container(Space::new().height(1)).width(FillLen)
        .style(move |_| container::Style { background: Some(p.border_subtle.into()), ..Default::default() });

    let cards = HistoryChartMetric::ALL.into_iter().map(|option| metric_card(option, metric, p, lang, narrow));
    let metrics: Element<'_, Message> = if narrow {
        Column::with_children(cards).spacing(8).width(FillLen).into()
    } else {
        Row::with_children(cards).spacing(12).width(FillLen).into()
    };
    let legend_rows = items.iter().enumerate().map(|(index, item)| {
        let row = legend_item(item, &state.history, index, total, metric, selected, narrow, compact, p, lang, pictures, playback);
        let spacing = if index + 1 == items.len() { 0.0 } else { 14.0 };
        (item.identity, container(row).padding(iced::Padding::default().bottom(spacing)).into())
    }).collect();
    let legend = container(crate::keyed::column(legend_rows))
        .padding(iced::Padding { top: 12.0, right: 12.0, bottom: 21.6, left: 6.0 }).width(FillLen);
    let chart = canvas::Canvas::new(Donut {
        segments: sectors(items, &state.history, total, metric),
        hints: items.iter().map(|item| {
            let percent = percent(item.seconds, total);
            let detail = time_label(item.seconds, false, lang);
            (item.title.clone(), format!("{percent}%  {detail}"))
        }).collect(),
        selected,
        chart_key: (period, metric),
        center_title: time_label(total, true, lang),
        center_subtitle: format!("{plays} {}", if plays == 1 { loc(lang, "track", "трек") }
            else { loc(lang, "tracks", "треков") }),
        palette: p,
    }).width(chart_size).height(chart_size);
    let chart = container(chart).padding(iced::Padding::default().top(if narrow { 8 } else { 16 }));
    let content: Element<'_, Message> = if narrow {
        let legend = container(crate::wheel_scroll::smooth(scrollable(container(legend).width(FillLen)).width(FillLen)
            .direction(thin_vertical_direction()).height(Length::Shrink).style(move |theme, status|
                deck_scroll_style(theme, status, p)), false)).max_height(300);
        column![chart, legend].spacing(20).align_x(Alignment::Center).width(FillLen).into()
    } else {
        let legend_height = legend_limit.min((max_height - padding * 2.0 - 165.0).max(96.0));
        row![chart, crate::wheel_scroll::smooth(scrollable(legend).width(FillLen)
            .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::new()
                .width(10).scroller_width(8).margin(1)))
            .style(move |theme, status| deck_scroll_style(theme, status, p))
            .height(legend_height), false)]
            .spacing(24).align_y(Alignment::Center).width(FillLen).into()
    };
    let body = column![metrics, content].spacing(16).width(FillLen);
    let body = crate::wheel_scroll::smooth(scrollable(body)
        .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::hidden())), false);
    let dialog = container(column![header, separator, body].spacing(16).width(FillLen))
        .max_height(max_height)
        .width(modal_width)
        .padding(padding)
        .style(move |_| container::Style {
            background: Some(crate::anim::blend(p.sheet(), p.mantle, 0.65).into()),
            border: border::rounded(if narrow { 7 } else { 9 }).width(1)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.08)),
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.34), offset: iced::Vector::new(0.0, 18.0),
                blur_radius: 40.0,
            },
            ..Default::default()
        });
    stack![backdrop, container(iced::widget::opaque(dialog)).center(FillLen)].into()
}

fn metric_card(option: HistoryChartMetric, metric: HistoryChartMetric, p: DeckPalette,
    lang: Language, narrow: bool,
) -> Element<'static, Message> {
    let active = option == metric;
    let (icon, ink, description) = match option {
        HistoryChartMetric::Artists => (DIcon::Users, color(0, 0.9),
            loc(lang, "Top artists you listened to", "Самые прослушиваемые артисты")),
        HistoryChartMetric::Tracks => (DIcon::Note, color(2, 0.9),
            loc(lang, "Most played tracks", "Самые прослушиваемые треки")),
        HistoryChartMetric::Albums => (DIcon::Disc, color(5, 0.9),
            loc(lang, "Most listened albums", "Самые прослушиваемые альбомы")),
    };
    let glyph = container(d_icon(icon, if active { ink } else { p.text_sub }, 20.0)).center(44)
        .style(move |_| container::Style {
            background: Some(Color::from_rgba(1.0, 1.0, 1.0, if active { 0.22 } else { 0.08 }).into()),
            border: border::rounded(5), ..Default::default()
        });
    let labels = column![text(option.label(lang)).size(16).font(STRONG).color(p.text_main),
        text(description).size(12).color(with_alpha(p.text_sub, 0.60))].spacing(2);
    button(row![glyph, labels].spacing(14).align_y(Alignment::Center))
        .width(FillLen).padding(if narrow { 12 } else { 16 })
        .on_press(Message::SetHistoryChartMetric(option))
        .style(move |_, status| {
            let hot = status == button::Status::Hovered;
            let alpha = match (active, hot) {
                (true, true) => 0.18, (true, false) => 0.14,
                (false, true) => 0.08, (false, false) => 0.03,
            };
            button::Style {
                background: Some(Color::from_rgba(1.0, 1.0, 1.0, alpha).into()),
                border: border::rounded(7).width(if active { 2 } else { 1 }).color(
                    if active { ink } else { Color::from_rgba(1.0, 1.0, 1.0, if hot { 0.18 } else { 0.06 }) }),
                text_color: p.text_main,
                ..Default::default()
            }
        }).into()
}

fn fitted(value: String, size: f32, font: Font, color: Color) -> Element<'static, Message> {
    Element::new(crate::ui::FittedLabel {
        value: std::borrow::Cow::Owned(value), size, font, color: Some(color),
        width: FillLen, line_height: iced::advanced::text::LineHeight::Relative(1.2),
    })
}

fn legend_picture<'a>(
    item: &ChartItem,
    entries: &[HistoryEntry],
    metric: HistoryChartMetric,
    pictures: &impl Fn(&str) -> Option<&'a Picture>,
) -> Option<&'a Picture> {
    let track = item.track(entries)?;
    let entity = match metric {
        HistoryChartMetric::Artists => first(&track.artist_ids).and_then(|id|
            pictures(&chart_portrait_key(id))
                .or_else(|| pictures(&format!("artist-circle:{id}")))
                .or_else(|| pictures(id))),
        HistoryChartMetric::Albums => track.album_id.as_deref().and_then(pictures),
        HistoryChartMetric::Tracks => None,
    };
    entity.or_else(|| pictures(&track.track.id))
        .or_else(|| item.cover(entries).and_then(|cover| pictures(&cover.id)))
}

#[allow(clippy::too_many_arguments)]
fn legend_item<'a>(item: &ChartItem, entries: &[HistoryEntry], index: usize, total: u64, metric: HistoryChartMetric,
    selected: Option<usize>, narrow: bool, compact: bool, p: DeckPalette, lang: Language,
    pictures: &impl Fn(&str) -> Option<&'a Picture>, playback: ChartPlayback<'_>,
) -> Element<'a, Message> {
    let identity = item.identity;
    let ink = color(index, 0.95);
    let pct = format!("{}%", percent(item.seconds, total));
    let marker = container(Space::new().width(if compact { 6 } else if narrow { 8 } else { 10 }).height(44))
        .style(move |_| container::Style { background: Some(ink.into()), border: border::rounded(10),
            ..Default::default() });
    let cover = legend_picture(item, entries, metric, pictures);
    let cover = artwork_from_pic(cover, if compact { 36.0 } else if narrow { 40.0 } else { 48.0 },
        false, if narrow { 4.0 } else { 5.0 }, p);
    let name_size = if compact { 14.0 } else { 16.0 };
    let mut labels = column![crate::ui::overflow_tip(p,
        fitted(item.title.clone(), name_size, STRONG, p.text_main), item.title.clone(), STRONG, name_size)]
        .width(FillLen).spacing(3);
    if !item.subtitle.is_empty() {
        labels = labels.push(crate::ui::overflow_tip(p,
            fitted(item.subtitle.clone(), 12.0, Font::DEFAULT, with_alpha(p.text_sub, 0.70)),
            item.subtitle.clone(), Font::DEFAULT, 12.0));
    }
    let mut time = row![d_icon(DIcon::Clock, with_alpha(p.text_sub, 0.55), 10.0),
        text(format!("{} - {pct}", time_label(item.seconds, false, lang)))
            .size(12).color(with_alpha(p.text_sub, 0.75)),
    ].spacing(4).align_y(Alignment::Center);
    if let Some(status) = playback_status(item, entries, metric, playback, lang) {
        time = time.push(text(format!("- {status}")).size(12).color(with_alpha(p.accent, 0.85)));
    }
    labels = labels.push(time);
    let value = container(text(pct).size(name_size).font(STRONG).color(p.text_main))
        .width(if compact { 40 } else if narrow { 44 } else { 50 }).align_x(alignment::Horizontal::Right);
    let row = row![marker, cover, labels, value].spacing(if compact { 8 } else if narrow { 10 } else { 12 })
        .align_y(Alignment::Center).width(FillLen);
    let card = button(row).on_press_maybe(item.action(entries, metric))
        .padding(if compact { iced::Padding { top: 10.0, right: 12.0, bottom: 10.0, left: 12.0 } }
            else if narrow { iced::Padding { top: 12.0, right: 14.0, bottom: 12.0, left: 14.0 } }
            else { iced::Padding { top: 16.0, right: 16.0, bottom: 18.0, left: 14.0 } })
        .width(FillLen)
        .style(move |_, status| {
            let hot = selected == Some(identity) || status == button::Status::Hovered;
            button::Style {
                background: Some(if hot { Color::from_rgba(1.0, 1.0, 1.0, 0.13) }
                    else { with_alpha(p.mantle, 0.92) }.into()),
                border: border::rounded(9).width(1).color(Color::from_rgba(1.0, 1.0, 1.0, if hot { 0.18 } else { 0.12 })),
                shadow: iced::Shadow {
                    color: with_alpha(ink, if hot { 0.08 } else { 0.06 }),
                    offset: iced::Vector::new(0.0, if hot { 8.0 } else { 6.0 }),
                    blur_radius: if hot { 18.0 } else { 12.0 },
                },
                text_color: p.text_main,
                ..Default::default()
            }
        });
    mouse_area(card).on_enter(hover(identity, true)).on_exit(hover(identity, false)).into()
}

struct Sector {
    index: usize,
    identity: usize,
    start: f32,
    end: f32,
    mid: f32,
    percent: u32,
    other: bool,
    action: Option<Message>,
}

fn sectors(items: &[ChartItem], entries: &[HistoryEntry], total: u64, metric: HistoryChartMetric) -> Vec<Sector> {
    let mut angle = ROTATION;
    items.iter().enumerate().filter_map(|(index, item)| {
        let raw = item.seconds as f32 / total.max(1) as f32 * TAU;
        if raw < MIN_SWEEP { return None; }
        let start = angle + GAP / 2.0;
        let end = start + (raw - GAP).max(MIN_SWEEP);
        let mid = angle + raw / 2.0;
        angle += raw;
        Some(Sector { index, identity: item.identity, start, end, mid, percent: percent(item.seconds, total),
            other: item.track_index.is_none(), action: item.action(entries, metric) })
    }).collect()
}

fn in_sector(sector: &Sector, point: Point, center: Point, scale: f32) -> bool {
    let (dx, dy) = (point.x - center.x, point.y - center.y);
    let radius = dx.hypot(dy);
    let angle = (dy.atan2(dx) - sector.start).rem_euclid(TAU);
    (INNER * scale..=OUTER * scale).contains(&radius) && angle <= sector.end - sector.start
}

struct Donut {
    segments: Vec<Sector>,
    hints: Vec<(String, String)>,
    selected: Option<usize>,
    chart_key: (HistoryChartPeriod, HistoryChartMetric),
    center_title: String,
    center_subtitle: String,
    palette: DeckPalette,
}

#[derive(Default)]
struct DonutState {
    hovered: Option<usize>,
    pressed: Option<usize>,
    chart_key: Option<(HistoryChartPeriod, HistoryChartMetric)>,
    motions: HashMap<usize, (anim::Motion, anim::Motion)>,
}

fn release_action(pressed: Option<usize>, target: Option<&Sector>) -> Option<Message> {
    let target = target?;
    if pressed != Some(target.identity) { return None; }
    target.action.clone()
}

impl Donut {
    fn hit(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<&Sector> {
        let point = cursor.position_in(bounds)?;
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let scale = bounds.width.min(bounds.height) / 320.0;
        self.segments.iter().find(|sector| in_sector(sector, point, center, scale))
    }
}

fn polar(center: Point, radius: f32, angle: f32) -> Point {
    Point::new(center.x + radius * angle.cos(), center.y + radius * angle.sin())
}

impl canvas::Program<Message> for Donut {
    type State = DonutState;

    fn update(&self, state: &mut Self::State, event: &canvas::Event, bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if state.chart_key != Some(self.chart_key) {
            *state = DonutState {
                chart_key: Some(self.chart_key),
                ..DonutState::default()
            };
        }
        match event {
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) => {
                let next = self.hit(bounds, cursor).map(|s| s.identity);
                let previous = std::mem::replace(&mut state.hovered, next);
                if previous != next {
                    return next.map(|index| hover(index, true)).or_else(|| previous.map(|index| hover(index, false)))
                        .map(canvas::Action::publish);
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                state.pressed = self.hit(bounds, cursor).map(|s| s.identity);
                if state.pressed.is_some() {
                    return Some(canvas::Action::request_redraw().and_capture());
                }
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let pressed = state.pressed.take();
                if let Some(message) = release_action(pressed, self.hit(bounds, cursor)) {
                    return Some(canvas::Action::publish(message).and_capture());
                }
            }
            canvas::Event::Window(iced::window::Event::RedrawRequested(now)) => {
                let motion = crate::animations_enabled();
                let mut moving = false;
                state.motions.retain(|id, _| self.segments.iter().any(|segment| segment.identity == *id));
                for segment in &self.segments {
                    let active = self.selected == Some(segment.identity);
                    let (pop, fade) = state.motions.entry(segment.identity).or_insert_with(||
                        (anim::Motion::default(), anim::Motion::at(if segment.other { 0.25 } else { 1.0 })));
                    moving |= pop.step_with(*now, f32::from(active),
                        if motion { 0.25 } else { 0.0 }, |t| anim::cubic_bezier(t, 0.34, 1.56, 0.64, 1.0));
                    let alpha = if segment.other { if active { 0.5 } else { 0.25 } }
                        else if self.selected.is_none() || active { 1.0 } else { 0.88 };
                    moving |= fade.step_with(*now, alpha,
                        if motion { 0.20 } else { 0.0 }, |t| anim::cubic_bezier(t, 0.25, 0.1, 0.25, 1.0));
                }
                if moving {
                    return Some(canvas::Action::request_redraw());
                }
            }
            _ => {}
        }
        None
    }

    fn mouse_interaction(&self, _: &Self::State, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if self.hit(bounds, cursor).is_some_and(|s| s.action.is_some()) { mouse::Interaction::Pointer }
        else { mouse::Interaction::default() }
    }

    fn draw(&self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let scale = bounds.width.min(bounds.height) / 320.0;
        frame.stroke(&Path::circle(center, 150.0 * scale), Stroke::default()
            .with_width(scale).with_color(with_alpha(self.palette.accent, 0.04)));
        for segment in &self.segments {
            let motion = state.motions.get(&segment.identity);
            let pop = motion.map_or(0.0, |(pop, _)| pop.value) * 8.0 * scale;
            let origin = polar(center, pop, segment.mid);
            let steps = ((segment.end - segment.start) / 0.05).ceil() as usize;
            let path = Path::new(|b| {
                let point = |step, radius| {
                    let angle = segment.start + (segment.end - segment.start) * step as f32 / steps as f32;
                    polar(origin, radius * scale, angle)
                };
                b.move_to(point(0, OUTER));
                for step in 1..=steps { b.line_to(point(step, OUTER)); }
                for step in (0..=steps).rev() { b.line_to(point(step, INNER)); }
                b.close();
            });
            let alpha = motion.map_or(if segment.other { 0.25 } else { 1.0 }, |(_, fade)| fade.value);
            let ink = if segment.other { Color::from_rgba8(145, 155, 190, 0.32 * alpha) }
                else { color(segment.index, 0.95 * alpha) };
            frame.fill(&path, ink);
            if segment.percent >= 5 {
                let label = format!("{}%", segment.percent);
                let at = polar(origin, (OUTER + INNER) * 0.5 * scale, segment.mid);
                chart_text(&mut frame, label.clone(), Point::new(at.x, at.y + scale), 12.0 * scale,
                    Color::from_rgba(0.0, 0.0, 0.0, 0.60), STRONG);
                chart_text(&mut frame, label, at, 12.0 * scale, with_alpha(Color::WHITE, 0.92), STRONG);
            }
        }
        let core = Path::circle(center, 86.0 * scale);
        frame.fill(&core, Color::from_rgba8(15, 15, 25, 0.95));
        frame.stroke(&core, Stroke::default().with_width(scale)
            .with_color(with_alpha(self.palette.accent, 0.08)));
        chart_text(&mut frame, self.center_title.clone(), Point::new(center.x, center.y - 11.0 * scale),
            18.0 * scale, self.palette.text_main, STRONG);
        chart_text(&mut frame, self.center_subtitle.clone(), Point::new(center.x, center.y + 8.0 * scale),
            11.0 * scale, with_alpha(self.palette.text_sub, 0.60), Font::DEFAULT);
        if let Some(point) = cursor.position_in(bounds) {
            if let Some(sector) = self.hit(bounds, cursor).filter(|sector|
                self.selected == Some(sector.identity) && state.hovered == Some(sector.identity))
            {
                let (title, detail) = &self.hints[sector.index];
                let tip_width = bounds.width.min(180.0);
                let max_chars = (tip_width / 8.0) as usize;
                let mut label: String = title.chars().take(max_chars.saturating_sub(1)).collect();
                if label.len() < title.len() { label.push('…'); }
                let x = (point.x + 12.0).clamp(0.0, bounds.width - tip_width);
                let y = if point.y + 52.0 < bounds.height { point.y + 12.0 }
                    else { (point.y - 46.0).max(0.0) };
                frame.fill_rectangle(Point::new(x, y), iced::Size::new(tip_width, 38.0), self.palette.popover());
                chart_text(&mut frame, label, Point::new(x + tip_width * 0.5, y + 10.0),
                    12.0, self.palette.text_main, STRONG);
                chart_text(&mut frame, detail.clone(), Point::new(x + tip_width * 0.5, y + 27.0),
                    11.0, self.palette.text_sub, Font::DEFAULT);
            }
        }
        vec![frame.into_geometry()]
    }
}

fn chart_text(frame: &mut canvas::Frame, content: String, position: Point, size: f32, color: Color, font: Font) {
    frame.fill_text(canvas::Text {
        content, position, color, size: size.into(), font,
        align_x: alignment::Horizontal::Center.into(),
        align_y: alignment::Vertical::Center,
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, album: &str, seconds: u64, date: u64) -> HistoryEntry {
        let track = Track::from_saved_catalog(id.to_owned(), "Same title".into(), "Artist".into());
        HistoryEntry {
            key: crate::history_store::HistoryKey::new(),
            track: EntityTrack::new(crate::catalog::EntityTrackData {
                track, artists: vec![Some("Artist".into())], artist_ids: vec![Some("artist-id".into())],
                album: Some(album.into()), album_id: None, playlist_id: None, audio_playlist_id: None,
                duration: None, views: None, is_popular: false, like_status: None, is_available: None,
            }),
            played_today: false, played_at_ms: date, listened_seconds: seconds,
            day_label: String::new(), time_label: String::new(),
        }
    }

    #[test]
    fn aggregates_listening_time_by_identity_and_applies_the_selected_period() {
        let now = 400 * DAY_MS;
        let entries = [
            entry("a", "One", 5, now - 7 * DAY_MS),
            entry("b", "Two", 20, now),
            entry("a", "One", 10, now),
            entry("a", "One", 100, now - 7 * DAY_MS - 1),
            entry("old", "Unknown album", 50, now - 95 * DAY_MS),
        ];
        let ChartSummary { items: groups, total, plays, .. } = aggregate(&entries, HistoryChartPeriod::Week, HistoryChartMetric::Tracks, now, Language::En);
        assert_eq!((total, plays), (35, 3));
        assert_eq!(groups.iter().map(|g| g.seconds).collect::<Vec<_>>(), [20, 15]);
        let ChartSummary { items: groups, total, plays, .. } = aggregate(&entries, HistoryChartPeriod::Season, HistoryChartMetric::Artists, now, Language::En);
        assert_eq!((groups.len(), total, plays), (1, 135, 4));
        let ChartSummary { items: groups, total, plays, .. } = aggregate(&entries, HistoryChartPeriod::All, HistoryChartMetric::Albums, now, Language::En);
        assert_eq!((groups.len(), total, plays), (2, 135, 4));
    }

    #[test]
    fn legend_uses_the_next_available_cover_without_changing_the_action_track() {
        let mut entries = [entry("first", "One", 60, 0), entry("second", "One", 30, 0)];
        entries[1].track.track.artwork = Some("https://example.invalid/art.jpg".into());
        let ChartSummary { items: groups, .. } = aggregate(&entries, HistoryChartPeriod::All,
            HistoryChartMetric::Artists, 0, Language::En);
        assert_eq!(groups[0].track(&entries).unwrap().track.id, "first");
        assert_eq!(groups[0].cover(&entries).unwrap().id, "second");
    }

    #[test]
    fn artist_legend_prefers_the_profile_portrait_and_falls_back_to_the_cover() {
        fn picture() -> Picture {
            let handle = iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
            Picture {
                cover: handle.clone(), thumbnail: handle.clone(), ambient: handle,
                has_cover: true, cover_rgb: None,
            }
        }

        let entries = [entry("song", "Album", 60, 0)];
        let groups = aggregate(&entries, HistoryChartPeriod::All, HistoryChartMetric::Artists, 0, Language::En);
        let portrait = picture();
        let cover = picture();
        let pictures = |key: &str| match key {
            "history-artist:artist-id" => Some(&portrait),
            "song" => Some(&cover),
            _ => None,
        };
        let item = &groups.items[0];
        assert!(std::ptr::eq(
            legend_picture(item, &entries, HistoryChartMetric::Artists, &pictures).unwrap(),
            &portrait,
        ));
        assert!(std::ptr::eq(
            legend_picture(item, &entries, HistoryChartMetric::Tracks, &pictures).unwrap(),
            &cover,
        ));
        let only_cover = |key: &str| (key == "song").then_some(&cover);
        assert!(std::ptr::eq(
            legend_picture(item, &entries, HistoryChartMetric::Artists, &only_cover).unwrap(),
            &cover,
        ));
    }

    #[test]
    fn portrait_candidates_follow_the_selected_period_and_metric() {
        let mut state = DiscoveryState::default();
        let mut recent = entry("recent", "Album", 60, history_now());
        recent.track.artist_ids = vec![Some("recent-artist".into()), Some("other-credit".into())];
        state.replace_history(vec![recent, entry("old", "Album", 30, 0)]);
        assert_eq!(history_chart_artist_ids(&state, Language::En), ["recent-artist", "artist-id"]);
        state.history_chart_period = HistoryChartPeriod::Week;
        assert_eq!(history_chart_artist_ids(&state, Language::En), ["recent-artist"]);
        state.history_chart_metric = HistoryChartMetric::Tracks;
        assert!(history_chart_artist_ids(&state, Language::En).is_empty());
        state.history_chart_metric = HistoryChartMetric::Artists;
        assert_eq!(history_chart_artist_ids(&state, Language::En), ["recent-artist"]);
    }

    #[test]
    fn portrait_requests_deduplicate_and_retry_misses_on_reopen() {
        let mut portraits = ChartPortraits::default();
        let ids: Vec<_> = (0..5).map(|id| id.to_string()).collect();
        assert_eq!(portraits.start(&ids), ids[..4]);
        assert!(portraits.start(&ids).is_empty());
        portraits.finish(ids[0].clone(), Some("https://example.test/portrait.png".into()));
        portraits.finish(ids[1].clone(), None);
        assert_eq!(portraits.start(&ids), ids[4..]);
        assert_eq!(portraits.url("0"), Some("https://example.test/portrait.png"));
        assert!(portraits.start(&ids).is_empty());
        portraits.reopen();
        assert_eq!(portraits.start(&ids), ids[1..2]);
    }

    #[test]
    fn legend_playback_status_uses_current_ids_and_play_state() {
        let mut entries = [entry("first", "One", 60, 0)];
        entries[0].track.album_id = Some("album-id".into());
        let ChartSummary { items: groups, .. } = aggregate(&entries, HistoryChartPeriod::All,
            HistoryChartMetric::Tracks, 0, Language::En);
        let playback = ChartPlayback { track_id: Some("first"), album_id: Some("album-id"), playing: true };
        assert_eq!(playback_status(&groups[0], &entries, HistoryChartMetric::Tracks, playback, Language::En), Some("Now playing"));
        assert_eq!(playback_status(&groups[0], &entries, HistoryChartMetric::Tracks,
            ChartPlayback { playing: false, ..playback }, Language::En), Some("Current"));
        assert_eq!(playback_status(&groups[0], &entries, HistoryChartMetric::Albums, playback, Language::En), Some("Current"));
        assert_eq!(playback_status(&groups[0], &entries, HistoryChartMetric::Artists, playback, Language::En), None);
    }

    #[test]
    fn small_groups_after_the_eighth_enter_other_without_losing_time() {
        let entries: Vec<_> = (0..10).map(|i| entry(&i.to_string(), "Album", if i < 8 { 100 } else { 1 }, 0)).collect();
        let ChartSummary { items: groups, total, plays, .. } = aggregate(&entries, HistoryChartPeriod::All, HistoryChartMetric::Tracks, 0, Language::En);
        assert_eq!((groups.len(), total, plays), (9, 802, 10));
        assert_eq!(groups[8].seconds, 2);
        assert!(groups[8].action(&entries, HistoryChartMetric::Tracks).is_none());
    }

    #[test]
    fn a_pressed_group_keeps_its_identity_when_the_chart_reorders() {
        let mut state = DiscoveryState::default();
        state.history_chart_metric = HistoryChartMetric::Tracks;
        state.replace_history(vec![entry("first", "One", 60, 0), entry("second", "Two", 40, 0)]);
        let before = chart_summary(&state, 1, Language::En);
        let metric = state.history_chart_metric;
        let old_segments = sectors(&before.items, &state.history, before.total, metric);
        let pressed = Some(old_segments[0].identity);

        state.history[1].listened_seconds = 70;
        state.history_listening_changed();
        let after = chart_summary(&state, 2, Language::En);
        let new_segments = sectors(&after.items, &state.history, after.total, metric);
        assert_eq!(new_segments[0].identity, old_segments[1].identity);
        assert_eq!(new_segments[1].identity, old_segments[0].identity);
        assert!(release_action(pressed, new_segments.first()).is_none());
        assert!(matches!(release_action(pressed, new_segments.get(1)),
            Some(Message::PlayHistory(track)) if track.id == "first"));
    }

    #[test]
    fn cached_chart_keeps_only_the_legend_and_reuses_large_history_across_frames() {
        let mut state = DiscoveryState::default();
        state.history_chart_metric = HistoryChartMetric::Tracks;
        state.replace_history((0..5763).map(|id| entry(&id.to_string(), "Album", 1, 0)).collect());
        let first = chart_summary(&state, 100, Language::En);
        assert_eq!((first.items.len(), first.plays, first.total), (9, 5763, 5763));
        for frame in 101..=160 {
            assert!(Shared::ptr_eq(&first, &chart_summary(&state, frame, Language::En)));
        }
        assert!(Shared::ptr_eq(&first, &chart_summary(&state, history_now(), Language::En)));
        assert_eq!(history_chart_artwork(&state, Language::En).len(), 8);
        assert!(Shared::ptr_eq(&first, &state.history_chart_cache.borrow().as_ref().unwrap().summary));

        let likes = LikedIndex::new();
        let table = history_rows(&state, &likes, Language::En);
        state.history[5750].listened_seconds = 500;
        state.history_listening_changed();
        let updated = chart_summary(&state, history_now(), Language::En);
        assert!(!Shared::ptr_eq(&first, &updated));
        assert_eq!(updated.items[0].track_index, Some(5750));
        assert!(Shared::ptr_eq(&table, &history_rows(&state, &likes, Language::En)));
    }

    #[test]
    fn chart_cache_refreshes_at_exact_cutoff_after_clock_change_and_on_options() {
        let mut state = DiscoveryState::default();
        let now = 100 * DAY_MS;
        state.replace_history(vec![entry("old", "One", 3, now - 7 * DAY_MS), entry("new", "Two", 5, now)]);
        state.history_chart_period = HistoryChartPeriod::Week;
        let first = chart_summary(&state, now, Language::En);
        assert_eq!((first.plays, first.expires_at), (2, Some(now + 1)));
        let expired = chart_summary(&state, now + 1, Language::En);
        assert_eq!(expired.plays, 1);
        assert!(!Shared::ptr_eq(&first, &expired));

        let rewind = chart_summary(&state, now, Language::En);
        assert_eq!(rewind.plays, 2);
        let russian = chart_summary(&state, now, Language::Ru);
        assert!(!Shared::ptr_eq(&rewind, &russian));
        state.history_chart_metric = HistoryChartMetric::Tracks;
        let tracks = chart_summary(&state, now, Language::Ru);
        assert_eq!(tracks.items.len(), 2);
        state.history_chart_period = HistoryChartPeriod::Month;
        assert_eq!(chart_summary(&state, now, Language::Ru).expires_at, Some(now + 23 * DAY_MS + 1));
        state.replace_history(Vec::new());
        assert_eq!(chart_summary(&state, now, Language::Ru).plays, 0);
    }

    #[test]
    fn donut_geometry_ignores_center_gap_and_outside_and_preserves_legend_index() {
        let entries = [entry("a", "One", 0, 0), entry("b", "Two", 100, 0)];
        let mut items: Vec<_> = entries.iter().enumerate().map(|(index, entry)| ChartItem {
            identity: index + 1,
            group: None,
            title: String::new(), subtitle: String::new(), seconds: entry.listened_seconds,
            track_index: Some(index),
            cover_index: None,
        }).collect();
        let center = Point::new(160.0, 160.0);
        let geometry = sectors(&items, &entries, 100, HistoryChartMetric::Tracks);
        let sector = &geometry[0];
        assert_eq!((sector.index, sector.percent), (1, 100));
        assert!(!in_sector(sector, center, center, 1.0));
        assert!(!in_sector(sector, polar(center, 115.0, ROTATION), center, 1.0));
        assert!(in_sector(sector, polar(center, 115.0, sector.mid), center, 1.0));
        assert!(!in_sector(sector, polar(center, 145.0, sector.mid), center, 1.0));
        items[1].seconds = 0;
        assert!(sectors(&items, &entries, 0, HistoryChartMetric::Tracks).is_empty());
    }
}
