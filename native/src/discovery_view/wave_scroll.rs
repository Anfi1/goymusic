use std::{cell::Cell, rc::Rc, time::Instant};

use iced::advanced::{
    layout, overlay, renderer::{self, Renderer as _},
    widget::{operation::scrollable::{AbsoluteOffset, Scrollable}, tree, Operation, Tree},
    Clipboard, Layout, Shell, Widget,
};
use iced::{keyboard, mouse, window, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Transformation, Vector};

use crate::home_view::ShelfViewport;

const STATION_BURST_RUNWAY: f32 = 3200.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Loop {
    period: f32,
    middle_copy: usize,
}

impl Loop {
    pub fn new(count: usize, row_step: f32, viewport: f32) -> Option<Self> {
        (count > 2).then(|| {
            let period = count as f32 * row_step;
            // Виртуальные копии дают запас для пакета колеса между кадрами.
            let middle_copy = ((viewport + STATION_BURST_RUNWAY) / period).ceil() as usize + 1;
            Self { period, middle_copy }
        })
    }

    pub fn copies(self) -> usize { self.middle_copy * 2 + 1 }

    fn middle(self) -> f32 { self.period * self.middle_copy as f32 }

    fn normalize(self, offset: f32) -> f32 {
        let start = self.middle() - self.period * 0.5;
        start + (offset - start).rem_euclid(self.period)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StationWindow {
    pub first: usize,
    pub end: usize,
    pub visible_first: usize,
    pub visible_end: usize,
    pub shift: i64,
}

impl StationWindow {
    fn new(total: usize, row_height: f32, top: f32, offset: f32, height: f32, shift: i64) -> Self {
        let visible = ((offset - top) / row_height).floor() as usize;
        let visible_first = visible + usize::from(offset >= top + visible as f32 * row_height + row_height - 4.0);
        let bottom = ((offset + height - top) / row_height).ceil() as usize;
        Self {
            first: visible.saturating_sub(2).min(total),
            end: bottom.saturating_add(2).min(total),
            visible_first: visible_first.min(total),
            visible_end: bottom.min(total),
            shift,
        }
    }

    pub fn logical_index(self, index: usize) -> i64 { self.shift.saturating_add(index as i64) }
}

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Ribbon(Option<(u64, f32)>),
    Stations {
        selectable: bool,
        count: usize,
        selected: Option<usize>,
        looped: Option<Loop>,
        revision: u64,
        row_height: f32,
        top: f32,
    },
}

impl Mode {
    fn horizontal(self) -> bool { matches!(self, Self::Ribbon(_)) }
    fn axis(self, point: Point) -> f32 { if self.horizontal() { point.x } else { point.y } }

    fn drag(self, delta: f32, active: bool) -> Option<f32> {
        let (threshold, factor) = if self.horizontal() { (8.0, 1.4) } else { (6.0, 1.0) };
        (active || delta.abs() > threshold).then_some(delta * factor)
    }
}

pub(super) fn view<'a, M: 'a>(
    child: Element<'a, M>, mode: Mode, motion: bool, on_scroll: Option<fn(ShelfViewport) -> M>,
) -> Element<'a, M> {
    Element::new(WaveScroll { child, mode, motion, on_scroll, stations: None, on_station_window: None })
}

pub(super) fn virtual_stations<'a, M: 'a>(
    mode: Mode,
    motion: bool,
    width: f32,
    smooth_wheel: bool,
    build: impl Fn(StationWindow) -> Element<'a, M> + 'a,
    on_window: impl Fn(StationWindow) -> M + 'a,
) -> Element<'a, M> {
    let stations = Rc::new(Cell::new(StationWindow::default()));
    let input = stations.clone();
    let content = iced::widget::responsive(move |_| build(input.get())).width(width);
    let child = crate::wheel_scroll::smooth(content, smooth_wheel);
    Element::new(WaveScroll { child, mode, motion, on_scroll: None, stations: Some(stations), on_station_window: Some(Box::new(on_window)) })
}

