use std::time::{Duration, Instant};

use iced::advanced::widget::{operation, tree, Operation, Tree};
use iced::advanced::{layout, overlay, renderer, Clipboard, Layout, Shell, Widget};
use iced::{event::Event, keyboard, mouse, window, Element, Length, Point, Rectangle, Renderer, Size, Theme, Vector};

mod marker;
mod pan;
use pan::{Axis, Indicator, Pan};

const LINE_PIXELS: f32 = 60.0;
const WHEEL_TIME: Duration = Duration::from_millis(120);

fn smooth_distance(delta: mouse::ScrollDelta, modifiers: keyboard::Modifiers) -> Option<f32> {
    match delta {
        mouse::ScrollDelta::Lines { x, y } if x == 0.0 && y != 0.0 && y.is_finite() && modifiers.is_empty() => {
            Some(-y * LINE_PIXELS)
        }
        _ => None,
    }
}

pub fn smooth<'a, Message: 'a>(content: impl Into<Element<'a, Message>>, enabled: bool) -> Element<'a, Message> {
    Element::new(WheelScroll { content: content.into(), enabled, axis: Axis::Vertical })
}

pub fn horizontal<'a, Message: 'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    Element::new(WheelScroll { content: content.into(), enabled: false, axis: Axis::Horizontal })
}

struct WheelScroll<'a, Message, R = Renderer> {
    content: Element<'a, Message, Theme, R>,
    enabled: bool,
    axis: Axis,
}

#[derive(Default)]
struct State {
    wheel: WheelMotion,
    pan: Option<Pan>,
    modifiers: keyboard::Modifiers,
    scroll_id: Option<iced::widget::Id>,
}

#[derive(Default)]
struct WheelMotion(Option<Glide>);

struct Glide {
    start: Instant,
    last_frame: Instant,
    distance: f32,
    applied: f32,
}

impl WheelMotion {
    fn add(&mut self, now: Instant, delta: f32, position: f32, maximum: f32) -> bool {
        let pending = self.0.as_ref().map_or(0.0, |glide| glide.distance - glide.applied);
        let distance = (position + pending + delta).clamp(0.0, maximum) - position;
        self.0 = (distance.abs() >= f32::EPSILON).then_some(Glide {
            start: now,
            last_frame: now,
            distance,
            applied: 0.0,
        });
        self.0.is_some() || pending != 0.0
    }

    fn advance(&mut self, now: Instant) -> f32 {
        let Some(glide) = &mut self.0 else { return 0.0 };
        let elapsed = now.saturating_duration_since(glide.start);
        if now.saturating_duration_since(glide.last_frame) > WHEEL_TIME * 2 {
            self.cancel();
            return 0.0;
        }
        glide.last_frame = glide.last_frame.max(now);
        let t = (elapsed.as_secs_f32() / WHEEL_TIME.as_secs_f32()).min(1.0);
        let target = glide.distance * (1.0 - (1.0 - t).powi(3));
        let delta = target - glide.applied;
        glide.applied = target;
        if t == 1.0 {
            self.cancel();
        }
        delta
    }

    fn cancel(&mut self) {
        self.0 = None;
    }
}

#[derive(Default)]
struct ScrollRoot {
    axis: Axis,
    step: Option<f32>,
    position: f32,
    maximum: f32,
    id: Option<iced::widget::Id>,
    found: bool,
}

