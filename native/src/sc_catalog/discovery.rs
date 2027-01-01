use std::collections::HashSet;
use std::io;
use std::thread::{self, ScopedJoinHandle};

use serde_json::{json, Value};

use super::{artwork, collection::track_id, id, thumb, track, Read};
use crate::catalog::{soundcloud_entity_url, SoundCloudEntityKind, CANCELLED, CLOSED};

fn rows(page: &Value) -> impl Iterator<Item = &Value> {
    page["collection"].as_array().into_iter().flatten()
}

fn text(row: &Value, key: &str) -> Value {
    row.get(key).cloned().unwrap_or_else(|| json!(""))
}

fn count(row: &Value, key: &str) -> Value {
    row.get(key).cloned().unwrap_or_else(|| json!(0))
}

fn verified(row: &Value) -> bool {
    row["verified"].as_bool().unwrap_or(false)
}

fn permalink(row: &Value) -> Option<&str> {
    row["permalink_url"].as_str().filter(|url| !url.is_empty())
}

fn avatar(row: &Value) -> String {
    thumb(row["avatar_url"].as_str().unwrap_or_default())
}

fn user_tracks(
    api: &dyn Read,
    endpoint: &str,
    user: &Value,
    permalink_url: &str,
) -> Result<Vec<Value>, String> {
    let mut tracks = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_urls = HashSet::new();
    let mut seen_pages = HashSet::new();
    let mut page = api.get(endpoint, &[("limit", "200".into())])?;
    for index in 0..10 {
        for item in rows(&page) {
            let Some(url) = permalink(item) else { continue };
            let id = track_id(item);
            let unseen = match &id {
                Some(id) => seen_ids.insert(id.clone()),
                None => seen_urls.insert(url.to_owned()),
            };
            if !unseen {
                continue;
            }
            let mut row = track(item, Some(user));
            if let Some(id) = id {
                row["scId"] = json!(id);
            }
            if item["user"]["username"].as_str().is_none_or(str::is_empty) {
                row["artist"] = text(user, "username");
            }
            row["uploaderUrl"] = json!(permalink_url);
            row["plays"] = count(item, "playback_count");
            row["likes"] = count(item, "likes_count");
            tracks.push(row);
            if tracks.len() == 500 {
                return Ok(tracks);
            }
        }
        if index == 9 {
            break;
        }
        let Some(next) = page["next_href"].as_str() else {
            break;
        };
        let valid_path = if next.starts_with('/') {
            next.split_once('?')
                .is_some_and(|(path, _)| path == endpoint)
        } else {
            url::Url::parse(next).is_ok_and(|url| url.path() == endpoint && url.query().is_some())
        };
        if !valid_path || !seen_pages.insert(next.to_owned()) {
            break;
        }
        page = api.next(next)?;
    }
    Ok(tracks)
}

