use super::super::{youtube_resource_id, youtube_video_id, Reply, Row};
use super::home::{browse_id, play_endpoint, runs, song_meta, text, thumbnail};
use super::playlist::run_text;
use super::{discography, liked_item, playlist, Failure};
use serde_json::{json, Value};

const TWO: &str = "musicTwoRowItemRenderer";
const FLAT: &str = "musicResponsiveListItemRenderer";
const FLEX: &str = "musicResponsiveListItemFlexColumnRenderer";

pub(super) fn tab_sections(layout: &Value) -> Option<&Value> {
    let tabs = layout["tabs"].as_array()?;
    let renderers = || tabs.iter().filter_map(|tab| tab.get("tabRenderer"));
    let mut selected = renderers().filter(|tab| tab["selected"] == true);
    let tab = if let Some(tab) = selected.next() {
        if selected.next().is_some() {
            return None;
        }
        tab
    } else {
        let mut candidates = renderers().filter(|tab| {
            tab["selected"] != false && tab["content"]["sectionListRenderer"]["contents"].is_array()
        });
        let only = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        only
    };
    let sections = &tab["content"]["sectionListRenderer"];
    sections["contents"].is_array().then_some(sections)
}

pub(super) fn section_list(doc: &Value) -> Result<&Value, Failure> {
    [
        "singleColumnBrowseResultsRenderer",
        "twoColumnBrowseResultsRenderer",
    ]
    .iter()
    .find_map(|key| tab_sections(&doc["contents"][*key]))
    .ok_or(Failure::Format)
}

