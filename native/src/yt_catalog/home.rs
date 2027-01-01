use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};

use super::super::{youtube_video_id, HomeItemRow, Reply, SectionRow};
use super::Failure;

const CAROUSEL: &str = "musicCarouselShelfRenderer";
const CARD: &str = "musicTwoRowItemRenderer";
const FLAT: &str = "musicResponsiveListItemRenderer";
const FLEX: &str = "musicResponsiveListItemFlexColumnRenderer";

pub(super) fn fetch(
    continuation: bool,
    mut browse: impl FnMut(Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let doc = browse(json!({"browseId": "FEmusic_home"}))?;
    let (list, key) = if continuation {
        if let Some(action) = super::shelf::appended(&doc).map_err(|_| Failure::Format)? {
            (action, "continuationItems")
        } else {
            (
                &doc["continuationContents"]["sectionListContinuation"],
                "contents",
            )
        }
    } else {
        (
            &doc["contents"]["singleColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]
                ["content"]["sectionListRenderer"],
            "contents",
        )
    };
    let (rows, cursor) =
        if continuation && super::shelf::is_empty_terminal_continuation(list, key) {
            (&[][..], None)
        } else {
            super::shelf::page_rows(list, key, super::shelf::BROWSE_REQUEST)?
        };
    let mut sections = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(value) = section(row)? {
            sections.push(value);
        }
    }
    Ok(Reply {
        status: Some("ok".into()),
        sections: Some(sections),
        continuation: cursor.map(str::to_owned),
        ..Reply::default()
    })
}

pub(super) fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.trim().is_empty())
}

pub(super) fn first_cursor(value: &Value) -> Result<Option<&str>, Failure> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(first) = value.as_array().ok_or(Failure::Format)?.first() else {
        return Ok(None);
    };
    let cursor = text(&first["nextContinuationData"]["continuation"])
        .or_else(|| text(&first["reloadContinuationData"]["continuation"]))
        .filter(|value| value.len() <= 8192 && !value.chars().any(char::is_control))
        .ok_or(Failure::Format)?;
    Ok(Some(cursor))
}

