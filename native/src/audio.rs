pub mod dsp;
mod spectrum;
mod loudness;
mod seek_pcm;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

struct Feed {
    pcm: HeapCons<f32>,
    producer: Thread,
    history: VecDeque<f32>,
    history_limit: usize,
    replay: usize,
    prefix: Option<seek_pcm::Prefix>,
    prefix_read: usize,
}

impl Feed {
    fn new(pcm: HeapCons<f32>, producer: Thread, history_limit: usize) -> Self {
        Self {
            pcm, producer, history: VecDeque::with_capacity(history_limit), history_limit, replay: 0,
            prefix: None, prefix_read: 0,
        }
    }

    fn prefix_samples(&self) -> &[f32] {
        self.prefix.as_deref().map_or(&[], |samples| &samples[self.prefix_read..])
    }

    fn available(&self) -> usize { self.replay + self.prefix_samples().len() + self.pcm.occupied_len() }

    fn samples(&self) -> impl Iterator<Item = &f32> + Clone {
        let (first, second) = self.pcm.as_slices();
        self.history.range(self.history.len() - self.replay..)
            .chain(self.prefix_samples()).chain(first).chain(second)
    }

    fn advance(&mut self, count: usize) {
        let replayed = count.min(self.replay);
        self.replay -= replayed;
        let fresh = count - replayed;
        if fresh == 0 { return; }
        let prefix = self.prefix.as_deref().map_or(&[][..], |samples| &samples[self.prefix_read..]);
        let from_prefix = fresh.min(prefix.len());
        let keep = fresh.min(self.history_limit);
        if keep != 0 {
            let evict = (self.history.len() + keep).saturating_sub(self.history_limit);
            self.history.drain(..evict);
            let (a, b) = self.pcm.as_slices();
            let mut start = fresh - keep;
            let mut end = fresh;
            for samples in [prefix, a, b] {
                let len = samples.len();
                self.history.extend(&samples[start.min(len)..end.min(len)]);
                start = start.saturating_sub(len);
                end = end.saturating_sub(len);
            }
        }
        self.prefix_read += from_prefix;
        self.pcm.skip(fresh - from_prefix);
    }
}

pub(crate) struct PcmBuffer {
    pub range: Option<(f64, f64)>,
    pub filling: bool,
}

struct RepeatInput {
    current: Arc<Status>,
    decoder: Decoder,
    feed: Feed,
    switched: bool,
}

impl RepeatInput {
    fn ready(&self, needed: usize, channels: usize) -> bool {
        let available = self.feed.available();
        !self.switched && !self.decoder.status.failed.load(Ordering::Acquire)
            && (available >= needed.min(self.feed.pcm.capacity().get())
                || (available >= channels && self.decoder.status.eof.load(Ordering::Acquire)))
    }
}

struct Mixer {
    repeat: Option<RepeatInput>,
    feed: Option<Feed>,
    channels: usize,
    rate: u32,
    frames: u64,
    pending_until: Option<cpal::StreamInstant>,
    offset: f64,
    playing: bool,
    volume: f32,
    filters: dsp::FilterChain,
    normalization: dsp::GainRamp,
    spectrum: Option<HeapProd<f32>>,
    underrun_callbacks: Arc<AtomicU64>,
}

impl Mixer {
    fn new(channels: u16, rate: u32) -> Self {
        Self {
            repeat: None, feed: None, channels: usize::from(channels), rate, frames: 0,
            offset: 0.0, playing: false, volume: 1.0, pending_until: None,
            filters: dsp::FilterChain::new(rate, usize::from(channels), &[]).unwrap(),
            normalization: dsp::GainRamp::new(rate), spectrum: None,
            underrun_callbacks: Arc::new(AtomicU64::new(0)),
        }
    }

    fn position(&self) -> f64 {
        self.offset + self.frames as f64 / f64::from(self.rate)
    }

    fn skip_buffered(&mut self, target: f64) -> bool {
        let delta = target - self.position();
        if !delta.is_finite() { return false; }
        let Some(feed) = &mut self.feed else { return false };
        let frames = (delta.abs() * f64::from(self.rate)).round() as usize;
        let shift = frames as f64 / f64::from(self.rate);
        if delta < 0.0 {
            if frames == 0 || frames > (feed.history.len() - feed.replay) / self.channels { return false; }
            feed.replay += frames * self.channels;
            self.offset = (self.position() - shift).max(0.0);
        } else {
            // Оставляем хотя бы один полный кадр для подтверждения новой позиции.
            if frames >= feed.available() / self.channels { return false; }
            feed.advance(frames * self.channels);
            feed.producer.unpark();
            self.offset = self.position() + shift;
        }
        self.frames = 0;
        self.filters.reset();
        self.pending_until = None;
        true
    }

    fn pcm_buffer(&self, duration: Option<f64>, eof: bool) -> PcmBuffer {
        let Some(feed) = &self.feed else {
            return PcmBuffer { range: None, filling: false };
        };
        let samples = feed.pcm.occupied_len();
        let frames = (feed.replay + feed.prefix_samples().len() + samples) / self.channels;
        let start = self.position();
        let end = (start + frames as f64 / f64::from(self.rate))
            .min(duration.unwrap_or(f64::INFINITY));
        PcmBuffer {
            range: (start < end).then_some((start, end)),
            filling: !eof && samples < feed.pcm.capacity().get(),
        }
    }

    // Only whole frames of decoded audio advance the clock. An underrun, pause
    // or a concurrent transport change outputs silence, never stale samples.
    fn render<T: Sample + FromSample<f32>>(&mut self, out: &mut [T], time: Option<cpal::OutputStreamTimestamp>) -> usize {
        let count = self.render_part(out, time, 0);
        if !self.playing || out.len() - count < self.channels { return count; }
        let (Some(next), Some(feed)) = (&mut self.repeat, &mut self.feed) else { return count };
        // Пустой буфер при загрузке не означает конец трека. Меняем вход только после успешного EOF.
        if !next.current.eof.load(Ordering::Acquire) || feed.available() != 0
            || !next.ready(out.len() - count, self.channels) { return count; }

        // Старый вход и процесс заберет transport. В аудиопотоке не запускаем и не освобождаем FFmpeg.
        feed.history.clear();
        std::mem::swap(&mut feed.history, &mut next.feed.history);
        next.feed.history_limit = feed.history_limit;
        std::mem::swap(feed, &mut next.feed);
        next.switched = true;
        self.offset = 0.0;
        self.frames = 0;
        self.pending_until = None;
        count + self.render_part(&mut out[count..], time, count / self.channels)
    }

    fn render_part<T: Sample + FromSample<f32>>(&mut self, out: &mut [T], time: Option<cpal::OutputStreamTimestamp>,
                                               prior_frames: usize) -> usize {
        let Some(feed) = self.feed.as_mut().filter(|_| self.playing) else { return 0 };
        let frames = out.len().min(feed.available()) / self.channels;
        let count = frames * self.channels;
        let mut src = feed.samples().copied();
        let now = Instant::now();
        if self.normalization.boosting(now) {
            let peak = src.clone().take(count).fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            self.normalization.limit_boost(peak, now);
        }
        let mut gain = self.normalization.batch(now);
        for dst_frame in out[..count].chunks_exact_mut(self.channels) {
            let gain = gain.next_frame();
            let mut mono = 0.0;
            for (channel, dst) in dst_frame.iter_mut().enumerate() {
                let sample = src.next().unwrap();
                let normalized = if gain == 1.0 { sample } else { sample * gain };
                let filtered = self.filters.process_sample(normalized, channel);
                mono += filtered;
                *dst = T::from_sample((filtered * self.volume).clamp(-1.0, 1.0));
            }
            if let Some(capture) = &mut self.spectrum {
                // Lossy bounded SPSC handoff: no allocation, waiting or analysis here.
                let _ = capture.try_push(mono / self.channels as f32);
            }
        }
        if count > 0 {
            drop(src);
            feed.advance(count);
            self.frames += frames as u64;
            // A drained ring is not necessarily a drained endpoint. Don't let
            // the UI stop WASAPI before its final submitted frames are audible.
            if let Some(time) = time.filter(|_| feed.available() == 0) {
                self.pending_until = time.playback.add(Duration::from_secs_f64((prior_frames + frames) as f64 / f64::from(self.rate)));
            }
            // A paused player may stay full indefinitely without polling.
            if feed.pcm.vacant_len() >= feed.pcm.capacity().get() / 2 {
                feed.producer.unpark();
            }
        } else if self.frames > 0 && self.pending_until.is_none() {
            // Буфер опустел в середине воспроизведения (не ожидание первого кадра и не хвост EOF).
            self.underrun_callbacks.fetch_add(1, Ordering::Relaxed);
        } else if time.is_some_and(|t| self.pending_until.is_some_and(|end| t.callback >= end)) {
            self.pending_until = None;
        }
        count
    }
}

fn render_counted<T: Sample + FromSample<f32>>(
    mixer: &Mutex<Mixer>,
    lock_misses: Option<&AtomicU64>,
    out: &mut [T],
    time: Option<cpal::OutputStreamTimestamp>,
) {
    let count = match mixer.try_lock() {
        Ok(mut m) => m.render(out, time),
        Err(_) => {
            if let Some(counter) = lock_misses {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            0
        }
    };
    out[count..].fill(T::EQUILIBRIUM);
}

fn render<T: Sample + FromSample<f32>>(mixer: &Mutex<Mixer>, out: &mut [T], time: Option<cpal::OutputStreamTimestamp>) {
    render_counted(mixer, None, out, time);
}

fn output_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    failure: Arc<Mutex<Option<String>>>,
    lock_misses: Arc<AtomicU64>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    device.build_output_stream(
        config,
        move |data: &mut [T], info| render_counted(&mixer, Some(&lock_misses), data, Some(info.timestamp())),
        move |err| {
            crate::diag_log::error("audio", &format!("output stream error: {err}"));
            *failure.lock().unwrap() = Some(format!("Audio output: {err}"));
        },
        None,
    )
}

