use super::super::{lock, Reply, Results, Row, SearchFilter};
use super::home::{browse_id, menu, play_endpoint, runs, song_meta, text, thumbnail};
use super::shelf::{appended, page_rows, SEARCH_REQUEST};
use super::Failure;
use crate::search::PAGE_SIZE;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FLAT: &str = "musicResponsiveListItemRenderer";
const CARD: &str = "musicCardShelfRenderer";
const SHELF: &str = "musicShelfRenderer";
const ITEM: &str = "itemSectionRenderer";

fn section_list(doc: &Value) -> &Value {
    let root = &doc["contents"];
    let result = root
        .get("tabbedSearchResultsRenderer")
        .map_or(root, |tab| &tab["tabs"][0]["tabRenderer"]["content"]);
    &result["sectionListRenderer"]
}

fn correction(item: &Value) -> Option<String> {
    let renderer = item
        .get("didYouMeanRenderer")
        .or_else(|| item.get("showingResultsForRenderer"))?;
    let value: String = runs(&renderer["correctedQuery"])
        .iter()
        .filter_map(|run| run["text"].as_str())
        .collect();
    (!value.trim().is_empty()).then_some(value)
}

fn row(data: &Value, top: bool, filter: Option<SearchFilter>) -> Option<Row> {
    let column =
        |idx: usize| &data["flexColumns"][idx]["musicResponsiveListItemFlexColumnRenderer"]["text"];
    let title = if top { &data["title"] } else { column(0) };
    let label = &title["runs"][0];
    let name = text(&label["text"]).or_else(|| text(&title["simpleText"]))?;
    let nav = &data["navigationEndpoint"];
    let tap = &data["onTap"];
    let label_nav = &label["navigationEndpoint"];
    let browse = [nav, label_nav, tap].into_iter().find_map(browse_id);
    if data["musicItemRendererDisplayPolicy"] == "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT" {
        return None;
    }
    let watches = [tap, play_endpoint(data), label_nav, nav].map(|e| &e["watchEndpoint"]);
    let video = watches
        .into_iter()
        .find_map(|w| text(&w["videoId"]))
        .or_else(|| text(&data["playlistItemData"]["videoId"]));
    let video_type = watches
        .into_iter()
        .filter(|w| text(&w["videoId"]) == video)
        .find_map(|w| {
            text(
                &w["watchEndpointMusicSupportedConfigs"]["watchEndpointMusicConfig"]
                    ["musicVideoType"],
            )
        });
    if video_type == Some("MUSIC_VIDEO_TYPE_PODCAST_EPISODE") {
        return None;
    }
    let subtitle = if top { &data["subtitle"] } else { column(1) };
    let sub = runs(subtitle);
    let (kind, id) = match browse {
        Some(id) if id.starts_with("UC") || id.starts_with("MPLA") || id.starts_with("Fv") => {
            ("artist", id)
        }
        Some(id) if id.starts_with("MPRE") => ("album", id),
        Some(id)
            if ["VM", "RD", "VL", "PL"]
                .iter()
                .any(|prefix| id.starts_with(prefix)) =>
        {
            ("playlist", id)
        }
        Some(id) if id.starts_with("MPSP") || id.starts_with("MPED") => return None,
        _ if video.is_some() => {
            // В отфильтрованном списке песни могут быть и пользовательскими видео.
            let song = match filter {
                Some(SearchFilter::Songs) => true,
                Some(SearchFilter::Videos) => false,
                _ => match video_type {
                    Some(t) => matches!(
                        t,
                        "MUSIC_VIDEO_TYPE_ATV" | "MUSIC_VIDEO_TYPE_PRIVATELY_OWNED_TRACK"
                    ),
                    None => !sub.first().and_then(|r| text(&r["text"])).is_some_and(|s| {
                        matches!(s.to_lowercase().as_str(), "video" | "клип" | "видео")
                    }),
                },
            };
            (if song { "song" } else { "video" }, video?)
        }
        _ => {
            let id = [nav, label_nav, tap]
                .into_iter()
                .find_map(|e| text(&e["watchPlaylistEndpoint"]["playlistId"]))
                .or_else(|| {
                    if browse.is_none() && (top || filter == Some(SearchFilter::Playlists)) {
                        menu(data).playlist
                    } else {
                        None
                    }
                })?;
            ("playlist", id)
        }
    };
    if filter.is_some_and(|f| {
        !matches!(
            (f, kind),
            (SearchFilter::Songs, "song")
                | (SearchFilter::Videos, "video")
                | (SearchFilter::Artists, "artist")
                | (SearchFilter::Albums, "album")
                | (SearchFilter::Playlists, "playlist")
        )
    }) {
        return None;
    }
    let mut row = Row {
        id: Some(id.into()),
        title: Some(name.into()),
        result_type: Some(kind.into()),
        thumb_url: Some(thumbnail(data, true).into()),
        ..Row::default()
    };
    if kind == "artist" {
        return Some(row);
    }
    if kind == "playlist" {
        let start = if filter.is_some() { 0 } else { 2 };
        if let Some(author) = sub
            .get(start)
            .filter(|r| sub.len() >= start + 3 || r.get("navigationEndpoint").is_some())
        {
            row.artists.push(text(&author["text"]).map(str::to_owned));
        }
        return Some(row);
    }
    let mut meta = song_meta(sub);
    if !top {
        let extra = song_meta(runs(column(2)));
        if extra.album.is_some() {
            meta.album = extra.album;
            meta.album_name = extra.album_name;
        }
        meta.duration = meta.duration.or(extra.duration);
        meta.year = meta.year.or(extra.year);
        if meta.artists.is_empty() {
            meta.artists = extra.artists;
        }
    }
    row.artists = meta
        .artists
        .into_iter()
        .map(|(name, _)| Some(name.into()))
        .collect();
    if kind == "album" {
        row.item_type = sub
            .first()
            .and_then(|r| text(&r["text"]))
            .map(str::to_owned);
        row.year = meta.year.map(str::to_owned);
    } else {
        row.duration = meta.duration.map(Value::from);
        row.album_id = meta.album.or_else(|| menu(data).album).map(str::to_owned);
        row.album_name = meta.album_name.map(str::to_owned);
    }
    Some(row)
}

