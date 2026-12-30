#![allow(dead_code)]

use std::f32::consts::{FRAC_PI_2, TAU};
use std::{sync::OnceLock, time::{Duration, Instant}};

use iced::alignment::{Horizontal, Vertical};
use iced::widget::canvas::{self, path::Arc, Frame, Geometry, LineCap, Path, Stroke};
use iced::widget::{button, column, container, row, text, Space};
use iced::{
    border, gradient, Background, Border, Color, Element, Font, Length, Point, Radians, Rectangle,
    Renderer, Theme,
};

use crate::appearance::DeckPalette;

mod sidebar;
pub use sidebar::PanelMotion;

// Индикатор загрузки делает оборот за 0,8 с, полный цикл столбиков занимает два оборота.
pub fn spinner<'a, M: 'a>(size: f32, color: Color, phase: f32) -> Element<'a, M> {
    canvas::Canvas::new(Spinner { color, phase })
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

struct Spinner {
    color: Color,
    phase: f32,
}

impl<M> canvas::Program<M> for Spinner {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let side = bounds.width.min(bounds.height).max(4.0);
        let stroke_w = (side * 0.13).clamp(1.6, 3.5);
        let radius = (side - stroke_w) * 0.5;
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);

        let track = Path::circle(center, radius);
        frame.stroke(
            &track,
            Stroke::default()
                .with_width(stroke_w)
                .with_color(Color { a: self.color.a * 0.16, ..self.color }),
        );

        let start = self.phase.rem_euclid(1.0) * TAU;
        let end = start + TAU * 0.75;
        let arc = Path::new(|b| {
            b.arc(Arc {
                center,
                radius,
                start_angle: Radians(start),
                end_angle: Radians(end),
            });
        });
        frame.stroke(
            &arc,
            Stroke::default()
                .with_width(stroke_w)
                .with_color(self.color)
                .with_line_cap(LineCap::Round),
        );

        vec![frame.into_geometry()]
    }
}

/// Общий скелетон Deck с независимым от проигрывателя ритмом.
pub fn shimmer_box<'a, M: 'a>(
    width: impl Into<Length>,
    height: impl Into<Length>,
    radius: f32,
    _phase: f32,
    palette: DeckPalette,
) -> Element<'a, M> {
    let tint = |weight: f32| Color::from_rgb(
        palette.base.r + (palette.text_main.r - palette.base.r) * weight,
        palette.base.g + (palette.text_main.g - palette.base.g) * weight,
        palette.base.b + (palette.text_main.b - palette.base.b) * weight,
    );
    let (center, spread) = skeleton_band(animation_elapsed(), false);
    skeleton_box(width.into(), height.into(), radius, FRAC_PI_2, center, spread, tint(0.15), tint(0.2095))
}

pub fn wave_shimmer_box<'a, M: 'a>(
    width: impl Into<Length>,
    height: impl Into<Length>,
    radius: f32,
    _palette: DeckPalette,
) -> Element<'a, M> {
    let (center, spread) = skeleton_band(animation_elapsed(), true);
    skeleton_box(width.into(), height.into(), radius, FRAC_PI_2 - 0.175, center, spread,
        Color::from_rgba(1.0, 1.0, 1.0, 0.05), Color::from_rgba(1.0, 1.0, 1.0, 0.13))
}

