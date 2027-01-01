use serde_json::json;
use serde_json::Value;

use super::super::{youtube_video_id, Row};

pub(super) const INVALID_PANEL: &str = "Invalid YouTube Music recommendation panel";
const VIDEO: &str = "playlistPanelVideoRenderer";
const WRAPPER: &str = "playlistPanelVideoWrapperRenderer";

pub(super) struct Panel {
    pub tracks: Vec<Row>,
    pub cursor: Option<String>,
}

fn text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn display(value: &Value) -> Option<&str> {
    text(&value["runs"][0]["text"]).or_else(|| text(&value["simpleText"]))
}

fn contents(panel: &Value) -> Option<&[Value]> {
    panel["contents"]
        .as_array()
        .or_else(|| panel["items"].as_array())
        .map(Vec::as_slice)
}

fn initial_panel(doc: &Value) -> Option<&Value> {
    let renderer = &doc["contents"]["singleColumnMusicWatchNextResultsRenderer"]["tabbedRenderer"]
        ["watchNextTabbedResultsRenderer"];
    renderer["tabs"].as_array()?.iter().find_map(|tab| {
        let panel = &tab["tabRenderer"]["content"]["musicQueueRenderer"]["content"]
            ["playlistPanelRenderer"];
        contents(panel).map(|_| panel)
    })
}

pub(super) fn playlist_title(doc: &Value) -> Option<String> {
    let panel = initial_panel(doc)?;
    text(&panel["title"])
        .or_else(|| display(&panel["title"]))
        .or_else(|| display(&panel["titleText"]))
        .map(str::to_owned)
}

fn continuation_value(value: &Value) -> Option<&str> {
    text(value).filter(|value| value.len() <= 8192 && !value.chars().any(char::is_control))
}

fn data_cursor(panel: &Value) -> Option<&str> {
    panel["continuations"].as_array()?.iter().find_map(|row| {
        continuation_value(&row["nextRadioContinuationData"]["continuation"])
            .or_else(|| continuation_value(&row["nextContinuationData"]["continuation"]))
    })
}

fn item_cursor(item: &Value) -> Option<&str> {
    fn token(command: &Value) -> Option<&str> {
        let continuation = &command["continuationCommand"];
        match continuation.get("request") {
            None => (),
            Some(kind)
                if matches!(
                    kind.as_str(),
                    Some(
                        "CONTINUATION_REQUEST_TYPE_WATCH_NEXT" | "CONTINUATION_REQUEST_TYPE_BROWSE"
                    )
                ) =>
            {
                ()
            }
            _ => return None,
        }
        continuation_value(&continuation["token"])
    }
    let endpoint = &item["continuationItemRenderer"]["continuationEndpoint"];
    token(endpoint).or_else(|| {
        endpoint["commandExecutorCommand"]["commands"]
            .as_array()?
            .iter()
            .find_map(token)
    })
}

