use serde_json::{json, Value};

pub(super) fn id(raw: &Value) -> Option<String> {
    match raw {
        Value::Number(n) => n.as_u64().filter(|&v| v > 0).map(|v| v.to_string()),
        Value::String(s)
            if s.len() <= 20
                && !s.is_empty()
                && !s.starts_with('0')
                && s.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Some(s.clone())
        }
        _ => None,
    }
}

fn is_valid_host(host: &str) -> bool {
    host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn cover_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let rest = if s
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        &s[8..]
    } else if let Some(rest) = s.strip_prefix("//") {
        rest
    } else if s.starts_with('/') {
        return None;
    } else {
        s
    };
    let (host, path) = rest.split_once('/')?;
    if path.is_empty() || !is_valid_host(host) {
        return None;
    }
    Some(format!("https://{host}/{}", path.replace("%%", "400x400")))
}

pub(super) fn thumbnail(raw: &str) -> String {
    cover_url(raw.strip_prefix("http://").unwrap_or(raw)).unwrap_or_default()
}

pub(super) fn artists(raw: &Value) -> (Vec<&str>, Vec<String>) {
    raw["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            (
                a["name"].as_str().unwrap_or_default(),
                id(&a["id"]).unwrap_or_default(),
            )
        })
        .unzip()
}

fn r128_loudness(raw: &Value) -> Option<f64> {
    let r128 = raw.get("r128")?;
    let i = r128
        .get("i")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())?;
    // Цель -14 LUFS. При усилении не даем пикам выйти выше -1 dBTP.
    let mut loudness = i + 14.0;
    if loudness < 0.0 {
        if let Some(tp) = r128
            .get("tp")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        {
            loudness = loudness.max(tp + 1.0);
        }
    }
    Some(loudness)
}

struct TrackFields<'a> {
    track_id: String,
    title: &'a str,
    artist_names: Vec<&'a str>,
    artist_ids: Vec<String>,
    album_id: Option<String>,
    album: &'a str,
    thumb: String,
    available: Option<bool>,
    duration: u64,
}

fn fields(raw: &Value) -> Option<TrackFields<'_>> {
    let track_id = raw.get("id").and_then(id)?;
    let (artist_names, artist_ids) = artists(raw);
    let album = raw
        .get("albums")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let album_id = album.and_then(|a| a.get("id")).and_then(id);

    // У треков из волны coverUri часто пустой, поэтому берем обложку альбома.
    let thumb = [
        raw.get("coverUri"),
        raw.get("ogImage"),
        album.and_then(|a| a.get("coverUri")),
        album.and_then(|a| a.get("ogImage")),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .find_map(cover_url)
    .unwrap_or_default();

    let duration = raw
        .get("durationMs")
        .and_then(|v| {
            v.as_u64().or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0)
                    .map(|f| f as u64)
            })
        })
        .unwrap_or(0)
        / 1000;

    Some(TrackFields {
        track_id,
        title: raw.get("title").and_then(Value::as_str).unwrap_or(""),
        artist_names,
        artist_ids,
        album_id,
        album: album
            .and_then(|a| a.get("title"))
            .and_then(Value::as_str)
            .unwrap_or(""),
        thumb,
        available: raw.get("available").and_then(Value::as_bool),
        duration,
    })
}

pub(super) fn entity(raw: &Value) -> Option<super::super::EntityTrack> {
    use super::super::{format_sc_duration, YandexCollectionTrack};
    let row = fields(raw)?;
    YandexCollectionTrack {
        yandex_id: row.track_id,
        title: row.title.to_owned(),
        artist: row.artist_names.first().map(|name| (*name).to_owned()),
        artist_id: None,
        artists: row
            .artist_names
            .into_iter()
            .map(|name| Some(name.to_owned()))
            .collect(),
        artist_ids: row.artist_ids.into_iter().map(Some).collect(),
        duration: format_sc_duration(row.duration as f64),
        thumb_url: Some(row.thumb),
        album: Some(row.album.to_owned()),
        album_id: row.album_id,
        is_available: row.available,
    }
    .into_entity_track()
}

