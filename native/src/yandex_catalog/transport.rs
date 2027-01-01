use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::http::{HeaderValue, Request};
use url::Url;

use super::super::{check_call, read_catalog_body, CatalogCall};
use super::{Api, Data, Payload, BAD_RESPONSE};

const ORIGIN: &str = "https://api.music.yandex.net";
const BAD_URL: &str = "Invalid Yandex Music path";
const TIMEOUT: &str = "Yandex Music timed out";
pub(super) const EXPIRED: &str = "Yandex Music authorization expired";
static AGENT: OnceLock<ureq::Agent> = OnceLock::new();

pub(super) struct Transport<'a> {
    pub call: &'a CatalogCall,
    pub deadline: Instant,
}

impl Transport<'_> {
    pub fn remaining(&self) -> Result<Duration, String> {
        check_call(self.call)?;
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| TIMEOUT.into())
    }

    pub fn send(&self, token: &str, path: &str, query: &[(&str, &str)], body: Payload<'_>) -> Data {
        let metadata = matches!(body, Payload::DownloadMetadata);
        let plain = matches!(body, Payload::PlainDownload);
        let url = if metadata {
            metadata_url(path)?
        } else {
            endpoint(path, query)?
        };
        let mut req = Request::builder()
            .uri(url.as_str())
            .header("Accept", "application/json")
            .header("Accept-Language", "ru");
        let authorized = !metadata || url.host_str() == Some("api.music.yandex.net");
        if authorized {
            if token.is_empty()
                || token.len() > 8192
                || !token.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err(EXPIRED.into());
            }
            let mut auth = HeaderValue::try_from(format!("OAuth {token}")).map_err(|_| EXPIRED)?;
            auth.set_sensitive(true);
            req = req.header("Authorization", auth);
        }
        // Без клиентского заголовка Яндекс обычно возвращает прямую ссылку на хранилище.
        if !plain && !metadata {
            req = req.header("X-Yandex-Music-Client", "YandexMusicAndroid/24023621");
        }
        let text = match body {
            Payload::Get | Payload::PlainDownload | Payload::DownloadMetadata => String::new(),
            Payload::Form(data) => {
                req = req
                    .method("POST")
                    .header("Content-Type", "application/x-www-form-urlencoded");
                url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(data.iter().copied())
                    .finish()
            }
            Payload::Json(data) => {
                req = req
                    .method("POST")
                    .header("Content-Type", "application/json");
                data.to_string()
            }
        };
        let request = req.body(text).map_err(|_| BAD_URL)?;
        let agent = AGENT.get_or_init(crate::sc_likes::agent);
        let timeout = self.remaining()?.min(Duration::from_secs(15));
        let request = agent
            .configure_request(request)
            .timeout_global(Some(timeout))
            .timeout_connect(Some(timeout.min(Duration::from_secs(5))))
            .timeout_recv_body(Some(timeout.min(Duration::from_secs(10))))
            .build();
        let response = agent.run(request);
        self.remaining()?;
        let mut response = response.map_err(|_| "Yandex Music connection failed")?;
        match response.status().as_u16() {
            200 => {}
            401 if authorized => return Err(EXPIRED.into()),
            429 => return Err("rate_limited".into()),
            code => return Err(format!("Yandex Music HTTP {code}")),
        }
        if !metadata && path.ends_with("/feedback") {
            return Ok(Value::Null);
        }
        let bytes = read_catalog_body(
            response.body_mut(),
            if metadata || plain {
                64 * 1024
            } else {
                16 * 1024 * 1024
            },
            || self.remaining().map(|_| ()),
            "Incomplete Yandex Music response",
        )?;
        let mut root: Value = serde_json::from_slice(&bytes).map_err(|_| BAD_RESPONSE)?;
        if root.get("error").is_some_and(|e| !e.is_null()) {
            return Err(BAD_RESPONSE.into());
        }
        if metadata {
            return Ok(root);
        }
        root.get_mut("result")
            .map(Value::take)
            .ok_or_else(|| BAD_RESPONSE.into())
    }
}

fn metadata_url(raw: &str) -> Result<Url, String> {
    if !crate::progressive::yandex_url(raw) {
        return Err(BAD_URL.into());
    }
    let mut url = Url::parse(raw).map_err(|_| BAD_URL)?;
    // Сохраняем исходную кодировку остальных параметров подписанного адреса.
    if let Some(query) = url.query() {
        let kept = query
            .split('&')
            .filter(|pair| {
                !pair.is_empty()
                    && !url::form_urlencoded::parse(pair.as_bytes()).any(|(key, _)| key == "format")
            })
            .collect::<Vec<_>>()
            .join("&");
        url.set_query((!kept.is_empty()).then_some(&kept));
    }
    url.query_pairs_mut().append_pair("format", "json");
    Ok(url)
}

fn endpoint(path: &str, query: &[(&str, &str)]) -> Result<Url, String> {
    if !path.starts_with('/')
        || path.len() > 1024
        || path[1..].split('/').any(|p| {
            p.is_empty()
                || matches!(p, "." | "..")
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-' | b'.'))
        })
    {
        return Err(BAD_URL.into());
    }
    let mut url = Url::parse(&format!("{ORIGIN}{path}")).map_err(|_| BAD_URL)?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query.iter().copied());
    }
    Ok(url)
}

pub(super) struct Client<'a> {
    pub transport: &'a Transport<'a>,
    pub token: &'a str,
}
impl Api for Client<'_> {
    fn request(&self, path: &str, query: &[(&str, &str)], body: Payload<'_>) -> Data {
        self.transport.send(self.token, path, query, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_format_is_unique_and_keeps_query_bytes() {
        let url =
            metadata_url("https://mds.storage.yandex.net/info?a=%2f+%20&format=xml&format=json")
                .unwrap();
        assert_eq!(url.query(), Some("a=%2f+%20&format=json"));
        assert!(metadata_url("https://api.music.yandex.net/account/status").is_err());
        assert!(metadata_url("https://api.music.yandex.net/download-info/abc").is_ok());
        assert!(metadata_url("https://example.googlevideo.com/download-info/abc").is_err());
    }
    #[test]
    fn only_a_fixed_origin_and_encoded_arguments() {
        for p in [
            "//other/path",
            "/../account",
            "/a%2fb",
            "/a?b",
            "/a#x",
            "/a\\b",
            "https://other.invalid",
            "/",
        ] {
            assert!(endpoint(p, &[]).is_err());
        }
        let url = endpoint(
            "/rotor/station/user:onyourwave/tracks",
            &[("text", "тест & ?/")],
        )
        .unwrap();
        assert_eq!(url.origin().ascii_serialization(), ORIGIN);
        assert_eq!(url.query_pairs().count(), 1);
        assert_eq!(url.query_pairs().next().unwrap().1, "тест & ?/");
    }
}
