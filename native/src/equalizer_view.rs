use std::cell::RefCell;
use std::fmt;
use std::time::{Duration, Instant};

use iced::widget::canvas::{self, LineCap, LineDash, LineJoin, Path, Stroke};
use iced::widget::{
    button, column, container, pick_list, row, slider, stack, text, text_input, Space,
};
use iced::{
    alignment, border, font, mouse, touch, Alignment, Background, Color, Element, Fill, Font,
    Length, Point, Rectangle, Renderer, Size, Theme,
};

use crate::appearance::{DeckPalette, Language};
use crate::audio::dsp::{Band, BandType, Coefficients};
use crate::equalizer::{builtin_presets, EqualizerState, MAX_FREQUENCY, MIN_FREQUENCY};
use crate::i18n::tr;

const MIN_GAIN: f64 = -24.0;
const MAX_GAIN: f64 = 24.0;
const MIN_Q: f64 = 0.1;
const MAX_Q: f64 = 5.0;
const SPECTRUM_FLOOR_DB: f32 = -90.0;
const LEFT: f32 = 36.0;
const RIGHT: f32 = 36.0;
const TOP: f32 = 22.0;
const BOTTOM: f32 = 24.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(350);
const PLOT_BG: Color = Color::from_rgb8(0x19, 0x1b, 0x1d);
const PANEL_RADIUS: f32 = 6.0;
const FREQUENCY_LABELS: [f64; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
];
const BAND_COLORS: [Color; 12] = [
    Color::from_rgb8(0x72, 0xef, 0xdd),
    Color::from_rgb8(0x89, 0xb4, 0xfa),
    Color::from_rgb8(0xcb, 0xa6, 0xf7),
    Color::from_rgb8(0xfa, 0xb3, 0x87),
    Color::from_rgb8(0xa6, 0xe3, 0xa1),
    Color::from_rgb8(0xf3, 0x8b, 0xa8),
    Color::from_rgb8(0x94, 0xe2, 0xd5),
    Color::from_rgb8(0xb4, 0xbe, 0xfe),
    Color::from_rgb8(0xf5, 0xc2, 0xe7),
    Color::from_rgb8(0xf9, 0xe2, 0xaf),
    Color::from_rgb8(0x89, 0xdc, 0xeb),
    Color::from_rgb8(0xeb, 0xa0, 0xac),
];
const SPECTRUM_STROKE: Color = Color::from_rgb8(0x77, 0xc5, 0xc1);
const SPECTRUM_FILL: Color = Color::from_rgba8(90, 190, 182, 0.15);
const STRONG: Font = Font { weight: font::Weight::Bold, ..Font::DEFAULT };
const MEDIUM: Font = Font { weight: font::Weight::Semibold, ..Font::DEFAULT };

/// Состояние только элементов представления. Аудиопараметры остаются в EqualizerState.
#[derive(Clone, Debug, Default)]
pub struct ViewState {
    pub selected_band: Option<usize>,
    pub preset_name: String,
    pub saving_preset: bool,
}

/// Команды для update владельца. Представление не меняет EqualizerState самостоятельно.
#[derive(Clone, Debug)]
pub enum Message {
    SelectBand(usize),
    DragBand { index: usize, frequency: f64, gain: f64 },
    SetQ { index: usize, q: f64 },
    SetBandType { index: usize, kind: BandType },
    AddBand { frequency: f64, gain: f64 },
    RemoveBand(usize),
    ApplyPreset(String),
    DeletePreset(String),
    BeginSavePreset,
    CancelSavePreset,
    PresetNameChanged(String),
    SavePreset(String),
    Reset,
}