struct WaveScroll<'a, M> {
    child: Element<'a, M>,
    mode: Mode,
    motion: bool,
    on_scroll: Option<fn(ShelfViewport) -> M>,
    stations: Option<Rc<Cell<StationWindow>>>,
    on_station_window: Option<Box<dyn Fn(StationWindow) -> M + 'a>>,
}

#[derive(Default)]
struct State {
    press: Option<(f32, f32)>,
    dragging: bool,
    shift: bool,
    last_view: Option<ShelfViewport>,
    last_command: Option<u64>,
    last_selection: Option<(u64, Option<usize>, Option<Loop>)>,
    pending_center: Option<f32>,
    glide: Option<Glide>,
    station_shift: i64,
    pressed_station: Option<i64>,
    last_art_window: Option<(u64, usize, usize, usize, usize)>,
}

struct Glide {
    from: f32,
    to: f32,
    start: Instant,
    duration: f32,
}

impl Glide {
    fn position(&self, now: Instant) -> (f32, bool) {
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / self.duration).min(1.0);
        (self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3)), t == 1.0)
    }
}

struct Inspect {
    horizontal: bool,
    position: Option<ShelfViewport>,
    set: Option<f32>,
}

impl Operation for Inspect {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if self.position.is_none() { operate(self); }
    }

    fn scrollable(
        &mut self, _: Option<&iced::widget::Id>, bounds: Rectangle,
        content: Rectangle, offset: Vector, scroll: &mut dyn Scrollable,
    ) {
        if self.position.is_some() { return; }
        let (width, full, mut offset) = if self.horizontal {
            (bounds.width, content.width, offset.x)
        } else {
            (bounds.height, content.height, offset.y)
        };
        let maximum = (full - width).max(0.0);
        if let Some(set) = self.set {
            offset = set.clamp(0.0, maximum);
            scroll.scroll_to(if self.horizontal {
                AbsoluteOffset { x: Some(offset), y: None }
            } else {
                AbsoluteOffset { x: None, y: Some(offset) }
            });
        }
        self.position = Some(ShelfViewport { offset, width, max_offset: maximum });
    }
}

fn centered(index: usize, row_height: f32, top: f32, viewport: f32) -> f32 {
    top + (index as f32 + 0.5) * row_height - viewport * 0.5
}