fn animation_elapsed() -> Duration {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

fn skeleton_band(elapsed: Duration, wave: bool) -> (f32, f32) {
    let duration = if wave { 1_300_000 } else { 1_500_000 };
    let phase = (elapsed.as_micros() % duration) as f32 / duration as f32;
    if wave {
        let eased = cubic_bezier(phase, 0.42, 0.0, 0.58, 1.0);
        (0.5 * (phase + eased), 0.44)
    } else {
        (1.0 - phase, 0.5)
    }
}

fn shimmer_weight(offset: f32, center: f32, spread: f32) -> f32 {
    let dist = (offset - center).rem_euclid(1.0);
    let wrapped = dist.min(1.0 - dist);
    (1.0 - wrapped / spread.clamp(1e-4, 0.5)).clamp(0.0, 1.0)
}

fn shimmer_stops(center: f32, spread: f32) -> ([(f32, f32); 5], usize) {
    let spread = spread.clamp(1e-4, 0.5);
    let mut offsets = [
        0.0,
        (center - spread).rem_euclid(1.0),
        center.rem_euclid(1.0),
        (center + spread).rem_euclid(1.0),
        1.0,
    ];
    offsets.sort_by(f32::total_cmp);
    let mut stops = [(0.0, 0.0); 5];
    let mut len = 0;
    for offset in offsets {
        if len == 0 || offset - stops[len - 1].0 > 1e-4 {
            stops[len] = (offset, shimmer_weight(offset, center, spread));
            len += 1;
        }
    }
    stops[len - 1] = (1.0, shimmer_weight(1.0, center, spread));
    (stops, len)
}

fn skeleton_box<'a, M: 'a>(
    width: Length, height: Length, radius: f32, angle: f32,
    center: f32, spread: f32, base: Color, peak: Color,
) -> Element<'a, M> {
    let (stops, len) = shimmer_stops(center, spread);
    let grad = stops[..len].iter().fold(
        gradient::Linear::new(Radians(angle)),
        |grad, &(offset, t)| {
            grad.add_stop(offset, Color::from_rgba(
                base.r + (peak.r - base.r) * t,
                base.g + (peak.g - base.g) * t,
                base.b + (peak.b - base.b) * t,
                base.a + (peak.a - base.a) * t,
            ))
        },
    );
    container(Space::new().width(Length::Fill).height(Length::Fill))
        .width(width)
        .height(height)
        .style(move |_| container::Style {
            background: Some(Background::Gradient(iced::Gradient::Linear(grad))),
            border: border::rounded(radius),
            ..Default::default()
        })
        .into()
}

#[test]
fn skeleton_bands_have_independent_periods_and_directions() {
    let zero = Duration::ZERO;
    assert_eq!(skeleton_band(zero, false), skeleton_band(Duration::from_millis(1500), false));
    assert_eq!(skeleton_band(zero, true), skeleton_band(Duration::from_millis(1300), true));
    assert!(skeleton_band(Duration::from_millis(200), false).0 < skeleton_band(zero, false).0);
    assert!(skeleton_band(Duration::from_millis(200), true).0 > skeleton_band(zero, true).0);
    assert!((skeleton_band(Duration::from_millis(650), true).0 - 0.5).abs() < 0.001);
}

#[test]
fn shimmer_is_immediately_visible_and_moving_at_any_phase() {
    for (wave, period_ms) in [(false, 1500u64), (true, 1300u64)] {
        for step in 0..60 {
            let ms = period_ms * step / 60;
            let (center, spread) = skeleton_band(Duration::from_millis(ms), wave);
            let (stops, len) = shimmer_stops(center, spread);
            let slice = &stops[..len];
            assert!((2..=8).contains(&len));
            assert_eq!(slice[0].0, 0.0);
            assert_eq!(slice[len - 1].0, 1.0);
            assert!(slice.windows(2).all(|w| w[0].0 < w[1].0));
            assert!((slice[0].1 - slice[len - 1].1).abs() < 1e-4);
            let min_w = slice.iter().map(|s| s.1).fold(f32::INFINITY, f32::min);
            let max_w = slice.iter().map(|s| s.1).fold(f32::NEG_INFINITY, f32::max);
            assert!(min_w <= 0.01 && max_w >= 0.99);
            let (next, _) = skeleton_band(Duration::from_millis(ms + 50), wave);
            let delta = if wave { (next - center).rem_euclid(1.0) } else { (center - next).rem_euclid(1.0) };
            assert!(delta > 0.01 && delta < 0.2);
        }
        let (end_c, spread) = skeleton_band(Duration::from_millis(period_ms - 1), wave);
        let (start_c, _) = skeleton_band(Duration::ZERO, wave);
        for x in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert!((shimmer_weight(x, end_c, spread) - shimmer_weight(x, start_c, spread)).abs() < 0.01);
        }
    }
}

