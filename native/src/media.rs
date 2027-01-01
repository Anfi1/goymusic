use std::time::Duration;
use iced::{futures::channel::mpsc::unbounded, window, Task};
use souvlaki::{MediaControlEvent as E, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};
use crate::{catalog::Track, Message, Phase};

pub fn handle(id: window::Id) -> Task<Message> {
    window::run(id, |window| match window.window_handle().map(|h| h.as_raw()) {
        Ok(window::raw_window_handle::RawWindowHandle::Win32(h)) => Message::Hwnd(h.hwnd.get()),
        _ => Message::Hwnd(0),
    })
}

pub struct Session(MediaControls);

fn safe_duration(seconds: f64) -> Option<Duration> {
    (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds))
}

fn non_empty_text(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

impl Session {
    pub fn attach(hwnd: isize) -> Result<(Self, Task<Message>), String> {
        if hwnd == 0 { return Err("Window handle unavailable".into()); }
        let mut controls = MediaControls::new(PlatformConfig {
            display_name: "GoyMusic Deck", dbus_name: "GoyMusicDeck", hwnd: Some(hwnd as *mut _),
        }).map_err(|e| format!("{e:?}"))?;
        let (tx, rx) = unbounded();
        controls.attach(move |event| {
            let message = match event {
                E::Play => Message::SetPlaying(true),
                E::Pause => Message::SetPlaying(false),
                E::Toggle => Message::Toggle,
                E::Next => Message::Next,
                E::Previous => Message::Previous,
                E::Stop => Message::Stop,
                E::Seek(direction) => {
                    let delta = if direction == SeekDirection::Forward { 5.0 } else { -5.0 };
                    crate::diag_log::info("smtc", &format!("seek delta={delta:.1}"));
                    Message::SeekBy(delta)
                }
                E::SeekBy(direction, amount) => {
                    let delta = amount.as_secs_f64() * if direction == SeekDirection::Forward { 1.0 } else { -1.0 };
                    crate::diag_log::info("smtc", &format!("seek_by delta={delta:.2}"));
                    Message::SeekBy(delta)
                }
                E::SetPosition(position) => {
                    let target = position.0.as_secs_f64();
                    crate::diag_log::info("smtc", &format!("set_position target={target:.2}"));
                    Message::Seek(target)
                }
                _ => return,
            };
            let _ = tx.unbounded_send(message);
        }).map_err(|e| format!("{e:?}"))?;
        Ok((Self(controls), Task::run(rx, |msg| msg)))
    }

    pub fn metadata(&mut self, track: &Track, duration: Option<f64>) {
        let title = non_empty_text(&track.title).or(Some("GoyMusic"));
        let artist = non_empty_text(&track.artist);
        let _ = self.0.set_metadata(MediaMetadata {
            title,
            artist,
            duration: duration.and_then(safe_duration),
            ..Default::default()
        });
    }

    pub fn playback(&mut self, phase: Phase, position: f64) {
        let progress = safe_duration(position).map(MediaPosition);
        let _ = self.0.set_playback(match phase {
            Phase::Playing => MediaPlayback::Playing { progress },
            Phase::Paused => MediaPlayback::Paused { progress },
            _ => MediaPlayback::Stopped,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_duration_rejects_non_finite_and_negative_values() {
        assert_eq!(safe_duration(-1.0), None);
        assert_eq!(safe_duration(f64::NAN), None);
        assert_eq!(safe_duration(f64::INFINITY), None);
        assert_eq!(safe_duration(0.0), Some(Duration::ZERO));
        assert_eq!(safe_duration(12.5), Some(Duration::from_secs_f64(12.5)));
    }

    #[test]
    fn non_empty_text_trims_and_rejects_blanks() {
        assert_eq!(non_empty_text(""), None);
        assert_eq!(non_empty_text("   \t\n "), None);
        assert_eq!(non_empty_text(" Track "), Some("Track"));
    }
}
