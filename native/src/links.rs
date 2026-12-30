use base64::{engine::general_purpose::URL_SAFE, Engine as _};
use serde_json::Value;
use url::Url;

const MAX_DEEP_LINK_BYTES: usize = 32 * 1024;
const MAX_METADATA_BYTES: usize = 16 * 1024;
const MAX_METADATA_BASE64_BYTES: usize = 4 * ((MAX_METADATA_BYTES + 2) / 3);
const MAX_TITLE_BYTES: usize = 1024;
const MAX_ARTIST_BYTES: usize = 256;
const MAX_ARTISTS: usize = 32;
const MAX_COVER_BYTES: usize = 2048;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const SHARE_TRACK_BASE: &str = "https://goymusic.vercel.app/track";

pub fn track_share_url(track: &crate::catalog::Track, album_id: Option<&str>) -> Option<String> {
    if !track.needs_catalog() {
        return None;
    }

    let id = track.id.as_str();
    if let Some(yandex_id) = id.strip_prefix("yandex:") {
        let album_id = album_id?;
        let album_id = album_id.strip_prefix("yandex:").unwrap_or(album_id);
        return (numeric_id(yandex_id) && numeric_id(album_id))
            .then(|| format!("https://music.yandex.ru/album/{album_id}/track/{yandex_id}"));
    }
    if !is_youtube_id(id) {
        return soundcloud_track_share_url(id);
    }

    let title = track.title.as_str();
    let artist = track.artist.as_str();
    let artwork = track.artwork.as_deref().filter(|url| {
        url.len() <= MAX_COVER_BYTES && !url.contains(['?', '#', '\\'])
            && !url.chars().any(|ch| ch.is_control() || ch.is_whitespace()) && allowed_cover(url)
    });
    let metadata = serde_json::json!({
        "t": if title.len() <= MAX_TITLE_BYTES { title } else { "" },
        "a": if artist.is_empty() || artist.len() > MAX_ARTIST_BYTES { Vec::new() } else { vec![artist] },
        "i": artwork.unwrap_or_default(),
    });
    let encoded = URL_SAFE.encode(serde_json::to_vec(&metadata).ok()?);
    Some(format!("{SHARE_TRACK_BASE}/{id}?m={encoded}"))
}

pub fn soundcloud_track_share_url(id: &str) -> Option<String> {
    let raw = id.strip_prefix("sc/").map_or_else(|| id.to_owned(), |path| format!("https://soundcloud.com/{path}"));
    let (authority, _) = raw.strip_prefix("https://")?.split_once('/')?;
    if !matches!(authority, "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com")
        || raw.contains('\\') || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let supplied = Url::parse(&raw).ok()?;
    if supplied.query_pairs().any(|(key, _)| key == "secret_token") {
        return None;
    }
    let normalized = crate::catalog::soundcloud_track_url(&raw)?;
    let url = Url::parse(&normalized).ok()?;
    let mut path = url.path_segments()?;
    let user = path.next()?;
    let track = path.next()?;
    (valid_sc_segment(user) && valid_sc_segment(track) && valid_route_end(&mut path))
        .then(|| format!("{SHARE_TRACK_BASE}/sc/{user}/{track}"))
}

fn numeric_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParsedDeepLink {
    Track(TrackDeepLink),
    Album { id: String },
}

#[derive(Debug, PartialEq, Eq)]
pub struct TrackDeepLink {
    pub id: String,
    pub source: TrackSource,
    pub title: String,
    pub artists: Vec<String>,
    pub thumb_url: String,
    pub sc_url: Option<String>,
    pub yandex_id: Option<String>,
    pub start_time: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSource {
    Youtube,
    Soundcloud,
    Yandex,
}

#[derive(Default)]
struct Metadata {
    title: String,
    artists: Vec<String>,
    thumb_url: Option<String>,
}

pub fn parse_deep_link(input: &str) -> Option<ParsedDeepLink> {
    if input.len() > MAX_DEEP_LINK_BYTES || has_userinfo(input) {
        return None;
    }
    let url = Url::parse(input).ok()?;
    if url.scheme() != "goymusic"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }

