use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub(super) enum TrackMeter {
    Off,
    Live,
    WaitingForAudio,
    Running(Analysis),
    Complete(Option<f64>),
}

impl TrackMeter {
    pub(super) fn for_track(source: &str, metadata: Option<f64>) -> Self {
        if metadata.is_some() {
            Self::Off
        } else if super::is_loopback_proxy_url(source)
            && (source.ends_with(".sc.audio") || source.ends_with(".sc.m3u8"))
        {
            Self::WaitingForAudio
        } else {
            Self::Live
        }
    }

    pub(super) fn whole_track_result(&mut self, exe: &Path, source: &str, presented: bool) -> Option<f64> {
        if presented && matches!(self, Self::WaitingForAudio) {
            *self = Analysis::start(exe, source).map_or(Self::Complete(None), Self::Running);
        }
        if let Self::Running(job) = self {
            match job.result.try_recv() {
                Ok(db) => *self = Self::Complete(Some(db)),
                Err(mpsc::TryRecvError::Disconnected) => *self = Self::Complete(None),
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        match self { Self::Complete(db) => *db, _ => None }
    }
}

pub(super) struct Analysis {
    child: Arc<Mutex<Child>>,
    result: mpsc::Receiver<f64>,
    supervised: bool,
}

impl Analysis {
    fn start(exe: &Path, source: &str) -> Option<Self> {
        let mut cmd = Command::new(exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd.args(["-nostdin", "-hide_banner", "-nostats", "-loglevel", "info",
            "-xerror", "-protocol_whitelist", "http,tcp", "-rw_timeout", "15000000",
            "-threads", "1", "-i", source, "-map", "0:a:0", "-vn", "-sn", "-dn",
            "-filter_threads", "1", "-af", "ebur128=peak=true:framelog=verbose", "-f", "null", "-"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().ok()?;
        let stderr = child.stderr.take().unwrap();
        let child = Arc::new(Mutex::new(child));
        let (send, result) = mpsc::channel();
        let mut job = Self { child: child.clone(), result, supervised: false };
        let reader = thread::Builder::new().name("loudness-summary".into())
            .spawn(move || read_summary(stderr)).ok()?;
        thread::Builder::new().name("loudness-watchdog".into()).spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(300);
            loop {
                let status = child.lock().unwrap().try_wait();
                match status {
                    Ok(Some(exit)) => {
                        if exit.success() {
                            if let Ok(Some(db)) = reader.join() { let _ = send.send(db); }
                        }
                        return;
                    }
                    Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
                    _ => {
                        let mut process = child.lock().unwrap();
                        let _ = process.kill();
                        let _ = process.wait();
                        return;
                    }
                }
            }
        }).ok()?;
        job.supervised = true;
        Some(job)
    }
}

impl Drop for Analysis {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        // Обычно процесс забирает фоновый поток. При ошибке его запуска делаем это здесь.
        if !self.supervised { let _ = child.wait(); }
    }
}

fn read_summary(stderr: impl Read) -> Option<f64> {
    let mut stderr = BufReader::new(stderr);
    let mut line = Vec::with_capacity(1024);
    let mut summary = false;
    let mut integrated = None;
    let mut peak = None;
    loop {
        line.clear();
        let len = (&mut stderr).take(1024).read_until(b'\n', &mut line).ok()?;
        if len == 0 { break; }
        if !line.ends_with(b"\n") && len == 1024 {
            stderr.skip_until(b'\n').ok()?;
            continue;
        }
        let Ok(line) = std::str::from_utf8(&line) else { continue; };
        let line = line.trim();
        // Демультиплексор HLS может пропустить недоступный сегмент и завершиться успешно.
        if line.starts_with("[hls @") && (line.contains("Failed to open segment") || line.contains("failed too many times")) {
            return None;
        }
        if line.starts_with("[Parsed_ebur128_") && line.ends_with("] Summary:") {
            summary = true;
            integrated = None;
            peak = None;
        } else if summary && line.starts_with("I:") {
            integrated = field(line, "I:", Some("LUFS"));
        } else if summary && line.starts_with("Peak:") {
            let mut words = line.split_ascii_whitespace();
            words.next();
            peak = words.next().and_then(|v| v.parse::<f64>().ok())
                .filter(|v| !v.is_nan() && *v != f64::INFINITY && words.next() == Some("dBFS"));
        }
    }
    Some(correction(integrated.filter(|v| *v > -70.0)?, peak?))
}

const TARGET_LUFS: f64 = -14.0;
const MAX_TRUE_PEAK_DB: f64 = -1.0;

fn field(line: &str, key: &str, unit: Option<&str>) -> Option<f64> {
    let mut words = line.split_ascii_whitespace();
    let value = words.find_map(|word| word.strip_prefix(key))?;
    let value = if value.is_empty() { words.next()? } else { value };
    let value = value.parse::<f64>().ok().filter(|value| value.is_finite())?;
    if let Some(unit) = unit {
        if words.next()? != unit { return None; }
    }
    Some(value)
}

pub(super) fn estimate(line: &[u8]) -> Option<(f64, f64)> {
    let line = std::str::from_utf8(line).ok()?;
    if !line.starts_with("[Parsed_ebur128_") { return None; }
    let (_, values) = line.split_once("] ")?;
    if !values.starts_with("t:") { return None; }
    let seconds = field(values, "t:", None)?;
    let integrated = field(values, "I:", Some("LUFS"))?;
    // Каждый канал имеет свой TPK. В тишине отдельный канал может дать -inf.
    let peaks = values.split_once(" TPK:")?.1.split_once(" dBFS")?.0;
    let mut true_peak = f64::NEG_INFINITY;
    for peak in peaks.split_ascii_whitespace() {
        let peak: f64 = peak.parse().ok()?;
        if peak.is_nan() || peak == f64::INFINITY { return None; }
        true_peak = true_peak.max(peak);
    }
    if !true_peak.is_finite() { return None; }
    if seconds < 0.0 || integrated <= -70.0 { return None; }

    Some((seconds, correction(integrated, true_peak)))
}

fn correction(integrated: f64, true_peak: f64) -> f64 {
    let correction = integrated - TARGET_LUFS;
    // Отрицательная поправка усиливает сигнал. После усиления пик не выше -1 dBTP.
    if correction < 0.0 { correction.max(true_peak - MAX_TRUE_PEAK_DB) } else { correction }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_summary_from_all_segments_can_adjust_gain() {
        let summary = "[Parsed_ebur128_0 @ 0] Summary:\n I: -22.0 LUFS\n Peak: -3.0 dBFS\n";
        assert_eq!(read_summary(summary.as_bytes()), Some(-2.0));
        assert_eq!(read_summary(summary.replace("-22.0", "-8.0").as_bytes()), Some(6.0));
        assert_eq!(read_summary(summary.replace("-22.0", "-70.0").as_bytes()), None);
        assert_eq!(read_summary(summary.replace("Summary:", "t:4").as_bytes()), None);
        assert_eq!(read_summary(summary.replace("Peak:", "FTPK:").as_bytes()), None);
        let skipped = format!("[hls @ 0] Failed to open segment 2 of playlist 0\n{summary}");
        assert_eq!(read_summary(skipped.as_bytes()), None);
    }

    #[test]
    fn failing_sc_analysis_keeps_fallback_across_seeks() {
        let source = "http://127.0.0.1:8000/s/token/id.sc.m3u8";
        let mut meter = TrackMeter::for_track(source, None);
        let missing = Path::new("missing-ffmpeg-for-meter-test");
        assert_eq!(meter.whole_track_result(missing, source, false), None);
        assert!(matches!(meter, TrackMeter::WaitingForAudio));
        assert_eq!(meter.whole_track_result(missing, source, true), None);
        assert!(matches!(meter, TrackMeter::Complete(None)));
        assert_eq!(meter.whole_track_result(missing, source, false), None);
        assert!(matches!(TrackMeter::for_track(source, Some(0.0)), TrackMeter::Off));
        assert!(matches!(TrackMeter::for_track("https://example.test/t.sc.audio", None), TrackMeter::Live));
    }

    #[test]
    fn parses_ffmpeg_sine_frame_with_integrated_loudness_and_true_peak() {
        let line = b"[Parsed_ebur128_0 @ 000001ee6ee8ce80] t: 1.199979 TARGET:-23 LUFS M: -21.1 S:-120.7 I: -21.1 LUFS LRA: 0.0 LU FTPK: -18.1 dBFS TPK: -18.1 dBFS";
        let (seconds, correction) = estimate(line).unwrap();
        assert_eq!(seconds, 1.199979);
        assert!((correction + 7.1).abs() < 1e-12);
    }

    #[test]
    fn uses_true_peak_for_boost_limit_and_ignores_frame_peak() {
        let line = b"[Parsed_ebur128_1 @ 0] t:3.1 I:-20 LUFS FTPK:-12 dBFS TPK:-2 dBFS";
        assert_eq!(estimate(line), Some((3.1, -1.0)));
        let loud = b"[Parsed_ebur128_1 @ 0] t:3.2 I:-10 LUFS FTPK:-2 dBFS TPK:-2 dBFS";
        assert_eq!(estimate(loud), Some((3.2, 4.0)));
    }

    #[test]
    fn stereo_boost_uses_the_loudest_channel_even_with_a_silent_input() {
        let line = b"[Parsed_ebur128_0 @ 0] t:3.1 I:-18 LUFS FTPK:-10 -12 dBFS TPK: -inf -1.5 dBFS";
        assert_eq!(estimate(line), Some((3.1, -0.5)));
    }

    #[test]
    fn rejects_startup_silence_invalid_measurements_and_unrelated_output() {
        for line in [
            "[Parsed_ebur128_0 @ 0] t:0.1 I:-70.0 LUFS TPK:-18.1 dBFS",
            "[Parsed_ebur128_0 @ 0] t:-0.1 I:-12 LUFS TPK:-1 dBFS",
            "[Parsed_ebur128_0 @ 0] t:NaN I:-12 LUFS TPK:-1 dBFS",
            "[Parsed_ebur128_0 @ 0] t:1 I:inf LUFS TPK:-1 dBFS",
            "[Parsed_ebur128_0 @ 0] t:1 I:-20 LUFS TPK:-inf dBFS",
            "[Parsed_ebur128_0 @ 0] t:1 I:-12 LUFS FTPK:-1 dBFS",
            "[Parsed_ebur128_0 @ 0] t:1 I:-12 LUFS TPK:-1",
            "[Parsed_ebur128_0 @ 0] Summary:",
            "[other @ 0] t:1 I:-12 LUFS TPK:-1 dBFS",
        ] {
            assert_eq!(estimate(line.as_bytes()), None, "{line}");
        }
    }
}