/// Строит страницу или попап эквалайзера (эталон `13_equalizer.png`).
/// bins содержит заемные величины dBFS из SpectrumFrame.
/// sample_rate является стабильной частотой выхода и не зависит от наличия bins.
pub fn view<'a>(
    state: &'a EqualizerState,
    view_state: &'a ViewState,
    bins: &'a [f32],
    sample_rate: u32,
    deck: DeckPalette,
    lang: Language,
    popover_viewport: Option<f32>,
) -> Element<'a, Message> {
    let popover = popover_viewport.is_some();
    let selected = view_state.selected_band.filter(|index| *index < state.bands.len());

    let plot = EqualizerCanvas {
        bands: &state.bands,
        selected,
        bins,
        sample_rate,
        deck,
    };
    let canvas_box = container(canvas::Canvas::new(plot).width(Fill).height(Fill))
        .width(Fill)
        .height(match popover_viewport {
            Some(h) if h <= 620.0 => Length::Fixed((0.42 * h).min(350.0)),
            Some(_) => Length::Fixed(350.0),
            None => Fill,
        })
        .style(move |_| container::Style {
            background: Some(PLOT_BG.into()),
            border: border::rounded(PANEL_RADIUS).width(1).color(deck.border_subtle),
            ..Default::default()
        });

    let editor = selected.and_then(|index| state.bands.get(index).map(|band| (index, band)));
    let editor: Element<'_, Message> = if let Some((index, band)) = editor {
        band_editor(index, band, deck, lang)
    } else {
        text(tr(lang, "eq.hint"))
            .size(13)
            .align_x(alignment::Horizontal::Center)
            .width(Fill)
            .color(deck.text_dim)
            .shaping(iced::widget::text::Shaping::Advanced)
            .into()
    };

    let bottom = row![
        dashed_add_band_button(tr(lang, "eq.add_band"), deck),
        reset_button(tr(lang, "eq.reset"), deck),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .width(Fill);

    if popover {
        let header = preset_controls(state, view_state, deck, lang, true);
        let body = column![header, canvas_box, editor, bottom]
            .spacing(14)
            .width(Fill);
        container(body)
            .width(Fill)
            .padding(16)
            .into()
    } else {
        let header = row![
            text(tr(lang, "eq.title"))
                .size(24)
                .font(STRONG)
                .color(deck.text_main)
                .shaping(iced::widget::text::Shaping::Advanced),
            Space::new().width(Fill),
            preset_controls(state, view_state, deck, lang, false),
        ]
        .spacing(16)
        .align_y(Alignment::Center);
        let separator = container(Space::new().width(Fill).height(1))
            .style(move |_| container::Style {
                background: Some(deck.border_subtle.into()),
                ..Default::default()
            });
        let visualizer = container(canvas_box)
            .padding(24)
            .width(Fill)
            .height(Fill);
        let controls = container(column![editor, bottom].spacing(12))
            .padding(iced::Padding { top: 12.0, right: 24.0, bottom: 24.0, left: 24.0 })
            .width(Fill);

        container(column![container(header).padding([16, 24]).width(Fill), separator, visualizer, controls])
            .width(Fill)
            .height(Fill)
            .into()
    }
}

fn dashed_add_band_button<'a>(label: &'static str, deck: DeckPalette) -> Element<'a, Message> {
    let content = row![
        text("+").size(15).font(MEDIUM),
        text(label)
            .size(13)
            .font(MEDIUM)
            .shaping(iced::widget::text::Shaping::Advanced),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let btn = button(container(content).center(Fill))
        .width(Fill)
        .height(34)
        .padding([0, 14])
        .on_press(Message::AddBand { frequency: 1_000.0, gain: 0.0 })
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(if hovered {
                    with_alpha(deck.accent, 0.12)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.03)
                })),
                text_color: if hovered { deck.accent_hover } else { deck.accent },
                border: border::rounded(PANEL_RADIUS),
                ..Default::default()
            }
        });

    let dashed_border = canvas::Canvas::new(DashedRect {
        color: with_alpha(deck.accent, 0.24),
        radius: PANEL_RADIUS,
    })
    .width(Fill)
    .height(34);

    stack![btn, dashed_border].width(Fill).height(34).into()
}

struct DashedRect {
    color: Color,
    radius: f32,
}

impl canvas::Program<Message> for DashedRect {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let rect = Path::rounded_rectangle(
            Point::new(0.5, 0.5),
            Size::new((bounds.width - 1.0).max(1.0), (bounds.height - 1.0).max(1.0)),
            self.radius.into(),
        );
        frame.stroke(
            &rect,
            Stroke {
                style: self.color.into(),
                width: 1.2,
                line_dash: LineDash { segments: &[6.0, 4.0], offset: 0 },
                ..Stroke::default()
            },
        );
        vec![frame.into_geometry()]
    }
}

fn reset_button<'a>(label: &'static str, deck: DeckPalette) -> Element<'a, Message> {
    let content = row![
        rotate_ccw_icon(deck.danger, 14.0),
        text(label)
            .size(13)
            .font(MEDIUM)
            .shaping(iced::widget::text::Shaping::Advanced),
    ]
    .spacing(7)
    .align_y(Alignment::Center);

    button(container(content).height(Fill).center_y(Fill))
        .height(34)
        .padding([0, 14])
        .on_press(Message::Reset)
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(with_alpha(
                    deck.danger,
                    if hovered { 0.14 } else { 0.06 },
                ))),
                text_color: deck.danger,
                border: border::rounded(PANEL_RADIUS)
                    .width(1)
                    .color(with_alpha(deck.danger, if hovered { 0.42 } else { 0.20 })),
                ..Default::default()
            }
        })
        .into()
}

fn rotate_ccw_icon(color: Color, size: f32) -> Element<'static, Message> {
    canvas::Canvas::new(RotateCcwIcon(color)).width(size).height(size).into()
}

struct RotateCcwIcon(Color);

impl canvas::Program<Message> for RotateCcwIcon {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.scale(bounds.width / 24.0);
        let stroke = Stroke::default()
            .with_width(2.0)
            .with_color(self.0)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);
        let arc = Path::new(|b| {
            b.arc(canvas::path::Arc {
                center: Point::new(12.0, 12.0),
                radius: 8.5,
                start_angle: iced::Radians(-std::f32::consts::PI * 0.72),
                end_angle: iced::Radians(std::f32::consts::PI),
            });
        });
        frame.stroke(&arc, stroke);
        let arrow = Path::new(|b| {
            b.move_to(Point::new(3.5, 3.8));
            b.line_to(Point::new(3.5, 8.8));
            b.line_to(Point::new(8.5, 8.8));
        });
        frame.stroke(&arrow, stroke);
        vec![frame.into_geometry()]
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PresetOption<'a> {
    id: &'a str,
    name: &'a str,
}