pub(super) fn track(raw: &Value) -> Option<Value> {
    let TrackFields {
        track_id,
        title,
        artist_names,
        artist_ids,
        album_id,
        album,
        thumb,
        available,
        duration,
    } = fields(raw)?;
    let url = album_id
        .as_deref()
        .map(|aid| format!("https://music.yandex.ru/album/{aid}/track/{track_id}"))
        .unwrap_or_default();

    Some(json!({
        "yandexId": track_id,
        "isAvailable": available,
        "title": title,
        "artist": artist_names.first().copied().unwrap_or_default(),
        "artistId": artist_ids.first().filter(|v|!v.is_empty()),
        "duration": duration,
        "thumbUrl": thumb,
        "source": "yandex",
        "album": album,
        "albumId": album_id,
        "url": url,
        "loudness": r128_loudness(raw),
        "best": raw.get("best").and_then(Value::as_bool).unwrap_or(false),
        "artists": artist_names,
        "artistIds": artist_ids,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_accepts_positive_int_and_decimal_string_equivalently() {
        assert_eq!(id(&json!(43127)), Some("43127".into()));
        assert_eq!(id(&json!("43127")), Some("43127".into()));
        assert_eq!(id(&json!(1)), Some("1".into()));
        assert_eq!(id(&json!("1")), Some("1".into()));
    }

    #[test]
    fn id_rejects_bad_values() {
        for bad in [
            json!(0),
            json!("0"),
            json!("00"),
            json!("0123"),
            json!(-5),
            json!("-5"),
            json!("+5"),
            json!(""),
            json!(" 123 "),
            json!("123:456"),
            json!("123abc"),
            json!("../123"),
            json!(12.5),
            json!(12.0),
            json!(true),
            json!(null),
            json!([]),
            json!({}),
        ] {
            assert_eq!(id(&bad), None, "expected None for {bad}");
        }
    }

    #[test]
    fn track_converts_full_camel_case_payload() {
        let raw = json!({
            "id": "123456",
            "available": true,
            "title": "Test Track",
            "durationMs": 215900,
            "coverUri": "avatars.yandex.net/get-music-content/1/abc/%%",
            "best": true,
            "r128": { "i": -8.5, "tp": -0.2 },
            "artists": [
                { "id": 10, "name": "Artist One" },
                { "id": "20", "name": "Artist Two" }
            ],
            "albums": [
                { "id": 555, "title": "Main Album", "coverUri": "avatars.yandex.net/album/%%" }
            ]
        });

        let out = track(&raw).expect("valid track");
        assert_eq!(out["yandexId"], "123456");
        assert_eq!(out["isAvailable"], true);
        assert_eq!(out["title"], "Test Track");
        assert_eq!(out["artist"], "Artist One");
        assert_eq!(out["artistId"], "10");
        assert_eq!(out["duration"], 215);
        assert_eq!(
            out["thumbUrl"],
            "https://avatars.yandex.net/get-music-content/1/abc/400x400"
        );
        assert_eq!(out["source"], "yandex");
        assert_eq!(out["album"], "Main Album");
        assert_eq!(out["albumId"], "555");
        assert_eq!(out["url"], "https://music.yandex.ru/album/555/track/123456");
        assert!((out["loudness"].as_f64().unwrap() - 5.5).abs() < 1e-9);
        assert_eq!(out["best"], true);
        assert_eq!(out["artists"], json!(["Artist One", "Artist Two"]));
        assert_eq!(out["artistIds"], json!(["10", "20"]));
    }

    #[test]
    fn track_rejects_missing_or_bad_id() {
        assert_eq!(track(&json!({})), None);
        assert_eq!(track(&json!({ "id": 0 })), None);
        assert_eq!(track(&json!({ "id": -1 })), None);
        assert_eq!(track(&json!({ "id": "123:456" })), None);
        assert_eq!(track(&json!("not-an-object")), None);
    }

    #[test]
    fn track_cover_uri_forms_fallback_and_validation() {
        let proto_rel = track(&json!({
            "id": 1,
            "coverUri": "//avatars.yandex.net/a/%%"
        }))
        .unwrap();
        assert_eq!(
            proto_rel["thumbUrl"],
            "https://avatars.yandex.net/a/400x400"
        );

        let https_cover = track(&json!({
            "id": 2,
            "coverUri": "HTTPS://avatars.yandex.net/b/%%"
        }))
        .unwrap();
        assert_eq!(
            https_cover["thumbUrl"],
            "https://avatars.yandex.net/b/400x400"
        );

        let album_fallback = track(&json!({
            "id": 3,
            "coverUri": "http://avatars.yandex.net/insecure/%%",
            "ogImage": "javascript:alert(1)",
            "albums": [{ "id": 9, "ogImage": "avatars.yandex.net/album/%%" }]
        }))
        .unwrap();
        assert_eq!(
            album_fallback["thumbUrl"],
            "https://avatars.yandex.net/album/400x400"
        );

        for bad_uri in [
            "",
            "http://avatars.yandex.net/a/%%",
            "ftp://avatars.yandex.net/a/%%",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:image/png;base64,AAA",
            "/relative/path/%%",
            "///avatars.yandex.net/a/%%",
            "relative/path/%%",
            "avatars.yandex.net",
            "avatars.yandex.net/",
            "user@avatars.yandex.net/a/%%",
            "avatars.yandex.net/a b/%%",
            "привет/мир/%%",
        ] {
            let t = track(&json!({ "id": 4, "coverUri": bad_uri })).unwrap();
            assert_eq!(t["thumbUrl"], "", "expected empty thumbUrl for {bad_uri}");
        }
    }

    #[test]
    fn track_r128_loudness_cases() {
        let clamped = track(&json!({
            "id": 1,
            "r128": { "i": -20.0, "tp": -2.0 }
        }))
        .unwrap();
        assert!((clamped["loudness"].as_f64().unwrap() - (-1.0)).abs() < 1e-9);

        let with_headroom = track(&json!({
            "id": 2,
            "r128": { "i": -20.0, "tp": -8.0 }
        }))
        .unwrap();
        assert!((with_headroom["loudness"].as_f64().unwrap() - (-6.0)).abs() < 1e-9);

        let no_tp = track(&json!({
            "id": 3,
            "r128": { "i": -18.0 }
        }))
        .unwrap();
        assert!((no_tp["loudness"].as_f64().unwrap() - (-4.0)).abs() < 1e-9);

        let missing_r128 = track(&json!({ "id": 4 })).unwrap();
        assert_eq!(missing_r128["loudness"], Value::Null);
    }

    #[test]
    fn track_handles_sparse_and_non_bool_fields() {
        let sparse = track(&json!({
            "id": 77,
            "available": "yes",
            "albums": [{ "id": 0, "title": null }]
        }))
        .unwrap();

        assert_eq!(sparse["yandexId"], "77");
        assert_eq!(sparse["isAvailable"], Value::Null);
        assert_eq!(sparse["title"], "");
        assert_eq!(sparse["artist"], "");
        assert_eq!(sparse["artistId"], Value::Null);
        assert_eq!(sparse["duration"], 0);
        assert_eq!(sparse["thumbUrl"], "");
        assert_eq!(sparse["album"], "");
        assert_eq!(sparse["albumId"], Value::Null);
        assert_eq!(sparse["url"], "");
        assert_eq!(sparse["loudness"], Value::Null);
        assert_eq!(sparse["best"], false);
        assert_eq!(sparse["artists"], json!([]));
        assert_eq!(sparse["artistIds"], json!([]));
    }
}
