use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MESSAGE_CHARS: usize = 1024;
const APP_DIR_NAME: &str = "GoyMusic-Native";
const LOG_FILE_NAME: &str = "native.log";
const OLD_LOG_FILE_NAME: &str = "native.log.old";

static WRITE_LOCK: Mutex<()> = Mutex::new(());

const SECRET_KEYS: &[&str] = &[
    "oauth_token",
    "oauth_refresh_token",
    "refresh_token",
    "datadome",
    "client_id",
    "authorization",
    "sapisid",
    "cookie",
    "access_token",
    "track_authorization",
    "signature",
    "policy",
    "key-pair-id",
];

pub(crate) fn log_path() -> PathBuf {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join("AppData").join("Local"))
        });

    #[cfg(not(windows))]
    let base = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".local").join("share"))
        });

    base.unwrap_or_else(env::temp_dir)
        .join(APP_DIR_NAME)
        .join(LOG_FILE_NAME)
}

pub(crate) fn info(tag: &str, msg: &str) {
    write_entry("INFO", tag, msg);
}

pub(crate) fn warn(tag: &str, msg: &str) {
    write_entry("WARN", tag, msg);
}

pub(crate) fn error(tag: &str, msg: &str) {
    write_entry("ERROR", tag, msg);
}

fn write_entry(level: &str, tag: &str, msg: &str) {
    if cfg!(test) {
        return;
    }
    let clean = sanitize(msg);
    let ts = format_utc_now();
    let line = format!("{ts} [{level}] [{tag}] {clean}\n");
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = log_path();
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    if fs::metadata(&path).is_ok_and(|m| m.len() >= MAX_LOG_BYTES) {
        let backup = parent.join(OLD_LOG_FILE_NAME);
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&path, &backup);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

pub(crate) fn sanitize(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    let without_urls = redact_urls(&flat);
    let redacted = redact_secret_kv(&without_urls);
    if redacted.chars().count() > MAX_MESSAGE_CHARS {
        let mut out: String = redacted.chars().take(MAX_MESSAGE_CHARS).collect();
        out.push_str("...");
        out
    } else {
        redacted
    }
}

fn redact_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_scheme(rest) {
        out.push_str(&rest[..pos]);
        let after_start = &rest[pos..];
        let scheme_len = if after_start.starts_with("https://") {
            8
        } else {
            7
        };
        let end = after_start
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | ',' | ';' | '>' | '<'))
            .unwrap_or(after_start.len());
        let raw_url = &after_start[..end];
        let authority = &raw_url[scheme_len..];
        let host_end = authority.find('/').unwrap_or(authority.len());
        let host_end = authority[..host_end].find('?').unwrap_or(host_end);
        let host_end = authority[..host_end].find('#').unwrap_or(host_end);
        let host = &authority[..host_end];
        let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
        out.push('<');
        out.push_str(&raw_url[..scheme_len]);
        out.push_str(host);
        out.push_str("/...>");
        rest = &after_start[end..];
    }
    out.push_str(rest);
    out
}

fn find_scheme(s: &str) -> Option<usize> {
    let https = s.find("https://");
    let http = s.find("http://");
    match (https, http) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn redact_secret_kv(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let lower_match = if i == 0 || !is_ident_char(bytes[i - 1]) {
            SECRET_KEYS.iter().find(|key| {
                let kb = key.as_bytes();
                i + kb.len() < bytes.len()
                    && bytes[i..i + kb.len()].eq_ignore_ascii_case(kb)
                    && matches!(bytes[i + kb.len()], b'=' | b':')
            })
        } else {
            None
        };
        if let Some(key) = lower_match {
            let sep = bytes[i + key.len()] as char;
            out.push_str(&input[i..i + key.len()]);
            out.push(sep);
            i += key.len() + 1;
            if sep == ':' && i < bytes.len() && bytes[i] == b' ' {
                out.push(' ');
                i += 1;
            }
            // Маскируем схему и токен для заголовков вида Authorization: Bearer <token>.
            if key.eq_ignore_ascii_case("authorization") {
                for scheme in [b"Bearer ".as_slice(), b"OAuth ".as_slice(), b"Basic ".as_slice()] {
                    if i + scheme.len() <= bytes.len()
                        && bytes[i..i + scheme.len()].eq_ignore_ascii_case(scheme)
                    {
                        out.push_str(&input[i..i + scheme.len()]);
                        i += scheme.len();
                        break;
                    }
                }
            }
            if i < bytes.len() && bytes[i] == b'"' {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                while i < bytes.len()
                    && !matches!(bytes[i], b' ' | b'\t' | b'&' | b';' | b',' | b')' | b']' | b'}' | b'"' | b'\'')
                {
                    i += 1;
                }
            }
            out.push_str("<redacted>");
        } else {
            let ch = input[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn format_utc_now() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}.{millis:03}")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_urls_and_secrets() {
        let raw = "Opening https://cf-hls-media.sndcdn.com/playlist/abc.m3u8?Policy=secretPolicy&Signature=secretSig&Key-Pair-Id=KID123 oauth_token=tok_abc datadome=dd_xyz client_id=cid_999\nauthorization: Bearer xyz123";
        let clean = sanitize(raw);
        assert!(clean.contains("<https://cf-hls-media.sndcdn.com/...>"));
        for secret in [
            "secretPolicy",
            "secretSig",
            "KID123",
            "tok_abc",
            "dd_xyz",
            "cid_999",
            "xyz123",
            "/playlist/",
        ] {
            assert!(!clean.contains(secret), "leaked {secret} in: {clean}");
        }
        assert!(clean.contains("oauth_token=<redacted>"));
        assert!(clean.contains("datadome=<redacted>"));
        assert!(clean.contains("client_id=<redacted>"));
    }

    #[test]
    fn utc_epoch_format_is_stable() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_819), (2027, 1, 1));
    }
}