fn link_albums(results: &mut Results) {
    let mut names = HashMap::new();
    for row in results.tracks.iter().chain(&results.top) {
        if let (Some(id), Some(name)) = (&row.album_id, &row.album_name) {
            names.insert(id.clone(), name.clone());
        }
    }
    for album in &results.albums {
        if let (Some(id), Some(name)) = (&album.id, &album.title) {
            names.insert(id.clone(), name.clone());
        }
    }
    for row in results.tracks.iter_mut().chain(&mut results.top) {
        if row.album_name.is_none() {
            row.album_name = row.album_id.as_ref().and_then(|id| names.get(id)).cloned();
        }
    }
}

pub(super) fn all(
    query: &str,
    send: impl FnOnce(Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let doc = send(json!({"query":query}))?;
    let list = section_list(&doc)["contents"]
        .as_array()
        .ok_or(Failure::Format)?;
    let mut results = Results::default();
    let mut known = list.is_empty();
    for section in list {
        let shelf = if let Some(card) = section.get(CARD) {
            if let Some(top) = row(card, true, None) {
                results.top = Some(top);
            }
            card
        } else if let Some(shelf) = section.get(SHELF).or_else(|| section.get(ITEM)) {
            shelf
        } else {
            continue;
        };
        if shelf.get("contents").is_none() && section.get(CARD).is_some() {
            known |= results.top.is_some();
            continue;
        }
        let items = shelf["contents"].as_array().ok_or(Failure::Format)?;
        known |= items.is_empty() || results.top.is_some();
        for item in items {
            let Some(data) = item.get(FLAT) else {
                known |= [
                    "didYouMeanRenderer",
                    "showingResultsForRenderer",
                    "messageRenderer",
                    "musicMessageRenderer",
                ]
                .iter()
                .any(|key| item.get(key).is_some());
                if results.correction.is_none() {
                    results.correction = correction(item);
                }
                continue;
            };
            known |= data.get("flexColumns").is_some();
            let Some(r) = row(data, false, None) else {
                continue;
            };
            match r.result_type.as_deref() {
                Some("song" | "video") if results.tracks.len() < 12 => results.tracks.push(r),
                Some("album") if results.albums.len() < 8 => results.albums.push(r),
                Some("artist") if results.artists.len() < 8 => results.artists.push(r),
                Some("playlist") if results.playlists.len() < 5 => results.playlists.push(r),
                _ => {}
            }
        }
    }
    if !known {
        return Err(Failure::Format);
    }
    link_albums(&mut results);
    Ok(Reply {
        native_search: Some(Box::new(results)),
        ..Reply::default()
    })
}

fn params(filter: SearchFilter) -> String {
    let part = match filter {
        SearchFilter::Songs => "II",
        SearchFilter::Videos => "IQ",
        SearchFilter::Albums => "IY",
        SearchFilter::Artists => "Ig",
        SearchFilter::Playlists => return "Eg-KAQwIABAAGAAgACgBMABqChAEEAMQCRAFEAo%3D".into(),
    };
    format!("EgWKAQ{part}AWoMEA4QChADEAQQCRAF")
}

// В сессии остается только последняя выдача каждой вкладки, без самих ответов сервера.
#[derive(Default)]
pub(crate) struct Pages(Mutex<[Slot; 5]>);

#[derive(Default)]
struct Slot {
    version: u64,
    page: Option<Page>,
}

struct Page {
    query: String,
    filter: SearchFilter,
    offset: usize,
    pending: VecDeque<Row>,
    cursor: Option<String>,
    shelf_title: Option<String>,
    fetched: Instant,
    ids: HashSet<String>,
    cursors: HashSet<String>,
}

impl Page {
    fn push_rows(&mut self, contents: &[Value]) {
        for item in contents {
            let Some(data) = item.get(FLAT) else { continue };
            let Some(row) = row(data, false, Some(self.filter)) else {
                continue;
            };
            if let Some(id) = &row.id {
                if self.ids.insert(id.clone()) {
                    self.pending.push_back(row);
                }
            }
        }
    }

    fn append(&mut self, list: &Value, key: &str, sections: bool) -> Result<(), Failure> {
        let (items, mut cursor) = page_rows(list, key, SEARCH_REQUEST)?;
        if sections
            || items
                .iter()
                .any(|item| item.get(SHELF).is_some() || item.get(ITEM).is_some())
        {
            let mut known = items.is_empty();
            let mut selected = false;
            for section in items {
                if section.get(FLAT).is_some() {
                    return Err(Failure::Format);
                }
                let Some(shelf) = section.get(SHELF).or_else(|| section.get(ITEM)) else {
                    continue;
                };
                known = true;
                let title = text(&shelf["title"]["runs"][0]["text"])
                    .or_else(|| text(&shelf["title"]["simpleText"]));
                if let Some(title) = title {
                    if self.shelf_title.as_deref().is_some_and(|old| old != title) {
                        continue;
                    }
                    self.shelf_title.get_or_insert_with(|| title.to_owned());
                } else if selected || (items.len() > 1 && self.shelf_title.is_some()) {
                    continue;
                }
                let (rows, inner) = page_rows(shelf, "contents", SEARCH_REQUEST)?;
                selected |= inner.is_some() || rows.iter().any(|row| row.get(FLAT).is_some());
                self.push_rows(rows);
                if let Some(next) = inner {
                    if cursor.is_some_and(|outer| outer != next) {
                        return Err(Failure::Format);
                    }
                    cursor = Some(next);
                }
            }
            if !known {
                return Err(Failure::Format);
            }
            if !selected && !items.is_empty() {
                cursor = None;
            }
        } else {
            if !items.is_empty() && !items.iter().any(|row| row.get(FLAT).is_some()) {
                return Err(Failure::Format);
            }
            self.push_rows(items);
        }
        self.cursor = cursor.map(str::to_owned);
        Ok(())
    }

    fn more(&mut self, doc: &Value) -> Result<(), Failure> {
        if let Some(action) = appended(doc).map_err(|_| Failure::Format)? {
            return self.append(action, "continuationItems", false);
        }
        let body = &doc["continuationContents"];
        let (list, sections) = match (
            body.get("musicShelfContinuation"),
            body.get("sectionListContinuation"),
        ) {
            (Some(list), None) => (list, false),
            (None, Some(list)) => (list, true),
            _ => return Err(Failure::Format),
        };
        if list
            .as_object()
            .is_some_and(|map| map.keys().all(|field| field == "trackingParams"))
        {
            self.cursor = None;
            return Ok(());
        }
        self.append(list, "contents", sections)
    }
}

impl Pages {
    pub(super) fn fetch(
        &self,
        query: &str,
        offset: usize,
        filter: SearchFilter,
        mut send: impl FnMut(Value, Option<&str>) -> Result<Value, Failure>,
    ) -> Result<Reply, Failure> {
        let tab = match filter {
            SearchFilter::Songs => 0,
            SearchFilter::Videos => 1,
            SearchFilter::Artists => 2,
            SearchFilter::Albums => 3,
            SearchFilter::Playlists => 4,
        };
        let (version, previous) = {
            let slot = &mut lock(&self.0)[tab];
            slot.version = slot.version.wrapping_add(1);
            (slot.version, slot.page.take())
        };
        let resumed = previous.filter(|page| {
            // Ошибка может прервать чтение еще до первой полной порции или нужного смещения.
            page.offset <= offset
                && page.query == query
                && page.fetched.elapsed() < Duration::from_secs(180)
        });
        let save = |mut page: Page| {
            if page.pending.len() > 128 || page.ids.len() > 4096 || page.cursors.len() > 128 {
                return;
            }
            page.fetched = Instant::now();
            let slot = &mut lock(&self.0)[tab];
            if slot.version == version {
                slot.page = Some(page);
            }
        };
        let body = || json!({"query":query,"params":params(filter)});
        let mut page = if let Some(page) = resumed {
            page
        } else {
            let mut page = Page {
                query: query.into(),
                filter,
                offset: 0,
                pending: VecDeque::new(),
                cursor: None,
                shelf_title: None,
                fetched: Instant::now(),
                ids: HashSet::new(),
                cursors: HashSet::new(),
            };
            page.append(section_list(&send(body(), None)?), "contents", true)?;
            page
        };
        let mut items = Vec::with_capacity(PAGE_SIZE);
        let mut requests = 0;
        loop {
            while let Some(row) = page.pending.pop_front() {
                if page.offset >= offset {
                    items.push(row);
                }
                page.offset += 1;
                if items.len() == PAGE_SIZE {
                    break;
                }
            }
            if items.len() == PAGE_SIZE {
                break;
            }
            let Some(cursor) = page.cursor.take() else {
                break;
            };
            if page.cursors.contains(&cursor) {
                break;
            }
            requests += 1;
            if requests > 128 {
                return Err(Failure::Stop("Too many YouTube Music search pages".into()));
            }
            let doc = match send(body(), Some(&cursor)) {
                Ok(doc) => doc,
                Err(err) => {
                    // После временного сбоя повтор страницы начинается с того же трека.
                    if matches!(err, Failure::Stop(_)) {
                        page.cursor = Some(cursor);
                        page.offset -= items.len();
                        page.pending = items.into();
                        save(page);
                    }
                    return Err(err);
                }
            };
            page.cursors.insert(cursor);
            page.more(&doc)?;
        }
        if items.len() == PAGE_SIZE {
            save(page);
        }
        Ok(Reply {
            items: Some(items),
            ..Reply::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn song(n: usize) -> Value {
        json!({"musicResponsiveListItemRenderer":{
            "playlistItemData":{"videoId":format!("id{n}")},
            "flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":format!("title{n}")}]}}},
            {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":"Group","navigationEndpoint":{"browseEndpoint":{"browseId":"UC001"}}},{"text":" • "},{"text":"2:34"}]}}}],
            "menu":{"menuRenderer":{"items":[{"menuNavigationItemRenderer":{"navigationEndpoint":{"browseEndpoint":{"browseId":"MPREb1"}}}}]}}
        }})
    }

    fn shelf(start: usize, end: usize, cursor: Option<&str>) -> Value {
        let mut s = json!({"contents":(start..end).map(song).collect::<Vec<_>>(),"title":{"runs":[{"text":"Треки"}]}});
        if let Some(cursor) = cursor {
            s["continuations"] = json!([{"nextContinuationData":{"continuation":cursor}}]);
        }
        s
    }
    fn first(start: usize, end: usize, cursor: Option<&str>) -> Value {
        json!({"contents":{"sectionListRenderer":{"contents":[{"musicShelfRenderer":shelf(start,end,cursor)}]}}})
    }

    fn inline(token: &str) -> Value {
        json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{
            "request":SEARCH_REQUEST, "token":token
        }}}})
    }

    #[test]
    fn inline_and_append_search_continue_after_a_full_page_without_duplicates() {
        for key in ["onResponseReceivedActions", "onResponseReceivedEndpoints"] {
            let pages = Pages::default();
            let mut first_page = first(0, 24, None);
            first_page["contents"]["sectionListRenderer"]["contents"][0][SHELF]["contents"]
                .as_array_mut()
                .unwrap()
                .push(inline("more"));
            let first_items = pages
                .fetch("q", 0, SearchFilter::Songs, |_, cursor| {
                    assert!(cursor.is_none());
                    Ok(first_page.take())
                })
                .unwrap()
                .items
                .unwrap();
            assert_eq!(first_items.len(), 20);
            let mut calls = Vec::new();
            let second = pages.fetch("q", 20, SearchFilter::Songs, |_, cursor| {
                calls.push(cursor.unwrap().to_string());
                match cursor {
                    Some("more") => {
                        let mut rows: Vec<_> = (23..33).map(song).collect();
                        rows.push(inline("tail"));
                        Ok(json!({(key):[{"appendContinuationItemsAction":{"continuationItems":rows}}]}))
                    }
                    Some("tail") => Ok(json!({"continuationContents":{"musicShelfContinuation":shelf(32,37,Some("more"))}})),
                    _ => panic!("unexpected continuation"),
                }
            }).unwrap().items.unwrap();
            assert_eq!(calls, ["more", "tail"]);
            assert_eq!(second.len(), 17);
            for (i, row) in second.iter().enumerate() {
                assert_eq!(row.id.as_deref(), Some(format!("id{}", i + 20).as_str()));
            }
        }
    }

    #[test]
    fn search_section_continuation_keeps_the_selected_shelf() {
        let mut initial = first(0, 2, None);
        initial["contents"]["sectionListRenderer"]["contents"]
            .as_array_mut()
            .unwrap()
            .push(inline("more"));
        let mut unrelated = shelf(77, 80, Some("wrong"));
        unrelated["title"]["runs"][0]["text"] = json!("Other");
        let page = Pages::default().fetch("q", 0, SearchFilter::Songs, |_, cursor| {
            match cursor {
                None => Ok(initial.take()),
                Some("more") => Ok(json!({"continuationContents":{"sectionListContinuation":{
                    "contents":[{"musicShelfRenderer":unrelated},{"musicShelfRenderer":shelf(2, 4, None)},inline("last")]
                }}})),
                Some("last") => Ok(json!({"continuationContents":{"sectionListContinuation":{}}})),
                _ => panic!("unrelated section"),
            }
        }).unwrap().items.unwrap();
        assert_eq!(page.len(), 4);
        assert_eq!(page[3].id.as_deref(), Some("id3"));
    }

    #[test]
    fn malformed_search_continuations_are_never_followed() {
        let wrong = json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{
            "request":"CONTINUATION_REQUEST_TYPE_BROWSE","token":"x"
        }}}});
        for page in [
            json!({"continuationContents":{"musicShelfContinuation":{"contents":[wrong]}}}),
            json!({"continuationContents":{"musicShelfContinuation":{"contents":[inline("x"),song(8)]}}}),
            json!({"continuationContents":{"musicShelfContinuation":{"contents":[inline("x")],
                "continuations":[{"nextContinuationData":{"continuation":"other"}}]}}}),
            json!({"continuationContents":{"musicShelfContinuation":{},"sectionListContinuation":{}}}),
            json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":[inline(&"a".repeat(8193))]}}]}),
            json!({"onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{"continuationItems":[song(2)]}}],"continuationContents":{"musicShelfContinuation":{}}}),
        ] {
            let result =
                Pages::default().fetch("q", 0, SearchFilter::Songs, |_, cursor| match cursor {
                    None => Ok(first(0, 1, Some("more"))),
                    Some("more") => Ok(page.clone()),
                    _ => panic!("invalid continuation was followed"),
                });
            assert!(matches!(result, Err(Failure::Format)));
        }
    }

    #[test]
    fn filter_accepts_user_uploads_but_no_grey_or_podcast_results() {
        let mut item = song(9);
        let data = &mut item[FLAT];
        data["onTap"] = json!({"watchEndpoint":{"videoId":"id9"}});
        data["navigationEndpoint"] = json!({"watchEndpoint":{"videoId":"id9","watchEndpointMusicSupportedConfigs":{"watchEndpointMusicConfig":{"musicVideoType":"MUSIC_VIDEO_TYPE_UGC"}}}});
        assert_eq!(
            row(data, false, None).unwrap().result_type.as_deref(),
            Some("video")
        );
        assert!(row(data, false, Some(SearchFilter::Songs)).is_some());
        assert!(row(data, false, Some(SearchFilter::Artists)).is_none());
        data["navigationEndpoint"]["watchEndpoint"]["watchEndpointMusicSupportedConfigs"]
            ["watchEndpointMusicConfig"]["musicVideoType"] =
            json!("MUSIC_VIDEO_TYPE_PODCAST_EPISODE");
        assert!(row(data, false, Some(SearchFilter::Songs)).is_none());
        data["navigationEndpoint"] = json!({"browseEndpoint":{"browseId":"VLPLone"}});
        data["musicItemRendererDisplayPolicy"] =
            json!("MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT");
        assert!(row(data, false, None).is_none());
    }

    #[test]
    fn mixed_localized_top_metadata_and_limits() {
        let mut doc = first(0, 20, None);
        let sections = doc["contents"]["sectionListRenderer"]["contents"]
            .as_array_mut()
            .unwrap();
        sections.push(json!({"musicCardShelfRenderer":{"title":{"runs":[{"text":"Top"}]},"onTap":{"watchEndpoint":{"videoId":"today"}},
            "header":{"musicCardShelfHeaderBasicRenderer":{"title":{"runs":[{"text":"Лучшее"}]}}}}}));
        let mut album = song(9);
        album[FLAT]["navigationEndpoint"] = json!({"browseEndpoint":{"browseId":"MPREb1"}});
        album[FLAT]["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]["text"]
            ["runs"][0]["text"] = json!("Record");
        sections.push(json!({"itemSectionRenderer":{"contents":[{"didYouMeanRenderer":{"correctedQuery":{"runs":[{"text":"One "},{"text":"two"}]}}},album]}}));
        let res = all("one", |body| {
            assert_eq!(body, json!({"query":"one"}));
            Ok(doc)
        })
        .unwrap()
        .native_search
        .unwrap()
        .parse();
        assert_eq!(res.tracks.len(), 12);
        assert!(res.top.is_some());
        assert_eq!(res.correction.as_deref(), Some("One two"));
        assert_eq!(res.albums.len(), 1);
        assert_eq!(res.tracks[0].artist, "Group");
        assert_eq!(res.tracks[0].album.as_deref(), Some("Record"));
        assert_eq!(res.tracks[0].duration.as_deref(), Some("2:34"));
    }

    #[test]
    fn cursor_tail_spelling_duplicates_and_repeat_guard() {
        let pages = Pages::default();
        let mut calls = 0;
        let mut send = |body: Value, cursor: Option<&str>| {
            calls += 1;
            assert_eq!(body["params"], "EgWKAQIIAWoMEA4QChADEAQQCRAF");
            if let Some(cursor) = cursor {
                assert_eq!(cursor, "a+");
                return Ok(
                    json!({"continuationContents":{"musicShelfContinuation":shelf(22,41,Some("a+"))}}),
                );
            }
            let mut doc = first(0, 24, Some("a+"));
            doc["contents"]["sectionListRenderer"]["contents"]
                .as_array_mut()
                .unwrap()
                .insert(
                    0,
                    json!({"itemSectionRenderer":{"contents":[{"didYouMeanRenderer":{}}]}}),
                );
            Ok(doc)
        };
        for (start, count) in [(0, 20), (20, 20), (40, 1)] {
            let response = pages
                .fetch("abc", start, SearchFilter::Songs, &mut send)
                .unwrap();
            let rows = response.items.unwrap();
            assert_eq!(rows.len(), count);
            for (i, row) in rows.iter().enumerate() {
                assert_eq!(row.id, Some(format!("id{}", start + i)));
            }
        }
        assert_eq!(calls, 2);
    }

    #[test]
    fn different_query_or_account_never_inherits_a_cursor() {
        let pages = Pages::default();
        pages
            .fetch("abc", 0, SearchFilter::Songs, |_, _| {
                Ok(first(0, 20, Some("private")))
            })
            .unwrap();
        for (p, q) in [(&Pages::default(), "abc"), (&pages, "def")] {
            let next = p
                .fetch(q, 20, SearchFilter::Songs, |body, cursor| {
                    assert_eq!(cursor, None);
                    assert_eq!(body["query"], q);
                    Ok(first(100, 125, None))
                })
                .unwrap();
            assert_eq!(next.items.unwrap()[0].id.as_deref(), Some("id120"));
        }
    }

    #[test]
    fn late_response_cannot_overwrite_a_newer_search() {
        let pages = Pages::default();
        pages
            .fetch("q", 0, SearchFilter::Songs, |_, _| {
                pages
                    .fetch("q", 0, SearchFilter::Songs, |_, _| {
                        Ok(first(100, 125, None))
                    })
                    .unwrap();
                Ok(first(0, 25, None))
            })
            .unwrap();
        pages
            .fetch("q", 0, SearchFilter::Albums, |_, _| Ok(first(0, 0, None)))
            .unwrap();
        let reply = pages
            .fetch("q", 20, SearchFilter::Songs, |_, _| panic!("lost cursor"))
            .unwrap();
        assert_eq!(reply.items.unwrap()[0].id.as_deref(), Some("id120"));
    }

    #[test]
    fn search_resume_before_first_full_page_or_requested_offset() {
        for offset in [0, 20] {
            let pages = Pages::default();
            let stopped = pages.fetch("t", offset, SearchFilter::Songs, |_, cursor| {
                if cursor.is_none() {
                    Ok(first(0, 7, Some("retry")))
                } else {
                    Err(Failure::Stop("rate_limited".into()))
                }
            });
            assert!(matches!(stopped, Err(Failure::Stop(_))));
            let items = pages
                .fetch("t", offset, SearchFilter::Songs, |_, cursor| {
                    assert_eq!(cursor, Some("retry"));
                    Ok(json!({"continuationContents":{"musicShelfContinuation":shelf(7,25,None)}}))
                })
                .unwrap()
                .items
                .unwrap();
            assert_eq!(items.len(), (25 - offset).min(PAGE_SIZE));
            assert_eq!(items[0].id.as_deref(), Some(format!("id{offset}").as_str()));
        }
    }

    #[test]
    fn unrelated_sections_cannot_add_items_or_set_the_next_cursor() {
        let mut initial = first(0, 3, Some("next"));
        initial["contents"]["sectionListRenderer"]["contents"]
            .as_array_mut()
            .unwrap()
            .push(json!({"itemSectionRenderer":{"contents":[song(91),inline("wrong")]}}));
        let items=Pages::default().fetch("t",0,SearchFilter::Songs,|_,cursor|{
            match cursor {
                None=>Ok(initial.take()),
                Some("next")=>Ok(json!({"continuationContents":{"sectionListContinuation":{
                    "contents":[{"musicShelfRenderer":{"title":{"simpleText":"Other"},"contents":[song(80)]}},inline("wrong")]
                }}})),
                _=>panic!("unrelated continuation"),
            }
        }).unwrap().items.unwrap();
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn failed_continuation_can_resume_with_unseen_tail() {
        let pages = Pages::default();
        pages
            .fetch("a", 0, SearchFilter::Songs, |_, _| {
                Ok(first(0, 27, Some("resume")))
            })
            .unwrap();
        let err = pages.fetch("a", 20, SearchFilter::Songs, |_, _| {
            Err(Failure::Stop("rate_limited".into()))
        });
        assert!(matches!(err, Err(Failure::Stop(_))));
        let page = pages
            .fetch("a", 20, SearchFilter::Songs, |_, cursor| {
                assert_eq!(cursor, Some("resume"));
                Ok(json!({"continuationContents":{"musicShelfContinuation":{}}}))
            })
            .unwrap();
        let items = page.items.unwrap();
        assert_eq!(items.len(), 7);
        assert_eq!(items[0].id.as_deref(), Some("id20"));
    }

    #[test]
    fn unknown_shapes_fall_back_but_rate_limits_do_not() {
        assert!(matches!(
            all("query", |_| Ok(json!({"contents":{}}))),
            Err(Failure::Format)
        ));
        let pages = Pages::default();
        let result = pages.fetch("q", 0, SearchFilter::Songs, |_, cursor| {
            if cursor.is_none() {
                Ok(first(0, 1, Some("next")))
            } else {
                Err(Failure::Stop("rate_limited".into()))
            }
        });
        assert!(matches!(result,Err(Failure::Stop(msg)) if msg=="rate_limited"));
        assert!(matches!(
            pages.fetch("a", 0, SearchFilter::Albums, |_, _| Ok(first(
                0,
                0,
                Some("\n")
            ))),
            Err(Failure::Format)
        ));
    }
}