#[derive(Default)]
struct Status {
    cancel: AtomicBool,
    eof: AtomicBool,
    failed: AtomicBool,
    duration_bits: AtomicU64,
    measured: Mutex<Option<f64>>,
    retry_stream: AtomicBool,
    had_decode_error: AtomicBool,
    rate_limited: AtomicBool,
    meter_unavailable: AtomicBool,
    last_stderr_error: Mutex<Option<String>>,
    error: Mutex<Option<PlaybackError>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlaybackError {
    pub message: String,
    pub retry_stream: bool,
}

impl PlaybackError {
    pub fn terminal(message: impl Into<String>) -> Self {
        Self { message: message.into(), retry_stream: false }
    }
}

fn duration_from_header(line: &[u8]) -> Option<f64> {
    let text = std::str::from_utf8(line.strip_prefix(b"  Duration: ")?).ok()?;
    let mut parts = text.split_once(',')?.0.split(':');
    let hours = parts.next()?.parse::<u32>().ok()?;
    let mins = parts.next()?.parse::<u32>().ok()?;
    let secs = parts.next()?.parse::<f64>().ok()?;
    let total = f64::from(hours) * 3600.0 + f64::from(mins) * 60.0 + secs;
    (parts.next().is_none() && mins < 60 && (0.0..60.0).contains(&secs) && total > 0.0)
        .then_some(total)
}

fn stream_error_can_retry(line: &[u8]) -> bool {
    const NET_PREFIXES: &[&[u8]] = &[b"[http @ ", b"[https @ ", b"[hls @ ", b"[tls @ ", b"[tcp @ "];
    if NET_PREFIXES.iter().any(|p| line.starts_with(p)) {
        return [
            b"HTTP error 401".as_slice(),
            b"HTTP error 403",
            b"HTTP error 404",
            b"HTTP error 410",
            b"HTTP error 502",
            b"HTTP error 503",
            b"Failed to open segment",
            b"Error when loading",
            b"Connection reset",
            b"End of file",
            b"Server returned 4",
            b"Server returned 5",
            b"I/O error",
        ]
        .iter()
        .any(|needle| line.windows(needle.len()).any(|part| part == *needle));
    }
    line.starts_with(b"[in#") && line.ends_with(b"Invalid data found when processing input")
}

#[cfg(any(windows, test))]
fn ffmpeg_http_exit_status(code: Option<i32>) -> Option<u16> {
    // Windows сохраняет все 32 бита кода FFmpeg, сформированного через FFERRTAG.
    match code? as u32 {
        0xcecf_cb08 => Some(401),
        0xcccf_cb08 => Some(403),
        0xcbcf_cb08 => Some(404),
        0xcfce_cb08 => Some(410),
        _ => None,
    }
}

#[cfg(any(windows, test))]
fn ffmpeg_midstream_retry_code(code: Option<i32>) -> bool {
    // Windows сохраняет 32-битные коды FFmpeg: AVERROR_INVALIDDATA и AVERROR_EOF.
    matches!(code.map(|value| value as u32), Some(0xbebb_b1b7 | 0xdfb9_b0bb))
}

fn ffmpeg_exit_failure(exit: ExitStatus, remote: bool, samples: u64, stderr_can_retry: bool) -> PlaybackError {
    #[cfg(windows)]
    let http_status = ffmpeg_http_exit_status(exit.code());
    #[cfg(not(windows))]
    let http_status: Option<u16> = None;
    #[cfg(windows)]
    let midstream_retry = samples > 0 && ffmpeg_midstream_retry_code(exit.code());
    #[cfg(not(windows))]
    let midstream_retry = false;
    let message = if http_status == Some(403) {
        format!("FFmpeg stopped ({exit}). Stream access denied (HTTP 403)")
    } else {
        format!("FFmpeg stopped ({exit}); unsupported audio or unavailable stream")
    };
    PlaybackError {
        message,
        // Повтор в середине трека разрешен (main.rs ограничивает его 1 попыткой с текущей позиции).
        retry_stream: remote && (http_status.is_some() || stderr_can_retry || midstream_retry),
    }
}

fn is_stderr_error_line(line: &[u8]) -> bool {
    let prefixes: &[&[u8]] = &[
        b"[http @ ",
        b"[https @ ",
        b"[hls @ ",
        b"[tls @ ",
        b"[tcp @ ",
        b"[in#",
        b"[aac @ ",
        b"[mp3 @ ",
        b"[opus @ ",
        b"[mpegts @ ",
        b"[mov,",
        b"[matroska",
        b"[aist#",
        b"[out#",
    ];
    prefixes.iter().any(|p| line.starts_with(p))
        && [
            b"error".as_slice(),
            b"Error",
            b"Failed",
            b"Invalid",
            b"corrupt",
            b"Corrupt",
            b"403",
            b"410",
            b"404",
        ]
        .iter()
        .any(|needle| line.windows(needle.len()).any(|w| w == *needle))
}

fn is_stderr_anomaly_line(line: &[u8]) -> bool {
    const NEEDLES: &[&[u8]] = &[
        b"Will reconnect",
        b"Reconnecting",
        b"Failed to open segment",
        b"skipping",
        b"Invalid data",
        b"Error while decoding",
        b"corrupt",
    ];
    is_stderr_error_line(line)
        || stream_error_can_retry(line)
        || NEEDLES.iter().any(|needle| line.windows(needle.len()).any(|w| w == *needle))
}

// Из stderr берем только длительность, результат замера и признак ошибки, без URL и тегов.
fn read_header(mut stderr: impl Read, status: &Status) {
    let mut buf = [0; 4096];
    let mut line = [0; 512];
    let mut first_t = None;
    let mut last_update = 0.0;
    let mut len = 0;
    let mut logged_warnings = 0u8;
    loop {
        let n = match stderr.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &byte in &buf[..n] {
            if byte == b'\n' || byte == b'\r' {
                if let Some(d) = duration_from_header(&line[..len]) {
                    status.duration_bits.store(d.to_bits(), Ordering::Relaxed);
                }
                if line[..len].starts_with(b"[") && std::str::from_utf8(&line[..len]).ok().is_some_and(|s|
                    s.contains("ebur128") && (s.contains("No such filter") || s.contains("Error applying option")))
                {
                    status.meter_unavailable.store(true, Ordering::Relaxed);
                }
                if let Some((t, db)) = loudness::estimate(&line[..len]) {
                    let elapsed = t - *first_t.get_or_insert(t);
                    // Короткое вступление не должно определять громкость всего трека.
                    if elapsed >= 2.5 && elapsed - last_update >= 1.0 {
                        *status.measured.lock().unwrap() = Some(db);
                        last_update = elapsed;
                    }
                }
                let is_429 = (line[..len].starts_with(b"[http @ ") || line[..len].starts_with(b"[https @ "))
                    && line[..len].windows(b"HTTP error 429".len()).any(|s| s == b"HTTP error 429");
                let is_retryable = !is_429 && stream_error_can_retry(&line[..len]);
                if is_429 {
                    status.rate_limited.store(true, Ordering::Relaxed);
                } else if is_retryable {
                    status.retry_stream.store(true, Ordering::Relaxed);
                }
                if is_429 || is_retryable || is_stderr_anomaly_line(&line[..len]) {
                    status.had_decode_error.store(true, Ordering::Relaxed);
                    if let Ok(text) = std::str::from_utf8(&line[..len]) {
                        *status.last_stderr_error.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(crate::diag_log::sanitize(text));
                        if logged_warnings < 10 {
                            logged_warnings += 1;
                            crate::diag_log::warn("ffmpeg", text);
                        }
                    }
                }
                len = 0;
            } else if len < line.len() {
                line[len] = byte;
                len += 1;
            }
        }
    }
}

fn decode_pcm(
    mut pipe: impl Read, mut pcm: HeapProd<f32>, status: &Status, channels: usize,
    mut capture: Option<Arc<seek_pcm::Capture>>, mut discard: usize,
) -> io::Result<u64> {
    let mut bytes = [0; 16 * 1024];
    let mut carry = 0;
    let mut samples = 0u64;
    while !status.cancel.load(Ordering::Acquire) {
        let n = match pipe.read(&mut bytes[carry..]) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            n => n?,
        };
        if n == 0 {
            if carry != 0 || samples % channels as u64 != 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Incomplete PCM frame"));
            }
            break;
        }
        let len = n + carry;
        let end = len - len % 4;
        if capture.as_ref().is_some_and(|capture| !capture.append(&bytes[..end])) { capture = None; }
        let skipped = discard.min(end / 4);
        discard -= skipped;
        samples += skipped as u64;
        let mut pos = skipped * 4;
        while pos < end {
            if status.cancel.load(Ordering::Acquire) { return Ok(samples) }
            let words = bytes[pos..end].chunks_exact(4)
                .map(|w| f32::from_le_bytes([w[0], w[1], w[2], w[3]]));
            let pushed = pcm.push_iter(words);
            if pushed == 0 {
                thread::park();
            } else {
                samples += pushed as u64;
                pos += pushed * 4;
            }
        }
        bytes.copy_within(end..len, 0);
        carry = len - end;
    }
    Ok(samples)
}

const CHROME_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36";

fn host_matches_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn ffmpeg_command(exe: &Path, loopback: bool) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    if loopback {
        // FFmpeg читает локальный буфер, его адрес не должен попадать на внешний прокси.
        cmd.env("no_proxy", "127.0.0.1").env("NO_PROXY", "127.0.0.1");
    }
    cmd
}

pub fn is_loopback_proxy_url(source: &str) -> bool {
    if source.chars().any(char::is_control) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(source) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    if parsed.host() != Some(url::Host::Ipv4(std::net::Ipv4Addr::LOCALHOST)) {
        return false;
    }
    if parsed.port().is_none_or(|port| port == 0) {
        return false;
    }
    parsed.path().starts_with("/s/") && parsed.path().len() > 3
}

pub fn https_headers_for_url(source: &str) -> Option<&'static str> {
    let parsed = url::Url::parse(source).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host_matches_domain(&host, "googlevideo.com") || host_matches_domain(&host, "youtube.com") {
        Some("Referer: https://music.youtube.com/\r\nOrigin: https://music.youtube.com\r\n")
    } else if host_matches_domain(&host, "soundcloud.com") || host_matches_domain(&host, "sndcdn.com") {
        Some("Referer: https://soundcloud.com/\r\nOrigin: https://soundcloud.com\r\n")
    } else {
        // Yandex streams must not receive Origin/Referer headers.
        None
    }
}

struct Decoder {
    child: Arc<Mutex<Child>>,
    status: Arc<Status>,
    producer: Option<Thread>,
    remote: bool,
    offset: f64,
    seek_capture: Option<Arc<seek_pcm::Capture>>,
}

enum DecoderStart {
    Playback(Option<seek_pcm::Prefix>),
    Prepare,
}

fn history_samples(source: &str, rate: u32, channels: usize) -> usize {
    if !is_loopback_proxy_url(source) { return 0; }
    // Запас в 250 мс учитывает задержку между позицией на экране и
    // командой «назад на 5 с». Многоканальный вывод ограничен двумя МиБ.
    let rate = rate as usize;
    (rate.saturating_mul(5).saturating_add(rate / 4))
        .min(2 * 1024 * 1024 / size_of::<f32>() / channels) * channels
}

