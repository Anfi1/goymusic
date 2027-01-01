use std::collections::HashSet;

use serde_json::{json, Value};

use super::super::{PlaylistRow, Reply};
use super::discovery::{artwork, browse_targets, card_data, card_field};
use super::Failure;

pub(super) const BROWSE_ID: &str = "FEmusic_liked_playlists";
const LIMIT: usize = 100;
const MAX_PAGES: usize = 64;

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn author(run: &Value) -> (Option<&str>, Option<&str>) {
    (
        text(&run["text"]),
        text(&run["navigationEndpoint"]["browseEndpoint"]["browseId"]),
    )
}

pub(super) fn playlist(item: &Value, owner: &Reply) -> Result<Option<PlaylistRow>, Failure> {
    let Some(row) = card_data(item) else {
        return Ok(None);
    };
    let heading = card_field(row, "title", 0);
    let title_run = &heading["runs"][0];
    let id = browse_targets(row)
        .filter_map(|id| id.strip_prefix("VL"))
        .find(|id| !id.is_empty());
    let Some(id) = id else { return Ok(None) };
    let title = text(&title_run["text"]).or_else(|| text(&heading["simpleText"]));
    let runs = card_field(row, "subtitle", 1)["runs"].as_array();
    let (author_name, author_id, count) = runs
        .and_then(|runs| {
            let fields = match runs.as_slice() {
                [_, _, _] => &runs[..],
                [_, _, author, _, _]
                    if author["navigationEndpoint"]["browseEndpoint"]["browseId"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("UC")) =>
                {
                    &runs[2..]
                }
                _ => return None,
            };
            let count = text(&fields[2]["text"])?.split_once(' ')?.0;
            if count.is_empty() || !count.chars().all(char::is_numeric) {
                return None;
            }
            let (name, id) = author(&fields[0]);
            Some((name, id, Some(count)))
        })
        .unwrap_or_default();
    let has_editor = row["menu"]["menuRenderer"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|entry| {
            entry["menuNavigationItemRenderer"]["navigationEndpoint"]["playlistEditorEndpoint"]
                ["playlistId"]
                == id
        });
    let recap = id.starts_with("LRYR");
    let same_channel = owner
        .channel_id
        .as_deref()
        .zip(author_id)
        .is_some_and(|(owner, id)| !owner.is_empty() && owner == id);
    let same_name = owner
        .name
        .as_deref()
        .zip(author_name)
        .is_some_and(|(owner, name)| !owner.is_empty() && owner == name);
    let owned = id == "LM" || (!recap && has_editor) || same_channel || same_name;
    let art = artwork(row);
    Ok(Some(PlaylistRow {
        id: Some(id.to_owned()),
        title: title.map(str::to_owned),
        thumb_url: (!art.is_empty()).then_some(art),
        item_count: count.map(Value::from),
        author: author_name.map(|name| json!({"name": name, "id": author_id})),
        artists: Vec::new(),
        owned: Some(owned),
        can_add: Some(owned && id != "LM" && !recap),
        url: None,
        artist: None,
        track_count: None,
        count: None,
    }))
}

fn section_items(tab: &Value) -> Option<&[Value]> {
    tab["tabRenderer"]["content"]["sectionListRenderer"]["contents"]
        .as_array()
        .map(Vec::as_slice)
}

