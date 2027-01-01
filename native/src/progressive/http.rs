use super::ranges::{parse_range, Range};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const HEADER_LIMIT: usize = 8 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HANDLERS: usize = 12;

pub(super) struct Request {
    pub key: String,
    pub segment: Option<(u64, usize, String)>,
    pub range: Range,
    pub partial: bool,
    pub preload: bool,
    pub revision: Option<u64>,
    pub prime: bool,
    pub post: bool,
}

pub(super) fn listen(
    handle: impl Fn(Request, &mut TcpStream) -> io::Result<()> + Send + Sync + 'static,
) -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let host = address.to_string();
    let handle = Arc::new(handle);
    let active = Arc::new(AtomicUsize::new(0));
    thread::Builder::new()
        .name("progressive-http".into())
        .spawn(move || {
            for connection in listener.incoming() {
                let Ok(mut stream) = connection else {
                    continue;
                };
                if active
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                        (count < MAX_HANDLERS).then_some(count + 1)
                    })
                    .is_err()
                {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
                    let _ = error(&mut stream, 503);
                    continue;
                }
                let slot = HandlerSlot(Arc::clone(&active));
                let handle = Arc::clone(&handle);
                let host = host.clone();
                let _ = thread::Builder::new()
                    .name("progressive-request".into())
                    .spawn(move || {
                        let _slot = slot;
                        let _ = stream.set_nodelay(true);
                        if stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err() {
                            return;
                        }
                        match read_request(&mut stream, &host) {
                            Ok(request) => {
                                let _ = handle(request, &mut stream);
                            }
                            Err(code) => {
                                let _ = error(&mut stream, code);
                            }
                        }
                    });
            }
        })?;
    Ok(address.port())
}

struct HandlerSlot(Arc<AtomicUsize>);

impl Drop for HandlerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn read_request(stream: &mut TcpStream, host: &str) -> Result<Request, u16> {
    let deadline = Instant::now() + HEADER_TIMEOUT;
    let mut buffer = [0; HEADER_LIMIT];
    let mut used = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(408);
        }
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|_| 400u16)?;
        let count = match stream.read(&mut buffer[used..]) {
            Ok(0) => return Err(400),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(408);
            }
            Err(_) => return Err(400),
        };
        let search_from = used.saturating_sub(3);
        used += count;
        if let Some(end) = buffer[search_from..used]
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
        {
            let end = search_from + end;
            if end + 4 != used {
                return Err(400);
            }
            return parse_request(&buffer[..end], host);
        }
        if used == HEADER_LIMIT {
            return Err(431);
        }
    }
}

fn parse_request(bytes: &[u8], expected_host: &str) -> Result<Request, u16> {
    let text = std::str::from_utf8(bytes).map_err(|_| 400u16)?;
    let mut lines = text.split("\r\n");
    let mut words = lines.next().ok_or(400u16)?.split(' ');
    let method = words.next().ok_or(400u16)?;
    let target = words.next().ok_or(400u16)?;
    let version = words.next().ok_or(400u16)?;
    if words.next().is_some() || !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return Err(400);
    }
    let post = match method {
        "GET" => false,
        "POST" => true,
        _ => return Err(405),
    };
    let path = target.strip_prefix("/s/").ok_or(404u16)?;
    let (key, segment) = resource(path)?;
    if post && segment.is_some() {
        return Err(405);
    }

    let mut host = None;
    let mut range = None;
    let mut content_length = None;
    let mut preload = None;
    let mut revision = None;
    let mut prime = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(400u16)?;
        if name.is_empty()
            || !name.bytes().all(header_token)
            || !value
                .bytes()
                .all(|byte| byte == b'\t' || (b' '..=b'~').contains(&byte))
        {
            return Err(400);
        }
        let value = value.trim_matches([' ', '\t']);
        let slot = match name.to_ascii_lowercase().as_str() {
            "host" => &mut host,
            "range" => &mut range,
            "content-length" => &mut content_length,
            "x-goymusic-preload" => &mut preload,
            "x-goymusic-revision" => &mut revision,
            "x-goymusic-prime" => &mut prime,
            "transfer-encoding" | "expect" => return Err(400),
            _ => continue,
        };
        if slot.replace(value).is_some() {
            return Err(400);
        }
    }
    if host.map_or(version == "HTTP/1.1", |host| host != expected_host)
        || content_length.is_some_and(|length| length != "0")
    {
        return Err(400);
    }
    let partial = range.is_some();
    let range = parse_range(range).ok_or(416u16)?;
    let revision = revision.map(parse_revision).transpose()?;
    Ok(Request {
        key,
        segment,
        range,
        partial,
        preload: parse_flag(preload)?,
        revision,
        prime: parse_flag(prime)?,
        post,
    })
}