#[test]
fn shimmer_stops_match_cyclic_profile() {
    for (center, spread) in [(0.0, 0.5), (0.1, 0.44), (0.5, 0.44), (0.9, 0.44), (1.0, 0.5)] {
        let (stops, len) = shimmer_stops(center, spread);
        for i in 0..=20 {
            let x = i as f32 / 20.0;
            let seg = stops[..len].windows(2).find(|w| x >= w[0].0 && x <= w[1].0).unwrap();
            let frac = (x - seg[0].0) / (seg[1].0 - seg[0].0);
            let interp = seg[0].1 + (seg[1].1 - seg[0].1) * frac;
            assert!((interp - shimmer_weight(x, center, spread)).abs() < 1e-4);
        }
    }
}

const VISUALIZER_REF_SIZE: f32 = 14.0;
const VISUALIZER_BAR_WIDTH: f32 = 3.0;
const VISUALIZER_BAR_GAP: f32 = 2.0;
const VISUALIZER_BAR_MIN_HEIGHT: f32 = 3.0;
const VISUALIZER_BAR_RADIUS: f32 = 2.0;
const VISUALIZER_CYCLE_SECONDS: f32 = 1.6;
const VISUALIZER_MIN_SCALE: f32 = 0.2;
const VISUALIZER_BARS: [(f32, f32); 3] = [(0.4, 0.1), (1.0, -0.4), (0.6, 0.2)];

pub fn visualizer_bars<'a, M: 'a>(size: f32, color: Color) -> Element<'a, M> {
    canvas::Canvas::new(VisualizerBars { color })
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

fn visualizer_bar_scale(phase: f32, delay_seconds: f32) -> f32 {
    let local_phase = (phase - delay_seconds / VISUALIZER_CYCLE_SECONDS).rem_euclid(1.0);
    let progress = if local_phase < 0.5 {
        local_phase * 2.0
    } else {
        (1.0 - local_phase) * 2.0
    };
    let eased = cubic_bezier(progress, 0.42, 0.0, 0.58, 1.0).clamp(0.0, 1.0);
    VISUALIZER_MIN_SCALE + (1.0 - VISUALIZER_MIN_SCALE) * eased
}

fn visualizer_bar_height(
    phase: f32,
    height_ratio: f32,
    delay_seconds: f32,
    bounds_height: f32,
) -> f32 {
    let base_ref_height = (VISUALIZER_REF_SIZE * height_ratio).max(VISUALIZER_BAR_MIN_HEIGHT);
    let base_height = base_ref_height * (bounds_height / VISUALIZER_REF_SIZE);
    base_height * visualizer_bar_scale(phase, delay_seconds)
}

struct VisualizerBars {
    color: Color,
}

impl<M> canvas::Program<M> for VisualizerBars {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return vec![frame.into_geometry()];
        }

        let scale_x = bounds.width / VISUALIZER_REF_SIZE;
        let scale_y = bounds.height / VISUALIZER_REF_SIZE;
        let bar_w = VISUALIZER_BAR_WIDTH * scale_x;
        let gap = VISUALIZER_BAR_GAP * scale_x;
        let total_w = bar_w * VISUALIZER_BARS.len() as f32
            + gap * (VISUALIZER_BARS.len() as f32 - 1.0);
        let start_x = (bounds.width - total_w) * 0.5;
        let base_radius = VISUALIZER_BAR_RADIUS * scale_x.min(scale_y);

        // Виртуальная строка поиска переиспользуется между кадрами, поэтому время берем при рисовании.
        let phase = (animation_elapsed().as_secs_f64() / f64::from(VISUALIZER_CYCLE_SECONDS)).fract() as f32;
        for (i, &(height_ratio, delay_seconds)) in VISUALIZER_BARS.iter().enumerate() {
            let bar_h = visualizer_bar_height(
                phase,
                height_ratio,
                delay_seconds,
                bounds.height,
            )
            .clamp(0.0, bounds.height);
            if !bar_h.is_finite() || bar_h <= 0.0 {
                continue;
            }
            let x = start_x + i as f32 * (bar_w + gap);
            let y = bounds.height - bar_h;
            let radius = base_radius.min(bar_w * 0.5).min(bar_h * 0.5).max(0.0);
            let bar = Path::rounded_rectangle(
                Point::new(x, y),
                iced::Size::new(bar_w, bar_h),
                border::Radius::from(radius),
            );
            frame.fill(&bar, self.color);
        }

        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod visualizer_bars_tests {
    use super::*;

    #[test]
    fn bar_heights_at_ends_and_wrap_continuity() {
        let bounds_height = 14.0;
        let eps = 1e-4;

        for &(height_ratio, delay_seconds) in &VISUALIZER_BARS {
            let min_phase = (delay_seconds / VISUALIZER_CYCLE_SECONDS).rem_euclid(1.0);
            let max_phase = (min_phase + 0.5).rem_euclid(1.0);
            let expected_max =
                (VISUALIZER_REF_SIZE * height_ratio).max(VISUALIZER_BAR_MIN_HEIGHT);
            let expected_min = expected_max * VISUALIZER_MIN_SCALE;

            let min_h =
                visualizer_bar_height(min_phase, height_ratio, delay_seconds, bounds_height);
            let max_h =
                visualizer_bar_height(max_phase, height_ratio, delay_seconds, bounds_height);

            assert!((min_h - expected_min).abs() < 1e-4);
            assert!((max_h - expected_max).abs() < 1e-4);

            let at_zero = visualizer_bar_height(0.0, height_ratio, delay_seconds, bounds_height);
            let at_one = visualizer_bar_height(1.0, height_ratio, delay_seconds, bounds_height);
            let before_wrap =
                visualizer_bar_height(1.0 - eps, height_ratio, delay_seconds, bounds_height);
            let after_wrap =
                visualizer_bar_height(eps, height_ratio, delay_seconds, bounds_height);

            assert!((at_zero - at_one).abs() < 1e-5);
            assert!((before_wrap - at_zero).abs() < 1e-2);
            assert!((after_wrap - at_zero).abs() < 1e-2);
        }
    }
}