impl<M> WaveScroll<'_, M> {
    fn set_window(&self, offset: f32, height: f32, shift: i64) -> bool {
        let (Some(stations), Mode::Stations { count, looped, row_height, top, .. }) = (&self.stations, self.mode)
        else { return false };
        let window = StationWindow::new(count * looped.map_or(1, Loop::copies), row_height, top, offset, height, shift);
        let previous = stations.replace(window);
        (previous.first, previous.end, previous.shift) != (window.first, window.end, window.shift)
    }

    fn station_at(&self, bounds: Rectangle, point: Point, offset: f32, shift: i64) -> Option<(usize, i64)> {
        let Mode::Stations { selectable: true, count, looped, row_height, top, .. } = self.mode else { return None };
        let relative = point.y - bounds.y + offset - top;
        let index = (relative / row_height) as usize;
        (relative >= 0.0 && relative % row_height < row_height - 4.0
            && index < count * looped.map_or(1, Loop::copies))
            .then_some((index, shift.saturating_add(index as i64)))
    }

    fn position(&mut self, child: &mut Tree, layout: Layout<'_>, renderer: &Renderer, set: Option<f32>)
        -> ShelfViewport
    {
        let mut op = Inspect { horizontal: self.mode.horizontal(), position: None, set };
        self.child.as_widget_mut().operate(child, layout, renderer, &mut op);
        op.position.unwrap_or_default()
    }

    fn redraw(&mut self, state: &mut State, child: &mut Tree, layout: Layout<'_>,
        renderer: &Renderer, shell: &mut Shell<'_, M>, now: Instant,
    ) {
        let mut viewport = self.position(child, layout, renderer, None);
        let mut target = None;
        match self.mode {
            Mode::Ribbon(command) => {
                let previous = state.last_command.replace(command.map_or(0, |(revision, _)| revision));
                if let Some((_, delta)) = command.filter(|(revision, _)| {
                    previous.is_some_and(|previous| previous != *revision)
                }) {
                    let from = state.glide.as_ref().map_or(viewport.offset, |glide| glide.to);
                    target = Some((from + delta, 0.24));
                }
            }
            Mode::Stations { count, selected, looped: cycle, revision, row_height, top, .. } => {
                let selection = (revision, selected, cycle);
                if state.last_selection != Some(selection) {
                    let previous = state.last_selection.replace(selection);
                    let center = selected.map(|index| {
                        let shift = cycle.map_or(0, |looped| looped.middle_copy * count);
                        centered(index + shift, row_height, top, viewport.width)
                    });
                    if previous.is_none_or(|(old, _, _)| old != revision) {
                        let position = center.unwrap_or_else(|| cycle.map_or(0.0, Loop::middle));
                        viewport = self.position(child, layout, renderer, Some(position));
                        state.glide = None;
                        state.press = None;
                        state.dragging = false;
                        state.pressed_station = None;
                        state.pending_center = None;
                        state.station_shift = 0;
                    } else if let Some((_, _, Some(old))) = previous.filter(|(_, _, old)| *old != cycle) {
                        if let Some(cycle) = cycle {
                            let delta = cycle.middle() - old.middle();
                            viewport = self.position(child, layout, renderer, Some(viewport.offset + delta));
                            Self::shift_coordinates(state, delta, count, cycle.period);
                            state.glide = None;
                        }
                    } else if state.pending_center.is_none() {
                        target = center.map(|to| (to, 0.36));
                    }
                }
                if let Some(center) = state.pending_center.take() {
                    target = Some((center, 0.36));
                }
            }
        }
        if let Some((to, duration)) = target {
            state.glide = Some(Glide { from: viewport.offset,
                to: to.clamp(0.0, viewport.max_offset), start: now, duration });
        }
        if let Some(glide) = &state.glide {
            let (offset, done) = if self.motion { glide.position(now) } else { (glide.to, true) };
            viewport = self.position(child, layout, renderer, Some(offset));
            if done { state.glide = None; } else { shell.request_redraw(); }
        }
        if let Some(on_scroll) = self.on_scroll {
            if state.last_view != Some(viewport) {
                state.last_view = Some(viewport);
                shell.publish(on_scroll(viewport));
            }
        }
    }

    fn shift_coordinates(state: &mut State, delta: f32, count: usize, period: f32) {
        if let Some((_, origin)) = &mut state.press { *origin += delta; }
        let rows = (-delta / period).round() as i64 * count as i64;
        state.station_shift = state.station_shift.saturating_add(rows);
    }

    fn sync_stations(&mut self, state: &mut State, child: &mut Tree, layout: Layout<'_>,
        renderer: &Renderer, shell: &mut Shell<'_, M>,
    ) {
        let Mode::Stations { count, looped, revision, .. } = self.mode else { return };
        let mut viewport = self.position(child, layout, renderer, None);
        if let Some(cycle) = looped.filter(|_| state.glide.is_none()) {
            let normalized = cycle.normalize(viewport.offset);
            let delta = normalized - viewport.offset;
            if delta.abs() > 0.5 {
                Self::shift_coordinates(state, delta, count, cycle.period);
                viewport = self.position(child, layout, renderer, Some(normalized));
            }
        }
        state.last_view = Some(viewport);
        if self.set_window(viewport.offset, viewport.width, state.station_shift) {
            shell.invalidate_layout();
            shell.request_redraw();
        }
        if let (Some(stations), Some(on_window)) = (&self.stations, &self.on_station_window) {
            let window = stations.get();
            let key = (revision, window.first, window.end, window.visible_first, window.visible_end);
            if state.last_art_window != Some(key) {
                state.last_art_window = Some(key);
                shell.publish(on_window(window));
            }
        }
    }
}

