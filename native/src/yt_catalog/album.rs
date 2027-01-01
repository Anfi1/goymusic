use super::super::{youtube_resource_id, Reply, Row};
use super::home::{browse_id, runs, text, thumbnail};
use super::playlist::{duration, header_menu, run_text};
use super::{liked_item, playlist, shelf, Failure};
use serde_json::{json, Value};
use std::collections::HashSet;

fn append(
    list: shelf::Shelf<'_>,
    reply: &mut Reply,
    tracks: &mut Vec<Row>,
) -> Result<Option<String>, Failure> {
    let rows = liked_item::parse_album(list.items).map_err(|_| Failure::Format)?;
    *reply.unavailable_count.get_or_insert(0) += list.count.saturating_sub(rows.len());
    for mut track in rows {
        track.album_id.clone_from(&reply.id);
        track.album_name.clone_from(&reply.title);
        track.audio_playlist_id.clone_from(&reply.audio_playlist_id);
        if track.thumb_url.is_none() {
            track.thumb_url.clone_from(&reply.thumb_url);
        }
        if track.artists.is_empty() {
            track.artists.clone_from(&reply.artists);
            track.artist_ids.clone_from(&reply.artist_ids);
        }
        tracks.push(track);
    }
    Ok(list.cursor.map(str::to_owned))
}