pub fn blend(from: Color, to: Color, t: f32) -> Color {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Color::from_rgba(mix(from.r, to.r), mix(from.g, to.g), mix(from.b, to.b), mix(from.a, to.a))
}

// Ширина обеих панелей в Electron использует cubic-bezier(0.4, 0, 0.2, 1).
pub fn panel_ease(t: f32) -> f32 {
    if t <= 0.0 || t >= 1.0 {
        return t.clamp(0.0, 1.0);
    }
    let mut x = t;
    for _ in 0..5 {
        let error = ((1.6 * x - 1.8) * x + 1.2) * x - t;
        x = (x - error / ((4.8 * x - 3.6) * x + 1.2)).clamp(0.0, 1.0);
    }
    x * x * (3.0 - 2.0 * x)
}

#[derive(Default)]
pub struct Motion {
    start: Option<std::time::Instant>,
    from: f32,
    target: f32,
    pub value: f32,
}

impl Motion {
    pub fn at(value: f32) -> Self {
        Self { from: value, value, target: value, start: None }
    }

    pub fn step(&mut self, now: std::time::Instant, target: f32, duration: f32) -> bool {
        self.step_with(now, target, duration, panel_ease)
    }

    pub fn step_with(
        &mut self,
        now: std::time::Instant,
        target: f32,
        duration: f32,
        ease: impl Fn(f32) -> f32,
    ) -> bool {
        if self.target != target {
            self.start = Some(now);
            self.target = target;
            self.from = self.value;
        }
        let Some(start) = self.start else { return false };
        let t = now.saturating_duration_since(start).as_secs_f32() / duration.max(0.001);
        if t >= 1.0 || duration <= 0.0 {
            self.value = target;
            self.start = None;
            false
        } else {
            self.value = self.from + (self.target - self.from) * ease(t);
            true
        }
    }
}
pub fn css_ease(t: f32) -> f32 {
    cubic_bezier(t, 0.25, 0.10, 0.25, 1.0)
}

pub fn nav_ease(t: f32) -> f32 {
    cubic_bezier(t, 0.22, 1.0, 0.36, 1.0)
}

pub fn dropdown_ease(t: f32) -> f32 {
    cubic_bezier(t, 0.16, 1.0, 0.3, 1.0)
}

pub fn icon_ease(t: f32) -> f32 {
    cubic_bezier(t, 0.4, 0.0, 0.2, 1.0)
}

pub fn reaction_ease(t: f32) -> f32 {
    cubic_bezier(t, 0.175, 0.885, 0.32, 1.275)
}