impl Operation for ScrollRoot {
    fn traverse(&mut self, visit: &mut dyn FnMut(&mut dyn Operation)) {
        if !self.found {
            visit(self);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        content: Rectangle,
        translation: Vector,
        scroll: &mut dyn operation::Scrollable,
    ) {
        if self.found { return; }
        self.found = true;
        let horizontal = self.axis == Axis::Horizontal;
        self.maximum = if horizontal { content.width - bounds.width } else { content.height - bounds.height }.max(0.0);
        self.position = (if horizontal { translation.x } else { translation.y }).clamp(0.0, self.maximum);
        self.id = id.cloned();
        if let Some(distance) = self.step {
            // У translation уже округлены пиксели. Относительный шаг сохраняет дробную часть между кадрами.
            scroll.scroll_by(operation::scrollable::AbsoluteOffset {
                x: if horizontal { distance } else { 0.0 },
                y: if horizontal { 0.0 } else { distance },
            }, bounds, content);
        }
    }
}

impl<Message, R: renderer::Renderer> Widget<Message, Theme, R> for WheelScroll<'_, Message, R> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::default()) }
    fn size(&self) -> Size<Length> { self.content.as_widget().size() }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
        if !self.enabled {
            tree.state.downcast_mut::<State>().wheel.cancel();
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, operation: &mut dyn Operation) {
        let child = self.content.as_widget_mut();
        let child_tree = &mut tree.children[0];
        let state = tree.state.downcast_mut::<State>();
        if state.wheel.0.is_none() {
            child.operate(child_tree, layout, renderer, operation);
            return;
        }

        let mut before = ScrollRoot::default();
        child.operate(child_tree, layout, renderer, &mut before);
        child.operate(child_tree, layout, renderer, operation);
        let mut after = ScrollRoot::default();
        child.operate(child_tree, layout, renderer, &mut after);
        if before.position != after.position {
            state.wheel.cancel();
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &R, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let inside = cursor.is_over(layout.bounds()) && cursor.is_over(*viewport);
        let child = self.content.as_widget_mut();
        let child_tree = &mut tree.children[0];
        let state = tree.state.downcast_mut::<State>();
        let translation = state.pan.as_ref().map_or(Vector::ZERO, |pan| pan.translation);
        if pan::handle_input(&mut state.pan, event, translation, shell) {
            return;
        }
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => state.modifiers = *modifiers,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle))
                if inside && !shell.is_event_captured() =>
            {
                state.wheel.cancel();
                // Сначала вложенная полка или список в диалоге, затем прокрутка страницы.
                child.update(child_tree, event, layout, cursor, renderer, clipboard, shell, viewport);
                if !shell.is_event_captured() {
                    let mut root = ScrollRoot { axis: self.axis, ..Default::default() };
                    child.operate(child_tree, layout, renderer, &mut root);
                    if let Some(point) = cursor.position().filter(|_| root.maximum > 0.5) {
                        state.pan = Some(Pan::new(point, self.axis, root.id));
                        shell.capture_event();
                        shell.request_redraw();
                    }
                }
                return;
            }
            Event::Window(window::Event::RedrawRequested(now)) if state.pan.is_some() => {
                if layout.bounds().intersection(viewport).is_none() {
                    state.pan = None;
                    return;
                }
                let mut root = ScrollRoot { axis: self.axis, ..Default::default() };
                child.operate(child_tree, layout, renderer, &mut root);
                if let Some((step, animate)) = state.pan.as_mut().and_then(|pan| {
                    pan.poll_outside(*now, shell);
                    pan.step(*now, &root)
                }) {
                    if step != 0.0 {
                        root.step = Some(step);
                        root.found = false;
                        child.operate(child_tree, layout, renderer, &mut root);
                    }
                    if animate || step != 0.0 { shell.request_redraw(); }
                } else {
                    state.pan = None;
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if inside => {
                if !self.axis.accepts(*delta, state.modifiers.shift()) { return; }
                if self.enabled && !shell.is_event_captured() {
                    if let Some(distance) = smooth_distance(*delta, state.modifiers) {
                        let mut root = ScrollRoot::default();
                        child.operate(child_tree, layout, renderer, &mut root);
                        if root.maximum > 0.0 {
                            state.scroll_id = root.id;
                            if state.wheel.add(Instant::now(), distance, root.position, root.maximum) {
                                shell.capture_event();
                                if state.wheel.0.is_some() {
                                    shell.request_redraw();
                                }
                            }
                            // На краю родительский контейнер получает колесо без захвата старой транзакцией.
                            return;
                        }
                    }
                }
                state.wheel.cancel();
            }
            Event::Window(window::Event::RedrawRequested(now)) if self.enabled && state.wheel.0.is_some() => {
                let mut root = ScrollRoot::default();
                child.operate(child_tree, layout, renderer, &mut root);
                if state.scroll_id != root.id || root.maximum == 0.0
                    || layout.bounds().intersection(viewport).is_none()
                {
                    state.wheel.cancel();
                }
                let distance = state.wheel.advance(*now);
                if distance != 0.0 {
                    // Применяем смещение без подмены координат мыши у дочерних кнопок.
                    root.step = Some(distance);
                    root.found = false;
                    child.operate(child_tree, layout, renderer, &mut root);
                }
                if distance != 0.0 || state.wheel.0.is_some() {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(_)) | Event::Touch(_)
            | Event::Keyboard(keyboard::Event::KeyPressed { .. })
            | Event::Window(window::Event::Unfocused) => state.wheel.cancel(),
            _ => {}
        }
        child.update(child_tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn draw(&self, tree: &Tree, renderer: &mut R, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &R,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &R,
        viewport: &Rectangle, translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, R>> {
        let state = tree.state.downcast_mut::<State>();
        if let Some(pan) = state.pan.as_mut() {
            pan.translation = translation;
            return Some(overlay::Element::new(Box::new(Indicator { state: &mut state.pan, translation })));
        }
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_notch_arrives_over_multiple_frames_without_changing_travel() {
        let now = Instant::now();
        let mut wheel = WheelMotion::default();
        assert!(wheel.add(now, 60.0, 0.0, 1000.0));
        let first = wheel.advance(now + Duration::from_millis(24));
        assert!(first > 0.0 && first < 60.0);
        let rest = wheel.advance(now + WHEEL_TIME);
        assert_eq!(first + rest, 60.0);
        assert_eq!(wheel.advance(now + WHEEL_TIME), 0.0);
    }

    #[test]
    fn bursts_keep_pending_distance_and_clamp_at_ends() {
        let now = Instant::now();
        let mut wheel = WheelMotion::default();
        assert!(!wheel.add(now, -60.0, 0.0, 100.0));
        assert!(wheel.add(now, 60.0, 0.0, 100.0));
        let middle = now + Duration::from_millis(30);
        let position = wheel.advance(middle);
        assert!(wheel.add(middle, 60.0, position, 100.0));
        assert_eq!(position + wheel.advance(middle + WHEEL_TIME), 100.0);
    }

    #[test]
    fn opposite_notches_cancel_without_falling_through_to_native_lines() {
        let now = Instant::now();
        let mut wheel = WheelMotion::default();
        assert!(wheel.add(now, 60.0, 300.0, 1000.0));
        assert!(wheel.add(now, -60.0, 300.0, 1000.0));
        assert_eq!(wheel.advance(now + WHEEL_TIME), 0.0);
    }

    #[test]
    fn a_late_frame_finishes_an_active_pulse_without_losing_travel() {
        let now = Instant::now();
        let mut wheel = WheelMotion::default();
        assert!(wheel.add(now, 60.0, 0.0, 1000.0));
        let first = wheel.advance(now + Duration::from_millis(32));
        let last = wheel.advance(now + Duration::from_millis(250));
        assert!(last > 0.0);
        assert_eq!(first + last, 60.0);
    }

    #[test]
    fn a_parked_view_does_not_jump_when_rendering_resumes_later() {
        let now = Instant::now();
        let mut wheel = WheelMotion::default();
        assert!(wheel.add(now, 60.0, 0.0, 1000.0));
        assert_eq!(wheel.advance(now + Duration::from_secs(2)), 0.0);
    }

    #[test]
    fn direct_input_cancels_the_remaining_wheel_pulse() {
        let now = Instant::now();
        let mut wheel = WheelMotion::default();
        assert!(wheel.add(now, 60.0, 10.0, 1000.0));
        wheel.cancel();
        assert_eq!(wheel.advance(now + WHEEL_TIME), 0.0);
    }

    #[test]
    fn touchpad_and_shift_wheel_keep_native_deltas() {
        let lines = mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 };
        assert_eq!(smooth_distance(lines, keyboard::Modifiers::empty()), Some(60.0));
        assert_eq!(smooth_distance(lines, keyboard::Modifiers::SHIFT), None);
        assert_eq!(smooth_distance(mouse::ScrollDelta::Pixels { x: 0.0, y: -0.5 }, keyboard::Modifiers::empty()), None);
    }

    #[test]
    fn a_non_overflowing_scrollable_leaves_the_original_wheel_for_its_child() {
        use iced::advanced::clipboard;
        use iced::widget::{mouse_area, scrollable, Space};

        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT,
            iced::Pixels(14.0),
            Some("tiny-skia"),
        )).unwrap();
        let content = mouse_area(Space::new().width(240).height(100)).on_scroll(|delta| delta);
        let mut body = smooth(scrollable(content).width(240).height(200), true);
        let mut tree = Tree::new(&body);
        let limits = layout::Limits::new(Size::ZERO, Size::new(240.0, 200.0));
        let node = body.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        let bounds = layout.bounds();
        let cursor = mouse::Cursor::Available(Point::new(bounds.x + 30.0, bounds.y + 30.0));
        let event = Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
        });
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        body.as_widget_mut().update(&mut tree, &event, layout, cursor, &renderer,
            &mut clipboard::Null, &mut shell, &bounds);
        assert!(matches!(messages.as_slice(), [mouse::ScrollDelta::Lines { x, y }]
            if *x == 0.0 && *y == -1.0));
    }

