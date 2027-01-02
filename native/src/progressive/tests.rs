use super::{ranges::Extent, ranges::Range, upstream::Source, Server};
use std::{
    io::{Cursor, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};

const FIRST: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
const SECOND: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ9876543210";
const ACTIVE: &str = "X-GoyMusic-Revision: 1\r\n";

fn bytes_source(bytes: &[u8], range: Range, mime: &str) -> Result<Source, u16> {
    let total = bytes.len() as u64;
    let end = range.end.unwrap_or(total).min(total);
    if range.start >= end {
        return Err(416);
    }
    let body = bytes[range.start as usize..end as usize].to_vec();
    Ok(Source {
        extent: Extent {
            start: range.start,
            end,
            total,
        },
        mime: mime.into(),
        validator: Some("\"fixture-v1\"".into()),
        body: Box::new(Cursor::new(body)),
    })
}

fn insert(server: &Server, name: &str) -> String {
    server
        .insert(name.into(), String::new())
        .expect("fixture slot")
}

fn target(url: &str) -> &str {
    let offset = url.find("/s/").expect("fixture path");
    &url[offset..]
}

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

fn request(server: &Server, method: &str, path: &str, headers: &str) -> Reply {
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.port);
    let mut socket = TcpStream::connect_timeout(&address.into(), Duration::from_secs(2)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    write!(
        socket,
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{headers}\r\n"
    )
    .unwrap();
    let mut response = Vec::new();
    socket.read_to_end(&mut response).unwrap();
    let boundary = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8(response[..boundary].to_vec()).unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    Reply {
        status,
        head,
        body: response.split_off(boundary + 4),
    }
}

fn wait_for_fetch(count: &AtomicUsize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while count.load(SeqCst) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(count.load(SeqCst), 1);
}

#[test]
fn get_and_backward_ranges_reuse_the_open_source() {
    static FETCHES: AtomicUsize = AtomicUsize::new(0);
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        FETCHES.fetch_add(1, SeqCst);
        bytes_source(FIRST, range, "audio/wav")
    }
    let server = Server::start(fetch).unwrap();
    let url = insert(&server, "first");
    let path = target(&url);

    let response = request(&server, "GET", path, ACTIVE);
    assert_eq!(response.status, 200);
    assert_eq!(response.body, FIRST);
    assert!(response.head.contains("Content-Type: audio/wav"));
    let forward = request(&server, "GET", path, "Range: bytes=21-24\r\n");
    assert_eq!(forward.status, 206);
    assert_eq!(forward.body, &FIRST[21..25]);
    assert!(forward.head.contains("Content-Range: bytes 21-24/36"));
    let backward = request(&server, "GET", path, "Range: bytes=2-5\r\n");
    assert_eq!(backward.status, 206);
    assert_eq!(backward.body, &FIRST[2..6]);
    assert_eq!(FETCHES.load(SeqCst), 1);
}

#[test]
fn prime_and_get_share_one_upstream_request() {
    static FETCHES: AtomicUsize = AtomicUsize::new(0);
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        FETCHES.fetch_add(1, SeqCst);
        bytes_source(FIRST, range, "audio/wav")
    }
    let server = Server::start(fetch).unwrap();
    let url = insert(&server, "first");
    let path = target(&url);
    let prime = request(
        &server,
        "POST",
        path,
        "X-GoyMusic-Revision: 1\r\nX-GoyMusic-Prime: 1\r\nContent-Length: 0\r\n",
    );
    assert_eq!(prime.status, 204);
    assert!(prime.body.is_empty());
    wait_for_fetch(&FETCHES);
    let playback = request(&server, "GET", path, ACTIVE);
    assert_eq!(playback.status, 200);
    assert_eq!(playback.body, FIRST);
    assert_eq!(FETCHES.load(SeqCst), 1);
}