pub fn route_ease(t: f32) -> f32 {
    cubic_bezier(t, 0.45, 0.0, 0.55, 1.0)
}

pub(crate) fn cubic_bezier(t: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let curve = |u: f32, a: f32, b: f32| {
        let v = 1.0 - u;
        3.0 * v * v * u * a + 3.0 * v * u * u * b + u * u * u
    };
    if t <= 0.0 || t >= 1.0 {
        return t.clamp(0.0, 1.0);
    }
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..12 {
        let mid = (low + high) * 0.5;
        if curve(mid, x1, x2) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    curve((low + high) * 0.5, y1, y2)
}

#[test]
fn player_curves_preserve_endpoints_and_reaction_overshoot() {
    for ease in [css_ease, icon_ease, reaction_ease] {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
    }
    assert!(icon_ease(0.5) > 0.5);
    assert!(reaction_ease(0.75) > 1.0);
}


const SETTINGS_SWITCH_SECONDS: f32 = 0.3;
const SETTINGS_PICKER_SECONDS: f32 = 0.2;

struct Switch(bool, DeckPalette);

impl<M> canvas::Program<M> for Switch {
    type State = Option<Motion>;

    fn update(&self, state: &mut Self::State, event: &canvas::Event, _: Rectangle, _: iced::mouse::Cursor)
        -> Option<canvas::Action<M>>
    {
        if let canvas::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let target = f32::from(self.0);
            let motion = state.get_or_insert_with(|| Motion::at(target));
            let duration = if crate::animations_enabled() { SETTINGS_SWITCH_SECONDS } else { 0.0 };
            if motion.step_with(*now, target, duration, css_ease) {
                return Some(canvas::Action::request_redraw());
            }
        }
        None
    }

    fn draw(&self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle,
        _: iced::mouse::Cursor) -> Vec<Geometry>
    {
        let p = self.1;
        let t = state.as_ref().map_or(f32::from(self.0), |m| m.value);
        let mut frame = Frame::new(renderer, bounds.size());
        let track = Path::rounded_rectangle(Point::new(0.5, 0.5), iced::Size::new(43.0, 19.0), 9.5.into());
        frame.fill(&track, blend(Color::from_rgba(1.0, 1.0, 1.0, 0.10), p.accent, t));
        frame.stroke(&track, Stroke::default().with_width(1.0).with_color(blend(p.border_subtle, p.accent, t)));
        frame.fill(&Path::circle(Point::new(10.0 + 24.0 * t, 10.0), 7.0), blend(p.text_dim, p.on_accent, t));
        vec![frame.into_geometry()]
    }
}

pub fn pill_switch<'a, M: Clone + 'a>(checked: bool, p: DeckPalette, on_toggle: M) -> Element<'a, M> {
    button(canvas::Canvas::new(Switch(checked, p)).width(44).height(20))
        .padding(0)
        .style(|_, _| button::Style::default())
        .on_press(on_toggle)
        .into()
}

pub fn settings_picker_chrome<'a, M: 'a>(
    width: f32,
    height: f32,
    palette: DeckPalette,
) -> Element<'a, M> {
    canvas::Canvas::new(SettingsPickerChrome(palette))
        .width(width)
        .height(height)
        .into()
}

struct SettingsPickerChrome(DeckPalette);

impl<M> canvas::Program<M> for SettingsPickerChrome {
    type State = Motion;