fn resource(path: &str) -> Result<(String, Option<(u64, usize, String)>), u16> {
    let (id, asset) = path.split_once('/').unwrap_or((path, ""));
    if id.len() != 48 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(404);
    }
    match asset {
        "" if id == path => Ok((id.into(), None)),
        "track.sc.audio" | "track.sc.m3u8" | "track.yt.m3u8" => Ok((path.into(), None)),
        _ => {
            let (yt, raw_asset) = match asset.strip_prefix("yt-") {
                Some(rest) => (true, rest),
                None => (false, asset),
            };
            let (tag, tail) = raw_asset.split_once('.').ok_or(404u16)?;
            let (index, ext) = tail.split_once('.').ok_or(404u16)?;
            if tag.len() != 16
                || !tag.bytes().all(|b| b.is_ascii_hexdigit())
                || index.len() > 4
                || !index.bytes().all(|b| b.is_ascii_digit())
                || !matches!(ext, "mp4" | "m4s" | "m4a" | "aac" | "ts" | "mp3" | "ogg")
            {
                return Err(404);
            }
            let tag = u64::from_str_radix(tag, 16).map_err(|_| 404u16)?;
            let index = index.parse::<usize>().map_err(|_| 404u16)?;
            let owner = if yt {
                format!("{id}/track.yt.m3u8")
            } else {
                format!("{id}/track.sc.m3u8")
            };
            Ok((owner, Some((tag, index, ext.to_owned()))))
        }
    }
}

fn header_token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&byte)
}

fn parse_revision(value: &str) -> Result<u64, u16> {
    if value.is_empty() || value.len() > 20 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(400);
    }
    value.parse().map_err(|_| 400)
}