pub(super) fn fetch(
    id: &str,
    mut browse: impl FnMut(Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    if !id.starts_with("MPRE") || id.len() > 128 || !youtube_resource_id(id) {
        return Err(Failure::Format);
    }
    let body = || json!({"browseId":id});
    let mut tracks = Vec::new();
    let (mut reply, mut cursor, mut legacy) = {
        let doc = browse(body(), None)?;
        let (head, _, list) = playlist::header(&doc, "musicShelfRenderer")?;
        let mut reply = album_header(id, head)?;
        let page = shelf::initial(list).map_err(|_| Failure::Format)?;
        let cursor = append(page, &mut reply, &mut tracks)?;
        (reply, cursor, list["continuations"][0].is_object())
    };
    // Альбом в интерфейсе загружается целиком. Не выдаем неполную вторую страницу за конец списка.
    let mut seen = HashSet::new();
    while let Some(next) = cursor.take() {
        if seen.len() >= 256 || !seen.insert(next.clone()) {
            return Err(Failure::Stop("Invalid album continuation".into()));
        }
        let doc = if legacy {
            browse(body(), Some(&next))?
        } else {
            browse(json!({"continuation":next}), None)?
        };
        let music = &doc["continuationContents"]["musicShelfContinuation"];
        let page = if music.is_object() {
            if shelf::is_empty_terminal_continuation(music, "contents") {
                Ok(shelf::Shelf {
                    items: &[],
                    count: 0,
                    cursor: None,
                })
            } else {
                shelf::initial(music)
            }
        } else {
            shelf::continuation(&doc)
        }
        .map_err(|_| Failure::Stop("Invalid album page".into()))?;
        legacy = music["continuations"][0].is_object()
            || doc["continuationContents"]["musicPlaylistShelfContinuation"]["continuations"][0]
                .is_object();
        cursor = append(page, &mut reply, &mut tracks)
            .map_err(|_| Failure::Stop("Invalid album tracks".into()))?;
    }
    let count = tracks.len() + reply.unavailable_count.unwrap_or_default();
    // Сервис может скрыть недоступные записи, оставив исходное число в шапке.
    reply.unavailable_count = Some(reply.track_count.unwrap_or(count).max(count) - tracks.len());
    reply.track_count = Some(count);
    reply.tracks = Some(tracks);
    Ok(reply)
}
fn album_header(id: &str, head: &Value) -> Result<Reply, Failure> {
    let title = run_text(&head["title"]).ok_or(Failure::Format)?;
    let subtitle = runs(&head["subtitle"]);
    let album_type = subtitle
        .first()
        .filter(|run| run.get("navigationEndpoint").is_none())
        .and_then(|run| text(&run["text"]))
        .map(str::to_owned);
    let fields = if album_type.is_some() {
        &subtitle[1..]
    } else {
        subtitle
    };
    let year = fields
        .iter()
        .rev()
        .filter(|run| run.get("navigationEndpoint").is_none())
        .filter_map(|run| text(&run["text"]))
        .find(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_owned);
    let strap = runs(&head["straplineTextOne"]);
    // Без отдельной строки исполнителей берем подписи до года и счетчиков.
    // Начальная цифра сама по себе не признак счетчика, например у 21 Savage.
    let credits = if strap.is_empty() { fields } else { strap };
    let (artists, artist_ids) = credits
        .iter()
        .take_while(|run| {
            if !strap.is_empty() || run.get("navigationEndpoint").is_some() {
                return true;
            }
            let Some(label) = text(&run["text"]) else {
                return true;
            };
            if Some(label) == year.as_deref() {
                return false;
            }
            if !label.chars().any(|c| c.is_ascii_digit()) {
                return true;
            }
            let lower = label.to_lowercase();
            ![
                " plays",
                " views",
                " songs",
                " tracks",
                "прослуш",
                "просмотр",
                "plays:",
                "views:",
            ]
            .iter()
            .any(|key| lower.contains(key))
        })
        .filter_map(|run| {
            let label = text(&run["text"])?;
            let id = browse_id(&run["navigationEndpoint"]);
            if strap.is_empty()
                && id.is_some_and(|s| !s.starts_with("UC") && !s.starts_with("MPLA"))
            {
                return None;
            }
            if id.is_none() && matches!(label.trim(), "" | "," | "&" | "•" | "and" | "и" | "/") {
                return None;
            }
            Some((Some(label.to_owned()), id.map(str::to_owned)))
        })
        .unzip();
    let mut track_count = None;
    let mut runtime = None;
    for label in runs(&head["secondSubtitle"])
        .iter()
        .filter_map(|run| text(&run["text"]))
    {
        let lower = label.to_lowercase();
        if ["song", "track", "трек", "песн", "композиц"]
            .iter()
            .any(|key| lower.contains(key))
        {
            track_count = label
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .ok();
        } else if label.chars().any(|c| c.is_ascii_digit()) {
            runtime = Some(duration(label));
        }
    }
    let audio_playlist_id = head["buttons"]
        .as_array()
        .and_then(|buttons| {
            buttons
                .iter()
                .find_map(|button| button.get("musicPlayButtonRenderer"))
        })
        .and_then(|play| {
            let ep = &play["playNavigationEndpoint"];
            text(&ep["watchEndpoint"]["playlistId"])
                .or_else(|| text(&ep["watchPlaylistEndpoint"]["playlistId"]))
        })
        .map(str::to_owned);
    let thumb_url = Some(thumbnail(head, true))
        .filter(|url| !url.is_empty())
        .map(str::to_owned);
    let mut reply = Reply {
        status: Some("ok".into()),
        id: Some(id.to_owned()),
        title: Some(title),
        album_type,
        year,
        artists,
        artist_ids,
        track_count,
        duration: runtime,
        audio_playlist_id,
        thumb_url,
        owned: Some(false),
        is_pinned: Some(false),
        ..Reply::default()
    };
    header_menu(head, &mut reply);
    Ok(reply)
}

#[cfg(test)]
mod album_header_tests {
    use super::*;

    #[test]
    fn parses_full_2024_album_header() {
        let head = json!({
            "title": {"runs": [{"text": "Test Album"}]},
            "subtitle": {"runs": [{"text": "Album"}, {"text": " • "}, {"text": "2024"}]},
            "straplineTextOne": {"runs": [
                {"text": "Artist A", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC1"}}},
                {"text": " & "},
                {"text": "Artist B"}
            ]},
            "secondSubtitle": {"runs": [{"text": "12 songs"}, {"text": " • "}, {"text": "2+ hours"}]},
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                {"url": "https://img/lo.jpg"},
                {"url": "https://img/hi.jpg"}
            ]}}},
            "buttons": [
                {"musicPlayButtonRenderer": {"playNavigationEndpoint": {
                    "watchEndpoint": {"playlistId": "OLAK5_new"}
                }}},
                {"toggleButtonRenderer": {
                    "defaultIcon": {"iconType": "BOOKMARK_BORDER"},
                    "isToggled": true
                }}
            ]
        });
        let r = album_header("MPREb_1", &head).unwrap();
        assert_eq!(r.status.as_deref(), Some("ok"));
        assert_eq!(r.id.as_deref(), Some("MPREb_1"));
        assert_eq!(r.title.as_deref(), Some("Test Album"));
        assert_eq!(r.album_type.as_deref(), Some("Album"));
        assert_eq!(r.year.as_deref(), Some("2024"));
        assert_eq!(
            r.artists,
            vec![Some("Artist A".into()), Some("Artist B".into())]
        );
        assert_eq!(r.artist_ids, vec![Some("UC1".into()), None]);
        assert_eq!(r.track_count, Some(12));
        assert_eq!(r.duration.as_deref(), Some("> 2hours"));
        assert_eq!(r.audio_playlist_id.as_deref(), Some("OLAK5_new"));
        assert_eq!(r.thumb_url.as_deref(), Some("https://img/hi.jpg"));
        assert_eq!(r.like_status.as_deref(), Some("LIKE"));
        assert_eq!(r.owned, Some(false));
        assert_eq!(r.is_pinned, Some(false));
    }

    #[test]
    fn handles_fallbacks_and_missing_title() {
        let head = json!({
            "title": {"runs": [{"text": "Single"}]},
            "subtitle": {"runs": [
                {"text": "Single"},
                {"text": " • "},
                {"text": "1975", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC1975"}}}
            ]},
            "secondSubtitle": {"runs": [{"text": "3 minutes"}]},
            "buttons": [
                {"musicPlayButtonRenderer": {"playNavigationEndpoint": {
                    "watchPlaylistEndpoint": {"playlistId": "OLAK5_old"}
                }}}
            ]
        });
        let r = album_header("MPREb_2", &head).unwrap();
        assert_eq!(r.album_type.as_deref(), Some("Single"));
        assert_eq!(r.year, None);
        assert_eq!(r.artists, vec![Some("1975".into())]);
        assert_eq!(r.artist_ids, vec![Some("UC1975".into())]);
        assert_eq!(r.track_count, None);
        assert_eq!(r.duration.as_deref(), Some("3 minutes"));
        assert_eq!(r.audio_playlist_id.as_deref(), Some("OLAK5_old"));
        assert_eq!(r.like_status.as_deref(), Some("INDIFFERENT"));
        assert_eq!(r.is_pinned, Some(false));
        assert!(matches!(
            album_header("MPREb_bad", &json!({})),
            Err(Failure::Format)
        ));
    }

    fn song(n: usize) -> Value {
        let flex = |s: &str| json!({"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":s}]}}});
        json!({"musicResponsiveListItemRenderer":{
            "playlistItemData":{"videoId":format!("track{n:06}")},
            "flexColumns":[flex("Title"),flex(""),flex("1,2 млн")],
            "fixedColumns":[{"musicResponsiveListItemFixedColumnRenderer":{"text":{"simpleText":"2:03"}}}]
        }})
    }

    fn initial(count: usize) -> Value {
        json!({"contents":{"twoColumnBrowseResultsRenderer":{
            "tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":[{"musicResponsiveHeaderRenderer":{
                "title":{"runs":[{"text":"Full album"}]},
                "straplineTextOne":{"runs":[{"text":"Example","navigationEndpoint":{"browseEndpoint":{"browseId":"UC001"}}}]},
                "secondSubtitle":{"runs":[{"text":format!("{count} songs")},{"text":" "},{"text":"9:00"}]}
            }}]}}}}],
            "secondaryContents":{"sectionListRenderer":{"contents":[{"musicShelfRenderer":{"contents":[song(1),
                {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"next"}}}}
            ]}}]}}
        }}})
    }

    #[test]
    fn album_merges_pages_and_preserves_play_counts() {
        let mut calls = 0;
        let reply=fetch("MPREtest",|body,token| {
            calls+=1;
            assert_eq!(token,None);
            if calls==1 {assert_eq!(body,json!({"browseId":"MPREtest"}));return Ok(initial(3));}
            assert_eq!(body,json!({"continuation":"next"}));
            Ok(json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":[song(2),song(3)]}}]}))
        }).unwrap().into_album().unwrap();
        assert_eq!(calls, 2);
        assert_eq!(reply.tracks.len(), 3);
        assert_eq!(reply.tracks[2].track.id, "track000003");
        for song in &reply.tracks {
            assert_eq!(song.views.as_deref(), Some("1,2 млн"));
            assert_eq!(song.track.artist, "Example");
            assert_eq!(song.artist_ids, vec![Some("UC001".into())]);
            assert_eq!(song.album.as_deref(), Some("Full album"));
            assert_eq!(song.album_id.as_deref(), Some("MPREtest"));
        }
    }

    #[test]
    fn album_never_reports_a_broken_page_as_complete() {
        for case in ["bad", "loop", "limit"] {
            let result = fetch("MPREtest", |body, _| {
                if body.get("browseId").is_some() {
                    return Ok(initial(3));
                }
                match case {
                    "bad" => Ok(json!({})),
                    "loop" => Ok(
                        json!({"continuationContents":{"musicShelfContinuation":{"contents":[song(2),{"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"next"}}}}]}}}),
                    ),
                    _ => Err(Failure::Stop("rate_limited".into())),
                }
            });
            assert!(matches!(result, Err(Failure::Stop(_))));
        }
    }

    #[test]
    fn omitted_unavailable_song_does_not_hide_the_album() {
        let result = fetch("MPREtest", |body, _| {
            if body.get("browseId").is_some() {
                return Ok(initial(3));
            }
            Ok(json!({"continuationContents":{"musicShelfContinuation":{"contents":[song(2)]}}}))
        })
        .unwrap();
        assert_eq!(result.track_count, Some(2));
        assert_eq!(result.unavailable_count, Some(1));
        assert_eq!(result.tracks.unwrap().len(), 2);
    }

    #[test]
    fn album_subtitle_keeps_credits_without_treating_the_year_as_an_artist() {
        let h = json!({"title":{"runs":[{"text":"Blue"}]},
            "subtitle":{"runs":[{"text":"Album"},{"text":" • "},{"text":"21 Savage"},{"text":" & "},
                {"text":"1975","navigationEndpoint":{"browseEndpoint":{"browseId":"UC001"}}},
                {"text":" • "},{"text":"2026"},{"text":" • "},{"text":"300 plays"}]},
            "secondSubtitle":{"runs":[{"text":"1 song"}]}});
        let r = album_header("MPREnew", &h).unwrap();
        assert_eq!(
            r.artists,
            vec![Some("21 Savage".into()), Some("1975".into())]
        );
        assert_eq!(r.artist_ids, vec![None, Some("UC001".into())]);
    }

    #[test]
    fn missing_strapline_and_numeric_title_keep_the_artist_and_count() {
        let h = json!({"title":{"runs":[{"text":"Blue"}]},
            "subtitle":{"runs":[{"text":"Single"},{"text":" "},{"text":"Ada","navigationEndpoint":{"browseEndpoint":{"browseId":"UC001"}}}]},
            "secondSubtitle":{"runs":[{"text":"1 song"}]}});
        let r = album_header("MPREnew", &h).unwrap();
        assert_eq!(r.track_count, Some(1));
        assert_eq!(r.duration, None);
        assert_eq!(r.artist_ids, vec![Some("UC001".into())]);
        let mut item = song(9);
        let f = &mut item["musicResponsiveListItemRenderer"]["flexColumns"];
        f[0]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]["text"] =
            json!("1 2 3");
        f[2]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]["text"] =
            json!("19999");
        let tracks = liked_item::parse_album(&[item]).unwrap();
        assert_eq!(tracks[0].views, Some(json!("19999")));
    }
}
