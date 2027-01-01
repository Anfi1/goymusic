use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::super::{soundcloud_track_url, valid_soundcloud_station_id};
use super::collection::track_id;
use super::{id, thumb, track, Read};

fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row[key].as_str().filter(|value| !value.is_empty())
}

fn rows<'a>(value: &'a Value, error: &str) -> Result<&'a [Value], String> {
    match value {
        Value::Null => Ok(&[]),
        Value::Array(values) => Ok(values),
        _ => Err(error.into()),
    }
}

fn station_card(row: &Value) -> Option<(String, Value)> {
    let title = text(row, "title")?;
    let artwork = text(row, "artwork_url").or_else(|| text(row, "calculated_artwork_url"))?;
    let raw = if row["id"].is_null() {
        &row["urn"]
    } else {
        &row["id"]
    };
    let station = raw.as_str().map(str::to_owned).or_else(|| id(raw))?;
    let playlist = matches!(text(row, "kind"), Some("playlist" | "system-playlist"))
        || !row["track_count"].is_null()
        || row["tracks"].is_array();
    if !playlist || !valid_soundcloud_station_id(&station) {
        return None;
    }
    let card = json!({"id": station, "title": title, "thumbUrl": thumb(artwork)});
    Some((station, card))
}

fn collect_stations<'a>(
    sections: impl IntoIterator<Item = &'a Value>,
) -> Result<Vec<Value>, String> {
    let mut seen = HashSet::new();
    let mut cards = Vec::new();
    for section in sections {
        for row in rows(
            &section["items"]["collection"],
            "Invalid SoundCloud station section",
        )? {
            if let Some((id, card)) = station_card(row) {
                if seen.insert(id) {
                    cards.push(card);
                }
            }
        }
    }
    Ok(cards)
}

pub(super) fn stations(api: &dyn Read) -> Result<Value, String> {
    let page = api.get("/mixed-selections", &[("limit", "6".into())])?;
    let sections = rows(&page["collection"], "Invalid SoundCloud station list")?;
    let trending = sections
        .iter()
        .filter(|row| text(row, "urn").is_some_and(|urn| urn.contains("trending-by-genre")));
    let trending = collect_stations(trending)?;
    let stations = if trending.is_empty() {
        collect_stations(sections)?
    } else {
        trending
    };
    Ok(json!({"status": "ok", "stations": stations}))
}

fn radio_track(row: &Value) -> Option<Value> {
    text(row, "permalink_url")?;
    let mut result = track(row, row.get("user").filter(|user| user.is_object()));
    result["scId"] = json!(track_id(row).unwrap_or_default());
    Some(result)
}

pub(super) fn station(api: &dyn Read, id: &str) -> Result<Value, String> {
    if id.is_empty() {
        return Ok(json!({"status": "ok", "results": []}));
    }
    if !valid_soundcloud_station_id(id) {
        return Err("Invalid SoundCloud station ID".into());
    }
    let playlist = if id.contains(':') {
        api.get(&format!("/system-playlists/{id}"), &[])?
    } else {
        api.get(
            &format!("/playlists/{id}"),
            &[("representation", "full".into())],
        )?
    };
    let tracks = rows(&playlist["tracks"], "Invalid SoundCloud station tracks")?;
    let ids: Vec<_> = tracks.iter().filter_map(track_id).take(50).collect();
    let mut embedded = HashMap::new();
    for row in tracks {
        if let Some(id) = track_id(row).filter(|id| ids.contains(id)) {
            if text(row, "permalink_url").is_some() {
                embedded.insert(id, row);
            }
        }
    }
    let mut seen_missing = std::collections::HashSet::new();
    let missing: Vec<_> = ids
        .iter()
        .filter(|id| !embedded.contains_key(*id) && seen_missing.insert(*id))
        .cloned()
        .collect();
    let extra = if missing.is_empty() {
        Value::Null
    } else {
        api.get("/tracks", &[("ids", missing.join(","))])?
    };
    let batch_source = match extra.get("collection") {
        Some(col) if col.is_array() => col,
        _ => &extra,
    };
    for row in rows(batch_source, "Invalid SoundCloud track batch")? {
        if let Some(id) = track_id(row).filter(|id| ids.contains(id)) {
            embedded.insert(id, row);
        }
    }
    // Порядок ответа /tracks не совпадает с порядком треков станции.
    let results: Vec<_> = ids
        .iter()
        .filter_map(|id| radio_track(embedded.get(id)?))
        .collect();
    Ok(json!({"status": "ok", "results": results}))
}

