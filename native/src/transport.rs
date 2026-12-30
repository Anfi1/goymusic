use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc::{unbounded, UnboundedReceiver};

use crate::audio::{dsp::Band, notify_proxy, ProxyAction, PcmBuffer, PlaybackError, Player, PreparedDecoder};
use crate::stream_cache::ResolvedStream;

pub(crate) const SPECTRUM_INTERVAL: Duration = Duration::from_millis(33);
const STATUS_INTERVAL: Duration = Duration::from_millis(200);
const STARTUP_STATUS_INTERVAL: Duration = Duration::from_millis(12);
const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(12);
const FIRST_AUDIO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct StreamProgress {
    last: Option<(f64, Instant)>,
    awaiting_first_audio: bool,
}

impl StreamProgress {
    fn new_track() -> Self {
        Self { last: None, awaiting_first_audio: true }
    }

    fn reset_clock(&mut self) {
        self.last = None;
    }

    fn stall_error(&mut self, position: f64, presented: bool, now: Instant) -> Option<PlaybackError> {
        // Сохраненная позиция есть и до того, как на выход поступит первый кадр.
        if presented { self.awaiting_first_audio = false; }
        let timeout = if self.awaiting_first_audio { FIRST_AUDIO_TIMEOUT } else { STREAM_STALL_TIMEOUT };
        match self.last {
            Some((last_position, last_change)) if position == last_position => {
                (now.duration_since(last_change) >= timeout).then(|| PlaybackError {
                    message: "Audio stream timed out".into(),
                    retry_stream: self.awaiting_first_audio,
                })
            }
            _ => {
                self.last = Some((position, now));
                None
            }
        }
    }
}

#[derive(Default)]
struct BufferUpdates {
    last_range: Option<(f64, f64)>,
    filling: bool,
}

impl BufferUpdates {
    fn sample(&mut self, generation: u64, seek: u64, buffer: PcmBuffer) -> Option<Event> {
        self.filling = buffer.filling;
        if self.last_range == buffer.range {
            return None;
        }
        self.last_range = buffer.range;
        Some(Event::Buffered { generation, seek, range: buffer.range })
    }
}

#[cfg(test)]
mod buffer_tests {
    use super::*;

    #[test]
    fn publishes_real_changes_and_stops_polling_when_full() {
        let mut updates = BufferUpdates::default();
        let range = Some((10.0, 10.5));
        assert!(updates.sample(3, 5, PcmBuffer { range: None, filling: true }).is_none());
        assert!(updates.filling);
        assert!(matches!(updates.sample(3, 5, PcmBuffer { range, filling: false }),
            Some(Event::Buffered { generation: 3, seek: 5, range: observed }) if observed == range));
        assert!(!updates.filling);
        assert!(updates.sample(3, 5, PcmBuffer { range, filling: false }).is_none());
    }

    #[test]
    fn first_audio_stall_at_restored_position_retries_before_full_timeout() {
        let start = Instant::now();
        let mut progress = StreamProgress::new_track();
        assert!(progress.stall_error(42.0, false, start).is_none());
        assert!(progress.stall_error(42.0, false, start + FIRST_AUDIO_TIMEOUT).unwrap().retry_stream);
    }

    #[test]
    fn playback_and_seek_use_the_regular_deadline_without_refreshing_the_url() {
        let start = Instant::now();
        for (mut progress, presented) in [(StreamProgress::new_track(), true), (StreamProgress::default(), false)] {
            assert!(progress.stall_error(42.0, presented, start).is_none());
            assert!(progress.stall_error(42.0, presented, start + FIRST_AUDIO_TIMEOUT).is_none());
            assert!(!progress.stall_error(42.0, presented, start + STREAM_STALL_TIMEOUT).unwrap().retry_stream);
        }
    }

    #[test]
    fn stalled_stream_deadline_restarts_when_audio_advances() {
        let mut progress = StreamProgress::default();
        let started = Instant::now();
        let deadline = started + STREAM_STALL_TIMEOUT;
        assert!(progress.stall_error(0.0, false, started).is_none());
        assert!(progress.stall_error(0.0, false, deadline).is_some());
        assert!(progress.stall_error(0.5, true, deadline).is_none());
        assert!(progress.stall_error(0.5, true, deadline + STREAM_STALL_TIMEOUT / 2).is_none());
        assert!(progress.stall_error(0.5, true, deadline + STREAM_STALL_TIMEOUT).is_some());
    }
}

