use super::{Read, Reply, RpcResult, Value};
use crate::sc_likes;
use std::time::{SystemTime, UNIX_EPOCH};

const INVALID: &str = "Invalid SoundCloud track";
const BAD_URL: &str = "Invalid SoundCloud stream location";
const UNAVAILABLE: &str = "Full SoundCloud stream unavailable";

fn component(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn api_path(raw: &str, urn: &str, protocol: &str) -> Option<String> {
    let path = raw.strip_prefix("https://api-v2.soundcloud.com/media/")?;
    if path.len() > 2048 || path.contains(['\\', '?', '#']) {
        return None;
    }
    let (owner, tail) = path.split_once('/')?;
    if percent_encoding::percent_decode_str(owner)
        .decode_utf8()
        .ok()?
        != urn
    {
        return None;
    }
    let (key, rest) = tail.split_once('/')?;
    if !component(key) || rest.strip_prefix("stream/").unwrap_or(rest) != protocol {
        return None;
    }
    Some(format!("/media/{urn}/{tail}"))
}

fn rank_transcoding(proto: &str, mime: &str, preset: &str) -> u8 {
    let mime = mime.to_ascii_lowercase();
    let preset = preset.to_ascii_lowercase();

    // Адаптивный ABR и audio/mpegurl уходят в конец списка (на api-v2 часто дают 404).
    if mime == "audio/mpegurl" || preset.starts_with("abr_") {
        7
    } else if proto == "progressive" {
        if mime.contains("mpeg") {
            0
        } else {
            1
        }
    } else if proto == "hls" {
        if mime.contains("mp4") || preset.contains("aac") {
            if preset.contains("160") {
                2
            } else {
                3
            }
        } else if mime.contains("mpeg") || preset.contains("mp3") {
            4
        } else if mime.contains("ogg") || preset.contains("opus") {
            5
        } else {
            6
        }
    } else {
        6
    }
}

fn candidates(track: &Value, id: u64) -> Vec<(String, bool)> {
    if id == 0
        || track["id"].as_u64() != Some(id)
        || track.get("kind").is_some_and(|v| v != "track")
        || track["policy"] != "ALLOW"
        || track.get("access").is_some_and(|v| v != "playable")
        || track.get("streamable").is_some_and(|v| v != true)
    {
        return Vec::new();
    }
    let urn = format!("soundcloud:tracks:{id}");
    if track.get("urn").is_some_and(|v| v != &urn) {
        return Vec::new();
    }
    let Some(variants) = track
        .get("media")
        .and_then(|m| m.get("transcodings"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut ranked: Vec<(u8, String, bool)> = variants
        .iter()
        .filter_map(|row| {
            if row.get("snipped")?.as_bool()? {
                return None;
            }
            let fmt = row.get("format")?;
            let protocol = fmt.get("protocol")?.as_str()?;
            let mime = fmt.get("mime_type").map_or(Some(""), Value::as_str)?;
            let preset = row.get("preset").map_or(Some(""), Value::as_str)?;
            if !matches!(protocol, "hls" | "progressive") || sc_likes::is_preview(preset) {
                return None;
            }
            let path = api_path(row.get("url")?.as_str()?, &urn, protocol)?;
            Some((
                rank_transcoding(protocol, mime, preset),
                path,
                protocol == "hls",
            ))
        })
        .collect();
    ranked.sort_by_key(|row| row.0);
    ranked.into_iter().map(|(_, path, hls)| (path, hls)).collect()
}

#[cfg(test)]
fn choose(track: &Value, id: u64) -> Option<(String, bool)> {
    candidates(track, id).into_iter().next()
}

pub(super) fn resolve(api: &dyn Read, track_id: &str) -> RpcResult {
    if !api.authorized() {
        return Err(crate::sc_auth::UNAUTHORIZED.into());
    }
    let (track, expected) = if let Some(value) = track_id.strip_prefix("soundcloud:tracks:") {
        let n = value
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && n.to_string() == value)
            .ok_or(INVALID)?;
        (api.get(&format!("/tracks/{n}"), &[])?, Some(n))
    } else {
        let link = sc_likes::url_key(track_id).ok_or(INVALID)?;
        let url = url::Url::parse(&link).map_err(|_| INVALID)?;
        if !url.path().trim_start_matches('/').split('/').all(component) {
            return Err(INVALID.into());
        }
        (api.get("/resolve", &[("url", link)])?, None)
    };
    let id = track["id"]
        .as_u64()
        .filter(|&n| n > 0 && expected.is_none_or(|want| want == n))
        .ok_or("Invalid SoundCloud track response")?;
    let options = candidates(&track, id);
    if options.is_empty() {
        return Err(UNAVAILABLE.into());
    }
    let param = track["track_authorization"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| ("track_authorization", s.to_owned()));
    let mut last_err = BAD_URL.to_owned();
    let mut selected = None;
    for (path, hls) in options {
        let response = match api.get(&path, param.as_slice()) {
            Ok(resp) => resp,
            Err(err)
                if err == crate::sc_auth::UNAUTHORIZED || err == crate::catalog::CANCELLED =>
            {
                return Err(err);
            }
            Err(err) => {
                last_err = err;
                continue;
            }
        };
        let Some(raw) = response["url"].as_str().filter(|s| s.len() <= 16_384) else {
            last_err = BAD_URL.into();
            continue;
        };
        // В некоторых ответах перед параметром Policy отсутствует разделитель.
        let mut origin = raw.to_owned();
        if !origin.contains('?') {
            if let Some(at) = origin.find("Policy=") {
                origin.insert(at, '?');
            }
        }
        if !crate::progressive::soundcloud_url(&origin) {
            last_err = BAD_URL.into();
            continue;
        }
        selected = Some((origin, hls));
        break;
    }
    let Some((origin, hls)) = selected else {
        return Err(last_err);
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let expiry = crate::stream_expiry::expiry(&origin, now as i64, 210)
        .map(|t| t as u64)
        .unwrap_or(now);
    let url = crate::progressive::register_soundcloud(origin, hls).ok_or(BAD_URL)?;
    Ok(Reply {
        url: Some(url),
        stream_expires: Some(expiry),
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::choose;
    use serde_json::{json, Value};

    fn tc(url: &str, proto: &str, mime: &str, preset: &str, snipped: bool) -> Value {
        json!({
            "url": url,
            "preset": preset,
            "snipped": snipped,
            "format": {
                "protocol": proto,
                "mime_type": mime,
            }
        })
    }

    fn track(id: u64, transcodings: Vec<Value>) -> Value {
        json!({
            "id": id,
            "policy": "ALLOW",
            "media": { "transcodings": transcodings }
        })
    }

    fn option(key: &str, proto: &str, mime: &str, preset: &str) -> Value {
        tc(
            &format!(
                "https://api-v2.soundcloud.com/media/soundcloud:tracks:97/{key}/stream/{proto}"
            ),
            proto,
            mime,
            preset,
            false,
        )
    }

    #[test]
    fn ranking_is_stable_and_prefers_progressive_then_full_aac() {
        let mut rows = vec![
            option("abr", "hls", "audio/mpegurl", "abr_sq"),
            option("ogg", "hls", "audio/ogg", "opus"),
            option("mp3", "hls", "audio/mpeg", "mp3"),
            option("small", "hls", "audio/mp4", "aac_96k"),
            option("large", "hls", "audio/mp4", "aac_160k"),
            option("later", "hls", "audio/mp4", "aac_160k"),
            option("best", "progressive", "audio/mpeg", "mp3"),
        ];
        for (want, hls) in [
            ("best", false),
            ("large", true),
            ("large", true),
            ("small", true),
            ("mp3", true),
            ("ogg", true),
            ("abr", true),
        ] {
            let (path, is_hls) = choose(&track(97, rows.clone()), 97).unwrap();
            assert!(path.contains(&format!("/{want}/")));
            assert_eq!(is_hls, hls);
            rows.pop();
        }
    }

    #[test]
    fn full_authorized_track_is_required() {
        let row = option("full", "hls", "audio/mpeg", "mp3");
        let data = track(97, vec![row.clone()]);
        for (key, value) in [
            ("kind", json!("playlist")),
            ("id", json!("97")),
            ("urn", json!("soundcloud:tracks:98")),
            ("policy", json!("SNIP")),
            ("policy", Value::Null),
            ("access", json!("blocked")),
            ("access", Value::Null),
            ("streamable", Value::Null),
            ("streamable", json!(false)),
        ] {
            let mut bad = data.clone();
            bad[key] = value;
            assert!(choose(&bad, 97).is_none());
        }
        for (key, value) in [
            ("snipped", json!(true)),
            ("snipped", Value::Null),
            ("preset", json!("mp3_preview_0")),
            ("preset", json!("snipped")),
            ("format", Value::Null),
        ] {
            let mut bad = row.clone();
            bad[key] = value;
            assert!(choose(&track(97, vec![bad]), 97).is_none());
        }
        assert!(choose(&data, 98).is_none());
        assert!(choose(&data, 97).is_some());
    }

    #[test]
    fn endpoint_matches_track_and_protocol() {
        let mut row = option("full", "hls", "audio/mpeg", "mp3");
        let raw = row["url"].as_str().unwrap().to_string();
        row["url"] = json!(raw.replace(':', "%3A").replacen("https%3A", "https:", 1));
        assert!(choose(&track(97, vec![row.clone()]), 97).is_some());
        for value in [
            raw.replace("api-v2.", "user@api-v2."),
            raw.replace(".com/", ".com.example/"),
            raw.replace("97", "11"),
            raw.replace("stream/", "../"),
            raw.replace("full", "%2fother"),
            raw.replace("hls", "progressive"),
            format!("{raw}?other=true"),
            format!("{raw}#x"),
        ] {
            row["url"] = json!(value);
            assert!(choose(&track(97, vec![row.clone()]), 97).is_none());
        }
    }

    #[test]
    fn resolves_fallback_transcoding_when_primary_fails() {
        use super::{resolve, Read};
        struct Fake;
        impl Read for Fake {
            fn authorized(&self) -> bool {
                true
            }
            fn get(&self, path: &str, _: &[(&str, String)]) -> Result<Value, String> {
                match path {
                    "/tracks/97" => Ok(track(
                        97,
                        vec![
                            option("bad", "progressive", "audio/mpeg", "mp3"),
                            option("good", "hls", "audio/mp4", "aac_160k"),
                        ],
                    )),
                    p if p.contains("/bad/") => Err("HTTP 404".into()),
                    p if p.contains("/good/") => {
                        Ok(json!({ "url": "https://cf-hls-media.sndcdn.com/playlist/good.m3u8" }))
                    }
                    _ => Err("unexpected".into()),
                }
            }
            fn next(&self, _: &str) -> Result<Value, String> {
                unreachable!()
            }
        }
        let reply = resolve(&Fake, "soundcloud:tracks:97").unwrap();
        assert!(reply.url.is_some());
    }
}