#[test]
fn preload_promotes_without_reopening_and_keeps_previous_bytes() {
    static FIRST_FETCHES: AtomicUsize = AtomicUsize::new(0);
    static SECOND_FETCHES: AtomicUsize = AtomicUsize::new(0);
    fn fetch(origin: &str, range: Range) -> Result<Source, u16> {
        let (counter, data) = if origin == "first" {
            (&FIRST_FETCHES, FIRST)
        } else {
            (&SECOND_FETCHES, SECOND)
        };
        counter.fetch_add(1, SeqCst);
        bytes_source(data, range, "audio/wav")
    }
    let server = Server::start(fetch).unwrap();
    let first = insert(&server, "first");
    let second = insert(&server, "second");
    assert_eq!(request(&server, "GET", target(&first), ACTIVE).body, FIRST);

    let preload = request(
        &server,
        "POST",
        target(&second),
        "X-GoyMusic-Revision: 2\r\nX-GoyMusic-Preload: 1\r\nX-GoyMusic-Prime: 1\r\n",
    );
    assert_eq!(preload.status, 204);
    wait_for_fetch(&SECOND_FETCHES);
    assert_eq!(request(&server, "GET", target(&first), ACTIVE).body, FIRST);

    let activate = request(
        &server,
        "POST",
        target(&second),
        "X-GoyMusic-Revision: 2\r\n",
    );
    assert_eq!(activate.status, 204);
    assert_eq!(request(&server, "GET", target(&first), ACTIVE).status, 409);
    assert_eq!(request(&server, "GET", target(&second), "").body, SECOND);
    assert_eq!(
        request(&server, "GET", target(&first), "X-GoyMusic-Revision: 3\r\n").body,
        FIRST
    );
    assert_eq!(FIRST_FETCHES.load(SeqCst), 1);
    assert_eq!(SECOND_FETCHES.load(SeqCst), 1);
}

fn alternate() -> super::Alternate {
    super::Alternate {
        url: "https://fixture.googlevideo.com/videoplayback?expire=4102444800".into(),
        expires: 4102444800,
        generation: crate::stream_disk::session_generation(),
    }
}

fn cached(mut check: impl FnMut() -> Option<bool>) -> bool {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < end, "cache stayed locked");
        thread::yield_now();
    }
}

#[test]
fn native_controls_prime_once_keep_standby_and_ignore_stale_activation() {
    use super::ProxyAction;
    static READS: AtomicUsize = AtomicUsize::new(0);
    fn fetch(origin: &str, range: Range) -> Result<Source, u16> {
        READS.fetch_add(1, SeqCst);
        bytes_source(
            if origin == "one" { FIRST } else { SECOND },
            range,
            "audio/mp4",
        )
    }
    let server = Server::start(fetch).unwrap();
    let one = insert(&server, "one");
    let two = insert(&server, "two");
    assert!(!server.control("http://127.0.0.1:12/s/foreign", 1, ProxyAction::Prime));
    assert!(server.control(&one, 1, ProxyAction::Prime));
    {
        let _held = server.entries.lock().unwrap();
        assert_eq!(server.fully_cached(&one), None);
    }
    assert_eq!(request(&server, "GET", target(&one), ACTIVE).body, FIRST);
    assert!(cached(|| server.fully_cached(&one)));
    assert!(server.control(&two, 2, ProxyAction::Standby));
    assert!(cached(|| server.fully_cached(&one)));
    assert!(!cached(|| server.fully_cached(&two)));
    assert!(server.control(&two, 3, ProxyAction::Activate));
    assert!(server.control(&one, 1, ProxyAction::Activate));
    assert_eq!(
        request(&server, "GET", target(&two), "X-GoyMusic-Revision: 3\r\n").body,
        SECOND
    );
    assert!(cached(|| server.fully_cached(&two)));
    assert!(!cached(|| server.fully_cached(&one)));
    assert_eq!(READS.load(SeqCst), 2);
}

#[test]
fn partial_file_does_not_hide_a_network_timeout() {
    fn fetch(_: &str, _: Range) -> Result<Source, u16> {
        bytes_source(
            FIRST,
            Range {
                start: 0,
                end: Some(5),
            },
            "audio/mp4",
        )
    }
    let buf = super::buffer::Buffer::new("one".into(), fetch, None).unwrap();
    assert!(!cached(|| buf.fully_cached()));
    assert_eq!(buf.read(0, &mut [0; 3]), Ok(3));
    assert!(!cached(|| buf.fully_cached()));
}

#[test]
fn first_bad_gateway_uses_one_spare_and_keeps_its_bytes_for_seeks() {
    let _guard = crate::stream_disk::TEST_SESSION.lock().unwrap();
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn fetch(url: &str, range: Range) -> Result<Source, u16> {
        CALLS.fetch_add(1, SeqCst);
        match url {
            "primary" => Err(502),
            "https://fixture.googlevideo.com/videoplayback?expire=4102444800" => {
                bytes_source(SECOND, range, "audio/mp4")
            }
            _ => Err(400),
        }
    }
    let buf = super::buffer::Buffer::new(
        "primary".into(),
        fetch,
        Some(std::sync::Arc::new(alternate())),
    )
    .unwrap();
    let mut out = [0; 3];
    for start in [0, 25, 5] {
        assert_eq!(buf.read(start, &mut out), Ok(3));
        assert_eq!(&out, &SECOND[start as usize..start as usize + 3]);
    }
    assert_eq!(CALLS.load(SeqCst), 2);
}