#[derive(Default)]
pub struct SpectrumFrame {
    generation: u64,
    revision: u64,
    seek: u64,
    sample_rate: u32,
    bins: Vec<f32>,
}

impl SpectrumFrame {
    pub fn generation(&self) -> u64 { self.generation }
    pub fn revision(&self) -> u64 { self.revision }
    pub fn seek(&self) -> u64 { self.seek }
    pub fn sample_rate(&self) -> u32 { self.sample_rate }
    pub fn bins(&self) -> &[f32] { &self.bins }
}

fn invalidate_spectrum(shared: &Mutex<SpectrumFrame>) {
    let mut frame = shared.lock().unwrap_or_else(|e| e.into_inner());
    frame.generation = frame.generation.wrapping_add(1);
    frame.revision = 0;
    frame.sample_rate = 0;
    frame.bins.clear();
}

fn acknowledge_seek(shared: &Mutex<SpectrumFrame>, seek: u64) {
    invalidate_spectrum(shared);
    // Публикация кадров идет из этого же потока и не может вклиниться между двумя записями.
    shared.lock().unwrap_or_else(|e| e.into_inner()).seek = seek;
}

fn sync_spectrum(player: &mut Option<Player>, enabled: bool) -> u32 {
    if let Some(player) = player {
        player.set_spectrum_enabled(enabled);
        if enabled { return player.spectrum_sample_rate() }
    }
    0
}

const OUTPUT_GRACE: Duration = Duration::from_secs(2);

pub enum Command {
    Clear(u64, u64),
    Switch(u64, u64),
    Load(u64, String, f64, bool, Option<f64>),
    Prepare { next: ResolvedStream, early: bool },
    DiscardPrepared,
    Playing(bool),
    Seek(f64, u64),
    Save(crate::preferences::Preferences),
    Volume(f32),
    Equalizer(Vec<Band>),
    Normalization(bool),
    Loudness(u64, Option<f64>),
    Spectrum(bool),
    Visible(bool),
    Quit,
}

fn coalesce_controls(mut command: Command, rx: &Receiver<Command>) -> (Command, Option<Command>) {
    if matches!(&command, Command::Seek(..) | Command::Equalizer(_)) {
        let kind = std::mem::discriminant(&command);
        for next in rx.try_iter().take(32) {
            if std::mem::discriminant(&next) != kind {
                // Граница серии остается первой командой на следующей итерации.
                return (command, Some(next));
            }
            command = next;
        }
    }
    (command, None)
}

#[cfg(test)]
mod seek_command_tests {
    use super::*;

    #[test]
    fn equalizer_drag_applies_last_curve_before_each_boundary() {
        for boundary in [Command::Playing(true), Command::Seek(1.0, 1),
                Command::Load(2, "fixture".into(), 0.0, true, None)] {
            let (tx, rx) = mpsc::channel();
            let kind = std::mem::discriminant(&boundary);
            let bands = crate::equalizer::flat_preset().bands.clone();
            for cmd in [Command::Equalizer(bands.clone()), boundary, Command::Equalizer(vec![])] {
                assert!(tx.send(cmd).is_ok());
            }
            let (last, next) = coalesce_controls(Command::Equalizer(vec![]), &rx);
            assert!(matches!(last, Command::Equalizer(b) if b == bands));
            assert_eq!(std::mem::discriminant(&next.unwrap()), kind);
            assert!(matches!(rx.try_recv(), Ok(Command::Equalizer(b)) if b.is_empty()));
        }
    }

