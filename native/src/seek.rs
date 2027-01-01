use iced::advanced::{
    layout::{self, Layout},
    renderer::{self, Renderer as _},
    widget::{operation::{self, Focusable}, tree, Id, Tree, Widget},
    Clipboard, Shell,
};
use iced::{border, keyboard, Element, Length};
use iced::{alignment, mouse, touch, Color, Point, Rectangle, Renderer, Size, Theme};
use iced::widget::{canvas::{self, Action, Event, Frame, Geometry, Path}, image::Handle};
use std::time::{Duration, Instant};
use crate::{anim, appearance::DeckPalette, Message};

const NYAN_WIDTH: f32 = 34.0;
const NYAN_HEIGHT: f32 = 21.0;
const NYAN_TAIL_OVERLAP: f32 = 8.0;
const NYAN_STRIPES: [(u8, u8, u8); 6] = [
    (0xff, 0x00, 0x00),
    (0xff, 0x99, 0x00),
    (0xff, 0xff, 0x00),
    (0x33, 0xff, 0x00),
    (0x00, 0x99, 0xff),
    (0x66, 0x33, 0xff),
];
const NYAN_STRIPE_EDGES: [f32; NYAN_STRIPES.len() + 1] = [0.0, 0.165, 0.33, 0.50, 0.66, 0.835, 1.0];

const DEFAULT_FILL: Color = Color::from_rgb8(0xdc, 0xdc, 0xdc);
const LOOP_ACCENT: Color = Color::from_rgb8(0xa6, 0xd5, 0xc6);
const TRACK_BG: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.14);
const IDLE_SEAM_BG: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.08);
pub const RAIL_HEIGHT: u32 = 22;

#[derive(Default)]
struct RailFocus {
    focused: bool,
    visible: bool,
    pointer_focus: bool,
}

impl Focusable for RailFocus {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) {
        self.focused = true;
        self.visible = !std::mem::take(&mut self.pointer_focus);
    }
    fn unfocus(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Debug)]
pub enum RailKind {
    Seek,
    Volume,
}

impl RailKind {
    pub fn id(self) -> Id {
        Id::new(match self {
            Self::Seek => "player-seek",
            Self::Volume => "player-volume",
        })
    }
}

pub struct FocusRail<'a> {
    canvas: Element<'a, Message>,
    value: Option<(f64, f64)>,
    dragging: bool,
    focus_color: Color,
    kind: RailKind,
}

impl<'a> FocusRail<'a> {
    pub fn new(
        canvas: Element<'a, Message>,
        value: Option<(f64, f64)>,
        dragging: bool,
        focus_color: Color,
        kind: RailKind,
    ) -> Self {
        Self { canvas, value, dragging, focus_color, kind }
    }
}

impl Widget<Message, Theme, Renderer> for FocusRail<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<RailFocus>() }
    fn state(&self) -> tree::State { tree::State::new(RailFocus::default()) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.canvas)] }
    fn size(&self) -> Size<Length> { self.canvas.as_widget().size() }

    fn diff(&self, tree: &mut Tree) {
        tree.children[0].diff(&self.canvas);
        if self.value.is_none() {
            tree.state.downcast_mut::<RailFocus>().unfocus();
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.canvas.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self, tree: &mut Tree, layout: Layout<'_>, _: &Renderer, operation: &mut dyn operation::Operation,
    ) {
        if self.value.is_some() {
            operation.focusable(Some(&self.kind.id()), layout.bounds(), tree.state.downcast_mut::<RailFocus>());
        }
    }

    fn update(
        &mut self, tree: &mut Tree, event: &iced::Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let focused = tree.state.downcast_mut::<RailFocus>();
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            if cursor.is_over(layout.bounds()) && self.value.is_some() && !shell.is_event_captured() {
                focused.pointer_focus = true;
                shell.publish(Message::FocusPlayerRail(self.kind));
            } else {
                focused.unfocus();
            }
        }

        if let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event {
            if let Some((position, duration)) = self.value.filter(|_| {
                focused.is_focused() && !self.dragging && !shell.is_event_captured()
                    && !modifiers.intersects(keyboard::Modifiers::CTRL | keyboard::Modifiers::ALT | keyboard::Modifiers::LOGO)
            }) {
                if let Some(target) = keyboard_slider_target(key.as_ref(), position, duration) {
                    focused.visible = true;
                    shell.publish(match self.kind {
                        RailKind::Seek => Message::Seek(target),
                        RailKind::Volume => Message::VolumeBy(target as f32 - position as f32),
                    });
                    shell.capture_event();
                    return;
                }
            }
        }
        self.canvas.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn draw(
        &self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.canvas.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        if tree.state.downcast_ref::<RailFocus>().visible {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds().shrink(1.0),
                    border: border::rounded(4).width(1.0).color(self.focus_color),
                    ..Default::default()
                },
                Color::TRANSPARENT,
            );
        }
    }

    fn mouse_interaction(
        &self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.canvas.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
}

fn keyboard_slider_target(key: keyboard::Key<&str>, position: f64, duration: f64) -> Option<f64> {
    use keyboard::{key::Named, Key::Named as Key};
    let position = match key {
        Key(Named::ArrowLeft | Named::ArrowDown) => position - duration * 0.01,
        Key(Named::ArrowRight | Named::ArrowUp) => position + duration * 0.01,
        Key(Named::Home) => 0.0,
        Key(Named::End) => duration,
        _ => return None,
    };
    Some(position.clamp(0.0, duration))
}

pub struct Rail<'a> {
    pub position: f64,
    pub sample_time: Option<Instant>,
    pub redraw_interval: Option<Duration>,
    pub duration: Option<f64>,
    pub buffered: Option<(f64, f64)>,
    pub interactive: bool,
    pub cat: Option<&'a Handle>,
    pub generation: u64,
    pub seek_nonce: u64,
    pub loop_range: Option<(f64, f64)>,
    pub seeking: bool,
    pub anim_phase: f32,
    pub deck: Option<(DeckPalette, bool)>,
}