impl fmt::Display for PresetOption<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name)
    }
}

fn preset_label<'a>(id: &str, raw: &'a str, lang: Language) -> &'a str {
    if lang == Language::Ru {
        match id {
            "builtin:flat" => return tr(lang, "eq.preset_flat"),
            "builtin:bass" => return tr(lang, "eq.preset_bass"),
            "builtin:rock" => return tr(lang, "eq.preset_rock"),
            "builtin:vocals" => return tr(lang, "eq.preset_vocal"),
            "builtin:warm" => return "Теплый",
            _ => {}
        }
    }
    raw
}

fn preset_controls<'a>(
    state: &'a EqualizerState,
    view_state: &'a ViewState,
    deck: DeckPalette,
    lang: Language,
    popover: bool,
) -> Element<'a, Message> {
    let name = view_state.preset_name.trim();
    let duplicate = !name.is_empty() && state.saved.iter().any(|preset| preset.name == name);
    let valid_name = !name.is_empty() && !duplicate;

    if view_state.saving_preset {
        let input = text_input(tr(lang, "eq.preset_name"), &view_state.preset_name)
            .on_input(Message::PresetNameChanged)
            .on_submit_maybe(valid_name.then(|| Message::SavePreset(name.to_owned())))
            .padding([8, 12])
            .size(13)
            .width(if popover { Length::Fill } else { Length::Fixed(180.0) });
        let input: Element<'_, Message> = if duplicate {
            column![
                input,
                text(tr(lang, "eq.name_in_use")).size(11).color(deck.danger),
            ]
            .spacing(2)
            .width(if popover { Length::Fill } else { Length::Shrink })
            .into()
        } else {
            input.into()
        };
        return row![
            input,
            button(text(tr(lang, "eq.save")).size(13).font(MEDIUM))
                .padding([8, 12])
                .on_press_maybe(valid_name.then(|| Message::SavePreset(name.to_owned())))
                .style(move |_, status| action_style(deck, false, true, status)),
            button(text(tr(lang, "eq.cancel")).size(13))
                .padding([8, 12])
                .on_press(Message::CancelSavePreset)
                .style(move |_, status| action_style(deck, false, false, status)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(if popover { Length::Fill } else { Length::Shrink })
        .into();
    }

    let mut options = Vec::with_capacity(builtin_presets().len() + state.saved.len());
    options.extend(builtin_presets().iter().chain(state.saved.iter()).map(|preset| {
        PresetOption { id: &preset.id, name: preset_label(&preset.id, &preset.name, lang) }
    }));
    let active = options.iter()
        .find(|preset| Some(preset.id) == state.active_id.as_deref())
        .cloned();
    let selector = pick_list(options, active, |preset| Message::ApplyPreset(preset.id.to_owned()))
        .placeholder(tr(lang, "eq.custom"))
        .width(if popover { Length::Fill } else { Length::Fixed(190.0) })
        .padding([6, 10])
        .text_size(13)
        .style(move |_, status| {
            let hovered = matches!(status, pick_list::Status::Hovered | pick_list::Status::Opened { .. });
            pick_list::Style {
                text_color: deck.text_main,
                placeholder_color: deck.text_dim,
                handle_color: deck.text_sub,
                background: Background::Color(if hovered {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.08)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.04)
                }),
                border: border::rounded(PANEL_RADIUS).width(1).color(deck.border_subtle),
            }
        });

    let save: Element<'_, Message> = if popover {
        button(container(text("+").size(18).color(deck.text_sub)).center(Fill))
            .width(34)
            .height(32)
            .padding(0)
            .on_press(Message::BeginSavePreset)
            .style(move |_, status| action_style(deck, false, false, status))
            .into()
    } else {
        button(text(format!("+  {}", tr(lang, "eq.save_preset"))).size(13).font(MEDIUM))
            .padding([8, 12])
            .on_press(Message::BeginSavePreset)
            .style(move |_, status| action_style(deck, false, false, status))
            .into()
    };

    let mut controls = row![selector, save]
        .spacing(8)
        .align_y(Alignment::Center)
        .width(if popover { Length::Fill } else { Length::Shrink });

    if !state.saved.is_empty() && !popover {
        let saved: Vec<_> = state.saved.iter().map(|preset| {
            PresetOption { id: &preset.id, name: &preset.name }
        }).collect();
        controls = controls.push(
            pick_list(saved, None::<PresetOption<'_>>, |preset| {
                Message::DeletePreset(preset.id.to_owned())
            })
            .placeholder(tr(lang, "eq.delete_saved"))
            .width(150)
            .padding([8, 12])
            .text_size(13),
        );
    }
    controls.into()
}

