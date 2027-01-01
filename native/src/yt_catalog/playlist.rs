use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use super::super::{youtube_resource_id, Reply};
use super::transport::Endpoint;
use super::{home, liked_item, shelf, Failure};

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn runs(value: &Value) -> &[Value] {
    value["runs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub(super) fn run_text(value: &Value) -> Option<String> {
    let title: String = runs(value)
        .iter()
        .filter_map(|row| row["text"].as_str())
        .collect();
    (!title.trim().is_empty()).then_some(title)
}

fn section_items(contents: &[Value]) -> impl Iterator<Item = &Value> {
    contents
        .iter()
        .flat_map(|item| match item.get("itemSectionRenderer") {
            Some(section) if section.get("header").is_none() => section["contents"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default(),
            Some(_) => &[],
            None => std::slice::from_ref(item),
        })
}

fn track_shelf<'a>(contents: &'a [Value], kinds: &[&str]) -> Result<&'a Value, Failure> {
    // Баннер перед треками допустим, чужая полка или пустое состояние завершают поиск.
    let mut rows = section_items(contents).filter(|item| {
        !item.as_object().is_some_and(serde_json::Map::is_empty)
            && item.get("musicDescriptionShelfRenderer").is_none()
            && item.get("musicHeaderRenderer").is_none()
    });
    let first = rows.next().ok_or(Failure::Format)?;
    let shelf = kinds
        .iter()
        .find_map(|kind| first.get(*kind))
        .filter(|value| value.is_object())
        .ok_or(Failure::Format)?;
    if rows.any(|row| {
        kinds.iter().any(|kind| {
            row.get(*kind)
                .is_some_and(|other| other.get("title").is_none())
        })
    }) {
        return Err(Failure::Format);
    }
    Ok(shelf)
}

pub(super) fn header<'a>(
    doc: &'a Value,
    shelf_kind: &str,
) -> Result<(&'a Value, Option<&'a Value>, &'a Value), Failure> {
    let layout = &doc["contents"]["twoColumnBrowseResultsRenderer"];
    let top = super::artist::tab_sections(layout).ok_or(Failure::Format)?;
    let mut headers =
        section_items(top["contents"].as_array().ok_or(Failure::Format)?).filter_map(|item| {
            let wrapper = item
                .get("musicEditablePlaylistDetailHeaderRenderer")
                .filter(|_| shelf_kind == "musicPlaylistShelfRenderer");
            let parent = wrapper.map_or(item, |editable| &editable["header"]);
            parent
                .get("musicResponsiveHeaderRenderer")
                .map(|head| (head, wrapper))
        });
    let (header, wrapper) = headers.next().ok_or(Failure::Format)?;
    if !header.is_object() || headers.next().is_some() {
        return Err(Failure::Format);
    }

    let contents = layout["secondaryContents"]["sectionListRenderer"]["contents"]
        .as_array()
        .ok_or(Failure::Format)?;
    let shelf = track_shelf(contents, &[shelf_kind])?;
    Ok((header, wrapper, shelf))
}

pub(super) fn duration(raw: &str) -> String {
    static RU: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"больше\s+(\d+)\s+часов").unwrap());
    static EN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\+\s+hours").unwrap());
    EN.replace_all(&RU.replace_all(raw, "> ${1}часов"), "> ${1}hours")
        .into_owned()
}

fn author(header: &Value) -> Result<Option<Value>, Failure> {
    let Some(facepile) = header.get("facepile") else {
        return Ok(None);
    };
    let avatar = facepile
        .get("avatarStackViewModel")
        .ok_or(Failure::Format)?;
    let command = &avatar["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"];
    if command["showEngagementPanelEndpoint"]["identifier"]["tag"] == "PAplaylist_collaborate" {
        // У списка соавторов нет единственного автора и ссылки на его канал.
        return Ok(None);
    }
    let name = text(&avatar["text"]["content"]).ok_or(Failure::Format)?;
    Ok(Some(
        json!({"name": name, "id": text(&command["browseEndpoint"]["browseId"])}),
    ))
}