impl Decoder {
    fn start(exe: &Path, source: &str, offset: f64, duration: Option<f64>, channels: u16, rate: u32, meter: bool,
             start: DecoderStart)
        -> Result<(Self, Feed), String>
    {
        let (preparing, prefix) = match start {
            DecoderStart::Playback(prefix) => (false, prefix),
            DecoderStart::Prepare => (true, None),
        };
        let loopback = is_loopback_proxy_url(source);
        let mut cmd = ffmpeg_command(exe, loopback);
        cmd.args(["-nostdin", "-hide_banner", "-nostats", "-loglevel", "info",
                  "-threads", "1", "-filter_threads", "1"]);
        if offset > 0.0 { cmd.arg("-ss").arg(offset.to_string()); }
        let https = source.starts_with("https://");
        if loopback {
            if preparing {
                if crate::progressive::owns(source) {
                    cmd.arg("-headers").arg(format!("X-GoyMusic-Preload: 1\r\nX-GoyMusic-Revision: {}\r\n", activation_revision()));
                } else {
                    cmd.args(["-headers", "X-GoyMusic-Preload: 1\r\n"]);
                }
            } else {
                cmd.arg("-headers").arg(format!("X-GoyMusic-Revision: {}\r\n", activation_revision()));
            }
            cmd.args([
                "-protocol_whitelist", "http,tcp",
                "-reconnect", "1",
                "-reconnect_on_network_error", "1",
                "-reconnect_max_retries", "3",
                "-reconnect_delay_max", "2",
                "-rw_timeout", "15000000",
            ]);
            if source.ends_with(".m3u8") {
                // Не даем FFmpeg молча пропускать сегмент при временной ошибке прокси.
                cmd.args(["-seg_max_retry", "2", "-http_persistent", "0"]);
            }
            cmd.args(["-i", source]);
        } else if https {
            let ca = resolve_ca_bundle(exe)
                .ok_or("Missing Deck CA bundle; re-extract the portable archive")?;
            cmd.args(["-user_agent", CHROME_USER_AGENT]);
            if let Some(headers) = https_headers_for_url(source) {
                cmd.args(["-headers", headers]);
            }
            cmd.args(["-protocol_whitelist", "https,tls,tcp,crypto", "-tls_verify", "1", "-ca_file"])
                .arg(ca).args(["-rw_timeout", "15000000", "-i", source]);
        } else {
            // FFmpeg сам открывает файл, в том числе на недоступном сетевом диске.
            let file = std::path::absolute(source).map_err(|e| format!("Open audio file: {e}"))?;
            cmd.args(["-protocol_whitelist", "file", "-i"]).arg(file);
        }
        if meter {
            cmd.args(["-af", "ebur128=peak=true:framelog=info"]);
        }
        let mut child = cmd.args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-ar"])
            .arg(rate.to_string()).arg("-ac").arg(channels.to_string())
            .args(["-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().map_err(|e| format!("Start bundled FFmpeg: {e}"))?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let child = Arc::new(Mutex::new(child));
        let status = Arc::new(Status::default());
        status.duration_bits.store(duration.unwrap_or(0.0).to_bits(), Ordering::Relaxed);
        let remote = loopback || https;
        let channels = usize::from(channels);
        let seek_capture = if loopback && prefix.is_none() {
            seek_pcm::Capture::new(rate, channels)
        } else { None };
        let mut decoder = Self {
            child: child.clone(), status: status.clone(), producer: None, remote, offset,
            seek_capture: seek_capture.clone(),
        };
        let log_status = status.clone();
        let metadata = thread::Builder::new().name("ffmpeg-metadata".into())
            .spawn(move || read_header(stderr, &log_status)).map_err(|e| e.to_string())?;
        // Тот же -ss восстанавливает состояние кодека и ресемплера на границе кеша.
        let discard = prefix.as_ref().map_or(0, |samples| samples.len());
        let (prod, pcm) = HeapRb::<f32>::new((rate as usize / 2).max(1) * channels).split();
        let worker = thread::Builder::new().name("ffmpeg-pcm".into()).spawn(move || {
            let result = decode_pcm(stdout, prod, &status, channels, seek_capture, discard);
            if result.is_err() {
                let _ = child.lock().unwrap().kill();
            }
            // Этот поток дожидается процесса и дескрипторов даже после отмены.
            let exit = loop {
                let exit = child.lock().unwrap().try_wait();
                match exit {
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Ok(Some(exit)) => break Ok(exit),
                    Err(error) => break Err(error),
                }
            };
            if exit.is_ok() { let _ = metadata.join(); }
            if status.cancel.load(Ordering::Acquire) { return; }
            let error = match (result, exit) {
                (_, Ok(s)) if remote && !s.success() && status.rate_limited.load(Ordering::Relaxed) =>
                    PlaybackError::terminal("rate_limited"),
                (Err(e), _) => PlaybackError::terminal(format!("Read decoded audio: {e}")),
                (Ok(_), Err(e)) => PlaybackError::terminal(format!("Wait for FFmpeg: {e}")),
                (Ok(0), Ok(s)) if s.success() && offset == 0.0 =>
                    PlaybackError::terminal("Source contains no audio samples"),
                (Ok(samples), Ok(s)) if s.success() && samples < discard as u64 =>
                    PlaybackError::terminal("Audio source ended during seek"),
                (Ok(samples), Ok(s)) if s.success() => {
                    let dur = f64::from_bits(status.duration_bits.load(Ordering::Relaxed));
                    let decoded_end = offset + (samples as f64 / (channels as f64 * f64::from(rate)));
                    let premature = dur > 10.0 && decoded_end + 3.0 < dur;
                    if premature {
                        crate::diag_log::warn(
                            "audio",
                            &format!(
                                "premature clean eof offset={offset:.2} decoded_end={decoded_end:.2} dur={dur:.2} remote={remote}"
                            ),
                        );
                    }
                    if remote && premature && status.had_decode_error.load(Ordering::Relaxed) {
                        PlaybackError {
                            message: format!(
                                "Stream ended prematurely at {decoded_end:.1}s of {dur:.1}s after decode errors"
                            ),
                            retry_stream: true,
                        }
                    } else {
                        status.eof.store(true, Ordering::Release);
                        return;
                    }
                }
                (Ok(samples), Ok(s)) => {
                    let failure = ffmpeg_exit_failure(s, remote, samples, status.retry_stream.load(Ordering::Relaxed));
                    let detail = status
                        .last_stderr_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_default();
                    crate::diag_log::warn(
                        "audio",
                        &format!(
                            "ffmpeg exited status={s} remote={remote} samples={samples} retry={} stderr={detail}",
                            failure.retry_stream
                        ),
                    );
                    failure
                }
            };
            *status.error.lock().unwrap() = Some(error);
            status.failed.store(true, Ordering::Release);
        }).map_err(|e| e.to_string())?;
        let producer = worker.thread().clone();
        decoder.producer = Some(producer.clone());
        let history_limit = if preparing { 0 } else { history_samples(source, rate, channels) };
        let mut feed = Feed::new(pcm, producer, history_limit);
        feed.prefix = prefix;
        Ok((decoder, feed))
    }
}

const PREPARATION_LIFETIME: Duration = Duration::from_secs(8);

pub(crate) struct PreparedHead {
    source: String,
    format: (u16, u32),
    meter: bool,
    samples: seek_pcm::Prefix,
}

impl PreparedHead {
    pub(crate) fn for_source(&self, source: &str) -> bool { self.source == source }
}

pub(crate) struct PreparedDecoder {
    source: String,
    loudness: Option<f64>,
    format: (u16, u32),
    meter: bool,
    started: Instant,
    decoder: Decoder,
    feed: Feed,
}

// У уже запущенного FFmpeg остаются заголовки подготовки. Сообщаем прокси
// о смене активного буфера отдельно, без блокировки звукового потока.
fn activation_revision() -> u64 {
    static REVISION: AtomicU64 = AtomicU64::new(1);
    REVISION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy)]
pub(crate) enum ProxyAction { Activate, Prime, Standby }

pub(crate) fn notify_proxy(source: &str, action: ProxyAction) {
    if !is_loopback_proxy_url(source) { return; }
    let url = source.to_owned();
    let revision = activation_revision();
    let _ = thread::Builder::new().name("activate-stream".into()).spawn(move || {
        if !crate::progressive::control(&url, revision, action) {
            #[cfg(not(feature = "standalone"))]
            let _ = activate_stream(&url, revision, action);
        }
    });
}

#[cfg(not(feature = "standalone"))]
fn activate_stream(source: &str, revision: u64, action: ProxyAction) -> Option<()> {
    use std::{io::Write, net::{Ipv4Addr, SocketAddr, TcpStream}};
    let url = url::Url::parse(source).ok()?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, url.port()?));
    let timeout = Duration::from_millis(300);
    let mut socket = TcpStream::connect_timeout(&address, timeout).ok()?;
    socket.set_write_timeout(Some(timeout)).ok()?;
    socket.set_read_timeout(Some(timeout)).ok()?;
    let extra = match action {
        ProxyAction::Activate => "",
        ProxyAction::Prime => "X-GoyMusic-Prime: 1\r\n",
        ProxyAction::Standby => "X-GoyMusic-Prime: 1\r\nX-GoyMusic-Preload: 1\r\n",
    };
    write!(socket, "POST {} HTTP/1.1\r\nHost: {}\r\nX-GoyMusic-Revision: {revision}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n",
        url.path(), address).ok()?;
    let mut response = [0; 128];
    std::io::Read::read(&mut socket, &mut response).ok()?;
    Some(())
}

impl PreparedDecoder {
    pub(crate) fn target(&self) -> crate::stream_cache::ResolvedStream {
        crate::stream_cache::ResolvedStream::new(self.source.clone(), self.loudness)
    }

    pub(crate) fn has_pcm(&self) -> bool { self.feed.available() > 0 && !self.expired() }

    pub(crate) fn matches(&self, source: &str, loudness: Option<f64>) -> bool {
        self.source == source
            && self.meter == matches!(loudness::TrackMeter::for_track(source, loudness), loudness::TrackMeter::Live)
    }

    // Для ручного перехода оставляем только начало PCM. Сжатые данные
    // уже доступны в буфере прокси, поэтому держать второй процесс не нужно.
    pub(crate) fn compact(&self) -> Option<PreparedHead> {
        let samples = self.decoder.seek_capture.as_ref()?.take_complete()?;
        Some(PreparedHead { source: self.source.clone(), format: self.format, meter: self.meter, samples })
    }

    pub(crate) fn stream_failure(&self) -> Option<PlaybackError> {
        self.decoder.status.error.lock().unwrap().as_ref()
            .filter(|err| err.retry_stream || err.message == "rate_limited").cloned()
    }

    pub(crate) fn expired(&self) -> bool {
        self.started.elapsed() >= PREPARATION_LIFETIME
            || self.decoder.status.error.lock().unwrap().is_some()
    }

    fn attach(mut self, duration: Option<f64>) -> (Decoder, Feed) {
        notify_proxy(&self.source, ProxyAction::Activate);
        if let Some(duration) = duration {
            let _ = self.decoder.status.duration_bits.compare_exchange(
                0, duration.to_bits(), Ordering::Relaxed, Ordering::Relaxed,
            );
        }
        let (channels, rate) = self.format;
        self.feed.history_limit = history_samples(&self.source, rate, usize::from(channels));
        self.feed.history = VecDeque::with_capacity(self.feed.history_limit);
        (self.decoder, self.feed)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.status.cancel.store(true, Ordering::Release);
        if let Some(capture) = &self.seek_capture { capture.clear(); }
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        if let Some(producer) = self.producer.take() {
            producer.unpark();
        } else {
            // При ошибке запуска потока процесс еще принадлежит декодеру.
            let _ = child.wait();
        }
    }
}

fn find_in_path_all(name: &str, path_env: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let Some(path_env) = path_env else { return Vec::new() };
    std::env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .filter(|candidate| candidate.is_file())
        .collect()
}