fn initial_container<'a>(doc: &'a Value, renderer: &str) -> Result<Option<&'a Value>, Failure> {
    let tabs = doc["contents"]["singleColumnBrowseResultsRenderer"]["tabs"]
        .as_array()
        .ok_or(Failure::Format)?;
    let first = tabs.first().ok_or(Failure::Format)?;
    let sections = section_items(first)
        .or_else(|| {
            tabs.get(if tabs.len() < 3 { 1 } else { 2 })
                .and_then(section_items)
        })
        .ok_or(Failure::Format)?;
    // Соседние разделы могут быть рекомендациями, а не содержимым библиотеки.
    let other = if renderer == "gridRenderer" {
        "musicShelfRenderer"
    } else {
        "gridRenderer"
    };
    for section in sections {
        let nested = section["itemSectionRenderer"]["contents"].as_array();
        let rows = nested
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(section));
        for row in rows {
            if row.get("messageRenderer").is_some()
                || row.get("musicNoContentRenderer").is_some()
                || row.get("backgroundPromoRenderer").is_some()
            {
                return Ok(None);
            }
            if let Some(data) = row.get(renderer).or_else(|| row.get(other)) {
                return Ok(Some(data));
            }
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cursor<'a> {
    Legacy(&'a str),
    Inline(&'a str),
}

impl<'a> Cursor<'a> {
    fn request(self, browse_id: &str) -> (Value, Option<&'a str>) {
        match self {
            Self::Legacy(cursor) => (json!({"browseId": browse_id}), Some(cursor)),
            Self::Inline(cursor) => (json!({"continuation": cursor}), None),
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Legacy(value) | Self::Inline(value) => value,
        }
    }
}

fn cursor_text(value: &Value) -> Option<&str> {
    text(value).filter(|s| s.len() <= 8192 && !s.chars().any(|c| c.is_control()))
}

fn inline_cursor(row: &Value) -> Result<&str, Failure> {
    let endpoint = &row["continuationEndpoint"];
    if let Some(cursor) = cursor_text(&endpoint["continuationCommand"]["token"]) {
        return Ok(cursor);
    }
    endpoint["commandExecutorCommand"]["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|item| {
            let command = &item["continuationCommand"];
            (command["request"] == "CONTINUATION_REQUEST_TYPE_BROWSE")
                .then(|| cursor_text(&command["token"]))
                .flatten()
        })
        .ok_or(Failure::Format)
}

fn read_cursor<'a>(grid: &'a Value, items: &'a [Value]) -> Result<Option<Cursor<'a>>, Failure> {
    let legacy = if let Some(continuations) = grid.get("continuations") {
        let rows = continuations.as_array().ok_or(Failure::Format)?;
        match rows.as_slice() {
            [] => None,
            [row] => Some(
                cursor_text(&row["nextContinuationData"]["continuation"]).ok_or(Failure::Format)?,
            ),
            _ => return Err(Failure::Format),
        }
    } else {
        None
    };
    let mut inline = None;
    for row in items
        .iter()
        .filter_map(|row| row.get("continuationItemRenderer"))
    {
        if inline.is_some() {
            return Err(Failure::Format);
        }
        inline = Some(inline_cursor(row)?);
    }
    match (legacy, inline) {
        (Some(a), Some(b)) if a != b => Err(Failure::Format),
        (Some(a), _) => Ok(Some(Cursor::Legacy(a))),
        (_, Some(b)) => Ok(Some(Cursor::Inline(b))),
        _ => Ok(None),
    }
}

fn subsequent_container<'a>(doc: &'a Value, renderer: &str) -> Result<&'a Value, Failure> {
    if let Some(page) = super::shelf::appended(doc).map_err(|_| Failure::Format)? {
        return Ok(page);
    }
    doc["continuationContents"]
        .as_object()
        .filter(|map| map.len() == 1)
        .and_then(|map| {
            map.get(renderer).or_else(|| {
                map.get(if renderer == "gridContinuation" {
                    "musicShelfContinuation"
                } else {
                    "gridContinuation"
                })
            })
        })
        .ok_or(Failure::Format)
}

#[derive(Clone, Default)]
pub(super) struct Pager {
    pending: Option<(String, bool)>,
    seen: HashSet<std::sync::Arc<str>>,
}