pub(super) fn runs(value: &Value) -> &[Value] {
    value["runs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub(super) fn browse_id(endpoint: &Value) -> Option<&str> {
    text(&endpoint["browseEndpoint"]["browseId"])
}

pub(super) fn play_endpoint(card: &Value) -> &Value {
    &card["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]
        ["playNavigationEndpoint"]
}

fn home_role(kind: &str, shelf: &Value, items: &[Value]) -> Option<&'static str> {
    if kind != CAROUSEL {
        return None;
    }
    let header = &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"];
    let more = &header["moreContentButton"]["buttonRenderer"]["navigationEndpoint"];
    let title = &header["title"]["runs"][0]["navigationEndpoint"];
    if [browse_id(title), browse_id(more)].contains(&Some("FEmusic_listen_again")) {
        return Some("listen-again");
    }
    let watch = &more["watchEndpoint"];
    let params = text(&watch["params"]).filter(|raw| raw.len() <= 8192)?;
    if items.len() < 2 {
        return None;
    }
    let unescaped = percent_encoding::percent_decode_str(params)
        .decode_utf8()
        .ok()?;
    let payload = URL_SAFE_NO_PAD
        .decode(unescaped.trim_end_matches('='))
        .ok()?;
    let seeds: Vec<_> = payload
        .windows(13)
        .filter_map(|window| {
            if window[..2] != [0x2a, 0x0b] {
                return None;
            }
            std::str::from_utf8(&window[2..])
                .ok()
                .filter(|id| youtube_video_id(id))
        })
        .collect();
    if seeds.len() != items.len() || seeds.first().copied() != text(&watch["videoId"]) {
        return None;
    }
    seeds
        .iter()
        .zip(items)
        .all(|(seed, item)| {
            let play = &play_endpoint(&item[FLAT])["watchEndpoint"];
            text(&play["videoId"]) == Some(*seed)
                && text(&play["playlistId"]).and_then(|id| id.strip_prefix("RDAMVM")) == Some(*seed)
        })
        .then_some("quick-picks")
}

fn section(row: &Value) -> Result<Option<SectionRow>, Failure> {
    let map = row.as_object().ok_or(Failure::Format)?;
    if map.len() != 1 {
        return Err(Failure::Format);
    }
    let (kind, shelf) = map.iter().next().ok_or(Failure::Format)?;
    let Some(raw) = shelf.get("contents") else {
        return match kind.as_str() {
            CAROUSEL | "musicShelfRenderer" | "musicImmersiveCarouselShelfRenderer" => {
                Err(Failure::Format)
            }
            _ => Ok(None),
        };
    };
    let items = raw.as_array().ok_or(Failure::Format)?;
    let header = &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"];
    let title = text(&header["title"]["runs"][0]["text"])
        .or_else(|| text(&header["strapline"]["runs"][0]["text"]));
    let mut formatted = Vec::new();
    let mut types = Vec::new();
    for item in items {
        if let Some((kind, value)) = card(item)? {
            if !types.contains(&kind) {
                types.push(kind);
            }
            formatted.push(value);
        }
    }
    if formatted.is_empty() {
        return Ok(None);
    }
    let category = match types.as_slice() {
        [kind] => *kind,
        types if types.len() == 2 && types.contains(&"artist") => "artist",
        _ => "mixed",
    };
    Ok(Some(SectionRow {
        title: title.map(str::to_owned),
        category: Some(category.into()),
        home_role: home_role(kind, shelf, items).map(str::to_owned),
        items: formatted,
    }))
}

pub(super) fn thumbnail(card: &Value, flat: bool) -> &str {
    let key = if flat {
        "thumbnail"
    } else {
        "thumbnailRenderer"
    };
    card[key]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|image| {
            let url = text(&image["url"])?;
            let dimension = |key| image[key].as_u64().unwrap_or_default();
            Some((url, dimension("width").min(dimension("height"))))
        })
        .max_by_key(|(_, edge)| *edge)
        .map_or("", |(url, _)| url)
}

#[derive(Default)]
pub(super) struct Menu<'a> {
    pub(super) pin: Option<&'a str>,
    pub(super) unpin: Option<&'a str>,
    pub(super) not_interested: Option<&'a str>,
    pub(super) album: Option<&'a str>,
    pub(super) playlist: Option<&'a str>,
    pub(super) pinned: bool,
}

fn feedback_token(value: &Value) -> Option<&str> {
    value["feedbackEndpoint"]["feedbackToken"]
        .as_str()
        .filter(|token| !token.is_empty())
}

pub(super) fn menu(card: &Value) -> Menu<'_> {
    menu_items(
        card["menu"]["menuRenderer"]["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
    )
}

pub(super) fn menu_items(items: &[Value]) -> Menu<'_> {
    let mut result = Menu::default();
    for item in items {
        if let Some(service) = item.get("menuServiceItemRenderer") {
            if service["icon"]["iconType"] == "NOT_INTERESTED" {
                result.not_interested = feedback_token(&service["serviceEndpoint"]);
            }
        } else if let Some(toggle) = item.get("toggleMenuServiceItemRenderer") {
            let default = text(&toggle["defaultIcon"]["iconType"]);
            let toggled = text(&toggle["toggledIcon"]["iconType"]);
            let normal = feedback_token(&toggle["defaultServiceEndpoint"]);
            let alternate = feedback_token(&toggle["toggledServiceEndpoint"]);
            if default == Some("KEEP") {
                result.pinned = false;
                (result.pin, result.unpin) = (normal, alternate);
            } else if default == Some("KEEP_OFF") || toggled == Some("KEEP") {
                result.pinned = true;
                (result.pin, result.unpin) = (alternate, normal);
            }
        } else if let Some(navigation) = item.get("menuNavigationItemRenderer") {
            if let Some(id) = browse_id(&navigation["navigationEndpoint"]) {
                if id.starts_with("MPREb") {
                    result.album = Some(id);
                } else if id.starts_with("PL") || id.starts_with("VL") {
                    result.playlist = Some(id);
                }
            }
        }
    }
    result
}