    let mut path = url.path_segments()?;
    match url.host_str()? {
        "track" => {
            let id = path.next()?;
            if id == "sc" {
                let user = path.next()?;
                let track = path.next()?;
                if !valid_route_end(&mut path)
                    || !valid_sc_segment(user)
                    || !valid_sc_segment(track)
                {
                    return None;
                }
                Some(ParsedDeepLink::Track(TrackDeepLink {
                    id: format!("sc/{user}/{track}"),
                    source: TrackSource::Soundcloud,
                    title: String::new(),
                    artists: Vec::new(),
                    thumb_url: String::new(),
                    sc_url: Some(format!("https://soundcloud.com/{user}/{track}")),
                    yandex_id: None,
                    start_time: None,
                }))
            } else {
                if !valid_route_end(&mut path) {
                    return None;
                }
                parse_track(id, &url)
            }
        }
        "album" => {
            let id = path.next()?;
            if id.is_empty() || !valid_route_end(&mut path) {
                return None;
            }
            Some(ParsedDeepLink::Album { id: id.to_owned() })
        }
        _ => None,
    }
}

fn parse_track(id: &str, url: &Url) -> Option<ParsedDeepLink> {
    let yandex_id = id.strip_prefix("yandex:").filter(|value| numeric_id(value));
    if yandex_id.is_none() && !is_youtube_id(id) {
        return None;
    }

    let mut encoded_meta = None;
    let mut raw_start = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "m" if encoded_meta.is_none() => encoded_meta = Some(value),
            "t" if raw_start.is_none() => raw_start = Some(value),
            _ => {}
        }
    }
    let metadata = decode_metadata(encoded_meta.as_deref());
    let start_time = raw_start.as_deref().and_then(parse_start_time);
    let source = if yandex_id.is_some() {
        TrackSource::Yandex
    } else {
        TrackSource::Youtube
    };
    let thumb_url = metadata.thumb_url.unwrap_or_else(|| {
        if source == TrackSource::Youtube {
            format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
        } else {
            String::new()
        }
    });

    Some(ParsedDeepLink::Track(TrackDeepLink {
        id: id.to_owned(),
        source,
        title: metadata.title,
        artists: metadata.artists,
        thumb_url,
        sc_url: None,
        yandex_id: yandex_id.map(str::to_owned),
        start_time,
    }))
}

fn valid_route_end<'a>(path: &mut impl Iterator<Item = &'a str>) -> bool {
    match path.next() {
        None => true,
        Some("") => path.next().is_none(),
        Some(_) => false,
    }
}

fn is_youtube_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn valid_sc_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn parse_start_time(value: &str) -> Option<u64> {
    let value = value.trim_matches(|character: char| {
        character.is_whitespace() || character == '\u{feff}'
    });
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'0' {
        let radix = match bytes[1] {
            b'x' | b'X' => Some(16),
            b'b' | b'B' => Some(2),
            b'o' | b'O' => Some(8),
            _ => None,
        };
        if let Some(radix) = radix {
            return parse_prefixed_start_time(&value[2..], radix);
        }
    }
    if !valid_js_decimal(bytes) {
        return None;
    }
    let seconds = value.parse::<f64>().ok()?;
    (seconds.is_finite()
        && seconds > 0.0
        && seconds <= MAX_SAFE_INTEGER as f64
        && seconds.fract() == 0.0)
        .then_some(seconds as u64)
}

fn parse_prefixed_start_time(digits: &str, radix: u32) -> Option<u64> {
    if digits.is_empty() {
        return None;
    }
    let mut seconds = 0_u64;
    for byte in digits.bytes() {
        let digit = (byte as char).to_digit(radix)? as u64;
        seconds = seconds.checked_mul(radix as u64)?.checked_add(digit)?;
        if seconds > MAX_SAFE_INTEGER {
            return None;
        }
    }
    (seconds > 0).then_some(seconds)
}