pub(super) fn parse(doc: &Value, continuation: bool) -> Result<Panel, String> {
    let panel = if continuation {
        let cont = &doc["continuationContents"];
        if super::shelf::is_empty_terminal_continuation(
            &cont["playlistPanelContinuation"],
            "contents",
        ) {
            return Ok(Panel {
                tracks: Vec::new(),
                cursor: None,
            });
        }
        [
            &cont["playlistPanelContinuation"],
            &cont["playlistPanelRenderer"],
            &cont["musicQueueRenderer"]["content"]["playlistPanelRenderer"],
        ]
        .into_iter()
        .find(|p| contents(p).is_some() || data_cursor(p).is_some())
    } else {
        initial_panel(doc)
    };
    let mut tracks = Vec::new();
    let mut cursor = None;
    if let Some(panel) = panel {
        let items = contents(panel).unwrap_or_default();
        tracks.extend(items.iter().filter_map(parse_item));
        cursor = data_cursor(panel).or_else(|| items.iter().rev().find_map(item_cursor));
    }
    let mut valid = panel.is_some();
    let from_panel = !tracks.is_empty();
    let mut known_target = panel.and_then(|p| text(&p["targetId"]));
    if tracks.is_empty() || cursor.is_none() {
        for action in super::continuation_commands(doc).map_err(|_| INVALID_PANEL)? {
            let Some(items) = action["continuationItems"].as_array() else {
                continue;
            };
            let has_video = items
                .iter()
                .any(|item| item.get(VIDEO).is_some() || item.get(WRAPPER).is_some());
            let target = text(&action["targetId"]);
            if let Some(known) = known_target {
                if target != Some(known) {
                    continue;
                }
            } else if let Some(target) = target {
                if !target.starts_with("playlist-panel") && !target.starts_with("music-queue") {
                    continue;
                }
            } else if !has_video && (!valid || items.is_empty() || cursor.is_some()) {
                continue;
            }
            if has_video {
                let mut ids = items
                    .iter()
                    .filter_map(|item| video_id(primary_renderer(item)));
                if from_panel {
                    // Если основная панель уже заполнена, курсор берем только от тех же треков.
                    if !ids.eq(tracks.iter().filter_map(|row| row.id.as_deref())) {
                        continue;
                    }
                } else {
                    if ids.next().is_none() {
                        continue;
                    }
                    tracks.extend(items.iter().filter_map(parse_item));
                }
                valid = true;
            } else if !items
                .iter()
                .all(|item| item.get("continuationItemRenderer").is_some())
            {
                continue;
            }
            let next = items
                .iter()
                .rev()
                .find_map(item_cursor)
                .or_else(|| data_cursor(action));
            if has_video || next.is_some() {
                known_target = target;
            }
            if next.is_some() || (continuation && items.is_empty()) {
                valid = true;
                cursor = next.or(cursor);
            }
        }
    }
    if !valid {
        return Err(INVALID_PANEL.into());
    }
    Ok(Panel {
        tracks,
        cursor: cursor.map(str::to_owned),
    })
}

fn video_id(row: &Value) -> Option<&str> {
    text(&row["videoId"])
        .or_else(|| text(&row["navigationEndpoint"]["watchEndpoint"]["videoId"]))
        .filter(|id| youtube_video_id(id))
}

fn counterpart(row: &Value) -> Option<&Value> {
    row["counterpart"].as_array()?.iter().find_map(|candidate| {
        let video = &candidate["counterpartRenderer"][VIDEO];
        if video_id(video).is_some() {
            Some(video)
        } else {
            None
        }
    })
}

fn like_status(row: &Value) -> Option<&str> {
    let explicit = text(&row["likeStatus"])
        .filter(|state| matches!(*state, "LIKE" | "DISLIKE" | "INDIFFERENT"));
    row["menu"]["menuRenderer"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let endpoint =
                &item["toggleMenuServiceItemRenderer"]["defaultServiceEndpoint"]["likeEndpoint"];
            endpoint.as_object()?;
            Some(if endpoint["status"] == "INDIFFERENT" {
                "LIKE"
            } else {
                "INDIFFERENT"
            })
        })
        .last()
        .or(explicit)
}

fn duration(text: &str) -> bool {
    text.contains(':')
        && text
            .split(':')
            .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()))
}

fn view_count(text: &str) -> Option<&str> {
    let starts_with_digit = |value: &str| value.chars().next().is_some_and(char::is_numeric);
    let mut value = text;
    if !starts_with_digit(value) && !value.bytes().any(|byte| byte.is_ascii_alphabetic()) {
        let index = value.find(char::is_numeric)?;
        if !value[..index].chars().any(|ch| {
            ch.is_whitespace()
                || ch == ':'
                || ch == '：'
                || matches!(ch, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}')
        }) {
            return None;
        }
        value = &value[index..];
    }
    if !starts_with_digit(value)
        || (value.is_ascii() && !value.contains(' '))
        || value.split_whitespace().nth(1).is_some_and(|word| {
            word.eq_ignore_ascii_case("likes") || word.eq_ignore_ascii_case("like")
        })
    {
        return None;
    }
    value.split(' ').next()
}

