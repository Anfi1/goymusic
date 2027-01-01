use super::super::{check_call, CatalogCall, CommentRow, Reply, RpcResult};
use super::public::{self, Page};
use super::Failure;
use serde_json::Value;
use std::time::{Duration, Instant};

pub(in crate::catalog) fn read(
    video: &str,
    continuation: Option<&str>,
    timeout: Duration,
    call: &CatalogCall,
) -> RpcResult {
    let deadline = Instant::now() + timeout;
    let result = fetch(video, continuation, |page| {
        public::request(page, call, deadline)
    });
    check_call(call)?;
    result.map_err(|e| match e {
        Failure::Stop(error) => error,
        Failure::Playlist => "Video unavailable".into(),
        Failure::Format => "Invalid YouTube comments".into(),
    })
}

fn fetch(
    video: &str,
    continuation: Option<&str>,
    mut request: impl FnMut(Page<'_>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let mut reply = Reply {
        status: Some("ok".into()),
        ..Reply::default()
    };
    let token = if let Some(token) = continuation {
        token.to_owned()
    } else {
        let doc = request(Page::Comments(video))?;
        let (description, cursor) = initial(&doc)?;
        reply.description = description;
        let Some(cursor) = cursor else {
            return Ok(reply);
        };
        cursor
    };
    let page = request(Page::MoreComments(&token))?;
    reply.comments = Some(rows(&page)?);
    reply.continuation = next(&page)?.filter(|s| s != &token);
    Ok(reply)
}

fn cursor(item: &Value) -> Result<Option<String>, Failure> {
    let Some(renderer) = item.get("continuationItemRenderer") else {
        return Ok(None);
    };
    let token = renderer["continuationEndpoint"]["continuationCommand"]["token"]
        .as_str()
        .or_else(|| {
            renderer["button"]["buttonRenderer"]["command"]["continuationCommand"]["token"].as_str()
        })
        .ok_or(Failure::Format)?;
    if token.trim().is_empty() {
        return Ok(None);
    }
    public::valid_token(token)
        .then(|| Some(token.to_owned()))
        .ok_or(Failure::Format)
}

fn initial(doc: &Value) -> Result<(Option<String>, Option<String>), Failure> {
    if !doc.is_object()
        || doc.get("error").is_some()
        || !(doc["contents"].is_object() || doc["engagementPanels"].is_array())
    {
        return Err(Failure::Format);
    }
    let mut description = None;
    let mut token = None;
    let mut stack = vec![&doc["engagementPanels"], &doc["contents"]];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if description.is_none() {
                    description = node["attributedDescription"]["content"]
                        .as_str()
                        .map(str::to_owned);
                }
                if let Some(section) = node.get("itemSectionRenderer") {
                    if section["sectionIdentifier"] == "comment-item-section" {
                        if token.is_none() {
                            if let Some(last) =
                                section["contents"].as_array().and_then(|a| a.last())
                            {
                                token = cursor(last)?;
                            }
                        }
                        continue;
                    }
                }
                if token.is_some() && description.is_some() {
                    break;
                }
                for (key, value) in map.iter().rev() {
                    if !matches!(
                        key.as_str(),
                        "secondaryResults" | "commentRepliesRenderer" | "sortFilterSubMenuRenderer"
                    ) {
                        stack.push(value)
                    }
                }
            }
            Value::Array(items) => stack.extend(items.iter().rev()),
            _ => {}
        }
    }
    Ok((description, token))
}

// Внутри веток и сортировки есть свои ссылки. Продолжение списка находится в последней строке основного блока.
fn next(page: &Value) -> Result<Option<String>, Failure> {
    for command in super::continuation_commands(page)?.into_iter().rev() {
        if command["targetId"].as_str().is_some_and(|t| {
            !matches!(
                t,
                "comments-section" | "comment-item-section" | "engagement-panel-comments-section"
            )
        }) {
            continue;
        }
        if command["continuationItems"].is_null() {
            continue;
        }
        let items = command["continuationItems"]
            .as_array()
            .ok_or(Failure::Format)?;
        if let Some(last) = items.last() {
            if last.get("commentsHeaderRenderer").is_some() {
                continue;
            }
            if let Some(token) = cursor(last)? {
                return Ok(Some(token));
            }
        }
    }
    Ok(None)
}

