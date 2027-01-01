use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{json, Value};

use super::{check_call, CatalogCall, Reply, RpcResult};
use timestamp::timestamp;
pub(crate) use timestamp::parse_iso8601_ms;
use transport::Client;

mod account;
mod bootstrap;
mod collection;
mod comments;
mod discovery;
mod radio;
mod stream;
mod timestamp;
mod transport;

trait Read: Sync {
    fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String>;
    fn next(&self, url: &str) -> Result<Value, String>;
    fn authorized(&self) -> bool;
}

fn id(value: &Value) -> Option<String> {
    let n = value.as_u64().or_else(|| {
        let s = value.as_str()?;
        if s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    })?;
    (n > 0).then(|| n.to_string())
}

fn thumb(url: &str) -> String {
    url.replace("-large.", "-t500x500.")
}

fn artwork(row: &Value, owner: Option<&Value>) -> String {
    [
        Some(&row["artwork_url"]),
        Some(&row["user"]["avatar_url"]),
        owner.map(|owner| &owner["avatar_url"]),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .find(|url| !url.trim().is_empty())
    .filter(|url| !url.contains("default_avatar"))
    .map_or_else(String::new, thumb)
}

fn track(row: &Value, owner: Option<&Value>) -> Value {
    let uploader = |key: &str| {
        row["user"][key]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| owner?[key].as_str())
            .unwrap_or_default()
    };
    let sc_id = id(&row["id"]).or_else(|| row["urn"].as_str().map(str::to_owned));
    json!({
        "url": row["permalink_url"].as_str().unwrap_or_default(),
        "title": row["title"].as_str().unwrap_or_default(),
        "artist": uploader("username"),
        "duration": row["duration"].as_u64().unwrap_or_default() / 1000,
        "thumbUrl": artwork(row,owner),
        "source": "soundcloud",
        "scId": sc_id.unwrap_or_default(),
        "uploaderUrl": uploader("permalink_url"),
    })
}

fn search(api: &dyn Read, query: &str, limit: u8) -> Result<Value, String> {
    let limit = limit.clamp(1, 40);
    let response = api.get(
        "/search/tracks",
        &[("q", query.to_owned()), ("limit", limit.to_string())],
    )?;
    let rows = response["collection"]
        .as_array()
        .ok_or("Invalid SoundCloud search response")?;
    let results: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["permalink_url"]
                .as_str()
                .and_then(super::soundcloud_track_url)
                .is_some()
                && row["title"].as_str().is_some_and(|s| !s.trim().is_empty())
        })
        .take(usize::from(limit))
        .map(|row| track(row, None))
        .collect();
    Ok(json!({"status":"ok","results":results}))
}

