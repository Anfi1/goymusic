//! Локальный транспорт аудио и плейлистов HLS. FFmpeg видит только временный
//! адрес в памяти. Ссылки провайдера не передаются в аргументах процессов.
mod buffer;
mod disk;
mod hls;
mod http;
mod manifest;
mod ranges;
mod upstream;

use crate::audio::ProxyAction;
use buffer::Buffer;
pub(crate) use buffer::MAX_TRACK;
use http::Request;
use ranges::Range;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, OnceLock};
type Fetch = fn(&str, Range) -> Result<upstream::Source, u16>;

static SERVER: OnceLock<Option<Server>> = OnceLock::new();
struct Server {
    #[cfg(test)]
    port: u16,
    prefix: String,
    fetch: Fetch,
    entries: Arc<Mutex<Entries>>,
}

#[derive(PartialEq)]
struct Alternate {
    url: String,
    expires: u64,
    generation: u64,
}

struct Slot {
    key: String,
    origin: String,
    fallback: String,
    alternate: Option<Arc<Alternate>>,
}

#[derive(Clone)]
enum Media {
    Single(Arc<Buffer>),
    Hls(Arc<hls::Hls>),
}

impl Media {
    fn prime(&self) {
        match self {
            Self::Single(b) => b.prime(),
            Self::Hls(hls) => {
                let _ = hls.playlist(true);
            }
        }
    }

    fn park(&self) {
        match self {
            Self::Single(b) => b.park(),
            Self::Hls(b) => b.park(),
        }
    }
    fn activate(&self) {
        match self {
            Self::Single(b) => b.activate(),
            Self::Hls(b) => b.activate(),
        }
    }
    fn standby(&self) {
        match self {
            Self::Single(b) => b.standby(),
            Self::Hls(b) => b.standby(),
        }
    }
}

#[derive(Clone)]
struct Active {
    slot: Arc<Slot>,
    buffer: Media,
}

#[derive(Default)]
struct Entries {
    slots: VecDeque<Arc<Slot>>,
    current: Option<Active>,
    previous: Option<Active>,
    standby: Option<Active>,
    revision: u64,
    standby_revision: u64,
}

pub(crate) fn register(origin: String, fallback: &str) -> Option<String> {
    if !upstream::allowed(&origin)
        || !crate::audio::is_loopback_proxy_url(fallback)
        || fallback.bytes().any(|b| !b.is_ascii_graphic())
    {
        return None;
    }
    register_inner(origin, fallback)
}

pub(crate) fn supports(origin: &str) -> bool {
    origin.len() <= 16_384 && upstream::allowed(origin)
}

pub(crate) fn register_cached(
    origin: String,
    alternate: Option<(&str, u64)>,
    generation: u64,
) -> Option<String> {
    if !supports(&origin) {
        return None;
    }
    let alternate = alternate
        .filter(|(url, _)| *url != origin && supports(url))
        .map(|(url, expires)| {
            Arc::new(Alternate {
                url: url.to_owned(),
                expires,
                generation,
            })
        });
    server()?.insert_kind(origin, String::new(), "", alternate)
}

pub(crate) fn yandex_url(url: &str) -> bool {
    url.len() <= 16_384 && upstream::allowed_yandex(url)
}

pub(crate) fn register_yandex(origin: String) -> Option<String> {
    if !yandex_url(&origin) {
        return None;
    }
    register_inner(origin, "")
}

pub(crate) fn soundcloud_url(url: &str) -> bool {
    upstream::allowed_sc(url)
}

pub(crate) fn youtube_hls_url(url: &str) -> bool {
    upstream::allowed_yt_hls(url)
}

pub(crate) fn register_youtube_hls(origin: String) -> Option<String> {
    if !youtube_hls_url(&origin) {
        return None;
    }
    server()?.insert_kind(origin, String::new(), "/track.yt.m3u8", None)
}

pub(crate) fn register_soundcloud(origin: String, is_hls: bool) -> Option<String> {
    if !soundcloud_url(&origin) {
        return None;
    }
    let suffix = if is_hls {
        "/track.sc.m3u8"
    } else {
        "/track.sc.audio"
    };
    server()?.insert_kind(origin, String::new(), suffix, None)
}

