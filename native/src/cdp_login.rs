//! Вход в SoundCloud и YouTube Music через локальный Chromium и Chrome DevTools Protocol.
//! Не требует Python, Node.js, Electron или сторонних WebSocket-библиотек.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY};
use serde_json::{json, Value};

use crate::browser;
use crate::catalog::{CatalogCall, CANCELLED};
use crate::sc_auth::{Session, SignInIssue};

const CDP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
const VERIFY_TIMEOUT: Duration = Duration::from_secs(180);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const VERIFY_POLL_INTERVAL: Duration = Duration::from_secs(1);
const SC_REFRESH_GRACE: Duration = Duration::from_secs(3);
const SC_DATADOME_FILE: &str = "sc-datadome.dpapi";
const SC_DATADOME_ENTROPY: &[u8] = b"GoyMusic-SC-DataDome/1";
const DEFAULT_CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";
static SC_DATADOME: Mutex<Option<(String, String)>> = Mutex::new(None);
const MAX_WS_FRAME: usize = 8 * 1024 * 1024;
const MAX_HTTP_HEADERS: usize = 16 * 1024;
const YT_ORIGIN: &str = "https://music.youtube.com";
const SC_SIGNIN_URL: &str = "https://soundcloud.com/signin";
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Запускает отдельный экземпляр Chromium с изолированным профилем и завершает дерево процессов при Drop.
struct BrowserProcess {
    child: Child,
    #[cfg(windows)]
    _job: Option<std::os::windows::io::OwnedHandle>,
    _profile: tempfile::TempDir,
}

impl BrowserProcess {
    fn launch(
        executable: &Path,
        prefix: &str,
        url: &str,
        bounds: Option<[i32; 4]>,
        mute_audio: bool,
    ) -> io::Result<(Self, PathBuf)> {
        let profile = tempfile::Builder::new().prefix(prefix).tempdir()?;
        let data_dir = profile.path().to_path_buf();
        let mut cmd = Command::new(executable);
        cmd.arg(format!("--user-data-dir={}", data_dir.display()))
            .arg("--remote-debugging-port=0")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-blink-features=AutomationControlled")
            .arg("--new-window");
        if mute_audio {
            cmd.arg("--mute-audio");
        }
        if let Some([x, y, w, h]) = bounds {
            if w > 100 && h > 100 {
                cmd.arg(format!("--window-position={x},{y}"))
                    .arg(format!("--window-size={w},{h}"));
            }
        }
        cmd.arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn()?;
        #[cfg(windows)]
        let job = child_job(&child).ok();
        Ok((
            Self {
                child,
                #[cfg(windows)]
                _job: job,
                _profile: profile,
            },
            data_dir,
        ))
    }

    fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)) | Err(_))
    }
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
fn child_job(child: &Child) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

fn parse_active_port(content: &str) -> Option<(u16, String)> {
    let mut lines = content.lines().map(str::trim);
    let port: u16 = lines.next()?.parse().ok()?;
    if port == 0 {
        return None;
    }
    let path = lines.next()?;
    if !path.starts_with("/devtools/browser/")
        || path.len() > 256
        || path.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    Some((port, path.to_owned()))
}

