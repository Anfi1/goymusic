use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{yandex_numeric_id, CatalogCall, Reply, RpcResult, ServiceAuthStatus};
use model::{id, thumbnail, track};
use serde_json::{json, Value};
use transport::{Client, Transport};

mod collections;
mod genres;
pub(super) mod lyrics;
mod model;
mod profile;
mod radio;
mod stream;
#[cfg(test)]
mod tests;
mod transport;

const BAD_RESPONSE: &str = "Invalid Yandex Music response";
type Data = Result<Value, String>;

enum Payload<'a> {
    Get,
    PlainDownload,
    DownloadMetadata,
    Form(&'a [(&'a str, &'a str)]),
    Json(&'a Value),
}

trait Api {
    fn request(&self, path: &str, query: &[(&str, &str)], payload: Payload<'_>) -> Data;
    fn get(&self, path: &str, query: &[(&str, &str)]) -> Data {
        self.request(path, query, Payload::Get)
    }
    fn form(&self, path: &str, body: &[(&str, &str)]) -> Data {
        self.request(path, &[], Payload::Form(body))
    }
}

fn results(rows: Vec<Value>) -> Value {
    let mut reply = json!({"status":"ok"});
    reply["results"] = Value::Array(rows);
    reply
}
fn array(data: &Value) -> Result<&[Value], String> {
    data.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| BAD_RESPONSE.into())
}

// Яндекс может вернуть пакет в другом порядке или пропустить часть идентификаторов.
fn tracks(api: &dyn Api, shorts: &[Value]) -> Result<Vec<super::EntityTrack>, String> {
    let mut output = Vec::with_capacity(shorts.len().min(8192));
    let mut keys = Vec::with_capacity(shorts.len().min(500));
    for chunk in shorts.chunks(500) {
        keys.clear();
        keys.extend(chunk.iter().map(|t| id(&t["id"])));
        let mut fields = Vec::with_capacity(chunk.len() + 1);
        fields.push(("with-positions", "True"));
        fields.extend(keys.iter().flatten().map(|s| ("track-ids", s.as_str())));
        if fields.len() == 1 {
            continue;
        }
        let data = api.form("/tracks", &fields)?;
        let by_id: HashMap<_, _> = array(&data)?
            .iter()
            .filter(|t| t["title"].as_str().is_some_and(|s| !s.trim().is_empty()))
            .filter_map(|t| Some((id(&t["id"])?, t)))
            .collect();
        output.extend(
            keys.iter()
                .flatten()
                .filter_map(|k| model::entity(by_id.get(k)?)),
        );
    }
    Ok(output)
}

fn likes(api: &dyn Api, uid: &str) -> Result<super::YandexLikes, String> {
    let data = api.get(
        &format!("/users/{uid}/likes/tracks"),
        &[("if-modified-since-revision", "0")],
    )?;
    let lib = &data["library"];
    if let Some(owner) = lib.get("uid").filter(|v| !v.is_null()) {
        if id(owner).as_deref() != Some(uid) {
            return Err("Yandex account changed".into());
        }
    }
    let shorts = array(&lib["tracks"])?;
    let mut dates = HashMap::new();
    for item in shorts {
        if let (Some(track_id), Some(ts)) = (
            id(&item["id"]),
            item["timestamp"]
                .as_str()
                .and_then(super::parse_iso8601_ms)
                .filter(|&ms| ms > 0),
        ) {
            dates.insert(format!("yandex:{track_id}"), ts);
        }
    }
    // Сразу освобождаем JSON текущей порции, даже если в библиотеке тысячи лайков.
    let rows = tracks(api, shorts)?;
    Ok(super::YandexLikes {
        account_id: Some(uid.to_owned()),
        complete: rows.len() == shorts.len(),
        tracks: rows,
        dates,
    })
}

fn playlists(api: &dyn Api) -> Data {
    let landing = api.get("/landing3/new-playlists", &[])?;
    let keys = array(&landing["newPlaylists"])?
        .iter()
        .filter_map(|p| Some(format!("{}:{}", id(&p["uid"])?, id(&p["kind"])?)))
        .collect::<Vec<_>>();
    if keys.is_empty() {
        return Ok(results(vec![]));
    }
    let mut entries = Vec::new();
    for page in keys.chunks(100) {
        let response = api.get("/playlists", &[("playlistIds", &page.join(","))])?;
        entries.extend(
            array(&response["playlists"])?
                .iter()
                .filter_map(collections::playlist),
        );
    }
    Ok(results(entries))
}

fn releases(api: &dyn Api) -> Data {
    let landing = api.get("/landing3/new-releases", &[])?;
    let keys = array(&landing["newReleases"])?
        .iter()
        .take(30)
        .filter_map(id)
        .collect::<Vec<_>>();
    if keys.is_empty() {
        return Ok(results(vec![]));
    }
    let data = api.form(
        "/albums",
        &keys
            .iter()
            .map(|s| ("album-ids", s.as_str()))
            .collect::<Vec<_>>(),
    )?;
    Ok(results(
        array(&data)?
            .iter()
            .filter_map(collections::release)
            .collect(),
    ))
}

fn station_tracks(
    api: &dyn Api,
    station: &str,
    queue: Option<&str>,
    batches: usize,
    exclude: Option<&str>,
) -> Data {
    let mut cursor = queue.map(str::to_owned);
    let mut seen: HashSet<_> = exclude.into_iter().map(str::to_owned).collect();
    let mut rows = Vec::new();
    let mut batch_id = Value::Null;
    let station = if station.is_empty() {
        "user:onyourwave"
    } else {
        station
    };
    for _ in 0..batches.clamp(1, 5) {
        let query = match cursor.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => ("queue", s),
            None => ("settings2", "True"),
        };
        let res = api.get(&format!("/rotor/station/{station}/tracks"), &[query])?;
        let mut page = radio::wave(&res).ok_or(BAD_RESPONSE)?;
        let Some(next) = page["lastId"].as_str().map(str::to_owned) else {
            break;
        };
        let before = rows.len();
        if let Value::Array(items) = page["results"].take() {
            rows.extend(
                items
                    .into_iter()
                    .filter(|t| id(&t["yandexId"]).is_some_and(|s| seen.insert(s))),
            );
        }
        if rows.len() == before {
            break;
        }
        if batch_id.is_null() {
            batch_id = page["batchId"].take();
        }
        cursor = Some(next);
    }
    let mut reply = results(rows);
    reply["batchId"] = batch_id;
    Ok(reply)
}