impl<M> Widget<M, Theme, Renderer> for WaveScroll<'_, M> {
    fn size(&self) -> Size<Length> { self.child.as_widget().size() }
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::default()) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.child)); }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        if self.stations.is_some() {
            let state = tree.state.downcast_ref::<State>();
            let height = limits.max().height;
            let height = if height.is_finite() { height } else { state.last_view.map_or(600.0, |view| view.width) };
            self.set_window(state.last_view.map_or(0.0, |view| view.offset), height, state.station_shift);
        }
        self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, op: &mut dyn Operation) {
        self.child.as_widget_mut().operate(&mut tree.children[0], layout, renderer, op);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, mut cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let child = &mut tree.children[0];
        let bounds = layout.bounds();
        let pointer = bounds.intersection(viewport).and_then(|clip| cursor.position_over(clip));
        let mut capture = false;
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => state.shift = mods.shift(),
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if pointer.is_some() => {
                if self.mode.horizontal() && !ribbon_wheel(*delta, state.shift) { return; }
                state.glide = None;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)) if pointer.is_some() => {
                state.glide = None;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if !shell.is_event_captured() && pointer.is_some() =>
            {
                let pos = self.position(child, layout, renderer, None);
                if pos.max_offset > 0.0 {
                    state.press = pointer.map(|point| (self.mode.axis(point), pos.offset));
                }
                state.pressed_station = pointer.and_then(|point| {
                    self.station_at(bounds, point, pos.offset, state.station_shift).map(|(_, logical)| logical)
                });
                state.glide = None;
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some((start, origin)) = state.press {
                    if let Some(delta) = self.mode.drag(start - self.mode.axis(*position), state.dragging) {
                        state.dragging = true;
                        self.position(child, layout, renderer, Some(origin + delta));
                        cursor = mouse::Cursor::Unavailable;
                        capture = true;
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let pressed = state.press.take();
                if std::mem::take(&mut state.dragging) {
                    cursor = mouse::Cursor::Unavailable;
                    capture = true;
                } else if let (Some(_), Some(point), Mode::Stations { row_height, top, .. })
                    = (pressed, pointer, self.mode)
                {
                    let viewport = self.position(child, layout, renderer, None);
                    if let Some((index, _)) = self.station_at(bounds, point, viewport.offset, state.station_shift)
                        .filter(|&(_, logical)| state.pressed_station == Some(logical))
                    {
                        state.pending_center = Some(centered(index, row_height, top, viewport.width));
                        shell.request_redraw();
                    }
                }
                state.pressed_station = None;
            }
            Event::Mouse(mouse::Event::CursorLeft) | Event::Window(window::Event::Unfocused) => {
                if state.press.take().is_some() {
                    let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                    self.child.as_widget_mut().update(child, &release, layout, mouse::Cursor::Unavailable,
                        renderer, clipboard, shell, viewport);
                }
                state.dragging = false;
                state.pressed_station = None;
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                self.redraw(state, child, layout, renderer, shell, *now);
            }
            _ => {}
        }
        self.child.as_widget_mut().update(child, event, layout, cursor, renderer, clipboard, shell, viewport);
        if self.stations.is_some() && (capture || matches!(event,
            Event::Window(window::Event::RedrawRequested(_)) | Event::Mouse(mouse::Event::WheelScrolled { .. })))
        {
            self.sync_stations(state, child, layout, renderer, shell);
        }
        if capture { shell.capture_event(); }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        if tree.state.downcast_ref::<State>().dragging { return mouse::Interaction::Grabbing; }
        self.child.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer,
        viewport: &Rectangle, translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        self.child.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[derive(Clone)]
pub(super) struct Fade(Rc<Cell<(f32, f32, f32)>>);

impl Default for Fade {
    fn default() -> Self { Self(Rc::new(Cell::new((1.0, 1.0, 0.0)))) }
}

impl Fade {
    pub fn art(&self) -> f32 { self.0.get().0 }
    pub fn text(&self) -> f32 { self.0.get().1 }
}

pub(super) fn thumb<'a, M: 'a>(handle: &'a iced::widget::image::Handle, fade: Fade) -> Element<'a, M> {
    Element::new(FadingThumb { handle, fade })
}

struct FadingThumb<'a> {
    handle: &'a iced::widget::image::Handle,
    fade: Fade,
}

impl<M> Widget<M, Theme, Renderer> for FadingThumb<'_> {
    fn size(&self) -> Size<Length> { Size::new(Length::Fixed(76.0), Length::Fixed(76.0)) }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(Length::Fixed(76.0), Length::Fixed(76.0), Size::new(76.0, 76.0)))
    }

    fn draw(&self, _: &Tree, renderer: &mut Renderer, _: &Theme, _: &renderer::Style,
        layout: Layout<'_>, _: mouse::Cursor, viewport: &Rectangle,
    ) {
        let opacity = self.fade.art();
        if opacity <= 0.001 { return; }
        if let Some(clip) = layout.bounds().intersection(viewport) {
            renderer.with_layer(clip, |renderer| {
                iced::widget::image::draw(
                    renderer, layout, self.handle, None, iced::border::Radius::from(7.0),
                    iced::ContentFit::Cover, iced::advanced::image::FilterMethod::Linear,
                    iced::Rotation::default(), opacity, 1.0,
                );
            });
        }
    }
}

