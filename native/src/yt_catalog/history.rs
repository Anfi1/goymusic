use super::super::{youtube_video_id, CatalogCall, Reply};
use super::{session, transport, Failure};
use crate::stream_disk::Account;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use url::Url;

const UNCONFIRMED: &str = "YouTube Music did not confirm the history entry";

fn destination(doc: &Value, video: &str) -> Option<Url> {
    if !youtube_video_id(video)
        || doc.get("error").is_some()
        || doc["videoDetails"]
            .get("videoId")
            .is_some_and(|id| id != video)
        || doc["playabilityStatus"]
            .get("status")
            .is_some_and(|s| s != "OK")
    {
        return None;
    }
    let raw = doc["playbackTracking"]["videostatsPlaybackUrl"]["baseUrl"].as_str()?;
    // К этому запросу прилагаются заголовки учетной записи. Ссылку из ответа
    // принимаем только для одного пути и только для уже начатого трека.
    if raw.len() > 16384
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str()?,
            "s.youtube.com" | "www.youtube.com" | "music.youtube.com"
        )
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.path() != "/api/stats/playback"
    {
        return None;
    }
    let (mut matched, mut client, mut version) = (false, false, false);
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "docid" if !matched && value == video => matched = true,
            "c" if !client && value == "WEB_REMIX" => client = true,
            "ver" if !version && value == "2" => version = true,
            "docid" | "cpn" | "c" | "ver" => return None,
            _ => {}
        }
    }
    matched.then_some(url)
}

fn append_session(url: &mut Url) -> Result<(), Failure> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Failure::Stop(UNCONFIRMED.into()))?;
    let cpn: String = bytes
        .iter()
        .map(|b| ALPHABET[(b & 63) as usize] as char)
        .collect();
    for (name, value) in [("ver", "2"), ("c", "WEB_REMIX")] {
        if !url.query_pairs().any(|(k, _)| k == name) {
            url.query_pairs_mut().append_pair(name, value);
        }
    }
    url.query_pairs_mut().append_pair("cpn", &cpn);
    Ok(())
}