#[derive(Default)]
struct Byline<'a> {
    artists: Vec<&'a str>,
    artist_ids: Vec<Option<&'a str>>,
    album: Option<&'a str>,
    album_id: Option<&'a str>,
    duration: Option<&'a str>,
    views: Option<&'a str>,
}

fn split_artists(name: &str) -> impl Iterator<Item = &str> {
    name.split([',', '&', ';'])
        .flat_map(|part| part.split(" and "))
        .flat_map(|part| part.split(" и "))
        .map(str::trim)
        .filter(|part| !part.is_empty())
}

fn byline(row: &Value) -> Byline<'_> {
    let mut meta = false;
    let mut result = Byline::default();
    let runs = row["longBylineText"]["runs"]
        .as_array()
        .or_else(|| row["shortBylineText"]["runs"].as_array());
    for run in runs.into_iter().flatten().step_by(2) {
        let Some(name) = text(&run["text"]) else {
            continue;
        };
        let endpoint = &run["navigationEndpoint"];
        let id = text(&endpoint["browseEndpoint"]["browseId"]);
        if id.is_some_and(|id| id.starts_with("MPRE") || id.contains("release_detail")) {
            result.album = Some(name);
            result.album_id = id;
        } else if !endpoint.is_null()
            || (!meta
                && !duration(name)
                && !(name.len() == 4 && name.bytes().all(|b| b.is_ascii_digit()))
                && view_count(name).is_none())
        {
            if let Some(id) = id {
                result.artists.push(name);
                result.artist_ids.push(Some(id));
            } else {
                for part in split_artists(name) {
                    result.artists.push(part);
                    result.artist_ids.push(None);
                }
            }
            continue;
        } else if duration(name) {
            result.duration = Some(name);
        } else if let Some(views) = view_count(name) {
            result.views.get_or_insert(views);
        }
        meta = true;
    }
    result
}