pub(super) fn bend<'a, M: 'a>(child: Element<'a, M>, window_width: f32, fade: Fade) -> Element<'a, M> {
    Element::new(Bend { child, window_width, fade, station: None })
}

pub(super) fn station<'a, M: 'a>(
    child: Element<'a, M>, window_width: f32, fade: Fade, active: bool, enabled: bool,
) -> Element<'a, M> {
    Element::new(Bend { child, window_width, fade, station: Some((active, enabled)) })
}

pub(super) fn station_art<'a, M: 'a>(child: Element<'a, M>, fade: Fade) -> Element<'a, M> {
    Element::new(StationArt { child, fade })
}

struct StationArt<'a, M> {
    child: Element<'a, M>,
    fade: Fade,
}

impl<M> Widget<M, Theme, Renderer> for StationArt<'_, M> {
    fn size(&self) -> Size<Length> { self.child.as_widget().size() }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.child)); }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        let center = layout.bounds().center();
        let zoom = Transformation::translate(center.x, center.y)
            * Transformation::scale(1.0 + self.fade.0.get().2 * THUMB_ZOOM)
            * Transformation::translate(-center.x, -center.y);
        renderer.with_transformation(zoom, |renderer| {
            self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout,
                cursor * zoom.inverse(), &(*viewport * zoom.inverse()));
        });
    }
}

struct Bend<'a, M> {
    child: Element<'a, M>,
    window_width: f32,
    fade: Fade,
    station: Option<(bool, bool)>,
}

const THUMB_ZOOM: f32 = 0.04;