pub(super) fn record(
    account: &Account,
    video: &str,
    call: &CatalogCall,
    deadline: Instant,
    dispatched: &mut bool,
) -> Result<Reply, Failure> {
    if !youtube_video_id(video) {
        return Err(Failure::Stop("Invalid YouTube video ID".into()));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let doc = session::request(account, call, |headers| {
        *dispatched = true;
        transport::catalog(
            transport::Endpoint::History,
            transport::player_parameters(video, now),
            Some(headers),
            call,
            deadline,
        )
    })?;
    let mut url = destination(&doc, video).ok_or_else(|| Failure::Stop(UNCONFIRMED.into()))?;
    append_session(&mut url)?;
    session::with_headers(account, call, |headers| {
        transport::submit_history(url, headers, call, deadline)
    })?;
    Ok(Reply {
        status: Some("ok".into()),
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VID: &str = "test0000001";

    fn doc(base_url: &str) -> serde_json::Value {
        serde_json::json!({ "playbackTracking": { "videostatsPlaybackUrl": { "baseUrl": base_url } } })
    }

    #[test]
    fn accepts_allowed_domains_without_video_details() {
        for raw in [
            "https://s.youtube.com/api/stats/playback?docid=test0000001",
            "https://www.youtube.com/api/stats/playback?docid=test0000001",
            "https://music.youtube.com/api/stats/playback?ns=yt&docid=test0000001&el=detailpage",
        ] {
            assert_eq!(
                destination(&doc(raw), VID).as_ref().map(|u| u.as_str()),
                Some(raw)
            );
        }
    }

    #[test]
    fn validates_optional_video_details_id() {
        let raw = "https://music.youtube.com/api/stats/playback?docid=test0000001";
        let ok = serde_json::json!({ "playbackTracking": { "videostatsPlaybackUrl": { "baseUrl": raw } }, "videoDetails": { "videoId": VID } });
        let bad = serde_json::json!({ "playbackTracking": { "videostatsPlaybackUrl": { "baseUrl": raw } }, "videoDetails": { "videoId": "test0000002" } });
        assert_eq!(
            destination(&ok, VID).as_ref().map(|u| u.as_str()),
            Some(raw)
        );
        assert!(destination(&bad, VID).is_none());
    }

    #[test]
    fn rejects_disallowed_scheme_and_hosts() {
        for raw in [
            "http://s.youtube.com/api/stats/playback?docid=test0000001",
            "https://youtube.com/api/stats/playback?docid=test0000001",
            "https://m.youtube.com/api/stats/playback?docid=test0000001",
            "https://s.youtube.com.example/api/stats/playback?docid=test0000001",
            "https://evil.example/api/stats/playback?docid=test0000001",
        ] {
            assert!(destination(&doc(raw), VID).is_none(), "{}", raw);
        }
    }

    #[test]
    fn rejects_port_userinfo_and_fragment() {
        for raw in [
            "https://s.youtube.com:8443/api/stats/playback?docid=test0000001",
            "https://user@s.youtube.com/api/stats/playback?docid=test0000001",
            "https://user:pass@music.youtube.com/api/stats/playback?docid=test0000001",
            "https://s.youtube.com/api/stats/playback?docid=test0000001#frag",
        ] {
            assert!(destination(&doc(raw), VID).is_none(), "{}", raw);
        }
    }

    #[test]
    fn rejects_wrong_path_and_invalid_docid() {
        for raw in [
            "https://s.youtube.com/api/stats/watchtime?docid=test0000001",
            "https://s.youtube.com/api/stats/playback/?docid=test0000001",
            "https://s.youtube.com/api/stats/playback/extra?docid=test0000001",
            "https://s.youtube.com/api/stats/playback?ns=yt",
            "https://s.youtube.com/api/stats/playback?docid=test0000002",
            "https://s.youtube.com/api/stats/playback?docid=test0000001&docid=test0000001",
            "https://s.youtube.com/api/stats/playback?docid=test0000001&docid=test0000002",
        ] {
            assert!(destination(&doc(raw), VID).is_none(), "{}", raw);
        }
    }

    #[test]
    fn rejects_override_fields_and_missing_url() {
        for raw in [
            "https://s.youtube.com/api/stats/playback?docid=test0000001&cpn=abc123",
            "https://www.youtube.com/api/stats/playback?docid=test0000001&c=other",
            "https://music.youtube.com/api/stats/playback?docid=test0000001&ver=1",
            "https://music.youtube.com/api/stats/playback?docid=test0000001&ver=2&ver=2",
            "not-a-valid-url",
        ] {
            assert!(destination(&doc(raw), VID).is_none(), "{}", raw);
        }
        assert!(destination(&serde_json::json!({}), VID).is_none());
        assert!(destination(&serde_json::json!({"playbackTracking": {}}), VID).is_none());
    }

    #[test]
    fn appends_new_session_to_original_query_and_uses_utc_day() {
        let mut url =
            Url::parse("https://s.youtube.com/api/stats/playback?docid=test0000001&ns=A%2BB")
                .unwrap();
        append_session(&mut url).unwrap();
        assert_eq!(
            transport::player_parameters(VID, 86400 * 21001 + 5),
            json!({"videoId":VID,"playbackContext":{"contentPlaybackContext":{"signatureTimestamp":21000}}})
        );
        assert!(url
            .query()
            .unwrap()
            .starts_with("docid=test0000001&ns=A%2BB&ver=2&c=WEB_REMIX&cpn="));
        let cpn = url.query_pairs().last().unwrap().1;
        assert_eq!(cpn.len(), 16);
        assert!(cpn
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')));
    }
    #[test]
    fn preserves_compatible_existing_params_once() {
        let d = doc("https://s.youtube.com/api/stats/playback?docid=test0000001&c=WEB_REMIX&ver=2");
        let mut url = destination(&d, VID).unwrap();
        append_session(&mut url).unwrap();
        assert_eq!(url.query_pairs().count(), 4);
    }

    #[test]
    fn rejects_unplayable_or_failed_responses() {
        for field in [
            json!({"playabilityStatus":{"status":"ERROR"}}),
            json!({"error":{}}),
        ] {
            let mut item = doc("https://s.youtube.com/api/stats/playback?docid=test0000001");
            item.as_object_mut()
                .unwrap()
                .extend(field.as_object().unwrap().clone());
            assert!(destination(&item, VID).is_none());
        }
    }
}
