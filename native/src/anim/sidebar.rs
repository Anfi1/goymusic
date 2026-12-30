use super::panel_ease;
use std::time::Instant;

#[derive(Clone, Copy)]
struct Active {
    start: Instant,
    from: f32,
    target: f32,
    duration: f32,
    reverse_target: f32,
    shortening: f32,
}

#[derive(Default)]
pub struct PanelMotion {
    active: Option<Active>,
    pub value: f32,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    (f64::from(a) * (1.0 - f64::from(t)) + f64::from(b) * f64::from(t)) as f32
}

impl PanelMotion {
    pub fn at(value: f32) -> Self {
        Self {
            active: None,
            value,
        }
    }

    fn snap(&mut self, target: f32) -> bool {
        self.value = target;
        self.active = None;
        false
    }

    pub fn step(&mut self, now: Instant, target: f32, duration: f32) -> bool {
        if duration <= 0.0 || !duration.is_finite() {
            return self.snap(target);
        }
        let (mut reverse_target, mut shortening) = (self.value, 1.0);
        if let Some(a) = self.active {
            let elapsed = now.saturating_duration_since(a.start).as_secs_f32();
            if elapsed >= a.duration {
                self.value = a.target;
                self.active = None;
                reverse_target = self.value;
            } else {
                let p = panel_ease((elapsed / a.duration).clamp(0.0, 1.0));
                self.value = lerp(a.from, a.target, p);
                if target == a.target {
                    return true;
                }
                // При реверсе CSS сокращает время пропорционально уже пройденной части перехода.
                if target == a.reverse_target {
                    reverse_target = a.target;
                    shortening = (p * a.shortening + (1.0 - a.shortening))
                        .abs()
                        .clamp(0.0, 1.0);
                } else {
                    reverse_target = self.value;
                }
            }
        }
        let next_dur = duration * shortening;
        if self.value == target || next_dur <= 0.0 || !next_dur.is_finite() {
            return self.snap(target);
        }
        self.active = Some(Active {
            start: now,
            from: self.value,
            target,
            duration: next_dur,
            reverse_target,
            shortening,
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const FULL: f32 = 0.3;
    const WIDE: f32 = 212.0;
    const NARROW: f32 = 58.0;

    #[test]
    fn reversal_shortens_and_keeps_continuity() {
        let start = Instant::now();
        let mut panel = PanelMotion::at(WIDE);
        assert!(!panel.step(start, WIDE, FULL));
        assert!(panel.step(start, NARROW, FULL));
        let turn = start + Duration::from_millis(75);
        let covered = panel_ease(0.25);
        assert!(panel.step(turn, WIDE, FULL));
        assert!((panel.value - lerp(WIDE, NARROW, covered)).abs() < 1e-4);
        assert!(panel.step(turn + Duration::from_secs_f32(0.29 * covered), WIDE, FULL));
        assert!(!panel.step(turn + Duration::from_secs_f32(0.31 * covered), WIDE, FULL));
        assert_eq!(panel.value, WIDE);
    }

    #[test]
    fn repeated_reversal_uses_previous_shortening_factor() {
        let start = Instant::now();
        let mut panel = PanelMotion::at(WIDE);
        let turn = start + Duration::from_millis(75);
        let first = panel_ease(0.25);
        let second = 1.0 - first + panel_ease(0.5) * first;
        let again = turn + Duration::from_secs_f32(0.15 * first);
        assert!(panel.step(start, NARROW, FULL));
        assert!(panel.step(turn, WIDE, FULL));
        assert!(panel.step(again, NARROW, FULL));
        assert!(panel.step(again + Duration::from_secs_f32(0.29 * second), NARROW, FULL));
        assert!(!panel.step(again + Duration::from_secs_f32(0.31 * second), NARROW, FULL));
        assert_eq!(panel.value, NARROW);
    }

    #[test]
    fn resizing_to_a_different_width_uses_full_duration() {
        let start = Instant::now();
        let mut panel = PanelMotion::at(NARROW);
        let resize = start + Duration::from_millis(75);
        panel.step(start, WIDE, FULL);
        panel.step(resize, 176.0, FULL);
        assert!(panel.step(resize + Duration::from_millis(290), 176.0, FULL));
        assert!(!panel.step(resize + Duration::from_millis(300), 176.0, FULL));
        assert_eq!(panel.value, 176.0);
    }

    #[test]
    fn disabling_motion_and_immediate_reversal_cancel_the_transition() {
        let start = Instant::now();
        let mut panel = PanelMotion::at(WIDE);
        assert!(panel.step(start, NARROW, FULL));
        assert!(!panel.step(start, WIDE, FULL));
        assert!(panel.step(start, NARROW, FULL));
        assert!(!panel.step(start + Duration::from_millis(60), NARROW, 0.0));
        assert_eq!(panel.value, NARROW);
    }
}
