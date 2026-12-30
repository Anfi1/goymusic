use super::*;

const DEAD_ZONE: f32 = 8.0;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Axis {
    #[default]
    Vertical,
    Horizontal,
}

impl Axis {
    pub(super) fn project(self, point: Point) -> f32 {
        if self == Self::Horizontal {
            point.x
        } else {
            point.y
        }
    }

    pub(super) fn accepts(self, delta: mouse::ScrollDelta, shift: bool) -> bool {
        self == Self::Vertical
            || match delta {
                mouse::ScrollDelta::Pixels { x, y } => x.abs() > y.abs(),
                mouse::ScrollDelta::Lines { x, y } if shift && !cfg!(target_os = "macos") => {
                    y != 0.0 || x != 0.0
                }
                mouse::ScrollDelta::Lines { x, y } => x.abs() > y.abs(),
            }
    }
}

pub(super) struct Pan {
    pub anchor: Point,
    axis: Axis,
    velocity: f32,
    pressed: bool,
    moved: bool,
    outside: bool,
    pub translation: Vector,
    last: Option<Instant>,
    id: Option<iced::widget::Id>,
}

impl Pan {
    pub fn new(anchor: Point, axis: Axis, id: Option<iced::widget::Id>) -> Self {
        Self {
            anchor,
            axis,
            velocity: 0.0,
            pressed: true,
            moved: false,
            outside: false,
            translation: Vector::ZERO,
            last: None,
            id,
        }
    }

    fn point_at(&mut self, position: Point, translation: Vector) {
        let origin = self.anchor + translation;
        self.steer(self.axis.project(position) - self.axis.project(origin));
    }

    fn steer(&mut self, distance: f32) {
        let travel = (distance.abs() - DEAD_ZONE).max(0.0);
        let speed = distance.signum() * (travel.powf(1.65) * 0.6);
        if !distance.is_finite() || !speed.is_finite() {
            self.velocity = 0.0;
            self.last = None;
            return;
        }
        self.moved |= self.pressed && travel > 0.0;
        if self.velocity.signum() != speed.signum() || self.velocity == 0.0 {
            self.last = None;
        }
        self.velocity = speed;
    }

    pub(super) fn poll_outside<M>(&mut self, now: Instant, shell: &mut Shell<'_, M>) {
        #[cfg(windows)]
        if self.outside {
            if let Some(point) = crate::windows::pan_cursor() {
                self.point_at(point, self.translation);
            }
            // На краю полки движение остановлено, но курсор еще может развернуться снаружи.
            shell.request_redraw_at(now + Duration::from_millis(32));
        }
        #[cfg(not(windows))]
        let _ = (now, shell);
    }

    pub fn step(&mut self, now: Instant, root: &ScrollRoot) -> Option<(f32, bool)> {
        if self.axis != root.axis || self.id != root.id || root.maximum < 0.5 {
            return None;
        }
        let dt = self.last.replace(now).map_or(0.0, |time| {
            now.saturating_duration_since(time).as_secs_f32().min(0.032)
        });
        let next = (root.position + self.velocity * dt).clamp(0.0, root.maximum);
        let advance =
            (self.velocity < 0.0 && next > 0.0) || (self.velocity > 0.0 && next < root.maximum);
        if !advance {
            self.last = None;
        }
        Some((next - root.position, advance))
    }
}

pub(super) fn handle_input<M>(
    state: &mut Option<Pan>, event: &Event, translation: Vector, shell: &mut Shell<'_, M>,
) -> bool {
    let Some(pan) = state.as_mut() else { return false; };
    let stop = match event {
        Event::Mouse(mouse::Event::CursorMoved { position }) => {
            pan.point_at(*position, translation);
            false
        }
        Event::Mouse(mouse::Event::CursorLeft | mouse::Event::CursorEntered) => {
            pan.outside = matches!(event, Event::Mouse(mouse::Event::CursorLeft));
            shell.request_redraw();
            return false;
        }
        // Короткое нажатие фиксирует автоскролл. После перетаскивания отпускание останавливает его.
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle)) => {
            std::mem::replace(&mut pan.pressed, false) && pan.moved
        }
        Event::Mouse(mouse::Event::ButtonPressed(_) | mouse::Event::WheelScrolled { .. })
        | Event::Keyboard(keyboard::Event::KeyPressed { .. })
        | Event::Touch(_) => true,
        Event::Window(window::Event::Unfocused | window::Event::Resized(_)) => {
            *state = None;
            shell.request_redraw();
            return false;
        }
        _ => return false,
    };
    if stop {
        *state = None;
    }
    shell.capture_event();
    shell.request_redraw();
    true
}

