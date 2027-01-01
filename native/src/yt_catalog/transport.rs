use super::super::{check_call, read_catalog_body, CatalogCall};
use super::Failure;
use serde_json::{json, Value};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

static HTTP: LazyLock<ureq::Agent> = LazyLock::new(crate::sc_likes::agent);
pub(super) const UNAVAILABLE: &str = "YouTube Music unavailable";
pub(super) const TIMED_OUT: &str = "YouTube Music timed out";
const ENDPOINT: &str = "https://music.youtube.com/youtubei/v1/next?alt=json";
pub(super) const ORIGIN: &str = "https://music.youtube.com";

pub(super) fn client_date() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (year, month, day) = crate::civil_from_days((now.as_secs() / 86400) as i64);
    format!("{year:04}{month:02}{day:02}")
}

fn context() -> Value {
    json!({
        "client": {
            "clientName": "WEB_REMIX",
            "clientVersion": format!("1.{}.01.00", client_date()),
            "hl": "ru",
            "gl": "BY",
        },
        "user": {}
    })
}

pub(super) fn radio_body(video: Option<&str>, playlist: &str) -> Value {
    let mut body = json!({
        "context": context(),
        "enablePersistentPlaylistPanel": true,
        "isAudioOnly": true,
        "tunerSettingValue": "AUTOMIX_SETTING_NORMAL",
        "params": "wAEB",
        "playlistId": playlist,
    });
    if let Some(video) = video {
        body["videoId"] = json!(video);
    }
    body
}

const BROWSE: &str = "https://music.youtube.com/youtubei/v1/browse?alt=json";
const SEARCH: &str = "https://music.youtube.com/youtubei/v1/search?alt=json";
const SUGGESTIONS: &str =
    "https://music.youtube.com/youtubei/v1/music/get_search_suggestions?alt=json";
const ACCOUNT: &str = "https://music.youtube.com/youtubei/v1/account/account_menu?alt=json";

fn url(endpoint: &str, cursor: Option<&str>) -> Url {
    let mut url = Url::parse(endpoint).unwrap();
    if let Some(cursor) = cursor {
        // Сервер иногда возвращает уже экранированное значение. В query добавляем только значение.
        let token = percent_encoding::percent_decode_str(cursor).decode_utf8_lossy();
        url.query_pairs_mut()
            .append_pair("ctoken", &token)
            .append_pair("continuation", &token);
    }
    url
}

pub(super) fn next(
    body: &Value,
    cursor: Option<&str>,
    call: &CatalogCall,
    deadline: Instant,
    headers: Option<&ureq::http::HeaderMap>,
) -> Result<Value, Failure> {
    let endpoint = url(ENDPOINT, cursor);
    send(&HTTP, endpoint, body, call, deadline, headers)
}

pub(super) fn browse(
    body: Value,
    headers: &ureq::http::HeaderMap,
    call: &CatalogCall,
    deadline: Instant,
) -> Result<Value, Failure> {
    catalog(Endpoint::Browse(None), body, Some(headers), call, deadline)
}

pub(super) fn player_parameters(video: &str, now: u64) -> Value {
    let yesterday = (now / 86400).saturating_sub(1);
    json!({"videoId":video,"playbackContext":{"contentPlaybackContext":{"signatureTimestamp":yesterday}}})
}