    fn update(
        &self,
        motion: &mut Motion,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        let hovered = f32::from(cursor.land().is_over(bounds));
        if let canvas::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let duration = if crate::animations_enabled() { SETTINGS_PICKER_SECONDS } else { 0.0 };
            if motion.step_with(*now, hovered, duration, css_ease) {
                return Some(canvas::Action::request_redraw());
            }
        } else if motion.target != hovered {
            return Some(canvas::Action::request_redraw());
        }
        None
    }

    fn draw(
        &self,
        motion: &Motion,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let p = self.0;
        let mut frame = Frame::new(renderer, bounds.size());
        let background = Path::rounded_rectangle(
            Point::new(0.5, 0.5),
            iced::Size::new(bounds.width - 1.0, bounds.height - 1.0),
            3.0.into(),
        );
        let hover_fill = Color::from_rgba(1.0, 1.0, 1.0, 0.05);
        frame.fill(&background, blend(p.mantle, hover_fill, motion.value));
        frame.stroke(
            &background,
            Stroke::default()
                .with_width(1.0)
                .with_color(blend(p.border_subtle, p.accent, motion.value)),
        );
        const CHEVRON_SIDE: f32 = 16.0;
        const CHEVRON_SCALE: f32 = CHEVRON_SIDE / 24.0;
        let left = bounds.width - 1.0 - 16.0 - CHEVRON_SIDE;
        let top = ((bounds.height - CHEVRON_SIDE) * 0.5).floor();
        let point = |x, y| Point::new(left + x * CHEVRON_SCALE, top + y * CHEVRON_SCALE);
        let chevron = Path::new(|path| {
            path.move_to(point(6.0, 9.0));
            path.line_to(point(12.0, 15.0));
            path.line_to(point(18.0, 9.0));
        });
        frame.stroke(
            &chevron,
            Stroke::default()
                .with_width(2.0 * CHEVRON_SCALE)
                .with_color(Color::from_rgb8(0x89, 0xb4, 0xfa))
                .with_line_cap(LineCap::Round)
                .with_line_join(canvas::LineJoin::Round),
        );
        vec![frame.into_geometry()]
    }
}

#[test]
fn settings_control_motion_follows_css_ease_and_can_snap() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    for seconds in [SETTINGS_SWITCH_SECONDS, SETTINGS_PICKER_SECONDS] {
        let mut motion = Motion::at(0.0);
        assert!(motion.step_with(now, 1.0, seconds, css_ease));
        let middle = now + Duration::from_secs_f32(seconds * 0.5);
        assert!(motion.step_with(middle, 1.0, seconds, css_ease));
        assert!((motion.value - 0.8024).abs() < 0.001);
        assert!(!motion.step_with(middle, 0.0, 0.0, css_ease));
        assert_eq!(motion.value, 0.0);
    }
}

#[test]
fn panel_motion_reverses_without_jumping_and_finishes_on_time() {
    use std::time::{Duration, Instant};
    let now = Instant::now();
    let mut motion = Motion::at(212.0);
    assert!(motion.step(now, 58.0, 0.3));
    let middle = now + Duration::from_millis(150);
    assert!(motion.step(middle, 58.0, 0.3));
    let width = motion.value;
    assert!((width - 92.56).abs() < 0.2);
    motion.step(middle, 212.0, 0.3);
    assert_eq!(motion.value, width);
    assert!(!motion.step(middle + Duration::from_millis(300), 212.0, 0.3));
    assert_eq!(motion.value, 212.0);
}

fn deck_card_content<'a, M: 'a>(label: &'a str, status: &'a str, color: Color) -> Element<'a, M> {
    row![
        text(label).size(16).color(color).width(Length::Fill),
        text(status).size(16).color(color).font(Font {
            weight: iced::font::Weight::Bold, ..Font::DEFAULT
        }),
    ]
    .spacing(16)
    .align_y(Vertical::Center)
    .width(Length::Fill)
    .into()
}

fn card_colors(p: DeckPalette, checked: bool, hot: bool) -> (Background, Border) {
    let bg = if checked {
        p.row_highlight(true)
    } else {
        p.scrim_panel()
    };
    (Background::Color(bg), border::rounded(3).width(1).color(if checked || hot { p.accent } else { p.text_dim }))
}

pub fn toggle_card<'a, M: Clone + 'a>(
    label: &'a str, on_label: &'a str, off_label: &'a str,
    checked: bool, p: DeckPalette, on_toggle: M,
) -> Element<'a, M> {
    let color = if checked { p.accent } else { p.text_main };
    let content = deck_card_content(label, if checked { on_label } else { off_label }, color);
    button(container(content).height(47).align_y(Vertical::Center))
        .width(Length::Fill).padding([0, 17])
        .style(move |_, status| {
            let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let (background, border) = card_colors(p, checked, hot);
            button::Style { background: Some(background), text_color: color, border, ..Default::default() }
        })
        .on_press(on_toggle)
        .into()
}

