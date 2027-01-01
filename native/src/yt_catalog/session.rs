use super::super::{check_call, CatalogCall, CANCELLED};
use super::transport::ORIGIN;
use super::Failure;
use crate::stream_disk::Account;
use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY};
use serde_json::Value;
use std::fmt::Write as _;
use std::io::Read as _;
use std::time::{SystemTime, UNIX_EPOCH};
use ureq::http::{HeaderMap, HeaderValue};

const MAX_PROFILE: u64 = 128 * 1024;

pub(super) fn request(
    account: &Account,
    call: &CatalogCall,
    fetch: impl FnOnce(&HeaderMap) -> Result<Value, Failure>,
) -> Result<Value, Failure> {
    authenticated(with_headers(account, call, fetch)?)
}

pub(super) fn with_headers<T>(
    account: &Account,
    call: &CatalogCall,
    fetch: impl FnOnce(&HeaderMap) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let verify = || {
        check_call(call).map_err(Failure::Stop)?;
        account
            .profile()
            .ok_or_else(|| Failure::Stop(CANCELLED.into()))?;
        Ok::<(), Failure>(())
    };
    check_call(call).map_err(Failure::Stop)?;
    let signed = headers(account)
        .map_err(Failure::Stop)?
        .ok_or(Failure::Format)?;
    verify()?;
    let response = fetch(&signed);
    verify()?;
    response
}

fn authenticated(doc: Value) -> Result<Value, Failure> {
    if doc["responseContext"]["mainAppWebResponseContext"]["loggedOut"] == true {
        return Err(Failure::Stop(super::super::YOUTUBE_SESSION_EXPIRED.into()));
    }
    Ok(doc)
}

fn headers(account: &Account) -> Result<Option<HeaderMap>, String> {
    let profile = account.profile().ok_or(CANCELLED)?;
    let result = read_profile(profile);
    account.profile().ok_or(CANCELLED)?;
    result
}

pub(in super::super) fn parse_profile_bytes(bytes: &[u8]) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    from_profile(bytes, now).is_some()
}

pub(in super::super) fn browser_scope(data: &std::path::Path) -> Option<String> {
    if !crate::stream_disk::enabled() {
        return None;
    }
    let root = crate::offline_start::google_browser_root(data)?;
    let stamp = crate::stream_scope::scope(&root)?;
    read_profile(&root).ok()??;
    (crate::stream_scope::scope(&root)? == stamp
        && crate::offline_start::google_browser_root(data)? == root)
        .then_some(stamp)
}

fn read_profile(profile: &std::path::Path) -> Result<Option<HeaderMap>, String> {
    let Some(file) = crate::stream_scope::open_browser(profile) else {
        return Ok(None);
    };
    let mut buffer = Vec::new();
    if file.take(MAX_PROFILE + 1).read_to_end(&mut buffer).is_err()
        || buffer.len() as u64 > MAX_PROFILE
    {
        return Ok(None);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "Invalid clock")?
        .as_secs();
    Ok(from_profile(&buffer, now))
}

fn from_profile(bytes: &[u8], now: u64) -> Option<HeaderMap> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let mut headers = HeaderMap::new();
    for (key, value) in value.as_object()? {
        let name = match key.to_ascii_lowercase().as_str() {
            "cookie" => "cookie",
            "x-goog-authuser" => "x-goog-authuser",
            "user-agent" => "user-agent",
            "accept-language" => "accept-language",
            "x-goog-visitor-id" => "x-goog-visitor-id",
            "x-origin" => "x-origin",
            "origin" => "origin",
            _ => continue,
        };
        let text = value.as_str()?;
        if text.is_empty() || text.chars().any(char::is_control) {
            return None;
        }
        if matches!(name, "origin" | "x-origin") && text != ORIGIN {
            return None;
        }
        let mut header = HeaderValue::from_str(text).ok()?;
        header.set_sensitive(matches!(
            name,
            "cookie" | "x-goog-authuser" | "x-goog-visitor-id"
        ));
        if headers.insert(name, header).is_some() {
            return None;
        }
    }
    if !headers.contains_key("x-origin") && !headers.contains_key("origin") {
        return None;
    }
    headers.remove("origin");
    headers.insert("x-origin", HeaderValue::from_static(ORIGIN));
    headers.get("user-agent")?;
    let user = headers.get("x-goog-authuser")?.to_str().ok()?;
    if !user.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cookies = headers.get("cookie")?.to_str().ok()?;
    let mut found = cookies
        .split(';')
        .filter_map(|pair| pair.trim().strip_prefix("__Secure-3PAPISID="));
    let session = found.next()?.trim_matches('"');
    if found.next().is_some() || session.is_empty() || session.contains(char::is_whitespace) {
        return None;
    }

    // Тот же формат подписи запроса, что у клиента в python/fork. Сохраненный Authorization не переиспользуем.
    let mut hash = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    hash.update(now.to_string().as_bytes());
    hash.update(b" ");
    hash.update(session.as_bytes());
    hash.update(b" ");
    hash.update(ORIGIN.as_bytes());
    let mut authorization = format!("SAPISIDHASH {now}_");
    for byte in hash.finish().as_ref() {
        write!(authorization, "{byte:02x}").ok()?;
    }
    let mut header = HeaderValue::from_str(&authorization).ok()?;
    header.set_sensitive(true);
    headers.insert("authorization", header);
    Some(headers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rejects_signed_out_responses_before_parsing_the_catalog() {
        let signed_out =
            json!({"responseContext":{"mainAppWebResponseContext":{"loggedOut":true}}});
        assert!(matches!(authenticated(signed_out), Err(Failure::Stop(_))));
    }

    fn fixture() -> serde_json::Value {
        json!({"Cookie":"__Secure-3PAPISID=offline-test","X-Goog-AuthUser":"0",
            "x-origin":ORIGIN,"User-Agent":"test","Authorization":"stale","extra":"ignored"})
    }

    #[test]
    fn signs_for_current_timestamp_and_filters_headers() {
        let bytes = serde_json::to_vec(&fixture()).unwrap();
        let a = from_profile(&bytes, 100).unwrap();
        let b = from_profile(&bytes, 101).unwrap();
        assert!(!a.contains_key("extra"));
        assert!(a["authorization"].is_sensitive() && a["cookie"].is_sensitive());
        assert!(a["authorization"] != b["authorization"]);
        assert!(a["authorization"]
            .to_str()
            .unwrap()
            .starts_with("SAPISIDHASH 100_"));
    }

    #[test]
    fn malformed_or_ambiguous_session_is_never_used() {
        for (k, v) in [
            ("origin", "http://localhost"),
            ("x-origin", "https://example.invalid"),
            ("Cookie", ""),
            ("Cookie", "other=abc"),
            ("cookie", "another=value"),
            ("Cookie", "__Secure-3PAPISID=a; __Secure-3PAPISID=b"),
            ("User-Agent", "bad\r\nHost: fake"),
            ("X-Goog-AuthUser", "not numeric"),
        ] {
            let mut profile = fixture();
            profile[k] = json!(v);
            assert!(from_profile(&serde_json::to_vec(&profile).unwrap(), 1).is_none());
        }
        assert!(from_profile(b"{}", 1).is_none());
    }
}