fn valid_js_decimal(bytes: &[u8]) -> bool {
    let mut position = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let mut digits = 0;
    while position < bytes.len() && bytes[position].is_ascii_digit() {
        position += 1;
        digits += 1;
    }
    if bytes.get(position) == Some(&b'.') {
        position += 1;
        while position < bytes.len() && bytes[position].is_ascii_digit() {
            position += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if matches!(bytes.get(position), Some(b'e' | b'E')) {
        position += 1;
        if matches!(bytes.get(position), Some(b'+' | b'-')) {
            position += 1;
        }
        let exponent_start = position;
        while position < bytes.len() && bytes[position].is_ascii_digit() {
            position += 1;
        }
        if position == exponent_start {
            return false;
        }
    }
    position == bytes.len()
}

fn decode_metadata(encoded: Option<&str>) -> Metadata {
    let Some(encoded) = encoded.filter(|value| {
        !value.is_empty() && value.len() <= MAX_METADATA_BASE64_BYTES
    }) else {
        return Metadata::default();
    };
    let Some(bytes) = decode_base64url(encoded) else {
        return Metadata::default();
    };
    if bytes.len() > MAX_METADATA_BYTES {
        return Metadata::default();
    }
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Metadata::default();
    };
    let Some(object) = value.as_object() else {
        return Metadata::default();
    };

    let title = object
        .get("t")
        .and_then(Value::as_str)
        .filter(|value| value.len() <= MAX_TITLE_BYTES)
        .unwrap_or_default()
        .to_owned();
    let artists = object
        .get("a")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .filter(|value| value.len() <= MAX_ARTIST_BYTES)
                .take(MAX_ARTISTS)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let thumb_url = object
        .get("i")
        .and_then(Value::as_str)
        .filter(|value| value.len() <= MAX_COVER_BYTES && allowed_cover(value))
        .map(str::to_owned);

    Metadata { title, artists, thumb_url }
}

fn allowed_cover(value: &str) -> bool {
    let Some(remainder) = value.strip_prefix("https://") else {
        return false;
    };
    let Some((authority, _)) = remainder.split_once('/') else {
        return false;
    };
    if !matches!(
        authority,
        "i.ytimg.com" | "lh3.googleusercontent.com" | "avatars.yandex.net"
    ) {
        return false;
    }
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some("i.ytimg.com" | "lh3.googleusercontent.com" | "avatars.yandex.net")
        )
}