fn separator(text: &str) -> bool {
    matches!(text.trim(), "" | "•" | "/" | "&" | "," | "·")
}

fn is_duration(text: &str) -> bool {
    text.contains(':')
        && text
            .split(':')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn views(text: &str) -> Option<&str> {
    let text = if text.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        text
    } else if text.chars().all(|ch| !ch.is_ascii_alphabetic()) {
        text.trim_start_matches(|ch: char| !ch.is_numeric())
    } else {
        return None;
    };
    let first = text.chars().next()?;
    if !first.is_numeric() || (text.is_ascii() && !text.contains(' ')) {
        return None;
    }
    let word = text.split(' ').next()?;
    Some(
        word.match_indices('\u{a0}')
            .nth(1)
            .map_or(word, |(at, _)| &word[..at]),
    )
}

fn maybe_type_spec(runs: &[Value]) -> bool {
    if runs.len() <= 2 || runs[0].get("navigationEndpoint").is_some() || runs[1]["text"] != " • "
    {
        return false;
    }
    let label = text(&runs[0]["text"]).unwrap_or_default();
    let next = browse_id(&runs[2]["navigationEndpoint"]);
    !is_duration(label)
        && !label.bytes().all(|ch| ch.is_ascii_digit())
        && views(label).is_none()
        && !next.is_some_and(|id| id.starts_with("MPRE") || id.contains("release_detail"))
}

#[derive(Default)]
pub(super) struct SongMeta<'a> {
    pub(super) artists: Vec<(&'a str, Option<&'a str>)>,
    pub(super) album: Option<&'a str>,
    pub(super) album_name: Option<&'a str>,
    pub(super) duration: Option<&'a str>,
    pub(super) year: Option<&'a str>,
    views: Option<&'a str>,
}

pub(super) fn song_meta(mut items: &[Value]) -> SongMeta<'_> {
    if maybe_type_spec(items) {
        items = &items[2..];
    }
    let mut result = SongMeta::default();
    for run in items {
        let Some(label) = text(&run["text"]).filter(|value| !separator(value)) else {
            continue;
        };
        let id = browse_id(&run["navigationEndpoint"]);
        if id.is_some_and(|id| id.starts_with("MPRE") || id.contains("release_detail")) {
            result.album = id;
            result.album_name = Some(label);
        } else if run.get("navigationEndpoint").is_some() {
            result.artists.push((label, id));
        } else if is_duration(label) {
            result.duration = Some(label);
        } else if label.len() == 4 && label.bytes().all(|ch| ch.is_ascii_digit()) {
            result.year = Some(label);
        } else if let Some(count) = views(label) {
            result.views = Some(count);
        } else if result.views.is_none()
            && result.year.is_none()
            && result.album.is_none()
            && result.duration.is_none()
        {
            result.artists.push((label, id));
        }
    }
    result
}

fn plain_artists(subtitle: &[Value]) -> Vec<(&str, Option<&str>)> {
    subtitle
        .iter()
        .filter_map(|run| {
            let label = text(&run["text"])?.trim();
            if separator(label)
                || label.chars().all(char::is_numeric)
                || matches!(
                    label.to_lowercase().as_str(),
                    "album" | "single" | "ep" | "альбом" | "сингл" | "песня" | "video" | "playlist"
                )
            {
                return None;
            }
            Some((label, browse_id(&run["navigationEndpoint"])))
        })
        .collect()
}

fn card(item: &Value) -> Result<Option<(&'static str, HomeItemRow)>, Failure> {
    if let Some(data) = item.get(CARD) {
        return two_row(data);
    }
    if let Some(data) = item.get(FLAT) {
        return flat_row(data);
    }
    if [
        "musicMultiRowListItemRenderer",
        "musicNavigationButtonRenderer",
        "musicMessageRenderer",
        "continuationItemRenderer",
    ]
    .iter()
    .any(|key| item.get(*key).is_some())
    {
        // Python пропускает служебные карточки и не выводит подкасты в этих секциях.
        return Ok(None);
    }
    Err(Failure::Format)
}