fn draw_station_frame(renderer: &mut Renderer, bounds: Rectangle, active: bool, hover: f32, alpha: f32) {
    use iced::{border::Radius, Border, Color};

    if alpha <= 0.001 {
        return;
    }
    let row_border = Border {
        radius: Radius::from(7.0),
        ..Border::default()
    };

    if active && hover < 1.0 {
        let alpha = alpha * (1.0 - hover);
        let active_bg = iced::gradient::Linear::new(iced::Radians(100.0_f32.to_radians()))
            .add_stop(0.0, Color::from_rgba8(124, 58, 237, 0.28 * alpha))
            .add_stop(0.7, Color::from_rgba8(236, 72, 153, 0.12 * alpha))
            .add_stop(1.0, Color::from_rgba8(236, 72, 153, 0.0));
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: row_border,
                ..Default::default()
            },
            iced::Background::Gradient(iced::Gradient::Linear(active_bg)),
        );
    }

    if hover > 0.001 {
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: row_border,
                ..Default::default()
            },
            Color::from_rgba(1.0, 1.0, 1.0, 0.05 * hover * alpha),
        );
    }

    if active {
        let marker_bg = iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
            .add_stop(0.0, Color::from_rgba8(168, 85, 247, alpha))
            .add_stop(1.0, Color::from_rgba8(214, 75, 138, alpha));
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle {
                    x: bounds.x,
                    y: bounds.y + bounds.height * 0.16,
                    width: 3.0,
                    height: bounds.height * 0.68,
                },
                border: Border {
                    radius: Radius {
                        top_left: 0.0,
                        top_right: 2.0,
                        bottom_right: 2.0,
                        bottom_left: 0.0,
                    },
                    ..Border::default()
                },
                ..Default::default()
            },
            iced::Background::Gradient(iced::Gradient::Linear(marker_bg)),
        );
    }

    let scale = 1.0 + THUMB_ZOOM * hover;
    let cx = bounds.x + 52.0;
    let cy = bounds.center_y();
    let shadow_half = 31.0 * scale;
    let shadow = if active {
        iced::Shadow {
            color: Color::from_rgba8(168, 85, 247, 0.55 * alpha),
            offset: Vector::new(0.0, 10.0 * scale),
            blur_radius: 28.0 * scale,
        }
    } else {
        iced::Shadow {
            color: Color::from_rgba8(0, 0, 0, 0.65 * alpha),
            offset: Vector::new(0.0, 8.0 * scale),
            blur_radius: 22.0 * scale,
        }
    };
    renderer.fill_quad(
        renderer::Quad {
            bounds: Rectangle {
                x: cx - shadow_half,
                y: cy - shadow_half,
                width: shadow_half * 2.0,
                height: shadow_half * 2.0,
            },
            shadow,
            ..Default::default()
        },
        Color::TRANSPARENT,
    );

    if active {
        let ring_w = 3.0 * scale;
        let ring_half = 38.0 * scale + ring_w;
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle {
                    x: cx - ring_half,
                    y: cy - ring_half,
                    width: ring_half * 2.0,
                    height: ring_half * 2.0,
                },
                border: Border {
                    color: Color::from_rgba8(168, 85, 247, 0.95 * alpha),
                    width: ring_w + 0.5,
                    radius: Radius::from(10.0 * scale),
                },
                ..Default::default()
            },
            Color::TRANSPARENT,
        );
    }
}

fn wheel_curve(window_width: f32, distance: f32) -> (f32, f32) {
    let (tilt, shift, minimum) = if window_width <= 1200.0 {
        (32_f32, 14.0, 0.84)
    } else if window_width >= 1700.0 {
        (68_f32, 54.0, 0.58)
    } else {
        (55_f32, 36.0, 0.68)
    };
    let distance = distance.clamp(0.0, 1.0);
    // Iced дает двумерное равномерное масштабирование. Проекция наклона сохранена в масштабе.
    let scale = (1.0 + (minimum - 1.0) * distance)
        * (tilt.to_radians() * distance).cos().sqrt();
    (shift * distance, scale)
}

fn curve_distance(bounds: Rectangle, viewport: &Rectangle) -> f32 {
    (2.0 * (bounds.center_y() - viewport.center_y()).abs()
        / (viewport.height + bounds.height).max(1.0)).min(1.0)
}