#[cfg(not(feature = "standalone"))]
fn resolve_ca_bundle_with(
    ffmpeg_exe: &Path,
    ca_env: Option<&Path>,
    runtime_root: Option<&Path>,
    python_env: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    cur_exe: Option<&Path>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = ca_env.filter(|p| p.is_file()) {
        return Some(path.to_path_buf());
    }
    if let Some(rt_ca) = runtime_root.map(|r| r.join("cacert.pem")).filter(|p| p.is_file()) {
        return Some(rt_ca);
    }

    const RELATIVES: &[&str] = &[
        "python/bin/Lib/site-packages/certifi/cacert.pem",
        "python/fork/certifi/cacert.pem",
        "cacert.pem",
    ];
    let mut roots = Vec::new();
    roots.extend(ffmpeg_exe.ancestors().skip(1).take(6).map(Path::to_path_buf));
    if let Some(exe) = cur_exe {
        roots.extend(exe.ancestors().skip(1).take(6).map(Path::to_path_buf));
    }
    if let Some(dir) = cwd {
        roots.extend(dir.ancestors().take(4).map(Path::to_path_buf));
    }
    for root in roots {
        for rel in RELATIVES {
            let candidate = root.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut python_exes = Vec::new();
    if let Some(py) = python_env.filter(|p| p.is_file()) {
        python_exes.push(py.to_path_buf());
    }
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python"]
    } else {
        &["python3", "python"]
    };
    for name in names {
        python_exes.extend(find_in_path_all(name, path_env));
    }
    for py_exe in python_exes {
        if let Some(py_dir) = py_exe.parent() {
            let candidate = py_dir.join("Lib/site-packages/certifi/cacert.pem");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn default_runtime_root() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    base.map(|dir| dir.join("GoyMusic-Native").join("runtime"))
}

#[cfg(feature = "standalone")]
pub fn resolve_ca_bundle(_ffmpeg_exe: &Path) -> Option<PathBuf> {
    crate::runtime_deps::find_ca_bundle()
}

#[cfg(not(feature = "standalone"))]
pub fn resolve_ca_bundle(ffmpeg_exe: &Path) -> Option<PathBuf> {
    let ca_env = std::env::var_os("GOYMUSIC_CA_BUNDLE").map(PathBuf::from);
    let runtime_root = default_runtime_root();
    let python_env = std::env::var_os("GOYMUSIC_PYTHON").map(PathBuf::from);
    let path_env = std::env::var_os("PATH");
    let cur_exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    resolve_ca_bundle_with(
        ffmpeg_exe,
        ca_env.as_deref(),
        runtime_root.as_deref(),
        python_env.as_deref(),
        path_env.as_deref(),
        cur_exe.as_deref(),
        cwd.as_deref(),
    )
}

fn resolve_ffmpeg_with(
    ffmpeg_env: Option<&Path>,
    runtime_root: Option<&Path>,
    cur_exe: Option<&Path>,
    cwd: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    if let Some(path) = ffmpeg_env.filter(|p| p.is_file()) {
        return Ok(path.to_path_buf());
    }
    let bin = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
    let rel = Path::new("tools").join(&bin);
    if let Some(exe_dir) = cur_exe.and_then(Path::parent) {
        let bundled = exe_dir.join(&rel);
        if bundled.is_file() {
            return Ok(bundled);
        }
        let sibling = exe_dir.join(&bin);
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    if let Some(rt_ff) = runtime_root.map(|r| r.join("ffmpeg").join(&bin)).filter(|p| p.is_file()) {
        return Ok(rt_ff);
    }
    if let Some(exe) = cur_exe {
        for ancestor in exe.ancestors().skip(1).take(6) {
            let candidate = ancestor.join(&rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Some(dir) = cwd {
        for ancestor in dir.ancestors().take(4) {
            let candidate = ancestor.join(&rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Some(found) = find_in_path_all(&bin, path_env).into_iter().next() {
        return Ok(found);
    }
    let fallback = cur_exe
        .and_then(Path::parent)
        .ok_or("Cannot locate the Deck directory")?
        .join(rel);
    Ok(fallback)
}

fn bundled_ffmpeg() -> Result<PathBuf, String> {
    let ffmpeg_env = std::env::var_os("GOYMUSIC_FFMPEG").map(PathBuf::from);
    let runtime_root = default_runtime_root();
    let cur_exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let path_env = std::env::var_os("PATH");
    resolve_ffmpeg_with(
        ffmpeg_env.as_deref(),
        runtime_root.as_deref(),
        cur_exe.as_deref(),
        cwd.as_deref(),
        path_env.as_deref(),
    )
}

pub struct Player {
    mixer: Arc<Mutex<Mixer>>,
    underrun_callbacks: Arc<AtomicU64>,
    lock_miss_callbacks: Arc<AtomicU64>,
    spectrum: spectrum::Spectrum,
    device: Option<(cpal::Device, cpal::SupportedStreamConfig)>,
    stream: Option<cpal::Stream>,
    output_failure: Arc<Mutex<Option<String>>>,
    decoder: Option<Decoder>,
    exe: PathBuf,
    source: Option<String>,
    transport_error: Option<String>,
    meter: loudness::TrackMeter,
    seek_cache: seek_pcm::Cache,
}

impl Player {
    pub fn new() -> Result<Self, String> {
        let device = cpal::default_host().default_output_device().ok_or("No default audio output")?;
        Self::open(device, bundled_ffmpeg()?)
    }

    fn open(device: cpal::Device, exe: PathBuf) -> Result<Self, String> {
        let config = device.default_output_config().map_err(|e| format!("Audio format: {e}"))?;
        let raw_mixer = Mixer::new(config.channels(), config.sample_rate().0);
        let underrun_callbacks = Arc::clone(&raw_mixer.underrun_callbacks);
        let lock_miss_callbacks = Arc::new(AtomicU64::new(0));
        let mixer = Arc::new(Mutex::new(raw_mixer));
        Ok(Self { mixer, underrun_callbacks, lock_miss_callbacks, device: Some((device, config)), stream: None,
            output_failure: Arc::new(Mutex::new(None)), decoder: None,
            exe, source: None, transport_error: None, meter: loudness::TrackMeter::Off,
            spectrum: spectrum::Spectrum::new(), seek_cache: seek_pcm::Cache::default() })
    }

    fn build_stream(&self, device: &cpal::Device, supported: &cpal::SupportedStreamConfig) -> Result<cpal::Stream, String> {
        let config = supported.config();
        macro_rules! stream {
            ($ty:ty) => {
                output_stream::<$ty>(
                    device,
                    &config,
                    self.mixer.clone(),
                    self.output_failure.clone(),
                    self.lock_miss_callbacks.clone(),
                )
            };
        }
        match supported.sample_format() {
            SampleFormat::F32 => stream!(f32), SampleFormat::F64 => stream!(f64),
            SampleFormat::I16 => stream!(i16), SampleFormat::U16 => stream!(u16),
            SampleFormat::I32 => stream!(i32), SampleFormat::U32 => stream!(u32),
            SampleFormat::I8 => stream!(i8), SampleFormat::U8 => stream!(u8),
            SampleFormat::I64 => stream!(i64), SampleFormat::U64 => stream!(u64),
            f => return Err(format!("Unsupported output sample format {f}")),
        }.map_err(|e| format!("Open audio output: {e}"))
    }

    // Держим только открытый выход между треками. Без feed callback отдает тишину.
    pub(crate) fn park_output(mut self) -> Option<Self> {
        self.take_repeat(true);
        {
            let mut mixer = self.mixer.lock().unwrap();
            if !mixer.playing || self.stream.is_none() { return None; }
            mixer.feed = None;
        }
        self.decoder = None;
        self.source = None;
        self.meter = loudness::TrackMeter::Off;
        self.seek_cache = seek_pcm::Cache::default();
        self.set_spectrum_enabled(false);
        Some(self)
    }

    pub(crate) fn output_current(&self) -> bool {
        if self.output_failure.lock().unwrap().is_some() { return false; }
        #[cfg(windows)]
        {
            use cpal::platform::DeviceInner;
            let Some(current) = cpal::default_host().default_output_device() else { return false; };
            let Some((device, _)) = &self.device else { return false; };
            matches!((device.as_inner(), current.as_inner()), (DeviceInner::Wasapi(a), DeviceInner::Wasapi(b)) if a == b)
        }
        #[cfg(not(windows))]
        { false }
    }

    pub(crate) fn prepare_next(&self, source: String, loudness: Option<f64>) -> Option<PreparedDecoder> {
        if !is_loopback_proxy_url(&source) && !Path::new(&source).is_absolute() { return None; }
        let (channels, rate) = {
            let m = self.mixer.lock().unwrap();
            (m.channels as u16, m.rate)
        };
        let meter = matches!(loudness::TrackMeter::for_track(&source, loudness), loudness::TrackMeter::Live);
        let started = Instant::now();
        let (decoder, feed) = Decoder::start(&self.exe, &source, 0.0, None, channels, rate, meter,
            DecoderStart::Prepare).ok()?;
        Some(PreparedDecoder { source, loudness, format: (channels, rate), meter, started, decoder, feed })
    }

    pub(crate) fn prepare_repeat(&self, position: f64) -> bool {
        let (Some(source), Some(active)) = (&self.source, &self.decoder) else { return false };
        if !active.status.eof.load(Ordering::Acquire)
            && !self.duration().is_some_and(|end| end - position <= 1.25) { return false; }
        let (channels, rate) = {
            let m = self.mixer.lock().unwrap();
            if m.repeat.is_some() || !m.playing { return false; }
            (m.channels as u16, m.rate)
        };
        let meter = matches!(self.meter, loudness::TrackMeter::Live);
        let Ok((decoder, feed)) = Decoder::start(&self.exe, source, 0.0, self.duration(),
            channels, rate, meter, DecoderStart::Prepare) else { return false };
        self.mixer.lock().unwrap().repeat = Some(RepeatInput {
            current: Arc::clone(&active.status), decoder, feed, switched: false,
        });
        true
    }

    pub(crate) fn take_repeat(&mut self, cancel: bool) -> bool {
        self.transport_progress(cancel).2
    }

    pub(crate) fn transport_progress(&mut self, cancel: bool) -> (f64, bool, bool) {
        // Позиция и смена источника должны принадлежать одному проходу.
        let (position, presented, pending) = {
            let mut mixer = self.mixer.lock().unwrap();
            let pending = if cancel || mixer.repeat.as_ref().is_some_and(|next| next.switched) {
                mixer.repeat.take()
            } else { None };
            (mixer.position(), mixer.frames != 0, pending)
        };
        let Some(next) = pending.filter(|next| next.switched) else { return (position, presented, false) };
        self.decoder = Some(next.decoder);
        if !cancel {
            if let Some(source) = &self.source { notify_proxy(source, ProxyAction::Activate); }
        }
        (position, presented, true)
    }

    fn replace(&mut self, source: String, offset: f64, playing: bool, duration: Option<f64>,
               prepared: Option<PreparedDecoder>) -> Result<(), String> {
        self.take_repeat(true);
        // На паузе WASAPI сохраняет старые кадры вплоть до resume. При перемотке
        // играющего трека выход продолжает опустошаться, пока готовится декодер.
        let reuse_output = playing && self.stream.is_some() && self.source.as_ref().is_none_or(|url| url == &source)
            && self.mixer.lock().unwrap().playing;
        if !reuse_output { self.stream = None; }
        let (channels, rate) = {
            let mut m = self.mixer.lock().unwrap();
            m.feed = None;
            m.filters.reset();
            m.playing = false;
            m.pending_until = None;
            m.frames = 0;
            m.offset = offset;
            self.spectrum.reset();
            (m.channels as u16, m.rate)
        };
        self.decoder = None;
        self.source = None;
        self.transport_error = None;
        if let Some(err) = self.output_failure.lock().unwrap().as_ref() { return Err(err.clone()) }
        let meter = matches!(self.meter, loudness::TrackMeter::Live);
        let next = match prepared {
            Some(next) if offset == 0.0 && next.source == source && next.format == (channels, rate)
                && next.meter == meter && !next.expired() => Ok(next.attach(duration)),
            other => {
                drop(other);
                let prefix = self.seek_cache.get(offset);
                Decoder::start(&self.exe, &source, offset, duration, channels, rate, meter,
                    DecoderStart::Playback(prefix))
            }
        };
        match next {
            Ok((decoder, feed)) => {
                self.mixer.lock().unwrap().feed = Some(feed);
                self.decoder = Some(decoder);
                self.source = Some(source);
                if reuse_output {
                    self.mixer.lock().unwrap().playing = true;
                } else if playing {
                    if let Err(error) = self.resume() {
                        self.decoder = None;
                        self.mixer.lock().unwrap().feed = None;
                        self.transport_error = Some(error.clone());
                        return Err(error);
                    }
                }
                Ok(())
            }
            Err(e) => {
                self.stream = None;
                self.transport_error = Some(e.clone());
                Err(e)
            }
        }
    }

    #[cfg(test)]
    pub fn load(&mut self, source: String) -> Result<(), String> {
        self.load_at(source, 0.0, true, None)
    }

    #[cfg(test)]
    pub fn load_at(&mut self, source: String, offset: f64, playing: bool, duration: Option<f64>) -> Result<(), String> {
        self.load_prepared(source, offset, playing, duration, None)
    }

    pub(crate) fn load_head(&mut self, source: String, playing: bool, duration: Option<f64>,
                            head: PreparedHead) -> Result<(), String> {
        self.source = None;
        self.seek_cache = seek_pcm::Cache::default();
        let m = self.mixer.lock().unwrap();
        if head.source == source && head.format == (m.channels as u16, m.rate)
            && head.meter == matches!(self.meter, loudness::TrackMeter::Live)
        {
            self.seek_cache.remember(0.0, head.samples);
        }
        drop(m);
        self.replace(source, 0.0, playing, duration, None)
    }

    pub(crate) fn load_prepared(&mut self, source: String, offset: f64, playing: bool, duration: Option<f64>,
                               prepared: Option<PreparedDecoder>) -> Result<(), String> {
        self.source = None;
        self.seek_cache = seek_pcm::Cache::default();
        self.replace(source, offset, playing, duration, prepared)
    }

    pub fn pause(&mut self) {
        {
            let mut m = self.mixer.lock().unwrap();
            if !m.playing { return }
            m.playing = false;
        }
        if self.stream.as_ref().is_some_and(|stream| stream.pause().is_err()) {
            // Backends without endpoint pause can still go idle by closing it.
            self.stream = None;
        }
    }

    fn resume(&mut self) -> Result<(), String> {
        if self.decoder.is_none() || self.mixer.lock().unwrap().playing { return Ok(()) }
        if self.stream.is_none() {
            if let Some((device, config)) = &self.device {
                self.stream = Some(self.build_stream(device, config)?);
            }
        }
        if let Some(stream) = &self.stream {
            stream.play().map_err(|e| format!("Start audio output: {e}"))?;
        }
        self.mixer.lock().unwrap().playing = true;
        Ok(())
    }

    pub fn play(&mut self) {
        if let Err(e) = self.resume() { self.transport_error = Some(e); }
    }

    pub fn seek(&mut self, seconds: f64) {
        if !seconds.is_finite() { return }
        self.take_repeat(true);
        let Some(source) = self.source.as_ref() else { return };
        let duration = self.duration();
        let offset = seconds.clamp(0.0, duration.unwrap_or(f64::MAX));
        let playing = {
            let mut mixer = self.mixer.lock().unwrap();
            if mixer.skip_buffered(offset) {
                let paused = !mixer.playing;
                drop(mixer);
                // На паузе в WASAPI остаются кадры до перемотки. Новый выход
                // откроется при play, декодер и его готовый PCM остаются живы.
                if paused { self.stream = None; }
                self.spectrum.reset();
                return;
            }
            mixer.playing
        };
        if let Some(decoder) = &self.decoder {
            if decoder.status.error.lock().unwrap().is_none() {
                if let Some(samples) = decoder.seek_capture.as_ref().and_then(|capture| capture.take()) {
                    self.seek_cache.remember(decoder.offset, samples);
                }
            }
        }
        let _ = self.replace(source.clone(), offset, playing, duration, None);
    }

    pub fn set_volume(&mut self, linear: f32) {
        if linear.is_finite() { self.mixer.lock().unwrap().volume = linear.clamp(0.0, 1.0); }
    }

    pub fn set_equalizer(&mut self, bands: &[dsp::Band]) -> Result<(), String> {
        let (rate, channels) = {
            let mixer = self.mixer.lock().unwrap();
            if mixer.filters.matches(bands) { return Ok(()) }
            (mixer.rate, mixer.channels)
        };
        let mut prepared = dsp::FilterChain::new(rate, channels, bands)
            .ok_or_else(|| "Invalid equalizer coefficients or peaking Q".to_owned())?;
        let previous = {
            let mut mixer = self.mixer.lock().unwrap();
            prepared.inherit_states(&mut mixer.filters);
            std::mem::replace(&mut mixer.filters, prepared)
        };
        // Деструкторы Vec и старые состояния не удерживают mixer mutex.
        drop(previous);
        Ok(())
    }

    pub fn prepare_normalization(&mut self, enabled: bool, loudness: Option<f64>, source: &str) {
        self.meter = loudness::TrackMeter::for_track(source, loudness);
        let gain = dsp::normalization_gain(enabled, loudness.or(Some(6.0)));
        self.mixer.lock().unwrap().normalization.prime(gain);
    }

    pub fn retry_without_meter(&mut self) -> bool {
        if !matches!(self.meter, loudness::TrackMeter::Live) || !self.decoder.as_ref().is_some_and(|decoder|
            decoder.status.meter_unavailable.load(Ordering::Relaxed)) { return false; }
        let Some(source) = self.source.clone() else { return false; };
        let duration = self.duration();
        let (position, playing) = {
            let mixer = self.mixer.lock().unwrap();
            (mixer.position(), mixer.playing)
        };
        crate::diag_log::warn(
            "audio",
            &format!("retry_without_meter pos={position:.2} playing={playing}"),
        );
        self.meter = loudness::TrackMeter::Off;
        self.seek_cache = seek_pcm::Cache::default();
        self.replace(source, position, playing, duration, None).is_ok()
    }

    pub(crate) fn analysis_pending(&self, enabled: bool) -> bool {
        matches!(self.meter, loudness::TrackMeter::Running(_))
            || (enabled && matches!(self.meter, loudness::TrackMeter::WaitingForAudio))
    }

    pub fn completed_measurement_source(&self) -> Option<&str> {
        if matches!(self.meter, loudness::TrackMeter::Complete(Some(_))) { self.source.as_deref() } else { None }
    }

    pub fn measured_loudness(&mut self, can_start_analysis: bool) -> Option<f64> {
        if matches!(self.meter, loudness::TrackMeter::Live) {
            return *self.decoder.as_ref()?.status.measured.lock().unwrap();
        }
        self.meter.whole_track_result(&self.exe, self.source.as_deref()?, can_start_analysis)
    }

    pub fn set_normalization(&mut self, enabled: bool, loudness: Option<f64>) {
        let gain = dsp::normalization_gain(enabled, loudness);
        self.mixer.lock().unwrap().normalization.set_target(gain, Instant::now());
    }

    /// Включает захват только на время активного экрана спектра. Повторная
    /// активация использует тот же bounded ring и FFT workspace.
    pub fn set_spectrum_enabled(&mut self, enabled: bool) {
        if enabled == self.spectrum.enabled() { return }
        if enabled {
            let producer = self.spectrum.activate();
            self.mixer.lock().unwrap().spectrum = Some(producer);
        } else {
            let producer = self.mixer.lock().unwrap().spectrum.take().unwrap();
            self.spectrum.deactivate(producer);
        }
    }

    /// 4096 сглаженных полос dBFS после normalization/EQ, но до громкости.
    /// None означает выключенный захват или отсутствие нового PCM. Результат
    /// заимствован до следующего чтения; FFT выполняется в потоке transport.
    pub fn spectrum(&mut self) -> Option<&[f32]> { self.spectrum.read() }

    pub fn spectrum_sample_rate(&self) -> u32 { self.mixer.lock().unwrap().rate }

    #[cfg(test)]
    fn position(&self) -> f64 { self.mixer.lock().unwrap().position() }

    pub(crate) fn progress(&self) -> (f64, bool) {
        let mixer = self.mixer.lock().unwrap();
        (mixer.position(), mixer.frames != 0)
    }

    pub(crate) fn startup_buffered(&self) -> Option<bool> {
        {
            let mixer = self.mixer.lock().unwrap();
            if mixer.channels > 0 && mixer.feed.as_ref().is_some_and(|feed| feed.available() >= mixer.channels) {
                return Some(true);
            }
        }
        self.source.as_deref().map_or(Some(false), crate::progressive::fully_cached)
    }

    pub(crate) fn is_remote(&self) -> bool {
        self.decoder.as_ref().is_some_and(|decoder| decoder.remote)
    }

    pub fn duration(&self) -> Option<f64> {
        let d = f64::from_bits(self.decoder.as_ref()?.status.duration_bits.load(Ordering::Relaxed));
        (d > 0.0).then_some(d)
    }

    pub(crate) fn pcm_buffer(&self) -> PcmBuffer {
        let eof = self.decoder.as_ref().is_none_or(|decoder| {
            decoder.status.eof.load(Ordering::Acquire)
                || decoder.status.error.lock().unwrap().is_some()
        });
        let duration = self.duration().filter(|duration| duration.is_finite());
        self.mixer.lock().unwrap().pcm_buffer(duration, eof)
    }

    pub fn finished(&self) -> bool {
        if !self.decoder.as_ref().is_some_and(|d| d.status.eof.load(Ordering::Acquire)) { return false }
        let m = self.mixer.lock().unwrap();
        m.pending_until.is_none() && m.feed.as_ref().is_some_and(|f| f.available() == 0)
            && !m.repeat.as_ref().is_some_and(|next| next.switched
                || !next.decoder.status.failed.load(Ordering::Acquire))
    }

    pub(crate) fn take_audio_glitches(&self) -> (u64, u64) {
        (
            self.underrun_callbacks.swap(0, Ordering::Relaxed),
            self.lock_miss_callbacks.swap(0, Ordering::Relaxed),
        )
    }

    pub(crate) fn error(&self) -> Option<PlaybackError> {
        self.output_failure.lock().unwrap().clone().or_else(|| self.transport_error.clone())
            .map(PlaybackError::terminal)
            .or_else(|| self.decoder.as_ref()?.status.error.lock().unwrap().clone())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::time::Instant;

    #[test]
    fn mixer_applies_normalization_to_pcm_and_bypasses_it_when_disabled() {
        let (mut producer, pcm) = HeapRb::<f32>::new(8).split();
        let mut mixer = Mixer::new(2, 48_000);
        mixer.playing = true;
        mixer.feed = Some(Feed::new(pcm, thread::current(), 0));
        for enabled in [true, false] {
            let gain = dsp::normalization_gain(enabled, Some(6.0));
            mixer.normalization.set_target(gain, Instant::now() - Duration::from_secs(1));
            assert_eq!(producer.push_slice(&[0.5, -0.5]), 2);
            let mut output = [0.0_f32; 2];
            assert_eq!(mixer.render(&mut output, None), 2);
            let expected = if enabled { 0.2505936 } else { 0.5 };
            assert!((output[0] - expected).abs() < 1e-6);
            assert!((output[1] + expected).abs() < 1e-6);
        }
    }

    #[test]
    fn sudden_loud_stereo_frame_limits_boost_on_both_channels_before_render() {
        let (mut producer, pcm) = HeapRb::<f32>::new(8).split();
        let mut mixer = Mixer::new(2, 48_000);
        mixer.playing = true;
        mixer.feed = Some(Feed::new(pcm, thread::current(), 0));
        mixer.normalization.prime(2.0);
        producer.push_slice(&[0.125, -0.125]);
        let mut output = [0.0_f32; 2];
        mixer.render(&mut output, None);
        assert_eq!(output, [0.25, -0.25]);
        producer.push_slice(&[0.8, -0.4]);
        mixer.render(&mut output, None);
        assert!((output[0] - 0.891_250_9).abs() < 0.0001);
        assert!((output[0] + 2.0 * output[1]).abs() < 0.0001);
    }

    #[test]
    fn ffmpeg_rate_limit_requires_http_diagnostics() {
        let status = Status::default();
        read_header(&b"  title : HTTP error 429\n"[..], &status);
        assert!(!status.rate_limited.load(Ordering::Relaxed));
        read_header(&b"[https @ 0x1234] HTTP error 429 Too Many Requests\n"[..], &status);
        assert!(status.rate_limited.load(Ordering::Relaxed));
        assert!(!status.retry_stream.load(Ordering::Relaxed));
    }

    #[test]
    fn missing_meter_is_distinct_from_a_network_failure() {
        let status = Status::default();
        read_header(&b"[AVFilterGraph @ 123] No such filter: 'ebur128'\n"[..], &status);
        assert!(status.meter_unavailable.load(Ordering::Relaxed));
        assert!(!status.retry_stream.load(Ordering::Relaxed));
    }

    #[test]
    fn seek_buffered_skips_only_complete_frames_and_requires_new_presentation() {
        let (mut prod, pcm) = HeapRb::<f32>::new(8).split();
        let mut mix = Mixer::new(2, 8);
        mix.offset = 2.0;
        mix.frames = 4;
        mix.feed = Some(Feed::new(pcm, thread::current(), 0));
        assert_eq!(prod.push_slice(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7]), 7);
        mix.playing = true;
        for outside in [2.4, 2.875, 3.0, f64::MAX, f64::NAN] {
            assert!(!mix.skip_buffered(outside));
            assert_eq!(mix.position(), 2.5);
        }
        assert!(mix.skip_buffered(2.75));
        assert_eq!(mix.position(), 2.75);
        assert_eq!(mix.frames, 0);
        let mut out = [0.0_f32; 2];
        mix.render(&mut out, None);
        assert_eq!(out, [0.5, 0.6]);
        assert_eq!(mix.position(), 2.875);
        assert!(!mix.skip_buffered(2.875));
    }

    #[test]
    fn rewind_replays_unprocessed_stereo_and_joins_the_live_ring_exactly() {
        let (mut prod, pcm) = HeapRb::<f32>::new(8).split();
        let mut mix = Mixer::new(2, 8);
        mix.feed = Some(Feed::new(pcm, thread::current(), 8));
        mix.playing = true;
        let frames: Vec<_> = (1..=12).flat_map(|i| [i as f32 / 16.0, -(i as f32) / 16.0]).collect();
        assert_eq!(prod.push_slice(&frames[..8]), 8);
        mix.render(&mut [0.0_f32; 6], None);
        assert_eq!(prod.push_slice(&frames[8..14]), 6);
        mix.render(&mut [0.0_f32; 6], None);
        assert_eq!(prod.push_slice(&frames[14..20]), 6);
        assert!(!mix.skip_buffered(0.125));
        assert!(mix.skip_buffered(0.25));
        assert!(mix.skip_buffered(0.375));
        mix.volume = 0.5;
        let mut out = [0.0f32; 14];
        assert_eq!(mix.render(&mut out, None), 14);
        assert_eq!(out.as_slice(), frames[6..20].iter().map(|s| s * 0.5).collect::<Vec<_>>());
        assert_eq!(mix.position(), 1.25);
        assert!(mix.skip_buffered(0.75));
        assert_eq!(mix.pcm_buffer(None, true).range, Some((0.75, 1.25)));
        assert_eq!(prod.push_slice(&frames[20..]), 4);
        assert_eq!(mix.render(&mut out, None), 12);
        assert_eq!(out[..12], frames[12..].iter().map(|s| s * 0.5).collect::<Vec<_>>());
        assert_eq!(mix.pcm_buffer(None, true).range, None);
    }

    #[test]
    fn pcm_buffer_reports_only_complete_available_frames_and_stops_at_duration() {
        let (mut prod, pcm) = HeapRb::<f32>::new(8).split();
        let mut mix = Mixer::new(2, 8);
        mix.offset = 2.0;
        mix.frames = 4;
        mix.feed = Some(Feed::new(pcm, thread::current(), 0));
        assert_eq!(mix.pcm_buffer(None, false).range, None);

        assert_eq!(prod.push_slice(&[0.0; 5]), 5);
        let buffer = mix.pcm_buffer(None, false);
        assert_eq!(buffer.range, Some((2.5, 2.75)));
        assert!(buffer.filling);
        assert_eq!(mix.pcm_buffer(Some(2.625), true).range, Some((2.5, 2.625)));
        assert!(!mix.pcm_buffer(None, true).filling);

        assert_eq!(prod.push_slice(&[0.0; 3]), 3);
        assert!(!mix.pcm_buffer(None, false).filling);
        mix.feed = None;
        assert_eq!(mix.pcm_buffer(None, false).range, None);
    }

    #[test]
    fn callback_counts_only_whole_frames_and_applies_volume() {
        let (mut prod, pcm) = HeapRb::<f32>::new(8).split();
        let mut mix = Mixer::new(2, 8000);
        mix.feed = Some(Feed::new(pcm, thread::current(), 0));
        mix.volume = 0.5;
        let mix = Mutex::new(mix);
        let mut out = [f32::NAN; 4];
        assert_eq!(prod.push_slice(&[0.5, -1.0, 0.25]), 3);
        render(&mix, &mut out, None);
        assert_eq!(out, [0.0; 4]);
        mix.lock().unwrap().playing = true;
        render(&mix, &mut out, None);
        assert_eq!(out, [0.25, -0.5, 0.0, 0.0]);
        render(&mix, &mut out, None);
        assert_eq!(out, [0.0; 4]); // dangling left sample cannot become a right sample
        assert_eq!(mix.lock().unwrap().frames, 1);
        assert_eq!(prod.push_slice(&[0.75]), 1);
        render(&mix, &mut out, None);
        assert_eq!(out, [0.125, 0.375, 0.0, 0.0]);
        assert_eq!(mix.lock().unwrap().frames, 2);
    }

    #[test]
    fn decoder_rejects_a_partial_final_frame() {
        let (prod, _) = HeapRb::<f32>::new(8).split();
        let bytes = 0.5f32.to_le_bytes();
        assert_eq!(decode_pcm(&bytes[..], prod, &Status::default(), 2, None, 0).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn distant_seek_prefix_joins_restarted_pcm_and_survives_rewind() {
        let signal: Vec<f32> = (1..=12).flat_map(|i| [i as f32 / 16.0, -(i as f32) / 16.0]).collect();
        let bytes: Vec<_> = signal.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        let status = Status::default();
        let capture = seek_pcm::Capture::new(10, 2).unwrap();
        let (prod, _) = HeapRb::<f32>::new(32).split();
        decode_pcm(&bytes[..], prod, &status, 2, Some(capture.clone()), 0).unwrap();
        let mut cache = seek_pcm::Cache::default();
        cache.remember(37.25, capture.take().unwrap());
        let prefix = cache.get(37.25).unwrap();
        let discard = prefix.len();
        assert_eq!(discard, 8);

        let (prod, pcm) = HeapRb::<f32>::new(32).split();
        let mut mix = Mixer::new(2, 10);
        mix.offset = 37.25;
        mix.playing = true;
        let mut feed = Feed::new(pcm, thread::current(), 16);
        feed.prefix = Some(prefix);
        mix.feed = Some(feed);

        let mut first = [0.0; 4];
        assert_eq!(mix.render(&mut first, None), 4);
        assert_eq!(first, signal[..4]);
        decode_pcm(&bytes[..], prod, &status, 2, None, discard).unwrap();
        let mut joined = [0.0; 12];
        assert_eq!(mix.render(&mut joined, None), 12);
        assert_eq!(joined, signal[4..16]);
        assert!(mix.skip_buffered(37.55));
        assert_eq!(mix.render(&mut joined, None), 12);
        assert_eq!(joined, signal[6..18]);

        let mut tail = [0.0; 8];
        assert_eq!(mix.render(&mut tail, None), 6);
        assert_eq!(tail[..6], signal[18..]);
        let end = mix.position();
        assert_eq!(mix.render(&mut tail, None), 0);
        assert_eq!(mix.position(), end);
    }

    struct Fixture(PathBuf);

    pub(crate) fn wav_fixture(frames: u32, sample: impl Fn(u32) -> i16) -> Vec<u8> {
        let rate = 48000u32;
        let size = frames * 4;
        let mut wav = Vec::with_capacity(44 + size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + size).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt \x10\x00\x00\x00\x01\x00\x02\x00");
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 4).to_le_bytes());
        wav.extend_from_slice(b"\x04\x00\x10\x00data");
        wav.extend_from_slice(&size.to_le_bytes());
        for frame in 0..frames {
            let bytes = sample(frame).to_le_bytes();
            wav.extend_from_slice(&bytes);
            wav.extend_from_slice(&bytes);
        }
        wav
    }

    impl Fixture {
        fn make(name: &str, invert: bool) -> Self {
            let path = std::env::temp_dir().join(format!("goy-deck-{}-{name}.wav", std::process::id()));
            let wav = wav_fixture(48000, |i| if (i < 24000) ^ invert { 8192 } else { -8192 });
            fs::write(&path, wav).unwrap();
            Self(path)
        }

        fn source(&self) -> String { self.0.to_str().unwrap().to_owned() }
    }

    impl Drop for Fixture {
        fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
    }

    fn test_ffmpeg() -> PathBuf {
        std::env::var_os("GOYMUSIC_TEST_FFMPEG").map(PathBuf::from).unwrap_or_else(|| {
            let bundled = bundled_ffmpeg().unwrap();
            if bundled.is_file() { bundled } else { PathBuf::from("ffmpeg") }
        })
    }

    fn test_player() -> Player {
        let exe = test_ffmpeg();
        if let Some(device) = cpal::default_host().default_output_device()
            .filter(|d| d.default_output_config().is_ok())
        {
            return Player::open(device, exe).expect("Open real default endpoint");
        }
        // Hosted runners often have no endpoint. Only replace the final device;
        // FFmpeg, pipes, ring, render callback, transport and clock stay real.
        headless_player(exe)
    }

    fn headless_player(exe: PathBuf) -> Player {
        let raw_mixer = Mixer::new(2, 48000);
        let underrun_callbacks = Arc::clone(&raw_mixer.underrun_callbacks);
        Player { mixer: Arc::new(Mutex::new(raw_mixer)), underrun_callbacks,
            lock_miss_callbacks: Arc::new(AtomicU64::new(0)), device: None, stream: None,
            output_failure: Arc::new(Mutex::new(None)), decoder: None, exe,
            source: None, transport_error: None, meter: loudness::TrackMeter::Off,
            spectrum: spectrum::Spectrum::new(), seek_cache: seek_pcm::Cache::default() }
    }

    #[test]
    fn hls_analysis_reserves_background_slot_until_result_or_cancellation() {
        let mut player = headless_player(test_ffmpeg());
        let hls = "http://127.0.0.1:5000/s/test/track.sc.m3u8";
        player.prepare_normalization(true, None, hls);
        assert!(player.analysis_pending(true));
        assert!(!player.analysis_pending(false));
        player.meter = loudness::TrackMeter::Complete(Some(7.0));
        assert!(!player.analysis_pending(true));
        player.prepare_normalization(true, Some(4.0), hls);
        assert!(!player.analysis_pending(true));
    }

    #[test]
    fn equalizer_affects_both_output_channels_after_seek_and_prepared_switch() {
        fn level(p: &Player) -> f64 {
            let mut out = vec![0.0_f32; 9600];
            until(p, || p.mixer.lock().unwrap().feed.as_ref().unwrap().available() >= out.len());
            assert_eq!(p.mixer.lock().unwrap().render(&mut out, None), out.len());
            let frames = out[4800..].chunks_exact(2);
            assert!(frames.clone().all(|v| v[0] == v[1]));
            (frames.map(|v| f64::from(v[0]).powi(2)).sum::<f64>() / 2400.0).sqrt()
        }
        let a = Fixture::make("eq-a", false);
        let b = Fixture::make("eq-b", false);
        let tone = wav_fixture(96000, |i| (4096.0 * (std::f64::consts::TAU * f64::from(i) / 48.0).sin()) as i16);
        for fixture in [&a, &b] { fs::write(&fixture.0, &tone).unwrap(); }
        let mut p = headless_player(test_ffmpeg());
        p.set_volume(1.0);
        let mut bands = crate::equalizer::flat_preset().bands.clone();
        p.set_equalizer(&bands).unwrap();
        p.load(a.source()).unwrap();
        let base = level(&p);
        assert!(base > 0.08 && base < 0.1);
        let db = |p: &Player| 20.0 * (level(p) / base).log10();
        bands[2].gain = 6.0;
        p.set_equalizer(&bands).unwrap();
        assert!((db(&p) - 6.0).abs() < 0.05);
        p.seek(1.1);
        assert!((db(&p) - 6.0).abs() < 0.05);
        let prepared = p.prepare_next(b.source(), Some(0.0)).unwrap();
        p.load_prepared(b.source(), 0.0, true, None, Some(prepared)).unwrap();
        assert!((db(&p) - 6.0).abs() < 0.05);
        bands[2].gain = -6.0;
        p.set_equalizer(&bands).unwrap();
        assert!((db(&p) + 6.0).abs() < 0.05);
        p.set_equalizer(&crate::equalizer::flat_preset().bands).unwrap();
        assert!(db(&p).abs() < 0.05);
    }

    pub(crate) fn check_cached_repeat(source: String) {
        let mut p = headless_player(test_ffmpeg());
        p.load_at(source, 0.0, true, Some(0.25)).unwrap();
        until(&p, || p.decoder.as_ref().unwrap().status.eof.load(Ordering::Acquire));
        assert!(p.prepare_repeat(p.position()));
        until(&p, || p.mixer.lock().unwrap().repeat.as_ref().unwrap().feed.available() >= 4096);
        let mut out = vec![0.0f32; (12000 + 137) * 2];
        render(&p.mixer, &mut out, None);
        assert!(out[..12000].iter().all(|v| *v == 0.25));
        assert!(out[12000..24000].iter().all(|v| *v == -0.25));
        assert!(out[24000..].iter().all(|v| *v == 0.25));
        assert_eq!(p.transport_progress(false), (137.0 / 48000.0, true, true));
        assert!(!p.take_repeat(false));
        assert_eq!(p.error(), None);
    }

    #[test]
    fn repeat_one_fills_the_same_output_block_without_silence_or_skipped_samples() {
        let source = Fixture::make("repeat-boundary", false);
        let mut p = headless_player(test_ffmpeg());
        p.load_at(source.source(), 0.75, true, Some(1.0)).unwrap();
        until(&p, || p.decoder.as_ref().unwrap().status.eof.load(Ordering::Acquire));
        assert!(p.prepare_repeat(p.position()));
        until(&p, || p.mixer.lock().unwrap().repeat.as_ref().unwrap().feed.available() >= 4096);
        let mut out = vec![0.0f32; (12000 + 137) * 2];
        render(&p.mixer, &mut out, None);
        assert!(out[..24000].iter().all(|v| *v == -0.25));
        assert!(out[24000..].iter().all(|v| *v == 0.25));
        assert_eq!(p.progress(), (137.0 / 48000.0, true));
        assert!(!p.finished());
        assert!(p.take_repeat(false));
        assert!(!p.take_repeat(false));
        assert_eq!(p.error(), None);
    }

    #[test]
    fn repeat_one_keeps_a_pause_and_cancels_the_standby_on_seek_or_disable() {
        let source = Fixture::make("repeat-cancel", false);
        let mut p = headless_player(test_ffmpeg());
        p.load_at(source.source(), 0.75, true, Some(1.0)).unwrap();
        until(&p, || p.decoder.as_ref().unwrap().status.eof.load(Ordering::Acquire));
        assert!(p.prepare_repeat(p.position()));
        p.pause();
        let mut out = [1.0f32; 32];
        render(&p.mixer, &mut out, None);
        assert_eq!(out, [0.0; 32]);
        assert!(!p.take_repeat(true));
        p.play();
        assert!(p.prepare_repeat(p.position()));
        p.seek(0.9);
        assert!(p.mixer.lock().unwrap().repeat.is_none());
        assert!(!p.take_repeat(false));
        assert!(p.position() >= 0.899);
    }

    #[test]
    fn prepared_track_transfers_decoder_with_queued_pcm_and_new_gain() {
        let first = Fixture::make("prepare-first", false);
        let next = Fixture::make("prepare-next", true);
        let mut old = headless_player(test_ffmpeg());
        old.load_at(first.source(), 0.0, false, None).unwrap();
        let next_source = next.source();
        let prepared = old.prepare_next(next_source.clone(), Some(6.0)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while prepared.feed.available() < 32 {
            assert!(!prepared.expired() && Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(old.source.as_deref(), Some(first.source().as_str()));
        assert_eq!(old.progress(), (0.0, false));
        assert!(old.stream.is_none());
        let child = prepared.decoder.child.clone();
        drop(old);

        let mut player = headless_player(test_ffmpeg());
        player.set_volume(0.5);
        player.prepare_normalization(true, Some(6.0), &next_source);
        player.load_prepared(next_source, 0.0, false, None, Some(prepared)).unwrap();
        assert!(Arc::ptr_eq(&child, &player.decoder.as_ref().unwrap().child));
        assert_eq!(player.progress(), (0.0, false));
        let mut output = [0.0_f32; 32];
        assert_eq!(player.mixer.lock().unwrap().render(&mut output, None), 0);
        player.play();
        assert_eq!(player.mixer.lock().unwrap().render(&mut output, None), output.len());
        let expected = -0.25 * 0.5 * 10_f32.powf(-6.0 / 20.0);
        assert!(output.iter().all(|sample| (sample - expected).abs() < 0.00001));
    }

    fn until(p: &Player, mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !ready() {
            assert_eq!(p.error(), None);
            assert!(Instant::now() < deadline, "Timed out at position {}", p.position());
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_for_exit(child: &Mutex<Child>) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.lock().unwrap().try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "FFmpeg did not exit after cancellation");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn accept_request(listener: &TcpListener, path: &str) -> TcpStream {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                    thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("No FFmpeg request for {path}: {e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut header = [0; 4096];
        let mut len = 0;
        while !header[..len].ends_with(b"\r\n\r\n") {
            let n = stream.read(&mut header[len..]).unwrap();
            assert!(n > 0);
            len += n;
        }
        assert!(header[..len].starts_with(format!("GET {path} ").as_bytes()));
        stream
    }

    #[test]
    fn sc_analysis_reads_the_whole_proxy_stream_once_and_keeps_gain_on_seek() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let source = format!("http://{}/s/test/id.sc.audio", listener.local_addr().unwrap());
        let mut meter = loudness::TrackMeter::for_track(&source, None);
        let exe = test_ffmpeg();
        assert_eq!(meter.whole_track_result(&exe, &source, false), None);
        let server = thread::spawn(move || {
            let mut socket = accept_request(&listener, "/s/test/id.sc.audio");
            let wav = wav_fixture(96_000, |frame| {
                let amplitude = if frame < 48_000 { 250.0 } else { 23_000.0 };
                (amplitude * (frame as f64 * std::f64::consts::TAU / 48.0).sin()) as i16
            });
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", wav.len()).unwrap();
            socket.write_all(&wav).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        let db = loop {
            if let Some(db) = meter.whole_track_result(&exe, &source, true) { break db; }
            assert!(Instant::now() < deadline, "Expected whole-track EBU summary");
            thread::sleep(Duration::from_millis(10));
        };
        server.join().unwrap();
        assert!((7.0..12.0).contains(&db), "Last loud section must determine integrated gain: {db}");
        assert_eq!(meter.whole_track_result(&exe, &source, false), Some(db));
    }

    #[test]
    fn replaces_ffmpeg_stalled_on_local_http_with_a_stream_of_silence() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (requested, received) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let mut stalled = accept_request(&listener, "/s/blocked");
            requested.send(()).unwrap();
            let mut silent = accept_request(&listener, "/s/silence");
            let wav = wav_fixture(2048, |_| 0);
            write!(silent, "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", wav.len()).unwrap();
            silent.write_all(&wav).unwrap();
            drop(silent);
            match stalled.read(&mut [0]) {
                Ok(0) => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => {}
                other => panic!("Stalled FFmpeg connection was not closed: {other:?}"),
            }
        });
        let exe = test_ffmpeg();
        let (stalled, stalled_feed) = Decoder::start(&exe, &format!("http://{address}/s/blocked"), 0.0, None, 2, 48000, false,
            DecoderStart::Playback(None)).unwrap();
        received.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(stalled_feed.pcm.is_empty());
        let child = stalled.child.clone();
        let stopped_at = Instant::now();
        drop(stalled);
        assert!(stopped_at.elapsed() < Duration::from_secs(1));
        let (silent, silent_feed) = Decoder::start(&exe, &format!("http://{address}/s/silence"), 0.0, None, 2, 48000, false,
            DecoderStart::Playback(None)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !silent.status.eof.load(Ordering::Acquire) {
            assert_eq!(*silent.status.error.lock().unwrap(), None);
            assert!(Instant::now() < deadline, "Silent WAV was not decoded");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(silent_feed.pcm.occupied_len(), 4096);
        assert!(silent_feed.pcm.iter().all(|sample| *sample == 0.0));
        wait_for_exit(&child);
        server.join().unwrap();
    }

    #[test]
    fn retries_expired_http_sources_and_formats_but_not_network_failures() {
        for code in [401, 403, 404, 410] {
            assert!(stream_error_can_retry(format!("[http @ 0x1234] HTTP error {code}").as_bytes()));
        }
        assert!(stream_error_can_retry(b"[in#0 @ 0x1234] Error opening input: Invalid data found when processing input"));
        for line in [b"[http @ 0x1234] HTTP error 429".as_slice(), b"[tcp @ 0x1234] Connection timed out"] {
            assert!(!stream_error_can_retry(line));
        }
    }

    #[test]
    fn decodes_only_supported_ffmpeg_http_exit_codes() {
        for (code, status) in [
            (-825_242_872, 401),
            (-858_797_304, 403),
            (-875_574_520, 404),
            (-808_531_192, 410),
        ] {
            assert_eq!(ffmpeg_http_exit_status(Some(code)), Some(status));
        }
        for code in [None, Some(0), Some(1), Some(403), Some(-959_591_672), Some(-842_020_344)] {
            assert_eq!(ffmpeg_http_exit_status(code), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn ffmpeg_http_exit_retries_only_remote_start_failures() {
        use std::os::windows::process::ExitStatusExt;

        let forbidden = ExitStatus::from_raw(0xcccf_cb08);
        let failure = ffmpeg_exit_failure(forbidden, true, 0, false);
        assert!(failure.retry_stream);
        assert!(failure.message.contains("Stream access denied (HTTP 403)"));
        assert!(!ffmpeg_exit_failure(forbidden, false, 0, false).retry_stream);
        assert!(ffmpeg_exit_failure(forbidden, true, 1, false).retry_stream);

        let other = ExitStatus::from_raw(1);
        assert!(!ffmpeg_exit_failure(other, true, 0, false).retry_stream);
        assert!(!ffmpeg_exit_failure(other, true, 1, false).retry_stream);
        assert!(ffmpeg_exit_failure(other, true, 0, true).retry_stream);
        assert!(ffmpeg_exit_failure(other, true, 1, true).retry_stream);

        for code in [0xbebb_b1b7, 0xdfb9_b0bb] {
            let status = ExitStatus::from_raw(code);
            assert!(ffmpeg_exit_failure(status, true, 1, false).retry_stream);
            assert!(!ffmpeg_exit_failure(status, true, 0, false).retry_stream);
            assert!(!ffmpeg_exit_failure(status, false, 1, false).retry_stream);
        }
    }

    #[test]
    fn read_header_flags_decode_errors_for_premature_eof_guard() {
        let clean = Status::default();
        read_header(
            &b"  Duration: 00:04:20.74, start: 0.000000, bitrate: 160 kb/s\n[Parsed_ebur128_0 @ 0] t: 2.1 I: -14.2 LUFS TPK: -1.1 dBFS\n"[..],
            &clean,
        );
        assert!(!clean.had_decode_error.load(Ordering::Relaxed));

        let broken = Status::default();
        read_header(
            &b"[aist#0:0/aac @ 0x1] [dec:aac @ 0x2] Error submitting packet to decoder: Invalid data found when processing input\n"[..],
            &broken,
        );
        assert!(broken.had_decode_error.load(Ordering::Relaxed));
    }

    #[test]
    fn stderr_error_line_matches_codec_and_demuxer_prefixes() {
        assert!(is_stderr_error_line(b"[aac @ 0x1] Invalid data found"));
        assert!(is_stderr_error_line(b"[mpegts @ 0x1] Packet corrupt"));
    }

    #[test]
    fn stream_error_can_retry_matches_hls_and_midstream_errors() {
        assert!(stream_error_can_retry(b"[hls @ 00001] Failed to open segment 12 of playlist 0"));
        assert!(stream_error_can_retry(b"[https @ 00001] HTTP error 410 Gone"));
        assert!(stream_error_can_retry(b"[tls @ 00001] End of file"));
        assert!(stream_error_can_retry(b"[http @ 00001] HTTP error 503 Service Unavailable"));
        assert!(!stream_error_can_retry(b"[http @ 00001] HTTP error 429 Too Many Requests"));
        assert!(!stream_error_can_retry(b"frame=123 fps=30"));
    }

    #[test]
    fn stderr_anomaly_matches_reconnect_skip_and_decode_warnings() {
        assert!(is_stderr_anomaly_line(b"[http @ 00001] Will reconnect at 1024 in 1 second(s)."));
        assert!(is_stderr_anomaly_line(b"[https @ 00001] Reconnecting to host"));
        assert!(is_stderr_anomaly_line(b"[hls @ 00001] Failed to open segment 3 of playlist 0"));
        assert!(is_stderr_anomaly_line(b"[hls @ 00001] skipping 1 segments ahead"));
        assert!(is_stderr_anomaly_line(b"[aac @ 00001] Error while decoding stream #0:0: Invalid data found"));
        assert!(is_stderr_anomaly_line(b"[mp3 @ 00001] Packet corrupt"));
        assert!(!is_stderr_anomaly_line(b"[Parsed_ebur128_0 @ 0] t: 2.1 I: -14.2 LUFS TPK: -1.1 dBFS"));
        assert!(!is_stderr_anomaly_line(b"  Duration: 00:03:21.50, start: 0.000000, bitrate: 128 kb/s"));
    }

    #[test]
    fn take_audio_glitches_counts_midstream_underruns_and_resets() {
        let player = headless_player(PathBuf::new());
        let (mut prod, pcm) = HeapRb::<f32>::new(8).split();
        {
            let mut mixer = player.mixer.lock().unwrap();
            mixer.playing = true;
            mixer.feed = Some(Feed::new(pcm, thread::current(), 0));
            // Пока не было первого кадра (frames == 0), ожидание не считается underrun.
            assert_eq!(mixer.render(&mut [0.0_f32; 4], None), 0);
        }
        assert_eq!(player.take_audio_glitches(), (0, 0));

        assert_eq!(prod.push_slice(&[0.1, -0.1]), 2);
        {
            let mut mixer = player.mixer.lock().unwrap();
            assert_eq!(mixer.render(&mut [0.0_f32; 2], None), 2);
            // После первого кадра опустевший буфер при активном воспроизведении (pending_until=None) считается underrun.
            assert_eq!(mixer.render(&mut [0.0_f32; 4], None), 0);
        }
        assert_eq!(player.take_audio_glitches(), (1, 0));
        assert_eq!(player.take_audio_glitches(), (0, 0));
    }

    #[test]
    fn renewed_stream_keeps_the_requested_offset_and_pause() {
        let signal = Fixture::make("renew", true);
        let mut player = test_player();
        player.load_at(signal.source(), 0.75, false, Some(1.0)).unwrap();
        until(&player, || player.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.occupied_len() >= 256);
        assert!(player.stream.is_none());
        assert_eq!(player.position(), 0.75);
        assert!(!player.mixer.lock().unwrap().playing);
        assert!(player.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.iter().take(256).any(|s| *s > 0.1));
    }

    #[test]
    fn ffmpeg_playback_seek_replace_and_drain() {
        let a = Fixture::make("first", false);
        let b = Fixture::make("second", true);
        let mut p = test_player();
        assert!(p.stream.is_none());
        p.play();
        assert!(p.stream.is_none(), "No active track should open a render session");
        p.set_volume(0.05);
        p.load(a.source()).unwrap();
        p.pause();
        p.seek(0.0); // deterministic even if the real endpoint ran before pause
        until(&p, || p.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.is_full());
        let old = p.decoder.as_ref().unwrap().child.clone();
        let position = p.position();
        assert!(p.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.iter().take(256).any(|s| *s > 0.1));
        assert_eq!(p.position(), position);
        p.seek(position + 0.125);
        assert!(Arc::ptr_eq(&old, &p.decoder.as_ref().unwrap().child));
        assert!(p.stream.is_none());
        let (actual, presented) = p.progress();
        assert!(!presented && (actual - position - 0.125).abs() <= 1.0 / f64::from(p.spectrum_sample_rate()));
        // Switch while the old decoder is backpressured, then seek while paused.
        p.load(b.source()).unwrap();
        wait_for_exit(&old);
        p.pause();
        p.seek(0.0);
        until(&p, || p.duration() == Some(1.0) &&
            p.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.occupied_len() >= 256);
        assert!(p.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.iter().take(256).any(|s| *s < -0.1));
        p.seek(0.75);
        until(&p, || p.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.occupied_len() >= 256);
        assert!(p.mixer.lock().unwrap().feed.as_ref().unwrap().pcm.iter().take(256).any(|s| *s > 0.1));
        assert_eq!(p.position(), 0.75);
        assert!(!p.finished());
        p.play();
        let mut heard = false;
        until(&p, || {
            if p.device.is_none() {
                let mut out = [0.0f32; 512];
                render(&p.mixer, &mut out, None);
                heard |= out.iter().any(|s| *s > 0.005);
            }
            p.finished()
        });
        assert!(p.device.is_some() || heard);
        assert!((p.position() - 1.0).abs() < 0.002);
        assert_eq!(p.error(), None);

        // The exit status, not an empty pipe during buffering, determines EOF.
        fs::write(&a.0, b"not audio").unwrap();
        p.load(a.source()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        while p.error().is_none() {
            assert!(Instant::now() < deadline, "Decoder failed silently");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(!p.finished());
    }

    #[test]
    #[cfg(not(feature = "standalone"))]
    fn resolve_ca_bundle_honors_priority_order() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();

        let env_ca = root.join("override.pem");
        fs::write(&env_ca, b"env").unwrap();

        let fork_ca = root.join("python/fork/certifi/cacert.pem");
        fs::create_dir_all(fork_ca.parent().unwrap()).unwrap();
        fs::write(&fork_ca, b"fork").unwrap();

        let py_dir = root.join("ext-py");
        let py_exe = py_dir.join(if cfg!(windows) { "python.exe" } else { "python" });
        let py_ca = py_dir.join("Lib/site-packages/certifi/cacert.pem");
        fs::create_dir_all(py_ca.parent().unwrap()).unwrap();
        fs::write(&py_exe, b"").unwrap();
        fs::write(&py_ca, b"py").unwrap();

        let bare_py_dir = root.join("bare-py");
        fs::create_dir_all(&bare_py_dir).unwrap();
        fs::write(bare_py_dir.join(if cfg!(windows) { "python.exe" } else { "python" }), b"").unwrap();
        let path_env = std::env::join_paths([&bare_py_dir, &py_dir]).unwrap();

        let fake_ffmpeg = root.join("bin/tools/ffmpeg.exe");
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();

        let rt_root = root.join("runtime");
        let rt_ca = rt_root.join("cacert.pem");
        fs::create_dir_all(&rt_root).unwrap();
        fs::write(&rt_ca, b"rt").unwrap();

        // 1. Explicit GOYMUSIC_CA_BUNDLE wins.
        assert_eq!(
            resolve_ca_bundle_with(&fake_ffmpeg, Some(&env_ca), Some(&rt_root), Some(&py_exe), Some(&path_env), None, Some(&empty)),
            Some(env_ca)
        );
        // 2. Runtime root cacert.pem wins over ancestor/PATH fallbacks.
        assert_eq!(
            resolve_ca_bundle_with(&fake_ffmpeg, None, Some(&rt_root), None, Some(&path_env), None, Some(&empty)),
            Some(rt_ca)
        );
        // 3. Ancestor certifi bundle wins over Python PATH lookup.
        assert_eq!(
            resolve_ca_bundle_with(&fake_ffmpeg, None, None, None, Some(&path_env), None, Some(&empty)),
            Some(fork_ca)
        );
        // 4. Python in PATH finds certifi even when an earlier python in PATH lacks it.
        let isolated = tempfile::TempDir::new().unwrap();
        let orphan_ffmpeg = isolated.path().join("ffmpeg.exe");
        assert_eq!(
            resolve_ca_bundle_with(&orphan_ffmpeg, None, None, None, Some(&path_env), None, Some(isolated.path())),
            Some(py_ca)
        );
        // 5. Returns None when nothing exists.
        assert_eq!(
            resolve_ca_bundle_with(&orphan_ffmpeg, None, None, None, None, None, Some(isolated.path())),
            None
        );
    }

    #[test]
    fn resolve_ffmpeg_checks_env_ancestors_and_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        let bin_name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);

        let env_ff = root.join("custom-ffmpeg.exe");
        fs::write(&env_ff, b"").unwrap();
        let rt_root = root.join("runtime");
        let rt_ff = rt_root.join("ffmpeg").join(&bin_name);
        fs::create_dir_all(rt_ff.parent().unwrap()).unwrap();
        fs::write(&rt_ff, b"").unwrap();
        let ancestor_ff = root.join("tools").join(&bin_name);
        fs::create_dir_all(ancestor_ff.parent().unwrap()).unwrap();
        fs::write(&ancestor_ff, b"").unwrap();
        let path_dir = root.join("path-bin");
        let path_ff = path_dir.join(&bin_name);
        fs::create_dir_all(&path_dir).unwrap();
        fs::write(&path_ff, b"").unwrap();
        let path_env = std::env::join_paths([&path_dir]).unwrap();
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();

        let isolated = tempfile::TempDir::new().unwrap();
        assert_eq!(resolve_ffmpeg_with(Some(&env_ff), Some(&rt_root), None, Some(&empty), Some(&path_env)).unwrap(), env_ff);
        let nested_exe = root.join("native/target/release/goymusic-native.exe");
        assert_eq!(resolve_ffmpeg_with(None, Some(&rt_root), Some(&nested_exe), Some(&empty), Some(&path_env)).unwrap(), rt_ff);
        assert_eq!(resolve_ffmpeg_with(None, None, Some(&nested_exe), Some(&empty), Some(&path_env)).unwrap(), ancestor_ff);
        assert_eq!(resolve_ffmpeg_with(None, None, Some(&isolated.path().join("app.exe")), Some(isolated.path()), Some(&path_env)).unwrap(), path_ff);
    }

    #[test]
    fn loopback_proxy_url_validation_is_strict() {
        assert!(is_loopback_proxy_url("http://127.0.0.1:54321/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("http://127.0.0.1/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("http://127.0.0.1:0/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("http://127.0.0.1:54321/other/tok"));
        assert!(!is_loopback_proxy_url("http://127.0.0.1:54321/s/"));
        assert!(!is_loopback_proxy_url("http://localhost:54321/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("http://127.0.0.2:54321/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("http://127.0.0.1.evil.com:54321/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("http://user@127.0.0.1:54321/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("https://127.0.0.1:54321/s/tok/slot1"));
        assert!(!is_loopback_proxy_url("http://example.com:80/s/tok/slot1"));
    }

    #[test]
    fn https_headers_match_domain_rules() {
        assert_eq!(
            https_headers_for_url("https://rr1---sn.googlevideo.com/videoplayback?id=1"),
            Some("Referer: https://music.youtube.com/\r\nOrigin: https://music.youtube.com\r\n")
        );
        assert_eq!(
            https_headers_for_url("https://music.youtube.com/stream"),
            Some("Referer: https://music.youtube.com/\r\nOrigin: https://music.youtube.com\r\n")
        );
        assert_eq!(
            https_headers_for_url("https://cf-media.sndcdn.com/audio.mp3"),
            Some("Referer: https://soundcloud.com/\r\nOrigin: https://soundcloud.com\r\n")
        );
        assert_eq!(
            https_headers_for_url("https://soundcloud.com/stream"),
            Some("Referer: https://soundcloud.com/\r\nOrigin: https://soundcloud.com\r\n")
        );
        assert_eq!(https_headers_for_url("https://storage.music.yandex.net/file.mp3"), None);
        assert_eq!(https_headers_for_url("https://api.music.yandex.net/file.mp3"), None);
        assert_eq!(https_headers_for_url("https://notgooglevideo.com/audio"), None);
        assert_eq!(https_headers_for_url("http://googlevideo.com/audio"), None);
    }
}
