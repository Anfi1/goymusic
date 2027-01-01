use super::super::{check_call, lock, CatalogCall, Reply, CANCELLED};
use super::{liked_item, session, shelf, transport, Failure};
use crate::stream_disk::Account;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(in crate::catalog) enum LikedRoute {
    Native(Account),
    Legacy,
}

fn header(doc: &Value) -> Result<(&Value, &Value), Failure> {
    let layout = &doc["contents"]["twoColumnBrowseResultsRenderer"];
    let top = &layout["tabs"][0]["tabRenderer"]["content"]["sectionListRenderer"]["contents"][0];
    let detail = top
        .get("musicEditablePlaylistDetailHeaderRenderer")
        .map_or(top, |wrapper| &wrapper["header"]);
    let head = detail
        .get("musicResponsiveHeaderRenderer")
        .filter(|h| h.is_object())
        .ok_or(Failure::Format)?;
    let shelf = &layout["secondaryContents"]["sectionListRenderer"]["contents"][0]
        ["musicPlaylistShelfRenderer"];
    Ok((head, shelf))
}

fn metadata(head: &Value) -> Reply {
    let title: String = head["title"]["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| run["text"].as_str())
        .collect();
    let year = head["subtitle"]["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .filter_map(|run| run["text"].as_str())
        .find(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_owned);
    let track_count = head["secondSubtitle"]["runs"]
        .as_array()
        .and_then(|runs| runs.get(if runs.len() > 3 { 2 } else { 0 }))
        .and_then(|r| r["text"].as_str())
        .and_then(|s| {
            s.chars()
                .filter(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok()
        });
    let thumb_url = head["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"]
        .as_array()
        .and_then(|sizes| sizes.last())
        .and_then(|v| v["url"].as_str())
        .map(str::to_owned);
    Reply {
        id: Some("LM".into()),
        title: Some(title),
        year,
        track_count,
        thumb_url,
        owned: Some(true),
        privacy: Some("PRIVATE".into()),
        ..Reply::default()
    }
}

fn parse(doc: &Value, continuation: bool) -> Result<Reply, Failure> {
    let (mut reply, items) = if continuation {
        (Reply::default(), shelf::continuation(doc))
    } else {
        let (head, list) = header(doc)?;
        (metadata(head), shelf::initial(list))
    };
    let items = items.map_err(|_| Failure::Format)?;
    let tracks = liked_item::parse(items.items).map_err(|_| Failure::Format)?;
    reply.unavailable_count = Some(
        items
            .count
            .checked_sub(tracks.len())
            .ok_or(Failure::Format)?,
    );
    reply.tracks = Some(tracks);
    reply.continuation = items.cursor.map(str::to_owned);
    Ok(reply)
}

fn collect(
    limit: Option<usize>,
    cursor: Option<&str>,
    mut fetch: impl FnMut(Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    super::playlist::collect_pages(limit, cursor, crate::MAX_LIKED_CONTINUATIONS, |token| {
        let body = match token {
            Some(token) => json!({"continuation":token}),
            None => json!({"browseId":"VLLM"}),
        };
        parse(&fetch(body)?, token.is_some())
    })
}

pub(in crate::catalog) fn read(
    limit: Option<usize>,
    cursor: Option<&str>,
    call: &CatalogCall,
    started: Instant,
) -> Result<Option<Reply>, String> {
    check_call(call)?;
    let (route, fresh) = {
        let mut state = lock(&call.state);
        let fresh = state.liked_route.is_none();
        let route = state
            .liked_route
            .get_or_insert_with(|| {
                Account::current().map_or(LikedRoute::Legacy, LikedRoute::Native)
            })
            .clone();
        (route, fresh)
    };
    let LikedRoute::Native(account) = route else {
        return Ok(None);
    };
    let legacy = || {
        check_call(call)?;
        account.profile().ok_or(CANCELLED)?;
        lock(&call.state).liked_route = Some(LikedRoute::Legacy);
        Ok(None)
    };
    let deadline = started + Duration::from_secs(45);
    let data = collect(limit, cursor, |body| {
        session::request(&account, call, |headers| {
            transport::browse(body, headers, call, deadline)
        })
    });
    check_call(call)?;
    account.profile().ok_or(CANCELLED)?;
    match data {
        Ok(reply) => Ok(Some(reply)),
        // Не смешиваем страницы разных клиентов внутри одного обхода.
        Err(Failure::Format | Failure::Playlist) if fresh || cursor.is_none() => legacy(),
        Err(Failure::Stop(message)) => Err(message),
        Err(_) => Err(super::super::INVALID_LIKED_CURSOR.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn doc(cursor: &str) -> Value {
        let mut shelf = json!({"contents":[]});
        if !cursor.is_empty() {
            shelf["continuations"] = json!([{"nextContinuationData":{"continuation":cursor}}])
        }
        let header = json!({"musicResponsiveHeaderRenderer":{
            "title":{"runs":[{"text":"Liked "},{"text":"Songs"}]},
            "subtitle":{"runs":[{"text":"Private"},{"text":"2026"}]},
            "secondSubtitle":{"runs":[{"text":"123 views"},{},{"text":"4\u{a0}451 songs"},{},{"text":"3 days"}]}
        }});
        json!({"contents":{"twoColumnBrowseResultsRenderer":{
            "tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":[header]}}}}],
            "secondaryContents":{"sectionListRenderer":{"contents":[{"musicPlaylistShelfRenderer":shelf}]}}
        }}})
    }

    #[test]
    fn head_is_one_page_and_count_is_not_loaded_rows() {
        let mut requests = 0;
        let page = collect(None, None, |body| {
            assert_eq!(body["browseId"], "VLLM");
            requests += 1;
            Ok(doc("next"))
        })
        .unwrap();
        assert_eq!(requests, 1);
        assert_eq!(page.track_count, Some(4451));
        assert_eq!(page.title.as_deref(), Some("Liked Songs"));
        assert_eq!(page.year.as_deref(), Some("2026"));
        assert_eq!(page.continuation.as_deref(), Some("next"));
        assert!(page.tracks.unwrap().is_empty());
    }

    #[test]
    fn missing_count_is_unknown_and_continuation_is_opaque() {
        let mut first = doc("x%2B+&");
        let top = &mut first["contents"]["twoColumnBrowseResultsRenderer"]["tabs"][0]
            ["tabRenderer"]["content"]["sectionListRenderer"]["contents"][0];
        top["musicResponsiveHeaderRenderer"]["secondSubtitle"] = Value::Null;
        *top = json!({"musicEditablePlaylistDetailHeaderRenderer":{"header":top.clone()}});
        let mut requests = 0;
        let page=collect(Some(100),None,|body|{
            requests+=1;
            if requests==1{return Ok(first.take())}
            assert_eq!(body,json!({"continuation":"x%2B+&"}));
            Ok(json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":[]}}]}))
        }).unwrap();
        assert_eq!(requests, 2);
        assert_eq!(page.track_count, None);
        assert!(page.continuation.is_none());
    }

    #[test]
    fn explicit_page_checks_the_cursor_before_and_after_the_request() {
        for token in ["", " ", "a\nb", &"x".repeat(16385)] {
            assert!(matches!(
                collect(None, Some(token), |_| unreachable!()),
                Err(Failure::Format)
            ));
        }
        let mut calls = 0;
        for token in ["again", "next"] {
            let page = collect(Some(50), Some("again"), |body| {
                calls += 1;
                assert_eq!(body, json!({"continuation":"again"}));
                Ok(
                    json!({"onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{
                        "continuationItems":[], "continuations":[{"nextContinuationData":{"continuation":token}}]
                    }}]}),
                )
            });
            if token == "again" {
                assert!(matches!(page, Err(Failure::Stop(_))));
            } else {
                assert_eq!(page.unwrap().continuation.as_deref(), Some("next"));
            }
        }
        assert_eq!(calls, 2);
    }

    #[test]
    fn terminal_errors_cannot_be_empty_successes() {
        let mut n = 0;
        let repeated = collect(Some(3), None, |_| {
            n += 1;
            if n == 1 {
                return Ok(doc("next"));
            }
            Ok(
                json!({"continuationContents":{"musicPlaylistShelfContinuation":{
                    "contents":[], "continuations":[{"nextContinuationData":{"continuation":"next"}}]
                }}}),
            )
        });
        assert!(matches!(repeated, Err(Failure::Stop(_))));
        assert_eq!(n, 2);
        assert!(matches!(parse(&json!({}), false), Err(Failure::Format)));
    }
}
