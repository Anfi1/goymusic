use super::model::artists;
use serde_json::{json, Value};

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn id_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(super::id).filter(|s| !s.is_empty())
}

fn thumb(raw: &Value) -> String {
    str_field(raw, "coverUri")
        .or_else(|| {
            let c = raw.get("cover")?;
            str_field(c, "uri").or_else(|| {
                c.get("itemsUri")?
                    .as_array()?
                    .first()?
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
        })
        .or_else(|| str_field(raw, "ogImage"))
        .map(super::thumbnail)
        .unwrap_or_default()
}

pub(super) fn album(raw: &Value) -> Option<Value> {
    if !raw.is_object() {
        return None;
    }
    let results: Vec<Value> = raw
        .get("volumes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(super::track)
        .collect();
    let (names, ids) = artists(raw);
    // Как у Яндекса: single с 0-1 треком считаем SINGLE, с несколькими - EP.
    let album_type = match str_field(raw, "type") {
        Some(t) if t.eq_ignore_ascii_case("single") => {
            if results.len() <= 1 {
                "SINGLE"
            } else {
                "EP"
            }
        }
        Some(t) if t.eq_ignore_ascii_case("compilation") => "COMPILATION",
        _ => "ALBUM",
    };
    let mut reply = json!({
        "status": "ok",
        "title": str_field(raw, "title").unwrap_or(""),
        "albumType": album_type,
        "artist": names.first().copied().unwrap_or(""),
        "artists": &names,
        "artistIds": &ids,
        "artistId": ids.first().map(String::as_str).unwrap_or(""),
        "thumbUrl": thumb(raw),
        "year": raw.get("year").and_then(Value::as_i64),
        "liked": raw.get("liked").and_then(Value::as_bool),
    });
    reply["results"] = Value::Array(results);
    Some(reply)
}

pub(super) fn release(raw: &Value) -> Option<Value> {
    let album_id = id_field(raw, "id")?;
    let (names, ids) = artists(raw);
    Some(json!({
        "albumId": album_id,
        "title": str_field(raw, "title").unwrap_or(""),
        "artist": names.first().copied().unwrap_or(""),
        "artists": &names,
        "artistIds": &ids,
        "thumbUrl": thumb(raw),
        "year": raw.get("year").and_then(Value::as_i64),
        "trackCount": raw.get("trackCount").and_then(Value::as_u64),
    }))
}

pub(super) fn playlist(raw: &Value) -> Option<Value> {
    let id = id_field(raw, "kind")?;
    let owner_id = id_field(raw, "uid")
        .or_else(|| raw.get("owner").and_then(|o| id_field(o, "uid")))
        .unwrap_or_default();
    Some(json!({
        "id": id,
        "ownerId": owner_id,
        "title": str_field(raw, "title").unwrap_or(""),
        "thumbUrl": thumb(raw),
        "trackCount": raw.get("trackCount").and_then(Value::as_u64),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: u64) -> Value {
        json!({
            "id": id,
            "title": format!("Track {id}"),
            "artists": [{ "id": 1, "name": "Artist" }],
            "albums": [{ "id": 10, "title": "Album" }],
            "durationMs": 200_000,
            "coverUri": "avatars.yandex.net/get-music-content/1/t/%%",
            "available": true
        })
    }

    #[test]
    fn album_types_and_tracks() {
        let single = album(&json!({
            "id": 10,
            "title": "One",
            "liked": true,
            "type": "single",
            "year": 2025,
            "coverUri": "avatars.yandex.net/get-music-content/1/c/%%",
            "artists": [
                { "id": 7, "name": "Alpha" },
                { "id": "8", "name": "Beta" }
            ],
            "volumes": [[sample_track(1)]]
        }))
        .unwrap();
        assert_eq!(single["status"], "ok");
        assert_eq!(single["title"], "One");
        assert_eq!(single["albumType"], "SINGLE");
        assert_eq!(single["artist"], "Alpha");
        assert_eq!(single["artists"], json!(["Alpha", "Beta"]));
        assert_eq!(single["artistIds"], json!(["7", "8"]));
        assert_eq!(single["artistId"], "7");
        assert_eq!(
            single["thumbUrl"],
            super::super::thumbnail("avatars.yandex.net/get-music-content/1/c/%%")
        );
        assert_eq!(single["year"], 2025);
        assert_eq!(single["liked"], true);
        assert_eq!(single["results"].as_array().unwrap().len(), 1);

        let ep = album(&json!({
            "type": "SINGLE",
            "liked": false,
            "volumes": [[sample_track(1)], [sample_track(2), {}]]
        }))
        .unwrap();
        assert_eq!(ep["albumType"], "EP");
        assert_eq!(ep["liked"], false);
        assert_eq!(ep["results"].as_array().unwrap().len(), 2);

        let comp = album(&json!({ "type": "compilation" })).unwrap();
        assert_eq!(comp["albumType"], "COMPILATION");

        let minimal = album(&json!({})).unwrap();
        assert_eq!(minimal["albumType"], "ALBUM");
        assert_eq!(minimal["title"], "");
        assert_eq!(minimal["artist"], "");
        assert_eq!(minimal["artistId"], "");
        assert_eq!(minimal["thumbUrl"], "");
        assert!(minimal["year"].is_null());
        assert_eq!(minimal["results"], json!([]));

        assert!(album(&json!(null)).is_none());
    }

    #[test]
    fn release_metadata_and_fallbacks() {
        let full = release(&json!({
            "id": 42,
            "title": "Drop",
            "artists": [{ "id": 3, "name": "A" }, { "id": "4", "name": "B" }],
            "coverUri": "avatars.yandex.net/c/%%",
            "ogImage": "avatars.yandex.net/og/%%",
            "year": 2024,
            "trackCount": 12
        }))
        .unwrap();
        assert_eq!(full["albumId"], "42");
        assert_eq!(full["title"], "Drop");
        assert_eq!(full["artist"], "A");
        assert_eq!(full["artists"], json!(["A", "B"]));
        assert_eq!(full["artistIds"], json!(["3", "4"]));
        assert_eq!(
            full["thumbUrl"],
            super::super::thumbnail("avatars.yandex.net/c/%%")
        );
        assert_eq!(full["year"], 2024);
        assert_eq!(full["trackCount"], 12);

        let fallback = release(&json!({
            "id": "99",
            "coverUri": "",
            "ogImage": "avatars.yandex.net/og/%%"
        }))
        .unwrap();
        assert_eq!(fallback["albumId"], "99");
        assert_eq!(fallback["title"], "");
        assert_eq!(fallback["artist"], "");
        assert_eq!(
            fallback["thumbUrl"],
            super::super::thumbnail("avatars.yandex.net/og/%%")
        );
        assert!(fallback["year"].is_null());
        assert!(fallback["trackCount"].is_null());

        assert!(release(&json!({})).is_none());
        assert!(release(&json!({ "id": {} })).is_none());
    }

    #[test]
    fn playlist_cover_variants_and_owner() {
        let pic = playlist(&json!({
            "kind": 1003,
            "uid": 503646255,
            "title": "Fresh",
            "cover": { "type": "pic", "uri": "avatars.yandex.net/pic/%%" },
            "ogImage": "avatars.yandex.net/og/%%",
            "trackCount": 50
        }))
        .unwrap();
        assert_eq!(pic["id"], "1003");
        assert_eq!(pic["ownerId"], "503646255");
        assert_eq!(pic["title"], "Fresh");
        assert_eq!(
            pic["thumbUrl"],
            super::super::thumbnail("avatars.yandex.net/pic/%%")
        );
        assert_eq!(pic["trackCount"], 50);

        let mosaic = playlist(&json!({
            "kind": "1004",
            "owner": { "uid": 77 },
            "cover": { "type": "mosaic", "itemsUri": ["avatars.yandex.net/m1/%%", "avatars.yandex.net/m2/%%"] }
        }))
        .unwrap();
        assert_eq!(mosaic["id"], "1004");
        assert_eq!(mosaic["ownerId"], "77");
        assert_eq!(
            mosaic["thumbUrl"],
            super::super::thumbnail("avatars.yandex.net/m1/%%")
        );
        assert!(mosaic["trackCount"].is_null());

        let og = playlist(&json!({
            "kind": 1005,
            "cover": { "error": "cover doesn't exist" },
            "ogImage": "avatars.yandex.net/og/%%"
        }))
        .unwrap();
        assert_eq!(og["ownerId"], "");
        assert_eq!(og["title"], "");
        assert_eq!(
            og["thumbUrl"],
            super::super::thumbnail("avatars.yandex.net/og/%%")
        );

        assert!(playlist(&json!({ "uid": 1 })).is_none());
        assert!(playlist(&json!({ "kind": {} })).is_none());
    }
}
