use super::{ranges, upstream::Source, Server};
use std::ffi::OsStr;
use std::io::{Cursor, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

const RATE: u32 = 44_100;
const SECONDS: u32 = 30;
const PCM_BLOCK: usize = 4096;
const RUNS: usize = 8;
const ORIGIN: &str = "https://fixture.googlevideo.com/bench74/";
static FIXTURE: OnceLock<Vec<u8>> = OnceLock::new();
static FETCHES: [AtomicUsize; 2 * RUNS] = [const { AtomicUsize::new(0) }; 2 * RUNS];

fn fixture() -> Vec<u8> {
    let data_size = RATE * SECONDS * 2;
    let mut wav = Vec::with_capacity(data_size as usize + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    for index in 0..RATE * SECONDS {
        let sample = ((index % 200) as i16 - 100) * 160;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

fn fetch(url: &str, range: ranges::Range) -> Result<Source, u16> {
    let index = url
        .strip_prefix(ORIGIN)
        .and_then(|path| path.strip_suffix(".wav"))
        .and_then(|slot| slot.parse::<usize>().ok())
        .ok_or(404u16)?;
    let requests = FETCHES.get(index).ok_or(404u16)?;
    requests.fetch_add(1, Ordering::Relaxed);

    let wav = FIXTURE.get().expect("initialized WAV fixture");
    let total = wav.len() as u64;
    let end = range.end.unwrap_or(total).min(total);
    if range.start >= end {
        return Err(416);
    }
    let length = (end - range.start).to_string();
    let content_range = format!("bytes {}-{}/{total}", range.start, end - 1);
    let extent = ranges::extent(range, 206, Some(&length), Some(&content_range)).ok_or(502u16)?;
    Ok(Source {
        extent,
        mime: "audio/wav".into(),
        validator: Some("\"bench74-waveform\"".into()),
        body: Box::new(Cursor::new(
            wav[extent.start as usize..extent.end as usize].to_vec(),
        )),
    })
}

fn first_block(ffmpeg: &OsStr, source: &str, seek: u32, revision: usize) -> f64 {
    let mut command = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-nostats",
            "-loglevel",
            "error",
            "-xerror",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-ss",
        ])
        .arg(seek.to_string())
        .arg("-headers")
        .arg(format!("X-GoyMusic-Revision: {revision}\r\n"))
        .args([
            "-protocol_whitelist",
            "http,tcp",
            "-reconnect",
            "1",
            "-reconnect_streamed",
            "1",
            "-reconnect_delay_max",
            "2",
            "-rw_timeout",
            "15000000",
            "-i",
            source,
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-ar",
        ])
        .arg(RATE.to_string())
        .args(["-ac", "1", "-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(|name| {
            ["all_proxy", "http_proxy", "https_proxy"]
                .iter()
                .any(|key| name.eq_ignore_ascii_case(key))
        }) {
            command.env_remove(name);
        }
    }

    let started = Instant::now();
    let mut child = command.spawn().expect("launch FFmpeg");
    let mut output = [0; PCM_BLOCK];
    let result = child
        .stdout
        .as_mut()
        .expect("FFmpeg stdout")
        .read_exact(&mut output);
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let _ = child.kill();
    let output_status = child.wait_with_output().expect("reap FFmpeg");
    if let Err(error) = result {
        panic!(
            "no first block seek={seek} rev={revision} {error} {}",
            String::from_utf8_lossy(&output_status.stderr)
        );
    }

    let sample = f32::from_le_bytes(output[..4].try_into().unwrap());
    let expected = ((seek * RATE % 200) as f32 - 100.0) * 160.0 / 32768.0;
    assert_eq!(sample, expected, "first PCM sample at {seek}s");
    elapsed_ms
}

#[test]
#[ignore = "local timing benchmark; requires GOYMUSIC_TEST_FFMPEG"]
fn measure_first_pcm() {
    let ffmpeg = std::env::var_os("GOYMUSIC_TEST_FFMPEG").expect("set GOYMUSIC_TEST_FFMPEG");
    assert_eq!(FIXTURE.get_or_init(fixture).len(), 2_646_044);
    let server = Server::start(fetch).expect("start loopback benchmark proxy");
    for (group, seek) in [0, 23].into_iter().enumerate() {
        let mut samples = [0.0; RUNS];
        for (run, elapsed) in samples.iter_mut().enumerate() {
            let index = group * RUNS + run;
            let revision = seek as usize * RUNS + run + 1;
            let source = server
                .insert(format!("{ORIGIN}{index}.wav"), String::new())
                .expect("register a cold benchmark slot");
            let before = FETCHES[index].load(Ordering::Relaxed);
            *elapsed = first_block(&ffmpeg, &source, seek, revision);
            assert!(FETCHES[index].load(Ordering::Relaxed) > before);
        }
        let mut sorted = samples;
        sorted.sort_by(f64::total_cmp);
        let median = (sorted[RUNS / 2 - 1] + sorted[RUNS / 2]) / 2.0;
        let samples = samples.map(|time| format!("{time:.2}")).join(",");
        println!("rust seek={seek}s median_ms={median:.2} samples_ms={samples}");
    }
}
