use std::collections::HashMap;

use serde_json::Value;

use super::super::{youtube_video_id, Row};

const ITEM: &str = "musicResponsiveListItemRenderer";
const FLEX: &str = "musicResponsiveListItemFlexColumnRenderer";
const FIXED: &str = "musicResponsiveListItemFixedColumnRenderer";
const INVALID_COLUMNS: &str = "Missing Liked Songs flex columns";
const INVALID_ID: &str = "Missing Liked Songs track ID";

type Artists<'a> = HashMap<String, &'a str>;

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn runs(column: &Value) -> &[Value] {
    column[FLEX]["text"]["runs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn browse_id(run: &Value) -> Option<&str> {
    nonempty(&run["navigationEndpoint"]["browseEndpoint"]["browseId"])
}

fn album_id(id: &str) -> bool {
    id.starts_with("MPRE") || id.contains("release_detail")
}

fn remember<'a>(cache: &mut Artists<'a>, name: &str, id: &'a str) {
    let name = name.trim().to_lowercase();
    if !name.is_empty() {
        cache.insert(name, id);
    }
}

fn word_separator(name: &str) -> impl Iterator<Item = &str> {
    fn is_word(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }

    let mut start = 0;
    let mut chars = name.char_indices().peekable();
    std::iter::from_fn(move || {
        while let Some((at, ch)) = chars.next() {
            if matches!(ch, ',' | ';' | '&') {
                let part = &name[start..at];
                start = at + ch.len_utf8();
                return Some(part);
            }
            if !is_word(ch) || name[..at].chars().next_back().is_some_and(is_word) {
                continue;
            }
            let mut end = at + ch.len_utf8();
            while let Some(&(offset, next)) = chars.peek().filter(|(_, c)| is_word(*c)) {
                chars.next();
                end = offset + next.len_utf8();
            }
            let word = &name[at..end];
            if word.eq_ignore_ascii_case("and") || matches!(word, "и" | "И") {
                let part = &name[start..at];
                start = end;
                return Some(part);
            }
        }
        let remainder = name.get(start..)?;
        start = name.len() + 1;
        Some(remainder)
    })
}

fn artist_names<'a>(
    selected: &'a [Value],
    cache: &mut Artists<'a>,
) -> (Vec<Option<String>>, Vec<Option<String>>) {
    let mut names = Vec::new();
    let mut ids = Vec::new();
    for run in selected.iter().step_by(2) {
        let Some(name) = nonempty(&run["text"]) else {
            continue;
        };
        if let Some(id) = browse_id(run) {
            remember(cache, name, id);
            names.push(Some(name.into()));
            ids.push(Some(id.into()));
            continue;
        }
        let parts: Vec<_> = word_separator(name)
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();
        let parts = if parts.len() > 1 { parts } else { vec![name] };
        for part in parts {
            names.push(Some(part.into()));
            ids.push(
                cache
                    .get(&part.trim().to_lowercase())
                    .map(|id| (*id).into()),
            );
        }
    }
    (names, ids)
}

fn is_duration(text: &str) -> bool {
    text.contains(':')
        && text
            .split(':')
            .all(|field| !field.is_empty() && field.chars().all(char::is_numeric))
}

fn is_views(text: &str) -> bool {
    let Some(first_digit) = text.find(char::is_numeric) else {
        return false;
    };
    if first_digit == 0 {
        return !text.is_ascii() || text.contains(' ');
    }
    let start = &text[..first_digit];
    !text.bytes().any(|byte| byte.is_ascii_alphabetic())
        && start.chars().any(|ch| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    ':' | '：' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                )
        })
}

fn optional_id(raw: &Value) -> Result<Option<&str>, String> {
    if !raw.is_null() && !raw.is_string() {
        return Err(INVALID_ID.into());
    }
    Ok(nonempty(raw))
}

fn column_run(columns: &[Value], index: usize) -> Option<&Value> {
    runs(columns.get(index)?).first()
}

fn column_text(columns: &[Value], index: Option<usize>) -> Option<&str> {
    nonempty(&column_run(columns, index?)?["text"])
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    LikedPlaylist,
    Playlist,
    Library,
    SavedSongs,
    Album,
}

