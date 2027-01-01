use super::super::{youtube_channel_id, youtube_video_id, Reply, Row};
use super::home::text;
use super::public::{uploads_id, Page};
use super::Failure;
use serde_json::{json, Value};

const PREVIEW_LIMIT: usize = 12;
const INVALID: &str = "Inconsistent YouTube channel identity";
const BAD_PAGE: &str = "Invalid channel uploads page";

fn owner<'a>(doc: &'a Value, id: &str, channel: &str) -> Result<&'a str, Failure> {
    let header = &doc["header"]["playlistHeaderRenderer"];
    let credit = &header["ownerText"]["runs"][0];
    if text(&header["playlistId"]).ok_or(Failure::Format)? != id
        || text(&credit["navigationEndpoint"]["browseEndpoint"]["browseId"])
            .ok_or(Failure::Format)?
            != channel
    {
        return Err(Failure::Stop(INVALID.into()));
    }
    text(&credit["text"]).ok_or(Failure::Format)
}

pub(super) fn profile(
    channel_id: &str,
    visual_header: &Value,
    request: &impl Fn(Page<'_>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    if !youtube_channel_id(channel_id) {
        return Err(Failure::Format);
    }
    let sub = &visual_header["subscriptionButton"]["subscribeButtonRenderer"];
    if sub["channelId"].as_str().is_some_and(|s| s != channel_id) {
        return Err(Failure::Stop(INVALID.into()));
    }
    let doc = request(Page::Channel(channel_id))?;
    let meta = &doc["metadata"]["channelMetadataRenderer"];
    if text(&meta["externalId"]).ok_or(Failure::Format)? != channel_id {
        return Err(Failure::Stop(INVALID.into()));
    }
    let name = text(&meta["title"]).ok_or(Failure::Format)?;
    let playlist_id = format!("UU{}", &channel_id[2..]);
    let tabs = doc["contents"]["twoColumnBrowseResultsRenderer"]["tabs"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or(Failure::Format)?;
    let has_uploads = tabs.iter().any(|tab| {
        let url =
            text(&tab["tabRenderer"]["endpoint"]["commandMetadata"]["webCommandMetadata"]["url"])
                .unwrap_or_default();
        matches!(
            url.trim_end_matches('/').rsplit('/').next(),
            Some("videos" | "streams" | "shorts")
        )
    });
    let mut reply = Reply {
        status: Some("ok".into()),
        profile_type: Some("channel".into()),
        channel_id: Some(channel_id.to_owned()),
        name: Some(name.into()),
        description: text(&meta["description"]).map(str::to_owned),
        thumb_url: last_image(&meta["avatar"]["thumbnails"]),
        subscribed: sub["subscribed"].as_bool(),
        subscribers: text(&sub["subscriberCountText"]["runs"][0]["text"]).map(str::to_owned),
        videos_preview: Some(Vec::new()),
        ..Reply::default()
    };
    drop(doc);
    if has_uploads {
        let page = match uploads(&playlist_id, None, request) {
            Err(Failure::Playlist) => return Ok(reply),
            other => other?,
        };
        let mut tracks = page.tracks.unwrap_or_default();
        let has_more = page.continuation.is_some() || tracks.len() > PREVIEW_LIMIT;
        // Повторно используем первую страницу при переходе из превью в полный список.
        if has_more {
            reply.tracks = Some(tracks.split_off(PREVIEW_LIMIT.min(tracks.len())));
            tracks.shrink_to_fit();
            reply.continuation = page.continuation;
        }
        reply.videos_id = has_more.then_some(playlist_id);
        reply.videos_preview = Some(tracks);
    }
    Ok(reply)
}

fn last_image(sizes: &Value) -> Option<String> {
    text(&sizes.as_array()?.last()?["url"]).map(str::to_owned)
}

fn is_duration(s: &str) -> bool {
    let mut parts = s.split(':');
    match parts.next() {
        Some(first) if !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit()) => {}
        _ => return false,
    }
    let mut rest = 0usize;
    for part in parts {
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        rest += 1;
    }
    rest == 1 || rest == 2
}