// Пустое userinfo (`@host`) исчезает при нормализации URL, поэтому проверяем исходный authority.
fn has_userinfo(input: &str) -> bool {
    let Some((_, remainder)) = input.split_once("://") else {
        return true;
    };
    let authority_end = remainder
        .find(|character| matches!(character, '/' | '?' | '#' | '\\'))
        .unwrap_or(remainder.len());
    remainder[..authority_end].contains('@')
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let padding = bytes.iter().rev().take_while(|&&byte| byte == b'=').count();
    if padding > 2 || (padding > 0 && bytes.len() % 4 != 0) {
        return None;
    }
    let data_len = bytes.len() - padding;
    let remainder = data_len % 4;
    if remainder == 1
        || (padding == 1 && remainder != 3)
        || (padding == 2 && remainder != 2)
    {
        return None;
    }

    let mut output = Vec::with_capacity(data_len / 4 * 3 + remainder.saturating_sub(1));
    let mut accumulator = 0_u32;
    let mut sextets = 0;
    for &byte in &bytes[..data_len] {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32;
        accumulator = (accumulator << 6) | value;
        sextets += 1;
        if sextets == 4 {
            output.extend_from_slice(&[
                (accumulator >> 16) as u8,
                (accumulator >> 8) as u8,
                accumulator as u8,
            ]);
            accumulator = 0;
            sextets = 0;
        }
    }
    match sextets {
        0 => {}
        2 => output.push((accumulator >> 4) as u8),
        3 => output.extend_from_slice(&[
            (accumulator >> 10) as u8,
            (accumulator >> 2) as u8,
        ]),
        _ => return None,
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_track(id: &str) -> crate::catalog::Track {
        crate::catalog::Track::from_saved_catalog(id.into(), "Название".into(), "Исполнитель".into())
    }

    #[test]
    fn youtube_share_preserves_supported_metadata_without_private_artwork() {
        let mut track = saved_track("abcdefghijk");
        track.artwork = Some("https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg?private=fixture".into());
        let shared = track_share_url(&track, None).unwrap();
        let protocol = shared.strip_prefix(&format!("{SHARE_TRACK_BASE}/")).unwrap();
        let Some(ParsedDeepLink::Track(parsed)) = parse_deep_link(&format!("goymusic://track/{protocol}")) else {
            panic!("expected a playable YouTube link");
        };
        assert_eq!(parsed.id, "abcdefghijk");
        assert_eq!(parsed.title, "Название");
        assert_eq!(parsed.artists, ["Исполнитель"]);
        assert_eq!(parsed.thumb_url, "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg");
        assert!(!shared.contains("private"));
    }

    #[test]
    fn soundcloud_share_uses_the_canonical_public_track_path() {
        for id in ["https://soundcloud.com/fixture/track", "https://m.soundcloud.com/fixture/track?utm_source=fixture", "sc/fixture/track"] {
            assert_eq!(track_share_url(&saved_track(id), None).as_deref(),
                Some("https://goymusic.vercel.app/track/sc/fixture/track"));
        }
        for id in [
            "http://soundcloud.com/fixture/track",
            "https://soundcloud.com.invalid/fixture/track",
            "https://@soundcloud.com/fixture/track",
            "https://soundcloud.com:443/fixture/track",
            "https://soundcloud.com/fixture/sets",
            "https://on.soundcloud.com/fixture",
            "https://soundcloud.com/fixture/track?secret_token=fixture",
            "https://soundcloud.com/fixture/track/extra",
        ] {
            assert_eq!(track_share_url(&saved_track(id), None), None, "{id}");
        }
    }

    #[test]
    fn yandex_requires_a_known_album_and_local_tracks_are_not_shared() {
        let yandex = saved_track("yandex:123");
        assert_eq!(track_share_url(&yandex, Some("yandex:456")).as_deref(),
            Some("https://music.yandex.ru/album/456/track/123"));
        assert_eq!(track_share_url(&yandex, None), None);
        assert_eq!(track_share_url(&yandex, Some("456?extra")), None);
        assert_eq!(track_share_url(&saved_track("yandex:123#x"), Some("456")), None);
        assert_eq!(track_share_url(&saved_track("arbitrary"), None), None);
        let local = crate::catalog::Track::local_path("abcdefghijk".into());
        assert_eq!(track_share_url(&local, None), None);
    }

    fn encode_meta(json: &str) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut output = String::with_capacity(4 * json.len().div_ceil(3));
        for chunk in json.as_bytes().chunks(3) {
            let value = (chunk[0] as u32) << 16
                | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
                | chunk.get(2).copied().unwrap_or(0) as u32;
            output.push(ALPHABET[(value >> 18) as usize & 63] as char);
            output.push(ALPHABET[(value >> 12) as usize & 63] as char);
            output.push(if chunk.len() > 1 {
                ALPHABET[(value >> 6) as usize & 63] as char
            } else {
                '='
            });
            output.push(if chunk.len() > 2 {
                ALPHABET[value as usize & 63] as char
            } else {
                '='
            });
        }
        output
    }

    #[test]
    fn transfers_bounded_youtube_metadata() {
        let meta = encode_meta(
            r#"{"t":"Song","a":["Artist",7,{"id":"ignored"}],"i":"https://i.ytimg.com/custom.jpg","artistIds":["ignored"]}"#,
        );
        let link = parse_deep_link(&format!(
            "goymusic://track/dQw4w9WgXcQ?m={meta}&t=9007199254740991"
        ));
        assert_eq!(
            link,
            Some(ParsedDeepLink::Track(TrackDeepLink {
                id: "dQw4w9WgXcQ".into(),
                source: TrackSource::Youtube,
                title: "Song".into(),
                artists: vec!["Artist".into()],
                thumb_url: "https://i.ytimg.com/custom.jpg".into(),
                sc_url: None,
                yandex_id: None,
                start_time: Some(MAX_SAFE_INTEGER),
            }))
        );
    }

    #[test]
    fn rejects_untrusted_cover_and_userinfo() {
        for cover in [
            "https://evil.example/cover.jpg",
            "https://i.ytimg.com.evil.example/cover.jpg",
            "https://evil.example@i.ytimg.com/cover.jpg",
            "https://@i.ytimg.com/cover.jpg",
            "http://i.ytimg.com/cover.jpg",
            "https://i.ytimg.com:443/cover.jpg",
        ] {
            let meta = encode_meta(&format!(r#"{{"i":"{cover}"}}"#));
            let Some(ParsedDeepLink::Track(track)) = parse_deep_link(&format!(
                "goymusic://track/dQw4w9WgXcQ?m={meta}"
            )) else {
                panic!("valid track was rejected");
            };
            assert_eq!(
                track.thumb_url,
                "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"
            );
        }
        assert_eq!(parse_deep_link("goymusic://@track/dQw4w9WgXcQ"), None);
    }

    #[test]
    fn rejects_incomplete_and_extra_route_segments() {
        for input in [
            "goymusic://track",
            "goymusic://track/",
            "goymusic://track/not-a-youtube-id",
            "goymusic://track/dQw4w9WgXcQ/extra",
            "goymusic://track/sc/user",
            "goymusic://track/sc/user/track/extra",
            "goymusic://album",
            "goymusic://album/",
            "goymusic://album/id/extra",
            "C:\\music\\track.mp3",
        ] {
            assert_eq!(parse_deep_link(input), None, "accepted {input}");
        }
        assert!(parse_deep_link("goymusic://track/dQw4w9WgXcQ/").is_some());
        assert!(parse_deep_link("goymusic://track/sc/user/track/").is_some());
        assert!(parse_deep_link("goymusic://album/id/").is_some());
    }

    #[test]
    fn enforces_safe_positive_start_time() {
        for (value, expected) in [
            ("1e3", 1_000),
            ("1.0", 1),
            ("%2B1", 1),
            ("0x10", 16),
            ("0b10", 2),
            ("0o10", 8),
        ] {
            let Some(ParsedDeepLink::Track(track)) =
                parse_deep_link(&format!("goymusic://track/dQw4w9WgXcQ?t={value}"))
            else {
                panic!("valid track was rejected");
            };
            assert_eq!(track.start_time, Some(expected), "rejected {value}");
        }

        for value in [
            "0",
            "-1",
            "1.5",
            "9007199254740992",
            "1e309",
            "0x20000000000000",
            "inf",
            "1_000",
        ] {
            let Some(ParsedDeepLink::Track(track)) =
                parse_deep_link(&format!("goymusic://track/dQw4w9WgXcQ?t={value}"))
            else {
                panic!("valid track was rejected");
            };
            assert_eq!(track.start_time, None, "accepted {value}");
        }
    }

    #[test]
    fn bounds_metadata_fields() {
        let title = "x".repeat(MAX_TITLE_BYTES + 1);
        let artists = vec!["artist"; MAX_ARTISTS + 1];
        let meta = encode_meta(&format!(
            r#"{{"t":"{title}","a":{}}}"#,
            serde_json::to_string(&artists).unwrap()
        ));
        let Some(ParsedDeepLink::Track(track)) =
            parse_deep_link(&format!("goymusic://track/dQw4w9WgXcQ?m={meta}"))
        else {
            panic!("valid track was rejected");
        };
        assert!(track.title.is_empty());
        assert_eq!(track.artists.len(), MAX_ARTISTS);

        let oversized = "A".repeat(MAX_METADATA_BASE64_BYTES + 1);
        let Some(ParsedDeepLink::Track(track)) =
            parse_deep_link(&format!("goymusic://track/dQw4w9WgXcQ?m={oversized}"))
        else {
            panic!("valid track was rejected");
        };
        assert!(track.title.is_empty());
        assert!(track.artists.is_empty());
    }

    #[test]
    fn preserves_yandex_soundcloud_and_album_contract() {
        let Some(ParsedDeepLink::Track(yandex)) =
            parse_deep_link("goymusic://track/yandex:12345?t=10")
        else {
            panic!("valid Yandex track was rejected");
        };
        assert_eq!(yandex.source, TrackSource::Yandex);
        assert_eq!(yandex.yandex_id.as_deref(), Some("12345"));
        assert_eq!(yandex.start_time, Some(10));
        assert!(yandex.thumb_url.is_empty());

        let Some(ParsedDeepLink::Track(soundcloud)) =
            parse_deep_link("goymusic://track/sc/some-user/some-track?t=10")
        else {
            panic!("valid SoundCloud track was rejected");
        };
        assert_eq!(soundcloud.id, "sc/some-user/some-track");
        assert_eq!(soundcloud.source, TrackSource::Soundcloud);
        assert_eq!(
            soundcloud.sc_url.as_deref(),
            Some("https://soundcloud.com/some-user/some-track")
        );
        assert_eq!(soundcloud.start_time, None);

        assert_eq!(
            parse_deep_link("goymusic://album/MPREb_123"),
            Some(ParsedDeepLink::Album { id: "MPREb_123".into() })
        );
    }
}