fn parse_flag(value: Option<&str>) -> Result<bool, u16> {
    match value {
        None | Some("0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err(400),
    }
}

pub(super) fn error(stream: &mut TcpStream, code: u16) -> io::Result<()> {
    let reason = match code {
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Content Too Large",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let allow = if code == 405 {
        "Allow: GET, POST\r\n"
    } else {
        ""
    };
    write!(
        stream,
        "HTTP/1.1 {code} {reason}\r\n{allow}Content-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

pub(super) fn head(
    stream: &mut TcpStream,
    mime: &str,
    start: u64,
    end: u64,
    total: u64,
    partial: bool,
) -> io::Result<()> {
    if start >= end || end > total || (!partial && (start != 0 || end != total)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid response range",
        ));
    }
    let mime = safe_mime(mime);
    let status = if partial {
        "206 Partial Content"
    } else {
        "200 OK"
    };
    let length = end - start;
    let content_range = if partial {
        format!("Content-Range: bytes {start}-{}/{total}\r\n", end - 1)
    } else {
        String::new()
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {length}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n{content_range}\r\n"
    );
    stream.write_all(head.as_bytes())
}

fn safe_mime(mime: &str) -> &str {
    const DEFAULT: &str = "application/octet-stream";
    if mime.len() > 256 || !mime.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
        return DEFAULT;
    }
    let media = mime.split(';').next().unwrap_or_default().trim();
    let Some((kind, subtype)) = media.split_once('/') else {
        return DEFAULT;
    };
    if subtype.is_empty() || !subtype.bytes().all(header_token) {
        return DEFAULT;
    }
    if kind.eq_ignore_ascii_case("audio")
        || kind.eq_ignore_ascii_case("video")
        || media.eq_ignore_ascii_case(DEFAULT)
        || media.eq_ignore_ascii_case("binary/octet-stream")
    {
        return mime;
    }
    DEFAULT
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";
    const HOST: &str = "127.0.0.1:12345";

    fn parse(method: &str, headers: &str) -> Result<Request, u16> {
        let text = format!("{method} /s/{KEY} HTTP/1.1\r\nHost: {HOST}{headers}");
        parse_request(text.as_bytes(), HOST)
    }

    #[test]
    fn parses_ffmpeg_range_and_preload() {
        let request = parse("GET", "\r\nrAnGe: bytes=0-\r\nX-GoyMusic-Preload: 1")
            .ok()
            .unwrap();
        assert_eq!(request.key, KEY);
        assert!(request.partial);
        assert!(request.preload);
        assert!(!request.prime);
        assert!(!request.post);
        assert_eq!(request.revision, None);
        assert!(!parse("GET", "").ok().unwrap().partial);
    }

    #[test]
    fn parses_decoder_activation_and_prime_post() {
        let request = parse(
            "POST",
            "\r\nContent-Length: 0\r\nX-GoyMusic-Revision: 42\r\nX-GoyMusic-Prime: 1",
        )
        .ok()
        .unwrap();
        assert!(request.post);
        assert!(request.prime);
        assert!(!request.preload);
        assert_eq!(request.revision, Some(42));
    }

    #[test]
    fn rejects_bodies_and_ambiguous_headers() {
        for header in [
            "Content-Length: 1",
            "Content-Length: 0\r\nContent-Length: 0",
            "Transfer-Encoding: chunked",
            "Expect: 100-continue",
            "Range: bytes=0-\r\nrange: bytes=2-",
            "Host: evil.test",
            "X-GoyMusic-Revision: 18446744073709551616",
            "X-GoyMusic-Preload: yes",
            "Host : malformed",
        ] {
            assert_eq!(
                parse("POST", &format!("\r\n{header}")).err(),
                Some(400),
                "{header}"
            );
        }
        assert_eq!(parse("GET", "\r\nRange: bytes=0-99,120-").err(), Some(416));
        assert_eq!(parse("PUT", "").err(), Some(405));
    }

    #[test]
    fn validates_request_target_and_authority() {
        for target in ["/s/", "/s/not-a-key", "/s/x/y"] {
            let text = format!("GET {target} HTTP/1.1\r\nHost: {HOST}");
            assert_eq!(parse_request(text.as_bytes(), HOST).err(), Some(404));
        }
        let prefix = format!("GET /s/{KEY} HTTP/1.1");
        assert_eq!(parse_request(prefix.as_bytes(), HOST).err(), Some(400));
        let other_host = format!("{prefix}\r\nHost: example.invalid:12345");
        assert_eq!(parse_request(other_host.as_bytes(), HOST).err(), Some(400));
    }

    #[test]
    fn blocks_mime_header_injection() {
        assert_eq!(
            safe_mime("audio/mp4; codecs=mp4a"),
            "audio/mp4; codecs=mp4a"
        );
        assert_eq!(
            safe_mime("audio/mp4\r\nOther: value"),
            "application/octet-stream"
        );
        assert_eq!(safe_mime("text/html"), "application/octet-stream");
    }
}

#[test]
fn soundcloud_routes_are_scoped_to_their_owner() {
    let key = "a".repeat(48);
    let (owner, segment) = resource(&format!("{key}/abcdef0000000000.1.ts")).unwrap();
    assert_eq!(owner, format!("{key}/track.sc.m3u8"));
    assert_eq!(segment, Some((0xabcdef0000000000, 1, "ts".into())));
    let (yt_owner, yt_segment) = resource(&format!("{key}/yt-abcdef0000000000.2.m4s")).unwrap();
    assert_eq!(yt_owner, format!("{key}/track.yt.m3u8"));
    assert_eq!(yt_segment, Some((0xabcdef0000000000, 2, "m4s".into())));
    assert_eq!(resource(&format!("{key}/track.yt.m3u8")).unwrap(), (format!("{key}/track.yt.m3u8"), None));
    for extra in [
        "",
        "file.ts",
        "../track.sc.m3u8",
        "track.sc.audio?bad",
        "abcdef0000000000.42.bat",
        "abcdef0000000000.0.ts/extra",
    ] {
        assert!(resource(&format!("{key}/{extra}")).is_err());
    }
}