    #[test]
    fn lone_seek_returns_without_waiting_for_more_commands() {
        let (tx, rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = result_tx.send(coalesce_controls(Command::Seek(1.0, 7), &rx));
        });
        let result = result_rx.recv_timeout(Duration::from_secs(2));
        drop(tx);
        worker.join().unwrap();
        assert!(matches!(result, Ok((Command::Seek(1.0, 7), None))));
    }

    #[test]
    fn queued_seek_series_keep_the_last_target_and_nonce() {
        let (tx, rx) = mpsc::channel();
        for seek in [Command::Seek(2.0, 8), Command::Seek(3.0, 9)] {
            assert!(tx.send(seek).is_ok());
        }
        drop(tx);
        assert!(matches!(coalesce_controls(Command::Seek(1.0, 7), &rx),
            (Command::Seek(3.0, 9), None)));
    }

    #[test]
    fn queued_seek_series_do_not_cross_other_commands() {
        for boundary in [
            Command::Playing(false), Command::Playing(true), Command::Clear(2, 20),
            Command::Load(2, "fixture".into(), 0.0, true, None), Command::Volume(0.5), Command::Quit,
        ] {
            let (tx, rx) = mpsc::channel();
            let expected = std::mem::discriminant(&boundary);
            for command in [Command::Seek(2.0, 8), boundary, Command::Seek(3.0, 9), Command::Seek(4.0, 10)] {
                assert!(tx.send(command).is_ok());
            }

            let (last, boundary) = coalesce_controls(Command::Seek(1.0, 7), &rx);
            assert!(matches!(last, Command::Seek(2.0, 8)));
            let (boundary, next) = coalesce_controls(boundary.unwrap(), &rx);
            assert_eq!(std::mem::discriminant(&boundary), expected);
            assert!(next.is_none());

            let first = rx.try_recv().unwrap();
            assert!(matches!(first, Command::Seek(3.0, 9)));
            assert!(matches!(coalesce_controls(first, &rx), (Command::Seek(4.0, 10), None)));
        }
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    State { generation: u64, seek: u64, playing: bool, position: f64, duration: Option<f64> },
    Buffered { generation: u64, seek: u64, range: Option<(f64, f64)> },
    SettingsError(String),
    End { generation: u64, seek: u64 },
    Error(u64, PlaybackError),
}

pub struct Transport {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
    spectrum: Arc<Mutex<SpectrumFrame>>,
    latest_generation: Arc<AtomicU64>,
    measured_db: Arc<Mutex<Option<f64>>>,
}