    #[test]
    fn middle_pan_captures_escape_even_before_the_overlay_has_been_built() {
        use iced::advanced::clipboard;
        use iced::widget::{responsive, scrollable, Space};

        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT, iced::Pixels(14.0), Some("tiny-skia"),
        )).unwrap();
        let mut body: Element<'_, f32> = smooth(responsive(|_| {
            scrollable(Space::new().width(Length::Fill).height(900))
                .id(iced::widget::Id::new("virtual-pan-test"))
                .width(240).height(200)
                .on_scroll(|viewport| viewport.absolute_offset().y)
                .into()
        }), true);
        let mut tree = Tree::new(&body);
        let limits = layout::Limits::new(Size::ZERO, Size::new(240.0, 200.0));
        let node = body.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        let bounds = layout.bounds();
        let cursor = mouse::Cursor::Available(bounds.center());
        let mut send = |event: Event| {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            body.as_widget_mut().update(&mut tree, &event, layout, cursor, &renderer,
                &mut clipboard::Null, &mut shell, &bounds);
            (shell.is_event_captured(), messages)
        };
        assert!(send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle))).0);
        assert!(send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle))).0);
        let position = Point::new(bounds.center().x, bounds.center().y + 60.0);
        assert!(send(Event::Mouse(mouse::Event::CursorMoved { position })).0);
        let now = Instant::now();
        send(Event::Window(window::Event::RedrawRequested(now)));
        let (_, offsets) = send(Event::Window(window::Event::RedrawRequested(now + Duration::from_millis(16))));
        assert!(offsets.last().is_some_and(|offset| *offset > 0.0));

        let key = keyboard::Key::Named(keyboard::key::Named::Escape);
        let escape = Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(), modified_key: key,
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(), text: None, repeat: false,
        });
        assert!(send(escape.clone()).0);
        assert!(send(Event::Window(window::Event::RedrawRequested(now + Duration::from_millis(32)))).1.is_empty());
        assert!(!send(escape).0);
    }

    #[test]
    fn iced_scrollable_reports_intermediate_positions_and_keeps_native_input() {
        use iced::advanced::clipboard;
        use iced::widget::{scrollable, Space};

        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let renderer = runtime.block_on(<Renderer as renderer::Headless>::new(
            iced::Font::DEFAULT,
            iced::Pixels(14.0),
            Some("tiny-skia"),
        )).unwrap();
        let mut body = smooth(
            scrollable(Space::new().width(Length::Fill).height(900))
                .width(240).height(200)
                .on_scroll(|viewport| viewport.absolute_offset().y),
            true,
        );
        let mut tree = Tree::new(&body);
        let limits = layout::Limits::new(Size::ZERO, Size::new(240.0, 200.0));
        let node = body.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let layout = Layout::new(&node);
        let bounds = layout.bounds();
        let cursor = mouse::Cursor::Available(bounds.center());
        let mut send = |event: Event| {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            body.as_widget_mut().update(&mut tree, &event, layout, cursor, &renderer,
                &mut clipboard::Null, &mut shell, &bounds);
            (shell.is_event_captured(), messages)
        };
        let wheel = |delta| Event::Mouse(mouse::Event::WheelScrolled { delta });
        let line = |y| wheel(mouse::ScrollDelta::Lines { x: 0.0, y });

        let (captured, at_edge) = send(line(1.0));
        assert!(!captured && at_edge.is_empty());
        let (captured, initial) = send(line(-1.0));
        assert!(captured && initial.is_empty());
        let start = Instant::now();
        let (_, mid_frame) = send(Event::Window(window::Event::RedrawRequested(start + Duration::from_millis(32))));
        let middle = *mid_frame.last().expect("virtual lists need the intermediate viewport");
        assert!(middle > 0.0 && middle < 60.0);
        let (_, last_frame) = send(Event::Window(window::Event::RedrawRequested(start + WHEEL_TIME)));
        assert!((last_frame.last().copied().unwrap() - 60.0).abs() < 0.01);
        let (_, direct) = send(wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: -2.5 }));
        assert!((direct.last().copied().unwrap() - 62.5).abs() < 0.01);
    }
}