#[test]
fn spare_is_never_used_for_denial_rate_limit_stale_session_or_expiry() {
    let _guard = crate::stream_disk::TEST_SESSION.lock().unwrap();
    fn fetch(url: &str, range: Range) -> Result<Source, u16> {
        match url.parse::<u16>() {
            Ok(code) => Err(code),
            Err(_) => bytes_source(SECOND, range, "audio/mp4"),
        }
    }
    let mut expired = alternate();
    expired.expires = 1;
    let mut stale = alternate();
    stale.generation = stale.generation.wrapping_add(1);
    for (status, alt) in [
        (401, alternate()),
        (403, alternate()),
        (429, alternate()),
        (502, expired),
        (503, stale),
    ] {
        let buf =
            super::buffer::Buffer::new(status.to_string(), fetch, Some(std::sync::Arc::new(alt)))
                .unwrap();
        assert_eq!(buf.read(0, &mut [0; 3]), Err(status));
    }
}

#[test]
fn rate_limits_preserve_http_status() {
    fn fetch(_: &str, _: Range) -> Result<Source, u16> {
        Err(429)
    }
    let server = Server::start(fetch).unwrap();
    let url = insert(&server, "limited");
    let response = request(&server, "GET", target(&url), ACTIVE);
    assert_eq!(response.status, 429);
    assert!(response.body.is_empty());
}

#[test]
fn malformed_unknown_and_foreign_keys_do_not_open_a_source() {
    static FIRST_FETCHES: AtomicUsize = AtomicUsize::new(0);
    static SECOND_FETCHES: AtomicUsize = AtomicUsize::new(0);
    fn first_fetch(_: &str, range: Range) -> Result<Source, u16> {
        FIRST_FETCHES.fetch_add(1, SeqCst);
        bytes_source(FIRST, range, "audio/wav")
    }
    fn second_fetch(_: &str, range: Range) -> Result<Source, u16> {
        SECOND_FETCHES.fetch_add(1, SeqCst);
        bytes_source(SECOND, range, "audio/wav")
    }
    let first = Server::start(first_fetch).unwrap();
    let second = Server::start(second_fetch).unwrap();
    let first_url = insert(&first, "first");
    let second_url = insert(&second, "second");
    assert_ne!(first.port, second.port);
    let mut unknown = target(&first_url).to_owned();
    let last = unknown.pop().unwrap();
    unknown.push(if last == 'a' { 'b' } else { 'a' });

    for path in ["/s/bad-key", unknown.as_str(), target(&second_url)] {
        assert_eq!(request(&first, "GET", path, ACTIVE).status, 404);
    }
    assert_eq!(
        request(&second, "GET", target(&first_url), ACTIVE).status,
        404
    );
    assert_eq!(FIRST_FETCHES.load(SeqCst), 0);
    assert_eq!(SECOND_FETCHES.load(SeqCst), 0);
    assert_eq!(
        request(&first, "GET", target(&first_url), ACTIVE).body,
        FIRST
    );
    assert_eq!(
        request(&second, "GET", target(&second_url), ACTIVE).body,
        SECOND
    );
}

fn silence_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 8_000;
    const DATA_SIZE: u32 = SAMPLE_RATE * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + DATA_SIZE).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&DATA_SIZE.to_le_bytes());
    wav.resize(wav.len() + DATA_SIZE as usize, 0);
    wav
}

#[test]
fn repeat_one_reads_cached_audio_without_another_upstream_fetch() {
    static FETCHES: AtomicUsize = AtomicUsize::new(0);
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        FETCHES.fetch_add(1, SeqCst);
        let wav = crate::audio::tests::wav_fixture(12_000, |i| if i < 6000 { 8192 } else { -8192 });
        bytes_source(&wav, range, "audio/wav")
    }
    let server = Server::start(fetch).unwrap();
    let url = insert(&server, "repeat-fixture");
    crate::audio::tests::check_cached_repeat(url);
    assert_eq!(FETCHES.load(SeqCst), 1);
}

