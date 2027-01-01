use super::{array, yandex_numeric_id, Api, Payload, Value, BAD_RESPONSE};

const UNAVAILABLE: &str = "Yandex Music stream unavailable";

pub(super) fn resolve(api: &dyn Api, id: &str) -> Result<String, String> {
    let id = yandex_numeric_id(id).ok_or("Invalid Yandex Music track ID")?;
    let path = format!("/tracks/{id}/download-info");
    let attempt = |body| {
        let options = api.request(&path, &[], body)?;
        let info = best(array(&options)?).ok_or(UNAVAILABLE)?;
        let data = api.request(info, &[], Payload::DownloadMetadata)?;
        media_url(&data).ok_or_else(|| BAD_RESPONSE.to_owned())
    };
    match attempt(Payload::PlainDownload) {
        Err(err)
            if matches!(
                err.as_str(),
                UNAVAILABLE
                    | BAD_RESPONSE
                    | "Yandex Music connection failed"
                    | "Yandex Music HTTP 403"
                    | "Yandex Music HTTP 404"
                    | "Yandex Music HTTP 401"
            ) =>
        {
            attempt(Payload::Get)
        }
        result => result,
    }
}

fn media_url(data: &Value) -> Option<String> {
    let host = data["host"].as_str()?;
    let path = data["path"].as_str()?.strip_prefix('/')?;
    let ts = data["ts"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| data["ts"].as_u64().map(|t| t.to_string()))?;
    if ts.is_empty() || ts.len() > 64 || !ts.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let s = data["s"].as_str()?;
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        || path.is_empty()
        || path.len() > 8192
        || s.is_empty()
        || s.len() > 2048
        || path.split('/').any(|p| matches!(p, "." | ".."))
        || path.contains(['?', '#', '\\'])
        || path.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return None;
    }
    // Формат адреса загрузки стандартного клиента Яндекс Музыки.
    let prefix = "XGRlBW9FXlekgbPrRHuSiA";
    let digest = md5::compute(format!("{prefix}{path}{s}"));
    let url = format!("https://{host}/get-mp3/{digest:x}/{ts}/{path}");
    crate::progressive::yandex_url(&url).then_some(url)
}