pub(super) struct Indicator<'a> {
    pub state: &'a mut Option<Pan>,
    pub translation: Vector,
}

impl<M, R: renderer::Renderer> overlay::Overlay<M, Theme, R> for Indicator<'_> {
    fn layout(&mut self, _: &R, bounds: Size) -> layout::Node {
        layout::Node::new(bounds)
    }

    fn update(
        &mut self,
        event: &Event,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &R,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
    ) {
        handle_input(self.state, event, self.translation, shell);
    }

    fn mouse_interaction(&self, _: Layout<'_>, _: mouse::Cursor, _: &R) -> mouse::Interaction {
        match self.state.as_ref().map(|pan| pan.axis) {
            Some(Axis::Horizontal) => mouse::Interaction::ResizingHorizontally,
            Some(Axis::Vertical) => mouse::Interaction::ResizingVertically,
            None => mouse::Interaction::None,
        }
    }

    fn draw(
        &self,
        renderer: &mut R,
        _: &Theme,
        _: &renderer::Style,
        _: Layout<'_>,
        _: mouse::Cursor,
    ) {
        if let Some(pan) = self.state.as_ref() {
            super::marker::draw_marker(
                renderer,
                pan.anchor + self.translation,
                pan.axis == Axis::Horizontal,
                pan.velocity,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_click_latches_and_middle_drag_stops_on_release_on_both_axes() {
        let mut messages = Vec::<()>::new();
        let mut shell = Shell::new(&mut messages);
        let pressed = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle));
        let released = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle));
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: Point::new(120.0, 130.0) });
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let mut state = Some(Pan::new(Point::ORIGIN, axis, None));
            handle_input(&mut state, &released, Vector::ZERO, &mut shell);
            handle_input(&mut state, &moved, Vector::ZERO, &mut shell);
            handle_input(&mut state, &released, Vector::ZERO, &mut shell);
            assert!(state.as_ref().is_some_and(|pan| !pan.pressed && pan.velocity > 0.0));
            handle_input(&mut state, &pressed, Vector::ZERO, &mut shell);
            assert!(state.is_none());

            let mut state = Some(Pan::new(Point::ORIGIN, axis, None));
            handle_input(&mut state, &moved, Vector::ZERO, &mut shell);
            handle_input(&mut state, &released, Vector::ZERO, &mut shell);
            assert!(state.is_none());
        }
    }

    #[test]
    fn leaving_the_window_keeps_pan_and_allows_reversing_until_focus_is_lost() {
        let mut messages = Vec::<()>::new();
        let mut shell = Shell::new(&mut messages);
        let offset = Vector::new(30.0, 10.0);
        let mut state = Some(Pan::new(Point::new(40.0, 70.0), Axis::Vertical, None));
        handle_input(&mut state, &Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Middle)), offset, &mut shell);
        handle_input(&mut state, &Event::Mouse(mouse::Event::CursorLeft), offset, &mut shell);
        let pan = state.as_mut().unwrap();
        assert!(pan.outside);
        pan.point_at(Point::new(1100.0, 80.0), offset);
        assert_eq!(pan.velocity, 0.0);
        pan.point_at(Point::new(1100.0, 900.0), offset);
        assert!(pan.velocity > 0.0);
        pan.point_at(Point::new(1100.0, -50.0), offset);
        assert!(pan.velocity < 0.0);
        handle_input(&mut state, &Event::Mouse(mouse::Event::CursorEntered), offset, &mut shell);
        assert!(!state.as_ref().unwrap().outside);
        handle_input(&mut state, &Event::Window(window::Event::Unfocused), offset, &mut shell);
        assert!(state.is_none());
    }

    #[test]
    fn ordinary_wheel_always_reaches_the_page() {
        use mouse::ScrollDelta::{Lines, Pixels};
        let row = Axis::Horizontal;
        assert!(!row.accepts(Lines { x: 0.0, y: -3.0 }, false));
        assert!(!row.accepts(Pixels { x: -0.5, y: 3.0 }, false));
        assert!(row.accepts(Pixels { x: -17.0, y: 0.3 }, false));
        assert!(row.accepts(Lines { x: 1.0, y: 0.0 }, false));
        if !cfg!(target_os = "macos") {
            assert!(row.accepts(Lines { x: 0.0, y: 1.0 }, true));
        }
    }

    #[test]
    fn pan_holds_a_neutral_zone_and_does_not_spin_at_a_boundary() {
        let mut pan = Pan::new(Point::ORIGIN, Axis::Vertical, None);
        let mut root = ScrollRoot {
            maximum: 100.0,
            ..Default::default()
        };
        let start = Instant::now();
        pan.steer(DEAD_ZONE);
        assert_eq!(pan.step(start, &root), Some((0.0, false)));
        assert!(!pan.moved);
        pan.steer(80.0);
        assert!(pan.moved);
        assert_eq!(pan.step(start, &root), Some((0.0, true)));
        let tick = start + Duration::from_millis(16);
        assert!(pan.step(tick, &root).unwrap().0 > 0.0);
        root.position = 99.0;
        assert_eq!(
            pan.step(tick + Duration::from_secs(2), &root),
            Some((1.0, false))
        );
        root.position = 100.0;
        pan.steer(-80.0);
        assert_eq!(pan.step(tick, &root), Some((0.0, true)));
        assert!(pan.step(tick + Duration::from_millis(8), &root).unwrap().0 < 0.0);
        root.axis = Axis::Horizontal;
        assert_eq!(pan.step(tick, &root), None);
    }

    #[test]
    fn pan_keeps_accelerating_at_large_travel_and_clips_at_boundaries() {
        let mut pan = Pan::new(Point::ORIGIN, Axis::Vertical, None);
        let mut root = ScrollRoot {
            position: 5_000.0,
            maximum: 10_000.0,
            ..Default::default()
        };
        let start = Instant::now();
        let step = Duration::from_millis(16);

        pan.steer(300.0);
        assert_eq!(pan.step(start, &root), Some((0.0, true)));
        let t1 = start + step;
        let (d300, adv300) = pan.step(t1, &root).unwrap();
        assert!(adv300);
        assert!(d300 > 3600.0 * step.as_secs_f32());

        pan.steer(600.0);
        let t2 = t1 + step;
        let (d600, adv600) = pan.step(t2, &root).unwrap();
        assert!(adv600);
        assert!(d600 > d300);

        pan.steer(-300.0);
        assert_eq!(pan.step(t2, &root), Some((0.0, true)));
        let t3 = t2 + step;
        let (dn300, advn300) = pan.step(t3, &root).unwrap();
        assert!(advn300);
        assert!(dn300 < 0.0);

        pan.steer(-600.0);
        let t4 = t3 + step;
        let (dn600, advn600) = pan.step(t4, &root).unwrap();
        assert!(advn600);
        assert!(dn600 < dn300);

        root.position = 9_950.0;
        pan.steer(600.0);
        assert_eq!(pan.step(t4, &root), Some((0.0, true)));
        let t5 = t4 + step;
        assert_eq!(pan.step(t5, &root), Some((50.0, false)));

        root.position = 50.0;
        pan.steer(-600.0);
        assert_eq!(pan.step(t5, &root), Some((0.0, true)));
        assert_eq!(pan.step(t5 + step, &root), Some((-50.0, false)));
    }

    #[test]
    fn pan_non_finite_input_does_not_poison_scroll_state() {
        let mut pan = Pan::new(Point::ORIGIN, Axis::Horizontal, None);
        let root = ScrollRoot {
            position: 500.0,
            maximum: 1_000.0,
            axis: Axis::Horizontal,
            ..Default::default()
        };
        let start = Instant::now();
        let step = Duration::from_millis(16);

        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN] {
            pan.steer(invalid);
            assert!(!pan.moved);
            assert_eq!(pan.step(start, &root), Some((0.0, false)));
        }

        pan.steer(300.0);
        assert_eq!(pan.step(start, &root), Some((0.0, true)));
        let t1 = start + step;
        assert!(pan.step(t1, &root).unwrap().0 > 0.0);

        pan.steer(f32::NAN);
        let t2 = t1 + step;
        assert_eq!(pan.step(t2, &root), Some((0.0, false)));

        pan.steer(300.0);
        assert_eq!(pan.step(t2, &root), Some((0.0, true)));
        assert!(pan.step(t2 + step, &root).unwrap().0 > 0.0);
    }
}