fn wheel_opacity(bounds: Rectangle, viewport: &Rectangle) -> (f32, f32) {
    let edge_y = (bounds.center_y() - viewport.y).min(viewport.y + viewport.height - bounds.center_y());
    let vertical = (edge_y / (viewport.height * 0.14).max(1.0)).clamp(0.0, 1.0);
    let alpha = (1.0 - 0.9 * curve_distance(bounds, viewport)) * vertical;
    let horizontal = |x: f32| {
        let position = (x - viewport.x) / viewport.width.max(1.0);
        (1.0 - (position - 0.58) / (0.96 - 0.58)).clamp(0.0, 1.0)
    };
    (alpha * horizontal(bounds.x + 52.0), alpha * horizontal(bounds.x + bounds.width * 0.65))
}

impl<M> Bend<'_, M> {
    fn transform(&self, layout: Layout<'_>, viewport: &Rectangle) -> Transformation {
        let bounds = layout.bounds();
        let center = bounds.center();
        let (shift, scale) = wheel_curve(self.window_width, curve_distance(bounds, viewport));
        Transformation::translate(center.x + shift, center.y)
            * Transformation::scale(scale)
            * Transformation::translate(-center.x, -center.y)
    }
}

impl<M> Widget<M, Theme, Renderer> for Bend<'_, M> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<crate::anim::Motion>() }
    fn state(&self) -> tree::State { tree::State::new(crate::anim::Motion::default()) }
    fn size(&self) -> Size<Length> { self.child.as_widget().size() }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.child)); }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.child.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle,
    ) {
        let inverse = self.transform(layout, viewport).inverse();
        if let Some((_, enabled)) = self.station {
            let hovered = enabled && cursor.is_over(*viewport) && (cursor * inverse).is_over(layout.bounds());
            let motion = tree.state.downcast_mut::<crate::anim::Motion>();
            let old = motion.value;
            let duration = if crate::animations_enabled() { 0.18 } else { 0.0 };
            if motion.step_with(Instant::now(), if hovered { 1.0 } else { 0.0 }, duration, crate::anim::css_ease)
                || old != motion.value {
                shell.request_redraw();
            }
        }
        self.child.as_widget_mut().update(&mut tree.children[0], event, layout, cursor * inverse,
            renderer, clipboard, shell, &(*viewport * inverse));
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        let hover = tree.state.downcast_ref::<crate::anim::Motion>().value;
        // Сдвиг рисуем только визуально, чтобы край кнопки не уезжал из-под курсора.
        let transform = self.transform(layout, viewport) * Transformation::translate(3.0 * hover, 0.0);
        let inverse = transform.inverse();
        let (art, text) = wheel_opacity(layout.bounds(), viewport);
        let previous = self.fade.0.replace((art, text, hover));
        renderer.with_transformation(transform, |renderer| {
            if let Some((active, _)) = self.station {
                draw_station_frame(renderer, layout.bounds(), active, hover, art);
            }
            self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout,
                cursor * inverse, &(*viewport * inverse));
        });
        self.fade.0.set(previous);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        let inverse = self.transform(layout, viewport).inverse();
        self.child.as_widget().mouse_interaction(&tree.children[0], layout, cursor * inverse,
            &(*viewport * inverse), renderer)
    }
}