fn thumbnail(row: &Value) -> Option<&str> {
    let thumbnail = &row["thumbnail"];
    let sizes = thumbnail["thumbnails"]
        .as_array()
        .or_else(|| thumbnail["musicThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array());
    sizes
        .and_then(|sizes| sizes.last())
        .and_then(|last| text(&last["url"]))
}

// Для перехода по ссылке читаем только запрошенную запись, без конвертации остальных рекомендаций.
pub(super) fn track(doc: &Value, id: &str) -> Option<Value> {
    let row = contents(initial_panel(doc)?)?.iter().find_map(|item| {
        let wrapper = &item[WRAPPER];
        [&item[VIDEO], &wrapper["primaryRenderer"][VIDEO]]
            .into_iter()
            .chain(
                wrapper["counterpart"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|other| &other["counterpartRenderer"][VIDEO]),
            )
            .find(|row| video_id(row) == Some(id))
    })?;
    let info = byline(row);
    let artists: Vec<_> = info
        .artists
        .into_iter()
        .zip(info.artist_ids)
        .map(|(name, id)| json!({"name":name,"id":id}))
        .collect();
    let kind = &row["navigationEndpoint"]["watchEndpoint"]["watchEndpointMusicSupportedConfigs"]
        ["watchEndpointMusicConfig"]["musicVideoType"];
    let sizes = &row["thumbnail"];
    Some(json!({
        "videoId":id, "title":display(&row["title"]),"artists":artists,
        "length":display(&row["lengthText"]).or(info.duration),
        "thumbnail":sizes.get("thumbnails").unwrap_or(&sizes["musicThumbnailRenderer"]["thumbnail"]["thumbnails"]),
        "videoType":kind.as_str().or_else(||row["musicVideoType"].as_str())
    }))
}

fn primary_renderer(item: &Value) -> &Value {
    if item[WRAPPER].is_object() {
        &item[WRAPPER]["primaryRenderer"][VIDEO]
    } else {
        &item[VIDEO]
    }
}

fn parse_item(item: &Value) -> Option<Row> {
    let wrapper = &item[WRAPPER];
    let row = primary_renderer(item);
    if row.get("unplayableText").is_some()
        || row["isPlayable"] == false
        || row["isAvailable"] == false
    {
        return None;
    }
    let id = video_id(row)?;
    let title = display(&row["title"])?;
    let info = byline(row);
    let alternative = counterpart(wrapper);
    let alternative_id = alternative.and_then(video_id).filter(|other| *other != id);
    let status = if alternative.and_then(like_status) == Some("LIKE") {
        Some("LIKE")
    } else {
        like_status(row)
    };
    Some(Row {
        id: Some(id.to_owned()),
        title: Some(title.to_owned()),
        artists: info
            .artists
            .into_iter()
            .map(|name| Some(name.to_owned()))
            .collect(),
        artist_ids: info
            .artist_ids
            .into_iter()
            .map(|id| id.map(str::to_owned))
            .collect(),
        album_name: info.album.map(str::to_owned),
        album_id: info.album_id.map(str::to_owned),
        thumb_url: thumbnail(row).map(str::to_owned),
        duration: info
            .duration
            .or_else(|| display(&row["lengthText"]))
            .map(Value::from),
        views: info.views.map(Value::from),
        is_available: Some(true),
        like_status: status.map(str::to_owned),
        like_target_id: alternative_id.map(str::to_owned),
        ..Row::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn initial(items: Vec<Value>, continuations: Value) -> Value {
        json!({
            "contents": {"singleColumnMusicWatchNextResultsRenderer": {
                "tabbedRenderer": {"watchNextTabbedResultsRenderer": {"tabs": [
                    {"tabRenderer": {"content": {"musicQueueRenderer": {"content": {
                        "playlistPanelRenderer": {"contents":items, "continuations":continuations}
                    }}}}}
                ]}}
            }}
        })
    }

    fn video(id: &str, title: &str) -> Value {
        json!({"videoId":id, "title":{"runs":[{"text":title}]}})
    }

    #[test]
    fn initial_panel_preserves_order_metadata_and_primary_counterpart_aliases() {
        let mut first = video("fixture000A", "Synthetic first");
        first["longBylineText"]["runs"] = json!([
            {"text":"Lead", "navigationEndpoint":{"browseEndpoint":{"browseId":"UC-fixture-lead"}}},
            {"text":" • "}, {"text":"Guest, Other"}, {"text":" • "},
            {"text":"Synthetic release", "navigationEndpoint":{"browseEndpoint":{"browseId":"MPRE-fixture-release"}}},
            {"text":" • "}, {"text":"8 views"}, {"text":" • "},
            {"text":"37 likes"}, {"text":" • "}, {"text":"1:12"}
        ]);
        first["lengthText"] = json!({"runs":[{"text":"1:00"}]});
        first["thumbnail"]["thumbnails"] = json!([{"url":"https://fixture.invalid/small"},{"url":"https://fixture.invalid/large"}]);
        first["menu"]["menuRenderer"]["items"] = json!([
            {"toggleMenuServiceItemRenderer":{"defaultServiceEndpoint":{"likeEndpoint":{"status":"LIKE"}}}}
        ]);
        let mut alternative = video("fixture000B", "Alternate version");
        alternative["menu"]["menuRenderer"]["items"] = json!([
            {"toggleMenuServiceItemRenderer":{"defaultServiceEndpoint":{"likeEndpoint":{"status":"INDIFFERENT"}}}}
        ]);
        let mut unavailable = video("fixture000C", "Unavailable");
        unavailable["unplayableText"] = json!({"simpleText":"Unavailable"});
        let second = json!({
            "title":{"simpleText":"Synthetic second"}, "isPlayable":true,
            "navigationEndpoint":{"watchEndpoint":{"videoId":"fixture000D"}},
            "shortBylineText":{"runs":[{"text":"Second performer"}]}
        });

        let response = initial(
            vec![
                json!({"playlistPanelVideoWrapperRenderer":{
                    "primaryRenderer": {"playlistPanelVideoRenderer":first},
                    "counterpart":[{"counterpartRenderer":{"playlistPanelVideoRenderer":alternative}}]
                }}),
                json!({"playlistPanelVideoRenderer":unavailable}),
                json!({"playlistPanelVideoRenderer":{"videoId":"bad!/1","title":{"simpleText":"Invalid"}}}),
                json!({"automixPreviewVideoRenderer":{"title":{"simpleText":"Preview"},"videoId":"fixture000E"}}),
                json!({"playlistPanelVideoRenderer":second}),
            ],
            json!([{
                "nextRadioContinuationData":{"continuation":"radio-fixture"},
                "nextContinuationData":{"continuation":"generic-fixture"},
            }]),
        );
        let result = parse(&response, false).unwrap();
        assert_eq!(result.cursor.as_deref(), Some("radio-fixture"));
        assert_eq!(result.tracks.len(), 2);
        let first = &result.tracks[0];
        assert_eq!(first.id.as_deref(), Some("fixture000A"));
        assert_eq!(first.like_target_id.as_deref(), Some("fixture000B"));
        assert_eq!(first.like_status.as_deref(), Some("LIKE"));
        assert_eq!(
            first.artists,
            [
                Some("Lead".into()),
                Some("Guest".into()),
                Some("Other".into())
            ]
        );
        assert_eq!(
            first.artist_ids,
            [Some("UC-fixture-lead".into()), None, None]
        );
        assert_eq!(first.duration, Some(json!("1:12")));
        assert_eq!(first.views, Some(json!("8")));
        assert_eq!(first.album_name.as_deref(), Some("Synthetic release"));
        assert_eq!(first.album_id.as_deref(), Some("MPRE-fixture-release"));
        assert_eq!(
            first.thumb_url.as_deref(),
            Some("https://fixture.invalid/large")
        );
        assert_eq!(first.is_available, Some(true));
        assert_eq!(result.tracks[1].id.as_deref(), Some("fixture000D"));
        assert_eq!(result.tracks[1].artists, [Some("Second performer".into())]);
    }

    #[test]
    fn next_page_supports_items_and_normal_continuation() {
        let doc = json!({"continuationContents":{"playlistPanelContinuation":{
            "items":[{"playlistPanelVideoRenderer":video("fixture000E", "Synthetic next")}],
            "continuations":[{"nextContinuationData":{"continuation":"normal-fixture"}}]
        }}});
        let panel = parse(&doc, true).unwrap();
        assert_eq!(panel.cursor.as_deref(), Some("normal-fixture"));
        assert_eq!(panel.tracks[0].id.as_deref(), Some("fixture000E"));
        assert_eq!(parse(&doc, false).err().as_deref(), Some(INVALID_PANEL));
    }

    #[test]
    fn action_continuations_keep_the_queue_cursor_and_ignore_other_targets() {
        for kind in [
            "appendContinuationItemsAction",
            "reloadContinuationItemsCommand",
        ] {
            for list in ["onResponseReceivedActions", "onResponseReceivedEndpoints"] {
                let mut doc = json!({list:[
                    {kind:{"continuationItems":[{"playlistPanelVideoRenderer":video("fixture000A","Third")}],
                        "continuations":[{"nextRadioContinuationData":{"continuation":"next+3"}}]}},
                    {kind:{"continuationItems":[{"commentRenderer":{}},
                        {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"comments"}}}}],
                        "continuations":[{"nextContinuationData":{"continuation":"not-queue"}}]}}
                ]});
                for contents in [
                    None,
                    Some(vec![]),
                    Some(vec![
                        json!({"playlistPanelVideoRenderer":video("fixture000B","Main")}),
                    ]),
                ] {
                    if let Some(items) = contents {
                        doc["continuationContents"] =
                            json!({"playlistPanelContinuation":{"contents":items}});
                    }
                    let page = parse(&doc, true).unwrap();
                    assert_eq!(page.tracks.len(), 1);
                    if doc["continuationContents"]["playlistPanelContinuation"]["contents"][0]
                        .is_null()
                    {
                        assert_eq!(page.tracks[0].title.as_deref(), Some("Third"));
                        assert_eq!(page.cursor.as_deref(), Some("next+3"));
                    } else {
                        assert_eq!(page.tracks[0].title.as_deref(), Some("Main"));
                        assert_eq!(page.cursor, None);
                    }
                }
            }
        }
    }

    #[test]
    fn cursor_accepts_an_untyped_watch_command_but_not_an_unrelated_command() {
        let mut item = json!({"continuationItemRenderer":{"continuationEndpoint":{
            "commandExecutorCommand":{"commands":[
                {"continuationCommand":{"request":"unrelated","token":"not-the-panel"}},
                {"continuationCommand":{"token":"follow-next"}}
            ]}
        }}});
        assert_eq!(item_cursor(&item), Some("follow-next"));
        item["continuationItemRenderer"]["continuationEndpoint"] =
            json!({"continuationCommand":{"request":"unrelated","token":"not-the-panel"}});
        assert_eq!(item_cursor(&item), None);
    }

    #[test]
    fn continuation_actions_accept_only_track_items_and_find_final_cursor() {
        let doc = json!({"onResponseReceivedActions":[
            {"appendContinuationItemsAction":{"continuationItems":[
                {"playlistPanelVideoRenderer":video("fixture000F", "Synthetic action")}
            ]}},
            {"appendContinuationItemsAction":{"continuationItems":[
                {"continuationItemRenderer":{"continuationEndpoint":{"commandExecutorCommand":{"commands":[
                    {"continuationCommand":{"request":"CONTINUATION_REQUEST_TYPE_WATCH_NEXT","token":"action-fixture"}}
                ]}}}}
            ]}}
        ]});
        let panel = parse(&doc, true).unwrap();
        assert_eq!(panel.tracks.len(), 1);
        assert_eq!(panel.cursor.as_deref(), Some("action-fixture"));
        assert_eq!(
            parse(&json!({"unrelated":{}}), true).err().as_deref(),
            Some(INVALID_PANEL)
        );
    }

    #[test]
    fn command_only_and_split_pages_keep_repeats_and_ignore_comments() {
        let item = json!({"playlistPanelVideoRenderer":video("fixture000A","First")});
        let entry = |name: &str| json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":name}}}});
        let cmd = json!({"appendContinuationItemsAction":{"continuationItems":[item,item]}});
        let mut doc = json!({"onResponseReceivedCommands":[
            {"commandExecutorCommand":{"commands":[cmd]}},
            {"reloadContinuationItemsCommand":{"targetId":"comments-section","continuationItems":[entry("ignore")]}},
            {"appendContinuationItemsAction":{"targetId":"playlist-panel","continuationItems":[entry("next")]}}
        ]});
        for more in [false, true] {
            let got = parse(&doc, more).unwrap();
            assert_eq!(got.tracks.len(), 2);
            assert_eq!(got.cursor.as_deref(), Some("next"));
        }
        doc["continuationContents"] = json!({"playlistPanelContinuation":{"contents":[item]}});
        let got = parse(&doc, true).unwrap();
        assert_eq!(got.tracks.len(), 1);
        assert_eq!(got.cursor.as_deref(), Some("next"));
        doc["onResponseReceivedCommands"][2] = Value::Null;
        doc["continuationContents"] = json!({"playlistPanelContinuation":{"continuations":[{"nextContinuationData":{"continuation":"other"}}]}});
        let got = parse(&doc, true).unwrap();
        assert_eq!(got.tracks.len(), 2);
        assert_eq!(got.cursor.as_deref(), Some("other"));
    }

    #[test]
    fn unrelated_actions_do_not_advance_the_panel() {
        let input = |target: &str| {
            json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
            "targetId":target,"continuationItems":[{"continuationItemRenderer":{"continuationEndpoint":{
            "continuationCommand":{"token":"skip"}}}}]}}]})
        };
        for target in ["comments-section", "related", "comment-replies-item-4"] {
            assert!(parse(&input(target), true).is_err());
        }
    }

    #[test]
    fn unrelated_batches_do_not_append_tracks_or_override_the_selected_panel() {
        let row = json!({"playlistPanelVideoRenderer":video("fixture000A","First")});
        let action = |target: &str| {
            json!({"appendContinuationItemsAction":{
                "targetId":target,"continuationItems":[row],
                "continuations":[{"nextContinuationData":{"continuation":target}}]
            }})
        };
        let empty = json!({"appendContinuationItemsAction":{"continuationItems":[]}});
        assert!(parse(&json!({"onResponseReceivedActions":[empty]}), true).is_err());
        let doc = json!({"onResponseReceivedActions":[
            action("related"),action("playlist-panel-1"),action("playlist-panel-2"),
            {"appendContinuationItemsAction":{"continuationItems":[row]}}
        ]});
        let result = parse(&doc, true).unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.cursor.as_deref(), Some("playlist-panel-1"));
    }

    #[test]
    fn command_limits_reject_excess_work_without_truncating_the_queue() {
        let mut item = json!({"appendContinuationItemsAction":{"continuationItems":[]}});
        for _ in 0..9 {
            item = json!({"commandExecutorCommand":{"commands":[item]}});
        }
        assert!(parse(&json!({"onResponseReceivedActions":[item]}), true).is_err());
        assert!(parse(
            &json!({"onResponseReceivedActions":vec![json!({});513]}),
            true
        )
        .is_err());
    }

    #[test]
    fn only_mirrored_command_lists_are_deduplicated() {
        let bad = json!({"appendContinuationItemsAction":{"continuationItems":[{ "playlistPanelVideoRenderer":null }]}});
        let action = |id: &str| json!({"appendContinuationItemsAction":{"continuationItems":[{"playlistPanelVideoRenderer":video(id,"Track")}] }});
        let a = action("fixture000A");
        let b = action("fixture000B");
        assert!(parse(&json!({"onResponseReceivedCommands":[bad]}), true).is_err());
        let doc = json!({
            "onResponseReceivedActions":[bad],
            "onResponseReceivedCommands":[a,b,a],
            "onResponseReceivedEndpoints":[{"commandExecutorCommand":{"commands":[a,b,a]}}]
        });
        let result = parse(&doc, true).unwrap();
        let ids = result
            .tracks
            .iter()
            .map(|t| t.id.as_deref().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["fixture000A", "fixture000B", "fixture000A"]);
    }

    #[test]
    fn continuation_can_be_attached_to_a_mirrored_or_unavailable_track() {
        let item = json!({"playlistPanelVideoRenderer":video("fixture000A","Track")});
        let mut doc = json!({
            "continuationContents":{"playlistPanelContinuation":{"contents":[item]}},
            "onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":[item,
               {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"next"}}}}
            ]}}]
        });
        let got = parse(&doc, true).unwrap();
        assert_eq!(got.tracks.len(), 1);
        assert_eq!(got.cursor.as_deref(), Some("next"));
        doc["continuationContents"]["playlistPanelContinuation"] =
            json!({"continuations":[{"nextContinuationData":{"continuation":"stale"}}]});
        doc["onResponseReceivedActions"][0]["appendContinuationItemsAction"]["continuationItems"]
            [0][VIDEO]["isPlayable"] = json!(false);
        let got = parse(&doc, true).unwrap();
        assert!(got.tracks.is_empty());
        assert_eq!(got.cursor.as_deref(), Some("next"));
    }
}
