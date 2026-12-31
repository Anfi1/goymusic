use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Recovery {
    failures: u32,
    next: Option<Instant>,
}

pub(crate) struct Retry {
    pub at: Instant,
    pub reset_surface: bool,
    pub reset_device: bool,
}

impl Recovery {
    pub fn wait_until(&self, now: Instant) -> Option<Instant> {
        self.next.filter(|&at| at > now)
    }

    pub fn succeeded(&mut self) {
        *self = Self::default();
    }

    pub fn failed(&mut self, now: Instant) -> Retry {
        self.failures = self.failures.saturating_add(1);
        // Единичный пропуск кадра не требует нового устройства. При затяжном
        // сбое ограничиваем частоту повторов, в том числе при активной анимации.
        let delay = match self.failures {
            1..=3 => 16,
            4..=6 => 64,
            7..=10 => 250,
            _ => 1000,
        };
        let at = now + Duration::from_millis(delay);
        self.next = Some(at);
        let reset_device = self.failures == 6 || self.failures.is_multiple_of(16);
        Retry {
            at,
            reset_surface: self.failures == 3 || reset_device,
            reset_device,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_consecutive_errors_escalate() {
        let mut recovery = Recovery::default();
        let mut now = Instant::now();
        for attempt in 1..=16 {
            let retry = recovery.failed(now);
            assert_eq!(retry.reset_surface, matches!(attempt, 3 | 6 | 16));
            assert_eq!(retry.reset_device, matches!(attempt, 6 | 16));
            assert_eq!(recovery.wait_until(now), Some(retry.at));
            assert_eq!(recovery.wait_until(retry.at), None);
            if attempt > 10 {
                assert_eq!(retry.at - now, Duration::from_secs(1));
            }
            now = retry.at;
        }
        recovery.succeeded();
        assert_eq!(recovery.wait_until(now), None);
        assert!(!recovery.failed(now).reset_surface);
    }

    #[test]
    fn success_cancels_pending_retry() {
        let now = Instant::now();
        let mut recovery = Recovery::default();
        for _ in 0..8 {
            assert!(!recovery.failed(now).reset_surface);
            recovery.succeeded();
            assert_eq!(recovery.wait_until(now), None);
        }
    }
}
