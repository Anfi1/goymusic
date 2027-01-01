use super::super::{CatalogCall, LyricsData};
use super::{read, Api};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

const UNAVAILABLE: &str = "Yandex Music lyrics unavailable";

// Параметры публичного клиентского протокола yandex-music 3.0.0, utils/sign_request.py.
fn metadata(api: &dyn Api, id: &str, timestamp: u64) -> Result<Option<Url>, String> {
    use ring::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"p93jhgh689SBReK6ghtw62");
    let stamp = timestamp.to_string();
    let signature = STANDARD.encode(hmac::sign(&key, format!("{id}{stamp}").as_bytes()).as_ref());
    let data = api.get(
        &format!("/tracks/{id}/lyrics"),
        &[
            ("format", "LRC"),
            ("timeStamp", &stamp),
            ("sign", &signature),
        ],
    )?;
    let Some(raw) = data["downloadUrl"]
        .as_str()
        .or_else(|| data["download_url"].as_str())
    else {
        return Ok(None);
    };
    download(raw).map(Some).ok_or_else(|| UNAVAILABLE.into())
}

fn download(raw: &str) -> Option<Url> {
    if raw.len() > 16384 || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    (host.ends_with(".storage.yandex.net")
        || host == "storage.yandexcloud.net"
        || host.ends_with(".music.yandex.net")
        || host.ends_with(".music.yandex.ru")
        || matches!(host, "music.yandex.ru" | "music.yandex.net"))
    .then_some(url)
}

pub(in super::super) fn lookup(
    id: &str,
    call: &CatalogCall,
    timeout: Duration,
    get: impl FnOnce(Url, Duration, &CatalogCall) -> Result<Vec<u8>, String>,
) -> Result<Option<LyricsData>, String> {
    let deadline = Instant::now() + timeout;
    if super::yandex_numeric_id(id).is_none() {
        return Ok(None);
    }
    read(call, timeout, |api, _| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| UNAVAILABLE)?
            .as_secs();
        let Some(url) = metadata(api, id, now)? else {
            return Ok(None);
        };
        let bytes = get(
            url,
            deadline
                .checked_duration_since(Instant::now())
                .ok_or(UNAVAILABLE)?,
            call,
        )?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| UNAVAILABLE)?
            .trim_start_matches('\u{feff}')
            .trim();
        if text.is_empty() || text.starts_with('<') || text.starts_with('{') {
            return Ok(None);
        }
        let data = LyricsData::from_text(Some("yandex".into()), false, Some(text), None);
        Ok((!data.lines.is_empty()).then_some(data))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_allows_lyrics_cdn_without_authorizing_redirects() {
        let good = "https://lyrics.storage.yandex.net/file.lrc?test=m%2B1";
        assert_eq!(download(good).unwrap().as_str(), good);
        for bad in [
            "http://lyrics.storage.yandex.net/x",
            "https://lyrics.storage.yandex.net.evil.example/x",
            "https://127.0.0.1/x",
            "https://me@lyrics.storage.yandex.net/x",
            "https://music.yandex.ru:444/x",
            "https://example.com/foo",
        ] {
            assert!(download(bad).is_none());
        }
    }
}