fn row<'a>(
    data: &'a Value,
    cache: &mut Artists<'a>,
    source: Source,
) -> Result<Option<Row>, String> {
    let available =
        data["musicItemRendererDisplayPolicy"] != "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT";
    let menu = &data["menu"]["menuRenderer"];
    let play = &data["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]
        ["musicPlayButtonRenderer"]["playNavigationEndpoint"];
    let like_button = menu["topLevelButtons"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|button| &button["likeButtonRenderer"])
        .find(|button| button.is_object())
        .unwrap_or(&Value::Null);
    let like_status = nonempty(&like_button["likeStatus"]);
    // В общей медиатеке есть нелайкнутые песни и служебные строки.
    if source == Source::Library && (!available || like_status != Some("LIKE")) {
        return Ok(None);
    }
    let columns = data["flexColumns"].as_array().ok_or(INVALID_COLUMNS)?;
    let mut video = None;
    for item in menu["items"].as_array().into_iter().flatten() {
        let edit = &item["menuServiceItemRenderer"]["serviceEndpoint"]["playlistEditEndpoint"];
        if !edit.is_null() {
            video = optional_id(&edit["actions"][0]["removedVideoId"])?;
        }
    }
    if !play.is_null() {
        video = Some(optional_id(&play["watchEndpoint"]["videoId"])?.ok_or(INVALID_ID)?);
    }

    // У треков альбома первая колонка часто без ссылки, а третья содержит прослушивания.
    let album = source == Source::Album;
    let preset = !available || album;
    let mut title_index = preset.then_some(0);
    let mut artist_index = preset.then_some(1);
    let mut album_index = (!available && !album).then_some(2);
    let mut duration_index = None;
    let mut views_index = None;
    let mut unmatched_index = None;
    let mut channel_index = None;
    for (index, column) in columns.iter().enumerate() {
        let Some(run) = runs(column).first() else {
            continue;
        };
        let endpoint = &run["navigationEndpoint"];
        if endpoint.is_null() {
            if album && index == 0 {
                continue;
            }
            let Some(title) = nonempty(&run["text"]) else {
                continue;
            };
            if is_duration(title) {
                duration_index = Some(index);
            } else if title.chars().count() == 4 && title.chars().all(char::is_numeric) {
                unmatched_index.get_or_insert(index);
            } else if is_views(title) {
                views_index = Some(index);
            } else {
                unmatched_index.get_or_insert(index);
            }
        } else if !endpoint["watchEndpoint"].is_null() {
            title_index = Some(index);
            if video.is_none() {
                video = optional_id(&endpoint["watchEndpoint"]["videoId"])?;
            }
        } else if let Some(browse) = endpoint.get("browseEndpoint") {
            match browse["browseEndpointContextSupportedConfigs"]
                ["browseEndpointContextMusicConfig"]["pageType"]
                .as_str()
            {
                Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_UNKNOWN") => {
                    artist_index = Some(index)
                }
                Some("MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK") => {
                    album_index = Some(index)
                }
                Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => channel_index = Some(index),
                Some("MUSIC_PAGE_TYPE_NON_MUSIC_AUDIO_TRACK_PAGE") => title_index = Some(index),
                Some(_) => (),
                None if album => (),
                None => return Err("Missing Liked Songs column page type".into()),
            }
        }
    }
    let video = match video {
        Some(id) => Some(id),
        None => optional_id(&data["playlistItemData"]["videoId"])?,
    };
    let title = match source {
        Source::LikedPlaylist | Source::Playlist | Source::Album | Source::SavedSongs => {
            column_text(columns, title_index)
                .or_else(|| video.and_then(|_| column_text(columns, Some(0))))
        }
        Source::Library => {
            let Some(title) = column_text(columns, title_index) else {
                return Ok(None);
            };
            Some(title)
        }
    };
    if title == Some("Song deleted")
        || (video.is_none()
            && (!available || matches!(source, Source::Library | Source::SavedSongs)))
    {
        return Ok(None);
    }
    let video = video.filter(|id| youtube_video_id(id)).ok_or(INVALID_ID)?;
    let title = title.ok_or("Missing Liked Songs title")?;

    let artist_index = if album {
        if views_index.is_none()
            && duration_index != Some(2)
            && album_index != Some(2)
            && artist_index != Some(2)
        {
            views_index = Some(2);
        }
        artist_index.filter(|idx| Some(*idx) != views_index && Some(*idx) != duration_index)
    } else {
        artist_index.or(unmatched_index).or(channel_index)
    };
    let artist_runs = artist_index
        .and_then(|i| columns.get(i))
        .map(runs)
        .unwrap_or_default();
    let (artists, artist_ids) = artist_names(artist_runs, cache);
    // У совместного плейлиста между артистом и альбомом стоит длительность.
    if source == Source::Playlist
        && duration_index == Some(2)
        && matches!(album_index, None | Some(2))
    {
        album_index = column_run(columns, 3)
            .filter(|run| run["navigationEndpoint"].is_null())
            .map(|_| 3);
    }
    let album_run = album_index.and_then(|i| column_run(columns, i));
    let fixed = &data["fixedColumns"][0][FIXED]["text"];
    let duration = nonempty(&fixed["simpleText"])
        .or_else(|| nonempty(&fixed["runs"][0]["text"]))
        .or_else(|| column_text(columns, duration_index.filter(|i| *i != 0)));
    let thumb_url = data["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"]
        .as_array()
        .and_then(|list| list.last())
        .and_then(|thumb| nonempty(&thumb["url"]));
    let like_target_id = nonempty(&like_button["target"]["videoId"])
        .or_else(|| nonempty(&data["likeTargetId"]))
        .map(str::trim)
        .filter(|id| *id != video && youtube_video_id(id));
    Ok(Some(Row {
        id: Some(video.into()),
        title: Some(title.to_owned()),
        artists,
        artist_ids,
        album_name: album_run
            .and_then(|run| nonempty(&run["text"]))
            .map(str::to_owned),
        album_id: album_run.and_then(browse_id).map(str::to_owned),
        thumb_url: thumb_url.map(str::to_owned),
        duration: duration.map(|s| Value::String(s.into())),
        views: column_text(columns, views_index).map(|s| Value::String(s.into())),
        is_available: Some(available),
        like_status: like_status.map(str::to_owned),
        like_target_id: like_target_id.map(str::to_owned),
        ..Row::default()
    }))
}