#[test]
fn ffmpeg_decodes_synthetic_wav_from_the_http_listener() {
    static FETCHES: AtomicUsize = AtomicUsize::new(0);
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        FETCHES.fetch_add(1, SeqCst);
        bytes_source(&silence_wav(), range, "audio/wav")
    }
    let server = Server::start(fetch).unwrap();
    let url = insert(&server, "wav");
    decode(&url);
    assert!(FETCHES.load(SeqCst) >= 1);
    let failing = Server::start(|_, _| Err(502)).unwrap();
    let with_backup = failing.insert("mock".into(), url).unwrap();
    decode(&with_backup);
}

fn decode(url: &str) {
    let ffmpeg = std::env::var_os("GOYMUSIC_TEST_FFMPEG").unwrap_or_else(|| "ffmpeg".into());
    let mut command = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let status = command
        .env_remove("http_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("all_proxy")
        .env_remove("ALL_PROXY")
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-xerror",
            "-protocol_whitelist",
            "http,tcp",
            "-rw_timeout",
            "5000000",
            "-i",
            url,
            "-map",
            "0:a:0",
            "-f",
            "null",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .expect("FFmpeg доступен в PATH или GOYMUSIC_TEST_FFMPEG");
    assert!(status.success(), "FFmpeg завершился со статусом {status}");
}

#[test]
fn replacing_a_prepared_track_rejects_late_gets_from_old_decoders() {
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        bytes_source(FIRST, range, "audio/wav")
    }
    let server = Server::start(fetch).unwrap();
    let a = insert(&server, "a");
    let b = insert(&server, "b");
    let c = insert(&server, "c");
    assert_eq!(request(&server, "GET", target(&a), ACTIVE).status, 200);
    assert_eq!(
        request(&server, "GET", target(&b), "X-GoyMusic-Revision: 4\r\n").status,
        200
    );
    assert_eq!(
        request(
            &server,
            "GET",
            target(&c),
            "X-GoyMusic-Revision: 5\r\nX-GoyMusic-Preload: 1\r\n"
        )
        .status,
        200
    );
    for late in [
        "X-GoyMusic-Preload: 1\r\n",
        "X-GoyMusic-Preload: 1\r\nX-GoyMusic-Revision: 2\r\n",
    ] {
        assert_eq!(request(&server, "GET", target(&a), late).status, 409);
    }
    let entries = server.entries.lock().unwrap();
    assert_eq!(entries.standby.as_ref().unwrap().slot.origin, "c");
    assert_eq!(entries.current.as_ref().unwrap().slot.origin, "b");
}

#[test]
fn reserved_standby_bytes_are_bounded_for_header_and_tail_probes() {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    const MIB: u64 = 1024 * 1024;
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        let end = range.end.unwrap_or(12 * MIB);
        COUNT.fetch_add((end - range.start) as usize, SeqCst);
        Ok(Source {
            extent: Extent {
                start: range.start,
                end,
                total: 12 * MIB,
            },
            mime: "audio/wav".into(),
            validator: None,
            body: Box::new(std::io::repeat(7).take(end - range.start)),
        })
    }
    let buffer = super::Buffer::new("mock".into(), fetch, None).unwrap();
    buffer.standby();
    buffer.prime();
    let mut out = [0u8; 1];
    assert_eq!(buffer.read(0, &mut out), Ok(1));
    assert_eq!(buffer.read(8 * MIB, &mut out), Ok(1));
    assert_eq!(COUNT.load(SeqCst), 2 * MIB as usize);
    buffer.activate();
    assert_eq!(buffer.read(4 * MIB, &mut out), Ok(1));
    assert_eq!(out, [7]);
    buffer.park();
    assert_eq!(buffer.read(4 * MIB, &mut out), Err(409));
}

#[test]
fn activate_clears_transient_standby_502_error() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    static FAIL: AtomicBool = AtomicBool::new(true);
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        if range.start == 0 && FAIL.swap(false, SeqCst) {
            return Err(502);
        }
        bytes_source(FIRST, range, "audio/wav")
    }
    let buffer = super::Buffer::new("standby-502".into(), fetch, None).unwrap();
    buffer.standby();
    buffer.prime();
    let mut out = [0u8; 4];
    let _ = buffer.read(0, &mut out);
    buffer.activate();
    assert_eq!(buffer.read(0, &mut out), Ok(4));
}