fn base_card(
    id: &str,
    kind: &str,
    display: &str,
    title: &str,
    image: &str,
    menu: &Menu<'_>,
) -> HomeItemRow {
    HomeItemRow {
        id: Some(id.into()),
        item_type: Some(kind.into()),
        display_type: Some(display.into()),
        title: Some(title.into()),
        thumb_url: Some(image.into()),
        menu_tokens: Some(json!({
            "pin":menu.pin,"unpin":menu.unpin,"notInterested":menu.not_interested
        })),
        is_pinned: Some(menu.pinned),
        ..HomeItemRow::default()
    }
}

fn add_artists(card: &mut HomeItemRow, artists: Vec<(&str, Option<&str>)>) {
    (card.artists, card.artist_ids) = artists
        .into_iter()
        .map(|(name, id)| (Some(name.to_owned()), id.map(str::to_owned)))
        .unzip();
}

fn song_card(
    title: &str,
    video: &str,
    playlist: Option<&str>,
    subtitle: &[Value],
    raw: &Value,
    flat: bool,
) -> (&'static str, HomeItemRow) {
    let actions = menu(raw);
    let mut card = base_card(video, "song", "Song", title, thumbnail(raw, flat), &actions);
    let meta = song_meta(subtitle);
    card.video_id = Some(video.into());
    card.playlist_id = actions.playlist.or(playlist).map(str::to_owned);
    card.album_id = actions.album.or(meta.album).map(str::to_owned);
    card.duration = meta.duration.map(|value| Value::String(value.into()));
    card.views = meta.views.map(|value| Value::String(value.into()));
    card.year = meta.year.map(|value| Value::String(value.into()));
    let artists = if !flat && meta.artists.is_empty() {
        plain_artists(subtitle)
    } else {
        meta.artists
    };
    add_artists(&mut card, artists);
    if !flat {
        card.description = Some(description(subtitle));
    }
    ("song", card)
}

fn description(subtitle: &[Value]) -> String {
    subtitle
        .iter()
        .filter_map(|item| item["text"].as_str())
        .collect()
}

fn flat_row(data: &Value) -> Result<Option<(&'static str, HomeItemRow)>, Failure> {
    let columns = data["flexColumns"].as_array().ok_or(Failure::Format)?;
    let first = columns.first().ok_or(Failure::Format)?;
    let run = &first[FLEX]["text"]["runs"][0];
    let play = &play_endpoint(data)["watchEndpoint"];
    let video = text(&run["navigationEndpoint"]["watchEndpoint"]["videoId"])
        .or_else(|| text(&play["videoId"]));
    let Some(video) = video else {
        return Ok(None);
    };
    let title = text(&run["text"]).ok_or(Failure::Format)?;
    let subtitle = columns
        .get(1)
        .map_or(&[] as &[Value], |column| runs(&column[FLEX]["text"]));
    let mut item = song_card(title, video, None, subtitle, data, true);
    if item.1.album_id.is_none() {
        item.1.album_id = columns
            .get(2)
            .and_then(|column| browse_id(&column[FLEX]["text"]["runs"][0]["navigationEndpoint"]))
            .map(str::to_owned);
    }
    Ok(Some(item))
}