fn collections(page: &Value, user: &Value, album: bool) -> Vec<Value> {
    rows(page)
        .filter_map(|row| {
            let mut item = json!({
                "url": permalink(row)?,
                "title": text(row, "title"),
                "artist": text(user, "username"),
                "thumbUrl": artwork(row, Some(user)),
                "trackCount": count(row, "track_count"),
            });
            if album {
                let year: String = row["created_at"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(4)
                    .collect();
                item["year"] = json!(if year.chars().count() == 4 {
                    year
                } else {
                    String::new()
                });
            }
            Some(item)
        })
        .collect()
}

fn join<T>(worker: io::Result<ScopedJoinHandle<'_, Result<T, String>>>) -> Result<T, String> {
    worker
        .map_err(|_| "Could not start SoundCloud artist request")?
        .join()
        .map_err(|_| "SoundCloud artist request failed")?
}

fn optional_page(result: Result<Value, String>) -> Result<Value, String> {
    let Err(error) = &result else { return result };
    if matches!(
        error.as_str(),
        crate::sc_auth::UNAUTHORIZED | CANCELLED | CLOSED
    ) {
        return result;
    }
    if let Some(status) = error
        .strip_prefix("HTTP ")
        .and_then(|code| code.parse::<u16>().ok())
    {
        if status != 404 && !(500..600).contains(&status) {
            return result;
        }
    }
    Ok(Value::Null)
}

pub(super) fn artist(api: &dyn Read, url: &str) -> Result<Value, String> {
    let url = soundcloud_entity_url(url, SoundCloudEntityKind::Artist)
        .ok_or("Invalid SoundCloud profile URL")?;
    let user = api.get("/resolve", &[("url", url.clone())])?;
    let mut results = Vec::new();
    let mut albums = Vec::new();
    let mut playlists = Vec::new();
    let mut related = Vec::new();
    if let Some(uid) = user
        .get("id")
        .filter(|id| !id.is_null() && **id != json!(0) && **id != json!(""))
    {
        let uid = id(uid)
            .filter(|id| {
                !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())
            })
            .ok_or("Invalid SoundCloud user ID")?;
        let prefix = format!("/users/{uid}");
        let profile = permalink(&user).unwrap_or(&url);
        let (tracks, album_page, playlist_page, followers) = thread::scope(|scope| {
            let tracks = thread::Builder::new().spawn_scoped(scope, || {
                user_tracks(api, &format!("{prefix}/tracks"), &user, profile)
            });
            let albums = thread::Builder::new().spawn_scoped(scope, || {
                api.get(&format!("{prefix}/albums"), &[("limit", "20".into())])
            });
            let playlists = thread::Builder::new().spawn_scoped(scope, || {
                api.get(&format!("{prefix}/playlists"), &[("limit", "20".into())])
            });
            let followers = thread::Builder::new().spawn_scoped(scope, || {
                api.get(&format!("{prefix}/followings"), &[("limit", "10".into())])
            });
            let tracks = join(tracks);
            let albums = optional_page(join(albums));
            let playlists = optional_page(join(playlists));
            let followers = optional_page(join(followers));
            Ok::<_, String>((tracks?, albums?, playlists?, followers?))
        })?;
        results = tracks;
        albums = collections(&album_page, &user, true);
        playlists = collections(&playlist_page, &user, false);
        related = rows(&followers)
            .filter_map(|row| {
                Some(json!({
                    "id": permalink(row)?,
                    "name": text(row, "username"),
                    "thumbUrl": avatar(row),
                    "subscribers": count(row, "followers_count"),
                }))
            })
            .collect();
        results.sort_by(|left, right| {
            right["plays"]
                .as_f64()
                .unwrap_or_default()
                .total_cmp(&left["plays"].as_f64().unwrap_or_default())
        });
    }
    let popular: Vec<_> = results.iter().take(10).collect();
    Ok(json!({
        "status": "ok",
        "name": text(&user, "username"),
        "thumbUrl": avatar(&user),
        "artistPro": verified(&user),
        "verified": verified(&user),
        "description": text(&user, "description"),
        "followersCount": count(&user, "followers_count"),
        "tracksCount": count(&user, "track_count"),
        "results": results,
        "popular": popular,
        "albums": albums,
        "playlists": playlists,
        "related": related,
    }))
}

