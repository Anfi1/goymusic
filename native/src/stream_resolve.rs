use std::time::{Duration, Instant};

pub fn retryable_failure(error: &str) -> bool {
    matches!(error, "Failed to obtain stream URL" | "Catalog disconnected")
}

pub fn blocks_advance(error: &str) -> bool {
    matches!(error, "rate_limited" | "HTTP 429" | "YouTube rate limit reached. Try again later."
        | "SoundCloud rate limit reached. Try again later." | "Connect a SoundCloud account"
        | crate::sc_auth::UNAUTHORIZED | "not authenticated" | "Yandex Music authorization expired"
        | "Yandex Music is not connected" | "Yandex account changed")
}

#[test]
fn provider_limits_and_missing_sessions_are_not_track_failures() {
    for reason in ["rate_limited", "HTTP 429", "Connect a SoundCloud account",
        crate::sc_auth::UNAUTHORIZED, "not authenticated", "Yandex Music authorization expired",
        "Yandex Music is not connected", "Yandex account changed", "SoundCloud rate limit reached. Try again later."]
    {
        assert!(blocks_advance(reason));
        assert!(!retryable_failure(reason));
    }
    for reason in ["Video unavailable", "Failed to obtain stream URL", "Audio stream timed out", "HTTP 403"] {
        assert!(!blocks_advance(reason));
    }
}

#[test]
fn retry_temporary_stream_failures_only() {
    assert!(retryable_failure("Failed to obtain stream URL"));
    assert!(retryable_failure("Catalog disconnected"));
    for reason in ["Cancelled", "Track request timed out", "Connect a SoundCloud account", "Missing track ID"] {
        assert!(!retryable_failure(reason));
    }
}

pub const MAX_ACTIVE: usize = 2;
const SWITCH_DEBOUNCE: Duration = Duration::from_millis(120);

#[derive(Debug, PartialEq, Eq)]
pub enum Dispatch {
    Start,
    Wait,
    WakeAt(Instant),
}

#[derive(Default)]
pub struct RemoteResolves {
    active: [Option<u64>; MAX_ACTIVE],
    current: Option<(u64, crate::catalog::CatalogCall)>,
    pending: Option<(u64, Instant)>,
    wake_armed: bool,
    prefetch_active: bool,
}

impl RemoteResolves {
    pub fn request(&mut self, generation: u64, now: Instant) -> Dispatch {
        // У YouTube и SoundCloud один канал RPC и общий лимит параллельных запросов.
        let slots = &self.active;
        if slots.contains(&Some(generation)) {
            return Dispatch::Wait;
        }
        if self.prefetch_active && slots.iter().any(Option::is_some) {
            self.defer(generation, now);
            return Dispatch::Wait;
        }
        let Some(slot) = slots.iter().position(Option::is_none) else {
            self.defer(generation, now);
            return Dispatch::Wait;
        };
        if slots.iter().any(Option::is_some) {
            let deadline = self.defer(generation, now);
            if now < deadline {
                if self.wake_armed {
                    return Dispatch::Wait;
                }
                self.wake_armed = true;
                return Dispatch::WakeAt(deadline);
            }
        }
        self.active[slot] = Some(generation);
        self.pending = None;
        Dispatch::Start
    }

    fn defer(&mut self, generation: u64, now: Instant) -> Instant {
        if let Some((_, deadline)) = self.pending.filter(|(pending, _)| *pending == generation) {
            return deadline;
        }
        let deadline = now + SWITCH_DEBOUNCE;
        self.pending = Some((generation, deadline));
        deadline
    }

    pub fn track_call(&mut self, generation: u64, call: crate::catalog::CatalogCall) {
        debug_assert!(self.active.contains(&Some(generation)));
        self.current = Some((generation, call));
    }

    pub fn start_prefetch(&mut self) -> bool {
        if self.prefetch_active || self.pending.is_some() || self.active.iter().any(Option::is_some) {
            return false;
        }
        self.prefetch_active = true;
        true
    }

    pub fn finish_prefetch(&mut self) {
        self.prefetch_active = false;
    }

    pub fn cancel_current(&mut self) {
        self.pending = None;
        if let Some((_, call)) = self.current.take() {
            call.cancel_playback();
        }
    }

    pub fn wake(&mut self) {
        self.wake_armed = false;
    }