fn wait_for_cdp_port(
    data_dir: &Path,
    process: &mut BrowserProcess,
    call: &CatalogCall,
) -> Result<(u16, String), String> {
    let file = data_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + CDP_CONNECT_TIMEOUT;
    loop {
        if call.is_cancelled() {
            return Err(CANCELLED.into());
        }
        if process.exited() {
            return Err("cancelled".into());
        }
        if let Ok(content) = std::fs::read_to_string(&file) {
            if let Some(target) = parse_active_port(&content) {
                return Ok(target);
            }
        }
        if Instant::now() >= deadline {
            return Err("browser_unavailable".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn websocket_accept(key: &str) -> String {
    let mut hash = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    hash.update(key.as_bytes());
    hash.update(WS_GUID.as_bytes());
    STANDARD.encode(hash.finish().as_ref())
}

struct WsClient {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
    next_id: u64,
}

impl WsClient {
    fn connect(port: u16, path: &str, timeout: Duration) -> io::Result<Self> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_millis(250)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;

        let mut key_bytes = [0u8; 16];
        getrandom::fill(&mut key_bytes).map_err(|_| io::Error::other("getrandom failed"))?;
        let key = STANDARD.encode(key_bytes);
        let expected_accept = websocket_accept(&key);

        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        let mut raw = Vec::new();
        let mut chunk = [0u8; 2048];
        let deadline = Instant::now() + timeout;
        let header_end = loop {
            if let Some(idx) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break idx + 4;
            }
            if raw.len() > MAX_HTTP_HEADERS {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "CDP headers too large"));
            }
            match stream.read(&mut chunk) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "CDP closed")),
                Ok(n) => raw.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "CDP handshake timeout"));
                    }
                }
                Err(e) => return Err(e),
            }
        };

        let headers_text = std::str::from_utf8(&raw[..header_end])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid CDP headers"))?;
        let mut lines = headers_text.split("\r\n");
        let status = lines.next().unwrap_or("");
        if !status.contains(" 101 ") && !status.ends_with(" 101") {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "CDP upgrade rejected"));
        }
        let mut accept_ok = false;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                if name.trim().eq_ignore_ascii_case("sec-websocket-accept")
                    && val.trim() == expected_accept
                {
                    accept_ok = true;
                }
            }
        }
        if !accept_ok {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid Sec-WebSocket-Accept"));
        }

        let buf = raw.split_off(header_end);
        Ok(Self {
            stream,
            buf,
            pos: 0,
            next_id: 1,
        })
    }

    fn read_exact_cancellable(
        &mut self,
        out: &mut [u8],
        deadline: Instant,
        cancelled: &mut dyn FnMut() -> bool,
    ) -> Result<(), String> {
        let mut filled = 0;
        while filled < out.len() {
            if self.pos < self.buf.len() {
                let avail = (self.buf.len() - self.pos).min(out.len() - filled);
                out[filled..filled + avail].copy_from_slice(&self.buf[self.pos..self.pos + avail]);
                self.pos += avail;
                filled += avail;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                continue;
            }
            if cancelled() {
                return Err("cancelled".into());
            }
            if Instant::now() >= deadline {
                return Err("timeout".into());
            }
            let mut tmp = [0u8; 4096];
            match self.stream.read(&mut tmp) {
                Ok(0) => return Err("cancelled".into()),
                Ok(n) => {
                    self.buf.extend_from_slice(&tmp[..n]);
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    continue;
                }
                Err(_) => return Err("cancelled".into()),
            }
        }
        Ok(())
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut mask = [0u8; 4];
        getrandom::fill(&mut mask).map_err(|_| "browser_unavailable".to_owned())?;
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0f));
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream
            .write_all(&frame)
            .and_then(|()| self.stream.flush())
            .map_err(|_| "cancelled".into())
    }

    fn recv_text(&mut self, deadline: Instant, cancelled: &mut dyn FnMut() -> bool) -> Result<String, String> {
        let mut message = Vec::new();
        let mut in_text = false;
        loop {
            let mut hdr = [0u8; 2];
            self.read_exact_cancellable(&mut hdr, deadline, cancelled)?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let mut len = (hdr[1] & 0x7f) as usize;
            if len == 126 {
                let mut ext = [0u8; 2];
                self.read_exact_cancellable(&mut ext, deadline, cancelled)?;
                len = u16::from_be_bytes(ext) as usize;
            } else if len == 127 {
                let mut ext = [0u8; 8];
                self.read_exact_cancellable(&mut ext, deadline, cancelled)?;
                let raw_len = u64::from_be_bytes(ext);
                if raw_len > MAX_WS_FRAME as u64 {
                    return Err("browser_unavailable".into());
                }
                len = raw_len as usize;
            }
            if message.len().saturating_add(len) > MAX_WS_FRAME {
                return Err("browser_unavailable".into());
            }
            let mask = if masked {
                let mut m = [0u8; 4];
                self.read_exact_cancellable(&mut m, deadline, cancelled)?;
                Some(m)
            } else {
                None
            };
            let mut payload = vec![0u8; len];
            if len > 0 {
                self.read_exact_cancellable(&mut payload, deadline, cancelled)?;
            }
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }
            match opcode {
                0x8 => return Err("cancelled".into()),
                0x9 => {
                    let _ = self.send_frame(0xA, &payload);
                }
                0xA => {}
                0x1 => {
                    message = payload;
                    if fin {
                        return String::from_utf8(message).map_err(|_| "browser_unavailable".into());
                    }
                    in_text = true;
                }
                0x0 if in_text => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(message).map_err(|_| "browser_unavailable".into());
                    }
                }
                _ => {}
            }
        }
    }

    fn call(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
        cancelled: &mut dyn FnMut() -> bool,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let payload = serde_json::to_vec(&json!({ "id": id, "method": method, "params": params }))
            .map_err(|_| "browser_unavailable".to_owned())?;
        self.send_frame(0x1, &payload)?;
        loop {
            let text = self.recv_text(deadline, cancelled)?;
            let value: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if value.get("error").is_some() {
                return Err("browser_unavailable".into());
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

fn cookie_domain_matches(domain: &str, root: &str) -> bool {
    let d = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    d == root || d.ends_with(&format!(".{root}"))
}

fn extract_sc_cookies(cookies: &[Value]) -> (Option<String>, Option<String>) {
    let mut access = None;
    let mut refresh = None;
    for cookie in cookies {
        let Some(domain) = cookie["domain"].as_str() else {
            continue;
        };
        if !cookie_domain_matches(domain, "soundcloud.com") {
            continue;
        }
        let Some(name) = cookie["name"].as_str() else {
            continue;
        };
        let Some(val) = cookie["value"].as_str().map(str::trim) else {
            continue;
        };
        if !crate::sc_refresh::valid_cookie_value(val) {
            continue;
        }
        match name {
            "oauth_token" if access.is_none() => access = Some(val.to_owned()),
            "oauth_refresh_token" | "refresh_token" | "sc_refresh_token" if refresh.is_none() => {
                refresh = Some(val.to_owned())
            }
            _ => {}
        }
    }
    (access, refresh)
}

fn poll_soundcloud_cookies(
    ws: &mut WsClient,
    deadline: Instant,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<(String, Option<String>), String> {
    let mut first_access_at: Option<Instant> = None;
    loop {
        if cancelled() {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("timeout".into());
        }
        let call_deadline = deadline.min(Instant::now() + Duration::from_secs(5));
        let result = ws.call("Storage.getCookies", json!({}), call_deadline, cancelled)?;
        let empty = Vec::new();
        let cookies = result["cookies"].as_array().unwrap_or(&empty);
        let (access, refresh) = extract_sc_cookies(cookies);
        if let Some(tok) = access {
            let started = *first_access_at.get_or_insert_with(Instant::now);
            if refresh.is_some() || started.elapsed() >= SC_REFRESH_GRACE {
                return Ok((tok, refresh));
            }
        } else {
            first_access_at = None;
        }
        sleep_cancellable(POLL_INTERVAL, deadline, cancelled)?;
    }
}

fn build_youtube_profile(cookies: &[Value], raw_ua: &str) -> Option<Vec<u8>> {
    use std::collections::BTreeMap;
    let mut selected: BTreeMap<String, (u8, String)> = BTreeMap::new();
    for cookie in cookies {
        let Some(domain) = cookie["domain"].as_str() else {
            continue;
        };
        if !cookie_domain_matches(domain, "youtube.com") {
            continue;
        }
        let Some(name) = cookie["name"].as_str().map(str::trim) else {
            continue;
        };
        let Some(value) = cookie["value"].as_str().map(str::trim) else {
            continue;
        };
        if name.is_empty()
            || name.chars().any(|c| c.is_control() || c.is_whitespace() || c == '=' || c == ';')
            || value.chars().any(|c| c.is_control() || c == ';')
        {
            continue;
        }
        let norm_domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        let rank = if norm_domain == "music.youtube.com" {
            3
        } else if norm_domain == "youtube.com" {
            2
        } else {
            1
        };
        let replace = selected
            .get(name)
            .is_none_or(|(prev_rank, _)| rank >= *prev_rank);
        if replace {
            selected.insert(name.to_owned(), (rank, value.to_owned()));
        }
    }

    let has_papisid = selected
        .get("__Secure-3PAPISID")
        .is_some_and(|(_, v)| !v.is_empty());
    let has_session = ["SAPISID", "SID", "__Secure-3PSID", "HSID", "__Secure-1PSID"]
        .iter()
        .any(|k| selected.get(*k).is_some_and(|(_, v)| !v.is_empty()));
    if !has_papisid || !has_session {
        return None;
    }

    let cookie_header = selected
        .iter()
        .map(|(k, (_, v))| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    let ua = raw_ua.replace("HeadlessChrome/", "Chrome/");
    let ua = if ua.trim().is_empty() {
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36"
            .to_owned()
    } else {
        ua.trim().to_owned()
    };
    let mut profile = serde_json::Map::new();
    profile.insert("Cookie".into(), Value::String(cookie_header));
    profile.insert("User-Agent".into(), Value::String(ua));
    profile.insert("X-Goog-AuthUser".into(), Value::String("0".into()));
    profile.insert("x-origin".into(), Value::String(YT_ORIGIN.into()));
    profile.insert("Origin".into(), Value::String(YT_ORIGIN.into()));
    let bytes = serde_json::to_vec_pretty(&Value::Object(profile)).ok()?;
    crate::catalog::yt_profile_valid(&bytes).then_some(bytes)
}

fn poll_youtube_profile(
    ws: &mut WsClient,
    deadline: Instant,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<Vec<u8>, String> {
    let mut user_agent = String::new();
    if let Ok(ver) = ws.call(
        "Browser.getVersion",
        json!({}),
        deadline.min(Instant::now() + Duration::from_secs(5)),
        cancelled,
    ) {
        if let Some(ua) = ver["userAgent"].as_str() {
            user_agent = ua.to_owned();
        }
    }
    loop {
        if cancelled() {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("timeout".into());
        }
        let call_deadline = deadline.min(Instant::now() + Duration::from_secs(5));
        let result = ws.call("Storage.getCookies", json!({}), call_deadline, cancelled)?;
        let empty = Vec::new();
        let cookies = result["cookies"].as_array().unwrap_or(&empty);
        if let Some(bytes) = build_youtube_profile(cookies, &user_agent) {
            return Ok(bytes);
        }
        sleep_cancellable(POLL_INTERVAL, deadline, cancelled)?;
    }
}

fn sleep_cancellable(
    duration: Duration,
    deadline: Instant,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    let until = deadline.min(Instant::now() + duration);
    while Instant::now() < until {
        if cancelled() {
            return Err("cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

fn resolve_chromium(preferred: Option<PathBuf>) -> Result<PathBuf, &'static str> {
    let is_default = preferred.is_none();
    match browser::route(preferred) {
        browser::Route::Integrated(Some(path)) => Ok(path),
        browser::Route::External(_) if is_default => {
            for candidate in browser::installed() {
                if let browser::Route::Integrated(Some(path)) =
                    browser::route(Some(candidate.path))
                {
                    return Ok(path);
                }
            }
            Err("browser_unavailable")
        }
        browser::Route::External(_) | browser::Route::Integrated(None) | browser::Route::Unavailable => {
            Err("browser_unavailable")
        }
    }
}

fn write_atomic(dir: &Path, filename: &str, bytes: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot prepare profile directory: {e}"))?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)
        .map_err(|e| format!("Cannot create temporary profile file: {e}"))?;
    temp.write_all(bytes)
        .and_then(|()| temp.flush())
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|e| format!("Cannot write profile file: {e}"))?;
    let dest = dir.join(filename);
    temp.persist(&dest)
        .map_err(|e| format!("Cannot save {}: {}", dest.display(), e.error))?;
    Ok(())
}

fn valid_datadome(value: &str) -> bool {
    !value.is_empty() && value.len() <= 2048 && !value.chars().any(|c| c.is_control() || c == ';')
}

fn valid_user_agent(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn normalize_ua(raw: &str) -> String {
    let cleaned = raw.replace("HeadlessChrome/", "Chrome/");
    let trimmed = cleaned.trim();
    if valid_user_agent(trimmed) {
        trimmed.to_owned()
    } else {
        DEFAULT_CHROME_UA.to_owned()
    }
}

fn extract_datadome_cookie(cookies: &[Value]) -> Option<String> {
    for cookie in cookies {
        let Some(domain) = cookie["domain"].as_str() else {
            continue;
        };
        if !cookie_domain_matches(domain, "soundcloud.com") {
            continue;
        }
        if cookie["name"].as_str() == Some("datadome") {
            if let Some(val) = cookie["value"].as_str().map(str::trim) {
                if valid_datadome(val) {
                    return Some(val.to_owned());
                }
            }
        }
    }
    None
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ScWebSession {
    datadome: String,
    user_agent: String,
}

pub(crate) fn load_sc_datadome() -> Option<(String, String)> {
    {
        let guard = SC_DATADOME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref() {
            return Some(cached.clone());
        }
    }
    #[cfg(windows)]
    {
        let dir = crate::catalog::resolve_user_data_dir().ok()?;
        let path = dir.join(SC_DATADOME_FILE);
        let encrypted = std::fs::read(&path).ok()?;
        if encrypted.is_empty() || encrypted.len() > 16 * 1024 {
            return None;
        }
        let plain = crate::protected_data::apply(&encrypted, Some(SC_DATADOME_ENTROPY), false)?;
        let stored: ScWebSession = serde_json::from_slice(&plain).ok()?;
        if !valid_datadome(&stored.datadome) || !valid_user_agent(&stored.user_agent) {
            return None;
        }
        let pair = (stored.datadome, stored.user_agent);
        *SC_DATADOME.lock().unwrap_or_else(|e| e.into_inner()) = Some(pair.clone());
        Some(pair)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub(crate) fn save_sc_datadome(datadome: &str, user_agent: &str) {
    let dd = datadome.trim();
    if !valid_datadome(dd) {
        return;
    }
    let ua = normalize_ua(user_agent);
    *SC_DATADOME.lock().unwrap_or_else(|e| e.into_inner()) = Some((dd.to_owned(), ua.clone()));
    #[cfg(windows)]
    {
        let Ok(dir) = crate::catalog::resolve_user_data_dir() else {
            return;
        };
        let payload = ScWebSession {
            datadome: dd.to_owned(),
            user_agent: ua,
        };
        let Ok(plain) = serde_json::to_vec(&payload) else {
            return;
        };
        let Some(encrypted) = crate::protected_data::apply(&plain, Some(SC_DATADOME_ENTROPY), true)
        else {
            return;
        };
        let _ = write_atomic(&dir, SC_DATADOME_FILE, &encrypted);
    }
}

fn browser_user_agent(ws: &mut WsClient, deadline: Instant, cancelled: &mut dyn FnMut() -> bool) -> String {
    if let Ok(ver) = ws.call(
        "Browser.getVersion",
        json!({}),
        deadline.min(Instant::now() + Duration::from_secs(5)),
        cancelled,
    ) {
        if let Some(ua) = ver["userAgent"].as_str() {
            return normalize_ua(ua);
        }
    }
    DEFAULT_CHROME_UA.to_owned()
}

pub fn soundcloud_login(
    browser_path: Option<PathBuf>,
    window_bounds: Option<[i32; 4]>,
    call: &CatalogCall,
) -> Result<Session, SignInIssue> {
    if call.is_cancelled() {
        return Err(SignInIssue::Closed);
    }
    let exe = resolve_chromium(browser_path).map_err(|_| SignInIssue::Browser)?;
    let (mut process, data_dir) =
        BrowserProcess::launch(&exe, "goymusic-sc-cdp-", SC_SIGNIN_URL, window_bounds, false)
            .map_err(|_| SignInIssue::Browser)?;
    let (port, ws_path) = wait_for_cdp_port(&data_dir, &mut process, call)
        .map_err(|e| SignInIssue::from_browser(&e))?;
    let mut ws = WsClient::connect(port, &ws_path, Duration::from_secs(5))
        .map_err(|_| SignInIssue::Browser)?;
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let mut is_cancelled = || call.is_cancelled() || process.exited();
    let ua = browser_user_agent(&mut ws, deadline, &mut is_cancelled);
    let (token, refresh) =
        poll_soundcloud_cookies(&mut ws, deadline, &mut is_cancelled).map_err(|e| {
            if call.is_cancelled() || e == "cancelled" {
                SignInIssue::Closed
            } else {
                SignInIssue::from_browser(&e)
            }
        })?;
    if let Ok(result) = ws.call(
        "Storage.getCookies",
        json!({}),
        deadline.min(Instant::now() + Duration::from_secs(5)),
        &mut is_cancelled,
    ) {
        if let Some(dd) = result["cookies"].as_array().and_then(|c| extract_datadome_cookie(c)) {
            save_sc_datadome(&dd, &ua);
        }
    }
    Session::new(token, refresh).map_err(|_| SignInIssue::Invalid)
}

/// Открывает видимый Chromium со страницей трека SoundCloud, чтобы пользователь прошел проверку DataDome
/// или поставил/снял лайк вручную. После прохождения сохраняет свежую куку datadome.
pub(crate) fn soundcloud_verify_like(
    token: &str,
    uid: &str,
    track_id: u64,
    track_url: &str,
    liked: bool,
    client_id: &str,
    browser_path: Option<&Path>,
    window_bounds: Option<[i32; 4]>,
) -> Result<(), String> {
    let exe = resolve_chromium(browser_path.map(Path::to_path_buf)).map_err(|_| {
        crate::diag_log::warn("cdp", "sc verify: no compatible Chromium browser found");
        "No compatible Chromium browser found for SoundCloud verification".to_owned()
    })?;
    let exe_name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("chromium");
    crate::diag_log::info(
        "cdp",
        &format!("sc verify start browser={exe_name} track_id={track_id} liked={liked}"),
    );
    let target_url = if track_url.starts_with("https://soundcloud.com/") {
        track_url
    } else {
        "https://soundcloud.com/"
    };
    let (mut process, data_dir) =
        BrowserProcess::launch(&exe, "goymusic-sc-dd-", "about:blank", window_bounds, true)
            .map_err(|e| format!("Could not launch browser: {e}"))?;
    let call = CatalogCall::new();
    let (port, ws_path) = wait_for_cdp_port(&data_dir, &mut process, &call).map_err(|e| {
        if e == "cancelled" {
            "Verification cancelled".to_owned()
        } else {
            "Could not connect to browser".to_owned()
        }
    })?;
    let mut ws = WsClient::connect(port, &ws_path, Duration::from_secs(5))
        .map_err(|e| format!("Could not connect to browser: {e}"))?;
    let deadline = Instant::now() + VERIFY_TIMEOUT;
    let mut is_cancelled = || process.exited();
    let user_agent = browser_user_agent(&mut ws, deadline, &mut is_cancelled);

    let initial_cookies = vec![json!({
        "name": "oauth_token",
        "value": token,
        "url": "https://soundcloud.com/",
        "domain": ".soundcloud.com",
        "path": "/",
        "secure": true,
    })];
    let _ = ws.call(
        "Storage.setCookies",
        json!({ "cookies": initial_cookies }),
        deadline.min(Instant::now() + Duration::from_secs(5)),
        &mut is_cancelled,
    );

    let initial_targets = ws
        .call(
            "Target.getTargets",
            json!({}),
            deadline.min(Instant::now() + Duration::from_secs(5)),
            &mut is_cancelled,
        )
        .ok();
    let _ = ws.call(
        "Target.createTarget",
        json!({ "url": target_url }),
        deadline.min(Instant::now() + Duration::from_secs(5)),
        &mut is_cancelled,
    );
    if let Some(infos) = initial_targets
        .as_ref()
        .and_then(|v| v["targetInfos"].as_array())
    {
        for info in infos {
            if info["type"].as_str() == Some("page") && info["url"].as_str() == Some("about:blank") {
                if let Some(tid) = info["targetId"].as_str() {
                    let _ = ws.call(
                        "Target.closeTarget",
                        json!({ "targetId": tid }),
                        deadline.min(Instant::now() + Duration::from_secs(3)),
                        &mut is_cancelled,
                    );
                }
            }
        }
    }

    let was_initially_liked = if !liked {
        crate::catalog::sc_recent_like_ids(token, uid)
            .ok()
            .is_some_and(|ids| ids.contains(&track_id))
    } else {
        false
    };
    let mut last_tried_datadome: Option<String> = None;
    let mut tick: u32 = 0;

    loop {
        sleep_cancellable(VERIFY_POLL_INTERVAL, deadline, &mut is_cancelled).map_err(|e| {
            if e == "cancelled" {
                crate::diag_log::info("cdp", "sc verify cancelled by user");
                "Verification cancelled".to_owned()
            } else {
                crate::diag_log::warn("cdp", "sc verify timed out");
                "SoundCloud verification timed out".to_owned()
            }
        })?;
        if Instant::now() >= deadline {
            return Err("SoundCloud verification timed out".into());
        }
        tick = tick.wrapping_add(1);
        let result = ws
            .call(
                "Storage.getCookies",
                json!({}),
                deadline.min(Instant::now() + Duration::from_secs(5)),
                &mut is_cancelled,
            )
            .map_err(|_| "Verification cancelled".to_owned())?;
        let empty = Vec::new();
        let cookies = result["cookies"].as_array().unwrap_or(&empty);
        let current_dd = extract_datadome_cookie(cookies);
        let (sc_tok, _) = extract_sc_cookies(cookies);
        let live_token = sc_tok.as_deref().unwrap_or(token);

        if let Some(ref dd) = current_dd {
            if last_tried_datadome.as_deref() != Some(dd.as_str()) {
                match crate::sc_likes::try_api_v2_like(
                    uid,
                    track_id,
                    client_id,
                    live_token,
                    liked,
                    Some(dd),
                    Some(&user_agent),
                ) {
                    crate::sc_likes::ApiV2LikeOutcome::Ok => {
                        crate::diag_log::info("cdp", "sc verify ok via rotated datadome");
                        save_sc_datadome(dd, &user_agent);
                        return Ok(());
                    }
                    crate::sc_likes::ApiV2LikeOutcome::Unauthorized => {
                        crate::diag_log::warn("cdp", "sc verify unauthorized (401)");
                        return Err(crate::sc_auth::UNAUTHORIZED.into());
                    }
                    _ => {
                        last_tried_datadome = Some(dd.clone());
                    }
                }
            }
        }

        if tick.is_multiple_of(3) {
            if let Ok(ids) = crate::catalog::sc_recent_like_ids(live_token, uid) {
                let done = if liked {
                    ids.contains(&track_id)
                } else {
                    was_initially_liked && !ids.contains(&track_id)
                };
                if done {
                    crate::diag_log::info("cdp", "sc verify ok via recent likes poll");
                    if let Some(ref dd) = current_dd {
                        save_sc_datadome(dd, &user_agent);
                    }
                    return Ok(());
                }
            }
        }
    }
}

pub fn youtube_login(
    browser_path: Option<PathBuf>,
    window_bounds: Option<[i32; 4]>,
    user_data_dir: &Path,
    call: &CatalogCall,
) -> Result<(), String> {
    if call.is_cancelled() {
        return Err(CANCELLED.into());
    }
    let exe = resolve_chromium(browser_path)
        .map_err(|_| "No compatible Chromium browser found for YouTube sign-in".to_owned())?;
    let (mut process, data_dir) =
        BrowserProcess::launch(&exe, "goymusic-yt-cdp-", YT_ORIGIN, window_bounds, false)
            .map_err(|e| format!("Could not launch browser: {e}"))?;
    let (port, ws_path) = wait_for_cdp_port(&data_dir, &mut process, call).map_err(|e| match e.as_str() {
        "cancelled" => CANCELLED.to_owned(),
        "timeout" => "YouTube sign-in timed out".to_owned(),
        _ => "Could not connect to browser".to_owned(),
    })?;
    let mut ws = WsClient::connect(port, &ws_path, Duration::from_secs(5))
        .map_err(|e| format!("Could not connect to browser: {e}"))?;
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let mut is_cancelled = || call.is_cancelled() || process.exited();
    let bytes = poll_youtube_profile(&mut ws, deadline, &mut is_cancelled).map_err(|e| match e.as_str() {
        "cancelled" => CANCELLED.to_owned(),
        "timeout" => "YouTube sign-in timed out".to_owned(),
        _ => "YouTube sign-in failed".to_owned(),
    })?;
    if call.is_cancelled() {
        return Err(CANCELLED.into());
    }
    write_atomic(user_data_dir, "browser.json", &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn read_server_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr).unwrap();
        let opcode = hdr[0] & 0x0f;
        let masked = (hdr[1] & 0x80) != 0;
        assert!(masked, "client frames must be masked per RFC 6455");
        let mut len = (hdr[1] & 0x7f) as usize;
        if len == 126 {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).unwrap();
            len = u16::from_be_bytes(ext) as usize;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).unwrap();
            len = u64::from_be_bytes(ext) as usize;
        }
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).unwrap();
        let mut payload = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut payload).unwrap();
        }
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        (opcode, payload)
    }

    fn send_server_frame(stream: &mut TcpStream, fin: bool, opcode: u8, payload: &[u8]) {
        let mut frame = Vec::new();
        frame.push((if fin { 0x80 } else { 0 }) | (opcode & 0x0f));
        if payload.len() < 126 {
            frame.push(payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        stream.write_all(&frame).unwrap();
        stream.flush().unwrap();
    }

    fn mock_ws_server(handler: impl FnOnce(TcpStream) + Send + 'static) -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                let n = stream.read(&mut tmp).unwrap();
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let text = std::str::from_utf8(&buf).unwrap();
            let key = text
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_owned())
                })
                .unwrap();
            let accept = websocket_accept(&key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            handler(stream);
        });
        (port, handle)
    }

    #[test]
    fn devtools_active_port_parses_loopback_and_rejects_bad_entries() {
        assert_eq!(
            parse_active_port("9222\n/devtools/browser/abc-123\n"),
            Some((9222, "/devtools/browser/abc-123".into()))
        );
        for bad in [
            "",
            "0\n/devtools/browser/abc",
            "abc\n/devtools/browser/abc",
            "9222\n/other/path",
            "9222\n/devtools/browser/bad path",
        ] {
            assert!(parse_active_port(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn websocket_handles_ping_pong_fragmentation_and_events() {
        let (port, handle) = mock_ws_server(|mut stream| {
            let (op, payload) = read_server_frame(&mut stream);
            assert_eq!(op, 0x1);
            let req: Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(req["method"], "Test.Echo");
            let id = req["id"].as_u64().unwrap();
            send_server_frame(&mut stream, true, 0x9, b"ping");
            let (pong_op, pong_payload) = read_server_frame(&mut stream);
            assert_eq!(pong_op, 0xA);
            assert_eq!(pong_payload, b"ping");
            send_server_frame(&mut stream, true, 0x1, br#"{"method":"Ignored.Event"}"#);
            let reply = format!(r#"{{"id":{id},"result":{{"ok":true}}}}"#);
            let split = reply.len() / 2;
            send_server_frame(&mut stream, false, 0x1, &reply.as_bytes()[..split]);
            send_server_frame(&mut stream, true, 0x0, &reply.as_bytes()[split..]);
        });
        let mut ws = WsClient::connect(port, "/devtools/browser/test", Duration::from_secs(2)).unwrap();
        let result = ws
            .call(
                "Test.Echo",
                json!({}),
                Instant::now() + Duration::from_secs(2),
                &mut || false,
            )
            .unwrap();
        assert_eq!(result["ok"], true);
        handle.join().unwrap();
    }

    #[test]
    fn soundcloud_poll_returns_access_and_refresh_immediately() {
        let (port, handle) = mock_ws_server(|mut stream| {
            let (_, payload) = read_server_frame(&mut stream);
            let req: Value = serde_json::from_slice(&payload).unwrap();
            let id = req["id"].as_u64().unwrap();
            let resp = json!({
                "id": id,
                "result": {
                    "cookies": [
                        {"domain": ".soundcloud.com", "name": "oauth_token", "value": "sc-access-123"},
                        {"domain": "soundcloud.com", "name": "refresh_token", "value": "sc-refresh-456"},
                        {"domain": "evil.example", "name": "oauth_token", "value": "wrong"}
                    ]
                }
            });
            send_server_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        });
        let mut ws = WsClient::connect(port, "/devtools/browser/sc", Duration::from_secs(2)).unwrap();
        let (access, refresh) =
            poll_soundcloud_cookies(&mut ws, Instant::now() + Duration::from_secs(2), &mut || false)
                .unwrap();
        assert_eq!(access, "sc-access-123");
        assert_eq!(refresh.as_deref(), Some("sc-refresh-456"));
        handle.join().unwrap();
    }

    #[test]
    fn soundcloud_poll_cancels_cleanly() {
        let (port, handle) = mock_ws_server(|mut stream| {
            let _ = read_server_frame(&mut stream);
            let resp = json!({"id": 1, "result": {"cookies": []}});
            let _ = stream.write_all(b"");
            send_server_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        });
        let mut ws = WsClient::connect(port, "/devtools/browser/cancel", Duration::from_secs(2)).unwrap();
        let err = poll_soundcloud_cookies(&mut ws, Instant::now() + Duration::from_secs(2), &mut || true)
            .unwrap_err();
        assert_eq!(err, "cancelled");
        drop(ws);
        let _ = handle.join();
    }

    #[test]
    fn youtube_poll_builds_valid_browser_json_accepted_by_session_parser() {
        let (port, handle) = mock_ws_server(|mut stream| {
            let (_, ver_req) = read_server_frame(&mut stream);
            let ver_id = serde_json::from_slice::<Value>(&ver_req).unwrap()["id"]
                .as_u64()
                .unwrap();
            let ver_resp = json!({"id": ver_id, "result": {"userAgent": "Mozilla/5.0 HeadlessChrome/134.0.0.0"}});
            send_server_frame(&mut stream, true, 0x1, ver_resp.to_string().as_bytes());

            let (_, cookie_req) = read_server_frame(&mut stream);
            let cookie_id = serde_json::from_slice::<Value>(&cookie_req).unwrap()["id"]
                .as_u64()
                .unwrap();
            let cookie_resp = json!({
                "id": cookie_id,
                "result": {
                    "cookies": [
                        {"domain": ".youtube.com", "name": "__Secure-3PAPISID", "value": "test-papisid"},
                        {"domain": ".youtube.com", "name": "SAPISID", "value": "test-sapisid"},
                        {"domain": ".youtube.com", "name": "VISITOR_INFO1_LIVE", "value": "visitor-1"},
                        {"domain": "music.youtube.com", "name": "PREF", "value": "music-pref"},
                        {"domain": ".youtube.com", "name": "PREF", "value": "base-pref"},
                        {"domain": "evil.example", "name": "SID", "value": "ignored"}
                    ]
                }
            });
            send_server_frame(&mut stream, true, 0x1, cookie_resp.to_string().as_bytes());
        });
        let mut ws = WsClient::connect(port, "/devtools/browser/yt", Duration::from_secs(2)).unwrap();
        let bytes =
            poll_youtube_profile(&mut ws, Instant::now() + Duration::from_secs(2), &mut || false)
                .unwrap();
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["X-Goog-AuthUser"], "0");
        assert_eq!(doc["x-origin"], YT_ORIGIN);
        assert!(doc.get("X-Goog-Visitor-Id").is_none());
        assert!(doc["User-Agent"].as_str().unwrap().contains("Chrome/134.0.0.0"));
        assert!(!doc["User-Agent"].as_str().unwrap().contains("HeadlessChrome"));
        let cookie = doc["Cookie"].as_str().unwrap();
        assert!(cookie.contains("PREF=music-pref"));
        assert!(!cookie.contains("PREF=base-pref"));
        assert!(!cookie.contains("ignored"));
        assert!(crate::catalog::yt_profile_valid(&bytes));
        handle.join().unwrap();
    }

    #[test]
    fn youtube_cookie_extraction_requires_papisid_and_session_cookie() {
        let only_papisid = vec![json!({"domain": ".youtube.com", "name": "__Secure-3PAPISID", "value": "x"})];
        assert!(build_youtube_profile(&only_papisid, "Chrome/134").is_none());
        let only_sid = vec![json!({"domain": ".youtube.com", "name": "SID", "value": "y"})];
        assert!(build_youtube_profile(&only_sid, "Chrome/134").is_none());
    }

    #[test]
    fn datadome_cookie_validation_and_domain_scoping() {
        assert!(valid_datadome("abc123_~-XYZ"));
        assert!(!valid_datadome(""));
        assert!(!valid_datadome("bad;cookie"));
        assert!(!valid_datadome("bad\r\ncookie"));
        let cookies = vec![
            json!({"domain": "evil.example", "name": "datadome", "value": "wrong"}),
            json!({"domain": ".soundcloud.com", "name": "datadome", "value": "good_dd_token"}),
        ];
        assert_eq!(extract_datadome_cookie(&cookies).as_deref(), Some("good_dd_token"));
    }

    #[test]
    fn extracts_oauth_refresh_token_cookie() {
        let cookies = vec![
            json!({"domain": ".soundcloud.com", "name": "oauth_token", "value": "tok_a"}),
            json!({"domain": ".soundcloud.com", "name": "oauth_refresh_token", "value": "ref_b"}),
        ];
        assert_eq!(
            extract_sc_cookies(&cookies),
            (Some("tok_a".into()), Some("ref_b".into()))
        );
    }
}