#[test]
fn only_redirects_to_the_local_backup_before_sending_audio() {
    fn fetch(_: &str, _: Range) -> Result<Source, u16> {
        Err(502)
    }
    let server = Server::start(fetch).unwrap();
    let local = "http://127.0.0.1:8080/s/backup";
    let url = server.insert("a".into(), local.into()).unwrap();
    assert_eq!(server.insert("a".into(), local.into()), Some(url.clone()));
    for headers in [ACTIVE, "Range: bytes=300000000-\r\n"] {
        let reply = request(&server, "GET", target(&url), headers);
        assert_eq!(reply.status, 307);
        assert!(reply.head.contains(&format!("Location: {local}\r\n")));
        assert!(reply.body.is_empty());
    }
}
#[test]
fn active_url_survives_eviction_but_a_stale_prefetch_is_resolved_again() {
    let server = Server::start(|_, range| bytes_source(FIRST, range, "audio/wav")).unwrap();
    let active = insert(&server, "active");
    let cold = insert(&server, "cold");
    assert_eq!(request(&server, "GET", target(&active), ACTIVE).status, 200);
    for id in 0..65 {
        insert(&server, &format!("mock{id}"));
    }
    assert!(!server.can_reuse(&cold));
    assert!(server.can_reuse(&active));
    assert!(server.can_reuse("http://127.0.0.1:8000/s/another-proxy"));
    assert_eq!(request(&server, "GET", target(&active), ACTIVE).body, FIRST);
}
#[test]
fn failed_disk_hit_requests_one_fresh_resolution_without_hiding_rate_limits() {
    let server = Server::start(|origin, _| Err(origin.parse::<u16>().unwrap())).unwrap();
    for (status, expected) in [
        (502, 410),
        (503, 410),
        (504, 410),
        (403, 410),
        (429, 429),
        (416, 416),
    ] {
        let local = insert(&server, &status.to_string());
        assert_eq!(
            request(&server, "GET", target(&local), ACTIVE).status,
            expected
        );
    }
}

#[test]
fn stalled_loopback_reader_receives_exact_bytes_and_cancels_on_park() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    const TOTAL: usize = 3 * 512 * 1024;
    fn fetch(_: &str, range: Range) -> Result<Source, u16> {
        let start = range.start as usize;
        let end = range.end.map_or(TOTAL, |e| (e as usize).min(TOTAL));
        let mut bytes = Vec::with_capacity(end - start);
        for i in start..end {
            bytes.push(((i * 31) ^ (i >> 8)) as u8);
        }
        Ok(Source {
            extent: Extent {
                start: start as u64,
                end: end as u64,
                total: TOTAL as u64,
            },
            mime: "audio/mp4".into(),
            validator: Some("\"backpressure-v1\"".into()),
            body: Box::new(std::io::Cursor::new(bytes)),
        })
    }

    let server = Server::start(fetch).unwrap();
    let local = insert(&server, "large");
    let path = target(&local);
    let mut sock = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        sock,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{ACTIVE}\r\n",
        server.port
    )
    .unwrap();

    // Читаем заголовки и первую часть, затем делаем паузу 300 мс (backpressure) и сверяем все байты.
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let body_start = loop {
        let n = sock.read(&mut chunk).unwrap();
        assert!(n > 0);
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    std::thread::sleep(Duration::from_millis(300));
    let mut body = raw.split_off(body_start);
    while body.len() < TOTAL {
        let n = sock.read(&mut chunk).unwrap();
        assert!(n > 0, "unexpected EOF at {}", body.len());
        body.extend_from_slice(&chunk[..n]);
    }
    assert_eq!(body.len(), TOTAL);
    for (i, &byte) in body.iter().enumerate() {
        assert_eq!(byte, ((i * 31) ^ (i >> 8)) as u8, "mismatch at byte {i}");
    }

    // Проверяем быструю отмену при park() на зависшем чтении.
    let mut stalled = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    stalled.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    write!(
        stalled,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{ACTIVE}\r\n",
        server.port
    )
    .unwrap();
    let mut one = [0u8; 64];
    let _ = stalled.read(&mut one).unwrap();
    let parked_at = Instant::now();
    {
        let mut entries = server.entries.lock().unwrap();
        if let Some(cur) = &entries.current {
            cur.buffer.park();
        }
        entries.current = None;
    }
    let mut closed = false;
    while parked_at.elapsed() < Duration::from_secs(2) {
        match stalled.read(&mut chunk) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                closed = true;
                break;
            }
            Err(_) => break,
        }
    }
    assert!(closed, "stalled socket did not close after park");
    assert!(parked_at.elapsed() < Duration::from_secs(1), "slow park close: {:?}", parked_at.elapsed());
}