pub(super) fn parse(items: &[Value]) -> Result<Vec<Row>, String> {
    parse_items(items, Source::LikedPlaylist)
}

pub(super) fn parse_playlist(items: &[Value]) -> Result<Vec<Row>, String> {
    parse_items(items, Source::Playlist)
}

pub(super) fn parse_album(items: &[Value]) -> Result<Vec<Row>, String> {
    parse_items(items, Source::Album)
}

pub(super) fn saved_songs(items: &[Value]) -> Result<Vec<Row>, String> {
    parse_items(items, Source::SavedSongs)
}

pub(super) fn parse_library(items: &[Value]) -> Result<Vec<Row>, String> {
    parse_items(items, Source::Library)
}

fn parse_items(items: &[Value], source: Source) -> Result<Vec<Row>, String> {
    // ID артиста может встретиться в соседней строке ниже первого упоминания.
    let mut cache = Artists::new();
    for item in items {
        for column in item[ITEM]["flexColumns"].as_array().into_iter().flatten() {
            for run in runs(column) {
                if let (Some(name), Some(id)) = (nonempty(&run["text"]), browse_id(run)) {
                    if !album_id(id) {
                        remember(&mut cache, name, id);
                    }
                }
            }
        }
    }
    let mut rows = Vec::new();
    for item in items {
        if let Some(data) = item.get(ITEM) {
            rows.extend(row(data, &mut cache, source)?);
        } else if !matches!(source, Source::Library | Source::SavedSongs)
            && item.get("continuationItemRenderer").is_none()
        {
            return Err("Unrecognized Liked Songs row".into());
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn column(runs: Value) -> Value {
        json!({"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":runs}}})
    }

    fn plain(name: &str) -> Value {
        column(json!([{"text":name}]))
    }

    fn browse(name: &str, id: &str, page_type: &str) -> Value {
        column(json!([{"text":name,"navigationEndpoint":{"browseEndpoint":{
            "browseId":id, "browseEndpointContextSupportedConfigs":{"browseEndpointContextMusicConfig":{"pageType":page_type}}
        }}}]))
    }

    fn watch(name: &str, id: &str) -> Value {
        column(json!([{"text":name,"navigationEndpoint":{"watchEndpoint":{"videoId":id}}}]))
    }

    #[test]
    fn library_requires_a_playable_explicit_like_and_a_real_title() {
        let song = json!({ITEM:{
            "flexColumns":[watch("Fixture song", "fixture000D")],
            "overlay":{"musicItemThumbnailOverlayRenderer":{"content":{"musicPlayButtonRenderer":{
                "playNavigationEndpoint":{"watchEndpoint":{"videoId":"fixture000A"}}
            }}}},
            "menu":{"menuRenderer":{"topLevelButtons":[{"likeButtonRenderer":{"likeStatus":"LIKE"}}]}},
            "likeTargetId":"fixture000B"
        }});
        let mut hidden = song.clone();
        hidden[ITEM]["musicItemRendererDisplayPolicy"] =
            json!("MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT");
        let mut plain_title = song.clone();
        plain_title[ITEM]["flexColumns"] = json!([plain("Not a track title")]);
        let mut no_menu = song.clone();
        no_menu[ITEM]["menu"] = Value::Null;
        no_menu[ITEM]["likeStatus"] = json!("LIKE");
        let mut no_play = song.clone();
        no_play[ITEM]["overlay"] = Value::Null;
        no_play[ITEM]["menu"]["menuRenderer"]["topLevelButtons"] = json!([
            null, {"likeButtonRenderer":null},
            {"likeButtonRenderer":{"likeStatus":"LIKE","target":{"videoId":" fixture000Z "}}}
        ]);
        let rows = parse_library(&[no_play]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_deref(), Some("fixture000D"));
        assert_eq!(rows[0].like_target_id.as_deref(), Some("fixture000Z"));
        let rows =
            parse_library(&[json!({"serviceRow":{}}), hidden, no_menu, plain_title, song]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_deref(), Some("fixture000A"));
        assert_eq!(rows[0].like_target_id.as_deref(), Some("fixture000B"));
        assert_eq!(rows[0].like_status.as_deref(), Some("LIKE"));
    }

    #[test]
    fn liked_row_keeps_playable_id_metadata_and_explicit_alias() {
        let response = json!({"musicResponsiveListItemRenderer":{
            "flexColumns":[watch("Fixture song", "fixture000D"), browse("Fixture artist", "UC-fixture", "MUSIC_PAGE_TYPE_ARTIST"),
              browse("Fixture album", "MPRE-fixture", "MUSIC_PAGE_TYPE_ALBUM"), plain("8 views"), plain("9:20")],
            "fixedColumns":[{"musicResponsiveListItemFixedColumnRenderer":{"text":{"simpleText":"2:03"}}}],
            "thumbnail":{"musicThumbnailRenderer":{"thumbnail":{"thumbnails":[{"url":"https://fixture.invalid/tiny"},{"url":"https://fixture.invalid/large"}]}}},
            "overlay":{"musicItemThumbnailOverlayRenderer":{"content":{"musicPlayButtonRenderer":{"playNavigationEndpoint":{"watchEndpoint":{"videoId":"fixture000A"}}}}}},
            "playlistItemData":{"videoId":"fixture000C"},
            "menu":{"menuRenderer":{
                "items":[{"menuServiceItemRenderer":{"serviceEndpoint":{"playlistEditEndpoint":{"actions":[{"removedVideoId":"fixture000B"}]}}}}],
                "topLevelButtons":[{"likeButtonRenderer":{"likeStatus":"LIKE"}}]
            }},
            "likeTargetId":"fixture000B"
        }});
        let rows = parse(&[response]).unwrap();
        let row = &rows[0];
        assert_eq!(row.id.as_deref(), Some("fixture000A"));
        assert_eq!(row.like_target_id.as_deref(), Some("fixture000B"));
        assert_eq!(row.like_status.as_deref(), Some("LIKE"));
        assert_eq!(row.title.as_deref(), Some("Fixture song"));
        assert_eq!(row.artists, [Some("Fixture artist".into())]);
        assert_eq!(row.artist_ids, [Some("UC-fixture".into())]);
        assert_eq!(row.album_name.as_deref(), Some("Fixture album"));
        assert_eq!(row.album_id.as_deref(), Some("MPRE-fixture"));
        assert_eq!(row.views, Some(json!("8 views")));
        assert_eq!(row.duration, Some(json!("2:03")));
        assert_eq!(
            row.thumb_url.as_deref(),
            Some("https://fixture.invalid/large")
        );
        assert_eq!(row.is_available, Some(true));
    }

    #[test]
    fn artist_cache_resolves_names_from_later_rows_and_ignores_album_ids() {
        let items = [
            json!({"musicResponsiveListItemRenderer":{
                "flexColumns":[watch("Fixture song", "fixture000A"), plain("Artist A AND Artist B, Artist C")]
            }}),
            json!({"musicResponsiveListItemRenderer":{
                "flexColumns":[watch("Another", "fixture000B"), browse("artist b", "UC-fixture-b", "MUSIC_PAGE_TYPE_ARTIST"),
                               browse("Artist C", "MPRE-fixture-c", "MUSIC_PAGE_TYPE_ALBUM")]
            }}),
            json!({"musicResponsiveListItemRenderer":{
                "flexColumns":[watch("Third", "fixture000C"), browse("Artist A", "UC-fixture-a", "MUSIC_PAGE_TYPE_ARTIST")]
            }}),
        ];
        let rows = parse(&items).unwrap();
        assert_eq!(
            rows[0].artists,
            [
                Some("Artist A".into()),
                Some("Artist B".into()),
                Some("Artist C".into())
            ]
        );
        assert_eq!(
            rows[0].artist_ids,
            [
                Some("UC-fixture-a".into()),
                Some("UC-fixture-b".into()),
                None
            ]
        );
    }

    #[test]
    fn counts_skipped_rows_without_hiding_disabled_tracks_with_an_id() {
        let items = [
            json!({"musicResponsiveListItemRenderer":{
                "musicItemRendererDisplayPolicy":"MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT",
                "flexColumns":[plain("Unavailable with ID"), plain("Fixture artist")],
                "menu":{"menuRenderer":{
                    "items":[{"menuServiceItemRenderer":{"serviceEndpoint":{"playlistEditEndpoint":{"actions":[{"removedVideoId":"fixture000A"}]}}}}]
                }}
            }}),
            json!({"musicResponsiveListItemRenderer":{
                "musicItemRendererDisplayPolicy":"MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT",
                "flexColumns":[plain("Unavailable without ID"), plain("Fixture artist")]
            }}),
            json!({"musicResponsiveListItemRenderer":{"flexColumns":[watch("Song deleted", "fixture000B")]}}),
            json!({"continuationItemRenderer":{}}),
            json!({"musicResponsiveListItemRenderer":{
                "playlistItemData":{"videoId":"fixture000C"},
                "flexColumns":[plain("Title without watch endpoint"), plain("4:50")]
            }}),
        ];
        let rows = parse(&items).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id.as_deref(), Some("fixture000A"));
        assert_eq!(rows[0].is_available, Some(false));
        assert_eq!(rows[0].like_target_id, None);
        assert_eq!(
            rows[1].title.as_deref(),
            Some("Title without watch endpoint")
        );
        assert_eq!(rows[1].duration, Some(json!("4:50")));
    }

    #[test]
    fn malformed_available_row_returns_an_error_for_the_whole_page() {
        for broken in [
            json!({"musicResponsiveListItemRenderer":{"flexColumns":[plain("Missing ID")]}}),
            json!({"musicResponsiveListItemRenderer":{"flexColumns":[watch("Unknown","bad-id")]}}),
            json!({"musicResponsiveListItemRenderer":{"flexColumns":[plain("Wrong ID type")],"playlistItemData":{"videoId":7}}}),
        ] {
            let first = json!({"musicResponsiveListItemRenderer":{"flexColumns":[watch("Fixture song", "fixture000A")]}});
            assert_eq!(parse(&[first, broken]).err().as_deref(), Some(INVALID_ID));
        }
    }
}
