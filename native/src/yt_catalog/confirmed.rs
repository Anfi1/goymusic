use std::collections::HashSet;

use serde_json::{json, Value};

use super::super::Reply;
use super::{liked_item, Failure};

const MAX_PAGES: usize = 256;
const MAX_ITEMS: usize = 50_000;
const MAX_CURSOR_BYTES: usize = 8192;

#[derive(Clone, Copy)]
enum Cursor<'a> {
    Inline(&'a str),
    Legacy(&'a str),
}

fn cursor_text(value: &Value) -> Result<&str, Failure> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .filter(|text| text.len() <= MAX_CURSOR_BYTES && !text.chars().any(char::is_control))
        .ok_or(Failure::Format)
}

fn initial_shelf(doc: &Value) -> Result<&Value, Failure> {
    let tabs = doc["contents"]["singleColumnBrowseResultsRenderer"]["tabs"]
        .as_array()
        .ok_or(Failure::Format)?;
    let sections = &tabs.first().ok_or(Failure::Format)?["tabRenderer"]["content"]
        ["sectionListRenderer"]["contents"];
    let item = if let Some(sections) = sections.as_array() {
        if let Some(section) = sections
            .iter()
            .find_map(|section| section.get("itemSectionRenderer"))
        {
            &section["contents"][0]
        } else {
            sections.first().ok_or(Failure::Format)?
        }
    } else {
        let index = if tabs.len() < 3 { 1 } else { 2 };
        &tabs.get(index).ok_or(Failure::Format)?["tabRenderer"]["content"]["sectionListRenderer"]
            ["contents"][0]
    };
    item.get("musicShelfRenderer").ok_or(Failure::Format)
}

fn inline_cursor(rows: &[Value]) -> Result<Option<&str>, Failure> {
    let Some((last, previous)) = rows.split_last() else {
        return Ok(None);
    };
    if previous
        .iter()
        .any(|row| row.get("continuationItemRenderer").is_some())
    {
        return Err(Failure::Format);
    }
    let Some(item) = last.get("continuationItemRenderer") else {
        return Ok(None);
    };
    let endpoint = &item["continuationEndpoint"];
    if let Some(token) = endpoint["continuationCommand"].get("token") {
        return cursor_text(token).map(Some);
    }
    let command = endpoint["commandExecutorCommand"]["commands"]
        .as_array()
        .and_then(|commands| {
            commands
                .iter()
                .map(|command| &command["continuationCommand"])
                .find(|cmd| cmd["request"] == "CONTINUATION_REQUEST_TYPE_BROWSE")
        })
        .ok_or(Failure::Format)?;
    cursor_text(&command["token"]).map(Some)
}

fn shelf_page(shelf: &Value) -> Result<(&[Value], Option<Cursor<'_>>), Failure> {
    let rows = shelf
        .get("contents")
        .or_else(|| shelf.get("items"))
        .and_then(Value::as_array)
        .ok_or(Failure::Format)?;
    if let Some(token) = inline_cursor(rows)? {
        return Ok((rows, Some(Cursor::Inline(token))));
    }
    let Some(raw) = shelf.get("continuations") else {
        return Ok((rows, None));
    };
    let continuation = raw.as_array().ok_or(Failure::Format)?;
    match continuation.as_slice() {
        [] => Ok((rows, None)),
        [item] => Ok((
            rows,
            Some(Cursor::Legacy(cursor_text(
                &item["nextContinuationData"]["continuation"],
            )?)),
        )),
        _ => Err(Failure::Format),
    }
}

fn next_page(doc: &Value) -> Result<(&[Value], Option<Cursor<'_>>), Failure> {
    let shelf = &doc["continuationContents"]["musicShelfContinuation"];
    if !shelf.is_null() {
        if super::shelf::is_empty_terminal_continuation(shelf, "contents") {
            return Ok((&[], None));
        }
        return shelf_page(shelf);
    }
    let actions = doc["onResponseReceivedActions"]
        .as_array()
        .or_else(|| doc["onResponseReceivedEndpoints"].as_array())
        .ok_or(Failure::Format)?;
    let mut appends = actions
        .iter()
        .filter_map(|action| action.get("appendContinuationItemsAction"));
    let action = appends.next().ok_or(Failure::Format)?;
    if appends.next().is_some() {
        return Err(Failure::Format);
    }
    let rows = action["continuationItems"]
        .as_array()
        .ok_or(Failure::Format)?;
    Ok((rows, inline_cursor(rows)?.map(Cursor::Inline)))
}