pub(super) enum Endpoint<'a> {
    Playback,
    Account,
    Write(&'static str),
    TrackPanel,
    Radio(Option<&'a str>),
    Lyrics,
    TrackDetails,
    History,
    Suggestions,
    Browse(Option<&'a str>),
    Search(Option<&'a str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlayerClient {
    WebRemix,
    VisionOs,
    AndroidVr,
    Ios,
    TvHtml5,
}

impl PlayerClient {
    pub(super) fn supports_auth(self) -> bool {
        matches!(self, Self::WebRemix | Self::TvHtml5)
    }

    pub(super) fn host_origin(self) -> &'static str {
        match self {
            Self::WebRemix => ORIGIN,
            Self::VisionOs | Self::AndroidVr | Self::Ios | Self::TvHtml5 => "https://www.youtube.com",
        }
    }

    fn client_context(self) -> Value {
        match self {
            Self::WebRemix => context(),
            Self::VisionOs => json!({
                "client": {
                    "clientName": "VISIONOS",
                    "clientVersion": "1.02",
                    "deviceMake": "Apple",
                    "deviceModel": "RealityDevice17,1",
                    "osName": "visionOS",
                    "osVersion": "26.5.23O471",
                    "hl": "en",
                    "gl": "US",
                },
                "user": {}
            }),
            Self::AndroidVr => json!({
                "client": {
                    "clientName": "ANDROID_VR",
                    "clientVersion": "1.65.10",
                    "deviceMake": "Oculus",
                    "deviceModel": "Quest 3",
                    "androidSdkVersion": 32,
                    "osName": "Android",
                    "osVersion": "12L",
                    "hl": "en",
                    "gl": "US",
                },
                "user": {}
            }),
            Self::Ios => json!({
                "client": {
                    "clientName": "IOS",
                    "clientVersion": "20.10.4",
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.3.2.22D82",
                    "hl": "en",
                    "gl": "US",
                },
                "user": {}
            }),
            Self::TvHtml5 => json!({
                "client": {
                    "clientName": "TVHTML5",
                    "clientVersion": "7.20260707.07.00",
                    "hl": "ru",
                    "gl": "BY",
                },
                "user": {}
            }),
        }
    }

    fn client_headers(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::WebRemix => ("67", "", "GoyMusic-Native/catalog"),
            Self::VisionOs => (
                "101",
                "1.02",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            ),
            Self::AndroidVr => (
                "28",
                "1.65.10",
                "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
            ),
            Self::Ios => (
                "5",
                "20.10.4",
                "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
            ),
            Self::TvHtml5 => (
                "7",
                "7.20260707.07.00",
                "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)",
            ),
        }
    }

    fn endpoint(self) -> Url {
        let base = if matches!(self, Self::WebRemix) {
            ORIGIN
        } else {
            "https://www.youtube.com"
        };
        url(
            &format!(
                "{base}/youtubei/v1/player?alt=json&fields=responseContext(mainAppWebResponseContext(loggedOut)),videoDetails(videoId,isLiveContent),playabilityStatus(status),playerConfig(audioConfig),streamingData"
            ),
            None,
        )
    }
}

const VISITOR_ID_ENDPOINT: &str = "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false";
const VISITOR_TTL: Duration = Duration::from_secs(3 * 3600);
static VISITOR_DATA: Mutex<Option<(String, Instant)>> = Mutex::new(None);

fn valid_visitor_data(value: &str) -> bool {
    !value.is_empty() && value.len() <= 2048 && value.bytes().all(|b| b.is_ascii_graphic())
}

pub(super) fn visitor_data(
    refresh: bool,
    call: &CatalogCall,
    deadline: Instant,
) -> Option<String> {
    let now = Instant::now();
    if !refresh {
        if let Some((cached, expires)) = super::super::lock(&VISITOR_DATA).as_ref() {
            if now < *expires {
                return Some(cached.clone());
            }
        }
    }
    if check_deadline(call, deadline).is_err() {
        return None;
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    let timeout = remaining.min(Duration::from_secs(4));
    if timeout.is_zero() {
        return None;
    }
    let payload = serde_json::to_vec(&json!({ "context": PlayerClient::VisionOs.client_context() })).ok()?;
    let (client_name, client_version, user_agent) = PlayerClient::VisionOs.client_headers();
    let mut response = HTTP
        .post(VISITOR_ID_ENDPOINT)
        .config()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout.min(Duration::from_secs(3))))
        .timeout_recv_body(Some(timeout))
        .build()
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("Origin", "https://www.youtube.com")
        .header("X-YouTube-Client-Name", client_name)
        .header("X-YouTube-Client-Version", client_version)
        .header("User-Agent", user_agent)
        .send(payload.as_slice())
        .ok()?;
    if response.status().as_u16() != 200 || check_deadline(call, deadline).is_err() {
        return None;
    }
    let bytes = read_catalog_body(
        response.body_mut(),
        128 * 1024,
        || check_deadline(call, deadline),
        "Incomplete visitor_id",
    )
    .ok()?;
    let doc: Value = serde_json::from_slice(&bytes).ok()?;
    let vd = doc["responseContext"]["visitorData"].as_str()?;
    if !valid_visitor_data(vd) {
        return None;
    }
    let vd = vd.to_owned();
    *super::super::lock(&VISITOR_DATA) = Some((vd.clone(), Instant::now() + VISITOR_TTL));
    Some(vd)
}

