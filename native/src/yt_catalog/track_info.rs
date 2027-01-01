use super::super::{youtube_channel_id, youtube_video_id, Reply};
use super::home::text;
use super::public::{self, Page};
use super::transport::Endpoint;
use super::{panel, Failure};
use serde_json::{json, Value};
use url::Url;

const UPLOAD: &str = "MUSIC_VIDEO_TYPE_UGC";

fn thumbnail(sizes: &Value) -> Option<(&str, u64)> {
    sizes
        .as_array()?
        .iter()
        .filter_map(|item| {
            let raw = text(&item["url"])?;
            let url = Url::parse(raw).ok()?;
            (url.scheme() == "https"
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none())
            .then(|| (raw, item["width"].as_u64().unwrap_or_default()))
        })
        .max_by_key(|(_, width)| *width)
}

fn credits(track: &Value) -> Vec<(&str, Option<&str>)> {
    track["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some((
                text(&a["name"])?,
                text(&a["id"]).filter(|id| youtube_channel_id(id)),
            ))
        })
        .collect()
}

fn seconds(track: &Value) -> Option<String> {
    crate::seek::display_duration(None, text(&track["length"])).map(|d| d.to_string())
}

fn complete(track: &Value) -> bool {
    let artists = credits(track);
    text(&track["title"]).is_some()
        && text(&track["videoType"]).is_some_and(|kind| kind != UPLOAD)
        && !artists.is_empty()
        && artists.iter().all(|(_, id)| id.is_some())
        && seconds(track).is_some()
        && thumbnail(&track["thumbnail"]).is_some()
}

fn channel(details: &Value) -> Option<&str> {
    text(&details["channelId"]).filter(|id| youtube_channel_id(id))
}

fn merge(id: &str, details: &Value, track: &Value, public: &Value) -> Option<Value> {
    let title = text(&details["title"])
        .or_else(|| text(&track["title"]))
        .or_else(|| text(&public["title"]))?;
    let kind = text(&track["videoType"]).or_else(|| text(&details["musicVideoType"]));
    let mut credits = credits(track);
    // Имя владельца и идентификатор берем из одного ответа, даже если в нем нет идентификатора.
    let owner = if text(&public["author"]).is_some()
        && (channel(public).is_some()
            || channel(details).is_none()
            || text(&details["author"]).is_none())
    {
        public
    } else {
        details
    };
    let author = text(&owner["author"]);
    if let Some(author) = author {
        let name = author.strip_suffix(" - Topic").unwrap_or(author);
        if kind == Some(UPLOAD)
            || credits.is_empty()
            || (kind.is_none() && credits.len() == 1 && credits[0].1.is_none())
        {
            credits = vec![(name, channel(owner))];
        } else if let Some(cid) = channel(owner) {
            for (artist, id) in &mut credits {
                if id.is_none() && *artist == name {
                    *id = Some(cid);
                }
            }
        }
    }
    let (artists, ids): (Vec<_>, Vec<_>) = credits.into_iter().unzip();
    let mut compact = json!({"videoId":id,"title":title,"artists":artists,"artistIds":ids});
    if let Some(author) = author {
        compact["author"] = Value::from(author);
    }
    let length = &details["lengthSeconds"];
    if let Some(len) = length
        .as_u64()
        .or_else(|| text(length)?.parse().ok())
        .map(|n| n.to_string())
        .or_else(|| seconds(track))
    {
        compact["lengthSeconds"] = Value::from(len);
    }
    if let Some((url, width)) = [
        &public["thumbnail"]["thumbnails"],
        &track["thumbnail"],
        &details["thumbnail"]["thumbnails"],
    ]
    .into_iter()
    .filter_map(thumbnail)
    .max_by_key(|(_, w)| *w)
    {
        compact["thumbnail"] = json!({"thumbnails":[{"url":url,"width":width}]});
    }
    Some(compact)
}

fn optional(response: Result<Value, Failure>) -> Result<Value, Failure> {
    match response {
        Err(Failure::Format | Failure::Playlist) => Ok(Value::Null),
        other => other,
    }
}

pub(super) fn panel_body(id: &str) -> Value {
    json!({
        "videoId":id,"playlistId":format!("RDAMVM{id}"),
        "enablePersistentPlaylistPanel":true,"isAudioOnly":true,"tunerSettingValue":"AUTOMIX_SETTING_NORMAL",
        "watchEndpointMusicSupportedConfigs":{"watchEndpointMusicConfig":{"hasPersistentPlaylistPanel":true,"musicVideoType":"MUSIC_VIDEO_TYPE_ATV"}}
    })
}