    pub fn finish(&mut self, generation: u64) -> bool {
        let Some(slot) = self.active.iter_mut().find(|slot| **slot == Some(generation)) else {
            return false;
        };
        *slot = None;
        if self.current.as_ref().is_some_and(|(id, _)| *id == generation) {
            self.current = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefetch_shares_the_cap_without_delaying_the_first_explicit_resolve() {
        let now = Instant::now();
        let mut state = RemoteResolves::default();
        assert!(state.start_prefetch());
        assert!(!state.start_prefetch());
        assert_eq!(state.request(1, now), Dispatch::Start);
        assert_eq!(state.request(2, now), Dispatch::Wait);
        state.finish_prefetch();
        assert!(!state.start_prefetch());
        assert_eq!(state.request(2, now + SWITCH_DEBOUNCE), Dispatch::Start);
        assert!(state.finish(1));
        assert!(state.finish(2));
        assert!(state.start_prefetch());
    }

    #[test]
    fn switching_services_cancels_the_previous_call_and_keeps_its_slot_until_ack() {
        let now = Instant::now();
        let mut state = RemoteResolves::default();
        assert_eq!(state.request(1, now), Dispatch::Start);
        let call = crate::catalog::CatalogCall::new();
        state.track_call(1, call.clone());
        state.cancel_current();
        assert!(state.current.is_none());
        assert_eq!(state.request(2, now), Dispatch::WakeAt(now + SWITCH_DEBOUNCE));
        state.wake();
        assert_eq!(state.request(2, now + SWITCH_DEBOUNCE), Dispatch::Start);
        state.track_call(2, crate::catalog::CatalogCall::new());
        assert_eq!(state.request(3, now), Dispatch::Wait);
        assert!(state.finish(1));
        assert_eq!(state.current.as_ref().unwrap().0, 2);
    }

    #[test]
    fn first_and_only_remote_never_waits() {
        let now = Instant::now();
        let mut state = RemoteResolves::default();
        assert_eq!(state.request(1, now), Dispatch::Start);
        assert!(state.finish(1));
        assert_eq!(state.request(2, now), Dispatch::Start);
    }

    #[test]
    fn rapid_switches_keep_one_timer_and_only_the_latest_choice() {
        let now = Instant::now();
        let mut state = RemoteResolves::default();
        let latest = now + Duration::from_millis(40);
        assert_eq!(state.request(1, now), Dispatch::Start);
        assert_eq!(state.request(2, now), Dispatch::WakeAt(now + SWITCH_DEBOUNCE));
        assert_eq!(state.request(3, latest), Dispatch::Wait);
        state.wake();
        assert_eq!(state.request(3, now + SWITCH_DEBOUNCE), Dispatch::WakeAt(latest + SWITCH_DEBOUNCE));
        state.wake();
        assert_eq!(state.request(3, latest + SWITCH_DEBOUNCE), Dispatch::Start);
        assert_eq!(state.active, [Some(1), Some(3)]);
    }

    #[test]
    fn two_slots_stay_occupied_until_their_own_replies_and_latest_survives() {
        let now = Instant::now();
        let mut state = RemoteResolves::default();
        assert_eq!(state.request(1, now), Dispatch::Start);
        assert_eq!(state.request(2, now), Dispatch::WakeAt(now + SWITCH_DEBOUNCE));
        state.wake();
        let now = now + SWITCH_DEBOUNCE;
        assert_eq!(state.request(2, now), Dispatch::Start);
        for generation in 3..1000 {
            assert_eq!(state.request(generation, now), Dispatch::Wait);
        }
        assert!(!state.finish(3));
        assert!(state.finish(2));
        assert!(!state.finish(2));
        assert_eq!(state.request(999, now + SWITCH_DEBOUNCE), Dispatch::Start);
        assert_eq!(state.request(999, now + SWITCH_DEBOUNCE), Dispatch::Wait);
        assert_eq!(state.active, [Some(1), Some(999)]);
    }

    #[test]
    fn completing_last_active_call_advances_pending_before_the_wake() {
        let now = Instant::now();
        let mut state = RemoteResolves::default();
        assert_eq!(state.request(1, now), Dispatch::Start);
        assert_eq!(state.request(2, now), Dispatch::WakeAt(now + SWITCH_DEBOUNCE));
        assert!(state.finish(1));
        assert_eq!(state.request(2, now), Dispatch::Start);
        state.wake();
        assert_eq!(state.request(2, now + SWITCH_DEBOUNCE), Dispatch::Wait);
    }
}
