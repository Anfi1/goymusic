use serde_json::{json, Value};

use super::{id, thumb, timestamp, track, Read};

const ACCOUNT_UNAVAILABLE: &str = "SoundCloud account unavailable";
const ACCOUNT_READ_FAILED: &str = "Failed to load SoundCloud account";
const INVALID_LIKES: &str = "Invalid SoundCloud likes response";
const INVALID_NEXT: &str = "Invalid SoundCloud likes pagination URL";

fn account_id(account: &Value) -> Option<String> {
    let raw = account.get("id")?;
    if raw.as_u64() == Some(0) {
        return None;
    }
    id(raw).filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

fn value_or_empty(object: &Value, key: &str) -> Value {
    object.get(key).cloned().unwrap_or_else(|| json!(""))
}

pub(super) fn profile(api: &dyn Read) -> Result<Value, String> {
    if !api.authorized() {
        return Ok(json!({"status": "ok", "connected": false}));
    }
    let me = api.get("/me", &[])?;
    account_id(&me).ok_or(ACCOUNT_UNAVAILABLE)?;
    Ok(json!({
        "status": "ok",
        "connected": true,
        "id": me["id"],
        "username": value_or_empty(&me, "username"),
        "avatarUrl": thumb(me["avatar_url"].as_str().unwrap_or_default()),
        "permalinkUrl": value_or_empty(&me, "permalink_url"),
    }))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

fn likes_count(value: &Value) -> Result<Value, String> {
    if !truthy(value) {
        return Ok(json!(0));
    }
    if value.is_i64() || value.is_u64() {
        return Ok(value.clone());
    }
    if let Some(value) = value.as_str() {
        let value = value.trim();
        if let Ok(count) = value.parse::<u64>() {
            return Ok(json!(count));
        }
        if let Ok(count) = value.parse::<i64>() {
            return Ok(json!(count));
        }
    }
    if let Some(value) = value.as_f64() {
        if value >= i64::MIN as f64 && value < i64::MAX as f64 {
            return Ok(json!(value as i64));
        }
    }
    if value == &Value::Bool(true) {
        return Ok(json!(1));
    }
    Err("Invalid SoundCloud likes summary".into())
}

pub(super) fn head(api: &dyn Read) -> Result<(usize, Vec<String>), String> {
    if !api.authorized() {
        return Err("Missing SoundCloud token".into());
    }
    let me = api.get("/me", &[])?;
    let uid = account_id(&me).ok_or(ACCOUNT_READ_FAILED)?;
    let count = likes_count(&me["likes_count"])?
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("Invalid SoundCloud likes summary")?;
    let page = api.get(
        &format!("/users/{uid}/track_likes"),
        &[("limit", "15".into())],
    )?;
    if page.is_null() {
        return Err("Failed to load SoundCloud likes head".into());
    }
    if !page.is_object() {
        return Err(INVALID_LIKES.into());
    }
    let entries = &page["collection"];
    let collection = if truthy(entries) {
        entries.as_array().ok_or(INVALID_LIKES)?.as_slice()
    } else {
        &[]
    };
    let mut ids = Vec::new();
    for item in collection {
        let row = &item["track"];
        if !item.is_object() || (truthy(row) && !row.is_object()) {
            return Err(INVALID_LIKES.into());
        }
        if let Some(track_id) = id(&row["id"]) {
            ids.push(track_id);
        }
    }
    Ok((count, ids))
}

pub(super) fn likes(api: &dyn Read, emit: &mut dyn FnMut(Value)) -> Result<bool, String> {
    if !api.authorized() {
        return Ok(false);
    }
    let me = api.get("/me", &[])?;
    let uid = account_id(&me).ok_or(ACCOUNT_READ_FAILED)?;
    let path = format!("/users/{uid}/track_likes");
    let mut page = api.get(
        &path,
        &[("limit", "200".into()), ("linked_partitioning", "1".into())],
    )?;
    let mut pages = std::collections::HashSet::new();
    let mut complete = true;
    const MAX_PAGES: usize = 100;
    for number in 1..=MAX_PAGES {
        let collection = page["collection"].as_array().ok_or(INVALID_LIKES)?;
        if collection.len() > 200 {
            return Err(INVALID_LIKES.into());
        }
        for item in collection {
            let row = &item["track"];
            if !row.is_object() || !truthy(&row["permalink_url"]) {
                complete = false;
                continue;
            }
            let Some(sc_id) = super::collection::track_id(row) else {
                complete = false;
                continue;
            };
            let owner = row.get("user").filter(|user| user.is_object());
            let mut item_value = track(row, owner);
            item_value["scId"] = json!(sc_id);
            let liked_at = item["created_at"].as_str().map_or(0, timestamp);
            item_value["likedAt"] = json!(liked_at);
            emit(item_value);
        }
        let next = &page["next_href"];
        if next.is_null() || next.as_str() == Some("") {
            break;
        }
        if number == MAX_PAGES {
            complete = false;
            break;
        }
        let next = next.as_str().ok_or(INVALID_NEXT)?;
        let url = super::transport::page_url(next)?;
        if url.path() != path {
            return Err(INVALID_NEXT.into());
        }
        if !pages.insert(url) {
            complete = false;
            break;
        }
        page = api.next(next)?;
    }
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct Fixture {
        authorized: bool,
        replies: Mutex<VecDeque<Result<Value, String>>>,
        calls: Mutex<Vec<String>>,
    }

    impl Fixture {
        fn new(replies: impl IntoIterator<Item = Value>) -> Self {
            Self {
                authorized: true,
                replies: Mutex::new(replies.into_iter().map(Ok).collect()),
                calls: Mutex::default(),
            }
        }

        fn reply(&self) -> Result<Value, String> {
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected fixture call")
        }
    }

    impl Read for Fixture {
        fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
            let query = params
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join("&");
            self.calls.lock().unwrap().push(if query.is_empty() {
                path.into()
            } else {
                format!("{path}?{query}")
            });
            self.reply()
        }

        fn next(&self, url: &str) -> Result<Value, String> {
            self.calls.lock().unwrap().push(url.to_owned());
            self.reply()
        }

        fn authorized(&self) -> bool {
            self.authorized
        }
    }

    fn read_likes(api: &dyn Read) -> Result<Value, String> {
        let mut rows = Vec::new();
        let complete = likes(api, &mut |value| rows.push(value))?;
        Ok(json!({"status":"ok","complete":complete,"results":rows}))
    }

    #[test]
    fn profile_preserves_numeric_id_and_rejects_non_decimal_id() {
        let api = Fixture::new([json!({
            "id": 9_007_199_254_740_993_u64,
            "username": "Listener",
            "avatar_url": "https://i1.sndcdn.com/test-large.jpg",
            "permalink_url": "https://soundcloud.com/listener",
        })]);
        assert_eq!(
            profile(&api).unwrap(),
            json!({
                "status":"ok", "connected":true, "id":9_007_199_254_740_993_u64,
                "username":"Listener", "avatarUrl":"https://i1.sndcdn.com/test-t500x500.jpg",
                "permalinkUrl":"https://soundcloud.com/listener",
            })
        );
        let bad = Fixture::new([json!({"id":"17/../other"})]);
        assert!(head(&bad).is_err());
        assert_eq!(*bad.calls.lock().unwrap(), ["/me"]);
    }

    #[test]
    fn disconnected_contract_skips_all_requests() {
        let mut api = Fixture::new([]);
        api.authorized = false;
        assert_eq!(
            profile(&api).unwrap(),
            json!({"status":"ok", "connected":false})
        );
        assert_eq!(
            read_likes(&api).unwrap(),
            json!({"status":"ok", "results":[], "complete":false})
        );
        assert_eq!(head(&api).unwrap_err(), "Missing SoundCloud token");
        assert!(api.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn head_converts_numeric_counts_and_keeps_order() {
        let api = Fixture::new([
            json!({"id":"42", "likes_count":"17"}),
            json!({"collection":[{"track":{"id":2}}, {"track":{"id":"1"}}, {"track":null}]}),
        ]);
        assert_eq!(
            head(&api).unwrap(),
            (17, vec!["2".to_owned(), "1".to_owned()])
        );
        assert_eq!(
            *api.calls.lock().unwrap(),
            ["/me", "/users/42/track_likes?limit=15"]
        );
    }

    #[test]
    fn likes_uses_next_href_and_marks_invalid_items_as_partial() {
        let next = "https://api-v2.soundcloud.com/users/42/track_likes?offset=200";
        let api = Fixture::new([
            json!({"id":42}),
            json!({"collection":[{"track":{"id":9}}], "next_href":next}),
            json!({"collection":[{"track":{
                "id":7, "permalink_url":"https://soundcloud.com/artist/song", "title":"Song",
                "duration": 2_500, "user":{"username":"Artist", "permalink_url":"https://soundcloud.com/artist"}
            },"created_at":"1970-01-01T00:00:07Z"}]}),
        ]);
        assert_eq!(
            read_likes(&api).unwrap(),
            json!({
                "status":"ok", "complete":false,
                "results":[{"url":"https://soundcloud.com/artist/song","title":"Song","artist":"Artist",
                    "duration":2,"thumbUrl":"","source":"soundcloud","scId":"7",
                    "uploaderUrl":"https://soundcloud.com/artist","likedAt":7000}],
            })
        );
        assert_eq!(
            *api.calls.lock().unwrap(),
            [
                "/me",
                "/users/42/track_likes?limit=200&linked_partitioning=1",
                next
            ]
        );
    }

    #[test]
    fn keeps_urn_likes_and_rejects_swapped_account_pagination() {
        let api = Fixture::new([
            json!({"id":42}),
            json!({"collection":[
                {"track":{"urn":"soundcloud:tracks:7","permalink_url":"https://soundcloud.com/a/b"}},
                {"track":{"permalink_url":"https://soundcloud.com/a/c"}}
            ]}),
        ]);
        let result = read_likes(&api).unwrap();
        assert_eq!(result["results"][0]["scId"], "7");
        assert_eq!(result["complete"], false);
        let other = Fixture::new([
            json!({"id":42}),
            json!({"collection":[],"next_href":"/users/88/track_likes?offset=2"}),
        ]);
        assert_eq!(read_likes(&other).unwrap_err(), INVALID_NEXT);
        assert_eq!(other.calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn likes_pass_the_old_limit_and_forward_each_page_before_fetching_more() {
        let mut pages = vec![json!({"id":42})];
        for page in 0..6 {
            let entries: Vec<_> = (0..if page == 5 { 1 } else { 200 })
                .map(|n| {
                    let id = page * 200 + n + 1;
                    json!({"track":{"id":id,"permalink_url":format!("track/{id}")}})
                })
                .collect();
            let next =
                (page < 5).then(|| format!("/users/42/track_likes?offset={}", (page + 1) * 200));
            pages.push(json!({"collection":entries,"next_href":next}));
        }
        let api = Fixture::new(pages);
        let mut seen = 0;
        let complete = likes(&api, &mut |row| {
            assert_eq!(api.calls.lock().unwrap().len(), 2 + seen / 200);
            seen += 1;
            assert_eq!(row["scId"], seen.to_string());
        })
        .unwrap();
        assert!(complete);
        assert_eq!(seen, 1001);
    }

    #[test]
    fn too_many_pages_still_mark_the_snapshot_partial() {
        let api = Fixture::new(std::iter::once(json!({"id":42})).chain((1..=100).map(
            |p| json!({"collection":[],"next_href":format!("/users/42/track_likes?offset={p}")}),
        )));
        assert!(!likes(&api, &mut |_| panic!()).unwrap());
        assert_eq!(api.calls.lock().unwrap().len(), 101);
    }

    #[test]
    fn invalid_continuations_are_not_successful_final_pages() {
        for next in [json!(false), json!([]), json!(0), json!({})] {
            let api = Fixture::new([
                json!({"id":42}),
                json!({"collection":[],"next_href":next}),
            ]);
            assert_eq!(read_likes(&api).unwrap_err(), INVALID_NEXT);
        }
    }

    #[test]
    fn repeated_cursor_and_errors_never_return_a_complete_partial_snapshot() {
        let next = "https://api-v2.soundcloud.com/users/42/track_likes?after=1";
        let api = Fixture::new(std::iter::once(json!({"id":42})).chain(std::iter::repeat_n(
            json!({"collection":[],"next_href":next}),
            5,
        )));
        assert_eq!(
            read_likes(&api).unwrap(),
            json!({"status":"ok", "results":[], "complete":false})
        );
        assert_eq!(api.calls.lock().unwrap().len(), 3);
        for status in [crate::sc_auth::UNAUTHORIZED, "HTTP 403", "HTTP 429"] {
            let api = Fixture::new([json!({"id":42}), json!({"collection":[],"next_href":next})]);
            api.replies.lock().unwrap().push_back(Err(status.into()));
            assert_eq!(read_likes(&api).unwrap_err(), status);
        }
        let oversized = Fixture::new([json!({"id":42}), json!({"collection":vec![json!({});201]})]);
        assert_eq!(read_likes(&oversized).unwrap_err(), INVALID_LIKES);
        let broken = Fixture::new([json!({"id":42}), json!({"collection":{}})]);
        assert_eq!(read_likes(&broken).unwrap_err(), INVALID_LIKES);
        let empty = Fixture::new([json!({"id":42}), json!({"collection":[]})]);
        assert_eq!(
            read_likes(&empty).unwrap(),
            json!({"status":"ok", "results":[], "complete":true})
        );
    }
}