pub(super) fn player_request(
    client: PlayerClient,
    video: &str,
    now: u64,
    headers: Option<&ureq::http::HeaderMap>,
    visitor_data: Option<&str>,
    call: &CatalogCall,
    deadline: Instant,
) -> Result<Value, Failure> {
    let mut body = if matches!(client, PlayerClient::Ios | PlayerClient::VisionOs | PlayerClient::AndroidVr) {
        // Мобильным и VR-клиентам без JS-плеера не нужен signatureTimestamp.
        json!({
            "videoId": video,
            "contentCheckOk": true,
            "racyCheckOk": true,
        })
    } else {
        player_parameters(video, now)
    };
    body["context"] = client.client_context();
    // Гостевым клиентам заголовки аккаунта не передаются никогда.
    let auth_headers = headers.filter(|_| client.supports_auth());
    let guest_visitor = if !client.supports_auth() {
        visitor_data.filter(|vd| valid_visitor_data(vd))
    } else {
        None
    };
    if let Some(vd) = guest_visitor {
        body["context"]["client"]["visitorData"] = json!(vd);
    }
    let (client_name, client_version, user_agent) = client.client_headers();
    let extra = if matches!(client, PlayerClient::WebRemix) {
        None
    } else {
        Some((client.host_origin(), client_name, client_version, user_agent))
    };
    send_with_client(
        &HTTP,
        client.endpoint(),
        &body,
        call,
        deadline,
        auth_headers,
        extra,
        guest_visitor,
    )
}

pub(super) fn catalog(
    target: Endpoint<'_>,
    mut body: Value,
    headers: Option<&ureq::http::HeaderMap>,
    call: &CatalogCall,
    deadline: Instant,
) -> Result<Value, Failure> {
    body["context"] = context();
    let endpoint = match target {
        Endpoint::Account => url(ACCOUNT, None),
        Endpoint::Write(path) => {
            if headers.is_none() {
                return Err(Failure::Stop(super::super::YOUTUBE_SESSION_EXPIRED.into()));
            }
            url(&format!("{ORIGIN}/youtubei/v1/{path}?alt=json"), None)
        }
        Endpoint::Playback => url(concat!(
            "https://music.youtube.com/youtubei/v1/player?alt=json&fields=",
            "responseContext(mainAppWebResponseContext(loggedOut)),videoDetails(videoId,isLiveContent),",
            "playabilityStatus(status),playerConfig(audioConfig),streamingData"
        ),None),
        Endpoint::History => {
            if headers.is_none() {
                return Err(Failure::Stop(super::super::YOUTUBE_SESSION_EXPIRED.into()));
            }
            url("https://music.youtube.com/youtubei/v1/player?alt=json&fields=responseContext(mainAppWebResponseContext(loggedOut)),videoDetails(videoId),playabilityStatus(status),playbackTracking(videostatsPlaybackUrl(baseUrl))",None)
        }
        Endpoint::TrackPanel => url(ENDPOINT,None),
        Endpoint::Radio(cursor) => url(ENDPOINT, cursor),
        Endpoint::Lyrics => {
            body["context"]["client"]["clientName"] = json!("ANDROID_MUSIC");
            body["context"]["client"]["clientVersion"] = json!("7.21.50");
            url(BROWSE, None)
        }
        Endpoint::TrackDetails=>url("https://music.youtube.com/youtubei/v1/player?alt=json&fields=responseContext(mainAppWebResponseContext(loggedOut)),videoDetails(videoId,title,author,channelId,musicVideoType,lengthSeconds,thumbnail)",None),
        Endpoint::Suggestions => url(SUGGESTIONS, None),
        Endpoint::Search(cursor) | Endpoint::Browse(cursor) => {
            if cursor
                .is_some_and(|s| s.is_empty() || s.len() > 16384 || s.chars().any(char::is_control))
            {
                return Err(Failure::Stop("Invalid YouTube Music cursor".into()));
            }
            url(
                if matches!(target, Endpoint::Search(_)) {
                    SEARCH
                } else {
                    BROWSE
                },
                cursor,
            )
        }
    };
    send(&HTTP, endpoint, &body, call, deadline, headers)
}

fn response_status(status: u16, expected: u16, signed: bool) -> Result<(), Failure> {
    match status {
        code if code == expected => {}
        400 | 404 if expected == 200 => return Err(Failure::Playlist),
        401 if signed => return Err(Failure::Stop(super::super::YOUTUBE_SESSION_EXPIRED.into())),
        429 => return Err(Failure::Stop("rate_limited".into())),
        code => return Err(Failure::Stop(format!("YouTube Music: HTTP {code}"))),
    }

    Ok(())
}

fn check_deadline(call: &CatalogCall, deadline: Instant) -> Result<(), String> {
    check_call(call)?;
    if Instant::now() >= deadline {
        return Err(TIMED_OUT.to_string());
    }
    Ok(())
}

pub(super) fn submit_history(
    endpoint: Url,
    headers: &ureq::http::HeaderMap,
    call: &CatalogCall,
    deadline: Instant,
) -> Result<(), Failure> {
    check_deadline(call, deadline).map_err(Failure::Stop)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let mut request = HTTP
        .get(endpoint.as_str())
        .config()
        .timeout_global(Some(remaining.min(Duration::from_secs(8))))
        .timeout_connect(Some(remaining.min(Duration::from_secs(5))))
        .build()
        .header("Origin", ORIGIN);
    for (name, value) in headers {
        request = request.header(name, value.clone());
    }
    let response = request
        .call()
        .map_err(|_| Failure::Stop(UNAVAILABLE.into()))?;
    check_deadline(call, deadline).map_err(Failure::Stop)?;
    response_status(response.status().as_u16(), 204, true)
}