pub(super) fn sections(doc: &Value) -> Result<&[Value], Failure> {
    section_list(doc)?["contents"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or(Failure::Format)
}

fn title(data: &Value) -> &Value {
    data.get("title")
        .unwrap_or(&data["flexColumns"][0][FLEX]["text"])
}

fn subtitle(data: &Value) -> &Value {
    data.get("subtitle")
        .unwrap_or(&data["flexColumns"][1][FLEX]["text"])
}

fn artwork(data: &Value) -> Option<String> {
    [false, true]
        .into_iter()
        .map(|flat| thumbnail(data, flat))
        .find(|url| !url.is_empty())
        .or_else(|| {
            data["thumbnail"]["thumbnails"]
                .as_array()?
                .iter()
                .rev()
                .find_map(|t| text(&t["url"]))
        })
        .map(str::to_owned)
}

fn endpoints(data: &Value) -> [&Value; 3] {
    [
        &title(data)["runs"][0]["navigationEndpoint"],
        &data["navigationEndpoint"],
        play_endpoint(data),
    ]
}

fn media(data: &Value, kind: Kind) -> Option<Row> {
    let ep = endpoints(data);
    let id = match kind {
        Kind::Videos => ep
            .into_iter()
            .find_map(|e| text(&e["watchEndpoint"]["videoId"]))
            .or_else(|| text(&data["playlistItemData"]["videoId"]))
            .filter(|v| youtube_video_id(v))?,
        Kind::Playlists => ep.into_iter().find_map(browse_id).or_else(|| {
            ep.into_iter().find_map(|e| {
                text(&e["watchPlaylistEndpoint"]["playlistId"])
                    .or_else(|| text(&e["watchEndpoint"]["playlistId"]))
            })
        })?,
        Kind::Related => ep.into_iter().find_map(browse_id)?,
        _ => return None,
    };
    let mut row = Row {
        id: Some(id.into()),
        title: Some(run_text(title(data))?),
        thumb_url: artwork(data),
        ..Row::default()
    };
    if kind == Kind::Related {
        row.name = row.title.take();
        row.subscribers = text(&subtitle(data)["runs"][0]["text"]).map(str::to_owned);
    }
    if kind == Kind::Videos {
        let meta = song_meta(runs(subtitle(data)));
        (row.artists, row.artist_ids) = meta
            .artists
            .into_iter()
            .map(|(name, id)| (Some(name.into()), id.map(str::to_owned)))
            .unzip();
        row.duration = meta.duration.map(Value::from);
    }
    Some(row)
}

pub(super) fn release(data: &Value) -> Option<Row> {
    let id = endpoints(data)
        .into_iter()
        .filter_map(browse_id)
        .find(|id| id.starts_with("MPRE") && youtube_resource_id(id))?;
    let sub = runs(subtitle(data));
    let label = sub
        .first()
        .filter(|r| r.get("navigationEndpoint").is_none())
        .and_then(|r| text(&r["text"]));
    let kind = match label.unwrap_or_default().to_lowercase().as_str() {
        "album" | "альбом" => Some("Album"),
        "single" | "сингл" => Some("Single"),
        "ep" | "мини-альбом" | "миниальбом" => Some("EP"),
        _ => None,
    };
    let meta = song_meta(if kind.is_some() && sub.len() >= 2 {
        &sub[2..]
    } else {
        sub
    });
    let (artists, artist_ids) = meta
        .artists
        .into_iter()
        .map(|(name, id)| (Some(name.into()), id.map(str::to_owned)))
        .unzip();
    Some(Row {
        id: Some(id.into()),
        title: Some(run_text(title(data))?),
        thumb_url: artwork(data),
        year: meta.year.map(str::to_owned),
        item_type: kind.map(str::to_owned),
        artists,
        artist_ids,
        ..Row::default()
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Albums,
    Singles,
    Related,
    Playlists,
    Videos,
    Songs,
}

fn category(label: &str) -> Option<Kind> {
    let s = label.to_lowercase();
    if s.contains("сингл")
        || s.contains("single")
        || s.contains("мини-альбом")
        || s == "ep"
        || s == "eps"
    {
        Some(Kind::Singles)
    } else if s.contains("альбом") || s.contains("album") {
        Some(Kind::Albums)
    } else if s.contains("похож")
        || s.contains("related")
        || s.contains("fans also like")
        || s.contains("fans might also like")
        || s.contains("поклонникам также нрав")
        || s.contains("также слушают")
    {
        Some(Kind::Related)
    } else if s.contains("плейлист") || s.contains("playlist") || s == "featured on" {
        Some(Kind::Playlists)
    } else if s.contains("видео") || s.contains("video") || s.contains("клип") {
        Some(Kind::Videos)
    } else if ["song", "трек", "песн", "композиц"]
        .iter()
        .any(|needle| s.contains(needle))
    {
        Some(Kind::Songs)
    } else {
        None
    }
}

fn add_shelf(reply: &mut Reply, section: &Value) -> Result<(), Failure> {
    let flat = section.get("musicShelfRenderer");
    let Some(shelf) = flat.or_else(|| section.get("musicCarouselShelfRenderer")) else {
        return Ok(());
    };
    let header = &shelf["header"]["musicCarouselShelfBasicHeaderRenderer"];
    let caption = header.get("title").unwrap_or(&shelf["title"]);
    let kind = category(&run_text(caption).unwrap_or_default()).or_else(|| {
        (reply.top_songs.is_none() && flat.is_some() && shelf["contents"][0][FLAT].is_object())
            .then_some(Kind::Songs)
    });
    let Some(kind) = kind else { return Ok(()) };
    let target = [
        &caption["runs"][0]["navigationEndpoint"],
        &header["moreContentButton"]["buttonRenderer"]["navigationEndpoint"],
        &shelf["bottomEndpoint"],
    ]
    .into_iter()
    .find(|e| browse_id(e).is_some());
    let id = target.and_then(browse_id).map(str::to_owned);
    let params = target
        .and_then(|e| text(&e["browseEndpoint"]["params"]))
        .map(str::to_owned);
    let raw = shelf["contents"].as_array().ok_or(Failure::Format)?;
    if raw.is_empty() {
        return Ok(());
    }
    if kind == Kind::Songs {
        if flat.is_none() {
            return Ok(());
        }
        if reply.top_songs.is_none() {
            reply.top_songs = Some(liked_item::parse(raw).map_err(|_| Failure::Format)?);
            reply.see_all_songs_id = id;
            reply.see_all_songs_params = params;
        }
        return Ok(());
    }
    let rows = raw
        .iter()
        .filter_map(|item| {
            let data = item
                .get(TWO)
                .or_else(|| item.get("musicTwoColumnItemRenderer"))
                .or_else(|| item.get(FLAT))?;
            match kind {
                Kind::Albums | Kind::Singles => {
                    let mut row = release(data)?;
                    row.category = Some(
                        if kind == Kind::Albums {
                            "Album"
                        } else {
                            "Single"
                        }
                        .into(),
                    );
                    Some(row)
                }
                _ => media(data, kind),
            }
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Err(Failure::Format);
    }
    let slot = match kind {
        Kind::Albums => {
            if reply.albums_id.is_none() {
                reply.albums_id = id;
                reply.albums_params = params;
            }
            &mut reply.albums_preview
        }
        Kind::Singles => {
            if reply.singles_id.is_none() {
                reply.singles_id = id;
                reply.singles_params = params;
            }
            &mut reply.singles_preview
        }
        Kind::Videos => {
            reply.videos_id = reply.videos_id.take().or(id);
            &mut reply.videos_preview
        }
        Kind::Playlists => {
            reply.playlists_id = reply.playlists_id.take().or(id);
            &mut reply.playlists_preview
        }
        Kind::Related => &mut reply.related,
        Kind::Songs => unreachable!(),
    };
    if let Some(existing) = slot {
        let mut ids = existing
            .iter()
            .filter_map(|row| row.id.clone())
            .collect::<std::collections::HashSet<_>>();
        existing.extend(
            rows.into_iter()
                .filter(|row| row.id.clone().is_some_and(|id| ids.insert(id))),
        );
    } else {
        *slot = Some(rows);
    }
    Ok(())
}

pub(super) fn fetch(
    id: &str,
    portrait: bool,
    public: &impl Fn(super::public::Page<'_>) -> Result<Value, Failure>,
    browse: impl FnOnce(Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let id = id.strip_prefix("MPLA").unwrap_or(id);
    if !youtube_resource_id(id) || id.len() > 128 {
        return Err(Failure::Format);
    }
    let doc = browse(json!({"browseId":id}))?;
    let root = &doc["header"];
    let immersive = root.get("musicImmersiveHeaderRenderer");
    if portrait {
        let head = immersive
            .or_else(|| root.get("musicVisualHeaderRenderer"))
            .ok_or(Failure::Format)?;
        return Ok(Reply {
            status: Some("ok".into()),
            name: Some(label(&head["title"]).unwrap_or_else(|| id.to_owned())),
            channel_id: Some(id.to_owned()),
            thumb_url: artwork(head),
            ..Reply::default()
        });
    }
    if immersive.is_none() {
        if let Some(visual) = root.get("musicVisualHeaderRenderer") {
            return super::channel::profile(id, visual, public);
        }
    }
    let head = immersive.ok_or(Failure::Format)?;
    let sections = sections(&doc)?;
    let mut reply = header(head, sections)?;
    reply.verified = Some([head, &root["musicHeaderRenderer"]].into_iter().any(|h| {
        h["badges"].as_array().into_iter().flatten().any(|b| {
            [&b["musicInlineBadgeRenderer"], &b["metadataBadgeRenderer"]]
                .into_iter()
                .any(|v| v["icon"]["iconType"] == "VERIFIED")
        })
    }));
    for section in sections {
        add_shelf(&mut reply, section)?;
    }
    Ok(reply)
}

fn label(v: &Value) -> Option<String> {
    run_text(v).or_else(|| {
        text(&v["simpleText"])
            .or_else(|| text(v))
            .map(str::to_owned)
    })
}

fn header(head: &Value, sections: &[Value]) -> Result<Reply, Failure> {
    let description = sections
        .iter()
        .find_map(|s| s.get("musicDescriptionShelfRenderer"));
    let sub = &head["subscriptionButton"]["subscribeButtonRenderer"];
    let monthly_listeners = label(&head["monthlyListenerCount"]).map(|raw| {
        let lower = raw.to_lowercase();
        let end = [" monthly ", " слушател", " ежемесячн", " слушают"]
            .iter()
            .filter_map(|s| lower.find(s))
            .min();
        end.and_then(|idx| raw.get(..idx))
            .map(|s| s.trim().to_owned())
            .unwrap_or(raw)
    });
    let views = description.and_then(|d| label(&d["subheader"])).map(|raw| {
        let s = raw.trim_matches(|c: char| !c.is_ascii_digit());
        if s.is_empty() {
            raw
        } else {
            s.to_owned()
        }
    });
    Ok(Reply {
        name: Some(label(&head["title"]).ok_or(Failure::Format)?),
        description: description.and_then(|d| label(&d["description"])),
        channel_id: text(&sub["channelId"]).map(str::to_owned),
        subscribed: sub["subscribed"].as_bool(),
        subscribers: label(&sub["subscriberCountText"]),
        monthly_listeners,
        views,
        thumb_url: artwork(head),
        status: Some("ok".into()),
        ..Reply::default()
    })
}

pub(super) fn items(
    id: &str,
    params: Option<&str>,
    cursor: Option<&str>,
    all: bool,
    mut browse: impl FnMut(Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    if !youtube_resource_id(id) || id.len() > 128 || (id.len() == 24 && id.starts_with("UU")) {
        return Err(Failure::Format);
    }
    if !all && (id.starts_with("VL") || id.starts_with("PL")) {
        let id = id.strip_prefix("VL").unwrap_or(id);
        if id.is_empty() || id == "LM" {
            return Err(Failure::Format);
        }
        return playlist::pages(id, Some(50), cursor, true, |body| browse(body, None));
    }
    if cursor.is_some() {
        return Err(Failure::Format);
    }
    let mut reply = discography::fetch(id, params, browse)?;
    // В смешанном списке тип отличает релиз от трека. В дискографии категорию задает вкладка.
    if !all {
        for row in reply.tracks.iter_mut().flatten() {
            row.item_type.get_or_insert_with(|| "Album".into());
        }
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tab(contents: Vec<Value>) -> Value {
        json!({"contents":{"twoColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":contents}}}}]}}})
    }
    fn release_card(id: &str) -> Value {
        json!({"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Album"}]},"subtitle":{"runs":[{"text":"2025"}]},"navigationEndpoint":{"browseEndpoint":{"browseId":id}}}})
    }
    fn marker(token: &str) -> Value {
        json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":token}}}})
    }

    #[test]
    fn immersive_header_and_all_shelves_share_one_request() {
        let mut doc = tab(vec![
            json!({"musicDescriptionShelfRenderer":{"description":{"runs":[{"text":"Bio "},{"text":"here"}]},"subheader":{"runs":[{"text":"Просмотров: 12 345"}]}}}),
            json!({"musicShelfRenderer":{"title":{"runs":[{"text":"Песни","navigationEndpoint":{"browseEndpoint":{"browseId":"VLPLabc"}}}]},"contents":[{"musicResponsiveListItemRenderer":{"playlistItemData":{"videoId":"track000001"},"flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":"Song","navigationEndpoint":{"watchEndpoint":{"videoId":"track000001"}}}]}}}]}}]}}),
            json!({"musicCarouselShelfRenderer":{"header":{"musicCarouselShelfBasicHeaderRenderer":{"title":{"runs":[{"text":"Синглы и мини-альбомы","navigationEndpoint":{"browseEndpoint":{"browseId":"MPADid","params":"ep"}}}]}}},"contents":[release_card("MPRE1")]}}),
            json!({"musicCarouselShelfRenderer":{"header":{"musicCarouselShelfBasicHeaderRenderer":{"title":{"runs":[{"text":"Fans might also like"}]}}},"contents":[{"musicTwoRowItemRenderer":{"navigationEndpoint":{"browseEndpoint":{"browseId":"UC2"}},"title":{"runs":[{"text":"Other"}]}}}]}}),
        ]);
        doc["header"] = json!({"musicImmersiveHeaderRenderer":{
            "title":{"runs":[{"text":"Actor"}]},"badges":[{"musicInlineBadgeRenderer":{"icon":{"iconType":"VERIFIED"}}}],
            "subscriptionButton":{"subscribeButtonRenderer":{"subscribed":true,"channelId":"UC1","subscriberCountText":{"runs":[{"text":"10K"}]}}},
            "monthlyListenerCount":{"runs":[{"text":"29,1 млн ежемесячных слушателей"}]}
        }});
        let r = fetch("MPLAUC1", false, &|_| panic!(), |body| {
            assert_eq!(body["browseId"], "UC1");
            Ok(doc)
        })
        .unwrap();
        assert_eq!(r.name.as_deref(), Some("Actor"));
        assert_eq!(r.description.as_deref(), Some("Bio here"));
        assert_eq!(r.views.as_deref(), Some("12 345"));
        assert_eq!(r.monthly_listeners.as_deref(), Some("29,1 млн"));
        assert_eq!(r.subscribed, Some(true));
        assert_eq!(r.verified, Some(true));
        assert_eq!(r.see_all_songs_id.as_deref(), Some("VLPLabc"));
        assert_eq!(r.related.unwrap()[0].name.as_deref(), Some("Other"));
        assert_eq!(r.singles_params.as_deref(), Some("ep"));
        assert_eq!(r.singles_preview.unwrap()[0].year.as_deref(), Some("2025"));
    }

    #[test]
    fn channel_portrait_needs_no_artist_or_uploads_call() {
        let reply = || json!({"header":{"musicVisualHeaderRenderer":{"thumbnail":{"musicThumbnailRenderer":{"thumbnail":{"thumbnails":[{"url":"portrait"}]}}}}}});
        assert_eq!(
            fetch("UC1", true, &|_| panic!(), |_| Ok(reply()))
                .unwrap()
                .thumb_url
                .as_deref(),
            Some("portrait")
        );
        assert!(matches!(
            fetch("UC1", false, &|_| panic!(), |_| Ok(reply())),
            Err(Failure::Format)
        ));
        assert!(matches!(
            items(
                "UU1111111111111111111111",
                None,
                None,
                false,
                |_, _| panic!()
            ),
            Err(Failure::Format)
        ));
    }

    #[test]
    fn discography_merges_shelves_and_deduplicates_both_kinds_of_pages() {
        let mut calls = 0;
        let reply=items("MPADabc",Some("singles"),None,true,|body,token|{
            calls+=1;
            match calls {
                1=>{assert_eq!(body["params"],"singles");Ok(tab(vec![
                    json!({"gridRenderer":{"items":[release_card("MPRE1"),marker("next")],"targetId":"albums"}}),
                    json!({"itemSectionRenderer":{"contents":[{"musicShelfRenderer":{"contents":[release_card("MPRE2")]}}]}})
                ]))},
                2=>{assert_eq!(body["continuation"],"next");Ok(json!({"onResponseReceivedActions":[
                    {"appendContinuationItemsAction":{"targetId":"other","continuationItems":[release_card("MPREother")]}},
                    {"reloadContinuationItemsCommand":{"targetId":"albums","slot":"RELOAD_CONTINUATION_SLOT_HEADER","continuationItems":[]}},
                    {"appendContinuationItemsAction":{"targetId":"albums","continuationItems":[release_card("MPRE1"),release_card("MPRE3"),marker("three")]}}
                ]}))},
                3=>{assert_eq!(body["continuation"],"three");Ok(json!({"continuationContents":{"musicShelfContinuation":{"contents":[release_card("MPRE4")],"continuations":[{"nextContinuationData":{"continuation":"last"}}]}}}))},
                _=>{assert_eq!(token,Some("last"));assert_eq!(body["params"],"singles");Ok(json!({"continuationContents":{"gridContinuation":{"items":[release_card("MPRE5")]}}}))}
            }
        }).unwrap();
        let rows = reply.tracks.unwrap();
        assert_eq!(calls, 4);
        assert!(rows.iter().all(|r| r.item_type.is_none()));
        assert_eq!(
            rows.iter()
                .map(|r| r.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["MPRE1", "MPRE2", "MPRE3", "MPRE4", "MPRE5"]
        );
    }

    #[test]
    fn mixed_discography_keeps_parent_and_child_targets_separate() {
        let reply = items("MPADabc", Some("albums"), None, true, |body, _| {
            let next = body["continuation"].as_str();
            match next {
                None => Ok(tab(vec![json!({"gridRenderer":{
                    "targetId":"catalog", "items":[release_card("MPRE1"),marker("second")]
                }})])),
                Some("second") => Ok(json!({"onResponseReceivedCommands":[
                    {"reloadContinuationItemsCommand":{"targetId":"catalog","slot":"RELOAD_CONTINUATION_SLOT_HEADER","continuationItems":[]}},
                    {"reloadContinuationItemsCommand":{"targetId":"catalog","continuationItems":[
                        release_card("MPRE2"),
                        {"itemSectionRenderer":{"contents":[{"gridRenderer":{"targetId":"grid","items":[
                            release_card("MPRE3"), marker("inner")
                        ]}}]}},
                        release_card("MPRE4"), marker("outer")
                    ]}}
                ]})),
                Some("inner" | "outer") => {
                    let (a, b) = if next == Some("inner") { ("MPREwrong","MPRE5") } else { ("MPRE6","MPREwrong") };
                    Ok(json!({"onResponseReceivedEndpoints":[
                        {"appendContinuationItemsAction":{"targetId":"catalog","continuationItems":[release_card(a)]}},
                        {"appendContinuationItemsAction":{"targetId":"grid","continuationItems":[release_card(b)]}}
                    ]}))
                }
                _ => panic!("unexpected continuation"),
            }
        }).unwrap();
        let rows = reply.tracks.unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["MPRE1", "MPRE2", "MPRE3", "MPRE4", "MPRE5", "MPRE6"]
        );
    }

    #[test]
    fn discography_stops_on_reused_cursor_or_network_error() {
        for limit in [true, false] {
            let result = items("MPADabc", None, None, true, |body, _| {
                if body.get("browseId").is_some() {
                    return Ok(tab(vec![
                        json!({"gridRenderer":{"items":[marker("next")]}}),
                    ]));
                }
                if limit {
                    return Err(Failure::Stop("rate_limited".into()));
                }
                Ok(json!({"continuationContents":{"gridContinuation":{"items":[marker("next")]}}}))
            });
            assert!(matches!(result, Err(Failure::Stop(_))));
        }
    }
}