#[derive(Default)]
pub struct Drag {
    active: Option<SeekPointer>,
    marker: Option<LoopMarker>,
    drag_ratio: Option<f32>,
    hovered: bool,
    hover_second: Option<u64>,
    resume_hover: bool,
    hover: HoverFill,
    buffer: BufferFill,
    last_gen: u64,
}

#[derive(Default)]
struct BufferFill {
    key: (u64, u64),
    width: anim::Motion,
}

impl BufferFill {
    fn step(&mut self, now: std::time::Instant, key: (u64, u64), range: Option<(f32, f32)>) -> bool {
        if self.key != key || range.is_none() {
            self.key = key;
            self.width = anim::Motion::default();
        }
        let Some((start, end)) = range else { return false; };
        let duration = if crate::animations_enabled() { 0.3 } else { 0.0 };
        self.width.step_with(now, end - start, duration, anim::css_ease)
    }

    fn width(&self, key: (u64, u64), width: f32) -> f32 {
        if self.key == key { self.width.value.clamp(0.0, width) } else { 0.0 }
    }
}

fn buffer_ratios(range: Option<(f64, f64)>, duration: Option<f64>) -> Option<(f32, f32)> {
    let (start, end) = range?;
    let duration = duration.filter(|duration| duration.is_finite() && *duration > 0.0)?;
    if !start.is_finite() || !end.is_finite() {
        return None;
    }
    let start = (start / duration).clamp(0.0, 1.0) as f32;
    let end = (end / duration).clamp(0.0, 1.0) as f32;
    (start < end).then_some((start, end))
}