fn opt_obj<'a>(v: &'a Value, k: &str) -> Result<Option<&'a Value>, Failure> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(o) if o.is_object() => Ok(Some(o)),
        _ => Err(Failure::Format),
    }
}

fn non_empty(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn rows(doc: &Value) -> Result<Vec<CommentRow>, Failure> {
    if !doc.is_object() || doc.get("error").is_some() {
        return Err(Failure::Format);
    }
    let Some(fu) = opt_obj(doc, "frameworkUpdates")? else {
        return if super::RESPONSE_LISTS.iter().any(|key| doc[*key].is_array()) {
            Ok(Vec::new())
        } else {
            Err(Failure::Format)
        };
    };
    let Some(ebu) = opt_obj(fu, "entityBatchUpdate")? else {
        return Ok(Vec::new());
    };
    let mutations = match ebu.get("mutations") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        _ => return Err(Failure::Format),
    };
    let mut out = Vec::new();
    for m in mutations {
        let c = match m.get("payload").and_then(|p| p.get("commentEntityPayload")) {
            None | Some(Value::Null) => continue,
            Some(o) if o.is_object() => o,
            _ => return Err(Failure::Format),
        };
        let props = c.get("properties");
        let author = c
            .get("author")
            .and_then(|a| a.get("displayName"))
            .and_then(non_empty);
        let text = props
            .and_then(|p| p.get("content"))
            .and_then(|v| {
                v.get("content")
                    .and_then(Value::as_str)
                    .or_else(|| v.as_str())
            })
            .map(str::to_owned);
        let likes = c
            .get("toolbar")
            .and_then(|t| t.get("likeCountNotliked"))
            .filter(|v| !v.is_null() && v.as_str().map(str::trim) != Some(""))
            .cloned();
        let time = props
            .and_then(|p| p.get("publishedTime"))
            .and_then(non_empty);
        out.push(CommentRow {
            author,
            text,
            likes,
            time,
            timestamp: None,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn link(token: &str) -> Value {
        json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":token}}}})
    }
    fn section() -> Value {
        json!({"itemSectionRenderer":{"sectionIdentifier":"comment-item-section","contents":[link("first")]}})
    }
    fn mutation() -> Value {
        json!({"payload":{"commentEntityPayload":{"author":{"displayName":"@alice"},
        "properties":{"content":{"content":"hi\nthere"},"publishedTime":"2 days ago"},
        "toolbar":{"likeCountNotliked":"1.2K"}}}})
    }
    fn doc() -> Value {
        json!({"contents":{"twoColumnWatchNextResults":{
            "secondaryResults":{"itemSectionRenderer":{"contents":[link("other")]}},
            "results":[{"attributedDescription":{"content":"Intro"}},section()]
        }}})
    }
    fn response() -> Value {
        json!({"frameworkUpdates":{"entityBatchUpdate":{"mutations":[mutation(),{"payload":{"other":{}}}]}},
            "onResponseReceivedEndpoints":[{"reloadContinuationItemsCommand":{"targetId":"comments-section",
            "continuationItems":[{"commentThreadRenderer":{"replies":link("nested")}},link("later")]}},
            {"appendContinuationItemsAction":{"targetId":"comment-replies-item-1","continuationItems":[link("ignored")]}}]})
    }
    #[test]
    fn first_and_more_use_different_requests_and_skip_reply_cursors() {
        let mut n = 0;
        let got = fetch("test0000001", None, |p| {
            n += 1;
            match p {
                Page::Comments("test0000001") => Ok(doc()),
                Page::MoreComments("first") => Ok(response()),
                _ => panic!(),
            }
        })
        .unwrap()
        .into_comments_page();
        assert_eq!(n, 2);
        assert_eq!(got.description.as_deref(), Some("Intro"));
        assert_eq!(got.continuation.as_deref(), Some("later"));
        assert_eq!(got.comments.len(), 1);
        let row = &got.comments[0];
        assert_eq!(row.author, "@alice");
        assert_eq!(row.text, "hi\nthere");
        assert_eq!(row.time.as_deref(), Some("2 days ago"));
        assert_eq!(row.likes.as_deref(), Some("1.2K"));
        assert_eq!(row.timestamp_ms, None);
        let next = fetch("test0000001", Some("later"), |p| {
            assert_eq!(p, Page::MoreComments("later"));
            Ok(response())
        })
        .unwrap()
        .into_comments_page();
        assert_eq!(next.description, None);
        assert_eq!(next.continuation, None);
    }
    #[test]
    fn disabled_comments_keep_description_and_replies_are_not_pages() {
        let got = fetch("test0000001", None, |p| {
            assert_eq!(p, Page::Comments("test0000001"));
            Ok(json!({"contents":{"attributedDescription":{"content":"disabled"}}}))
        })
        .unwrap()
        .into_comments_page();
        assert_eq!(got.description.as_deref(), Some("disabled"));
        assert!(got.comments.is_empty());
        assert_eq!(
            initial(&json!({"engagementPanels":[section()]}))
                .unwrap()
                .1
                .as_deref(),
            Some("first")
        );
        for last in [
            json!({"commentThreadRenderer":{"replies":link("reply")}}),
            json!({"commentsHeaderRenderer":{"sortFilterSubMenuRenderer":link("sort")}}),
            link(""),
        ] {
            let page = json!({"onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{"continuationItems":[last]}}]});
            assert_eq!(next(&page).unwrap(), None);
        }
        let no_items = json!({"onResponseReceivedEndpoints":[{"reloadContinuationItemsCommand":{"targetId":"comments-section"}}]});
        assert_eq!(next(&no_items).unwrap(), None);
        let button = json!({"continuationItemRenderer":{"button":{"buttonRenderer":{"command":{"continuationCommand":{"token":"button"}}}}}});
        assert_eq!(cursor(&button).unwrap().as_deref(), Some("button"));
    }
    #[test]
    fn blank_like_count_is_empty_and_numeric_zero_is_preserved() {
        let mut item = mutation();
        for (likes, expected) in [(json!(" "), None), (json!(0), Some(json!(0)))] {
            item["payload"]["commentEntityPayload"]["toolbar"]["likeCountNotliked"] = likes;
            let page = json!({"frameworkUpdates":{"entityBatchUpdate":{"mutations":[item]}}});
            assert_eq!(rows(&page).unwrap()[0].likes, expected);
        }
    }

    #[test]
    fn unrelated_tail_does_not_hide_the_comment_cursor() {
        let page = json!({
            "onResponseReceivedActions": [{"commandExecutorCommand":{"commands":[
                {"appendContinuationItemsAction":{"continuationItems":[link("later")]}},
                {"appendContinuationItemsAction":{"continuationItems":[]}}
            ]}}],
            "onResponseReceivedEndpoints": [{"appendContinuationItemsAction":{"continuationItems":[{"other":{}}]}}]
        });
        assert_eq!(next(&page).unwrap().as_deref(), Some("later"));
    }

    #[test]
    fn nested_commands_keep_comment_pagination_and_skip_reply_targets() {
        for key in super::super::RESPONSE_LISTS {
            let mut page = response();
            let commands = page
                .as_object_mut()
                .unwrap()
                .remove("onResponseReceivedEndpoints")
                .unwrap();
            page[key] = json!([{"commandExecutorCommand":{"commands":commands}}]);
            let got = fetch("test0000001", Some("previous"), |p| {
                assert!(matches!(p, Page::MoreComments("previous")));
                Ok(page.clone())
            })
            .unwrap();
            assert_eq!(got.continuation.as_deref(), Some("later"));
            assert_eq!(got.comments.unwrap().len(), 1);
        }
    }

    #[test]
    fn bad_payloads_and_rate_limits_do_not_trigger_more_requests() {
        assert!(initial(&json!({"error":{}})).is_err());
        assert!(cursor(&link("bad\ncursor")).is_err());
        for malformed in [
            json!({}),
            json!([]),
            json!({"frameworkUpdates":{"entityBatchUpdate":{"mutations":{}}}}),
        ] {
            assert!(rows(&malformed).is_err());
        }
        let mut n = 0;
        let error = fetch("test0000001", None, |_| {
            n += 1;
            Err(Failure::Stop("rate_limited".into()))
        });
        assert_eq!(n, 1);
        assert!(matches!(error,Err(Failure::Stop(e)) if e=="rate_limited"));
    }
}