fn upload_track(row: &Value, owner: &str, channel: &str) -> Option<Row> {
    let model = &row["lockupViewModel"];
    let (id, title, thumb_url, duration) = if model["contentType"] == "LOCKUP_CONTENT_TYPE_VIDEO" {
        let id = text(&model["contentId"])?;
        let watch = &model["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"]
            ["watchEndpoint"];
        if !watch.as_object().is_some_and(|v| !v.is_empty())
            || watch["videoId"].as_str().is_some_and(|v| v != id)
        {
            return None;
        }
        let thumb = &model["contentImage"]["thumbnailViewModel"];
        let duration = thumb["overlays"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|o| {
                o["thumbnailBottomOverlayViewModel"]["badges"]
                    .as_array()?
                    .iter()
                    .find_map(|badge| {
                        text(&badge["thumbnailBadgeViewModel"]["text"]).filter(|s| is_duration(s))
                    })
            });
        (
            id,
            text(&model["metadata"]["lockupMetadataViewModel"]["title"]["content"])?,
            last_image(&thumb["image"]["sources"]),
            duration,
        )
    } else {
        let video = &row["playlistVideoRenderer"];
        if video["isPlayable"] == false {
            return None;
        }
        let title = &video["title"];
        (
            text(&video["videoId"])?,
            text(&title["runs"][0]["text"]).or_else(|| text(&title["simpleText"]))?,
            last_image(&video["thumbnail"]["thumbnails"]),
            text(&video["lengthText"]["simpleText"]),
        )
    };
    if !youtube_video_id(id) {
        return None;
    }
    Some(Row {
        id: Some(id.to_owned()),
        title: Some(title.to_owned()),
        artists: vec![Some(owner.into())],
        artist_ids: vec![Some(channel.into())],
        duration: duration.map(Value::from),
        thumb_url,
        ..Row::default()
    })
}

fn page<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    channel: &str,
    owner: &str,
    version: Option<&str>,
    previous: Option<&str>,
) -> Result<Reply, Failure> {
    let mut tracks = Vec::new();
    let mut cursor = None;
    for row in rows {
        if row.get("continuationItemRenderer").is_some()
            || row.get("continuationItemViewModel").is_some()
        {
            let vm = text(
                &row["continuationItemViewModel"]["continuationCommand"]["innertubeCommand"]
                    ["continuationCommand"]["token"],
            );
            let old = text(
                &row["continuationItemRenderer"]["continuationEndpoint"]["continuationCommand"]
                    ["token"],
            );
            let token = vm.xor(old).ok_or_else(|| Failure::Stop(BAD_PAGE.into()))?;
            let version = version.ok_or(Failure::Format)?;
            if cursor.is_some()
                || !super::public::valid_continuation(version, token)
                || Some(token) == previous
            {
                return Err(Failure::Stop(BAD_PAGE.into()));
            }
            // Привязка продолжения к каналу исключает подстановку чужого автора при смене страницы.
            cursor = Some(json!([version, owner, token, channel]).to_string());
        } else if let Some(track) = upload_track(row, owner, channel) {
            tracks.push(track);
        }
    }
    Ok(Reply {
        tracks: Some(tracks),
        continuation: cursor,
        status: Some("ok".into()),
        ..Reply::default()
    })
}