fn ribbon_wheel(delta: mouse::ScrollDelta, shift: bool) -> bool {
    match delta {
        mouse::ScrollDelta::Pixels { x, .. } => x != 0.0,
        mouse::ScrollDelta::Lines { x, y } => {
            if shift && !cfg!(target_os = "macos") { y != 0.0 } else { x != 0.0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_uses_each_surfaces_threshold_and_axis() {
        let ribbon = Mode::Ribbon(None);
        assert_eq!(ribbon.drag(8.0, false), None);
        assert_eq!(ribbon.drag(-10.0, false), Some(-14.0));
        let stations = Mode::Stations { selectable: true, count: 6, selected: Some(1), looped: None, revision: 1, row_height: 98.0, top: 36.0 };
        assert_eq!(stations.drag(6.0, false), None);
        assert_eq!(stations.drag(10.0, false), Some(10.0));
        assert_eq!(centered(4, 98.0, 36.0, 300.0), 327.0);
        assert!(!ribbon_wheel(mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 }, false));
        assert!(ribbon_wheel(mouse::ScrollDelta::Pixels { x: 5.0, y: 1.0 }, false));
    }

    #[test]
    fn loop_rebases_with_a_viewport_larger_than_one_copy() {
        let looped = Loop::new(4, 98.0, 800.0).unwrap();
        let middle = looped.middle();
        let extent = looped.copies() as f32 * looped.period;
        assert!(middle - looped.period * 0.5 >= STATION_BURST_RUNWAY);
        assert!(extent - (middle + looped.period * 0.5 + 800.0) >= STATION_BURST_RUNWAY);
        assert_eq!(looped.normalize(middle - 200.0), middle + 192.0);
        assert_eq!(looped.normalize(middle + 200.0), middle - 192.0);
        assert_eq!(looped.normalize(middle + 20.0), middle + 20.0);
        assert!(Loop::new(2, 98.0, 800.0).is_none());
    }

    #[test]
    fn virtual_rows_keep_their_keys_when_fast_scrolling_rebases_either_way() {
        let count = 6;
        let row = 104.0;
        let height = 720.0;
        let cycle = Loop::new(count, row, height).unwrap();
        for travel in [-2500.0, 2500.0] {
            let mut state = State::default();
            let total = count * cycle.copies();
            let before = cycle.middle() + travel;
            let old = StationWindow::new(total, row, 12.0, before, height, 0);
            let after = cycle.normalize(before);
            WaveScroll::<()>::shift_coordinates(&mut state, after - before, count, cycle.period);
            let new = StationWindow::new(total, row, 12.0, after, height, state.station_shift);
            assert_eq!(old.logical_index(old.first), new.logical_index(new.first));
            assert_eq!(old.end - old.first, new.end - new.first);
            assert!(new.end - new.first <= 13);
            assert_ne!(old.first, new.first);
        }
    }

    #[test]
    fn station_window_is_bounded_even_for_long_lists_and_wide_resizes() {
        let cycle = Loop::new(300, 104.0, 880.0).unwrap();
        let total = 300 * cycle.copies();
        let narrow = StationWindow::new(total, 104.0, 12.0, cycle.middle(), 480.0, 0);
        let tall = StationWindow::new(total, 104.0, 12.0, cycle.middle(), 880.0, 0);
        assert_eq!(narrow.first, tall.first);
        assert!(tall.end > narrow.end);
        assert!(tall.end - tall.first < 15);
        assert!(total > 800);
    }

    #[test]
    fn wheel_fades_near_the_vertical_edges_and_to_the_right() {
        let viewport = Rectangle { x: 0.0, y: 0.0, width: 400.0, height: 600.0 };
        let row = Rectangle { x: 10.0, y: 250.0, width: 380.0, height: 100.0 };
        let middle = wheel_opacity(row, &viewport);
        let edge = wheel_opacity(Rectangle { y: 0.0, ..row }, &viewport);
        assert_eq!(middle.0, 1.0);
        assert!(middle.1 < middle.0 && edge.0 < middle.0);
        assert_eq!(wheel_opacity(Rectangle { y: -50.0, ..row }, &viewport), (0.0, 0.0));
    }

    #[test]
    fn curve_only_shrinks_towards_the_edges_and_is_stronger_on_wide_windows() {
        assert_eq!(wheel_curve(1920.0, 0.0), (0.0, 1.0));
        let (shift_narrow, scale_narrow) = wheel_curve(1200.0, 1.0);
        let (shift_wide, scale_wide) = wheel_curve(1700.0, 1.0);
        assert_eq!((shift_narrow, shift_wide), (14.0, 54.0));
        assert!(scale_wide < scale_narrow && scale_narrow < 1.0);
    }
}
