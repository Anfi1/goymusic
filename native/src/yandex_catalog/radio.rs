use std::collections::HashSet;

use serde_json::{json, Value};

fn value_id(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn non_empty_str<'a>(value: Option<&'a Value>) -> Option<&'a str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

pub(super) fn stations(rows: &[Value], genre: Option<&[&str]>) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for row in rows {
        let Some(st) = row.get("station").and_then(Value::as_object) else {
            continue;
        };
        let Some(id_obj) = st.get("id").and_then(Value::as_object) else {
            continue;
        };
        let (Some(kind), Some(tag)) = (
            id_obj.get("type").and_then(value_id),
            id_obj.get("tag").and_then(value_id),
        ) else {
            continue;
        };

        let sid = format!("{kind}:{tag}");
        if let Some(tags) = genre {
            if kind != "genre"
                || !tags
                    .iter()
                    .any(|needle| tag.to_lowercase().contains(needle))
            {
                continue;
            }
            if out.len() >= 50 {
                break;
            }
        } else if !seen.insert(sid.clone()) {
            continue;
        }

        // Приоритет у fullImageUrl, icon.imageUrl используется как фолбэк.
        let raw_thumb = non_empty_str(st.get("fullImageUrl")).or_else(|| {
            st.get("icon")
                .and_then(Value::as_object)
                .and_then(|icon| non_empty_str(icon.get("imageUrl")))
        });
        let thumb = raw_thumb.map(super::thumbnail).unwrap_or_default();

        let title = non_empty_str(row.get("customName"))
            .filter(|_| genre.is_none())
            .or_else(|| non_empty_str(st.get("name")))
            .unwrap_or(if genre.is_some() { &tag } else { &sid });

        out.push(json!({
            "id": sid,
            "title": title,
            "thumbUrl": thumb,
        }));
    }

    out
}

pub(super) fn wave(response: &Value) -> Option<Value> {
    let body = response
        .get("result")
        .and_then(Value::as_object)
        .or_else(|| response.as_object())?;
    let seq = body.get("sequence").and_then(Value::as_array)?;

    let mut results = Vec::new();
    let mut seen = HashSet::new();
    let mut last_id: Option<String> = None;

    for item in seq {
        let Some(raw_track) = item.get("track").filter(|v| v.is_object()) else {
            continue;
        };
        let Some(id) = raw_track.get("id").and_then(super::id) else {
            continue;
        };
        // Обновляем курсор до проверки дубликатов, как в _station_rows.
        last_id = Some(id.clone());
        if !seen.insert(id) {
            continue;
        }
        if let Some(mapped) = super::track(raw_track) {
            results.push(mapped);
        }
    }

    let batch_id = if results.is_empty() {
        None
    } else {
        body.get("batchId").and_then(value_id)
    };

    let mut data = json!({
        "batchId": batch_id,
        "lastId": last_id,
    });
    data["results"] = Value::Array(results);
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: Value, title: &str) -> Value {
        json!({
            "id": id,
            "title": title,
            "available": true,
            "durationMs": 180000,
            "coverUri": "avatars.yandex.net/get-music-content/1/cover/%%",
            "artists": [{ "id": 10, "name": "Artist" }],
            "albums": [{ "id": 20, "title": "Album" }]
        })
    }

    #[test]
    fn stations_maps_dedups_and_applies_fallbacks() {
        let rows = vec![
            json!({
                "customName": "Моя волна",
                "station": {
                    "id": { "type": "user", "tag": "onyourwave" },
                    "name": "Wave",
                    "fullImageUrl": "avatars.yandex.net/get-music-misc/1/full/%%",
                    "icon": { "imageUrl": "avatars.yandex.net/get-music-misc/1/icon/%%" }
                }
            }),
            json!({
                "station": {
                    "id": { "type": "user", "tag": "onyourwave" },
                    "name": "Duplicate"
                }
            }),
            json!({
                "customName": "",
                "station": {
                    "id": { "type": "genre", "tag": "rock" },
                    "name": "Рок",
                    "fullImageUrl": "",
                    "icon": { "imageUrl": "avatars.yandex.net/get-music-misc/2/icon/%%" }
                }
            }),
            json!({
                "station": {
                    "id": { "type": "artist", "tag": 42 }
                }
            }),
            json!({ "station": null }),
            json!({ "station": { "id": { "type": "mood" } } }),
        ];

        let mapped = stations(&rows, None);
        assert_eq!(
            mapped,
            vec![
                json!({
                    "id": "user:onyourwave",
                    "title": "Моя волна",
                    "thumbUrl": "https://avatars.yandex.net/get-music-misc/1/full/400x400"
                }),
                json!({
                    "id": "genre:rock",
                    "title": "Рок",
                    "thumbUrl": "https://avatars.yandex.net/get-music-misc/2/icon/400x400"
                }),
                json!({
                    "id": "artist:42",
                    "title": "artist:42",
                    "thumbUrl": ""
                }),
            ]
        );
    }

    #[test]
    fn wave_maps_dedups_and_tracks_last_id_and_batch_id() {
        let t1 = sample_track(json!("101"), "First");
        let t2 = sample_track(json!(202), "Second");
        let response = json!({
            "batchId": "batch-1",
            "sequence": [
                { "type": "track", "track": null },
                { "type": "track", "track": t1 },
                { "type": "track", "track": t2 },
                { "type": "track", "track": t1 }
            ]
        });

        let expected: Vec<Value> = [super::super::track(&t1), super::super::track(&t2)]
            .into_iter()
            .flatten()
            .collect();

        let out = wave(&response).expect("valid wave response");
        assert_eq!(out["results"], Value::Array(expected));
        assert_eq!(out["batchId"], json!("batch-1"));
        assert_eq!(out["lastId"], json!("101"));
    }

    #[test]
    fn wave_unwraps_result_and_handles_empty_or_invalid() {
        let t1 = sample_track(json!("303"), "Wrapped");
        let wrapped = json!({
            "result": {
                "batchId": "batch-env",
                "sequence": [{ "track": t1 }]
            }
        });
        let out = wave(&wrapped).expect("wrapped response");
        assert_eq!(out["batchId"], json!("batch-env"));
        assert_eq!(out["lastId"], json!("303"));
        assert_eq!(
            out["results"],
            Value::Array(super::super::track(&t1).into_iter().collect())
        );

        let empty = wave(&json!({ "sequence": [], "batchId": "unused" })).expect("empty sequence");
        assert_eq!(
            empty,
            json!({
                "results": [],
                "batchId": Value::Null,
                "lastId": Value::Null
            })
        );

        assert!(wave(&Value::Null).is_none());
        assert!(wave(&json!({})).is_none());
        assert!(wave(&json!({ "sequence": 123 })).is_none());
    }
}