fn server() -> Option<&'static Server> {
    SERVER
        .get_or_init(|| Server::start(upstream::fetch).ok())
        .as_ref()
}

fn register_inner(origin: String, fallback: &str) -> Option<String> {
    server()?.insert(origin, fallback.into())
}

pub(crate) fn owns(source: &str) -> bool {
    SERVER
        .get()
        .and_then(Option::as_ref)
        .is_some_and(|s| source.starts_with(&s.prefix))
}

pub(crate) fn control(source: &str, revision: u64, action: ProxyAction) -> bool {
    SERVER
        .get()
        .and_then(Option::as_ref)
        .is_some_and(|s| s.control(source, revision, action))
}

pub(crate) fn fully_cached(source: &str) -> Option<bool> {
    SERVER
        .get()
        .and_then(Option::as_ref)
        .map_or(Some(false), |s| s.fully_cached(source))
}

pub(crate) fn can_reuse(source: &str) -> bool {
    SERVER
        .get()
        .and_then(Option::as_ref)
        .is_none_or(|s| s.can_reuse(source))
}

pub(crate) fn clear() {
    if let Some(Some(server)) = SERVER.get() {
        let mut entries = server.entries.lock().unwrap();
        entries.slots.clear();
        if let Some(track) = entries.previous.take() {
            track.buffer.park();
        }
        if let Some(track) = entries.standby.take() {
            track.buffer.park();
        }
        // Текущий декодер при перемотке снова открывает тот же адрес.
    }
}

impl Server {
    fn start(fetch: Fetch) -> io::Result<Self> {
        let entries = Arc::new(Mutex::new(Entries::default()));
        let copy = Arc::clone(&entries);
        let port = http::listen(move |req, socket| {
            let selected = copy.lock().unwrap().select(&req, fetch);
            match selected {
                Ok(track) => serve(&track, req, socket),
                Err(code) => http::error(socket, code),
            }
        })?;
        Ok(Self {
            #[cfg(test)]
            port,
            prefix: format!("http://127.0.0.1:{port}/s/"),
            entries,
            fetch,
        })
    }

    fn fully_cached(&self, source: &str) -> Option<bool> {
        let Some(key) = source.strip_prefix(&self.prefix) else {
            return Some(false);
        };
        let entries = self.entries.try_lock().ok()?;
        let Some(track) = entries.current.as_ref().filter(|t| t.slot.key == key) else {
            return Some(false);
        };
        match &track.buffer {
            Media::Single(buffer) => buffer.fully_cached(),
            Media::Hls(_) => Some(false),
        }
    }

    // Для своего адреса выполняем команды прямо здесь. FFmpeg остается единственным
    // клиентом HTTP, а управление и запросы данных используют одну проверку ревизии.
    fn control(&self, source: &str, revision: u64, action: ProxyAction) -> bool {
        let Some(key) = source.strip_prefix(&self.prefix) else {
            return false;
        };
        let req = Request {
            key: key.to_owned(),
            segment: None,
            range: Range {
                start: 0,
                end: None,
            },
            partial: false,
            preload: matches!(action, ProxyAction::Standby),
            revision: Some(revision),
            prime: !matches!(action, ProxyAction::Activate),
            post: true,
        };
        let selected = self.entries.lock().unwrap().select(&req, self.fetch);
        if let Ok(track) = selected {
            if req.prime {
                track.buffer.prime();
            }
        }
        true
    }

    fn can_reuse(&self, source: &str) -> bool {
        let Some(key) = source.strip_prefix(&self.prefix) else {
            return true;
        };
        // При проверке в UI не ждем, пока другой поток откроет файл или переключит буфер.
        match self.entries.try_lock() {
            Ok(entries) => entries.slot(key).is_some(),
            Err(std::sync::TryLockError::WouldBlock) => true,
            Err(_) => false,
        }
    }

    fn insert(&self, origin: String, fallback: String) -> Option<String> {
        self.insert_kind(origin, fallback, "", None)
    }

