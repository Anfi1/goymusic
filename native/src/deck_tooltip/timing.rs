use std::time::{Duration, Instant};
use iced::{Point, Size};

const DWELL: Duration = Duration::from_millis(700);
const FADE_IN: Duration = Duration::from_millis(180);
const FADE_OUT: Duration = Duration::from_millis(300);
const MARGIN: f32 = 8.0;

#[derive(Debug, Clone, Copy)]
struct Fade {
    start: Instant,
    from: f32,
    show: bool,
}

#[derive(Debug, Default)]
pub(super) struct Motion {
    over: bool,
    dwell: Option<Instant>,
    fade: Option<Fade>,
    alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Redraw {
    pub now: bool,
    pub at: Option<Instant>,
}

impl Motion {
    pub fn update(&mut self, now: Instant, over: bool, instant: bool, animate: bool) -> Redraw {
        let entered = over && !self.over;
        self.over = over;

        if !over {
            self.dwell = None;
            self.step_fade(now, animate);
            self.set_target(now, false, animate);
        } else {
            if instant {
                self.dwell = None;
            } else if entered {
                self.dwell = Some(now + DWELL);
            }

            if let Some(deadline) = self.dwell {
                if now >= deadline {
                    self.dwell = None;
                    self.step_fade(deadline, animate);
                    self.set_target(deadline, true, animate);
                    self.step_fade(now, animate);
                } else {
                    self.step_fade(now, animate);
                }
            } else {
                self.step_fade(now, animate);
                self.set_target(now, true, animate);
            }
        }

        Redraw { now: self.fade.is_some(), at: self.dwell }
    }

    pub fn opacity(&self) -> f32 {
        self.alpha
    }

    fn set_target(&mut self, now: Instant, show: bool, animate: bool) {
        let target = if show { 1.0 } else { 0.0 };
        if !animate || (self.alpha - target).abs() <= f32::EPSILON {
            self.alpha = target;
            self.fade = None;
        } else if !matches!(self.fade, Some(f) if f.show == show) {
            self.fade = Some(Fade { start: now, from: self.alpha, show });
        }
    }