pub(super) enum Query<'a> {
    Search(&'a str, u8),
    Extra(&'a str),
    Artist(&'a str),
    Album(&'a str),
    Playlist(&'a str),
    Track(&'a str),
    Related(&'a str, Option<&'a str>),
    Stations(Option<&'a str>),
    Station(&'a str, Option<&'a str>),
    Comments(&'a str, Option<&'a str>),
    Me(&'a str),
    Stream(&'a str, &'a str),
}

impl Query<'_> {
    fn parameters(&self) -> (Option<&str>, u64) {
        use Query::*;
        match self {
            Search(..) | Extra(_) | Track(_) => (None, 13),
            Artist(_) => (None, 60),
            Album(_) => (None, 120),
            Playlist(_) => (None, 45),
            Related(_, token) => (*token, 20),
            Stations(token) | Station(_, token) => (*token, 30),
            Comments(..) => (None, 30),
            Me(token) => (Some(token), 20),
            Stream(_, token) => (Some(token), 30),
        }
    }

    pub(super) fn run(self, call: &CatalogCall) -> RpcResult {
        let (token, seconds) = self.parameters();
        with_client(token, seconds, call, |api| self.read(api))
    }

    fn read(&self, api: &dyn Read) -> RpcResult {
        use Query::*;
        let result = match self {
            Comments(url, continuation) => return comments::fetch(api, url, *continuation),
            Me(_) => account::profile(api),
            Search(query, limit) => search(api, query, *limit),
            Extra(query) => discovery::extra(api, query),
            Artist(url) => discovery::artist(api, url),
            Album(url) => collection::album(api, url),
            Playlist(url) => collection::playlist(api, url),
            Track(url) => collection::resolve(api, url),
            Related(url, _) => radio::related(api, url),
            Stations(_) => radio::stations(api),
            Station(id, _) => radio::station(api, id),
            Stream(id, _) => return stream::resolve(api, id),
        }?;
        serde_json::from_value::<Reply>(result)
            .map_err(|_| "Invalid SoundCloud response")?
            .check()
    }
}

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Permit;

impl Permit {
    fn acquire() -> Result<Self, String> {
        let previous = ACTIVE.fetch_add(1, Ordering::Relaxed);
        if previous >= super::MAX_PENDING {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
            return Err(super::CATALOG_BUSY.into());
        }
        Ok(Self)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn with_client<T>(
    token: Option<&str>,
    seconds: u64,
    call: &CatalogCall,
    read: impl FnOnce(&dyn Read) -> Result<T, String>,
) -> Result<T, String> {
    let client = Client::new(token, Duration::from_secs(seconds), call);
    check_call(call)?;
    let result = Permit::acquire().and_then(|_permit| read(&client));
    check_call(call)?;
    result
}

pub(super) fn likes(
    token: &str,
    call: &CatalogCall,
    emit: &mut dyn FnMut(Value),
) -> Result<bool, String> {
    with_client(Some(token), 90, call, |api| account::likes(api, emit))
}

pub(super) fn head(token: &str, call: &CatalogCall) -> Result<(usize, Vec<String>), String> {
    with_client(Some(token), 30, call, account::head)
}

pub(super) fn client_id(call: &CatalogCall) -> Result<String, String> {
    let client = Client::new(None, Duration::from_secs(15), call);
    check_call(call)?;
    let _permit = Permit::acquire()?;
    let id = client.public_client_id()?;
    check_call(call)?;
    Ok(id)
}

pub(super) fn refresh_client_id(call: &CatalogCall) -> Result<String, String> {
    let client = Client::new(None, Duration::from_secs(15), call);
    check_call(call)?;
    let _permit = Permit::acquire()?;
    let id = client.refresh_public_client_id()?;
    check_call(call)?;
    Ok(id)
}

pub(super) fn resolve_track_v2(
    token: &str,
    track_ref: &str,
    call: &CatalogCall,
) -> Result<(String, u64, Value), String> {
    with_client(Some(token), 20, call, |api| {
        if !api.authorized() {
            return Err(crate::sc_auth::UNAUTHORIZED.into());
        }
        let uid = match crate::sc_auth::account_id().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
            Some(id) => id,
            None => {
                let me = api.get("/me", &[])?;
                id(&me["id"]).ok_or("SoundCloud account unavailable")?
            }
        };
        let track = if let Some(urn) = crate::sc_likes::track_urn(track_ref) {
            let numeric = urn
                .strip_prefix("soundcloud:tracks:")
                .ok_or("Invalid SoundCloud track")?;
            api.get(&format!("/tracks/{numeric}"), &[])?
        } else {
            let link = crate::sc_likes::url_key(track_ref).ok_or("Invalid SoundCloud track URL")?;
            api.get("/resolve", &[("url", link)])?
        };
        let numeric_id = track["id"]
            .as_u64()
            .filter(|&n| n > 0)
            .ok_or("Invalid SoundCloud track response")?;
        Ok((uid, numeric_id, track))
    })
}

pub(super) fn user_recent_like_ids(
    token: &str,
    uid: &str,
    call: &CatalogCall,
) -> Result<Vec<u64>, String> {
    if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid SoundCloud account".into());
    }
    with_client(Some(token), 15, call, |api| {
        let page = api.get(&format!("/users/{uid}/track_likes"), &[("limit", "50".into())])?;
        let ids = page["collection"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["track"]["id"].as_u64())
            .collect();
        Ok(ids)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Query::*;

    #[test]
    fn native_routes_preserve_deadlines_and_honor_cancellation_before_access() {
        let call = CatalogCall::new();
        call.cancel();
        for (request, authenticated, timeout) in [
            (Search("fixture", 5), false, 13),
            (Extra("fixture"), false, 13),
            (Artist("fixture"), false, 60),
            (Album("fixture"), false, 120),
            (Playlist("fixture"), false, 45),
            (Track("fixture"), false, 13),
            (Related("fixture", Some("fixture")), true, 20),
            (Stations(None), false, 30),
            (Station("fixture", Some("fixture")), true, 30),
            (Comments("fixture", Some("next")), false, 30),
            (Me("fixture"), true, 20),
            (Stream("42", "fixture"), true, 30),
        ] {
            let (access, seconds) = request.parameters();
            assert_eq!(access.is_some(), authenticated);
            assert_eq!(seconds, timeout);
            assert!(matches!(request.run(&call),Err(e) if e==super::super::CANCELLED));
        }
        assert!(
            matches!(likes("fixture",&call,&mut |_|panic!()),Err(e) if e==super::super::CANCELLED)
        );
        assert!(matches!(head("fixture",&call),Err(e) if e==super::super::CANCELLED));
    }
}
