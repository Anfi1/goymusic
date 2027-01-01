use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use crate::catalog::{
    ElectronLocalTrackMetadata, ElectronSyncData, ElectronSyncHistoryItem, ElectronSyncLikedTrack,
    ElectronSyncLocalOverride, ElectronSyncSoundCloudLike,
};
use crate::history_store::PlayInfo;

const JS_MAX_INT: f64 = 9_007_199_254_740_991.0;
const MAX_PROJECTED_BYTES: usize = 64 * 1024 * 1024;
const MAX_PROJECTED_ROW_BYTES: usize = 1024 * 1024;
const ROW_OVERHEAD: usize = 512;
const PROJECTION_LIMIT: &str = "Electron library metadata exceeds import limit";

struct Budget(usize);

impl Budget {
    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        if bytes > MAX_PROJECTED_ROW_BYTES {
            return Err(PROJECTION_LIMIT.into());
        }
        self.0 = self.0.checked_sub(bytes).ok_or(PROJECTION_LIMIT)?;
        Ok(())
    }
}

fn text_bytes(value: &Value) -> usize {
    value.as_str().map_or(0, str::len)
}

fn metadata_bytes(row: &Value) -> usize {
    let mut bytes = ROW_OVERHEAD;
    for field in [
        "title", "source", "artist", "author", "duration", "album", "albumId",
    ] {
        bytes = bytes.saturating_add(text_bytes(&row[field]));
    }
    for field in ["name", "id"] {
        bytes = bytes.saturating_add(text_bytes(&row["album"][field]));
    }
    if let Some(url) = artwork(row) {
        bytes = bytes.saturating_add(url.len());
    }
    for (index, item) in row["artists"].as_array().into_iter().flatten().enumerate() {
        if let Some(name) = artist_name(item) {
            // Имя дублируется в строке артиста и в массиве кредитов.
            bytes = bytes
                .saturating_add(name.len().saturating_mul(2))
                .saturating_add(64);
            bytes = bytes.saturating_add(text_bytes(&item["id"]));
            bytes = bytes.saturating_add(text_bytes(&row["artistIds"][index]));
        }
    }
    bytes
}