fn two_row(data: &Value) -> Result<Option<(&'static str, HomeItemRow)>, Failure> {
    let run = &data["title"]["runs"][0];
    let title = text(&run["text"]);
    let page = &run["navigationEndpoint"]["browseEndpoint"]
        ["browseEndpointContextSupportedConfigs"]["browseEndpointContextMusicConfig"]["pageType"];
    let endpoint = &data["navigationEndpoint"];
    let subtitle = runs(&data["subtitle"]);
    let watch = &endpoint["watchEndpoint"];
    if page.is_null() {
        let playlist = text(&endpoint["watchPlaylistEndpoint"]["playlistId"]);
        if playlist.is_none() {
            let Some(video) = text(&watch["videoId"]) else {
                return Ok(None);
            };
            return Ok(Some(song_card(
                title.ok_or(Failure::Format)?,
                video,
                text(&watch["playlistId"]),
                subtitle,
                data,
                false,
            )));
        }
        return collection_card(data, "playlist", playlist.ok_or(Failure::Format)?, title);
    }
    let kind = match page.as_str() {
        Some("MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK") => "album",
        Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL") => "artist",
        Some("MUSIC_PAGE_TYPE_PLAYLIST") => "playlist",
        Some("MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE") => return Ok(None),
        _ => return Err(Failure::Format),
    };
    let id = browse_id(&run["navigationEndpoint"]).ok_or(Failure::Format)?;
    let id = if kind == "playlist" {
        id.strip_prefix("VL").unwrap_or(id)
    } else {
        id
    };
    collection_card(data, kind, id, title)
}