/// Square cover + fixed 34px two-line caption skeleton card matching Deck Home/Library shelves.
pub fn card_skeleton<'a, M: 'a>(width: f32, phase: f32, palette: DeckPalette) -> Element<'a, M> {
    let caption = container(
        column![
            shimmer_box(
                Length::Fixed((width * 0.78).max(40.0)),
                Length::Fixed(12.0),
                4.0,
                phase + 0.08,
                palette,
            ),
            shimmer_box(
                Length::Fixed((width * 0.52).max(28.0)),
                Length::Fixed(10.0),
                4.0,
                phase + 0.16,
                palette,
            ),
        ]
        .spacing(2.0)
        .width(Length::Fixed(width)),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(34.0))
    .align_y(Vertical::Top);

    column![
        shimmer_box(Length::Fixed(width), Length::Fixed(width), 5.0, phase, palette),
        caption,
    ]
    .spacing(6.0)
    .width(Length::Fixed(width))
    .into()
}

/// Horizontal track row skeleton with exact column metrics for zero-shift loading.
#[allow(clippy::too_many_arguments)]
pub fn track_row_skeleton_ex<'a, M: 'a>(
    row_height: f32,
    thumb_size: f32,
    thumb_radius: f32,
    index_slot_w: f32,
    album_w: f32,
    right_w: f32,
    gap: f32,
    pad_x: f32,
    phase: f32,
    palette: DeckPalette,
) -> Element<'a, M> {
    let mut r = iced::widget::Row::new()
        .spacing(gap)
        .align_y(Vertical::Center)
        .width(Length::Fill);

    if index_slot_w > 0.0 {
        r = r.push(
            container(shimmer_box(
                Length::Fixed(14.0_f32.min(index_slot_w)),
                Length::Fixed(10.0),
                3.0,
                phase,
                palette,
            ))
            .width(Length::Fixed(index_slot_w))
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center),
        );
    }

    if thumb_size > 0.0 {
        r = r.push(shimmer_box(
            Length::Fixed(thumb_size),
            Length::Fixed(thumb_size),
            thumb_radius,
            phase + 0.03,
            palette,
        ));
    }

    r = r.push(
        column![
            row![
                shimmer_box(Length::FillPortion(62), Length::Fixed(11.0), 4.0, phase + 0.06, palette),
                Space::new().width(Length::FillPortion(38)),
            ]
            .width(Length::Fill),
            row![
                shimmer_box(Length::FillPortion(42), Length::Fixed(9.0), 4.0, phase + 0.12, palette),
                Space::new().width(Length::FillPortion(58)),
            ]
            .width(Length::Fill),
        ]
        .spacing(5.0)
        .width(Length::Fill),
    );

    if album_w > 0.0 {
        let bar_w = (album_w * 0.62).clamp(24.0_f32.min(album_w), album_w);
        r = r.push(
            container(shimmer_box(
                Length::Fixed(bar_w),
                Length::Fixed(11.0),
                4.0,
                phase + 0.15,
                palette,
            ))
            .width(Length::Fixed(album_w))
            .align_y(Vertical::Center),
        );
    }

    if right_w > 0.0 {
        r = r.push(
            container(shimmer_box(
                Length::Fixed(32.0_f32.min(right_w)),
                Length::Fixed(10.0),
                4.0,
                phase + 0.18,
                palette,
            ))
            .width(Length::Fixed(right_w))
            .align_x(Horizontal::Right)
            .align_y(Vertical::Center),
        );
    }

    container(r)
        .width(Length::Fill)
        .height(Length::Fixed(row_height))
        .padding(iced::Padding {
            top: 0.0,
            right: pad_x,
            bottom: 0.0,
            left: pad_x,
        })
        .align_y(Vertical::Center)
        .into()
}

/// Horizontal track row skeleton matching Deck 50px-54px rows.
pub fn track_row_skeleton<'a, M: 'a>(
    height: f32,
    phase: f32,
    palette: DeckPalette,
) -> Element<'a, M> {
    let thumb = (height - 12.0).clamp(24.0, 42.0);
    track_row_skeleton_ex(height, thumb, 4.0, 0.0, 0.0, 34.0, 10.0, 8.0, phase, palette)
}