fn visible_buffer_span(
    range: Option<(f64, f64)>,
    duration: Option<f64>,
    progress: f32,
    active: bool,
) -> Option<(f32, f32)> {
    if !active {
        return None;
    }
    let (start, end) = buffer_ratios(range, duration)?;
    // Не рисуем оторванный сегмент буфера справа от ползунка (например, при отмотке назад).
    if start > progress + 0.015 || end <= progress {
        return None;
    }
    Some((start.max(progress), end))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeekPointer {
    Mouse,
    Touch(touch::Finger),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMarker {
    A,
    B,
}

impl LoopMarker {
    pub fn move_range(self, (a, b): (f64, f64), position: f64, duration: f64) -> (f64, f64) {
        const MIN_RANGE: f64 = 0.5;
        let max_b = (duration - 0.3).max(0.0);
        match self {
            Self::A => (position.clamp(0.0, (b - MIN_RANGE).max(0.0)), b),
            Self::B => (a, position.clamp((a + MIN_RANGE).min(max_b), max_b)),
        }
    }
}

impl Drag {
    fn sync_generation(&mut self, generation: u64) {
        if self.last_gen != generation {
            self.last_gen = generation;
            self.end_drag();
            self.hovered = false;
            self.hover_second = None;
            self.resume_hover = false;
            self.hover = HoverFill::default();
        }
    }

    fn end_drag(&mut self) {
        self.active = None;
        self.marker = None;
        self.drag_ratio = None;
    }

    fn accepts(&self, pointer: SeekPointer, pressed: bool) -> bool {
        if pressed { self.active.is_none() } else { self.active == Some(pointer) }
    }
}

#[derive(Default)]
struct HoverFill {
    motion: anim::Motion,
    ratio: f32,
}

impl HoverFill {
    fn step(&mut self, now: std::time::Instant, ratio: Option<f32>) -> bool {
        if let Some(ratio) = ratio {
            self.ratio = ratio;
        }
        let duration = if crate::animations_enabled() { 0.1 } else { 0.0 };
        self.motion.step_with(now, f32::from(ratio.is_some()), duration, anim::css_ease)
    }

    fn width(&self, width: f32) -> f32 {
        width * self.ratio
    }

    fn color(&self) -> Color {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08 * self.motion.value)
    }
}

const VOLUME_THUMB_RADIUS: f32 = 5.0;
pub(super) const VOLUME_RAIL_INSET: u32 = 6;

fn volume_track_width(widget_width: f32) -> f32 {
    (widget_width - 2.0 * VOLUME_RAIL_INSET as f32).max(0.0)
}

pub(super) fn volume_ratio(local_x: f32, widget_width: f32) -> f32 {
    let width = volume_track_width(widget_width);
    if width == 0.0 { return 0.0; }
    ((local_x - VOLUME_RAIL_INSET as f32) / width).clamp(0.0, 1.0)
}

fn volume_thumb_x(value: f32, widget_width: f32) -> f32 {
    VOLUME_RAIL_INSET as f32 + value.clamp(0.0, 1.0) * volume_track_width(widget_width)
}

pub struct VolumeRail {
    pub value: f32,
    pub palette: DeckPalette,
}

#[derive(Default)]
pub struct VolumeMotion {
    hover: HoverFill,
    progress: Option<anim::Motion>,
    previous_target: Option<f32>,
    pointer: Option<SeekPointer>,
}

impl canvas::Program<Message> for VolumeRail {
    type State = VolumeMotion;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if state.pointer.is_none() && cursor.is_over(bounds) => {
                state.pointer = Some(SeekPointer::Mouse);
            }
            Event::Touch(touch::Event::FingerPressed { id, position })
                if state.pointer.is_none() && bounds.contains(*position) => {
                state.pointer = Some(SeekPointer::Touch(*id));
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.pointer == Some(SeekPointer::Mouse) => {
                state.pointer = None;
            }
            Event::Touch(touch::Event::FingerLifted { id, .. } | touch::Event::FingerLost { id, .. })
                if state.pointer == Some(SeekPointer::Touch(*id)) => {
                state.pointer = None;
            }
            Event::Window(iced::window::Event::Unfocused) => {
                state.pointer = None;
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let y = match delta {
                    mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => *y,
                };
                if y != 0.0 {
                    return Some(Action::publish(Message::VolumeBy(y.signum() * 0.05)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft)
                if cursor.is_over(bounds) || state.hover.motion.value > 0.0 =>
            {
                return Some(Action::request_redraw());
            }
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                let ratio = cursor.position_over(bounds).map(|pos| volume_ratio(pos.x - bounds.x, bounds.width));
                let hover = state.hover.step(*now, ratio);
                let progress = state.progress.get_or_insert_with(|| anim::Motion::at(self.value));
                let jump = state.previous_target.is_some_and(|previous| (previous - self.value).abs() > 0.03);
                state.previous_target = Some(self.value);
                let duration = if !crate::animations_enabled() || state.pointer.is_some() || jump { 0.0 } else { 0.6 };
                let moving = progress.step_with(*now, self.value, duration, |fraction| fraction);
                return (hover || moving).then(Action::request_redraw);
            }
            _ => {}
        }
        None
    }

    fn draw(&self, state: &Self::State, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor)
        -> Vec<Geometry>
    {
        let mut frame = Frame::new(renderer, bounds.size());
        let rail_y = (bounds.height - 6.0) * 0.5;
        let progress = state.progress.as_ref().map_or(self.value, |motion| motion.value).clamp(0.0, 1.0);
        let inset = VOLUME_RAIL_INSET as f32;
        let track_width = volume_track_width(bounds.width);
        let x = volume_thumb_x(progress, bounds.width);
        let rail = Color { a: self.palette.text_sub.a * 0.44, ..self.palette.text_sub };
        let draw_rail = |frame: &mut Frame, width: f32, color| {
            if width > 0.0 {
                frame.fill(&Path::rounded_rectangle(Point::new(inset, rail_y), Size::new(width, 6.0),
                    (width * 0.5).min(3.0).into()), color);
            }
        };
        draw_rail(&mut frame, track_width, rail);
        draw_rail(&mut frame, state.hover.width(track_width), state.hover.color());
        draw_rail(&mut frame, x - inset, self.palette.accent);
        frame.fill(&Path::circle(Point::new(x, bounds.height * 0.5), VOLUME_THUMB_RADIUS), self.palette.accent);
        vec![frame.into_geometry()]
    }
}

#[test]
fn volume_thumb_stays_inside_canvas_and_matches_pointer_progress() {
    for rail_width in [72.0, 104.0] {
        let width = rail_width + 2.0 * VOLUME_RAIL_INSET as f32;
        for value in [0.0, 0.01, 0.5, 0.99, 1.0] {
            let center = volume_thumb_x(value, width);
            assert!(center - VOLUME_THUMB_RADIUS >= 0.0);
            assert!(center + VOLUME_THUMB_RADIUS <= width);
            assert!((volume_ratio(center, width) - value).abs() < 0.0001);
        }
        assert_eq!(volume_ratio(0.0, width), 0.0);
        assert_eq!(volume_ratio(width, width), 1.0);
    }
}

fn shimmer_span(width: f32, phase: f32) -> (f32, f32) {
    if width <= 0.0 {
        return (0.0, 0.0);
    }
    let band_w = (width * 0.22).clamp(48.0, 180.0).min(width);
    let travel = width + band_w;
    let left = phase.rem_euclid(1.0) * travel - band_w;
    let start = left.max(0.0);
    let end = (left + band_w).min(width);
    (start, (end - start).max(0.0))
}

fn draw_seek_shimmer(f: &mut Frame, w: f32, rail_y: f32, rail_h: f32, phase: f32) {
    let (sx, sw) = shimmer_span(w, phase);
    if sw <= 0.0 {
        return;
    }
    for (inset, alpha) in [(0.0_f32, 0.20_f32), (0.18, 0.38), (0.34, 0.65)] {
        let pad = sw * inset;
        let inner_w = (sw - pad * 2.0).max(0.0);
        if inner_w > 0.0 {
            f.fill_rectangle(
                Point::new(sx + pad, rail_y),
                Size::new(inner_w, rail_h),
                Color { a: alpha, ..LOOP_ACCENT },
            );
        }
    }
}

fn draw_seeking_dot(f: &mut Frame, x: f32, center_y: f32, w: f32, phase: f32) {
    let pulse = 0.5 + 0.5 * (phase.rem_euclid(1.0) * std::f32::consts::TAU).sin();
    let core_r = 4.0 + 1.2 * pulse;
    let halo_r = core_r + 3.0 + 2.5 * pulse;
    let cx = x.clamp(core_r, (w - core_r).max(core_r));
    f.fill(
        &Path::circle(Point::new(cx, center_y), halo_r),
        Color { a: 0.16 + 0.16 * pulse, ..LOOP_ACCENT },
    );
    f.fill(&Path::circle(Point::new(cx, center_y), core_r), LOOP_ACCENT);
}

pub fn display_duration(decoded: Option<f64>, metadata: Option<&str>) -> Option<f64> {
    decoded.filter(|seconds| seconds.is_finite() && *seconds > 0.0).or_else(|| {
        let metadata = metadata?.trim();
        let (prefix, seconds) = metadata.rsplit_once(':')?;
        let seconds = f64::from(seconds.parse::<u32>().ok()?);
        let total = if let Some((hours, minutes)) = prefix.split_once(':') {
            f64::from(hours.parse::<u32>().ok()?) * 3600.0
                + f64::from(minutes.parse::<u32>().ok()?) * 60.0 + seconds
        } else {
            f64::from(prefix.parse::<u32>().ok()?) * 60.0 + seconds
        };
        (total > 0.0).then_some(total)
    })
}

fn rail_progress(position: f64, duration: Option<f64>, drag_ratio: Option<f32>) -> f32 {
    duration.map_or(0.0, |duration| {
        drag_ratio.unwrap_or_else(|| (position / duration).clamp(0.0, 1.0) as f32)
    })
}

fn clamp_ratio(x: f32, bounds: Rectangle) -> f32 {
    ((x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0)
}

fn nyan_nose(progress_x: f32, width: f32) -> f32 {
    let spr_w = width.min(NYAN_WIDTH);
    (progress_x + spr_w * 0.5).clamp(spr_w, width.max(spr_w))
}

fn draw_glow(f: &mut Frame, x: f32, y_top: f32, w: f32, h: f32, color: Color) {
    if w <= 0.0 {
        return;
    }
    for (spread, alpha) in [(3.5_f32, 0.08_f32), (2.0, 0.14), (1.0, 0.22)] {
        f.fill_rectangle(
            Point::new(x, y_top - spread),
            Size::new(w, h + spread * 2.0),
            Color { a: alpha, ..color },
        );
    }
}

pub fn deck_clock(seconds: f64) -> String {
    let seconds = if seconds.is_finite() { seconds as u64 } else { 0 };
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn rail_hit_bounds(bounds: Rectangle, deck: bool) -> Rectangle {
    if deck {
        Rectangle { y: bounds.y + bounds.height - 28.0, height: 28.0, ..bounds }
    } else {
        bounds
    }
}

impl Rail<'_> {
    fn hit_bounds(&self, bounds: Rectangle) -> Rectangle {
        rail_hit_bounds(bounds, self.deck.is_some())
    }

    fn draw_clock(&self, f: &mut Frame, x: f32, y: f32, duration: f64, palette: DeckPalette) {
        let w = f.width();
        let size = (w * 0.011).clamp(13.0, 17.0);
        let duration_mark = deck_clock(duration);
        let elapsed = deck_clock((x / w.max(1.0)) as f64 * duration);
        let label = format!("{elapsed} / {duration_mark}");
        let pill_w = (label.len() as f32 * size * 0.55 + 16.0).min((w - 8.0).max(0.0));
        let pill_h = size * 1.15 + 10.0;
        let left = (x - pill_w * 0.5).clamp(4.0, (w - pill_w - 4.0).max(4.0));
        let top = y - pill_h - 16.0;
        let rect = Path::rounded_rectangle(Point::new(left, top), Size::new(pill_w, pill_h), 3.0.into());
        f.fill(&rect, palette.popover());
        f.stroke(&rect, canvas::Stroke::default().with_color(palette.border).with_width(1.0));
        f.fill_text(canvas::Text {
            content: label,
            position: Point::new(left + pill_w * 0.5, top + pill_h * 0.5),
            color: palette.text_sub,
            size: size.into(),
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Default::default()
        });
    }
}

impl canvas::Program<Message> for Rail<'_> {
    type State = Drag;

    fn update(
        &self,
        state: &mut Drag,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let bounds = self.hit_bounds(bounds);
        state.sync_generation(self.generation);
        let (buffer_redraw, playback_redraw) = if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let dragging = state.last_gen == self.generation && state.active.is_some();
            let position = self.position + self.sample_time.map_or(0.0, |time| time.elapsed().as_secs_f64().min(1.0));
            let progress = rail_progress(position, self.duration, state.drag_ratio.filter(|_| dragging));
            let span = visible_buffer_span(self.buffered, self.duration, progress, !dragging && !self.seeking);
            let buffer = state.buffer.step(*now, (self.generation, self.seek_nonce), span);
            let playback = self.redraw_interval.map(|interval| Action::request_redraw_at(*now + interval));
            (buffer, playback)
        } else {
            (false, None)
        };
        let Some(duration) = self.duration.filter(|d| self.interactive && d.is_finite() && *d > 0.0) else {
            state.end_drag();
            state.resume_hover = false;
            state.hovered = false;
            return state.hover_second.take().map(|_| {
                Action::publish(Message::SeekHover(self.generation, None))
            }).or_else(|| buffer_redraw.then(Action::request_redraw)).or(playback_redraw);
        };

        if matches!(event, Event::Window(iced::window::Event::Unfocused)) {
            state.end_drag();
            state.resume_hover = false;
            state.hovered = false;
            state.hover_second = None;
            return Some(Action::publish(Message::Preview(None)));
        }

        if self.deck.is_some() {
            if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
                let ratio = cursor.position_over(bounds).map(|pos| clamp_ratio(pos.x, bounds));
                let redraw = state.hover.step(*now, ratio);
                if std::mem::take(&mut state.resume_hover) {
                    let second = ratio.map(|ratio| (ratio as f64 * duration) as u64);
                    state.hover_second = second;
                    return Some(Action::publish(Message::SeekHover(self.generation, second)));
                }
                return (redraw || buffer_redraw).then(Action::request_redraw).or(playback_redraw);
            }
        }
        if buffer_redraw {
            return Some(Action::request_redraw());
        }
        if playback_redraw.is_some() {
            return playback_redraw;
        }

        if state.active.is_none() {
            let at = match event {
                Event::Mouse(mouse::Event::CursorMoved { .. }) => Some(cursor.position_over(bounds)),
                Event::Mouse(mouse::Event::CursorLeft) => Some(None),
                _ => None,
            };
            if let Some(at) = at {
                let was_hovered = state.hovered;
                state.hovered = at.is_some();
                let second = if matches!(self.deck, Some((_, false))) {
                    at.map(|point| (clamp_ratio(point.x, bounds) as f64 * duration) as u64)
                } else {
                    None
                };
                if second != state.hover_second {
                    state.hover_second = second;
                    return Some(Action::publish(Message::SeekHover(self.generation, second)));
                }
                return (state.hovered || was_hovered).then(Action::request_redraw);
            }
        }

        // Правый клик задает/снимает границу A-B повтора.
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) = event {
            if cursor.position_over(bounds).is_some() {
                return Some(Action::publish(Message::ToggleLoopPoint).and_capture());
            }
        }

        let (pointer, pressed, moved, released, at) = match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                (SeekPointer::Mouse, true, false, false, cursor.position())
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                (SeekPointer::Mouse, false, true, false, Some(*position))
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                (SeekPointer::Mouse, false, false, true, cursor.position())
            }
            Event::Touch(touch::Event::FingerPressed { id, position }) => {
                (SeekPointer::Touch(*id), true, false, false, Some(*position))
            }
            Event::Touch(touch::Event::FingerMoved { id, position }) => {
                (SeekPointer::Touch(*id), false, true, false, Some(*position))
            }
            Event::Touch(touch::Event::FingerLifted { id, position }) => {
                (SeekPointer::Touch(*id), false, false, true, Some(*position))
            }
            Event::Touch(touch::Event::FingerLost { id, .. }) if state.active == Some(SeekPointer::Touch(*id)) => {
                state.end_drag();
                state.hover_second = None;
                state.hovered = false;
                return Some(Action::publish(Message::Preview(None)));
            }
            _ => return None,
        };
        if !state.accepts(pointer, pressed) {
            return None;
        }

        let ratio = at.map(|p| clamp_ratio(p.x, bounds));
        let seconds = ratio.map(|r| r as f64 * duration);

        if let Some(point) = at.filter(|p| pressed && bounds.contains(*p)) {
            state.active = Some(pointer);
            state.resume_hover = false;
            state.hovered = true;
            state.hover_second = None;
            if let Some(marker) = self.loop_marker_at(point, bounds, duration) {
                state.marker = Some(marker);
                return Some(Action::publish(Message::Preview(None)).and_capture());
            }
        }
        if let Some(marker) = state.marker {
            if released {
                state.end_drag();
                state.hovered = false;
            }
            if let Some(seconds) = seconds.filter(|_| moved) {
                return Some(Action::publish(
                    Message::MoveLoopPoint(self.generation, marker, seconds),
                ).and_capture());
            }
            return Some(Action::request_redraw().and_capture());
        }
        if state.active.is_none() {
            return None;
        }
        if released {
            state.hovered = pointer == SeekPointer::Mouse && cursor.is_over(bounds);
            state.resume_hover = state.hovered && matches!(self.deck, Some((_, false)));
            state.hover_second = None;
            let final_ratio = ratio.or(state.drag_ratio);
            state.end_drag();
            let message = final_ratio.map_or(Message::Preview(None), |ratio| Message::Seek(ratio as f64 * duration));
            return Some(Action::publish(message).and_capture());
        }
        if pressed || moved {
            state.drag_ratio = ratio;
            return Some(Action::publish(Message::Preview(seconds)).and_capture());
        }
        None
    }

    fn draw(
        &self,
        state: &Drag,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, bounds.size());
        let w = f.width();
        let h = f.height();
        let duration = self.duration.filter(|duration| duration.is_finite() && *duration > 0.0);
        let dragging = duration.is_some() && state.last_gen == self.generation && state.active.is_some();
        let hit_bounds = self.hit_bounds(bounds);
        let hovered = self.interactive && duration.is_some() && (dragging || cursor.is_over(hit_bounds));
        let palette = self.deck.map(|(palette, _)| palette);
        let track_bg = palette.map_or(TRACK_BG, |p| Color { a: p.text_sub.a * 0.44, ..p.text_sub });
        let fill = palette.map_or(DEFAULT_FILL, |p| p.accent);
        let center_y = hit_bounds.center_y() - bounds.y;

        let rail_h = if palette.is_some() { 4.0 } else if hovered || self.seeking { 4.5 } else { 3.0 };
        let rail_y = (center_y - rail_h * 0.5).max(0.0);
        if duration.is_none() && (palette.is_none() || self.cat.is_none()) {
            if palette.is_some() {
                f.fill_rectangle(Point::new(0.0, rail_y), Size::new(w, rail_h), track_bg);
            } else {
                f.fill_rectangle(Point::new(0.0, center_y - 1.0), Size::new(w, 2.0), IDLE_SEAM_BG);
            }
            if self.seeking {
                draw_seek_shimmer(&mut f, w, rail_y, rail_h, self.anim_phase);
            }
            return vec![f.into_geometry()];
        }
        f.fill_rectangle(Point::new(0.0, rail_y), Size::new(w, rail_h), track_bg);

        let drag_ratio = state.drag_ratio.filter(|_| dragging);
        let position = self.position + self.sample_time.map_or(0.0, |time| time.elapsed().as_secs_f64().min(1.0));
        let progress = rail_progress(position, duration, drag_ratio);
        let x = w * progress;

        if let Some((start, end)) = visible_buffer_span(self.buffered, duration, progress, !dragging && !self.seeking) {
            let width = state.buffer.width((self.generation, self.seek_nonce), end - start) * w;
            if width > 0.0 {
                f.fill_rectangle(Point::new(start * w, rail_y), Size::new(width, rail_h),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.15));
            }
        }

        // Превью позиции при наведении или перетаскивании.
        let hover_x = if dragging {
            Some(x)
        } else if hovered {
            cursor.position_in(hit_bounds).map(|p| p.x.clamp(0.0, w))
        } else {
            None
        };
        if palette.is_some() {
            f.fill_rectangle(
                Point::new(0.0, rail_y),
                Size::new(state.hover.width(w), rail_h),
                state.hover.color(),
            );
        } else if let Some(hx) = hover_x {
            f.fill_rectangle(
                Point::new(0.0, rail_y),
                Size::new(hx, rail_h),
                Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            );
        }

        if let Some(cat) = self.cat {
            let spr_w = w.min(NYAN_WIDTH);
            let nose = nyan_nose(x, w);
            let cat_left = (nose - spr_w).clamp(0.0, (w - spr_w).max(0.0));
            let stripe_total_h = if palette.is_none() && hovered { 6.0 } else { 4.0 };
            let stripe_top = center_y - stripe_total_h * 0.5;
            let rainbow_w = (cat_left + NYAN_TAIL_OVERLAP).clamp(0.0, w);

            if hovered && palette.is_none() {
                draw_glow(&mut f, 0.0, stripe_top, rainbow_w, stripe_total_h, Color::from_rgb8(0xff, 0xcc, 0x33));
            }
            for (i, (r, g, b)) in NYAN_STRIPES.into_iter().enumerate() {
                let top = NYAN_STRIPE_EDGES[i];
                let bottom = NYAN_STRIPE_EDGES[i + 1];
                f.fill_rectangle(
                    Point::new(0.0, stripe_top + stripe_total_h * top),
                    Size::new(rainbow_w, stripe_total_h * (bottom - top)),
                    Color::from_rgb8(r, g, b),
                );
            }
            if let Some(hx) = hover_x.filter(|_| palette.is_none() && !dragging) {
                f.fill_rectangle(
                    Point::new((hx - 0.75).clamp(0.0, (w - 1.5).max(0.0)), stripe_top - 1.0),
                    Size::new(1.5, stripe_total_h + 2.0),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.55),
                );
            }
            let cat_y = (center_y - NYAN_HEIGHT * 0.5).clamp(0.0, (h - NYAN_HEIGHT).max(0.0));
            f.draw_image(
                Rectangle { x: cat_left, y: cat_y, width: spr_w, height: NYAN_HEIGHT },
                cat,
            );
        } else {
            if hovered && palette.is_none() {
                draw_glow(&mut f, 0.0, rail_y, x, rail_h, DEFAULT_FILL);
            }
            f.fill_rectangle(Point::new(0.0, rail_y), Size::new(x, rail_h), fill);
            if let Some(hx) = hover_x.filter(|_| palette.is_none() && !dragging) {
                f.fill_rectangle(
                    Point::new((hx - 0.75).clamp(0.0, (w - 1.5).max(0.0)), rail_y - 1.0),
                    Size::new(1.5, rail_h + 2.0),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.55),
                );
            }
            if palette.is_some() && self.interactive && !self.seeking {
                f.fill(&Path::circle(Point::new(x, center_y), 5.0), fill);
            } else if hovered && !self.seeking {
                let knob_r = if dragging { 6.0 } else { 5.0 };
                let knob_x = x.clamp(knob_r, (w - knob_r).max(knob_r));
                let knob_y = center_y.clamp(knob_r, (h - knob_r).max(knob_r));
                f.fill(&Path::circle(Point::new(knob_x, knob_y), knob_r + 3.0), Color::from_rgba(1.0, 1.0, 1.0, 0.16));
                f.fill(&Path::circle(Point::new(knob_x, knob_y), knob_r), Color::WHITE);
            }
        }

        if let Some((a_x, b_x)) = duration.and_then(|duration| loop_bounds(self.loop_range, duration, w)) {
            let color = palette.map_or(LOOP_ACCENT, |palette| palette.accent);
            if b_x > a_x {
                let band_h = if palette.is_some() { 8.0 } else { rail_h + 6.0 };
                let band_y = (center_y - band_h * 0.5).max(0.0);
                f.fill_rectangle(
                    Point::new(a_x, band_y),
                    Size::new(b_x - a_x, band_h),
                    Color { a: 0.22, ..color },
                );
                let line_c = Color { a: 0.60, ..color };
                f.fill_rectangle(Point::new(a_x, band_y), Size::new(b_x - a_x, 1.0), line_c);
                f.fill_rectangle(Point::new(a_x, band_y + band_h - 1.0), Size::new(b_x - a_x, 1.0), line_c);
            }
            let marker_width = if palette.is_some() { 4.0 } else { 2.0 };
            let marker_height = if palette.is_some() { 16.0 } else { 12.0 };
            let draw_marker = |frame: &mut Frame, x: f32| {
                let x = (x - marker_width * 0.5).clamp(0.0, (w - marker_width).max(0.0));
                let y = center_y - marker_height * 0.5;
                let marker = Path::rounded_rectangle(
                    Point::new(x, y), Size::new(marker_width, marker_height), (marker_width * 0.5).into(),
                );
                if let Some(palette) = palette {
                    frame.stroke(&marker, canvas::Stroke::default().with_color(palette.crust).with_width(4.0));
                }
                frame.fill(&marker, color);
            };
            draw_marker(&mut f, a_x);
            if b_x > a_x {
                draw_marker(&mut f, b_x);
            }
        }

        if self.seeking {
            draw_seek_shimmer(&mut f, w, rail_y, rail_h, self.anim_phase);
            draw_seeking_dot(&mut f, x, center_y, w, self.anim_phase);
        }

        if let (Some((palette, true)), Some(hx), Some(duration)) = (self.deck, hover_x, duration) {
            let marker_active = (dragging && state.marker.is_some())
                || (!dragging
                    && cursor
                        .position_over(hit_bounds)
                        .is_some_and(|point| self.loop_marker_at(point, hit_bounds, duration).is_some()));
            if !marker_active {
                self.draw_clock(&mut f, hx, center_y, duration, palette);
            }
        }
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &Drag, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        let bounds = self.hit_bounds(bounds);
        let marker_hovered = self.duration.zip(cursor.position_over(bounds))
            .is_some_and(|(duration, point)| self.loop_marker_at(point, bounds, duration).is_some());
        if self.interactive && (state.marker.is_some() && state.last_gen == self.generation || marker_hovered) {
            return mouse::Interaction::ResizingHorizontally;
        }
        if self.interactive
            && self.duration.is_some()
            && ((state.last_gen == self.generation && state.active.is_some())
                || cursor.is_over(bounds))
        {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

impl Rail<'_> {
    fn loop_marker_at(&self, point: Point, bounds: Rectangle, duration: f64) -> Option<LoopMarker> {
        loop_marker_hit(self.loop_range, duration, point, bounds).map(|(marker, _)| marker)
    }
}