    fn insert_kind(
        &self,
        origin: String,
        fallback: String,
        suffix: &str,
        alternate: Option<Arc<Alternate>>,
    ) -> Option<String> {
        let mut entries = self.entries.lock().unwrap();
        if let Some(index) = entries
            .slots
            .iter()
            .position(|s| s.origin == origin && s.key.ends_with(suffix) && s.alternate == alternate)
        {
            let old = entries.slots.remove(index)?;
            // Python при повторном разрешении может выдать другой резервный адрес.
            if fallback.is_empty() || old.fallback == fallback {
                let url = format!("{}{}", self.prefix, old.key);
                entries.slots.push_back(old);
                return Some(url);
            }
            let slot = Arc::new(Slot {
                key: old.key.clone(),
                origin,
                fallback,
                alternate,
            });
            let Entries {
                current,
                standby,
                previous,
                ..
            } = &mut *entries;
            for active in [current, standby, previous].into_iter().flatten() {
                if active.slot.key == slot.key {
                    active.slot = slot.clone();
                }
            }
            let url = format!("{}{}", self.prefix, slot.key);
            entries.slots.push_back(slot);
            return Some(url);
        }
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).ok()?;
        let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let key = key + suffix;
        let addr = format!("{}{key}", self.prefix);
        if entries.slots.len() >= 64 {
            entries.slots.pop_front();
        }
        entries.slots.push_back(Arc::new(Slot {
            key,
            origin,
            fallback,
            alternate,
        }));
        Some(addr)
    }
}

impl Entries {
    fn slot(&self, key: &str) -> Option<&Arc<Slot>> {
        [&self.current, &self.previous, &self.standby]
            .into_iter()
            .flatten()
            .map(|t| &t.slot)
            .chain(&self.slots)
            .find(|s| s.key == key)
    }

    fn select(&mut self, req: &Request, fetch: Fetch) -> Result<Active, u16> {
        let matches = |t: &Active| t.slot.key == req.key;
        // Декодер может запросить старый сегмент после смены трека. Сам сегмент
        // не должен повторно активировать предыдущий трек или менять ревизию.
        if req.segment.is_some() {
            return self
                .current
                .as_ref()
                .filter(|t| matches(t))
                .or_else(|| self.standby.as_ref().filter(|t| matches(t)))
                .cloned()
                .ok_or(409);
        }
        let same = self.current.as_ref().is_some_and(matches);
        let slot = self.slot(&req.key).cloned().ok_or(404u16)?;
        let standby = self.standby.as_ref().is_some_and(matches);
        if !same && req.revision.is_some_and(|rev| rev < self.revision) && !(req.preload && standby)
        {
            return Err(409);
        }
        if !same && req.preload {
            let rev = req.revision.unwrap_or(0);
            if !standby && (rev == 0 || rev < self.standby_revision) {
                return Err(409);
            }
            self.standby_revision = self.standby_revision.max(rev);
        }
        if let Some(rev) = req.revision.filter(|_| !req.preload) {
            self.revision = self.revision.max(rev);
        }
        let selected = if same {
            self.current.as_ref().unwrap()
        } else if req.preload && self.standby.as_ref().is_some_and(matches) {
            self.standby.as_ref().unwrap()
        } else {
            let track = if self.standby.as_ref().is_some_and(matches) {
                self.standby.take().unwrap()
            } else if self.previous.as_ref().is_some_and(matches) {
                self.previous.take().unwrap()
            } else {
                let buffer = if slot.key.ends_with(".m3u8") {
                    Media::Hls(Arc::new(hls::Hls::new(slot.origin.clone(), fetch)))
                } else {
                    Media::Single(
                        Buffer::new(slot.origin.clone(), fetch, slot.alternate.clone()).map_err(
                            |_| {
                                if slot.fallback.is_empty() {
                                    410u16
                                } else {
                                    503u16
                                }
                            },
                        )?,
                    )
                };
                Active { slot, buffer }
            };
            if req.preload {
                if let Some(old) = self.standby.take() {
                    old.buffer.park();
                }
                track.buffer.standby();
                self.standby.insert(track)
            } else {
                track.buffer.activate();
                if let Some(prev) = self.current.take() {
                    prev.buffer.park();
                    self.previous = Some(prev);
                }
                self.current.insert(track)
            }
        };
        Ok(selected.clone())
    }
}