fn best(rows: &[Value]) -> Option<&str> {
    let mut picked: Option<(bool, u64, &str)> = None;
    for item in rows {
        let Some(row) = item.as_object() else {
            continue;
        };
        let Some(url) = row
            .get("downloadInfoUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| !u.is_empty())
        else {
            continue;
        };
        let Some(rate) = (match row.get("bitrateInKbps") {
            None | Some(Value::Null) => Some(0),
            Some(Value::Number(n)) => n.as_u64(),
            _ => None,
        }) else {
            continue;
        };
        let mp3 = row.get("codec").and_then(Value::as_str) == Some("mp3");
        if picked.is_none_or(|(p_mp3, p_rate, _)| (mp3, rate) > (p_mp3, p_rate)) {
            picked = Some((mp3, rate, url));
        }
    }
    picked.map(|(_, _, url)| url)
}

#[cfg(test)]
mod tests {

    #[test]
    fn opaque_timestamp_and_untrusted_fields() {
        let data = json!({"host":"mds.storage.yandex.net","path":"/abc/def","ts":"000012ef","s":"fixture"});
        let url = super::media_url(&data).unwrap();
        assert!(url.ends_with("/000012ef/abc/def"));
        let mut numeric = data.clone();
        numeric["ts"] = json!(123);
        assert!(super::media_url(&numeric)
            .unwrap()
            .ends_with("/123/abc/def"));
        for (k, v) in [
            ("host", "mds.storage.yandex.net@evil.example"),
            ("host", "evil.example"),
            ("host", "music.youtube.com"),
            ("host", "mds.storage.yandex.net/path"),
            ("path", "no-slash"),
            ("path", "/../oops"),
            ("path", "/a\r\n"),
            ("ts", "../abc"),
            ("s", ""),
        ] {
            let mut bad = data.clone();
            bad[k] = json!(v);
            assert!(super::media_url(&bad).is_none());
        }
    }

    #[test]
    fn fallback_only_for_unavailable_download_info() {
        use super::{Api, Payload};
        use std::cell::Cell;
        struct Fake<'a>(&'a str, Cell<usize>);
        impl Api for Fake<'_> {
            fn request(
                &self,
                path: &str,
                _: &[(&str, &str)],
                payload: Payload<'_>,
            ) -> Result<serde_json::Value, String> {
                self.1.set(self.1.get() + 1);
                match payload {
                    Payload::PlainDownload => {
                        assert_eq!(path, "/tracks/17/download-info");
                        Err(self.0.into())
                    }
                    Payload::Get => {
                        Ok(json!([{"downloadInfoUrl":"https://mds.storage.yandex.net/info"}]))
                    }
                    Payload::DownloadMetadata => {
                        assert_eq!(path, "https://mds.storage.yandex.net/info");
                        Ok(
                            json!({"host":"mds.storage.yandex.net","path":"/abc/def","ts":"000012ef","s":"fixture"}),
                        )
                    }
                    _ => unreachable!(),
                }
            }
        }
        let api = Fake("Yandex Music HTTP 403", Cell::new(0));
        assert!(super::resolve(&api, "../17").is_err());
        assert!(super::resolve(&api, "17").is_ok());
        assert_eq!(api.1.get(), 3);
        for err in [
            "rate_limited",
            super::super::transport::EXPIRED,
            "cancelled",
            "Yandex Music timed out",
            "Invalid Yandex Music path",
        ] {
            let api = Fake(err, Cell::new(0));
            assert_eq!(super::resolve(&api, "17").unwrap_err(), err);
            assert_eq!(api.1.get(), 1);
        }
    }

    use super::best;
    use serde_json::json;

    #[test]
    fn prefers_mp3_and_highest_bitrate_stably() {
        let rows = [
            json!({"codec": "flac", "bitrateInKbps": 1000, "downloadInfoUrl": "u-flac"}),
            json!({"codec": "mp3", "bitrateInKbps": 192, "downloadInfoUrl": "u-192"}),
            json!({"codec": "mp3", "bitrateInKbps": 320, "downloadInfoUrl": "u-320-a"}),
            json!({"codec": "mp3", "bitrateInKbps": 320, "downloadInfoUrl": "u-320-b"}),
        ];
        assert_eq!(best(&rows), Some("u-320-a"));
        assert_eq!(
            best(&[
                json!({"codec": "aac", "bitrateInKbps": 320, "downloadInfoUrl": "u-aac"}),
                json!({"codec": "mp3", "downloadInfoUrl": "u-mp3-0"}),
            ]),
            Some("u-mp3-0")
        );
    }

    #[test]
    fn rejects_invalid_rows_and_rates() {
        let rows = [
            json!(null),
            json!("bad"),
            json!(42),
            json!({"codec": "mp3", "bitrateInKbps": 320, "downloadInfoUrl": "  "}),
            json!({"codec": "mp3", "bitrateInKbps": -64, "downloadInfoUrl": "u-neg"}),
            json!({"codec": "mp3", "bitrateInKbps": 128.5, "downloadInfoUrl": "u-flt"}),
            json!({"codec": "mp3", "bitrateInKbps": "320", "downloadInfoUrl": "u-str"}),
            json!({"codec": "aac", "bitrateInKbps": null, "downloadInfoUrl": "u-null"}),
            json!({"codec": "aac", "downloadInfoUrl": "u-miss"}),
        ];
        assert_eq!(best(&rows), Some("u-null"));
        assert_eq!(
            best(&[json!({"codec": "aac", "bitrateInKbps": 192, "downloadInfoUrl": "raw"})]),
            Some("raw")
        );
        assert_eq!(best(&[]), None);
    }
}