fn bookmark(default: Option<&str>, toggled: Option<&str>, active: bool) -> bool {
    matches!(default, Some("BOOKMARK" | "UNFAVORITE"))
        || (active
            && (matches!(default, Some("BOOKMARK_BORDER" | "FAVORITE"))
                || matches!(toggled, Some("BOOKMARK" | "UNFAVORITE"))))
}

pub(super) fn header_menu(head: &Value, reply: &mut Reply) {
    let buttons = head["buttons"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut status = "INDIFFERENT";
    for button in buttons
        .iter()
        .filter_map(|button| button.get("toggleButtonRenderer"))
    {
        let default = text(&button["defaultIcon"]["iconType"]);
        if bookmark(default, None, button["isToggled"] == true) {
            status = "LIKE";
            break;
        }
        if let Some(endpoint) = button["defaultServiceEndpoint"].get("likeEndpoint") {
            if endpoint["status"] == "INDIFFERENT" {
                status = "LIKE";
            }
            break;
        }
    }

    let menu = buttons
        .iter()
        .find_map(|button| button["musicMoreButtonRenderer"].get("menu"))
        .or_else(|| {
            buttons
                .iter()
                .find(|button| button.get("menuRenderer").is_some())
        });
    if let Some(menu) = menu {
        let items = menu["menuRenderer"]["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let state = home::menu_items(items);
        reply.is_pinned = Some(state.pinned);
        reply.menu_tokens = Some(json!({
            "pin": state.pin, "unpin": state.unpin, "notInterested": state.not_interested,
        }));
        if status == "INDIFFERENT"
            && items.iter().any(|item| {
                let item = &item["toggleMenuServiceItemRenderer"];
                bookmark(
                    text(&item["defaultIcon"]["iconType"]),
                    text(&item["toggledIcon"]["iconType"]),
                    item["isToggled"] == true,
                )
            })
        {
            status = "LIKE";
        }
    }
    reply.like_status = Some(status.into());
}

fn metadata(head: &Value, editable: Option<&Value>) -> Result<Reply, Failure> {
    let title = run_text(&head["title"]).ok_or(Failure::Format)?;
    let owned = editable.is_some();
    let privacy = if let Some(editable) = editable {
        text(&editable["editHeader"]["musicPlaylistEditHeaderRenderer"]["privacy"])
            .ok_or(Failure::Format)?
    } else {
        "PUBLIC"
    };
    let subtitle = runs(&head["secondSubtitle"]);
    let count_index = if subtitle.len() > 3 { 2 } else { 0 };
    let track_count = subtitle
        .get(count_index)
        .and_then(|row| text(&row["text"]))
        .and_then(|s| {
            s.chars()
                .filter(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok()
        });
    let runtime = if subtitle.len() > 1 {
        Some(duration(
            text(&subtitle.get(count_index + 2).ok_or(Failure::Format)?["text"])
                .ok_or(Failure::Format)?,
        ))
    } else {
        None
    };
    let year = runs(&head["subtitle"])
        .iter()
        .skip(if owned { 4 } else { 2 })
        .rev()
        .filter_map(|run| text(&run["text"]))
        .find(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_owned);
    let thumbs = &head["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"];
    let mut reply = Reply {
        status: Some("ok".into()),
        title: Some(title),
        description: run_text(&head["description"]["musicDescriptionShelfRenderer"]["description"]),
        author: author(head)?,
        thumb_url: thumbs
            .as_array()
            .and_then(|sizes| sizes.last())
            .and_then(|last| text(&last["url"]))
            .map(str::to_owned),
        owned: Some(owned),
        privacy: Some(privacy.to_owned()),
        track_count,
        duration: runtime,
        year,
        is_pinned: Some(false),
        ..Reply::default()
    };
    header_menu(head, &mut reply);
    Ok(reply)
}

fn parse(doc: &Value, continuation: bool, songs_only: bool) -> Result<Reply, Failure> {
    let (mut reply, rows) = if continuation {
        (
            Reply {
                status: Some("ok".into()),
                ..Reply::default()
            },
            shelf::track_continuation(doc, songs_only),
        )
    } else if songs_only {
        let side = &doc["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"]
            ["sectionListRenderer"]["contents"];
        let sections = match side.as_array() {
            Some(side) => side.as_slice(),
            None => super::artist::sections(doc)?,
        };
        let list = track_shelf(sections, &["musicPlaylistShelfRenderer", "musicShelfRenderer"])?;
        (
            Reply {
                status: Some("ok".into()),
                ..Reply::default()
            },
            shelf::initial(list),
        )
    } else {
        let (head, editable, list) = header(doc, "musicPlaylistShelfRenderer")?;
        (metadata(head, editable)?, shelf::initial(list))
    };
    let rows = rows.map_err(|_| {
        // Старый get_continuation принимает отсутствующий массив за конец списка.
        if continuation {
            Failure::Stop("Invalid playlist continuation".into())
        } else {
            Failure::Format
        }
    })?;
    let tracks = liked_item::parse_playlist(rows.items).map_err(|_| Failure::Format)?;
    let skipped = rows
        .count
        .checked_sub(tracks.len())
        .ok_or(Failure::Format)?;
    // В общем числе треков учитываются и скрытые записи, которых нет в выдаче.
    let hidden = if rows.cursor.is_none() {
        reply
            .track_count
            .unwrap_or_default()
            .saturating_sub(rows.count)
    } else {
        0
    };
    if hidden > 0 && rows.count == 0 {
        return Err(Failure::Format);
    }
    reply.tracks = Some(tracks);
    reply.unavailable_count = Some(skipped + hidden);
    reply.continuation = rows.cursor.map(str::to_owned);
    Ok(reply)
}

fn playlist_id(raw: &str) -> Option<&str> {
    let id = raw.strip_prefix("VL").unwrap_or(raw);
    (id.len() <= 256 && youtube_resource_id(id)).then_some(id)
}

pub(super) fn public_id(raw: &str) -> Option<&str> {
    playlist_id(raw).filter(|id| {
        ["PL", "RD", "OLAK"]
            .iter()
            .any(|prefix| id.starts_with(prefix) && id.len() > prefix.len())
    })
}

pub(super) fn read(
    raw: &str,
    limit: Option<usize>,
    cursor: Option<&str>,
    mut request: impl FnMut(Endpoint<'_>, Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    if raw.starts_with("MPLA") && raw.len() > 4 && raw.len() <= 128 && youtube_resource_id(raw) {
        let mut reply = collect_pages(limit, cursor, 256, |token| {
            let doc = request(Endpoint::Browse(token), json!({"browseId":raw}))?;
            let mut page = parse(&doc, token.is_some(), true)?;
            if token.is_none() {
                page.title = run_text(&doc["header"]["musicHeaderRenderer"]["title"])
                    .or_else(|| Some("Liked Tracks".into()));
            }
            Ok(page)
        })?;
        reply.track_count = reply.tracks.as_ref().map(Vec::len);
        return Ok(reply);
    }
    let id = public_id(raw)
        .or_else(|| {
            playlist_id(raw).filter(|id| *id == "SE" || (id.len() > 4 && id.starts_with("LRYR")))
        })
        .ok_or(Failure::Format)?;
    if id.starts_with("RD") {
        if cursor.is_some() {
            return Err(Failure::Format);
        }
        return watch(id, limit, request);
    }
    let mut watch_fallback = false;
    let result = pages(id, limit, cursor, false, |body| {
        let first = body.get("browseId").is_some();
        let reply = request(Endpoint::Browse(None), body);
        if first && public_id(raw).is_some() {
            // В старом клиенте для списков без страницы browse запрашивалась панель того же списка.
            watch_fallback = match &reply {
                Ok(doc) => {
                    doc.get("error").is_none()
                        && doc["contents"].is_object()
                        && doc["contents"]
                            .get("twoColumnBrowseResultsRenderer")
                            .is_none()
                }
                Err(Failure::Playlist) => true,
                _ => false,
            };
        } else {
            watch_fallback = false;
        }
        reply
    });
    if watch_fallback && matches!(result, Err(Failure::Format | Failure::Playlist)) {
        return watch(id, limit, request);
    }
    result
}

fn watch(
    id: &str,
    limit: Option<usize>,
    mut request: impl FnMut(Endpoint<'_>, Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let plan = super::plan::Plan {
        primary: id.to_owned(),
        limit: limit.filter(|n| *n != 0).unwrap_or(50),
        fallback: None,
    };
    let mut title = None;
    let rows = super::collect_panels(&plan, None, true, |body, next| {
        let doc = request(Endpoint::Radio(next), body.clone())?;
        if next.is_none() {
            title = super::panel::playlist_title(&doc);
        }
        Ok(doc)
    })?;
    Ok(Reply {
        status: Some("ok".into()),
        title,
        track_count: Some(rows.len()),
        tracks: Some(rows),
        ..Reply::default()
    })
}

pub(super) fn pages(
    id: &str,
    limit: Option<usize>,
    cursor: Option<&str>,
    songs_only: bool,
    mut browse: impl FnMut(Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    collect_pages(limit, cursor, 256, |token| {
        let body = match token {
            Some(token) => json!({"continuation":token}),
            None => json!({"browseId":format!("VL{id}")}),
        };
        parse(&browse(body)?, token.is_some(), songs_only)
    })
}

pub(super) fn collect_pages(
    limit: Option<usize>,
    cursor: Option<&str>,
    max_pages: usize,
    mut page: impl FnMut(Option<&str>) -> Result<Reply, Failure>,
) -> Result<Reply, Failure> {
    let mut seen = std::collections::HashSet::new();
    if let Some(token) = cursor {
        if !shelf::valid_cursor(token) {
            return Err(Failure::Format);
        }
        seen.insert(token.to_owned());
    }
    let mut result = page(cursor)?;
    if result.tracks.as_ref().is_some_and(|rows| rows.len() > crate::MAX_PLAYLIST_ROWS) {
        return Err(Failure::Stop("Playlist limit reached".into()));
    }
    while let Some(token) = result.continuation.as_deref() {
        if !shelf::valid_cursor(token) || seen.contains(token) {
            return Err(Failure::Stop("Invalid playlist continuation".into()));
        }
        // Явное продолжение всегда возвращает одну страницу.
        let len = result.tracks.as_ref().map_or(0, Vec::len);
        if cursor.is_some() || !limit.is_some_and(|count| len < count) {
            break;
        }
        if seen.len() >= max_pages {
            return Err(Failure::Stop("Playlist limit reached".into()));
        }
        seen.insert(token.to_owned());
        let next = page(Some(token))?;
        let rows = next.tracks.ok_or(Failure::Format)?;
        if rows.len() > crate::MAX_PLAYLIST_ROWS.saturating_sub(len) {
            return Err(Failure::Stop("Playlist limit reached".into()));
        }
        result.tracks.as_mut().ok_or(Failure::Format)?.extend(rows);
        *result.unavailable_count.get_or_insert(0) += next.unavailable_count.unwrap_or_default();
        result.continuation = next.continuation;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_limit_consumes_whole_pages_and_preserves_input_order() {
        let mut initial = envelope(
            json!({"musicResponsiveHeaderRenderer":header_fixture()}),
            vec![
                track("fixture000A", "First"),
                json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"opaque%2B+&"}}}}),
            ],
        );
        let mut calls = 0;
        let result = read("VLPLfixture", Some(2), None, |target, body| {
            assert!(matches!(target, Endpoint::Browse(None)));
            calls += 1;
            if calls == 1 {
                assert_eq!(body, json!({"browseId":"VLPLfixture"}));
                return Ok(initial.take());
            }
            assert_eq!(body, json!({"continuation":"opaque%2B+&"}));
            Ok(
                json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
                    "continuationItems":[track("fixture000B","Second"),track("fixture000C","Third")]
                }}]}),
            )
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(result.tracks.unwrap().len(), 3);
        assert_eq!(result.title.as_deref(), Some("Fixture playlist"));
        assert!(result.continuation.is_none());
        for id in [
            "MPLA",
            "VLLM",
            "RD",
            "PL:bad",
            "VLOLA",
            "VLPL",
            "VLVLPLfixture",
        ] {
            assert!(matches!(
                read(id, None, None, |_, _| unreachable!()),
                Err(Failure::Format)
            ));
        }
        assert!(matches!(
            read("PLfixture", None, Some("loop"), |_, _| Ok(json!({
                "onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":[
                    track("fixture000D","Track"),{"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"loop"}}}}
                ]}}]
            }))),
            Err(Failure::Stop(_))
        ));
    }

    fn track(id: &str, title: &str) -> Value {
        json!({"musicResponsiveListItemRenderer":{
            "playlistItemData":{"videoId":id},
            "flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":title}]}}}]
        }})
    }

    fn envelope(head: Value, rows: Vec<Value>) -> Value {
        json!({"contents":{"twoColumnBrowseResultsRenderer":{
            "tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":[head]}}}}],
            "secondaryContents":{"sectionListRenderer":{"contents":[{"musicPlaylistShelfRenderer":{"contents":rows}}]}}
        }}})
    }

    fn header_fixture() -> Value {
        json!({
            "title":{"runs":[{"text":"Fixture "},{"text":"playlist"}]},
            "subtitle":{"runs":[{"text":"Playlist"},{"text":" / "},{"text":"2026"}]},
            "secondSubtitle":{"runs":[{"text":"1 track"},{"text":" / "},{"text":"3+ hours"}]},
            "description":{"musicDescriptionShelfRenderer":{"description":{"runs":[{"text":"Fixture description"}]}}},
            "facepile":{"avatarStackViewModel":{
                "text":{"content":"Fixture artist"},
                "rendererContext":{"commandContext":{"onTap":{"innertubeCommand":{"browseEndpoint":{"browseId":"UC-fixture"}}}}}
            }},
            "thumbnail":{"musicThumbnailRenderer":{"thumbnail":{"thumbnails":[{"url":"https://fixture.invalid/cover"}]}}},
            "buttons":[
                {"toggleButtonRenderer":{"defaultIcon":{"iconType":"BOOKMARK"}}},
                {"musicMoreButtonRenderer":{"menu":{"menuRenderer":{"items":[
                    {"toggleMenuServiceItemRenderer":{"defaultIcon":{"iconType":"KEEP_OFF"},
                        "defaultServiceEndpoint":{"feedbackEndpoint":{"feedbackToken":"fixture-unpin"}},
                        "toggledServiceEndpoint":{"feedbackEndpoint":{"feedbackToken":"fixture-pin"}}}}
                ]}}}}
            ]
        })
    }

    #[test]
    fn wrapped_header_uses_selected_tab_and_retains_editable_metadata() {
        let kind = "musicPlaylistShelfRenderer";
        let mut doc = envelope(
            json!({"itemSectionRenderer":{"contents":[{
                "musicEditablePlaylistDetailHeaderRenderer":{"header":{"musicResponsiveHeaderRenderer":header_fixture()}}
            }]}}),
            vec![],
        );
        let layout = &mut doc["contents"]["twoColumnBrowseResultsRenderer"];
        layout["tabs"][0]["tabRenderer"]["selected"] = json!(true);
        layout["tabs"].as_array_mut().unwrap().insert(
            0,
            json!({"tabRenderer":{
                "content":{"sectionListRenderer":{"contents":[]}}
            }}),
        );
        let body = &mut layout["secondaryContents"]["sectionListRenderer"]["contents"];
        *body =
            json!([{"musicDescriptionShelfRenderer":{}},{"itemSectionRenderer":{"contents":body}}]);
        let (head, wrapper, _) = header(&doc, kind).unwrap();
        assert_eq!(*head, header_fixture());
        assert!(wrapper.is_some());
        let tabs = &mut doc["contents"]["twoColumnBrowseResultsRenderer"]["tabs"];
        tabs[0]["tabRenderer"]["selected"] = json!(true);
        assert!(matches!(header(&doc, kind), Err(Failure::Format)));
    }

    #[test]
    fn empty_or_ambiguous_shelves_do_not_pick_recommendations() {
        let recommendation =
            json!({"musicShelfRenderer":{"title":{"runs":[{"text":"More"}]},"contents":[]}});
        let album = json!({"musicShelfRenderer":{"contents":[]}});
        let rows = [album.clone(), recommendation.clone()];
        assert_eq!(
            track_shelf(&rows, &["musicShelfRenderer"]).unwrap(),
            &album["musicShelfRenderer"]
        );
        for body in [
            json!([{"messageRenderer":{}},recommendation]),
            json!([{"musicNoContentRenderer":{}},recommendation]),
            json!([{"itemSectionRenderer":{"header":{},"contents":[recommendation]}}]),
            json!([album, album]),
        ] {
            let mut doc = envelope(
                json!({"musicResponsiveHeaderRenderer":header_fixture()}),
                vec![],
            );
            doc["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"]
                ["sectionListRenderer"]["contents"] = body;
            assert!(matches!(
                header(&doc, "musicShelfRenderer"),
                Err(Failure::Format)
            ));
        }
    }

    #[test]
    fn public_two_column_preserves_metadata_feedback_and_tracks() {
        let doc = envelope(
            json!({"musicResponsiveHeaderRenderer":header_fixture()}),
            vec![track("fixture000A", "Fixture track")],
        );
        let data = parse(&doc, false, false).unwrap();
        assert_eq!(data.title.as_deref(), Some("Fixture playlist"));
        assert_eq!(data.description.as_deref(), Some("Fixture description"));
        assert_eq!(data.duration.as_deref(), Some("> 3hours"));
        assert_eq!(data.year.as_deref(), Some("2026"));
        assert_eq!(data.track_count, Some(1));
        assert_eq!(
            data.author,
            Some(json!({"name":"Fixture artist","id":"UC-fixture"}))
        );
        assert_eq!(data.privacy.as_deref(), Some("PUBLIC"));
        assert_eq!(data.owned, Some(false));
        assert_eq!(data.like_status.as_deref(), Some("LIKE"));
        assert_eq!(data.is_pinned, Some(true));
        assert_eq!(data.menu_tokens.unwrap()["unpin"], "fixture-unpin");
        assert_eq!(data.tracks.unwrap()[0].id.as_deref(), Some("fixture000A"));
    }

    #[test]
    fn guest_can_open_albums_and_playlists_but_not_personal_lists() {
        for id in ["PLdemo", "VLPLdemo", "OLAK5demo", "VLOLAK5demo"] {
            let page = read(id, None, None, |target, body| {
                assert!(matches!(target, Endpoint::Browse(None)));
                assert_eq!(
                    body["browseId"],
                    format!("VL{}", id.strip_prefix("VL").unwrap_or(id))
                );
                let mut doc = envelope(
                    json!({"musicResponsiveHeaderRenderer":header_fixture()}),
                    vec![track("fixture000A", "One")],
                );
                doc["responseContext"] = json!({"mainAppWebResponseContext":{"loggedOut":true}});
                Ok(doc)
            })
            .unwrap();
            assert_eq!(page.tracks.unwrap().len(), 1);
        }
        for id in [
            "MPLAUCtest",
            "LM",
            "VLLM",
            "VLMPLAUCtest",
            "VLMLCT",
            "VLRD?",
            "OLAK",
        ] {
            assert!(public_id(id).is_none());
        }
    }

    #[test]
    fn account_only_collections_use_the_browse_playlist_path() {
        for id in ["LRYRfixture", "VLLRYRfixture", "SE", "VLSE"] {
            assert!(public_id(id).is_none());
            let response = read(id, None, None, |target, body| {
                assert!(matches!(target, Endpoint::Browse(None)));
                assert_eq!(
                    body["browseId"],
                    format!("VL{}", id.strip_prefix("VL").unwrap_or(id))
                );
                Ok(envelope(
                    json!({"musicResponsiveHeaderRenderer":header_fixture()}),
                    vec![track("fixture000A", "One")],
                ))
            })
            .unwrap();
            assert_eq!(response.tracks.unwrap().len(), 1);
        }
    }

    #[test]
    fn artist_likes_keep_browse_id_in_body_and_cursor_in_query() {
        let id = "MPLAUCfixture";
        let first = read(id, None, None, |endpoint, body| {
            assert!(matches!(endpoint, Endpoint::Browse(None)));
            assert_eq!(body, json!({"browseId":id}));
            Ok(json!({
                "header":{"musicHeaderRenderer":{"title":{"runs":[{"text":"Saved songs"}]}}},
                "contents":{"singleColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{
                    "sectionListRenderer":{"contents":[{},{"musicShelfRenderer":{
                        "contents":[track("fixture000A","One")],
                        "continuations":[{"nextContinuationData":{"continuation":"a%2B+&"}}]
                    }}]}
                }}}]}}
            }))
        })
        .unwrap();
        assert_eq!(first.title.as_deref(), Some("Saved songs"));
        assert_eq!(first.track_count, Some(1));
        assert_eq!(first.continuation.as_deref(), Some("a%2B+&"));
        let next = read(id, None, first.continuation.as_deref(), |endpoint,body| {
            assert!(matches!(endpoint,Endpoint::Browse(Some("a%2B+&"))));
            assert_eq!(body,json!({"browseId":id}));
            Ok(json!({"continuationContents":{"musicShelfContinuation":{"contents":[track("fixture000B","Two")]}}}))
        }).unwrap();
        assert_eq!(next.tracks.unwrap()[0].title.as_deref(), Some("Two"));
        assert!(next.continuation.is_none());
        for cursor in [" ", "bad\ncursor"] {
            assert!(matches!(
                read(id, None, Some(cursor), |_, _| panic!()),
                Err(Failure::Format)
            ));
        }
        let cycle = read(id, None, Some("loop"), |_, _| {
            Ok(json!({"continuationContents":{
                "musicShelfContinuation":{"contents":[],"continuations":[{"nextContinuationData":{"continuation":"loop"}}]}
            }}))
        });
        assert!(matches!(cycle, Err(Failure::Stop(_))));
    }

    #[test]
    fn shared_playlist_keeps_duration_separate_from_plain_album_name() {
        let mut row = track("fixture000A", "First");
        let cols = row["musicResponsiveListItemRenderer"]["flexColumns"]
            .as_array_mut()
            .unwrap();
        cols[0]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]
            ["navigationEndpoint"] = json!({"watchEndpoint":{"videoId":"fixture000A"}});
        for name in ["Artist", "3:19", "Record"] {
            cols.push(json!({"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":name}]}}}));
        }
        let page = parse(
            &envelope(
                json!({"musicResponsiveHeaderRenderer":header_fixture()}),
                vec![row],
            ),
            false,
            false,
        )
        .unwrap();
        let data = &page.tracks.unwrap()[0];
        assert_eq!(data.album_name.as_deref(), Some("Record"));
        assert_eq!(data.duration, Some(json!("3:19")));
        assert_eq!(data.artists, vec![Some("Artist".into())]);
    }

    #[test]
    fn hidden_tracks_do_not_discard_visible_rows_or_inflate_paginated_counts() {
        let mut header = header_fixture();
        header["secondSubtitle"]["runs"][0]["text"] = json!("4 songs");
        for next in [false, true] {
            let mut tracks = vec![track("fixture000A", "One")];
            if next {
                tracks.push(json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"more"}}}}));
            }
            let doc = envelope(json!({"musicResponsiveHeaderRenderer":header}), tracks);
            let page = parse(&doc, false, false).unwrap();
            assert_eq!(page.track_count, Some(4));
            assert_eq!(page.unavailable_count, Some(if next { 0 } else { 3 }));
            assert_eq!(page.tracks.unwrap().len(), 1);
        }
    }

    #[test]
    fn editable_header_and_opaque_continuation_use_legacy_reply_fields() {
        let doc = envelope(
            json!({"musicEditablePlaylistDetailHeaderRenderer":{
                "header":{"musicResponsiveHeaderRenderer":header_fixture()},
                "editHeader":{"musicPlaylistEditHeaderRenderer":{"privacy":"PRIVATE"}}
            }}),
            vec![
                track("fixture000A", "Fixture track"),
                json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"opaque%2B+&"}}}}),
            ],
        );
        let data = parse(&doc, false, false).unwrap();
        assert_eq!(data.owned, Some(true));
        assert_eq!(data.privacy.as_deref(), Some("PRIVATE"));
        assert_eq!(data.continuation.as_deref(), Some("opaque%2B+&"));
        let doc = json!({"onResponseReceivedActions":[{},{"appendContinuationItemsAction":{
            "continuationItems":[track("fixture000B", "Next track")]
        }}]});
        let data = parse(&doc, true, false).unwrap();
        assert_eq!(data.tracks.unwrap()[0].id.as_deref(), Some("fixture000B"));
        assert!(data.owned.is_none());
        assert!(data.continuation.is_none());
    }

    #[test]
    fn invalid_tail_is_not_retried_as_an_empty_legacy_response() {
        let reply = read("PLfixture", None, Some("page2"), |_, _| {
            Ok(json!({
                "onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{"continuationItems":[]}}],
                "continuationContents":{"musicPlaylistShelfContinuation":{"contents":[]}}
            }))
        });
        assert!(matches!(reply, Err(Failure::Stop(_))));
    }

    #[test]
    fn collaborators_are_not_an_artist_and_truncated_responses_still_fail() {
        let mut collaborative = header_fixture();
        collaborative["facepile"]["avatarStackViewModel"]["rendererContext"]["commandContext"]
            ["onTap"]["innertubeCommand"] =
            json!({"showEngagementPanelEndpoint":{"identifier":{"tag":"PAplaylist_collaborate"}}});
        let doc = envelope(
            json!({"musicResponsiveHeaderRenderer":collaborative}),
            vec![track("fixture000A", "Fixture")],
        );
        let shared = parse(&doc, false, false).unwrap();
        assert!(shared.author.is_none());
        assert_eq!(shared.tracks.unwrap().len(), 1);

        let doc = envelope(
            json!({"musicResponsiveHeaderRenderer":header_fixture()}),
            vec![],
        );
        assert!(matches!(parse(&doc, false, false), Err(Failure::Format)));
        let doc = envelope(
            json!({"musicResponsiveHeaderRenderer":header_fixture()}),
            vec![
                track("fixture000A", "Fixture"),
                json!({"unknownRenderer":{}}),
            ],
        );
        assert!(matches!(parse(&doc, false, false), Err(Failure::Format)));
    }
}