impl Pager {
    pub(super) fn more(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn read(
        &mut self,
        browse_id: &str,
        grid: bool,
        browse: impl FnOnce(Value, Option<&str>) -> Result<Value, Failure>,
        accept: impl FnOnce(&[Value]) -> Result<bool, Failure>,
    ) -> Result<(), Failure> {
        let doc = if let Some((token, inline)) = &self.pending {
            let cursor = if *inline {
                Cursor::Inline(token)
            } else {
                Cursor::Legacy(token)
            };
            let (body, query) = cursor.request(browse_id);
            browse(body, query)?
        } else {
            browse(json!({"browseId":browse_id}), None)?
        };
        let data = if self.pending.is_some() {
            subsequent_container(
                &doc,
                if grid {
                    "gridContinuation"
                } else {
                    "musicShelfContinuation"
                },
            )?
        } else {
            let renderer = if grid {
                "gridRenderer"
            } else {
                "musicShelfRenderer"
            };
            let Some(data) = initial_container(&doc, renderer)? else {
                return Ok(());
            };
            data
        };
        let raw_items = data
            .get("items")
            .or_else(|| data.get("contents"))
            .or_else(|| data.get("continuationItems"));
        let items: &[Value] = match raw_items {
            Some(value) => value.as_array().ok_or(Failure::Format)?.as_slice(),
            // На последней странице FEmusic_liked_playlists YouTube возвращает gridContinuation без items.
            None if self.pending.is_some() => &[],
            None => return Err(Failure::Format),
        };
        let more = accept(items)?;
        self.pending = None;
        if more {
            if let Some(cursor) = read_cursor(data, items)? {
                let key = cursor.key().to_owned();
                if !self.seen.insert(std::sync::Arc::from(key.as_str())) {
                    return Err(Failure::Format);
                }
                self.pending = Some((key, matches!(cursor, Cursor::Inline(_))));
            }
        }
        Ok(())
    }
}

pub(super) fn walk(
    browse_id: &str,
    grid: bool,
    mut browse: impl FnMut(Value, Option<&str>) -> Result<Value, Failure>,
    mut accept: impl FnMut(&[Value]) -> Result<bool, Failure>,
) -> Result<(), Failure> {
    let mut pager = Pager::default();
    for _ in 0..MAX_PAGES {
        pager.read(browse_id, grid, &mut browse, &mut accept)?;
        if !pager.more() {
            return Ok(());
        }
    }
    Err(Failure::Format)
}

pub(super) fn fetch(
    owner: &Reply,
    browse: impl FnMut(Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let mut playlists = Vec::new();
    let mut first = true;
    walk(BROWSE_ID, true, browse, |items| {
        let before = playlists.len();
        for row in items {
            playlists.extend(playlist(row, owner)?);
        }
        let more = playlists.len() < LIMIT && (first || playlists.len() != before);
        first = false;
        Ok(more)
    })?;
    Ok(Reply {
        status: Some("ok".into()),
        playlists: Some(playlists),
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, title: &str, author: &str, channel: &str, editor: bool) -> Value {
        let menu = if editor {
            vec![
                json!({"menuNavigationItemRenderer":{"navigationEndpoint":{"playlistEditorEndpoint":{"playlistId":id}}}}),
            ]
        } else {
            Vec::new()
        };
        json!({"musicTwoRowItemRenderer":{
            "title":{"runs":[{"text":title,"navigationEndpoint":{"browseEndpoint":{"browseId":format!("VL{id}")}}}]},
            "subtitle":{"runs":[
                {"text":author,"navigationEndpoint":{"browseEndpoint":{"browseId":channel}}},
                {"text":" • "}, {"text":"12 tracks"}
            ]},
            "thumbnailRenderer":{"musicThumbnailRenderer":{"thumbnail":{"thumbnails":[{"url":"https://fixture.invalid/small"},{"url":"https://fixture.invalid/large"}]}}},
            "menu":{"menuRenderer":{"items":menu}}
        }})
    }

    fn from_sections(sections: Value, other_tab: bool) -> Value {
        let tab = json!({"tabRenderer":{"content":{"sectionListRenderer":{"contents":sections}}}});
        let tabs = if other_tab {
            vec![json!({"tabRenderer":{}}), tab]
        } else {
            vec![tab]
        };
        json!({"contents":{"singleColumnBrowseResultsRenderer":{"tabs":tabs}}})
    }

    fn first_grid(items: Vec<Value>, continuation: Option<&str>, nested: bool) -> Value {
        let mut grid = json!({"items":items});
        if let Some(cursor) = continuation {
            grid["continuations"] = json!([{"nextContinuationData":{"continuation":cursor}}]);
        }
        let section = if nested {
            json!({"itemSectionRenderer":{"contents":[{"gridRenderer":grid}]}})
        } else {
            json!({"gridRenderer":grid})
        };
        from_sections(json!([section]), false)
    }

    #[test]
    fn pager_retry_after_transient_failure_keeps_continuation() {
        let mut pager = Pager::default();
        let mut queries = Vec::new();
        let mut accepted = Vec::new();
        for step in 0..3 {
            let result = pager.read(
                BROWSE_ID,
                true,
                |body, query| {
                    assert_eq!(body, json!({"browseId": BROWSE_ID}));
                    queries.push(query.map(str::to_owned));
                    match step {
                        0 => Ok(first_grid(vec![json!("first")], Some("next-1"), false)),
                        1 => Err(Failure::Format),
                        _ => Ok(json!({"continuationContents":{"gridContinuation":{"items":["second"]}}})),
                    }
                },
                |items| {
                    accepted.extend_from_slice(items);
                    Ok(true)
                },
            );
            assert_eq!(result.is_err(), step == 1);
            assert_eq!(pager.more(), step < 2);
        }
        assert_eq!(queries, [None, Some("next-1".into()), Some("next-1".into())]);
        assert_eq!(accepted, [json!("first"), json!("second")]);
    }

    #[test]
    fn library_grid_matches_ownership_and_the_real_legacy_query_envelope() {
        let owner = Reply {
            channel_id: Some("UC-fixture".into()),
            name: Some("Fixture owner".into()),
            ..Reply::default()
        };
        let mut asks = Vec::new();
        let reply = fetch(&owner, |body, query| {
            asks.push((body, query.map(str::to_owned)));
            Ok(if asks.len() == 1 {
                first_grid(vec![
                    json!({"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Create new playlist"}]}}}),
                    item("LM", "Liked", "Other", "UC-other", false),
                    item("PLfixture1", "Owner by ID", "Different name", "UC-fixture", false),
                    item("PLfixture2", "Owner by name", "Fixture owner", "UC-other", false),
                    item("PLfixture3", "Owner by editor", "Other", "UC-other", true),
                ], Some("legacy%2B+&"), true)
            } else {
                json!({"continuationContents":{"gridContinuation":{"items":[
                    item("LRYRfixture", "Read only", "Fixture owner", "UC-fixture", true),
                    item("PLfixture4", "Other person's playlist", "Other", "UC-other", false),
                ]}}})
            })
        }).unwrap();
        assert_eq!(
            asks,
            [
                (json!({"browseId": BROWSE_ID}), None),
                (json!({"browseId": BROWSE_ID}), Some("legacy%2B+&".into())),
            ]
        );
        assert_eq!(reply.status.as_deref(), Some("ok"));
        let playlists = reply.playlists.unwrap();
        assert_eq!(playlists.len(), 6);
        assert!(playlists[0].owned.unwrap());
        assert!(!playlists[0].can_add.unwrap());
        assert!(playlists[1..4]
            .iter()
            .all(|row| row.owned == Some(true) && row.can_add == Some(true)));
        assert_eq!(playlists[1].item_count, Some(json!("12")));
        assert_eq!(
            playlists[1].thumb_url.as_deref(),
            Some("https://fixture.invalid/large")
        );
        assert!(!playlists[4].can_add.unwrap());
        assert_eq!(playlists[5].owned, Some(false));
        assert_eq!(playlists[5].can_add, Some(false));
    }

    #[test]
    fn alternate_tab_and_inline_append_keep_the_first_playlist() {
        let mut calls = 0;
        let reply = fetch(&Reply::default(), |body, query| {
            calls += 1;
            assert_eq!(query, None);
            if calls == 1 {
                return Ok(from_sections(json!([{"gridRenderer":{"items":[
                    item("PLfixture1", "First", "Other", "UC-other", false),
                    {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"opaque-next"}}}}
                ]}}]), true));
            }
            assert_eq!(body, json!({"continuation":"opaque-next"}));
            Ok(json!({"onResponseReceivedActions":[{},{"appendContinuationItemsAction":{"continuationItems":[
                item("PLfixture2", "Second", "Other", "UC-other", false)
            ]}}]}))
        }).unwrap();
        let rows = reply.playlists.unwrap();
        assert_eq!(
            rows.iter()
                .filter_map(|row| row.id.as_deref())
                .collect::<Vec<_>>(),
            ["PLfixture1", "PLfixture2"]
        );
    }

    #[test]
    fn library_uses_the_first_collection_and_stops_before_recommendations_on_empty_tabs() {
        let other =
            json!({"gridRenderer":{"items":[item("PLrec","Recommendation","Other","UCev",false)]}});
        for empty in [true, false] {
            let first = if empty {
                json!({"messageRenderer":{"text":{"simpleText":"Empty"}}})
            } else {
                json!({"musicShelfRenderer":{"contents":[item("PLown","Mine","Local","UCme",false)]}})
            };
            let page = from_sections(
                json!([{"itemSectionRenderer":{"contents":[first,other]}}]),
                false,
            );
            let rows = fetch(&Reply::default(), |_, _| Ok(page.clone()))
                .unwrap()
                .playlists
                .unwrap();
            if empty {
                assert!(rows.is_empty())
            } else {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].id.as_deref(), Some("PLown"));
            }
        }
    }

    #[test]
    fn playlist_on_tap_keeps_credits_and_does_not_use_the_artist_as_the_target() {
        let card = json!({"musicMultiRowListItemRenderer":{
          "title":{"runs":[{"text":"Own list","navigationEndpoint":{"browseEndpoint":{"browseId":"UCstudio"}}}]},
          "onTap":{"browseEndpoint":{"browseId":"VLPLexample"}},
          "subtitle":{"runs":[{"text":"Playlist"},{"text":" / "},{"text":"Studio","navigationEndpoint":{"browseEndpoint":{"browseId":"UCstudio"}}},{"text":" / "},{"text":"12 tracks"}]}
        }});
        let row = playlist(
            &card,
            &Reply {
                channel_id: Some("UCstudio".into()),
                ..Reply::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(row.id.as_deref(), Some("PLexample"));
        assert_eq!(row.owned, Some(true));
        assert_eq!(row.item_count, Some(json!("12")));
    }

    #[test]
    fn library_rejects_competing_pages_and_item_arrays() {
        for doc in [
            json!({"continuationContents":{"gridContinuation":{"items":[]},"musicShelfContinuation":{"contents":[]}}}),
            json!({"continuationContents":{"gridContinuation":{"items":[]}},
                "onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{"continuationItems":[]}}]}),
            json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
                "continuationItems":[item("PLfixture1","First","Other","UC-other",false)],"items":[]}}]}),
        ] {
            assert!(matches!(
                subsequent_container(&doc, "gridContinuation"),
                Err(Failure::Format)
            ));
        }
    }

    #[test]
    fn loops_fail_instead_of_returning_partial_library() {
        let response = fetch(&Reply::default(), |_, cursor| {
            if cursor.is_none() {
                Ok(first_grid(
                    vec![item("PLfixture1", "First", "Other", "UC-other", false)],
                    Some("loop"),
                    false,
                ))
            } else {
                Ok(json!({"continuationContents":{"gridContinuation":{
                    "items":[item("PLfixture2", "Second", "Other", "UC-other", false)],
                    "continuations":[{"nextContinuationData":{"continuation":"loop"}}]
                }}}))
            }
        });
        assert!(matches!(response, Err(Failure::Format)));
    }

    #[test]
    fn final_page_is_retained_whole_at_the_python_limit() {
        let result = fetch(&Reply::default(), |_, cursor| {
            if cursor.is_none() {
                let rows = (0..99)
                    .map(|id| {
                        item(
                            &format!("PLfixture{id}"),
                            "Fixture",
                            "Other",
                            "UC-other",
                            false,
                        )
                    })
                    .collect();
                Ok(first_grid(rows, Some("tail"), false))
            } else {
                Ok(json!({"continuationContents":{"gridContinuation":{"items":[
                    item("PLfixture99", "Fixture", "Other", "UC-other", false),
                    item("PLfixture100", "Fixture", "Other", "UC-other", false),
                ]}}}))
            }
        })
        .unwrap();
        assert_eq!(result.playlists.unwrap().len(), 101);
    }

    #[test]
    fn empty_terminal_grid_continuation_without_items_preserves_first_page() {
        let result = fetch(&Reply::default(), |_, cursor| {
            if cursor.is_none() {
                Ok(first_grid(
                    vec![
                        item("PLfixture1", "First", "Other", "UC-other", false),
                        item("PLfixture2", "Second", "Other", "UC-other", false),
                    ],
                    Some("end-cursor"),
                    false,
                ))
            } else {
                Ok(json!({"continuationContents":{"gridContinuation":{
                    "itemSize":"GRID_ITEM_SIZE_LARGE",
                    "trackingParams":"abc"
                }}}))
            }
        })
        .unwrap();
        let ids: Vec<_> = result
            .playlists
            .unwrap()
            .into_iter()
            .filter_map(|p| p.id)
            .collect();
        assert_eq!(ids, vec!["PLfixture1", "PLfixture2"]);
    }
}