pub(super) fn uploads(
    id: &str,
    cursor: Option<&str>,
    request: &impl Fn(Page<'_>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    if !uploads_id(id) {
        return Err(Failure::Format);
    }
    let channel = format!("UC{}", &id[2..]);
    if let Some(cursor) = cursor {
        if cursor.len() > 65536 {
            return Err(Failure::Stop(BAD_PAGE.into()));
        }
        let [version, name, token, source] =
            serde_json::from_str::<[String; 4]>(cursor).map_err(|_| Failure::Format)?;
        if source != channel || name.trim().is_empty() {
            return Err(Failure::Stop(INVALID.into()));
        }
        let next = Page::More {
            version: &version,
            token: &token,
        };
        if !super::public::valid_continuation(&version, &token) {
            return Err(Failure::Stop(BAD_PAGE.into()));
        }
        let doc = request(next)?;
        let mut actions = doc["onResponseReceivedActions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["appendContinuationItemsAction"]["continuationItems"].as_array());
        let rows = actions
            .next()
            .filter(|_| actions.next().is_none())
            .ok_or_else(|| Failure::Stop(BAD_PAGE.into()))?;
        return page(rows, &channel, &name, Some(&version), Some(&token));
    }
    let doc = request(Page::Uploads(id))?;
    let name = owner(&doc, id, &channel)?;
    let sections = super::artist::sections(&doc)?;
    let groups = sections
        .iter()
        .filter_map(|s| s["itemSectionRenderer"]["contents"].as_array());
    // Не смешиваем соседние рекомендации с загрузками канала.
    let mut lists = groups
        .clone()
        .flatten()
        .filter_map(|r| r.get("playlistVideoListRenderer"));
    let rows = if let Some(list) = lists.next() {
        if lists.next().is_some() {
            return Err(Failure::Format);
        }
        list["contents"].as_array().ok_or(Failure::Format)?
    } else {
        groups
            .into_iter()
            .find(|items| {
                items.iter().any(|r| {
                    r.get("lockupViewModel").is_some() || r.get("playlistVideoRenderer").is_some()
                })
            })
            .ok_or(Failure::Format)?
    };
    let trailing = sections.iter().filter(|r| {
        r.get("continuationItemRenderer").is_some() || r.get("continuationItemViewModel").is_some()
    });
    page(
        rows.iter().chain(trailing),
        &channel,
        name,
        text(&doc["publicClientVersion"]),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const CH: &str = "UC1111111111111111111111";
    const UU: &str = "UU1111111111111111111111";
    const OTHER: &str = "UC2222222222222222222222";

    fn playlist(owner_id: &str) -> Value {
        let rows=(1..=15).map(|i|json!({"playlistVideoRenderer":{"videoId":format!("track{i:06}"),"title":{"simpleText":format!("Video {i}")},"isPlayable":i!=2}})).collect::<Vec<_>>();
        let extra = json!({"playlistVideoRenderer":{"videoId":"ignore00001","title":{"simpleText":"Unrelated"}}});
        json!({
            "publicClientVersion":"1.2",
            "header":{"playlistHeaderRenderer":{"playlistId":UU,"ownerText":{"runs":[{"text":"Creator","navigationEndpoint":{"browseEndpoint":{"browseId":owner_id}}}]}}},
            "contents":{"twoColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":[
                {"itemSectionRenderer":{"contents":[extra,{"playlistVideoListRenderer":{"contents":rows}}]}},
                {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"next"}}}}
            ]}}}}]}}
        })
    }

    fn doc(id: &str, path: &str) -> Value {
        json!({"metadata":{"channelMetadataRenderer":{"title":"Creator","externalId":id}},
            "contents":{"twoColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"endpoint":{"commandMetadata":{"webCommandMetadata":{"url":path}}}}}]}}})
    }

    #[test]
    fn only_channels_uploads_and_one_copy_of_each_item() {
        let result = profile(CH, &Value::Null, &|request| match request {
            Page::Channel(CH) => Ok(doc(CH, "/@creator/videos/")),
            Page::Uploads(UU) => Ok(playlist(CH)),
            _ => panic!(),
        })
        .unwrap()
        .into_artist()
        .unwrap();
        let super::super::super::ArtistProfile::Channel(detail) = result else {
            panic!()
        };
        assert_eq!(detail.videos_preview.len(), 12);
        assert_eq!(detail.videos_preview[1].track.id, "track000003");
        let tail = detail.video_tail.unwrap();
        assert_eq!(tail.items.len(), 2);
        let cursor = tail.continuation.unwrap();
        let result=uploads(UU,Some(&cursor),&|request|{
            assert_eq!(request,Page::More{version:"1.2",token:"next"});
            Ok(json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":[]}}]}))
        }).unwrap();
        assert!(result.continuation.is_none());
    }

    #[test]
    fn rejects_wrong_owner_wrong_page_and_duplicate_markers() {
        assert!(matches!(
            profile(CH, &Value::Null, &|_| Ok(doc(OTHER, "/videos"))),
            Err(Failure::Stop(_))
        ));
        assert!(matches!(
            uploads(UU, None, &|_| Ok(playlist(OTHER))),
            Err(Failure::Stop(_))
        ));
        for x in [
            json!(["1", "Creator", "next", OTHER]),
            json!(["1", "Creator", "", CH]),
            json!(["bad version", "Creator", "next", CH]),
        ] {
            assert!(matches!(
                uploads(UU, Some(&x.to_string()), &|_| panic!()),
                Err(Failure::Stop(_))
            ));
        }
        let token = json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"aa"}}}});
        assert!(page([&token, &token], CH, "Creator", Some("1"), None).is_err());
        assert!(page([&token], CH, "Creator", Some("1"), Some("aa")).is_err());
    }

    #[test]
    fn empty_channel_avoids_playlist_call_and_unsupported_tab_is_not_fatal() {
        let result = profile(CH, &Value::Null, &|p| {
            assert_eq!(p, Page::Channel(CH));
            Ok(doc(CH, "/about"))
        })
        .unwrap();
        assert!(result.videos_id.is_none());
        let reply = profile(CH, &Value::Null, &|p| match p {
            Page::Channel(_) => Ok(doc(CH, "/streams")),
            Page::Uploads(_) => Err(Failure::Playlist),
            _ => panic!(),
        })
        .unwrap();
        assert_eq!(reply.name.as_deref(), Some("Creator"));
        assert!(reply.videos_preview.unwrap().is_empty());
    }
}