fn send(
    agent: &ureq::Agent,
    endpoint: Url,
    body: &Value,
    call: &CatalogCall,
    deadline: Instant,
    headers: Option<&ureq::http::HeaderMap>,
) -> Result<Value, Failure> {
    send_with_client(agent, endpoint, body, call, deadline, headers, None, None)
}

fn send_with_client(
    agent: &ureq::Agent,
    endpoint: Url,
    body: &Value,
    call: &CatalogCall,
    deadline: Instant,
    headers: Option<&ureq::http::HeaderMap>,
    client_override: Option<(&'static str, &'static str, &'static str, &'static str)>,
    visitor_data: Option<&str>,
) -> Result<Value, Failure> {
    let check = || check_deadline(call, deadline);
    check().map_err(Failure::Stop)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let payload = serde_json::to_vec(body).map_err(|_| Failure::Format)?;
    let origin = client_override.map_or(ORIGIN, |(o, _, _, _)| o);
    let mut request = agent
        .post(endpoint.as_str())
        .config()
        .timeout_global(Some(remaining.min(Duration::from_secs(12))))
        .timeout_connect(Some(remaining.min(Duration::from_secs(5))))
        .timeout_recv_body(Some(remaining.min(Duration::from_secs(8))))
        .build()
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("Origin", origin);
    if let Some((_, name, version, ua)) = client_override {
        request = request
            .header("X-YouTube-Client-Name", name)
            .header("X-YouTube-Client-Version", version);
        if headers.is_none() {
            request = request.header("User-Agent", ua);
        }
    }
    if let Some(vd) = visitor_data {
        request = request.header("X-Goog-Visitor-Id", vd);
    }
    if let Some(headers) = headers {
        for (name, value) in headers {
            if client_override.is_some() && name == "x-origin" {
                request = request.header("x-origin", origin);
            } else {
                request = request.header(name, value.clone());
            }
        }
    } else if client_override.is_none() {
        request = request.header("User-Agent", "GoyMusic-Native/catalog");
    }
    let mut response = request
        .send(payload.as_slice())
        .map_err(|_| Failure::Stop(UNAVAILABLE.into()))?;
    check().map_err(Failure::Stop)?;
    if response.status().as_u16() == 429 && endpoint.path() == "/youtubei/v1/player" {
        super::playback::rate_limited(response.headers());
    }
    response_status(response.status().as_u16(), 200, headers.is_some())?;
    let bytes = read_catalog_body(
        response.body_mut(),
        if headers.is_some() {
            16 * 1024 * 1024
        } else {
            8 * 1024 * 1024
        },
        check,
        "Incomplete YouTube Music",
    )
    .map_err(Failure::Stop)?;
    serde_json::from_slice(&bytes).map_err(|_| Failure::Format)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_is_encoded_once_without_changing_query_structure() {
        for (raw, expected) in [("a%3D%2B", "a=+"), ("+/&k=1", "+/&k=1"), ("x%25y", "x%y")] {
            let url = url(ENDPOINT, Some(raw));
            let pairs: Vec<_> = url.query_pairs().collect();
            assert_eq!(pairs.len(), 3);
            assert_eq!(pairs[1].0, "ctoken");
            assert_eq!(pairs[2].0, "continuation");
            assert_eq!(pairs[1].1, expected);
            assert_eq!(pairs[2].1, expected);
        }
    }

    #[test]
    fn only_web_remix_and_tv_clients_accept_account_auth() {
        assert!(PlayerClient::WebRemix.supports_auth());
        assert!(PlayerClient::TvHtml5.supports_auth());
        assert!(!PlayerClient::VisionOs.supports_auth());
        assert!(!PlayerClient::AndroidVr.supports_auth());
        assert!(!PlayerClient::Ios.supports_auth());
    }

    #[test]
    fn visitor_data_validation_accepts_compact_ascii_tokens_only() {
        assert!(valid_visitor_data("Cgt2aXNpdG9yX3Rva2VuMTIz%3D%3D"));
        assert!(valid_visitor_data(&"v".repeat(556)));
        assert!(!valid_visitor_data(""));
        assert!(!valid_visitor_data("has space"));
        assert!(!valid_visitor_data("bad\r\nheader"));
        assert!(!valid_visitor_data(&"a".repeat(2049)));
    }
}
