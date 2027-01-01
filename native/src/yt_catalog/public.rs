use super::super::{
    check_call, read_catalog_body, youtube_channel_id, youtube_video_id, CatalogCall,
};
use super::Failure;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use url::Url;

const SITE: &str = "https://www.youtube.com";
static HTTP: LazyLock<ureq::Agent> = LazyLock::new(crate::sc_likes::agent);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Page<'a> {
    Channel(&'a str),
    Uploads(&'a str),
    More { version: &'a str, token: &'a str },
    Embed(&'a str),
    Author(&'a str),
    Comments(&'a str),
    MoreComments(&'a str),
}

pub(super) fn uploads_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UU") && super::super::youtube_resource_id(id)
}

fn author_path(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !matches!(url.host_str(), Some("www.youtube.com" | "youtube.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = percent_encoding::percent_decode_str(url.path().trim_end_matches('/'))
        .decode_utf8()
        .ok()?;
    if path
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | '?' | '#' | '%'))
    {
        return None;
    }
    let parts = path.strip_prefix('/')?.split('/').collect::<Vec<_>>();
    match parts.as_slice() {
        [name] if name.starts_with('@') && name.len() > 1 => {}
        ["user" | "c", name] if !matches!(*name, "" | "." | "..") => {}
        ["channel", id] if youtube_channel_id(id) => {}
        _ => return None,
    }
    let mut result = Url::parse(SITE).ok()?;
    result.set_path(&path);
    Some(result)
}

pub(super) fn author(
    raw: &str,
    request: &impl Fn(Page<'_>) -> Result<Value, Failure>,
) -> Result<Option<String>, Failure> {
    let Some(url) = author_path(raw) else {
        return Ok(None);
    };
    if let Some(id) = url.path().strip_prefix("/channel/") {
        return Ok(Some(id.into()));
    }
    let doc = match request(Page::Author(url.as_str())) {
        Ok(doc) => doc,
        Err(Failure::Playlist | Failure::Format) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(doc["metadata"]["channelMetadataRenderer"]["externalId"]
        .as_str()
        .filter(|id| youtube_channel_id(id))
        .map(str::to_owned))
}

pub(super) fn valid_continuation(version: &str, token: &str) -> bool {
    !version.is_empty()
        && version.len() <= 128
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && valid_token(token)
}

pub(super) fn valid_token(token: &str) -> bool {
    !token.trim().is_empty() && token.len() <= 16384 && !token.chars().any(char::is_control)
}

fn route(page: Page<'_>) -> Result<Url, Failure> {
    let mut url = Url::parse(SITE).unwrap();
    match page {
        Page::Channel(id) if youtube_channel_id(id) => url.set_path(&format!("/channel/{id}")),
        Page::Uploads(id) if uploads_id(id) => {
            url.set_path("/playlist");
            url.query_pairs_mut().append_pair("list", id);
        }
        Page::More { version, token } if valid_continuation(version, token) => {
            url.set_path("/youtubei/v1/browse")
        }
        Page::Comments(id) if youtube_video_id(id) => url.set_path("/youtubei/v1/next"),
        Page::MoreComments(token) if valid_token(token) => url.set_path("/youtubei/v1/next"),
        Page::Embed(id) if youtube_video_id(id) => {
            url.set_path("/oembed");
            url.query_pairs_mut()
                .append_pair("url", &format!("{SITE}/watch?v={id}"))
                .append_pair("format", "json");
        }
        Page::Author(raw) => return author_path(raw).ok_or(Failure::Format),
        _ => return Err(Failure::Format),
    }
    Ok(url)
}

fn payload(page: Page<'_>) -> Option<Value> {
    let (version, key, value) = match page {
        Page::More { version, token } => (version.to_owned(), "continuation", token),
        Page::Comments(id) => (web_version(), "videoId", id),
        Page::MoreComments(token) => (web_version(), "continuation", token),
        _ => return None,
    };
    Some(json!({"context":{"client":{"clientName":"WEB","clientVersion":version}},(key):value}))
}

fn web_version() -> String {
    format!("2.{}.00.00", super::transport::client_date())
}

fn initial(html: &[u8], uploads: bool) -> Result<Value, Failure> {
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bvar\s+ytInitialData\s*=\s*").unwrap());
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""INNERTUBE_CLIENT_VERSION"\s*:\s*"([A-Za-z0-9._-]{1,128})""#).unwrap()
    });
    let html = std::str::from_utf8(html).map_err(|_| Failure::Format)?;
    let start = MARKER.find(html).ok_or(Failure::Format)?.end();
    let mut doc = serde_json::Deserializer::from_str(&html[start..])
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
        .filter(Value::is_object)
        .ok_or(Failure::Format)?;
    if uploads {
        doc["publicClientVersion"] = VERSION
            .captures(html)
            .map(|cap| Value::from(&cap[1]))
            .unwrap_or_default();
    }
    Ok(doc)
}

// Для публичного сайта отдельный клиент без авторизации Music и без переходов на другие адреса.
pub(super) fn request(
    page: Page<'_>,
    call: &CatalogCall,
    deadline: Instant,
) -> Result<Value, Failure> {
    let url = route(page)?;
    let agent = &*HTTP;
    let check = || {
        check_call(call)?;
        if Instant::now() >= deadline {
            return Err("YouTube metadata timed out".into());
        }
        Ok(())
    };
    check().map_err(Failure::Stop)?;
    let timeout = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(12));
    let response = match payload(page) {
        Some(payload) => agent
            .post(url.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("Content-Type", "application/json")
            .send(payload.to_string().as_bytes()),
        _ => agent
            .get(url.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call(),
    };
    check().map_err(Failure::Stop)?;
    let mut response = match response {
        Ok(value) => value,
        Err(_) if matches!(page, Page::Author(_)) => return Err(Failure::Playlist),
        Err(_) => return Err(Failure::Stop("YouTube metadata unavailable".into())),
    };
    match response.status().as_u16() {
        200 => {}
        400 | 404 => return Err(Failure::Playlist),
        429 => return Err(Failure::Stop("rate_limited".into())),
        500..=599 if matches!(page, Page::Author(_)) => return Err(Failure::Playlist),
        code => return Err(Failure::Stop(format!("YouTube: HTTP {code}"))),
    }
    let bytes = read_catalog_body(
        response.body_mut(),
        if matches!(page, Page::Embed(_)) {
            256 * 1024
        } else {
            8 * 1024 * 1024
        },
        check,
        "Incomplete YouTube metadata",
    )
    .map_err(Failure::Stop)?;
    match page {
        Page::More { .. } | Page::Comments(_) | Page::MoreComments(_) | Page::Embed(_) => {
            serde_json::from_slice(&bytes).map_err(|_| Failure::Format)
        }
        _ => initial(&bytes, matches!(page, Page::Uploads(_))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comment_requests_never_carry_over_a_previous_page_or_video() {
        for page in [Page::MoreComments("next"), Page::Comments("test0000001")] {
            assert_eq!(
                route(page).unwrap().as_str(),
                "https://www.youtube.com/youtubei/v1/next"
            );
            let body = payload(page).unwrap();
            assert_eq!(body["context"]["client"]["clientName"], "WEB");
            assert!(body["context"]["client"]["clientVersion"]
                .as_str()
                .unwrap()
                .starts_with("2."));
            assert_eq!(body.as_object().unwrap().len(), 2);
            assert!(body.get("videoId").is_some() ^ body.get("continuation").is_some());
        }
        for page in [
            Page::Comments("bad"),
            Page::MoreComments(" "),
            Page::MoreComments("a\rb"),
        ] {
            assert!(route(page).is_err());
        }
    }

    #[test]
    fn public_author_urls_stay_on_expected_host_and_path() {
        for raw in [
            "https://example.com/@test",
            "https://youtube.com.example.org/@test",
            "https://abc@youtube.com/@test",
            "http://www.youtube.com/@test",
            "https://youtube.com:8080/user/Test",
            "https://www.youtube.com/watch?v=id",
            "https://youtube.com/user/test%2Fmore",
            "https://youtube.com/@",
            "https://youtube.com/channel/UCinvalid",
            "https://www.youtube.com/%40test?bad=1",
        ] {
            assert!(author(raw, &|_| panic!()).unwrap().is_none(), "{raw}");
        }
        let id = "UC1111111111111111111111";
        let direct = format!("https://youtube.com/channel/{id}/");
        assert_eq!(author(&direct, &|_| panic!()).unwrap().as_deref(), Some(id));
        let result = author("https://youtube.com/%40copper/", &|page| {
            assert_eq!(page, Page::Author("https://www.youtube.com/@copper"));
            Ok(json!({"metadata":{"channelMetadataRenderer":{"externalId":id,"title":"Creator"}}}))
        })
        .unwrap();
        assert_eq!(result.as_deref(), Some(id));
        for candidate in ["user/test", "c/test", "@канал"] {
            let url = format!("https://www.youtube.com/{candidate}");
            assert!(author(&url, &|_| Err(Failure::Playlist)).unwrap().is_none());
        }
    }

    #[test]
    fn html_reads_only_the_first_data_object_and_client_version() {
        let html=br#"<script>var ytInitialData = {"text":"a }; value", "nested":{"flag":true}}; hello();</script><script>{"INNERTUBE_CLIENT_VERSION":"1.0-b"}</script>"#;
        let result = initial(html, true).unwrap();
        assert_eq!(result["text"], "a }; value");
        assert_eq!(result["publicClientVersion"], "1.0-b");
        assert!(initial(html, false)
            .unwrap()
            .get("publicClientVersion")
            .is_none());
        for v in [
            "var ytInitialData = null;",
            "var ytInitialData = {",
            "<html></html>",
        ] {
            assert!(initial(v.as_bytes(), false).is_err());
        }
    }
    #[test]
    fn rejects_bad_public_identifiers_and_malformed_cursors() {
        for query in [
            Page::Channel("UC1"),
            Page::Uploads("UU1"),
            Page::Embed("abc/def=123"),
            Page::More {
                version: "bad version",
                token: "token",
            },
            Page::More {
                version: "1",
                token: "abc\n",
            },
        ] {
            assert!(route(query).is_err());
        }
        let url = route(Page::Embed("track000001")).unwrap();
        assert_eq!(url.path(), "/oembed");
        assert_eq!(
            url.query_pairs().next().unwrap().1,
            "https://www.youtube.com/watch?v=track000001"
        );
    }
}