fn filter_type_label(kind: BandType, lang: Language) -> &'static str {
    match (lang, kind) {
        (Language::En, BandType::LowShelf) => "Low Shelf",
        (Language::En, BandType::Peaking) => "Peaking",
        (Language::En, BandType::HighShelf) => "High Shelf",
        (Language::Ru, BandType::LowShelf) => tr(lang, "eq.lowshelf"),
        (Language::Ru, BandType::Peaking) => tr(lang, "eq.peaking"),
        (Language::Ru, BandType::HighShelf) => tr(lang, "eq.highshelf"),
    }
}

fn band_editor<'a>(
    index: usize,
    band: &'a Band,
    deck: DeckPalette,
    lang: Language,
) -> Element<'a, Message> {
    let info = row![
        text(format!("{} {}", tr(lang, "eq.band"), index + 1))
            .size(14)
            .font(STRONG)
            .color(deck.accent),
        Space::new().width(Fill),
        text(format!("{}Hz / {:.1}dB", band.frequency.round(), band.gain))
            .size(13)
            .font(MEDIUM)
            .color(deck.text_sub),
    ];
    let q = row![
        container(text(tr(lang, "eq.q")).size(13).font(MEDIUM).color(deck.text_sub))
            .width(50),
        slider(MIN_Q..=MAX_Q, band.q, move |q| Message::SetQ { index, q })
            .step(0.01)
            .style(move |_, _| q_style(deck)),
        container(text(format!("{:.2}", band.q)).size(13).font(STRONG).color(deck.accent))
            .width(42)
            .align_right(Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let mut types = row![].spacing(6);
    for kind in [BandType::LowShelf, BandType::Peaking, BandType::HighShelf] {
        let label = filter_type_label(kind, lang);
        types = types.push(
            button(text(label).size(13).align_x(alignment::Horizontal::Center).width(Fill))
                .width(Fill)
                .padding([8, 4])
                .on_press(Message::SetBandType { index, kind })
                .style(move |_, status| action_style(deck, band.kind == kind, false, status)),
        );
    }
    column![info, q, types].spacing(10).into()
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

fn action_style(deck: DeckPalette, active: bool, primary: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let background = if primary && status != button::Status::Disabled {
        if hovered { deck.accent_hover } else { deck.accent }
    } else if active {
        with_alpha(deck.accent, 0.16)
    } else if hovered {
        with_alpha(deck.text_main, 0.08)
    } else {
        with_alpha(deck.text_main, 0.03)
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color: if status == button::Status::Disabled {
            with_alpha(deck.text_dim, 0.45)
        } else if primary {
            deck.on_accent
        } else if active {
            deck.accent
        } else {
            deck.text_main
        },
        border: border::rounded(PANEL_RADIUS).width(1).color(if active {
            with_alpha(deck.accent, 0.35)
        } else {
            deck.border
        }),
        ..Default::default()
    }
}

fn q_style(deck: DeckPalette) -> slider::Style {
    slider::Style {
        rail: slider::Rail {
            backgrounds: (
                deck.accent.into(),
                with_alpha(deck.text_main, 0.14).into(),
            ),
            width: 4.0,
            border: border::rounded(2),
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 6.0 },
            background: deck.accent.into(),
            border_width: 2.0,
            border_color: deck.base,
        },
    }
}

#[derive(Clone, Copy)]
struct Plot {
    width: f32,
    height: f32,
    max_frequency: f64,
}

impl Plot {
    fn new(size: Size, sample_rate: u32) -> Self {
        Self {
            width: (size.width - LEFT - RIGHT).max(1.0),
            height: (size.height - TOP - BOTTOM).max(1.0),
            max_frequency: max_plot_frequency(sample_rate),
        }
    }

    fn local(self, bounds: Rectangle, position: Point) -> Point {
        Point::new(position.x - bounds.x, position.y - bounds.y)
    }

    fn contains(self, point: Point) -> bool {
        point.x >= LEFT && point.x <= LEFT + self.width
            && point.y >= TOP && point.y <= TOP + self.height
    }

    fn frequency(self, point: Point) -> f64 {
        frequency_at(f64::from((point.x - LEFT) / self.width), self.max_frequency)
    }

    fn gain(self, point: Point) -> f64 {
        gain_at(f64::from((point.y - TOP) / self.height))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum DragSource {
    Mouse,
    Touch(touch::Finger),
}

#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    dx: f32,
    dy: f32,
    source: DragSource,
}

struct CachedOverlay {
    bands: Vec<Band>,
    sample_rate: u32,
    deck: DeckPalette,
    active_tick: Option<(usize, u32)>,
}

#[derive(Default)]
struct CanvasState {
    drag: Option<Drag>,
    hovered: Option<usize>,
    last_click: Option<(Instant, Point)>,
    cache: canvas::Cache,
    cached: RefCell<Option<CachedOverlay>>,
}

struct EqualizerCanvas<'a> {
    bands: &'a [Band],
    selected: Option<usize>,
    bins: &'a [f32],
    sample_rate: u32,
    deck: DeckPalette,
}

impl EqualizerCanvas<'_> {
    fn hit(&self, plot: Plot, point: Point) -> Option<usize> {
        let x = point.x - LEFT;
        let y = point.y - TOP;
        let mut result = None;
        let mut nearest = 16.0_f32.powi(2);
        for (index, band) in self.bands.iter().enumerate().rev() {
            let dx = frequency_x(band.frequency, plot.max_frequency) as f32 * plot.width - x;
            let dy = gain_y(band.gain) as f32 * plot.height - y;
            let distance = dx * dx + dy * dy;
            if distance < nearest {
                nearest = distance;
                result = Some(index);
            }
        }
        result
    }

    fn begin_drag(
        &self,
        state: &mut CanvasState,
        plot: Plot,
        point: Point,
        index: usize,
        source: DragSource,
    ) {
        let band = self.bands[index];
        state.drag = Some(Drag {
            index,
            dx: frequency_x(band.frequency, plot.max_frequency) as f32 * plot.width
                - (point.x - LEFT),
            dy: gain_y(band.gain) as f32 * plot.height - (point.y - TOP),
            source,
        });
        state.hovered = Some(index);
        state.last_click = None;
    }

    fn active_tick(&self, hovered: Option<usize>) -> Option<(usize, u32)> {
        let idx = hovered.or(self.selected)?;
        let band = self.bands.get(idx)?;
        Some((idx, band.frequency.round().max(MIN_FREQUENCY) as u32))
    }

    fn invalidate_cache(&self, state: &CanvasState, deck: DeckPalette, active_tick: Option<(usize, u32)>) {
        let changed = state.cached.borrow().as_ref().map_or(true, |cached| {
            cached.sample_rate != self.sample_rate
                || cached.deck != deck
                || cached.active_tick != active_tick
                || cached.bands.as_slice() != self.bands
        });
        if !changed {
            return;
        }

        let mut cached = state.cached.borrow_mut();
        if let Some(cached) = cached.as_mut() {
            cached.bands.clear();
            cached.bands.extend_from_slice(self.bands);
            cached.sample_rate = self.sample_rate;
            cached.deck = deck;
            cached.active_tick = active_tick;
        } else {
            *cached = Some(CachedOverlay {
                bands: self.bands.to_vec(),
                sample_rate: self.sample_rate,
                deck,
                active_tick,
            });
        }
        drop(cached);
        state.cache.clear();
    }

    fn draw_overlay(
        &self,
        frame: &mut canvas::Frame<Renderer>,
        plot: Plot,
        deck: DeckPalette,
        active_tick: Option<(usize, u32)>,
    ) {
        let right = LEFT + plot.width;
        let bottom = TOP + plot.height;
        let grid_color = with_alpha(deck.text_main, 0.10);
        let axis_color = deck.text_sub;
        let frequency_color = deck.text_dim;
        let active_x = active_tick.map(|(_, freq)| {
            LEFT + frequency_x(f64::from(freq), plot.max_frequency) as f32 * plot.width
        });

        fill_label(frame, "dB".into(), Point::new(LEFT - 7.0, TOP - 12.0), axis_color, iced::widget::text::Alignment::Right);
        let gain_step = if plot.height >= 200.0 { 6 } else { 12 };
        let mut db = MIN_GAIN as i32;
        while db <= MAX_GAIN as i32 {
            let y = TOP + gain_y(f64::from(db)) as f32 * plot.height;
            fill_label(
                frame,
                if db > 0 { format!("+{db}") } else { db.to_string() },
                Point::new(LEFT - 7.0, y),
                axis_color,
                iced::widget::text::Alignment::Right,
            );
            frame.stroke(
                &canvas::Path::line(Point::new(LEFT, y), Point::new(right, y)),
                canvas::Stroke::default().with_width(1.0).with_color(if db == 0 {
                    with_alpha(deck.text_main, 0.30)
                } else {
                    grid_color
                }),
            );
            db += gain_step;
        }

        fill_label(frame, "dBFS".into(), Point::new(right + 5.0, TOP - 12.0), SPECTRUM_STROKE, iced::widget::text::Alignment::Left);
        let mut spectrum_db = 0;
        while spectrum_db >= SPECTRUM_FLOOR_DB as i32 {
            let y = TOP + spectrum_db as f32 / SPECTRUM_FLOOR_DB * plot.height;
            fill_label(
                frame,
                spectrum_db.to_string(),
                Point::new(right + 5.0, y),
                SPECTRUM_STROKE,
                iced::widget::text::Alignment::Left,
            );
            spectrum_db -= 30;
        }

        let mut previous_label_x = f32::NEG_INFINITY;
        for frequency in FREQUENCY_LABELS.into_iter()
            .filter(|frequency| *frequency < plot.max_frequency)
            .chain(std::iter::once(plot.max_frequency))
        {
            let x = LEFT + frequency_x(frequency, plot.max_frequency) as f32 * plot.width;
            frame.stroke(
                &canvas::Path::line(Point::new(x, TOP), Point::new(x, bottom)),
                canvas::Stroke::default().with_width(1.0).with_color(with_alpha(deck.text_main, 0.09)),
            );
            let collides_active = active_x.is_some_and(|ax| (x - ax).abs() < 32.0);
            if !collides_active
                && ((frequency - plot.max_frequency).abs() < f64::EPSILON
                    || (x - previous_label_x >= 32.0 && right - x >= 32.0))
            {
                fill_label(
                    frame,
                    frequency_label(frequency),
                    Point::new(x, bottom + 13.0),
                    frequency_color,
                    iced::widget::text::Alignment::Center,
                );
                previous_label_x = x;
            }
        }
        fill_label(frame, "Hz".into(), Point::new(right + 21.0, bottom + 13.0), frequency_color, iced::widget::text::Alignment::Center);

        let rate = if self.sample_rate == 0 { 48_000 } else { self.sample_rate };
        // Коэффициенты вычисляются один раз на изменение фильтров, не на каждый пиксель.
        let coefficients: Vec<Coefficients> = self.bands.iter()
            .filter(|band| band.gain != 0.0)
            .filter_map(|band| band.coefficients(rate))
            .collect();
        let samples = (plot.width.ceil() as usize).saturating_add(1).max(2);
        let response = canvas::Path::new(|path| {
            for index in 0..samples {
                let ratio = index as f64 / (samples - 1) as f64;
                let frequency = frequency_at(ratio, plot.max_frequency);
                let response = response_db(&coefficients, frequency, rate);
                let point = Point::new(
                    LEFT + index as f32 * plot.width / (samples - 1) as f32,
                    TOP + gain_y(response) as f32 * plot.height,
                );
                if index == 0 { path.move_to(point); } else { path.line_to(point); }
            }
        });
        frame.with_clip(
            Rectangle { x: LEFT, y: TOP - 1.0, width: plot.width, height: plot.height + 2.0 },
            |frame| {
                frame.stroke(
                    &response,
                    canvas::Stroke::default()
                        .with_width(2.4)
                        .with_color(deck.text_main)
                        .with_line_join(canvas::LineJoin::Round),
                );
            },
        );
    }

    fn draw_handles(
        &self,
        frame: &mut canvas::Frame<Renderer>,
        plot: Plot,
        deck: DeckPalette,
        hovered: Option<usize>,
    ) {
        let bottom = TOP + plot.height;
        for (index, band) in self.bands.iter().enumerate() {
            let center = Point::new(
                LEFT + frequency_x(band.frequency, plot.max_frequency) as f32 * plot.width,
                TOP + gain_y(band.gain) as f32 * plot.height,
            );
            let selected = self.selected == Some(index);
            let color = BAND_COLORS[index % BAND_COLORS.len()];
            if selected {
                frame.stroke(
                    &canvas::Path::circle(center, 12.0),
                    canvas::Stroke::default().with_width(1.5).with_color(color),
                );
            }
            let radius = if selected || hovered == Some(index) { 7.0 } else { 6.0 };
            frame.fill(&canvas::Path::circle(center, radius), color);
            frame.stroke(
                &canvas::Path::circle(center, radius),
                canvas::Stroke::default().with_width(2.0).with_color(PLOT_BG),
            );
        }

        // Цветная отметка 2x5px и округленная частота для активной или наведенной полосы.
        if let Some(active_idx) = hovered.or(self.selected) {
            if let Some(band) = self.bands.get(active_idx) {
                let color = BAND_COLORS[active_idx % BAND_COLORS.len()];
                let x = LEFT + frequency_x(band.frequency, plot.max_frequency) as f32 * plot.width;
                frame.fill_rectangle(Point::new(x - 1.0, bottom), Size::new(2.0, 5.0), color);
                fill_label(
                    frame,
                    frequency_label(band.frequency.round()),
                    Point::new(x, bottom + 13.0),
                    color,
                    iced::widget::text::Alignment::Center,
                );
            }
        }
        let _ = deck;
    }

    fn draw_spectrum(&self, frame: &mut canvas::Frame<Renderer>, plot: Plot) {
        if self.bins.is_empty() || self.sample_rate == 0 {
            return;
        }
        let count = (plot.width / 2.0).ceil() as usize + 1;
        let count = count.max(2);
        let right = LEFT + plot.width;
        let bottom = TOP + plot.height;
        let mut line = canvas::path::Builder::new();
        let mut fill = canvas::path::Builder::new();
        let mut visible = false;

        // Широкие столбцы берут максимум bin, узкие интерполируют соседние значения.
        for index in 0..count {
            let level = spectrum_level(self.bins, self.sample_rate, plot.max_frequency, index, count);
            visible |= level > SPECTRUM_FLOOR_DB;
            let point = Point::new(
                LEFT + plot.width * index as f32 / (count - 1) as f32,
                TOP + plot.height * level.clamp(SPECTRUM_FLOOR_DB, 0.0) / SPECTRUM_FLOOR_DB,
            );
            if index == 0 {
                line.move_to(point);
                fill.move_to(point);
            } else {
                line.line_to(point);
                fill.line_to(point);
            }
        }
        if !visible {
            return;
        }
        fill.line_to(Point::new(right, bottom));
        fill.line_to(Point::new(LEFT, bottom));
        fill.close();
        frame.stroke(
            &line.build(),
            canvas::Stroke::default()
                .with_width(1.6)
                .with_color(SPECTRUM_STROKE)
                .with_line_join(canvas::LineJoin::Round),
        );
        frame.fill(&fill.build(), SPECTRUM_FILL);
    }
}