fn serve(track: &Active, req: Request, socket: &mut TcpStream) -> io::Result<()> {
    let buffer = &track.buffer;
    if req.post {
        socket.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
        if req.prime {
            buffer.prime();
        }
        return Ok(());
    }

    let buffer = match buffer {
        Media::Single(b) => b.clone(),
        Media::Hls(hls) => {
            if let Some((tag, index, ext)) = &req.segment {
                match hls.segment(*tag, *index, ext) {
                    Ok(buf) => buf,
                    Err(code) => return http::error(socket, code),
                }
            } else {
                let playlist = match hls.playlist(false) {
                    Ok(list) => list,
                    Err(code @ (429 | 409)) => return http::error(socket, code),
                    Err(_) => return http::error(socket, 410),
                };
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",playlist.body.len())?;
                return socket.write_all(playlist.body.as_bytes());
            }
        }
    };
    let mut pos = req.range.start;
    let mut data = [0u8; 16384];
    let mut limit = req.range.end.unwrap_or(u64::MAX);
    let mut headers = false;
    while pos < limit {
        let size = (limit - pos).min(data.len() as u64) as usize;
        let n = match buffer.read(pos, &mut data[..size]) {
            Ok(n) => n,
            Err(code) if headers => {
                crate::diag_log::warn(
                    "proxy",
                    &format!(
                        "serve closed mid-body code={code} pos={pos}/{limit} hls={}",
                        matches!(track.buffer, Media::Hls(_))
                    ),
                );
                break;
            }
            Err(code @ (429 | 416 | 409)) => return http::error(socket, code),
            Err(_) if !track.slot.fallback.is_empty() => {
                // Резервный путь проходит через прежний локальный прокси. Переход
                // допустим только до первого байта, иначе можно смешать два файла.
                return write!(socket,"HTTP/1.1 307 Temporary Redirect\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",track.slot.fallback);
            }
            // Локальный адрес с диска больше не пригоден. На 410 декодер
            // запрашивает новый адрес ровно один раз, до первого блока звука.
            Err(code) => {
                crate::diag_log::warn(
                    "proxy",
                    &format!(
                        "serve returning 410 upstream_code={code} pos={pos} hls={}",
                        matches!(track.buffer, Media::Hls(_))
                    ),
                );
                return http::error(socket, 410);
            }
        };
        if !headers {
            let (total, mime) = buffer.metadata();
            limit = limit.min(total);
            http::head(socket, &mime, pos, limit, total, req.partial)?;
            // На Windows SO_SNDTIMEO переводит сокет в неопределенное состояние при таймауте.
            // Переключаемся на non-blocking + WSAPoll, чтобы не дублировать и не портить поток.
            socket.set_write_timeout(None)?;
            socket.set_nonblocking(true)?;
            headers = true;
        }
        // На паузе FFmpeg может долго не читать сокет. Ждем готовности записи без SO_SNDTIMEO
        // и прерываем ожидание сразу при смене трека.
        if !write_cancellable(socket, &data[..n], &buffer)? {
            return Ok(());
        }
        pos += n as u64;
    }
    Ok(())
}

#[cfg(windows)]
fn wait_writable(socket: &TcpStream, timeout_ms: i32) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAPoll, POLLWRNORM, WSAPOLLFD};
    let mut pfd = WSAPOLLFD {
        fd: socket.as_raw_socket() as usize,
        events: POLLWRNORM as i16,
        revents: 0,
    };
    let ready = unsafe { WSAPoll(&mut pfd, 1, timeout_ms) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn wait_writable(_socket: &TcpStream, _timeout_ms: i32) -> io::Result<()> {
    std::thread::sleep(std::time::Duration::from_millis(5));
    Ok(())
}

fn write_cancellable(socket: &mut TcpStream, mut rest: &[u8], buffer: &Buffer) -> io::Result<bool> {
    while !rest.is_empty() {
        match socket.write(rest) {
            Ok(0) => return Ok(false),
            Ok(count) => rest = &rest[count..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if buffer.parked() {
                    return Ok(false);
                }
                wait_writable(socket, 250)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod benchmark;
