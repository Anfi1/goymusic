use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::{id, track, Read};

const ALBUM_LIMIT: usize = 50;
const BATCH_SIZE: usize = 50;

fn field<'a>(row: &'a Value, name: &str) -> Option<&'a str> {
    row[name].as_str().filter(|value| !value.is_empty())
}

pub(super) fn track_id(row: &Value) -> Option<String> {
    fn identifier(value: &Value) -> Option<String> {
        id(value).or_else(|| {
            let digits = value.as_str()?.strip_prefix("soundcloud:tracks:")?;
            id(&Value::String(digits.to_owned()))
        })
    }

    match row {
        Value::Object(_) => identifier(&row["id"]).or_else(|| identifier(&row["urn"])),
        _ => identifier(row),
    }
}

fn transient(error: &str) -> bool {
    error == "SoundCloud connection failed"
        || error
            .strip_prefix("HTTP ")
            .and_then(|code| code.parse::<u16>().ok())
            .is_some_and(|code| (500..600).contains(&code))
}

fn tracks(row: &Value) -> &[Value] {
    row["tracks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn complete(row: &Value) -> bool {
    field(row, "permalink_url").is_some() && field(row, "title").is_some()
}

fn available(row: &Value) -> bool {
    complete(row)
        && row["access"] != "blocked"
        && row["streamable"] != false
        && row["policy"] != "BLOCK"
}

fn entries(
    api: &dyn Read,
    primary: &[Value],
    secondary: &[Value],
    owner: Option<&Value>,
) -> Result<(Vec<Value>, usize), String> {
    let mut existing = HashMap::new();
    for row in primary.iter().chain(secondary) {
        if complete(row) {
            if let Some(id) = track_id(row) {
                existing.entry(id).or_insert(row);
            }
        }
    }

    let mut seen = HashSet::new();
    let missing: Vec<_> = primary
        .iter()
        .filter_map(track_id)
        .filter(|id| !existing.contains_key(id) && seen.insert(id.clone()))
        .collect();
    let mut fetched = HashMap::new();
    for ids in missing.chunks(BATCH_SIZE) {
        let response = match api.get("/tracks", &[("ids", ids.join(","))]) {
            Ok(response) => response,
            Err(error) if transient(&error) => continue,
            Err(error) => return Err(error),
        };
        let rows = match response {
            Value::Array(rows) => rows,
            Value::Object(mut object) => match object.remove("collection") {
                Some(Value::Array(rows)) => rows,
                _ => return Err("Invalid SoundCloud track batch".into()),
            },
            _ => return Err("Invalid SoundCloud track batch".into()),
        };
        for row in rows {
            if let Some(id) = track_id(&row).filter(|id| ids.contains(id) && complete(&row)) {
                fetched.insert(id, row);
            }
        }
    }

    let mut playable = 0;
    let tracks = primary
        .iter()
        .enumerate()
        .map(|(position, original)| {
            let id = track_id(original);
            let enriched = id
                .as_ref()
                .and_then(|id| fetched.get(id).or_else(|| existing.get(id).copied()));
            let merged;
            let row = match enriched {
                Some(enriched) if !complete(original) => {
                    if let (Some(original), Some(extra)) =
                        (original.as_object(), enriched.as_object())
                    {
                        let mut fields = original.clone();
                        fields.extend(extra.clone());
                        merged = Value::Object(fields);
                        &merged
                    } else {
                        enriched
                    }
                }
                _ => original,
            };
            let available = available(row);
            playable += usize::from(available);
            let mut output = track(row, owner);
            output["scId"] = json!(id.unwrap_or_default());
            output["position"] = json!(position);
            output["isAvailable"] = json!(available);
            output["plays"] = row.get("playback_count").cloned().unwrap_or(json!(0));
            output["likes"] = row.get("likes_count").cloned().unwrap_or(json!(0));
            output
        })
        .collect();
    Ok((tracks, playable))
}

fn resolved_collection_is_complete(row: &Value, album: bool) -> bool {
    let Some(rows) = row["tracks"].as_array() else {
        return false;
    };
    match row["track_count"].as_u64() {
        Some(count) => {
            rows.len() as u64
                >= if album {
                    count.min(ALBUM_LIMIT as u64)
                } else {
                    count
                }
        }
        None => !rows.is_empty(),
    }
}

fn collection(api: &dyn Read, url: &str, album: bool) -> Result<Value, String> {
    let resolved = api.get("/resolve", &[("url", url.into())])?;
    let id = id(&resolved["id"]).ok_or(if album {
        "Album not found"
    } else {
        "Playlist not found"
    })?;
    let full = match api.get(
        &format!("/playlists/{id}"),
        &[("representation", "full".into())],
    ) {
        Ok(full) => full,
        Err(error)
            if (error == "HTTP 404" || transient(&error))
                && resolved_collection_is_complete(&resolved, album) =>
        {
            Value::Null
        }
        Err(error) => return Err(error),
    };
    let mut primary = tracks(&full);
    let mut secondary = tracks(&resolved);
    if secondary.len() > primary.len() {
        std::mem::swap(&mut primary, &mut secondary);
    }
    let primary_count = primary.len();
    if album {
        primary = &primary[..primary.len().min(ALBUM_LIMIT)];
    }

    let full_owner = full["user"]
        .as_object()
        .filter(|value| !value.is_empty())
        .map(|_| &full["user"]);
    let resolved_owner = resolved["user"].as_object().map(|_| &resolved["user"]);
    let owner = full_owner.or(resolved_owner);
    let artist = field(&full["user"], "username")
        .or_else(|| field(&resolved["user"], "username"))
        .unwrap_or_default();
    let title = field(&full, "title")
        .or_else(|| field(&resolved, "title"))
        .ok_or(if album {
            "Album not found"
        } else {
            "Playlist not found"
        })?;
    let full_metadata = full
        .as_object()
        .is_some_and(|fields| !fields.is_empty())
        .then_some(&full)
        .unwrap_or(&resolved);
    let cover = track(full_metadata, owner)["thumbUrl"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let (entries, playable) = entries(api, primary, secondary, album.then_some(owner).flatten())?;

    if album {
        let uploader_url = field(&full["user"], "permalink_url")
            .or_else(|| field(&resolved["user"], "permalink_url"))
            .unwrap_or_default();
        let cover = if cover.is_empty() {
            entries
                .first()
                .and_then(|row| row["thumbUrl"].as_str())
                .unwrap_or_default()
                .to_owned()
        } else {
            cover
        };
        return Ok(json!({
            "status": "ok", "title": title, "artist": artist, "uploaderUrl": uploader_url,
            "thumbUrl": cover, "results": entries,
        }));
    }

    let total = [
        full["track_count"].as_u64(),
        resolved["track_count"].as_u64(),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or_default()
    .max(primary_count as u64);
    let description = field(&full, "description")
        .or_else(|| field(&resolved, "description"))
        .unwrap_or_default();
    Ok(json!({
        "status": "ok", "title": title, "artist": artist, "description": description,
        "thumbUrl": cover, "tracks": entries, "trackCount": total, "unavailableCount": total - playable as u64,
    }))
}

pub(super) fn playlist(api: &dyn Read, url: &str) -> Result<Value, String> {
    collection(api, url, false)
}

pub(super) fn album(api: &dyn Read, url: &str) -> Result<Value, String> {
    collection(api, url, true)
}

pub(super) fn resolve(api: &dyn Read, url: &str) -> Result<Value, String> {
    let row = api.get("/resolve", &[("url", url.into())])?;
    let kind = row["kind"].as_str();
    if let Some(permalink) = field(&row, "permalink_url") {
        let entity = match kind {
            Some("user") => Some("artist"),
            Some("playlist" | "system-playlist") => {
                if row["is_album"] == true || row["set_type"] == "album" {
                    Some("album")
                } else {
                    Some("playlist")
                }
            }
            _ => None,
        };
        if let Some(kind) = entity {
            return Ok(json!({
                "status": "ok", "resolvedSoundcloudKind": kind, "resolvedSoundcloudUrl": permalink,
            }));
        }
    }
    if kind != Some("track") {
        return Err("Not a SC track".into());
    }
    let mut result = track(&row, None);
    if row["duration"].is_null() {
        result["duration"] = json!(0);
    }
    let permalink = result.as_object_mut().and_then(|fields| {
        fields.remove("source");
        fields.remove("url")
    });
    if let Some(permalink) =
        permalink.filter(|value| value.as_str().is_some_and(|url| !url.is_empty()))
    {
        result["resolvedSoundcloudUrl"] = permalink;
    }
    result["status"] = json!("ok");
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::{collections::VecDeque, sync::Mutex};

    use super::*;

    type Request = (String, Vec<(String, String)>);
    struct Fixture {
        replies: Mutex<VecDeque<Result<Value, String>>>,
        requests: Mutex<Vec<Request>>,
    }

    impl Fixture {
        fn new(replies: impl IntoIterator<Item = Result<Value, String>>) -> Self {
            Self {
                replies: Mutex::new(replies.into_iter().collect()),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl Read for Fixture {
        fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
            self.requests.lock().unwrap().push((
                path.into(),
                params
                    .iter()
                    .map(|(key, value)| ((*key).into(), value.clone()))
                    .collect(),
            ));
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected request")
        }

        fn next(&self, _url: &str) -> Result<Value, String> {
            panic!("unexpected continuation")
        }

        fn authorized(&self) -> bool {
            false
        }
    }

    const SET: &str = "https://soundcloud.com/artist/sets/fixture";

    fn song(id: u64, title: &str) -> Value {
        json!({
            "id": id, "title": title, "duration": 4567,
            "permalink_url": format!("https://soundcloud.com/artist/track-{id}"),
            "artwork_url": "https://i1.sndcdn.com/art-large.jpg"
        })
    }

    #[test]
    fn playlist_hydrates_stubs_without_losing_positions_repeats_or_counts() {
        let mut blocked = song(3, "Blocked");
        blocked["policy"] = json!("BLOCK");
        let api = Fixture::new([
            Ok(json!({
                "id": 51, "title": "Original title", "description": "Original description",
                "user": {"username":"Owner"},
                "tracks": [{"id":1}, 2, {"urn":"soundcloud:tracks:1"}, blocked, 4], "track_count": 8
            })),
            Ok(json!({"title":"Set", "tracks":[song(1, "First")], "track_count":5})),
            Ok(json!({"collection":[song(2, "Second"), song(99, "Unexpected")]})),
        ]);
        let data = playlist(&api, SET).unwrap();
        assert_eq!(data["title"], "Set");
        assert_eq!(data["description"], "Original description");
        assert_eq!(data["artist"], "Owner");
        assert_eq!(data["trackCount"], 8);
        assert_eq!(data["unavailableCount"], 5);
        let rows = data["tracks"].as_array().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row["scId"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["1", "2", "1", "3", "4"]
        );
        assert_eq!(
            rows.iter()
                .map(|row| row["position"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        assert_eq!(
            rows.iter()
                .map(|row| row["isAvailable"].as_bool().unwrap())
                .collect::<Vec<_>>(),
            [true, true, true, false, false]
        );
        assert_eq!(rows[1]["duration"], 4);
        assert_eq!(
            api.requests.lock().unwrap()[2],
            ("/tracks".into(), vec![("ids".into(), "2,4".into())])
        );
    }

    #[test]
    fn album_keeps_positions_and_first_artwork_within_legacy_limit() {
        let primary = (1..=51).map(|id| song(id, "Track")).collect::<Vec<_>>();
        let api = Fixture::new([
            Ok(json!({"id":8, "kind":"playlist", "is_album":true})),
            Ok(
                json!({"title":"Album", "tracks":primary, "user":{"username":"Owner", "permalink_url":"https://soundcloud.com/artist"}}),
            ),
        ]);
        let data = album(&api, SET).unwrap();
        assert_eq!(data["status"], "ok");
        assert_eq!(data["artist"], "Owner");
        assert_eq!(data["uploaderUrl"], "https://soundcloud.com/artist");
        assert_eq!(data["thumbUrl"], "https://i1.sndcdn.com/art-t500x500.jpg");
        let tracks = data["results"].as_array().unwrap();
        assert_eq!(tracks.len(), ALBUM_LIMIT);
        assert_eq!(tracks.last().unwrap()["position"], 49);
    }

    #[test]
    fn resolve_recognizes_entity_kind_and_track_envelopes() {
        for (row, kind) in [
            (
                json!({"kind":"user", "permalink_url":"https://soundcloud.com/artist"}),
                "artist",
            ),
            (
                json!({"kind":"system-playlist", "set_type":"album", "permalink_url":SET}),
                "album",
            ),
            (
                json!({"kind":"playlist", "is_album":true, "permalink_url":SET}),
                "album",
            ),
            (json!({"kind":"playlist", "permalink_url":SET}), "playlist"),
        ] {
            let api = Fixture::new([Ok(row.clone())]);
            assert_eq!(
                resolve(&api, "https://snd.sc/item").unwrap(),
                json!({
                    "status":"ok", "resolvedSoundcloudKind":kind, "resolvedSoundcloudUrl":row["permalink_url"],
                })
            );
        }
        let mut row = song(1, "Track");
        row["kind"] = json!("track");
        let api = Fixture::new([Ok(row)]);
        let result = resolve(&api, "https://snd.sc/item").unwrap();
        assert_eq!(
            result["resolvedSoundcloudUrl"],
            "https://soundcloud.com/artist/track-1"
        );
        assert_eq!(result["title"], "Track");
        assert!(result.get("url").is_none());
        assert!(result.get("source").is_none());
        let api = Fixture::new([Ok(json!({"kind":"user"}))]);
        assert_eq!(
            resolve(&api, "https://snd.sc/item").unwrap_err(),
            "Not a SC track"
        );
    }

    #[test]
    fn invalid_ids_do_not_enter_routes_and_transport_failures_are_preserved() {
        let invalid = Fixture::new([Ok(json!({"id":"1/tracks"}))]);
        assert_eq!(playlist(&invalid, SET).unwrap_err(), "Playlist not found");
        assert_eq!(invalid.requests.lock().unwrap().len(), 1);
        for error in [
            crate::sc_auth::UNAUTHORIZED,
            "HTTP 403",
            "HTTP 429",
            crate::catalog::CANCELLED,
        ] {
            let api = Fixture::new([
                Ok(json!({"id":4, "title":"Set", "tracks":[1]})),
                Ok(json!({"tracks":[1]})),
                Err(error.into()),
            ]);
            assert_eq!(playlist(&api, SET).unwrap_err(), error);
        }
    }

    #[test]
    fn temporary_batch_failures_keep_unavailable_positions() {
        for error in ["SoundCloud connection failed", "HTTP 502", "HTTP 503"] {
            let api = Fixture::new([
                Ok(
                    json!({"id":4, "title":"Set", "tracks":[song(1, "First"), {"urn":"soundcloud:tracks:2"}, 2]}),
                ),
                Ok(json!({"tracks":[]})),
                Err(error.into()),
            ]);
            let data = playlist(&api, SET).unwrap();
            let rows = data["tracks"].as_array().unwrap();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0]["isAvailable"], true);
            assert_eq!(rows[1]["scId"], "2");
            assert_eq!(rows[1]["position"], 1);
            assert_eq!(rows[2]["scId"], "2");
            assert_eq!(rows[2]["isAvailable"], false);
            assert_eq!(data["unavailableCount"], 2);
        }
    }

    #[test]
    fn full_collection_can_fall_back_only_to_a_complete_resolve_reply() {
        for error in ["HTTP 404", "HTTP 503", "SoundCloud connection failed"] {
            let full = json!({"id":4, "title":"Set", "track_count":1, "tracks":[song(1, "First")]});
            let api = Fixture::new([Ok(full.clone()), Err(error.into())]);
            assert_eq!(playlist(&api, SET).unwrap()["tracks"][0]["title"], "First");
            let api = Fixture::new([Ok(full), Err(error.into())]);
            assert_eq!(album(&api, SET).unwrap()["results"][0]["title"], "First");
            let incomplete =
                json!({"id":4, "title":"Set", "track_count":2, "tracks":[song(1, "First")]});
            let api = Fixture::new([Ok(incomplete), Err(error.into())]);
            assert_eq!(playlist(&api, SET).unwrap_err(), error);
        }
        for error in [
            crate::sc_auth::UNAUTHORIZED,
            "HTTP 403",
            "HTTP 429",
            crate::catalog::CANCELLED,
        ] {
            let api = Fixture::new([
                Ok(json!({"id":4, "title":"Set", "track_count":1, "tracks":[song(1, "First")]})),
                Err(error.into()),
            ]);
            assert_eq!(playlist(&api, SET).unwrap_err(), error);
        }
    }
}