fn normalized_loop_range(range: Option<(f64, f64)>, duration: f64) -> Option<(f64, f64)> {
    let (a, b) = range?;
    if !a.is_finite() || !b.is_finite() || !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    Some((a.min(b).clamp(0.0, duration), a.max(b).clamp(0.0, duration)))
}

fn loop_marker_hit(
    range: Option<(f64, f64)>,
    duration: f64,
    point: Point,
    bounds: Rectangle,
) -> Option<(LoopMarker, f64)> {
    if !bounds.width.is_finite() || bounds.width <= 0.0 || !bounds.contains(point) {
        return None;
    }
    let (start, end) = normalized_loop_range(range, duration)?;
    let a = (start / duration) as f32 * bounds.width;
    let b = (end / duration) as f32 * bounds.width;
    let x = point.x - bounds.x;
    let distance_a = (x - a).abs();
    let distance_b = (x - b).abs();
    if distance_a.min(distance_b) > 8.0 {
        return None;
    }
    Some(if distance_a <= distance_b {
        (LoopMarker::A, start)
    } else {
        (LoopMarker::B, end)
    })
}

pub(crate) fn loop_tip_at(
    range: Option<(f64, f64)>,
    duration: Option<f64>,
    deck: bool,
    point: Point,
    bounds: Rectangle,
) -> Option<(LoopMarker, String)> {
    let duration = duration?;
    let hit_bounds = rail_hit_bounds(bounds, deck);
    let (marker, time) = loop_marker_hit(range, duration, point, hit_bounds)?;
    Some((marker, deck_clock(time)))
}