fn collection_card(
    data: &Value,
    kind: &'static str,
    id: &str,
    title: Option<&str>,
) -> Result<Option<(&'static str, HomeItemRow)>, Failure> {
    let Some(title) = title else {
        return Ok(None);
    };
    let actions = menu(data);
    let subtitle = runs(&data["subtitle"]);
    let label = |index: usize| subtitle.get(index).and_then(|run| text(&run["text"]));
    let numeric = |text: &&str| text.chars().all(char::is_numeric);
    let mut card = match kind {
        "album" => {
            let display = label(0).filter(|label| !numeric(label)).unwrap_or("Album");
            let year = label(0)
                .filter(numeric)
                .or_else(|| label(2).filter(numeric));
            let audio_playlist = text(&play_endpoint(data)["watchEndpoint"]["playlistId"])
                .or_else(|| text(&play_endpoint(data)["watchPlaylistEndpoint"]["playlistId"]))
                .or(actions.playlist)
                .filter(|id| id.starts_with("OLAK"));
            let mut card = base_card(id, kind, display, title, thumbnail(data, false), &actions);
            card.year = year.map(|value| Value::String(value.into()));
            card.audio_playlist_id = audio_playlist.map(str::to_owned);
            card.playlist_id = actions.playlist.map(str::to_owned);
            let mut artists: Vec<_> = subtitle
                .iter()
                .filter(|run| run.get("navigationEndpoint").is_some())
                .filter_map(|run| {
                    Some((text(&run["text"])?, browse_id(&run["navigationEndpoint"])))
                })
                .collect();
            if artists.is_empty() {
                artists = plain_artists(subtitle);
            }
            add_artists(&mut card, artists);
            card
        }
        "playlist" => {
            let id = actions.playlist.unwrap_or(id);
            let mut card = base_card(
                id,
                kind,
                "Playlist",
                title,
                thumbnail(data, false),
                &actions,
            );
            card.playlist_id = Some(id.into());
            add_artists(&mut card, plain_artists(subtitle));
            card
        }
        _ => base_card(id, kind, "Artist", title, thumbnail(data, false), &actions),
    };
    card.description = Some(description(subtitle));
    Ok(Some((kind, card)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(id: &str) -> Value {
        json!({FLAT: {
            "overlay":{"musicItemThumbnailOverlayRenderer":{"content":{
                "musicPlayButtonRenderer":{"playNavigationEndpoint":{"watchEndpoint":{
                    "videoId":id,"playlistId":format!("RDAMVM{id}")
                }}}
            }}},
            "flexColumns":[{FLEX:{"text":{"runs":[{"text":"Fixture Song"}]}}},
                {FLEX:{"text":{"runs":[{"text":"Fixture Artist","navigationEndpoint":{
                    "browseEndpoint":{"browseId":"UCaaaaaaaaaaaaaaaaaaaaaa"}}},
                    {"text":" • "},{"text":"3:12"}]}}}],
            "thumbnail":{"musicThumbnailRenderer":{"thumbnail":{"thumbnails":[
                {"url":"https://i.ytimg.com/fixture-wide","width":640,"height":120},
                {"url":"https://i.ytimg.com/fixture-square","width":360,"height":360}
            ]}}}
        }})
    }

    fn carousel(title: &str, endpoint: Value, contents: Vec<Value>) -> Value {
        json!({CAROUSEL:{"header":{"musicCarouselShelfBasicHeaderRenderer":{
            "title":{"runs":[{"text":title}]},
            "moreContentButton":{"buttonRenderer":{"navigationEndpoint":endpoint}}
        }},"contents":contents}})
    }

    fn initial(contents: Vec<Value>) -> Value {
        json!({"contents":{"singleColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{
            "sectionListRenderer":{"contents":contents,
                "continuations":[{"nextContinuationData":{"continuation":"fixture-home-next"}}]}
        }}}]}}})
    }

    #[test]
    fn role_follows_its_own_shelf_and_browse_consumes_one_page() {
        let ids = ["testSong123", "testSong124"];
        let mut seeds = Vec::new();
        for id in ids {
            seeds.extend([0x2a, 0x0b]);
            seeds.extend(id.as_bytes());
        }
        let watch =
            json!({"watchEndpoint":{"videoId":ids[0],"params":URL_SAFE_NO_PAD.encode(seeds)}});
        let doc = initial(vec![
            carousel(
                "Fixture quick picks",
                watch,
                ids.iter().map(|id| flat(id)).collect(),
            ),
            json!({"musicTastebuilderShelfRenderer":{}}),
            carousel("Fixture ordinary shelf", Value::Null, vec![flat(ids[0])]),
        ]);
        let mut calls = 0;
        let reply = fetch(false, |body| {
            assert_eq!(body, json!({"browseId":"FEmusic_home"}));
            calls += 1;
            Ok(doc.clone())
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(reply.continuation.as_deref(), Some("fixture-home-next"));
        let rows = reply.sections.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].home_role.as_deref(), Some("quick-picks"));
        assert!(rows[1].home_role.is_none());
        assert_eq!(
            rows[0].items[0].artist_ids,
            [Some("UCaaaaaaaaaaaaaaaaaaaaaa".into())]
        );
        assert_eq!(rows[0].items[0].duration, Some(json!("3:12")));
        assert_eq!(
            rows[0].items[0].thumb_url.as_deref(),
            Some("https://i.ytimg.com/fixture-square")
        );
    }

    #[test]
    fn continuation_preserves_album_playlist_and_feedback_metadata() {
        let album = json!({CARD:{
            "title":{"runs":[{"text":"Fixture Album","navigationEndpoint":{"browseEndpoint":{
                "browseId":"MPREb_fixture","browseEndpointContextSupportedConfigs":{
                    "browseEndpointContextMusicConfig":{"pageType":"MUSIC_PAGE_TYPE_ALBUM"}
                }
            }}}]},
            "subtitle":{"runs":[{"text":"Single"},{"text":" • "},{"text":"2024"}]},
            "overlay":{"musicItemThumbnailOverlayRenderer":{"content":{"musicPlayButtonRenderer":{
                "playNavigationEndpoint":{"watchPlaylistEndpoint":{"playlistId":"OLAKfixture"}}
            }}}},
            "menu":{"menuRenderer":{"items":[
                {"menuServiceItemRenderer":{"icon":{"iconType":"NOT_INTERESTED"},
                    "serviceEndpoint":{"feedbackEndpoint":{"feedbackToken":"fixture-hide"}}}},
                {"toggleMenuServiceItemRenderer":{"defaultIcon":{"iconType":"KEEP_OFF"},
                    "defaultServiceEndpoint":{"feedbackEndpoint":{"feedbackToken":"fixture-unpin"}}}}
            ]}}
        }});
        let shelf = carousel(
            "Fixture recent",
            json!({"browseEndpoint":{"browseId":"FEmusic_listen_again"}}),
            vec![album],
        );
        let doc = json!({"continuationContents":{"sectionListContinuation":{"contents":[shelf],
            "continuations":[{"reloadContinuationData":{"continuation":"fixture-home-last"}}]}}});
        let result = fetch(true, |_| Ok(doc.clone())).unwrap();
        assert_eq!(result.continuation.as_deref(), Some("fixture-home-last"));
        let rows = result.sections.unwrap();
        assert_eq!(rows[0].home_role.as_deref(), Some("listen-again"));
        let item = &rows[0].items[0];
        assert_eq!(item.display_type.as_deref(), Some("Single"));
        assert_eq!(item.year, Some(json!("2024")));
        assert_eq!(item.audio_playlist_id.as_deref(), Some("OLAKfixture"));
        assert_eq!(item.is_pinned, Some(true));
        assert_eq!(item.menu_tokens.as_ref().unwrap()["unpin"], "fixture-unpin");
    }

    #[test]
    fn home_pages_can_mix_inline_action_and_legacy_cursors() {
        let inline = json!({"continuationItemRenderer":{"continuationEndpoint":{
            "continuationCommand":{"token":"next+2"}
        }}});
        let shelf = carousel("Home", Value::Null, vec![flat("testSong123")]);
        let mut start = initial(vec![shelf.clone(), inline.clone()]);
        let list = &mut start["contents"]["singleColumnBrowseResultsRenderer"]["tabs"][0]
            ["tabRenderer"]["content"]["sectionListRenderer"];
        list.as_object_mut().unwrap().remove("continuations");
        let reply = fetch(false, |_| Ok(start.clone())).unwrap();
        assert_eq!(reply.sections.unwrap().len(), 1);
        assert_eq!(reply.continuation.as_deref(), Some("next+2"));
        for key in ["onResponseReceivedActions", "onResponseReceivedEndpoints"] {
            for action in [
                json!({"continuationItems":[shelf,inline]}),
                json!({"continuationItems":[shelf],"continuations":[{"reloadContinuationData":{"continuation":"next+2"}}]}),
            ] {
                let doc = json!({key:[{"appendContinuationItemsAction":action}]});
                let reply = fetch(true, |_| Ok(doc.clone())).unwrap();
                assert_eq!(reply.sections.unwrap().len(), 1);
                assert_eq!(reply.continuation.as_deref(), Some("next+2"));
            }
        }
        let doc = json!({"continuationContents":{"sectionListContinuation":{}}});
        let reply = fetch(true, |_| Ok(doc.clone())).unwrap();
        assert!(reply.sections.unwrap().is_empty() && reply.continuation.is_none());
        for rows in [
            vec![inline.clone()],
            vec![inline.clone(), shelf],
            vec![inline.clone(), inline],
        ] {
            let doc = initial(rows);
            assert!(matches!(
                fetch(false, |_| Ok(doc.clone())),
                Err(Failure::Format)
            ));
        }
    }

    #[test]
    fn rejects_wrong_envelope_new_card_shapes_and_malformed_cursor() {
        assert!(matches!(
            fetch(true, |_| Ok(initial(vec![]))),
            Err(Failure::Format)
        ));
        let unknown = initial(vec![carousel(
            "Fixture",
            Value::Null,
            vec![json!({"otherRenderer":{}})],
        )]);
        assert!(matches!(
            fetch(false, |_| Ok(unknown.clone())),
            Err(Failure::Format)
        ));
        let malformed = json!({"continuationContents":{"sectionListContinuation":{
            "contents":[],"continuations":[{}]
        }}});
        assert!(matches!(
            fetch(true, |_| Ok(malformed.clone())),
            Err(Failure::Format)
        ));
        let terminal = json!({"continuationContents":{"sectionListContinuation":{"contents":[]}}});
        let reply = fetch(true, |_| Ok(terminal.clone())).unwrap();
        assert!(reply.sections.unwrap().is_empty() && reply.continuation.is_none());
    }
}