impl Transport {
    pub fn start(volume: f32) -> (Self, UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let (out, events) = unbounded();
        let spectrum = Arc::new(Mutex::new(SpectrumFrame::default()));
        let shared = Arc::clone(&spectrum);
        let latest_generation = Arc::new(AtomicU64::new(0));
        let requested_generation = Arc::clone(&latest_generation);
        let measured_db = Arc::new(Mutex::new(None));
        let meter = Arc::clone(&measured_db);
        let thread = std::thread::spawn(move || {
            // CPAL streams are thread-affine. Do not even open the device until a song is selected.
            let mut player: Option<Player> = None;
            let mut parked: Option<(Instant, Player)> = None;
            let mut prepared: Option<PreparedDecoder> = None;
            let mut early = false;
            let mut deferred: Option<ResolvedStream> = None;
            let mut head = None;
            let (mut id, mut playing, mut visible, mut volume) = (0, false, true, volume);
            let mut bands = Vec::new();
            let mut normalization = true;
            let mut loudness = None;
            let mut measured: Option<f64> = None;
            let mut whole_track_gains: VecDeque<(String, f64)> = VecDeque::new();
            let mut reported_second = None;
            let mut spectrum_enabled = false;
            let mut spectrum_rate = 0;
            let mut last_spectrum = Instant::now();
            let mut last_status = Instant::now();
            let mut seek_nonce = 0;
            let mut ended = false;
            let mut buffer_updates = BufferUpdates::default();
            let mut stream_progress = StreamProgress::default();
            let mut pending = None;
            loop {
                if parked.as_ref().is_some_and(|(until, _)| Instant::now() >= *until) {
                    parked = None;
                }
                // Измеритель громкости и подготовка трека делят один фоновый процесс.
                // Пока занят измеритель, данные следующего трека готовит только прокси.
                if let Some(p) = &player {
                    if playing && deferred.is_some() && !p.analysis_pending(normalization)
                        && id == requested_generation.load(Ordering::Acquire)
                    {
                        if let Some(next) = deferred.take() {
                            prepared = p.prepare_next(next.url, next.loudness);
                        }
                    }
                } else {
                    deferred = None;
                }
                if prepared.as_ref().is_some_and(PreparedDecoder::expired) {
                    prepared = None;
                } else if early {
                    if let Some(prefix) = prepared.as_ref().and_then(PreparedDecoder::compact) {
                        head = Some(prefix);
                        prepared = None;
                        early = false;
                    }
                }
                if playing && visible && spectrum_enabled && last_spectrum.elapsed() >= SPECTRUM_INTERVAL {
                    if let Some(player) = &mut player {
                        if let Some(bins) = player.spectrum() {
                            let mut frame = shared.lock().unwrap_or_else(|e| e.into_inner());
                            frame.sample_rate = spectrum_rate;
                            frame.bins.clear();
                            frame.bins.extend_from_slice(bins);
                            frame.revision = frame.revision.wrapping_add(1);
                        }
                    }
                    last_spectrum = Instant::now();
                }
                let status_interval = if playing && reported_second.is_none() {
                    STARTUP_STATUS_INTERVAL
                } else {
                    STATUS_INTERVAL
                };
                let command = if let Some(command) = pending.take() {
                    Some(command)
                } else if playing || (visible && buffer_updates.filling) || prepared.is_some() {
                    let timeout = if playing && visible && spectrum_enabled {
                        SPECTRUM_INTERVAL.saturating_sub(last_spectrum.elapsed()).min(status_interval)
                    } else {
                        status_interval
                    };
                    match rx.recv_timeout(timeout) {
                        Ok(command) => Some(command),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else if let Some((until, _)) = &parked {
                    match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                        Ok(command) => Some(command),
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() { Ok(command) => Some(command), Err(_) => break }
                };
                let command = command.map(|command| {
                    let (command, next) = coalesce_controls(command, &rx);
                    pending = next;
                    command
                });
                let changed = command.is_some();
                match command {
                    Some(Command::Save(prefs)) => {
                        if let Err(e) = prefs.save() {
                            let _ = out.unbounded_send(Event::SettingsError(e.to_string()));
                        }
                        continue;
                    }
                    Some(Command::Quit) => break,
                    Some(Command::Prepare { mut next, early: compact }) => {
                        let Some(p) = &player else { continue };
                        early = compact;
                        head = head.filter(|prefix| prefix.for_source(&next.url));
                        next.loudness = next.loudness.or_else(|| whole_track_gains.iter()
                            .find(|(url, _)| url == &next.url).map(|(_, db)| *db));
                        if prepared.as_ref().is_some_and(|decoder| decoder.matches(&next.url, next.loudness)) {
                            continue;
                        }
                        prepared = None;
                        if p.analysis_pending(normalization)
                            && deferred.as_ref().is_none_or(|old| old.url != next.url)
                        {
                            notify_proxy(&next.url, ProxyAction::Standby);
                        }
                        deferred = Some(next);
                        continue;
                    }
                    Some(Command::DiscardPrepared) => {
                        deferred = None;
                        prepared = None;
                        head = None;
                        early = false;
                        continue;
                    }
                    Some(Command::Clear(next, seek) | Command::Switch(next, seek)) => {
                        deferred = None;
                        ended = false;
                        if cfg!(windows) && matches!(command, Some(Command::Switch(..))) {
                            if let Some(p) = player.take() {
                                parked = p.park_output().map(|p| (Instant::now() + OUTPUT_GRACE, p));
                            }
                        } else {
                            parked = None;
                            player = None;
                            if matches!(command, Some(Command::Clear(..))) {
                                prepared = None;
                                head = None;
                                early = false;
                            }
                        }
                        id = next;
                        seek_nonce = seek;
                        buffer_updates = BufferUpdates::default();
                        stream_progress = StreamProgress::new_track();
                        playing = false;
                        loudness = None;
                        measured = None;
                        *meter.lock().unwrap() = None;
                        reported_second = None;
                        acknowledge_seek(&shared, seek);
                        continue;
                    }
                    Some(Command::Load(next, source, offset, autoplay, duration)) if next == id
                        && next == requested_generation.load(Ordering::Acquire) =>
                    {
                        ended = false;
                        reported_second = None;
                        buffer_updates = BufferUpdates::default();
                        stream_progress.reset_clock();
                        invalidate_spectrum(&shared);
                        // Запрос к CDN и запуск FFmpeg идут параллельно. Для готового
                        // декодера и сохраненного начала повторное открытие не нужно.
                        measured = whole_track_gains.iter().find(|(url, _)| url == &source).map(|(_, db)| *db);
                        prepared = prepared.filter(|p| offset == 0.0 && p.matches(&source, loudness.or(measured)) && !p.expired());
                        head = head.filter(|h| offset == 0.0 && h.for_source(&source));
                        if offset == 0.0 && autoplay && prepared.is_none() && head.is_none() {
                            notify_proxy(&source, ProxyAction::Prime);
                        }
                        if let Some((_, output)) = parked.take().filter(|(_, p)| autoplay && p.output_current()) {
                            player = Some(output);
                        }
                        deferred = None;
                        let prepared = prepared.take();
                        let head = head.take();
                        early = false;
                        let result = (|| {
                            let p = match &mut player {
                                Some(p) => p,
                                None => player.insert(Player::new()?),
                            };
                            p.set_volume(volume);
                            if let Err(error) = p.set_equalizer(&bands) {
                                let _ = out.unbounded_send(Event::SettingsError(error));
                            }
                            *meter.lock().unwrap() = measured;
                            p.prepare_normalization(normalization, loudness.or(measured), &source);
                            if let Some(head) = head.filter(|_| !prepared.as_ref().is_some_and(PreparedDecoder::has_pcm)) {
                                drop(prepared);
                                p.load_head(source, autoplay, duration, head)
                            } else {
                                p.load_prepared(source, offset, autoplay, duration, prepared)
                            }
                        })();
                        if let Err(error) = result {
                            player = None;
                            let _ = out.unbounded_send(Event::Error(id, PlaybackError::terminal(error)));
                            playing = false;
                            continue;
                        }
                        playing = autoplay;
                        spectrum_rate = sync_spectrum(&mut player, playing && visible && spectrum_enabled);
                    }
                    Some(Command::Load(..)) => continue,
                    Some(Command::Playing(_)) if ended => continue,
                    Some(Command::Playing(want)) => {
                        if let Some(p) = &mut player {
                            if want { p.play(); } else { p.pause(); }
                            if want != playing {
                                stream_progress.reset_clock();
                                // После паузы первый кадр может появиться в той же секунде.
                                reported_second = None;
                            }
                            playing = want;
                            let capture = playing && visible && spectrum_enabled;
                            p.set_spectrum_enabled(capture);
                            spectrum_rate = if capture { p.spectrum_sample_rate() } else { 0 };
                            if !playing { invalidate_spectrum(&shared); }
                        }
                    }
                    Some(Command::Seek(seconds, seek)) => {
                        seek_nonce = seek;
                        reported_second = None;
                        buffer_updates = BufferUpdates::default();
                        stream_progress = StreamProgress::default();
                        acknowledge_seek(&shared, seek);
                        if let Some(p) = &mut player {
                            p.seek(seconds);
                            if ended {
                                ended = false;
                                playing = true;
                                p.play();
                                spectrum_rate = sync_spectrum(&mut player, visible && spectrum_enabled);
                            }
                        }
                    }
                    Some(Command::Volume(level)) => {
                        volume = level;
                        if let Some(p) = &mut player { p.set_volume(level); }
                        continue;
                    }
                    Some(Command::Equalizer(next)) => {
                        let result = if let Some(p) = &mut player {
                            p.set_equalizer(&next)
                        } else if next.iter().any(|band| band.coefficients(48_000).is_none()) {
                            Err("Invalid equalizer coefficients or peaking Q".to_owned())
                        } else {
                            Ok(())
                        };
                        match result {
                            Ok(()) => bands = next,
                            Err(error) => { let _ = out.unbounded_send(Event::SettingsError(error)); }
                        }
                        continue;
                    }
                    Some(Command::Normalization(enabled)) => {
                        normalization = enabled;
                        if let Some(p) = &mut player {
                            p.set_normalization(enabled, loudness.or(measured).or(Some(6.0)));
                            if enabled && p.analysis_pending(true) {
                                if let Some(decoder) = prepared.take() {
                                    if let Some(prefix) = decoder.compact() { head = Some(prefix); }
                                    if !early || head.is_none() { deferred = Some(decoder.target()); }
                                }
                            }
                        }
                        continue;
                    }
                    Some(Command::Loudness(next, value)) if next == id => {
                        loudness = value;
                        if let Some(p) = &mut player { p.set_normalization(normalization, value.or(measured).or(Some(6.0))); }
                        continue;
                    }
                    Some(Command::Loudness(..)) => continue,
                    Some(Command::Spectrum(enabled)) => {
                        spectrum_enabled = enabled;
                        spectrum_rate = sync_spectrum(&mut player, playing && visible && spectrum_enabled);
                        invalidate_spectrum(&shared);
                        continue;
                    }
                    Some(Command::Visible(value)) => {
                        visible = value;
                        spectrum_rate = sync_spectrum(&mut player, playing && visible && spectrum_enabled);
                        if !visible {
                            invalidate_spectrum(&shared);
                            continue;
                        }
                    }
                    None => {}
                }
                if ended { continue; }
                let Some(p) = &mut player else { continue };
                if !changed && last_status.elapsed() < status_interval { continue; }
                last_status = Instant::now();
                let (position, presented) = p.progress();
                if loudness.is_none() {
                    if let Some(db) = p.measured_loudness(presented && normalization && prepared.is_none()).filter(|v| measured.is_none_or(|old| (old - *v).abs() >= 0.75)) {
                        if let Some(url) = p.completed_measurement_source() {
                            if whole_track_gains.len() == 64 { whole_track_gains.pop_front(); }
                            whole_track_gains.push_back((url.to_owned(), db));
                        }
                        measured = Some(db);
                        *meter.lock().unwrap() = measured;
                        if normalization { p.set_normalization(true, measured); }
                    }
                }
                let finished = playing && p.finished();
                let error = p.error().or_else(|| {
                    if playing && !finished && p.is_remote() {
                        stream_progress.stall_error(position, presented, last_status)
                    } else { None }
                });
                if let Some(error) = error {
                    if p.retry_without_meter() {
                        stream_progress.reset_clock();
                        continue;
                    }
                    stream_progress = StreamProgress::default();
                    p.pause();
                    deferred = None;
                    prepared = None;
                    head = None;
                    player = None;
                    playing = false;
                    buffer_updates = BufferUpdates::default();
                    invalidate_spectrum(&shared);
                    let _ = out.unbounded_send(Event::Error(id, error));
                } else if finished && (reported_second.is_some() || !presented) {
                    // До подтверждения от интерфейса возможна перемотка с последнего кадра.
                    p.pause();
                    ended = true;
                    playing = false;
                    buffer_updates = BufferUpdates::default();
                    invalidate_spectrum(&shared);
                    let _ = out.unbounded_send(Event::End { generation: id, seek: seek_nonce });
                } else {
                    let second = position as u64;
                    if (!playing || presented) && (changed || reported_second.is_none()
                        || (visible && reported_second != Some(second)))
                    {
                        if out.unbounded_send(Event::State {
                            generation: id, seek: seek_nonce, playing, position, duration: p.duration(),
                        }).is_err() { break; }
                        reported_second = Some(second);
                    }
                    if visible {
                        if let Some(event) = buffer_updates.sample(id, seek_nonce, p.pcm_buffer()) {
                            if out.unbounded_send(event).is_err() { break; }
                        }
                    }
                }
            }
        });
        (Self { tx, thread: Some(thread), spectrum, latest_generation, measured_db }, events)
    }

    /// Контракт canvas: ключ свежести `(generation, revision)`, а `seek` подтверждает
    /// обработку последнего seek. Смена generation отменяет старый кадр, пустой bins
    /// требует очистки. Непустой bins содержит 4096 полос dBFS, частота i равна
    /// `i * sample_rate / 8192`. Читать не чаще
    /// 30 Гц и не удерживать guard дольше обработки кадра.
    pub fn measured_loudness(&self) -> Option<f64> {
        *self.measured_db.lock().unwrap()
    }

    pub fn spectrum(&self) -> MutexGuard<'_, SpectrumFrame> {
        self.spectrum.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn send(&self, command: Command) {
        if let Command::Clear(generation, _) | Command::Switch(generation, _) = &command {
            self.latest_generation.store(*generation, Ordering::Release);
        }
        let _ = self.tx.send(command);
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.send(Command::Quit);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}