fn loop_bounds(range: Option<(f64, f64)>, duration: f64, width: f32) -> Option<(f32, f32)> {
    let (start, end) = normalized_loop_range(range, duration)?;
    Some(((start / duration) as f32 * width, (end / duration) as f32 * width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_buffer_rail_clamps_without_inventing_a_range() {
        assert_eq!(buffer_ratios(Some((2.0, 4.0)), Some(8.0)), Some((0.25, 0.5)));
        assert_eq!(buffer_ratios(Some((6.0, 9.0)), Some(8.0)), Some((0.75, 1.0)));
        assert_eq!(buffer_ratios(Some((7.0, 6.0)), Some(8.0)), None);
        assert_eq!(buffer_ratios(Some((2.0, f64::INFINITY)), Some(8.0)), None);
        assert_eq!(buffer_ratios(Some((2.0, 4.0)), None), None);
        assert_eq!(buffer_ratios(None, Some(8.0)), None);
    }

    #[test]
    fn buffered_span_hides_detached_ghost_after_seeking_back() {
        assert_eq!(visible_buffer_span(Some((76.0, 80.0)), Some(100.0), 0.18, true), None);
        assert_eq!(visible_buffer_span(Some((20.0, 24.0)), Some(100.0), 0.20, false), None);
        assert_eq!(visible_buffer_span(Some((20.0, 24.0)), Some(100.0), 0.20, true), Some((0.20, 0.24)));
        assert_eq!(visible_buffer_span(Some((19.0, 24.0)), Some(100.0), 0.20, true), Some((0.20, 0.24)));
    }

    #[test]
    fn deck_clock_keeps_total_minutes_and_zero_pads_seconds() {
        assert_eq!(deck_clock(60.9), "1:00");
        assert_eq!(deck_clock(5_405.9), "90:05");
        assert_eq!(deck_clock(0.0), "0:00");
        assert_eq!(deck_clock(f64::INFINITY), "0:00");
        assert_eq!(deck_clock(f64::NAN), "0:00");
    }

    #[test]
    fn nyan_nose_clamps_sprite_within_bounds() {
        assert_eq!(nyan_nose(0.0, 400.0), 34.0);
        assert_eq!(nyan_nose(10.0, 400.0), 34.0);
        assert_eq!(nyan_nose(200.0, 400.0), 217.0);
        assert_eq!(nyan_nose(395.0, 400.0), 400.0);
        assert_eq!(nyan_nose(400.0, 400.0), 400.0);
    }

    #[test]
    fn nyan_rainbow_has_six_distinct_stripes() {
        assert_eq!(NYAN_STRIPES.len(), 6);
        assert_eq!(NYAN_STRIPES[0], (0xff, 0x00, 0x00));
        assert_eq!(NYAN_STRIPES[5], (0x66, 0x33, 0xff));
    }

    #[test]
    fn keyboard_slider_moves_by_percent_and_clamps_at_ends() {
        use keyboard::{key::Named, Key};
        assert_eq!(keyboard_slider_target(Key::Named(Named::ArrowDown), 50.0, 100.0), Some(49.0));
        assert_eq!(keyboard_slider_target(Key::Named(Named::ArrowRight), 99.9, 100.0), Some(100.0));
        assert_eq!(keyboard_slider_target(Key::Named(Named::Home), 50.0, 100.0), Some(0.0));
        assert_eq!(keyboard_slider_target(Key::Named(Named::End), 50.0, 100.0), Some(100.0));
        assert_eq!(keyboard_slider_target(Key::Named(Named::Space), 50.0, 100.0), None);
    }

    #[test]
    fn loop_markers_keep_half_a_second_between_endpoints() {
        let range = (4.0, 7.0);
        assert_eq!(LoopMarker::A.move_range(range, 8.0, 10.0), (6.5, 7.0));
        assert_eq!(LoopMarker::B.move_range(range, 1.0, 10.0), (4.0, 4.5));
        assert_eq!(LoopMarker::B.move_range(range, 10.0, 10.0), (4.0, 9.7));
    }

    #[test]
    fn footer_duration_uses_selected_track_metadata_until_decoder_reports_duration() {
        assert_eq!(display_duration(None, Some("2:36")), Some(156.0));
        assert_eq!(display_duration(Some(154.5), Some("2:36")), Some(154.5));
        assert_eq!(display_duration(Some(f64::NAN), Some("1:02:09")), Some(3729.0));
        assert_eq!(display_duration(None, Some("0:00")), None);
        assert_eq!(display_duration(None, Some("-2:60")), None);
        assert_eq!(display_duration(None, Some("1:ten")), None);
    }

    #[test]
    fn nyan_stays_at_the_rail_start_without_decoder_duration() {
        assert_eq!(rail_progress(7.0, None, Some(0.5)), 0.0);
        assert_eq!(nyan_nose(rail_progress(7.0, None, None), 1920.0), NYAN_WIDTH);
        assert_eq!(rail_progress(39.0, Some(156.0), None), 0.25);
        assert_eq!(rail_progress(39.0, Some(156.0), Some(0.5)), 0.5);
    }

    #[test]
    fn loop_bounds_normalizes_and_clamps() {
        assert_eq!(loop_bounds(None, 100.0, 400.0), None);
        assert_eq!(loop_bounds(Some((75.0, 25.0)), 100.0, 400.0), Some((100.0, 300.0)));
        assert_eq!(loop_bounds(Some((-10.0, 150.0)), 100.0, 400.0), Some((0.0, 400.0)));
        assert_eq!(loop_bounds(Some((f64::NAN, 10.0)), 100.0, 400.0), None);
    }

    #[test]
    fn loop_tips_target_nearest_marker_within_hit_radius_and_format_clock() {
        let bounds = Rectangle { x: 10.0, y: 20.0, width: 400.0, height: 60.0 };
        let range = Some((25.0, 75.0));

        assert_eq!(
            loop_tip_at(range, Some(100.0), false, Point::new(118.0, 30.0), bounds),
            Some((LoopMarker::A, String::from("0:25")))
        );
        assert_eq!(loop_tip_at(range, Some(100.0), false, Point::new(118.1, 30.0), bounds), None);
        assert_eq!(
            loop_tip_at(range, Some(100.0), false, Point::new(302.0, 30.0), bounds),
            Some((LoopMarker::B, String::from("1:15")))
        );
        assert_eq!(loop_tip_at(range, Some(100.0), false, Point::new(210.0, 30.0), bounds), None);

        let close = Some((25.0, 27.0));
        assert_eq!(
            loop_tip_at(close, Some(100.0), false, Point::new(114.0, 30.0), bounds),
            Some((LoopMarker::A, String::from("0:25")))
        );
        assert_eq!(
            loop_tip_at(close, Some(100.0), false, Point::new(114.1, 30.0), bounds),
            Some((LoopMarker::B, String::from("0:27")))
        );
    }

    #[test]
    fn loop_tips_respect_deck_bottom_hit_area_and_standalone_full_rail() {
        let bounds = Rectangle { x: 10.0, y: 20.0, width: 400.0, height: 60.0 };
        let range = Some((25.0, 75.0));

        assert_eq!(loop_tip_at(range, Some(100.0), true, Point::new(110.0, 51.9), bounds), None);
        assert_eq!(
            loop_tip_at(range, Some(100.0), true, Point::new(110.0, 52.0), bounds),
            Some((LoopMarker::A, String::from("0:25")))
        );
        assert_eq!(
            loop_tip_at(range, Some(100.0), false, Point::new(110.0, 25.0), bounds),
            Some((LoopMarker::A, String::from("0:25")))
        );
        assert_eq!(loop_tip_at(range, Some(100.0), false, Point::new(110.0, 19.9), bounds), None);
    }

    #[test]
    fn loop_tips_normalize_times_and_match_rail_marker_hit_testing() {
        let bounds = Rectangle { x: 10.0, y: 20.0, width: 400.0, height: 22.0 };
        assert_eq!(
            loop_tip_at(Some((75.0, 25.0)), Some(100.0), false, Point::new(110.0, 30.0), bounds),
            Some((LoopMarker::A, String::from("0:25")))
        );
        assert_eq!(
            loop_tip_at(Some((75.0, 25.0)), Some(100.0), false, Point::new(310.0, 30.0), bounds),
            Some((LoopMarker::B, String::from("1:15")))
        );
        assert_eq!(
            loop_tip_at(Some((-5.0, 130.0)), Some(100.0), false, Point::new(10.0, 30.0), bounds),
            Some((LoopMarker::A, String::from("0:00")))
        );
        assert_eq!(
            loop_tip_at(Some((-5.0, 130.0)), Some(100.0), false, Point::new(409.0, 30.0), bounds),
            Some((LoopMarker::B, String::from("1:40")))
        );
        assert_eq!(
            loop_tip_at(Some((60.9, 60.9)), Some(100.0), false, Point::new(253.6, 30.0), bounds),
            Some((LoopMarker::A, String::from("1:00")))
        );
        assert_eq!(loop_tip_at(None, Some(100.0), false, Point::new(110.0, 30.0), bounds), None);
        assert_eq!(loop_tip_at(Some((25.0, 75.0)), None, false, Point::new(110.0, 30.0), bounds), None);
        assert_eq!(loop_tip_at(Some((25.0, 75.0)), Some(f64::INFINITY), false, Point::new(110.0, 30.0), bounds), None);

        let rail = Rail {
            position: 0.0,
            sample_time: None,
            redraw_interval: None,
            duration: Some(100.0),
            buffered: None,
            interactive: true,
            cat: None,
            generation: 0,
            seek_nonce: 0,
            loop_range: Some((25.0, 75.0)),
            seeking: false,
            anim_phase: 0.0,
            deck: None,
        };
        for point in [Point::new(110.0, 30.0), Point::new(210.0, 30.0), Point::new(310.0, 30.0)] {
            assert_eq!(
                rail.loop_marker_at(point, rail.hit_bounds(bounds), 100.0),
                loop_tip_at(rail.loop_range, rail.duration, false, point, bounds).map(|(marker, _)| marker)
            );
        }
    }

    #[test]
    fn drag_resets_cleanly_on_generation_change() {
        let mut drag = Drag {
            active: Some(SeekPointer::Mouse),
            drag_ratio: Some(0.65),
            hovered: true,
            hover_second: Some(12),
            last_gen: 1,
            ..Drag::default()
        };
        drag.sync_generation(1);
        assert!(drag.active == Some(SeekPointer::Mouse));
        assert_eq!(drag.drag_ratio, Some(0.65));
        assert!(drag.hovered);

        drag.sync_generation(2);
        assert!(drag.active.is_none());
        assert_eq!(drag.drag_ratio, None);
        assert!(!drag.hovered);
        assert_eq!(drag.hover_second, None);
        assert_eq!(drag.last_gen, 2);
    }

    #[test]
    fn seek_drag_accepts_events_only_from_the_captured_pointer() {
        let captured = SeekPointer::Touch(touch::Finger(1));
        let other = SeekPointer::Touch(touch::Finger(2));
        let mut drag = Drag { active: Some(captured), ..Drag::default() };

        assert!(drag.accepts(captured, false));
        assert!(!drag.accepts(captured, true));
        assert!(!drag.accepts(other, true));
        assert!(!drag.accepts(other, false));
        assert!(!drag.accepts(SeekPointer::Mouse, false));

        drag.end_drag();
        assert!(drag.accepts(other, true));
        assert!(!drag.accepts(captured, false));
    }

    #[test]
    fn shimmer_span_stays_within_rail_bounds() {
        assert_eq!(shimmer_span(0.0, 0.5), (0.0, 0.0));
        for phase in [0.0, 0.1, 0.5, 0.9, 1.35, -0.25] {
            let (start, width) = shimmer_span(800.0, phase);
            assert!(start >= 0.0);
            assert!(width >= 0.0);
            assert!(start + width <= 800.0 + 0.001);
        }
    }
}