impl canvas::Program<Message> for EqualizerCanvas<'_> {
    type State = CanvasState;

    fn update(
        &self,
        state: &mut CanvasState,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let plot = Plot::new(bounds.size(), self.sample_rate);
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(position) = cursor.position().filter(|position| bounds.contains(*position)) else {
                    state.last_click = None;
                    return None;
                };
                let point = plot.local(bounds, position);
                if state.drag.is_some() {
                    state.last_click = None;
                    return Some(canvas::Action::capture());
                }
                if let Some(index) = self.hit(plot, point) {
                    self.begin_drag(state, plot, point, index, DragSource::Mouse);
                    return Some(canvas::Action::publish(Message::SelectBand(index)).and_capture());
                }
                if !plot.contains(point) {
                    state.last_click = None;
                    return None;
                }
                let now = Instant::now();
                let double_click = state.last_click.is_some_and(|(previous, previous_point)| {
                    now.duration_since(previous) <= DOUBLE_CLICK
                        && (previous_point.x - point.x).abs() <= 4.0
                        && (previous_point.y - point.y).abs() <= 4.0
                });
                if double_click {
                    state.last_click = None;
                    let gain = (plot.gain(point) * 2.0).round() / 2.0;
                    return Some(canvas::Action::publish(Message::AddBand {
                        frequency: plot.frequency(point),
                        gain,
                    }).and_capture());
                }
                state.last_click = Some((now, point));
                Some(canvas::Action::capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                state.last_click = None;
                let position = cursor.position().filter(|position| bounds.contains(*position))?;
                let index = self.hit(plot, plot.local(bounds, position))?;
                Some(canvas::Action::publish(Message::RemoveBand(index)).and_capture())
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                state.last_click = None;
                None
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let point = plot.local(bounds, *position);
                if let Some(drag) = state.drag.filter(|drag| drag.source == DragSource::Mouse) {
                    let point = Point::new(point.x + drag.dx, point.y + drag.dy);
                    return Some(canvas::Action::publish(Message::DragBand {
                        index: drag.index,
                        frequency: plot.frequency(point),
                        gain: plot.gain(point),
                    }).and_capture());
                }
                let hovered = if bounds.contains(*position) { self.hit(plot, point) } else { None };
                if state.hovered != hovered {
                    state.hovered = hovered;
                    return Some(canvas::Action::request_redraw());
                }
                None
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.drag.is_some_and(|drag| drag.source == DragSource::Mouse) {
                    state.drag = None;
                    Some(canvas::Action::capture())
                } else {
                    None
                }
            }
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let index = self.selected?;
                let band = self.bands.get(index)?;
                let delta = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => f64::from(*y),
                    mouse::ScrollDelta::Pixels { y, .. } => f64::from(*y) / 100.0,
                };
                if delta == 0.0 {
                    return None;
                }
                Some(canvas::Action::publish(Message::SetQ {
                    index,
                    q: (band.q + delta).clamp(MIN_Q, MAX_Q),
                }).and_capture())
            }
            canvas::Event::Touch(touch::Event::FingerPressed { id, position }) => {
                state.last_click = None;
                if !bounds.contains(*position) {
                    return None;
                }
                if state.drag.is_some() {
                    return Some(canvas::Action::capture());
                }
                let point = plot.local(bounds, *position);
                if let Some(index) = self.hit(plot, point) {
                    self.begin_drag(state, plot, point, index, DragSource::Touch(*id));
                    Some(canvas::Action::publish(Message::SelectBand(index)).and_capture())
                } else {
                    Some(canvas::Action::capture())
                }
            }
            canvas::Event::Touch(touch::Event::FingerMoved { id, position }) => {
                let drag = state.drag.filter(|drag| drag.source == DragSource::Touch(*id))?;
                let point = plot.local(bounds, *position);
                let point = Point::new(point.x + drag.dx, point.y + drag.dy);
                Some(canvas::Action::publish(Message::DragBand {
                    index: drag.index,
                    frequency: plot.frequency(point),
                    gain: plot.gain(point),
                }).and_capture())
            }
            canvas::Event::Touch(touch::Event::FingerLifted { id, .. }) => {
                if state.drag.is_some_and(|drag| drag.source == DragSource::Touch(*id)) {
                    state.drag = None;
                    Some(canvas::Action::capture())
                } else {
                    None
                }
            }
            canvas::Event::Touch(touch::Event::FingerLost { id, .. }) => {
                if state.drag.is_some_and(|drag| drag.source == DragSource::Touch(*id)) {
                    state.drag = None;
                    state.hovered = None;
                    Some(canvas::Action::request_redraw().and_capture())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &CanvasState,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let deck = self.deck;
        let plot = Plot::new(bounds.size(), self.sample_rate);
        let active_tick = self.active_tick(state.hovered);
        self.invalidate_cache(state, deck, active_tick);

        let mut spectrum = canvas::Frame::new(renderer, bounds.size());
        self.draw_spectrum(&mut spectrum, plot);
        let overlay = state.cache.draw(renderer, bounds.size(), |frame| {
            self.draw_overlay(frame, plot, deck, active_tick);
        });
        let mut handles = canvas::Frame::new(renderer, bounds.size());
        self.draw_handles(&mut handles, plot, deck, state.hovered);
        vec![spectrum.into_geometry(), overlay, handles.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &CanvasState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.drag.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(position) = cursor.position().filter(|position| bounds.contains(*position)) else {
            return mouse::Interaction::default();
        };
        let plot = Plot::new(bounds.size(), self.sample_rate);
        if self.hit(plot, plot.local(bounds, position)).is_some() {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::Crosshair
        }
    }
}

fn fill_label(
    frame: &mut canvas::Frame<Renderer>,
    content: String,
    position: Point,
    color: Color,
    align_x: iced::widget::text::Alignment,
) {
    frame.fill_text(canvas::Text {
        content,
        position,
        color,
        size: iced::Pixels(10.0),
        align_x,
        align_y: alignment::Vertical::Center,
        ..Default::default()
    });
}

fn frequency_label(frequency: f64) -> String {
    if frequency >= 1_000.0 {
        let khz = frequency / 1_000.0;
        if (khz.fract()).abs() < 0.05 {
            format!("{:.0}k", khz)
        } else {
            format!("{:.1}k", khz)
        }
    } else {
        format!("{}", frequency.round() as u32)
    }
}

fn max_plot_frequency(sample_rate: u32) -> f64 {
    if sample_rate == 0 {
        MAX_FREQUENCY
    } else {
        (f64::from(sample_rate) / 2.0).min(MAX_FREQUENCY).max(MIN_FREQUENCY)
    }
}

fn frequency_at(x: f64, max_frequency: f64) -> f64 {
    if x <= 0.0 {
        MIN_FREQUENCY
    } else if x >= 1.0 {
        max_frequency
    } else {
        MIN_FREQUENCY * (max_frequency / MIN_FREQUENCY).powf(x)
    }
}

fn frequency_x(frequency: f64, max_frequency: f64) -> f64 {
    if max_frequency <= MIN_FREQUENCY {
        return 0.0;
    }
    (frequency.clamp(MIN_FREQUENCY, max_frequency) / MIN_FREQUENCY).ln()
        / (max_frequency / MIN_FREQUENCY).ln()
}

fn gain_y(db: f64) -> f64 {
    (MAX_GAIN - db) / (MAX_GAIN - MIN_GAIN)
}

fn gain_at(y: f64) -> f64 {
    MAX_GAIN - y.clamp(0.0, 1.0) * (MAX_GAIN - MIN_GAIN)
}

fn response_db(coefficients: &[Coefficients], frequency: f64, sample_rate: u32) -> f64 {
    let omega = std::f64::consts::TAU * frequency / f64::from(sample_rate);
    let cos1 = omega.cos();
    let cos2 = (2.0 * omega).cos();
    coefficients.iter().map(|c| {
        let b0 = f64::from(c.b0);
        let b1 = f64::from(c.b1);
        let b2 = f64::from(c.b2);
        let a1 = f64::from(c.a1);
        let a2 = f64::from(c.a2);
        let numerator = b0 * b0 + b1 * b1 + b2 * b2
            + 2.0 * (b0 * b1 + b1 * b2) * cos1
            + 2.0 * b0 * b2 * cos2;
        let denominator = 1.0 + a1 * a1 + a2 * a2
            + 2.0 * (a1 + a1 * a2) * cos1
            + 2.0 * a2 * cos2;
        10.0 * (numerator / denominator).max(f64::MIN_POSITIVE).log10()
    }).sum()
}

fn spectrum_level(
    bins: &[f32],
    sample_rate: u32,
    max_frequency: f64,
    index: usize,
    count: usize,
) -> f32 {
    let hz_per_bin = f64::from(sample_rate) / (2.0 * bins.len() as f64);
    let ratio = index as f64 / (count - 1) as f64;
    let lo = (frequency_at((index as f64 - 0.5) / (count - 1) as f64, max_frequency) / hz_per_bin)
        .ceil() as usize;
    let hi = if index == count - 1 {
        (max_frequency / hz_per_bin).floor() as usize + 1
    } else {
        (frequency_at((index as f64 + 0.5) / (count - 1) as f64, max_frequency) / hz_per_bin)
            .ceil() as usize
    };
    let position = (frequency_at(ratio, max_frequency) / hz_per_bin)
        .min((bins.len() - 1) as f64);
    if hi > lo {
        let first = lo.min(bins.len() - 1);
        let last = hi.saturating_sub(1).min(bins.len() - 1);
        bins[first..=last].iter().fold(SPECTRUM_FLOOR_DB, |level, bin| {
            level.max(bin.max(SPECTRUM_FLOOR_DB))
        })
    } else {
        let first = position.floor() as usize;
        let last = position.ceil() as usize;
        let fraction = (position - position.floor()) as f32;
        let first_db = bins[first].max(SPECTRUM_FLOOR_DB);
        first_db + (bins[last].max(SPECTRUM_FLOOR_DB) - first_db) * fraction
    }
    .min(0.0)
}