fn feedback(api: &dyn Api, station: &str, event: &super::YandexFeedback) -> Data {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let mut body = json!({"type":event.event,"timestamp":now,"from":"desktop_win"});
    if let Some(track) = &event.yandex_id {
        body["trackId"] = Value::String(track.clone());
    }
    if let Some(played) = event.played {
        body["totalPlayedSeconds"] = json!(played);
    }
    let params = event
        .batch_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| ("batch-id", s));
    api.request(
        &format!("/rotor/station/{station}/feedback"),
        params.as_slice(),
        Payload::Json(&body),
    )?;
    Ok(json!({"status":"ok","ok":true}))
}

pub(super) enum Query<'a> {
    SetLiked {
        yandex_id: String,
        liked: bool,
    },
    NewReleases,
    NewPlaylists,
    HomeGenres,
    AlbumTracks {
        album_id: &'a str,
    },
    WaveStations,
    GenreStations {
        genre: String,
    },
    WaveTracks {
        station: String,
        queue: Option<String>,
        batches: usize,
    },
    RotorFeedback {
        station: String,
        feedback: super::YandexFeedback,
    },
    Recommendations {
        yandex_id: &'a str,
    },
    Search {
        query: &'a str,
    },
}

fn execute(op: &Query<'_>, api: &dyn Api, uid: &str) -> Data {
    use Query::*;
    match op {
        SetLiked { yandex_id, liked } => {
            let key = yandex_numeric_id(yandex_id).ok_or("Invalid Yandex Music track ID")?;
            let action = if *liked { "add-multiple" } else { "remove" };
            let ack = api.form(
                &format!("/users/{uid}/likes/tracks/{action}"),
                &[("track-ids", key)],
            )?;
            if !ack.get("revision").is_some_and(|v| !v.is_null()) {
                return Err("Yandex Music rejected rating".into());
            }
            Ok(json!({"status":"ok","liked":liked}))
        }
        NewReleases => releases(api),
        NewPlaylists => playlists(api),
        HomeGenres => Ok(results(genres::genres(array(&api.get("/genres", &[])?)?))),
        AlbumTracks { album_id } => {
            let album = api.get(&format!("/albums/{album_id}/with-tracks"), &[])?;
            if id(&album["id"]).as_deref() != Some(*album_id) {
                return Err(BAD_RESPONSE.into());
            }
            collections::album(&album).ok_or_else(|| BAD_RESPONSE.into())
        }
        WaveStations => {
            let data = api.get("/rotor/stations/dashboard", &[])?;
            Ok(json!({"status":"ok","stations":radio::stations(array(&data["stations"])?,None)}))
        }
        GenreStations { genre } => {
            let tags = genres::tags(genre);
            if tags.is_empty() {
                return Ok(results(vec![]));
            }
            let data = api.get("/rotor/stations/list", &[("language", "ru")])?;
            Ok(results(radio::stations(array(&data)?, Some(tags))))
        }
        WaveTracks {
            station,
            queue,
            batches,
        } => station_tracks(api, station, queue.as_deref(), *batches, None),
        RotorFeedback {
            station,
            feedback: event,
        } => feedback(api, station, event),
        Recommendations { yandex_id } => {
            let data = api.get(&format!("/tracks/{yandex_id}/similar"), &[])?;
            let rows: Vec<_> = data["similarTracks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(track)
                .collect();
            if rows.is_empty() {
                return station_tracks(
                    api,
                    &format!("track:{yandex_id}"),
                    None,
                    1,
                    Some(yandex_id),
                );
            }
            Ok(results(rows))
        }
        Search { query } => {
            let data = api.get(
                "/search",
                &[
                    ("text", *query),
                    ("nocorrect", "False"),
                    ("type", "track"),
                    ("page", "0"),
                    ("playlist-in-best", "True"),
                ],
            )?;
            if !data.is_object() {
                return Err(BAD_RESPONSE.into());
            }
            Ok(results(
                data["tracks"]["results"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(25)
                    .filter_map(track)
                    .collect(),
            ))
        }
    }
}

pub(super) fn account(
    change: Option<&str>,
    call: &CatalogCall,
) -> Result<ServiceAuthStatus, String> {
    let path = profile_path(call)?;
    let net = Transport {
        call,
        deadline: Instant::now() + Duration::from_secs(15),
    };
    let session = match profile::acquire(&net, &path, change) {
        Err(e) if change.is_none() && e == transport::EXPIRED => None,
        other => other?,
    };
    Ok(ServiceAuthStatus {
        connected: session.is_some(),
        account_id: session
            .as_ref()
            .and_then(|s| yandex_numeric_id(&s.uid))
            .map(str::to_owned),
        username: super::required(session.and_then(|s| s.login.clone())),
        avatar_url: None,
    })
}

pub(super) fn stream(id: &str, call: &CatalogCall) -> RpcResult {
    let origin = read(call, Duration::from_secs(30), |api, _| {
        stream::resolve(api, id)
    })?;
    let url = crate::progressive::register_yandex(origin)
        .ok_or("Yandex Music stream buffer unavailable")?;
    Ok(Reply {
        url: Some(url),
        stream_expires: Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                + 45,
        ),
        ..Reply::default()
    })
}

pub(super) fn query(op: Query<'_>, timeout: Duration, call: &CatalogCall) -> RpcResult {
    let mut response = read(call, timeout, |api, uid| execute(&op, api, uid))?;
    let results = response
        .as_object_mut()
        .and_then(|map| map.remove("results"));
    let mut reply = serde_json::from_value::<Reply>(response)
        .map_err(|_| BAD_RESPONSE)?
        .check()?;
    reply.results = results;
    Ok(reply)
}

fn profile_path(call: &CatalogCall) -> Result<std::path::PathBuf, String> {
    super::check_call(call)?;
    crate::service_token_path("yandex_token.txt").ok_or_else(|| profile::UNAVAILABLE.into())
}

fn with_session<T>(
    net: &Transport<'_>,
    path: &std::path::Path,
    session: Option<std::sync::Arc<profile::Session>>,
    load: impl FnOnce(&dyn Api, &str) -> Result<T, String>,
) -> Result<T, String> {
    let session = session.ok_or("Yandex Music is not connected")?;
    let client = Client {
        transport: net,
        token: &session.token,
    };
    let result = load(&client, &session.uid);
    profile::finish(
        &session,
        path,
        result.as_ref().is_err_and(|e| e == transport::EXPIRED),
    )?;
    net.remaining()?;
    result
}

fn read<T>(
    call: &CatalogCall,
    timeout: Duration,
    load: impl FnOnce(&dyn Api, &str) -> Result<T, String>,
) -> Result<T, String> {
    let path = profile_path(call)?;
    let net = Transport {
        call,
        deadline: Instant::now() + timeout,
    };
    let session = profile::acquire(&net, &path, None)?;
    with_session(&net, &path, session, load)
}

pub(super) fn liked_tracks(call: &CatalogCall) -> Result<super::YandexLikes, String> {
    read(call, Duration::from_secs(45), likes)
}

pub(super) fn playlist_tracks(
    kind: &str,
    owner_id: &str,
    call: &CatalogCall,
) -> Result<super::YandexCollectionDetail, String> {
    read(call, Duration::from_secs(60), |api, _| {
        let data = api.get(&format!("/users/{owner_id}/playlists/{kind}"), &[])?;
        let playlist = data
            .as_array()
            .and_then(|rows| rows.first())
            .unwrap_or(&data);
        let rows = tracks(api, array(&playlist["tracks"])?)?;
        Ok(super::YandexCollectionDetail {
            title: super::required(playlist["title"].as_str().map(str::to_owned)),
            album_type: None,
            artists: vec![],
            artist_ids: vec![],
            artwork: None,
            year: None,
            tracks: rows,
        })
    })
}