pub(super) fn fetch(
    id: &str,
    music: impl Fn(Endpoint<'_>, Value) -> Result<Value, Failure>,
    web: impl Fn(Page<'_>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    if !youtube_video_id(id) {
        return Err(Failure::Stop("Invalid YouTube video ID".into()));
    }
    let body = panel_body(id);
    let track = panel::track(&optional(music(Endpoint::TrackPanel, body))?, id).unwrap_or_default();
    let mut details = Value::Null;
    let mut public = Value::Null;
    if !complete(&track) {
        let mut response = optional(music(Endpoint::TrackDetails, json!({"videoId":id})))?;
        if response["videoDetails"]["videoId"] == id {
            details = response["videoDetails"].take();
        }
        let kind = text(&track["videoType"]).or_else(|| text(&details["musicVideoType"]));
        let artists = credits(&track);
        let owner_needed = kind.is_none()
            || kind == Some(UPLOAD)
            || artists.is_empty()
            || artists.iter().all(|(_, id)| id.is_none());
        let title_missing = text(&track["title"]).is_none() && text(&details["title"]).is_none();
        if title_missing
            || (owner_needed && (channel(&details).is_none() || text(&details["author"]).is_none()))
        {
            let embed = optional(web(Page::Embed(id)))?;
            public["title"] = embed["title"].clone();
            if let Some(name) = text(&embed["author_name"]) {
                public["author"] = Value::from(name);
                if let Some(link) = text(&embed["author_url"]) {
                    public["channelId"] = json!(public::author(link, &web)?);
                }
            }
            if let Some(url) = text(&embed["thumbnail_url"]) {
                public["thumbnail"] = json!({"thumbnails":[{"url":url}]});
            }
        }
    }
    let details = merge(id, &details, &track, &public).ok_or(Failure::Format)?;
    Ok(Reply {
        status: Some("ok".into()),
        info: Some(json!({"videoDetails":details})),
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "track000001";
    const CH: &str = "UC1111111111111111111111";
    const OTHER: &str = "UC2222222222222222222222";
    fn panel_doc() -> Value {
        let row = json!({"videoId":ID,"title":{"runs":[{"text":"Test"}]},"lengthText":{"simpleText":"1:00:01"},
        "thumbnail":{"thumbnails":[{"url":"https://example.com/1","width":512},{"url":"https://example.com/2","width":512},{"url":"http://example.com/3","width":1024}]},
        "longBylineText":{"runs":[{"text":"Artist","navigationEndpoint":{"browseEndpoint":{"browseId":CH}}}]},
        "navigationEndpoint":{"watchEndpoint":{"videoId":ID,"watchEndpointMusicSupportedConfigs":{"watchEndpointMusicConfig":{"musicVideoType":"MUSIC_VIDEO_TYPE_ATV"}}}}});
        let panel = json!({"contents":[{"playlistPanelVideoRenderer":{"videoId":"track000002","title":{"simpleText":"Wrong"}}},{"playlistPanelVideoWrapperRenderer":{"primaryRenderer":{"playlistPanelVideoRenderer":row}}}]});
        let tab = json!({"tabRenderer":{"content":{"musicQueueRenderer":{"content":{"playlistPanelRenderer":panel}}}}});
        json!({"contents":{"singleColumnMusicWatchNextResultsRenderer":{"tabbedRenderer":{"watchNextTabbedResultsRenderer":{"tabs":[tab]}}}}})
    }
    #[test]
    fn exact_panel_match_suffices_for_song_link_and_credits() {
        let reply = fetch(
            ID,
            |ep, body| {
                assert!(matches!(ep, Endpoint::TrackPanel));
                assert_eq!(body["videoId"], ID);
                Ok(panel_doc())
            },
            |_| panic!(),
        )
        .unwrap();
        let data = reply.info.unwrap();
        let details = &data["videoDetails"];
        assert_eq!(details["title"], "Test");
        assert_eq!(details["artistIds"][0], CH);
        assert_eq!(
            details["thumbnail"]["thumbnails"][0]["url"],
            "https://example.com/2"
        );
        assert_eq!(details["lengthSeconds"], "3601");
        assert!(details.get("channelId").is_none());
    }

    #[test]
    fn wrong_video_details_never_supply_owner_or_title() {
        let result=fetch(ID,|ep,_|match ep{
            Endpoint::TrackPanel=>Ok(json!({})),
            Endpoint::TrackDetails=>Ok(json!({"videoDetails":{"videoId":"track000002","title":"Wrong","author":"Wrong","channelId":OTHER}})),
            _=>panic!()
        },|p|match p{
            Page::Embed(ID)=>Ok(json!({"title":"Correct","author_name":"Creator - Topic","author_url":format!("https://youtube.com/channel/{CH}")})),
            _=>panic!()
        }).unwrap().info.unwrap();
        assert_eq!(result["videoDetails"]["artists"], json!(["Creator"]));
        assert_eq!(result["videoDetails"]["artistIds"], json!([CH]));
        assert_eq!(result["videoDetails"]["title"], "Correct");
    }

    #[test]
    fn owner_pair_never_attaches_to_an_unrelated_artist() {
        let details = json!({"author":"B - Topic","channelId":CH,"title":"Track"});
        let mut track =
            json!({"artists":[{"name":"A"},{"name":"B"},{"name":"C","id":OTHER}],"length":"0:58"});
        let merged = merge(ID, &details, &track, &json!({"author":"Unknown"})).unwrap();
        assert_eq!(merged["artistIds"], json!([null, CH, OTHER]));
        assert_eq!(merged["artists"], json!(["A", "B", "C"]));
        track["videoType"] = json!(UPLOAD);
        let upload = merge(
            ID,
            &details,
            &track,
            &json!({"author":"New","channelId":OTHER}),
        )
        .unwrap();
        assert_eq!(upload["artists"], json!(["New"]));
        assert_eq!(upload["artistIds"], json!([OTHER]));
    }
    #[test]
    fn cancelled_expired_or_rate_limited_lookup_never_becomes_a_guest_request() {
        for problem in ["rate_limited", "session expired", "cancelled"] {
            let reply = fetch(ID, |_, _| Err(Failure::Stop(problem.into())), |_| panic!());
            assert!(matches!(reply,Err(Failure::Stop(s)) if s==problem));
        }
    }
}