pub(super) fn extra(api: &dyn Read, query: &str) -> Result<Value, String> {
    let mut artists = Vec::new();
    let mut albums = Vec::new();
    if !query.trim().is_empty() {
        let params = [("q", query.to_owned()), ("limit", "8".into())];
        let (users, pages) = thread::scope(|scope| {
            let albums =
                thread::Builder::new().spawn_scoped(scope, || api.get("/search/albums", &params));
            let users = api.get("/search/users", &params);
            let pages = join(albums);
            Ok::<_, String>((users?, pages?))
        })?;
        artists = rows(&users)
            .filter_map(|row| {
                Some(json!({
                    "url": permalink(row)?,
                    "name": text(row, "username"),
                    "thumbUrl": avatar(row),
                    "source": "soundcloud",
                    "artistPro": verified(row),
                    "verified": verified(row),
                }))
            })
            .collect();
        albums = rows(&pages)
            .filter_map(|row| {
                Some(json!({
                    "url": permalink(row)?,
                    "title": text(row, "title"),
                    "thumbUrl": artwork(row, None),
                    "artist": text(&row["user"], "username"),
                    "uploaderUrl": text(&row["user"], "permalink_url"),
                    "source": "soundcloud",
                }))
            })
            .collect();
    }
    Ok(json!({"status": "ok", "soundcloudExtra": {"artists": artists, "albums": albums}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        response: fn(&str, &[(&str, String)]) -> Result<Value, String>,
    }

    impl Read for Fixture {
        fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
            (self.response)(path, params)
        }

        fn next(&self, url: &str) -> Result<Value, String> {
            (self.response)(url, &[])
        }

        fn authorized(&self) -> bool {
            false
        }
    }

    #[test]
    fn artist_paginates_and_keeps_stable_popularity_order_and_sections() {
        let fixture = Fixture {
            response: |path, params| {
                Ok(match path {
                    "/resolve" => {
                        assert_eq!(params, &[("url", "https://soundcloud.com/artist".into())]);
                        json!({"id": 42, "username": "Artist", "verified": true, "followers_count": 123,
                    "track_count": 3, "avatar_url": "https://i1.sndcdn.com/avatar-large.jpg"})
                    }
                    "/users/42/tracks" => {
                        assert_eq!(params, &[("limit", "200".into())]);
                        json!({"collection": [
                    {"id": 1, "permalink_url": "https://soundcloud.com/artist/one", "title": "One", "duration": 2345,
                     "playback_count": 4, "likes_count": 2},
                    {"id": 2, "permalink_url": "https://soundcloud.com/artist/two", "title": "Two", "playback_count": 9}
                ], "next_href": "https://api-v2.soundcloud.com/users/42/tracks?offset=2"})
                    }
                    "https://api-v2.soundcloud.com/users/42/tracks?offset=2" => {
                        json!({"collection": [
                {"id": 2, "permalink_url": "https://soundcloud.com/artist/two", "title": "Duplicate"},
                {"id": 3, "permalink_url": "https://soundcloud.com/artist/three", "title": "Three", "playback_count": 9}
            ], "next_href": "https://api-v2.soundcloud.com/users/43/tracks?offset=4"})
                    }
                    "/users/42/albums" => json!({"collection": [
                        {"title": "Long Play", "permalink_url": "https://soundcloud.com/artist/sets/album",
                            "track_count": 8, "created_at": "2022-01-02T03:04:05"}
                    ]}),
                    "/users/42/playlists" => json!({"collection": [
                        {"title": "Collection", "permalink_url": "https://soundcloud.com/artist/sets/list"}
                    ]}),
                    "/users/42/followings" => json!({"collection": [
                        {"username": "Second Artist", "permalink_url": "https://soundcloud.com/second", "followers_count": 21}
                    ]}),
                    _ => panic!("Unexpected request {path}"),
                })
            },
        };
        let value = artist(&fixture, "https://soundcloud.com/artist").unwrap();
        assert_eq!(value["status"], "ok");
        assert_eq!(value["artistPro"], true);
        assert_eq!(value["followersCount"], 123);
        assert_eq!(
            value["thumbUrl"],
            "https://i1.sndcdn.com/avatar-t500x500.jpg"
        );
        assert_eq!(value["popular"], value["results"]);
        let tracks = value["results"].as_array().unwrap();
        assert_eq!(
            tracks
                .iter()
                .map(|row| row["title"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["Two", "Three", "One"]
        );
        assert_eq!(tracks[2]["uploaderUrl"], "https://soundcloud.com/artist");
        assert_eq!(tracks[2]["duration"], 2);
        assert_eq!(tracks[2]["likes"], 2);
        assert_eq!(value["albums"][0]["year"], "2022");
        assert_eq!(value["playlists"][0].get("year"), None);
        assert_eq!(value["related"][0]["subscribers"], 21);
    }

    #[test]
    fn search_extra_returns_native_envelope_and_passes_through_parameters() {
        let fixture = Fixture {
            response: |path, params| {
                assert_eq!(
                    params,
                    &[
                        ("q", "  jazz + soul & blues  ".into()),
                        ("limit", "8".into())
                    ]
                );
                match path {
                    "/search/users" => Ok(json!({"collection": [
                        {"username": "Artist", "permalink_url": "https://soundcloud.com/artist", "verified": true},
                        {"username": "Missing link"}
                    ]})),
                    "/search/albums" => Ok(json!({"collection": [
                        {"title": "Album", "permalink_url": "https://soundcloud.com/artist/sets/album",
                         "user": {"username": "Artist", "permalink_url": "https://soundcloud.com/artist",
                            "avatar_url": "https://i1.sndcdn.com/default_avatar-large.jpg"}}
                    ]})),
                    _ => panic!("Unexpected request {path}"),
                }
            },
        };
        assert_eq!(
            extra(&fixture, "  jazz + soul & blues  ").unwrap(),
            json!({
                "status": "ok",
                "soundcloudExtra": {
                    "artists": [{"url": "https://soundcloud.com/artist", "name": "Artist", "thumbUrl": "",
                        "source": "soundcloud", "artistPro": true, "verified": true}],
                    "albums": [{"url": "https://soundcloud.com/artist/sets/album", "title": "Album", "thumbUrl": "",
                        "artist": "Artist", "uploaderUrl": "https://soundcloud.com/artist", "source": "soundcloud"}]
                }
            })
        );
        assert_eq!(
            extra(&fixture, " ").unwrap()["soundcloudExtra"],
            json!({"artists": [], "albums": []})
        );
    }

    #[test]
    fn rejects_invalid_user_ids_and_preserves_http_failures() {
        let invalid = Fixture {
            response: |path, _| {
                assert_eq!(path, "/resolve");
                Ok(json!({"id": "42/../43"}))
            },
        };
        assert_eq!(
            artist(&invalid, "https://soundcloud.com/artist").unwrap_err(),
            "Invalid SoundCloud user ID"
        );

        let limited = Fixture {
            response: |path, _| match path {
                "/resolve" => Ok(json!({"id": 42})),
                "/users/42/followings" => Err("HTTP 429".into()),
                _ => Ok(json!({})),
            },
        };
        assert_eq!(
            artist(&limited, "https://soundcloud.com/artist").unwrap_err(),
            "HTTP 429"
        );
        let denied = Fixture {
            response: |_, _| Err("HTTP 403".into()),
        };
        assert_eq!(extra(&denied, "jazz").unwrap_err(), "HTTP 403");
    }

    #[test]
    fn artist_keeps_tracks_when_optional_sections_fail() {
        let fixture = Fixture {
            response: |path, _| match path {
                "/resolve" => Ok(json!({"id": 42, "username": "Artist"})),
                "/users/42/tracks" => Ok(json!({"collection": [
                    {"urn": "soundcloud:tracks:1", "permalink_url": "https://soundcloud.com/artist/one", "title": "One"},
                    {"id": 1, "permalink_url": "https://soundcloud.com/artist/repost", "title": "Duplicate ID"},
                    {"permalink_url": "https://soundcloud.com/artist/two", "title": "Two"},
                    {"permalink_url": "https://soundcloud.com/artist/three", "title": "Three"},
                    {"permalink_url": "https://soundcloud.com/artist/two", "title": "Duplicate URL"}
                ]})),
                "/users/42/albums" => Err("HTTP 404".into()),
                "/users/42/playlists" => Err("HTTP 503".into()),
                "/users/42/followings" => Err("Could not reach SoundCloud".into()),
                _ => panic!("Unexpected request {path}"),
            },
        };
        let response = artist(&fixture, "https://soundcloud.com/artist").unwrap();
        let tracks = response["results"].as_array().unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0]["scId"], "1");
        assert_eq!(tracks[1]["title"], "Two");
        assert_eq!(tracks[2]["title"], "Three");
        for section in ["albums", "playlists", "related"] {
            assert_eq!(response[section], json!([]));
        }
    }

    #[test]
    fn optional_sections_do_not_hide_access_errors_or_cancellation() {
        for error in [
            crate::sc_auth::UNAUTHORIZED,
            "HTTP 401",
            "HTTP 403",
            "HTTP 429",
            CANCELLED,
            CLOSED,
        ] {
            assert_eq!(optional_page(Err(error.into())).unwrap_err(), error);
        }
    }
}