    fn step_fade(&mut self, now: Instant, animate: bool) {
        let Some(fade) = self.fade else { return };
        let target = if fade.show { 1.0 } else { 0.0 };
        if !animate {
            self.alpha = target;
            self.fade = None;
            return;
        }
        let dur = if fade.show { FADE_IN } else { FADE_OUT };
        let elapsed = now.saturating_duration_since(fade.start);
        if elapsed >= dur {
            self.alpha = target;
            self.fade = None;
            return;
        }
        let t = elapsed.as_secs_f32() / dur.as_secs_f32();
        let eased = if fade.show {
            crate::anim::cubic_bezier(t, 0.0, 0.0, 0.2, 1.0)
        } else {
            crate::anim::cubic_bezier(t, 0.4, 0.0, 1.0, 1.0)
        };
        self.alpha = (fade.from + (target - fade.from) * eased).clamp(0.0, 1.0);
    }
}

pub(super) fn origin(cursor: Point, bubble: Size, viewport: Size) -> Point {
    let x = (cursor.x + 14.0).min(viewport.width - bubble.width - MARGIN).max(MARGIN);
    let y = if cursor.y - 28.0 < MARGIN { cursor.y + 20.0 } else { cursor.y - 28.0 };
    let y = y.min(viewport.height - bubble.height - MARGIN).max(MARGIN);
    Point::new(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn dwell_cancel_late_frame_and_snap() {
        let t0 = Instant::now();
        let mut m = Motion::default();

        assert_eq!(m.update(t0, true, false, true), Redraw { now: false, at: Some(t0 + ms(700)) });
        assert_eq!(m.update(t0 + ms(300), true, false, true), Redraw { now: false, at: Some(t0 + ms(700)) });
        assert_eq!(m.opacity(), 0.0);

        assert_eq!(m.update(t0 + ms(400), false, false, true), Redraw { now: false, at: None });
        assert_eq!(m.update(t0 + ms(700), false, false, true), Redraw { now: false, at: None });
        assert_eq!(m.opacity(), 0.0);

        let t1 = t0 + ms(800);
        assert_eq!(m.update(t1, true, false, true), Redraw { now: false, at: Some(t1 + ms(700)) });
        assert_eq!(m.update(t1 + ms(790), true, false, true), Redraw { now: true, at: None });
        assert!((m.opacity() - crate::anim::cubic_bezier(0.5, 0.0, 0.0, 0.2, 1.0)).abs() < 1e-5);
        assert_eq!(m.update(t1 + ms(880), true, false, true), Redraw { now: false, at: None });
        assert_eq!(m.opacity(), 1.0);
        assert_eq!(m.update(t1 + ms(950), true, false, true), Redraw { now: false, at: None });

        let mut snap = Motion::default();
        assert_eq!(snap.update(t0, true, false, false), Redraw { now: false, at: Some(t0 + ms(700)) });
        assert_eq!(snap.opacity(), 0.0);
        assert_eq!(snap.update(t0 + ms(700), true, false, false), Redraw { now: false, at: None });
        assert_eq!(snap.opacity(), 1.0);
    }

    #[test]
    fn reentry_finishes_fade_and_restarts_dwell() {
        let t0 = Instant::now();
        let mut m = Motion::default();

        assert_eq!(m.update(t0, true, true, true), Redraw { now: true, at: None });
        assert_eq!(m.update(t0 + ms(180), true, true, true), Redraw { now: false, at: None });
        assert_eq!(m.opacity(), 1.0);

        let t1 = t0 + ms(200);
        assert_eq!(m.update(t1, false, false, true), Redraw { now: true, at: None });
        let t2 = t1 + ms(150);
        assert_eq!(m.update(t2, true, false, true), Redraw { now: true, at: Some(t2 + ms(700)) });
        assert!(m.opacity() > 0.0 && m.opacity() < 1.0);

        assert_eq!(m.update(t1 + ms(300), true, false, true), Redraw { now: false, at: Some(t2 + ms(700)) });
        assert_eq!(m.opacity(), 0.0);
        assert_eq!(m.update(t2 + ms(699), true, false, true), Redraw { now: false, at: Some(t2 + ms(700)) });
        assert_eq!(m.opacity(), 0.0);

        assert_eq!(m.update(t2 + ms(700), true, false, true), Redraw { now: true, at: None });
        assert_eq!(m.update(t2 + ms(790), false, false, true), Redraw { now: true, at: None });
        let peak = m.opacity();
        assert!(peak > 0.0 && peak < 1.0);

        assert_eq!(m.update(t2 + ms(890), true, true, true), Redraw { now: true, at: None });
        let mid = m.opacity();
        assert!(mid > 0.0 && mid < peak);
        assert_eq!(m.update(t2 + ms(980), true, true, true), Redraw { now: true, at: None });
        assert!(m.opacity() > mid && m.opacity() < 1.0);
        assert_eq!(m.update(t2 + ms(1070), true, true, true), Redraw { now: false, at: None });
        assert_eq!(m.opacity(), 1.0);
    }

    #[test]
    fn origin_clamps_margins_and_tiny_viewports() {
        let bubble = Size::new(80.0, 24.0);
        let vp = Size::new(400.0, 300.0);
        assert_eq!(origin(Point::new(100.0, 100.0), bubble, vp), Point::new(114.0, 72.0));
        assert_eq!(origin(Point::new(100.0, 35.0), bubble, vp), Point::new(114.0, 55.0));
        assert_eq!(origin(Point::new(395.0, 299.0), Size::new(80.0, 40.0), vp), Point::new(312.0, 252.0));
        assert_eq!(origin(Point::new(10.0, 10.0), Size::new(100.0, 40.0), Size::new(20.0, 12.0)), Point::new(8.0, 8.0));
        assert_eq!(origin(Point::new(-30.0, -30.0), bubble, vp), Point::new(8.0, 8.0));
    }
}