pub(super) fn fetch(
    known_ids: &[String],
    mut browse: impl FnMut(Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let initial = json!({"browseId":"FEmusic_liked_videos","params":"ggMGKgQIABAB"});
    let known: HashSet<_> = known_ids.iter().map(String::as_str).collect();
    let mut seen_targets = HashSet::new();
    let mut seen_cursors = HashSet::new();
    let mut scanned = 0;
    let mut tracks = Vec::new();
    let mut response = browse(initial.clone(), None)?;
    for page in 0..MAX_PAGES {
        if response["responseContext"]["mainAppWebResponseContext"]["loggedOut"] == true {
            return Err(Failure::Stop(super::super::YOUTUBE_SESSION_EXPIRED.into()));
        }
        let (items, cursor) = if page == 0 {
            shelf_page(initial_shelf(&response)?)?
        } else {
            next_page(&response)?
        };
        scanned += items.len();
        if scanned > MAX_ITEMS {
            return Err(Failure::Stop(
                "YouTube Music library item limit reached".into(),
            ));
        }
        for row in liked_item::parse_library(items).map_err(|_| Failure::Format)? {
            if row.like_status.as_deref() != Some("LIKE") || row.is_available == Some(false) {
                continue;
            }
            let Some(id) = row.id.as_deref().filter(|id| !id.trim().is_empty()) else {
                continue;
            };
            if row
                .title
                .as_deref()
                .is_none_or(|title| title.trim().is_empty())
            {
                continue;
            }
            let target = row
                .like_target_id
                .as_deref()
                .filter(|target| !target.trim().is_empty())
                .unwrap_or(id);
            if !known.contains(id)
                && !known.contains(target)
                && seen_targets.insert(target.to_owned())
            {
                tracks.push(row);
            }
        }
        let Some(cursor) = cursor else {
            return Ok(Reply {
                status: Some("ok".into()),
                tracks: Some(tracks),
                ..Reply::default()
            });
        };
        let token = match cursor {
            Cursor::Inline(token) | Cursor::Legacy(token) => token,
        };
        if seen_cursors.contains(token) {
            return Err(Failure::Stop(
                "Repeated YouTube Music library continuation".into(),
            ));
        }
        if page + 1 == MAX_PAGES {
            break;
        }
        let inline = matches!(cursor, Cursor::Inline(_));
        let token = token.to_owned();
        // Не держим распакованную страницу в памяти, пока читается следующая.
        drop(response);
        response = if inline {
            browse(json!({"continuation":token}), None)?
        } else {
            browse(initial.clone(), Some(&token))?
        };
        seen_cursors.insert(token);
    }
    Err(Failure::Stop(
        "YouTube Music library page limit reached".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn tab(contents: Vec<Value>) -> Value {
        json!({"tabRenderer":{"content":{"sectionListRenderer":{"contents":contents}}}})
    }

    fn tabs(tabs: Vec<Value>) -> Value {
        json!({"contents":{"singleColumnBrowseResultsRenderer":{"tabs":tabs}}})
    }

    fn initial(shelf: Value) -> Value {
        tabs(vec![tab(vec![json!({"musicShelfRenderer":shelf})])])
    }

    fn append(items: Vec<Value>) -> Value {
        json!({"onResponseReceivedActions":[{"updateToggleButtonStateCommand":{}},
            {"appendContinuationItemsAction":{"continuationItems":items}}]})
    }

    fn inline(token: &str) -> Value {
        json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":token}}}})
    }

    fn legacy(token: &str) -> Value {
        json!({"contents":[],"continuations":[{"nextContinuationData":{"continuation":token}}]})
    }

    fn track(id: &str, target: &str, status: &str, available: bool) -> Value {
        let nav = json!({"watchEndpoint":{"videoId":id}});
        let mut item = json!({
            "flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{"text":{
                "runs":[{"text":"Fixture title","navigationEndpoint":nav}]
            }}}],
            "playlistItemData":{"videoId":id},
            "likeTargetId":target,
            "overlay":{"musicItemThumbnailOverlayRenderer":{"content":{"musicPlayButtonRenderer":{"playNavigationEndpoint":nav}}}},
            "menu":{"menuRenderer":{"items":[],"topLevelButtons":[{"likeButtonRenderer":{"likeStatus":status}}]}}
        });
        if !available {
            item["musicItemRendererDisplayPolicy"] =
                json!("MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT");
        }
        json!({"musicResponsiveListItemRenderer":item})
    }

    #[test]
    fn inline_continuation_keeps_only_new_confirmed_tracks_and_deduplicates_targets() {
        let mut docs = VecDeque::from([
            initial(json!({"contents":[{"musicTwoRowItemRenderer":{}}, inline("one")]})),
            append(vec![inline("two")]),
            append(vec![
                track("fixture000A", "fixture000K", "LIKE", true),
                track("fixture000B", "fixture000L", "LIKE", true),
                track("fixture000C", "fixture000T", "INDIFFERENT", true),
                track("fixture000D", "fixture000U", "LIKE", false),
                track("fixture000E", "fixture000Z", "LIKE", true),
                track("fixture000F", "fixture000Z", "LIKE", true),
            ]),
        ]);
        let mut requests = Vec::new();
        let reply = fetch(
            &["fixture000A".into(), "fixture000L".into()],
            |body, query| {
                requests.push((body, query.map(str::to_owned)));
                Ok(docs.pop_front().unwrap())
            },
        )
        .unwrap();
        let rows = reply.tracks.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_deref(), Some("fixture000E"));
        assert_eq!(rows[0].like_target_id.as_deref(), Some("fixture000Z"));
        assert_eq!(
            requests,
            [
                (
                    json!({"browseId":"FEmusic_liked_videos","params":"ggMGKgQIABAB"}),
                    None
                ),
                (json!({"continuation":"one"}), None),
                (json!({"continuation":"two"}), None),
            ]
        );
    }

    #[test]
    fn legacy_continuation_keeps_original_body_and_raw_cursor() {
        let mut docs = VecDeque::from([
            tabs(vec![tab(vec![json!({"itemSectionRenderer":{"contents":[
                {"musicShelfRenderer":legacy("first%3D")}
            ]}})])]),
            json!({"continuationContents":{"musicShelfContinuation":legacy("second%2B")}}),
            json!({"continuationContents":{"musicShelfContinuation":{"items":[
                track("fixture000A", "fixture000A", "LIKE", true)
            ]}}}),
        ]);
        let mut requests = Vec::new();
        let reply = fetch(&[], |body, cursor| {
            requests.push((body, cursor.map(str::to_owned)));
            Ok(docs.pop_front().unwrap())
        })
        .unwrap();
        assert_eq!(reply.tracks.unwrap()[0].id.as_deref(), Some("fixture000A"));
        assert_eq!(requests[0].0, requests[1].0);
        assert_eq!(requests[1].0, requests[2].0);
        assert_eq!(requests[1].1.as_deref(), Some("first%3D"));
        assert_eq!(requests[2].1.as_deref(), Some("second%2B"));
    }

    #[test]
    fn rejects_repeated_malformed_or_rate_limited_pages_without_partial_success() {
        let mut calls = 0;
        let repeated = fetch(&[], |_, _| {
            calls += 1;
            Ok(if calls == 1 {
                initial(legacy("same"))
            } else {
                json!({"continuationContents":{"musicShelfContinuation":legacy("same")}})
            })
        });
        assert!(matches!(repeated, Err(Failure::Stop(message)) if message.contains("Repeated")));
        assert_eq!(calls, 2);

        assert!(matches!(
            fetch(&[], |_, _| Ok(initial(json!({"contents":[inline(" ")]})))),
            Err(Failure::Format)
        ));
        assert!(
            matches!(fetch(&[], |_, _| Ok(json!({"responseContext":{"mainAppWebResponseContext":{
            "loggedOut":true
        }}}))), Err(Failure::Stop(message)) if message.contains("expired"))
        );
        let mut first = true;
        let limited = fetch(&[], |_, _| {
            if std::mem::take(&mut first) {
                Ok(initial(
                    json!({"contents":[track("fixture000A", "fixture000A", "LIKE", true), inline("two")]}),
                ))
            } else {
                Err(Failure::Stop("rate_limited".into()))
            }
        });
        assert!(matches!(limited, Err(Failure::Stop(message)) if message == "rate_limited"));
    }

    #[test]
    fn recognizes_alternate_library_tab_and_executor_cursor() {
        let executor = json!({"continuationItemRenderer":{"continuationEndpoint":{
            "commandExecutorCommand":{"commands":[{},{"continuationCommand":{
                "request":"CONTINUATION_REQUEST_TYPE_BROWSE","token":"inline"
            }}]}
        }}});
        let mut remaining = VecDeque::from([
            tabs(vec![
                json!({}),
                json!({}),
                tab(vec![json!({"musicShelfRenderer":{"contents":[executor]}})]),
            ]),
            append(vec![]),
        ]);
        let reply = fetch(&[], |body, token| {
            assert!(token.is_none());
            if remaining.len() == 1 {
                assert_eq!(body, json!({"continuation":"inline"}));
            }
            Ok(remaining.pop_front().unwrap())
        })
        .unwrap();
        assert!(reply.tracks.unwrap().is_empty());
    }
}