fn trimmed(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn identifier(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

fn number(value: &Value, min: f64, max: f64) -> Option<f64> {
    value.as_f64().filter(|n| (min..=max).contains(n))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn artwork(row: &Value) -> Option<&str> {
    for name in [
        "thumbUrl",
        "thumbnailUrl",
        "coverUrl",
        "thumbnail",
        "artwork",
        "cover",
    ] {
        if let Some(url) = trimmed(&row[name]) {
            return Some(url);
        }
    }
    row["thumbnails"]
        .as_array()?
        .iter()
        .filter_map(|item| {
            Some((
                number(&item["width"], 0.0, 100_000.0).unwrap_or_default() as u32,
                trimmed(&item["url"])?,
            ))
        })
        .max_by_key(|(width, _)| *width)
        .map(|(_, url)| url)
}

fn artist_name(value: &Value) -> Option<&str> {
    trimmed(if value.is_object() {
        &value["name"]
    } else {
        value
    })
}

fn artist(row: &Value) -> String {
    let names = row["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(artist_name)
        .collect::<Vec<_>>();
    if names.is_empty() {
        trimmed(&row["artist"])
            .or_else(|| trimmed(&row["author"]))
            .unwrap_or_default()
            .into()
    } else {
        names.join(", ")
    }
}

fn duration(row: &Value) -> Option<String> {
    trimmed(&row["duration"]).map(str::to_owned).or_else(|| {
        let seconds = row["duration_seconds"]
            .as_f64()
            .filter(|n| (0.0..1e9).contains(n))? as u64;
        Some(format!("{}:{:02}", seconds / 60, seconds % 60))
    })
}

fn track_metadata(id: &str, row: &Value) -> ElectronSyncLikedTrack {
    let mut artists = Vec::new();
    let mut artist_ids = Vec::new();
    for (index, item) in row["artists"].as_array().into_iter().flatten().enumerate() {
        let Some(name) = artist_name(item) else {
            continue;
        };
        let explicit = &item["id"];
        let artist_id = if explicit.is_null() || explicit.as_str() == Some("") {
            trimmed(&row["artistIds"][index])
        } else {
            trimmed(explicit)
        };
        artists.push(Some(name.into()));
        artist_ids.push(artist_id.map(str::to_owned));
    }
    let album = &row["album"];
    let explicit = &row["albumId"];
    let album_id = if explicit.is_null() || explicit.as_str() == Some("") {
        trimmed(&album["id"])
    } else {
        trimmed(explicit)
    };
    let title = match &row["title"] {
        Value::String(title) => title.trim().into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(number) => number.to_string(),
        _ => id.into(),
    };
    ElectronSyncLikedTrack {
        id: id.into(),
        title,
        artist: artist(row),
        artwork: artwork(row).map(str::to_owned),
        duration: duration(row),
        source: trimmed(&row["source"]).map(str::to_owned),
        album: artist_name(album).map(str::to_owned),
        album_id: album_id.map(str::to_owned),
        artists,
        artist_ids,
        ..ElectronSyncLikedTrack::default()
    }
}

fn has_slug(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn local_id(value: &str) -> bool {
    if value.len() > 512 {
        return false;
    }
    if let Some(digits) = value
        .strip_prefix("yandex:")
        .or_else(|| value.strip_prefix("soundcloud:tracks:"))
    {
        return !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(path) = value
        .strip_prefix("sc/")
        .or_else(|| value.strip_prefix("https://soundcloud.com/"))
    {
        return path
            .split_once('/')
            .is_some_and(|(owner, slug)| has_slug(owner) && has_slug(slug));
    }
    value.len() == 11 && has_slug(value)
}

fn without_suffix(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

fn authority(raw: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let (host, path) = rest
        .find('/')
        .map_or((rest, ""), |index| rest.split_at(index));
    if host.is_empty() || host.contains([':', '@']) {
        return None;
    }
    Some((host, path))
}

fn sc_urn(value: &Value, entity: &str) -> Option<String> {
    let numeric;
    let raw = match value {
        Value::String(value) => value.trim(),
        Value::Number(value) if value.is_i64() || value.is_u64() => {
            numeric = value.to_string();
            &numeric
        }
        _ => return None,
    };
    let prefix = format!("soundcloud:{entity}:");
    let digits = raw
        .strip_prefix(&prefix)
        .or_else(|| {
            (entity == "tracks")
                .then(|| raw.strip_prefix("sc:"))
                .flatten()
        })
        .unwrap_or(raw);
    if digits.len() > 20
        || digits.is_empty()
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(format!("{prefix}{digits}"))
}

fn sc_url(raw: &str, artwork_only: bool) -> Option<String> {
    if raw.chars().count() > 2048 || raw.chars().any(|c| c < '!' || c == '\x7f' || c == '\\') {
        return None;
    }
    let (host, path) = authority(without_suffix(raw))?;
    let host = host.to_ascii_lowercase();
    if artwork_only {
        return (host == "sndcdn.com" || host.ends_with(".sndcdn.com"))
            .then(|| format!("https://{host}{path}"));
    }

    let path = path.trim_matches('/');
    if !path.split('/').all(has_slug) {
        return None;
    }
    crate::catalog::soundcloud_track_url(raw)?;
    if path.split('/').next() == Some("tracks")
        && !matches!(host.as_str(), "on.soundcloud.com" | "snd.sc")
    {
        return None;
    }
    Some(format!("https://{host}/{path}"))
}

fn take_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn sc_like(key: &Value, row: &Value, tracks: &Tracks<'_>) -> Option<ElectronSyncSoundCloudLike> {
    let id = &row["trackId"];
    let urn = sc_urn(&row["scId"], "tracks").or_else(|| sc_urn(key, "tracks"));
    let mut track = track_for(tracks, id.as_str().unwrap_or_default());
    let mut track_urn = sc_urn(&track["scId"], "tracks");
    if urn.is_some() && track_urn.is_some() && urn != track_urn {
        track = &Value::Null;
        track_urn = None;
    }
    let urn = urn.or(track_urn).or_else(|| sc_urn(id, "tracks"));
    let url = [id, &track["scUrl"], &row["scUrl"]]
        .into_iter()
        .find_map(|value| sc_url(value.as_str()?, false));
    if urn.is_none() && url.is_none() {
        return None;
    }

    let title = if truthy(&track["title"]) {
        trimmed(&track["title"])
    } else {
        trimmed(&row["title"])
    }
    .unwrap_or_default();
    let mut name = artist(track);
    if name.is_empty() {
        name = artist(row);
    }
    let account = if truthy(&row["accountId"]) {
        &row["accountId"]
    } else {
        &row["account_id"]
    };
    Some(ElectronSyncSoundCloudLike {
        source: "soundcloud".into(),
        urn,
        url,
        account_id: sc_urn(account, "users"),
        title: take_chars(title, 512),
        artist: take_chars(&name, 512),
        artwork: artwork(track)
            .or_else(|| artwork(row))
            .and_then(|raw| sc_url(raw, true)),
        duration: duration(track).or_else(|| duration(row)),
        liked_at_ms: row["likedAt"]
            .as_f64()
            .filter(|n| *n > 0.0 && *n < 1e15)
            .map(|n| n as u64),
        local_only: row["localOnly"].as_bool() == Some(true),
    })
}

fn local_override(key: &Value, row: &Value) -> Option<ElectronSyncLocalOverride> {
    let video_id = row["videoId"].as_str().filter(|id| local_id(id))?;
    if key.as_str() != Some(video_id) {
        return None;
    }
    let filename = row["filename"].as_str()?;
    if filename.is_empty()
        || filename.chars().count() > 255
        || filename.ends_with(['.', ' '])
        || filename
            .chars()
            .any(|c| c < ' ' || "<>:\"/\\|?*".contains(c))
    {
        return None;
    }
    let gain = number(&row["gainDb"], -1000.0, 1000.0);
    Some(ElectronSyncLocalOverride {
        video_id: video_id.into(),
        filename: filename.into(),
        gain_db: gain.unwrap_or_default(),
        gain_measured: gain.and_then(|_| row["gainMeasured"].as_bool()),
        added_at: number(&row["addedAt"], 0.0, JS_MAX_INT).unwrap_or_default() as u64,
    })
}

fn local_metadata(id: &str, row: &Value) -> Option<ElectronLocalTrackMetadata> {
    let artwork = artwork(row).and_then(|raw| {
        if raw.chars().count() > 1024
            || raw
                .chars()
                .any(|c| c.is_whitespace() || c < ' ' || c == '\\')
        {
            return None;
        }
        let (host, path) = authority(without_suffix(raw))?;
        (!path.is_empty()).then(|| format!("https://{}{path}", host.to_ascii_lowercase()))
    });
    crate::local_library::validate_imported_metadata(ElectronLocalTrackMetadata {
        id: id.into(),
        title: take_chars(trimmed(&row["title"]).unwrap_or_default(), 512),
        artist: take_chars(&artist(row), 512),
        duration: take_chars(&duration(row).unwrap_or_default(), 64),
        artwork,
    })
}

type Tracks<'a> = HashMap<&'a str, (&'a Value, usize)>;

fn track_for<'a>(tracks: &Tracks<'a>, id: &str) -> &'a Value {
    tracks.get(id).map_or(&Value::Null, |(row, _)| row)
}

fn track_bytes(tracks: &Tracks<'_>, id: &str) -> usize {
    tracks
        .get(id)
        .map_or(ROW_OVERHEAD, |(_, bytes)| *bytes)
        .saturating_add(id.len())
}

fn store<'a>(rows: &'a super::Rows, name: &str) -> &'a [(Value, Value)] {
    rows.get(name).map(Vec::as_slice).unwrap_or_default()
}

#[derive(Default)]
struct Liked {
    youtube: bool,
    index: Option<i64>,
    date: Option<u64>,
}

pub(super) fn hydrate(
    rows: super::Rows,
    local_ids: &[String],
    check: &dyn Fn() -> Result<(), String>,
) -> Result<ElectronSyncData, String> {
    hydrate_with_budget(rows, local_ids, check, Budget(MAX_PROJECTED_BYTES))
}

fn hydrate_with_budget(
    rows: super::Rows,
    local_ids: &[String],
    check: &dyn Fn() -> Result<(), String>,
    mut budget: Budget,
) -> Result<ElectronSyncData, String> {
    check()?;
    let mut data = ElectronSyncData::default();
    let mut tracks = HashMap::new();
    for (_, row) in store(&rows, "tracks") {
        check()?;
        if let Some(id) = identifier(&row["id"]) {
            tracks.insert(id, (row, metadata_bytes(row)));
        }
    }

    for (_, row) in store(&rows, "plays") {
        check()?;
        let Some(id) = identifier(&row["trackId"]).or_else(|| identifier(&row["videoId"])) else {
            continue;
        };
        let Some(stamp) = row["timestamp"].as_f64() else {
            continue;
        };
        let played = if stamp > 1e10 { stamp / 1000.0 } else { stamp };
        if !(0.0..u64::MAX as f64).contains(&played) {
            continue;
        }
        budget.charge(track_bytes(&tracks, id))?;
        let track = track_metadata(id, track_for(&tracks, id));
        data.history.push(ElectronSyncHistoryItem {
            id: track.id,
            title: track.title,
            artist: track.artist,
            artwork: track.artwork,
            duration: track.duration,
            source: track.source,
            played_at_secs: played as u64,
            info: PlayInfo {
                listened_seconds: number(&row["listenedSeconds"], 0.0, JS_MAX_INT)
                    .unwrap_or_default() as u64,
                album: track.album,
                album_id: track.album_id,
                artists: track.artists,
                artist_ids: track.artist_ids,
            },
        });
    }
    data.history
        .sort_by_key(|row| std::cmp::Reverse(row.played_at_secs));

    let mut liked = BTreeMap::<&str, Liked>::new();
    for (name, fallback) in [("yt_liked", "videoId"), ("yandex_liked", "yandexId")] {
        for (_, row) in store(&rows, name) {
            check()?;
            let Some(id) = identifier(&row["trackId"]).or_else(|| identifier(&row[fallback]))
            else {
                continue;
            };
            let entry = liked.entry(id).or_default();
            if name == "yt_liked" {
                entry.youtube = true;
                entry.index = row["originalIndex"].as_i64();
                if let Some(date) = number(&row["likedAt"], 1.0, JS_MAX_INT) {
                    entry.date = Some(date as u64);
                }
            }
        }
    }
    for id in liked.keys() {
        check()?;
        budget.charge(id.len().saturating_add(32))?;
        data.liked_ids.push((*id).into());
    }
    let mut liked_tracks = liked
        .into_iter()
        .filter(|(id, _)| tracks.contains_key(id))
        .collect::<Vec<_>>();
    liked_tracks.sort_by_key(|(_, entry)| (entry.index.is_none(), entry.index));
    for (id, liked) in liked_tracks {
        check()?;
        budget.charge(track_bytes(&tracks, id))?;
        let mut track = track_metadata(id, track_for(&tracks, id));
        track.youtube_liked = liked.youtube;
        track.liked_at_ms = liked.date;
        data.liked_tracks.push(track);
    }

    let mut sc_keys = HashMap::new();
    for (key, row) in store(&rows, "sc_liked") {
        check()?;
        let id = row["trackId"].as_str().unwrap_or_default();
        let url_bytes = [
            id.len(),
            text_bytes(&row["scUrl"]),
            text_bytes(&track_for(&tracks, id)["scUrl"]),
        ]
        .into_iter()
        .max()
        .unwrap_or_default()
        .min(2048);
        budget.charge(
            metadata_bytes(row)
                .saturating_add(track_bytes(&tracks, id))
                .saturating_add(url_bytes * 2),
        )?;
        let Some(like) = sc_like(key, row, &tracks) else {
            continue;
        };
        let key = (
            like.account_id.clone(),
            like.urn.clone().or_else(|| like.url.clone()),
        );
        let index = *sc_keys.entry(key).or_insert(data.soundcloud_likes.len());
        if let Some(old) = data.soundcloud_likes.get_mut(index) {
            if like.liked_at_ms.unwrap_or_default() > old.liked_at_ms.unwrap_or_default() {
                *old = like;
            }
        } else {
            data.soundcloud_likes.push(like);
        }
    }
    data.soundcloud_likes
        .sort_by_key(|row| std::cmp::Reverse(row.liked_at_ms.unwrap_or_default()));

    let mut override_keys = HashMap::new();
    for (key, row) in store(&rows, "overrides") {
        check()?;
        let Some(entry) = local_override(key, row) else {
            continue;
        };
        budget.charge(
            ROW_OVERHEAD
                .saturating_add(entry.video_id.len() * 2)
                .saturating_add(entry.filename.len()),
        )?;
        let index = *override_keys
            .entry(entry.video_id.clone())
            .or_insert(data.local_overrides.len());
        if let Some(old) = data.local_overrides.get_mut(index) {
            if entry.added_at > old.added_at {
                *old = entry;
            }
        } else {
            data.local_overrides.push(entry);
        }
    }
    let mut seen = HashSet::new();
    let candidates = data
        .local_overrides
        .iter()
        .take(1024)
        .map(|row| row.video_id.as_str())
        .chain(
            local_ids
                .iter()
                .take(1024)
                .map(String::as_str)
                .filter(|id| local_id(id)),
        );
    for id in candidates.filter(|id| seen.insert(*id)).take(1024) {
        check()?;
        if let Some((row, _)) = tracks.get(id) {
            budget.charge(track_bytes(&tracks, id))?;
            data.local_track_metadata.extend(local_metadata(id, row));
        }
    }
    check()?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde_json::json;

    use super::*;

    #[test]
    fn hydrates_electron_metadata_with_stable_sorting_and_validated_identities() {
        let youtube = "abcdefghijk";
        let yandex = "yandex:12";
        let second = "abcdefghijl";
        let sc = "https://soundcloud.com/artist/song";
        let rows = super::super::Rows::from([
            (
                "tracks".into(),
                vec![
                    (
                        Value::Null,
                        json!({
                            "id": youtube, "title": " Track ", "artists": [" First ", {}, {"name":"Guest", "id":"g"}],
                            "artistIds": ["f", "unused"], "album": {"name":"Record", "id":"r"},
                            "duration_seconds": 63.5, "thumbnails": [
                                {"url":"https://i.ytimg.com/small", "width": 40},
                                {"url":"https://i.ytimg.com/large?discard=1", "width": 300},
                            ],
                        }),
                    ),
                    (Value::Null, json!({"id": second})),
                    (Value::Null, json!({"id": yandex, "title": " Other "})),
                    (
                        Value::Null,
                        json!({"id": sc, "scId": "sc:42", "title": "Unrelated"}),
                    ),
                ],
            ),
            (
                "plays".into(),
                vec![
                    (
                        Value::Null,
                        json!({"videoId":"missing", "timestamp":1, "listenedSeconds":true}),
                    ),
                    (
                        Value::Null,
                        json!({"trackId":youtube, "timestamp":1700000000000_u64, "listenedSeconds":19.8}),
                    ),
                ],
            ),
            (
                "yt_liked".into(),
                vec![
                    (
                        Value::Null,
                        json!({"trackId":youtube, "originalIndex":2, "likedAt":7}),
                    ),
                    (Value::Null, json!({"trackId":second, "originalIndex":1})),
                ],
            ),
            (
                "yandex_liked".into(),
                vec![
                    (Value::Null, json!({"yandexId":yandex})),
                    (Value::Null, json!({"yandexId":"missing"})),
                ],
            ),
            (
                "sc_liked".into(),
                vec![
                    (
                        json!(41),
                        json!({"trackId":sc, "accountId":6, "title":"From like", "likedAt":5}),
                    ),
                    (
                        json!(41),
                        json!({"trackId":sc, "accountId":6, "title":"Newer", "likedAt":9, "localOnly":true}),
                    ),
                    (
                        json!(41),
                        json!({"trackId":sc, "accountId":8, "title":"Other account", "likedAt":5}),
                    ),
                    (
                        Value::Null,
                        json!({"scUrl":"https://soundcloud.com:443/artist/song"}),
                    ),
                ],
            ),
            (
                "overrides".into(),
                vec![
                    (
                        json!(youtube),
                        json!({"videoId":youtube, "filename":"old.mp3", "addedAt":1}),
                    ),
                    (
                        json!(youtube),
                        json!({"videoId":youtube, "filename":"new.mp3", "addedAt":2, "gainDb":-3, "gainMeasured":true}),
                    ),
                    (
                        json!(yandex),
                        json!({"videoId":yandex, "filename":"../bad.mp3"}),
                    ),
                    (
                        json!(second),
                        json!({"videoId":yandex, "filename":"wrong.mp3"}),
                    ),
                ],
            ),
        ]);
        let data = hydrate(rows, &[yandex.into(), youtube.into()], &|| Ok(())).unwrap();
        let play = &data.history[0];
        assert_eq!(play.title, "Track");
        assert_eq!(play.artist, "First, Guest");
        assert_eq!(
            play.info.artist_ids,
            vec![Some("f".into()), Some("g".into())]
        );
        assert_eq!(play.info.album_id.as_deref(), Some("r"));
        assert_eq!(play.played_at_secs, 1_700_000_000);
        assert_eq!(play.info.listened_seconds, 19);
        assert_eq!(play.duration.as_deref(), Some("1:03"));
        assert_eq!(data.history[1].title, "missing");
        assert_eq!(data.history[1].info.listened_seconds, 0);
        assert_eq!(data.liked_ids, [youtube, second, "missing", yandex]);
        assert_eq!(
            data.liked_tracks
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            [second, youtube, yandex]
        );
        assert_eq!(data.liked_tracks[1].liked_at_ms, Some(7));
        assert!(!data.liked_tracks[2].youtube_liked);
        assert_eq!(data.soundcloud_likes.len(), 2);
        assert_eq!(
            data.soundcloud_likes[0].urn.as_deref(),
            Some("soundcloud:tracks:41")
        );
        assert_eq!(data.soundcloud_likes[0].url.as_deref(), Some(sc));
        assert_eq!(data.soundcloud_likes[0].title, "Newer");
        assert!(data.soundcloud_likes[0].local_only);
        assert_eq!(
            data.soundcloud_likes[1].account_id.as_deref(),
            Some("soundcloud:users:8")
        );
        assert_eq!(data.local_overrides.len(), 1);
        assert_eq!(data.local_overrides[0].filename, "new.mp3");
        assert_eq!(data.local_overrides[0].gain_measured, Some(true));
        assert_eq!(data.local_track_metadata.len(), 2);
        assert_eq!(
            data.local_track_metadata[0].artwork.as_deref(),
            Some("https://i.ytimg.com/large")
        );
        assert_eq!(data.local_track_metadata[1].id, yandex);
    }

    #[test]
    fn cancelled_hydration_does_not_return_partial_metadata() {
        let mut rows = super::super::Rows::new();
        rows.insert(
            "tracks".into(),
            vec![(Value::Null, json!({"id":"abcdefghijk"})); 4],
        );
        let calls = Cell::new(0);
        let result = hydrate(rows, &[], &|| {
            calls.set(calls.get() + 1);
            if calls.get() >= 3 {
                Err("Cancelled".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err(), "Cancelled");
    }

    #[test]
    fn limits_projected_bytes_when_many_plays_share_one_track() {
        let id = "abcdefghijk";
        let mut rows = super::super::Rows::new();
        rows.insert("tracks".into(), vec![(Value::Null, json!({
            "id": id, "title": "a".repeat(900), "artists": [{"name": "b".repeat(300), "id": "c".repeat(500)}],
        }))]);
        rows.insert(
            "plays".into(),
            vec![(Value::Null, json!({"trackId": id, "timestamp": 1})); 3],
        );
        assert_eq!(
            hydrate_with_budget(rows, &[], &|| Ok(()), Budget(4_000)).unwrap_err(),
            PROJECTION_LIMIT
        );
    }

    #[test]
    fn soundcloud_falsy_metadata_uses_the_fallback_without_merging_accounts() {
        let id = "https://soundcloud.com/artist/song";
        for falsy in [
            json!(false),
            json!(0),
            json!([]),
            json!({}),
            json!(""),
            Value::Null,
        ] {
            let rows = super::super::Rows::from([
                (
                    "tracks".into(),
                    vec![(Value::Null, json!({"id": id, "title": falsy}))],
                ),
                (
                    "sc_liked".into(),
                    vec![
                        (
                            json!(41),
                            json!({"trackId": id, "title": "One", "accountId": falsy, "account_id": 6, "likedAt": 3}),
                        ),
                        (
                            json!(41),
                            json!({"trackId": id, "title": "Two", "accountId": 7, "account_id": 6, "likedAt": 2}),
                        ),
                    ],
                ),
            ]);
            let result = hydrate(rows, &[], &|| Ok(())).unwrap();
            let likes = &result.soundcloud_likes;
            assert_eq!(likes.len(), 2);
            assert_eq!(likes[0].urn, likes[1].urn);
            assert_eq!(likes[0].title, "One");
            assert_eq!(likes[0].account_id.as_deref(), Some("soundcloud:users:6"));
            assert_eq!(likes[1].title, "Two");
            assert_eq!(likes[1].account_id.as_deref(), Some("soundcloud:users:7"));
        }
    }
}