fn track_id_in_url(url: &str) -> Option<String> {
    let unescaped = url.replace("%3A", ":").replace("%3a", ":");
    if unescaped.starts_with("soundcloud:tracks:") {
        return track_id(&Value::String(unescaped));
    }
    let uri = url::Url::parse(url).ok()?;
    if uri.scheme() != "https"
        || !matches!(
            uri.host_str(),
            Some("api.soundcloud.com" | "api-v2.soundcloud.com")
        )
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.port().is_some()
    {
        return None;
    }
    let id_segment = uri.path().strip_prefix("/tracks/")?;
    id(&Value::String(id_segment.into()))
}

pub(super) fn related(api: &dyn Read, url: &str) -> Result<Value, String> {
    let id = match track_id_in_url(url) {
        Some(id) => Some(id),
        None if url.is_empty() => None,
        None => {
            let url = soundcloud_track_url(url).ok_or("Invalid SoundCloud track URL")?;
            let resolved = api.get("/resolve", &[("url", url)])?;
            track_id(&resolved)
        }
    };
    let Some(id) = id else {
        return Ok(json!({"status": "ok", "results": []}));
    };
    let data = api.get(&format!("/tracks/{id}/related"), &[("limit", "25".into())])?;
    let results: Vec<_> = rows(&data["collection"], "Invalid SoundCloud recommendations")?
        .iter()
        .filter_map(radio_track)
        .collect();
    Ok(json!({"status": "ok", "results": results}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, sync::Mutex};

    type Reply = (&'static str, Result<Value, String>);

    struct Fixture(Mutex<VecDeque<Reply>>);

    impl Fixture {
        fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
            Self(Mutex::new(replies.into_iter().collect()))
        }

        fn done(&self) {
            assert!(self.0.lock().unwrap().is_empty());
        }
    }

    impl Read for Fixture {
        fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
            let query = params
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join("&");
            let path = if query.is_empty() {
                path.to_owned()
            } else {
                format!("{path}?{query}")
            };
            let (expected, reply) = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected request");
            assert_eq!(path, expected);
            reply
        }

        fn next(&self, _: &str) -> Result<Value, String> {
            panic!("unexpected pagination")
        }

        fn authorized(&self) -> bool {
            false
        }
    }

    #[test]
    fn stations_prefers_trending_and_falls_back_to_the_collection() {
        let regular = json!({"id":9,"title":"Regular","track_count":0,"artwork_url":"c-large.jpg"});
        let trending = json!({"urn":"soundcloud:system-playlists:trending-by-genre:trap",
            "title":"Trap","kind":"system-playlist","calculated_artwork_url":"a-large.jpg"});
        for (genre, expected) in [
            (
                trending,
                "soundcloud:system-playlists:trending-by-genre:trap",
            ),
            (json!({"id":1}), "9"),
        ] {
            let api = Fixture::new([(
                "/mixed-selections?limit=6",
                Ok(json!({"collection":[
                    {"urn":"others","items":{"collection":[regular]}},
                    {"urn":"trending-by-genre","items":{"collection":[genre,genre]}}
                ]})),
            )]);
            let result = stations(&api).unwrap();
            assert_eq!(result["status"], "ok");
            let stations = result["stations"].as_array().unwrap();
            assert_eq!(stations.len(), 1);
            assert_eq!(stations[0]["id"], expected);
            assert!(stations[0]["thumbUrl"]
                .as_str()
                .unwrap()
                .contains("-t500x500."));
            api.done();
        }
    }

    #[test]
    fn station_fills_only_missing_ids_preserving_order_and_duplicates() {
        let api = Fixture::new([
            (
                "/system-playlists/soundcloud:system-playlists:test",
                Ok(json!({"tracks":[
                    {"id":3}, {"id":2,"permalink_url":"https://soundcloud.com/artist/second","title":"Second"},
                    {"urn":"soundcloud:tracks:1"}, {"id":3}, {"id":"bad/segment"}
                ]})),
            ),
            (
                "/tracks?ids=3,1",
                Ok(json!([
                    {"urn":"soundcloud:tracks:1","permalink_url":"https://soundcloud.com/artist/first"},
                    {"id":3,"permalink_url":"https://soundcloud.com/artist/third"}
                ])),
            ),
        ]);
        let result = station(&api, "soundcloud:system-playlists:test").unwrap();
        let ids: Vec<_> = result["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["scId"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["3", "2", "1", "3"]);
        assert_eq!(result["status"], "ok");
        api.done();
        let api = Fixture::new([]);
        assert!(station(&api, "test/path").is_err());
    }

    #[test]
    fn related_resolves_public_links_and_propagates_status_errors() {
        let api = Fixture::new([
            (
                "/resolve?url=https://soundcloud.com/artist/song",
                Ok(json!({"urn":"soundcloud:tracks:91"})),
            ),
            (
                "/tracks/91/related?limit=25",
                Ok(json!({"collection":[
                    {"id":10,"title":"Missing link"},
                    {"urn":"soundcloud:tracks:11","title":"Song","permalink_url":"https://soundcloud.com/artist/related"}
                ]})),
            ),
        ]);
        let result = related(&api, "https://soundcloud.com/artist/song").unwrap();
        assert_eq!(result["status"], "ok");
        assert_eq!(result["results"].as_array().unwrap().len(), 1);
        assert_eq!(result["results"][0]["scId"], "11");
        api.done();
        let api = Fixture::new([(
            "/tracks/91/related?limit=25",
            Err(crate::sc_auth::UNAUTHORIZED.into()),
        )]);
        assert_eq!(
            related(&api, "soundcloud%3Atracks%3A91").unwrap_err(),
            crate::sc_auth::UNAUTHORIZED
        );
        api.done();
    }

    #[test]
    fn related_only_extracts_exact_ids_from_trusted_urls_and_track_urns() {
        for url in [
            "https://api.soundcloud.com/tracks/91",
            "https://api-v2.soundcloud.com/tracks/91",
            "soundcloud:tracks:91",
            "soundcloud%3atracks%3a91",
        ] {
            let api = Fixture::new([("/tracks/91/related?limit=25", Ok(json!({"collection":[]})))]);
            assert!(related(&api, url).is_ok());
            api.done();
        }
        let api = Fixture::new([]);
        for url in [
            "https://example.invalid/tracks/91",
            "https://api.soundcloud.com/tracks/91abc",
            "https://api-v2.soundcloud.com/tracks/91/extra",
            "http://api.soundcloud.com/tracks/91",
            "https://user@api.soundcloud.com/tracks/91",
            "soundcloud:tracks:91abc",
        ] {
            assert_eq!(
                related(&api, url).unwrap_err(),
                "Invalid SoundCloud track URL"
            );
        }
        api.done();
        let api = Fixture::new([(
            "/resolve?url=https://soundcloud.com/artist/demo-tracks:91abc",
            Ok(json!({})),
        )]);
        assert!(related(&api, "https://soundcloud.com/artist/demo-tracks:91abc").is_ok());
        api.done();
    }
}
