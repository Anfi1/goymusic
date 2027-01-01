use super::super::{check_call, resolve_user_data_dir, CatalogCall, CANCELLED};
use super::{session, transport, Failure};
use crate::{
    stream_cache::ResolvedStream,
    stream_disk::{self, Account, Request},
};
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RATE_LIMITED: &str = "rate_limited";
const UNAVAILABLE: &str = "Video unavailable";

#[derive(Default)]
struct Attempts {
    limited: Option<Instant>,
    miss: Option<(u64, Instant)>,
    unsupported: Option<(u64, Instant)>,
}

impl Attempts {
    fn permitted(&self, generation: u64, now: Instant) -> Result<bool, String> {
        if self.limited.is_some_and(|until| now < until) {
            return Err(RATE_LIMITED.into());
        }
        // В самостоятельной сборке пауза после двух промахов лишила бы доступа ко всей очереди.
        Ok(cfg!(feature = "standalone")
            || !self
                .unsupported
                .is_some_and(|(previous, until)| previous == generation && now < until))
    }

    // Один неподходящий трек не должен замедлять остальную очередь.
    fn report(&mut self, generation: u64, now: Instant, supported: bool) {
        if supported {
            self.miss = None;
            self.unsupported = None;
        } else if self
            .miss
            .is_some_and(|(previous, until)| previous == generation && now < until)
        {
            self.miss = None;
            self.unsupported = Some((generation, now + Duration::from_secs(30)));
        } else {
            self.miss = Some((generation, now + Duration::from_secs(30)));
        }
    }

    fn limit(&mut self, now: Instant, delay: Duration) {
        let until = now + delay;
        self.limited = Some(self.limited.map_or(until, |old| old.max(until)));
    }
}

static ATTEMPTS: Mutex<Attempts> = Mutex::new(Attempts {
    limited: None,
    unsupported: None,
    miss: None,
});

fn retry_delay(value: Option<&str>, now: SystemTime) -> Duration {
    let seconds = value.map(str::trim).and_then(|v| {
        v.parse::<u64>().ok().or_else(|| {
            let time = httpdate::parse_http_date(v).ok()?;
            Some(
                time.duration_since(now)
                    .unwrap_or_default()
                    .as_secs_f64()
                    .ceil() as u64,
            )
        })
    });
    Duration::from_secs(seconds.unwrap_or(60).clamp(1, i32::MAX as u64))
}

pub(super) fn rate_limited(headers: &ureq::http::HeaderMap) {
    let header = headers
        .get(ureq::http::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok());
    let delay = retry_delay(header, SystemTime::now());
    super::super::lock(&ATTEMPTS).limit(Instant::now(), delay);
}

#[derive(Debug, PartialEq)]
struct Direct<'a> {
    url: &'a str,
    gain: Option<f64>,
    expires: u64,
    alternate: Option<(&'a str, u64)>,
}

#[derive(Debug, PartialEq)]
struct HlsCandidate<'a> {
    url: &'a str,
    gain: Option<f64>,
    expires: u64,
}

#[derive(Debug, PartialEq)]
enum CandidateStream<'a> {
    Direct(Direct<'a>),
    Hls(HlsCandidate<'a>),
}

#[derive(Debug, PartialEq)]
enum ParsedPlayer<'a> {
    Ready(CandidateStream<'a>),
    Missing { loudness_db: Option<f64> },
    LoginRequired,
    Unavailable,
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

#[derive(PartialOrd, Ord, PartialEq, Eq)]
struct Rank {
    audio_only: bool,
    primary: bool,
    stereo: bool,
    quality: u64,
    bitrate: u64,
}

fn rank(item: &Value, combined: bool) -> Option<Rank> {
    if [
        "signatureCipher",
        "cipher",
        "drmFamilies",
        "licenseInfos",
        "targetDurationSec",
    ]
    .iter()
    .any(|key| !item[*key].is_null())
        || item["isDrc"] == true
        || item["audioTrack"]["audioIsDefault"] == false
    {
        return None;
    }
    let channels = if item["audioChannels"].is_null() {
        2
    } else {
        number(&item["audioChannels"])?
    };
    if channels == 0 {
        return None;
    }
    let length = if item["contentLength"].is_null() {
        None
    } else {
        Some(number(&item["contentLength"])?)
    };
    if length.is_some_and(|len| len == 0 || len > crate::progressive::MAX_TRACK) {
        return None;
    }
    let mime = item["mimeType"].as_str()?;
    let media = mime.split(';').next()?.trim();
    let audio_only = matches!(media, "audio/mp4" | "audio/webm")
        && item["width"].is_null()
        && item["height"].is_null();
    let bitrate = number(&item["bitrate"]).unwrap_or(0);
    let quality = if audio_only {
        number(&item["averageBitrate"]).unwrap_or(bitrate)
    } else {
        // Если отдельного аудио нет, FFmpeg читает только звуковую дорожку готового файла.
        // Из совмещенных форматов берем самый легкий с явно указанным аудиокодеком.
        if !combined
            || !matches!(media, "video/mp4" | "video/webm")
            || !mime
                .split(';')
                .skip(1)
                .filter_map(|s| s.trim().strip_prefix("codecs="))
                .flat_map(|s| s.trim_matches('"').split(','))
                .any(|c| matches!(c.trim(), "opus" | "vorbis") || c.trim().starts_with("mp4a."))
        {
            return None;
        }
        u64::MAX - length?
    };
    Some(Rank {
        audio_only,
        primary: item["audioTrack"]["audioIsDefault"] == true,
        stereo: channels <= 2,
        quality,
        bitrate,
    })
}

struct Candidate<'a> {
    rank: Rank,
    track: &'a Value,
    source: Direct<'a>,
}

fn pick<'a>(
    streams: &'a Value,
    gain: Option<f64>,
    expiry: Option<u64>,
    primary: Option<&Candidate<'_>>,
) -> Option<Candidate<'a>> {
    let mut best: Option<Candidate<'a>> = None;
    for (field, combined) in [("adaptiveFormats", false), ("formats", true)] {
        for item in streams[field].as_array().into_iter().flatten() {
            let Some(url) = item["url"].as_str() else {
                continue;
            };
            let track = &item["audioTrack"]["id"];
            let gain = gain
                .or_else(|| item["loudnessDb"].as_f64())
                .map(|v| v + 7.0)
                .filter(|v| v.is_finite());
            if primary
                .is_some_and(|p| p.source.url == url || p.track != track || p.source.gain != gain)
            {
                continue;
            }
            let Some(rank) = rank(item, combined) else {
                continue;
            };
            if (primary.is_some() && !rank.audio_only)
                || best.as_ref().is_some_and(|b| rank <= b.rank)
            {
                continue;
            }
            if url.len() > 16384
                || !url.bytes().all(|b| b.is_ascii_graphic())
                || !url::Url::parse(url).is_ok_and(|parsed| parsed.path() == "/videoplayback")
            {
                continue;
            }
            let Some(expires) = stream_disk::expiry(url, expiry) else {
                continue;
            };
            best = Some(Candidate {
                rank,
                track,
                source: Direct {
                    url,
                    gain,
                    expires,
                    alternate: None,
                },
            });
        }
    }
    best
}

fn choose<'a>(streams: &'a Value, gain: Option<f64>, expiry: Option<u64>) -> Option<Direct<'a>> {
    let mut best = pick(streams, gain, expiry, None)?;
    // Вторая по качеству запись может относиться к другому языку или уровню громкости.
    if best.rank.audio_only {
        best.source.alternate = pick(streams, gain, expiry, Some(&best))
            .map(|alt| (alt.source.url, alt.source.expires));
    }
    Some(best.source)
}

fn server_expiry(streams: &Value, started: u64) -> Option<Option<u64>> {
    let ttl = &streams["expiresInSeconds"];
    if ttl.is_null() {
        return Some(None);
    }
    ttl.as_u64()
        .or_else(|| ttl.as_str()?.parse().ok())
        .and_then(|s| started.checked_add(s))
        .map(Some)
}

fn hls_candidate<'a>(
    streams: &'a Value,
    gain_db: Option<f64>,
    expiry: Option<u64>,
    started: u64,
) -> Option<HlsCandidate<'a>> {
    let url = streams["hlsManifestUrl"].as_str()?;
    if !crate::progressive::youtube_hls_url(url) {
        return None;
    }
    let expires = crate::stream_expiry::expiry(url, started as i64, 6 * 3600)
        .and_then(|ts| u64::try_from(ts).ok())
        .map(|ts| expiry.map_or(ts, |e| e.min(ts)))
        .or(expiry)?;
    if expires <= started + 10 {
        return None;
    }
    Some(HlsCandidate {
        url,
        gain: gain_db.map(|v| v + 7.0).filter(|v| v.is_finite()),
        expires,
    })
}

fn parse_player<'a>(
    doc: &'a Value,
    video: &str,
    started: u64,
    fallback_loudness_db: Option<f64>,
    prefer_hls: bool,
) -> Result<ParsedPlayer<'a>, String> {
    match doc["playabilityStatus"]["status"].as_str() {
        Some("OK") => {}
        Some("LOGIN_REQUIRED") => return Ok(ParsedPlayer::LoginRequired),
        Some(_) => return Ok(ParsedPlayer::Unavailable),
        None => return Ok(ParsedPlayer::Missing { loudness_db: fallback_loudness_db }),
    }
    if doc["videoDetails"]["videoId"] != video {
        return Err("YouTube Music returned a different track".into());
    }
    let loudness_db = doc["playerConfig"]["audioConfig"]["loudnessDb"]
        .as_f64()
        .filter(|v| v.is_finite())
        .or(fallback_loudness_db);
    let streams = &doc["streamingData"];
    if doc["videoDetails"]["isLiveContent"] == true || !streams["licenseInfos"].is_null() {
        return Ok(ParsedPlayer::Missing { loudness_db });
    }
    let Some(expiry) = server_expiry(streams, started) else {
        return Ok(ParsedPlayer::Missing { loudness_db });
    };
    // Уровень в ответе YouTube задан относительно -7 LUFS, плеер приводит источники к -14.
    let hls_loudness = loudness_db.or_else(|| {
        streams["adaptiveFormats"]
            .as_array()?
            .iter()
            .find_map(|item| item["loudnessDb"].as_f64().filter(|v| v.is_finite()))
    });
    if prefer_hls {
        if let Some(hls) = hls_candidate(streams, hls_loudness, expiry, started) {
            return Ok(ParsedPlayer::Ready(CandidateStream::Hls(hls)));
        }
        if let Some(source) = choose(streams, loudness_db, expiry) {
            return Ok(ParsedPlayer::Ready(CandidateStream::Direct(source)));
        }
    } else {
        if let Some(source) = choose(streams, loudness_db, expiry) {
            return Ok(ParsedPlayer::Ready(CandidateStream::Direct(source)));
        }
        if let Some(hls) = hls_candidate(streams, hls_loudness, expiry, started) {
            return Ok(ParsedPlayer::Ready(CandidateStream::Hls(hls)));
        }
    }
    Ok(ParsedPlayer::Missing { loudness_db })
}

#[cfg(test)]
fn direct<'a>(doc: &'a Value, video: &str, started: u64) -> Result<Option<Direct<'a>>, String> {
    match parse_player(doc, video, started, None, false)? {
        ParsedPlayer::Ready(CandidateStream::Direct(source)) => Ok(Some(source)),
        ParsedPlayer::Ready(CandidateStream::Hls(_)) | ParsedPlayer::Missing { .. } => Ok(None),
        ParsedPlayer::LoginRequired | ParsedPlayer::Unavailable => Err(UNAVAILABLE.into()),
    }
}

fn client_order(skip_fast: bool, signed_in: bool) -> Vec<transport::PlayerClient> {
    use transport::PlayerClient;
    let mut order = Vec::with_capacity(5);
    if !skip_fast && signed_in {
        order.push(PlayerClient::WebRemix);
    }
    order.push(PlayerClient::VisionOs);
    order.push(PlayerClient::Ios);
    order.push(PlayerClient::AndroidVr);
    if signed_in {
        order.push(PlayerClient::TvHtml5);
    }
    if skip_fast || !signed_in {
        order.push(PlayerClient::WebRemix);
    }
    order
}

#[derive(Debug)]
enum OwnedStream {
    Direct {
        url: String,
        gain: Option<f64>,
        expires: u64,
        alternate: Option<(String, u64)>,
    },
    Hls {
        url: String,
        gain: Option<f64>,
        expires: u64,
    },
}

fn resolve_cascade(
    video: &str,
    skip_fast: bool,
    signed_in: bool,
    started: u64,
    mut fetch: impl FnMut(transport::PlayerClient) -> Result<Value, Failure>,
) -> Result<(Option<OwnedStream>, Option<String>), String> {
    let mut loudness_db: Option<f64> = None;
    let mut unavailable = false;
    let mut last_error: Option<String> = None;
    for client in client_order(skip_fast, signed_in) {
        let doc = match fetch(client) {
            Ok(doc) => doc,
            Err(Failure::Stop(reason))
                if !matches!(
                    reason.as_str(),
                    transport::UNAVAILABLE | transport::TIMED_OUT
                ) =>
            {
                return Err(reason);
            }
            Err(Failure::Stop(reason)) => {
                last_error = Some(reason);
                continue;
            }
            Err(_) => continue,
        };
        let prefer_hls = skip_fast || matches!(client, transport::PlayerClient::VisionOs);
        match parse_player(&doc, video, started, loudness_db, prefer_hls)? {
            ParsedPlayer::Ready(CandidateStream::Direct(source)) => {
                return Ok((
                    Some(OwnedStream::Direct {
                        url: source.url.to_owned(),
                        gain: source.gain,
                        expires: source.expires,
                        alternate: source.alternate.map(|(u, e)| (u.to_owned(), e)),
                    }),
                    None,
                ));
            }
            ParsedPlayer::Ready(CandidateStream::Hls(hls)) => {
                return Ok((
                    Some(OwnedStream::Hls {
                        url: hls.url.to_owned(),
                        gain: hls.gain,
                        expires: hls.expires,
                    }),
                    None,
                ));
            }
            ParsedPlayer::Missing { loudness_db: seen } => {
                if seen.is_some() {
                    loudness_db = seen;
                }
            }
            ParsedPlayer::LoginRequired => {
                unavailable = true;
            }
            ParsedPlayer::Unavailable => {
                unavailable = true;
            }
        }
    }
    if unavailable {
        return Ok((None, Some(UNAVAILABLE.into())));
    }
    Ok((None, last_error))
}

pub(in super::super) fn resolve(
    ticket: Option<&Request>,
    video: &str,
    skip_fast: bool,
    call: &CatalogCall,
    deadline: Instant,
) -> Result<Option<ResolvedStream>, String> {
    check_call(call)?;
    let generation = stream_disk::session_generation();
    if !super::super::lock(&ATTEMPTS).permitted(generation, Instant::now())? {
        return Ok(None);
    }
    let Some(ticket) = ticket.filter(|t| t.allow_native()) else {
        return Ok(None);
    };
    if Instant::now() >= deadline {
        return Err("Audio stream timed out".into());
    }
    let account = Account::current();
    let data = if account.is_none() {
        Some(resolve_user_data_dir()?)
    } else {
        None
    };
    let available = || -> Result<bool, String> {
        check_call(call)?;
        if !ticket.current() {
            return Err(CANCELLED.into());
        }
        if let Some(data) = &data {
            return super::guest_allowed(call, generation, data);
        }
        Ok(true)
    };
    if !available()? {
        return Ok(None);
    }
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let signed_in = account.is_some();
    let vd = transport::visitor_data(skip_fast, call, deadline);
    let (stream, fallback_err) = resolve_cascade(video, skip_fast, signed_in, started, |client| {
        if !available().map_err(Failure::Stop)? {
            return Err(Failure::Stop(CANCELLED.into()));
        }
        let client_deadline = if cfg!(feature = "standalone") {
            deadline.min(Instant::now() + Duration::from_secs(8))
        } else {
            deadline.min(Instant::now() + Duration::from_millis(2500))
        };
        let result = if client.supports_auth() {
            match account.as_ref() {
                Some(account) => session::request(account, call, |headers| {
                    transport::player_request(client, video, started, Some(headers), None, call, client_deadline)
                }),
                None => transport::player_request(client, video, started, None, None, call, client_deadline),
            }
        } else {
            transport::player_request(client, video, started, None, vd.as_deref(), call, client_deadline)
        };
        if !available().map_err(Failure::Stop)? {
            return Err(Failure::Stop(CANCELLED.into()));
        }
        result
    })?;
    if !available()? {
        return Err(CANCELLED.into());
    }
    let Some(stream) = stream else {
        super::super::lock(&ATTEMPTS).report(generation, Instant::now(), false);
        if let Some(reason) = fallback_err {
            return Err(reason);
        }
        return Ok(None);
    };
    super::super::lock(&ATTEMPTS).report(generation, Instant::now(), true);
    check_call(call)?;
    let registered = match stream {
        OwnedStream::Direct {
            url,
            gain,
            expires,
            alternate,
        } => {
            let alt = alternate.as_ref().map(|(u, e)| (u.as_str(), *e));
            ticket.fresh(&url, gain, expires, alt)
        }
        OwnedStream::Hls { url, gain, expires } => {
            crate::progressive::register_youtube_hls(url).map(|proxy_url| {
                let mut resolved = ResolvedStream::new(proxy_url, gain);
                resolved.expires = Some(expires);
                resolved
            })
        }
    };
    if !ticket.current() {
        return Err(CANCELLED.into());
    }
    Ok(registered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VID: &str = "videoQA9801";

    fn format(tag: &str, rate: u64) -> Value {
        json!({
            "mimeType":"audio/webm; codecs=\"opus\"",
            "url":format!("https://fixture.googlevideo.com/videoplayback?track={tag}&x=ab%2Bcd%2Fef&expire=4102444800"),
            "bitrate":rate
        })
    }

    fn fixture() -> Value {
        json!({
            "videoDetails":{"videoId":VID},
            "playabilityStatus":{"status":"OK"},
            "playerConfig":{"audioConfig":{"loudnessDb":-3.75,"perceptualLoudnessDb":-10.75}},
            "streamingData":{"adaptiveFormats":[format("ok",160000)],"expiresInSeconds":"1800"}
        })
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn highest_bitrate_of_default_stereo_track_is_selected_without_url_changes() {
        let mut dubbed = format("dub", 300000);
        dubbed["audioTrack"] = json!({"audioIsDefault":false});
        let mut video = format("video", 500000);
        video["mimeType"] = json!("video/mp4");
        let mut stereo = format("stereo", 160000);
        stereo["audioTrack"] = json!({"audioIsDefault":true});
        let mut multi = stereo.clone();
        multi["audioChannels"] = json!(6);
        multi["bitrate"] = json!(360000);
        let mut low = stereo.clone();
        low["bitrate"] = json!(64000);
        let items = [
            format("other", 220000),
            video,
            dubbed,
            low,
            stereo.clone(),
            multi,
        ];
        let streams = json!({"adaptiveFormats":items});
        assert_eq!(choose(&streams, None, None).unwrap().url,"https://fixture.googlevideo.com/videoplayback?track=stereo&x=ab%2Bcd%2Fef&expire=4102444800");
    }

    #[test]
    fn only_direct_audio_is_eligible() {
        for (field, value) in [
            ("url", json!("https://unrelated.invalid/videoplayback")),
            ("url", json!("https://fixture.googlevideo.com/test")),
            ("url", json!("http://fixture.googlevideo.com/videoplayback")),
            (
                "url",
                json!("https://x@fixture.googlevideo.com/videoplayback"),
            ),
            ("url", Value::Null),
            ("signatureCipher", json!("unsupported")),
            ("cipher", json!("unsupported")),
            ("drmFamilies", json!(["unsupported"])),
            ("isDrc", json!(true)),
            ("targetDurationSec", json!(2)),
            ("mimeType", json!("video/webm")),
        ] {
            let mut item = format("test", 100);
            item[field] = value;
            assert!(
                choose(&json!({"adaptiveFormats":[item]}), None, None).is_none(),
                "{field}"
            );
        }
    }

    #[test]
    fn expired_duplicate_and_unrelated_candidates_do_not_replace_the_usable_audio() {
        let mut doc = fixture();
        let mut expired = format("expired", 400000);
        expired["url"] = json!("https://fixture.googlevideo.com/videoplayback?expire=1");
        let primary = format("primary", 160000);
        let mut spare = format("spare", 128000);
        let started = now();
        doc["streamingData"]["adaptiveFormats"] = json!([expired, primary, primary, spare]);
        let source = direct(&doc, VID, started).unwrap().unwrap();
        assert_eq!(source.url, primary["url"].as_str().unwrap());
        assert_eq!(
            source.alternate,
            Some((spare["url"].as_str().unwrap(), started + 1800))
        );
        for key in [
            "audioTrack",
            "loudnessDb",
            "audioChannels",
            "signatureCipher",
        ] {
            spare = format("spare", 128000);
            spare[key] = match key {
                "audioTrack" => json!({"id":"other"}),
                "audioChannels" => json!(0),
                "loudnessDb" => json!(-5.0),
                _ => json!("unsupported"),
            };
            doc["playerConfig"] = Value::Null;
            doc["streamingData"]["adaptiveFormats"] = json!([primary, spare, primary]);
            assert_eq!(direct(&doc, VID, started).unwrap().unwrap().alternate, None);
        }
    }

    #[test]
    fn compatible_reserve_survives_an_unrelated_higher_bitrate_candidate() {
        let started = now();
        let mut doc = fixture();
        doc["playerConfig"] = Value::Null;
        let primary = format("primary", 160000);
        let mut other = format("other", 150000);
        other["audioTrack"] = json!({"id":"other"});
        let mut loud = format("loud", 140000);
        loud["loudnessDb"] = json!(1.5);
        let spare = format("spare", 128000);
        let lower = format("small", 96000);
        for entries in [
            json!([primary, other, loud, spare, lower]),
            json!([lower, spare, loud, other, primary]),
            json!([other, spare, loud, primary, primary, lower]),
            json!([primary, loud, spare, lower, other]),
            json!([primary, loud, spare, lower]),
        ] {
            doc["streamingData"]["adaptiveFormats"] = entries;
            let source = direct(&doc, VID, started).unwrap().unwrap();
            assert_eq!(source.url, primary["url"].as_str().unwrap());
            assert_eq!(
                source.alternate,
                Some((spare["url"].as_str().unwrap(), started + 1800))
            );
        }
    }

    #[test]
    fn equal_quality_keeps_server_order_for_both_audio_urls() {
        let started = now();
        let mut doc = fixture();
        let primary = format("first", 128000);
        let second = format("second", 128000);
        let third = format("third", 128000);
        let mut other = format("other", 128000);
        other["audioTrack"] = json!({"id":"other"});
        for entries in [
            json!([primary, primary, second, third]),
            json!([primary, other, second, third]),
        ] {
            doc["streamingData"]["adaptiveFormats"] = entries;
            let source = direct(&doc, VID, started).unwrap().unwrap();
            assert_eq!(source.url, primary["url"].as_str().unwrap());
            assert_eq!(
                source.alternate,
                Some((second["url"].as_str().unwrap(), started + 1800))
            );
        }
    }

    #[test]
    fn smallest_complete_file_with_audio_is_used_only_when_no_audio_only_format_exists() {
        let mut doc = fixture();
        let mut small = format("small", 900000);
        small["mimeType"] = json!("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"");
        small["contentLength"] = json!("12345678");
        let mut big = small.clone();
        big["url"] = format("big", 1)["url"].clone();
        big["contentLength"] = json!(24000000);
        doc["streamingData"]["formats"] = json!([big, small]);
        let source = direct(&doc, VID, now()).unwrap().unwrap();
        assert!(source.url.contains("track=ok"));
        assert_eq!(source.alternate, None);
        doc["streamingData"]["adaptiveFormats"] = json!([small]);
        assert!(direct(&doc, VID, now())
            .unwrap()
            .unwrap()
            .url
            .contains("track=small"));
        doc["streamingData"]["formats"] = json!([small, format("audio", 64000)]);
        assert!(direct(&doc, VID, now())
            .unwrap()
            .unwrap()
            .url
            .contains("track=audio"));
        for length in [
            Value::Null,
            json!("0"),
            json!(crate::progressive::MAX_TRACK + 1),
        ] {
            small["contentLength"] = length;
            doc["streamingData"]["formats"] = json!([small]);
            assert_eq!(direct(&doc, VID, now()).unwrap(), None);
        }
        small["contentLength"] = json!("456789");
        small["mimeType"] = json!("video/mp4; codecs=\"avc1.42E01E\"");
        doc["streamingData"]["formats"] = json!([small]);
        assert_eq!(direct(&doc, VID, now()).unwrap(), None);
    }

    #[test]
    fn youtube_gain_matches_the_existing_target_and_expiry_uses_the_earlier_deadline() {
        let start = now();
        let mut doc = fixture();
        let result = direct(&doc, VID, start).unwrap().unwrap();
        assert_eq!(result.gain, Some(3.25));
        assert_eq!(result.expires, start + 1800);
        doc["playerConfig"]["audioConfig"]["loudnessDb"] = Value::Null;
        doc["streamingData"]["adaptiveFormats"][0]["url"] = json!(format!(
            "https://fixture.googlevideo.com/videoplayback?expire={}",
            start + 300
        ));
        let result = direct(&doc, VID, start).unwrap().unwrap();
        assert_eq!(result.gain, None);
        assert_eq!(result.expires, start + 300);
        doc["streamingData"]["adaptiveFormats"][0]["loudnessDb"] = json!(-8.0);
        assert_eq!(direct(&doc, VID, start).unwrap().unwrap().gain, Some(-1.0));
        for ttl in [json!("5"), json!("bad"), json!(false), json!(u64::MAX)] {
            doc["streamingData"]["expiresInSeconds"] = ttl;
            assert!(direct(&doc, VID, start).unwrap().is_none());
        }
    }

    #[test]
    fn never_returns_another_track_or_an_explicitly_denied_stream() {
        let mut doc = fixture();
        assert!(direct(&doc, "videoQA9802", now()).is_err());
        for status in [
            "LOGIN_REQUIRED",
            "UNPLAYABLE",
            "ERROR",
            "AGE_CHECK_REQUIRED",
        ] {
            doc["playabilityStatus"]["status"] = json!(status);
            assert_eq!(direct(&doc, VID, now()).unwrap_err(), UNAVAILABLE);
        }
        let mut doc = fixture();
        doc["streamingData"]["adaptiveFormats"] = json!([]);
        assert!(direct(&doc, VID, now()).unwrap().is_none());
        for field in ["/videoDetails/isLiveContent", "/streamingData/licenseInfos"] {
            let mut doc = fixture();
            let (obj, key) = field.rsplit_once('/').unwrap();
            doc.pointer_mut(obj).unwrap()[key] = json!(true);
            assert!(direct(&doc, VID, now()).unwrap().is_none());
        }
    }

    #[test]
    fn retry_after_handles_http_date_seconds_and_bad_headers() {
        let now = UNIX_EPOCH + Duration::from_secs(1700000000);
        let date = httpdate::fmt_http_date(now + Duration::from_secs(110));
        for (header, expected) in [
            (Some(date.as_str()), 110),
            (Some(" 27 "), 27),
            (None, 60),
            (Some("bogus"), 60),
            (Some("0"), 1),
        ] {
            assert_eq!(retry_delay(header, now), Duration::from_secs(expected));
        }
    }

    #[test]
    fn cooldown_needs_repeated_misses_and_never_weakens_a_rate_limit() {
        let now = Instant::now();
        let mut gate = Attempts::default();
        gate.report(8, now, false);
        assert_eq!(gate.permitted(8, now), Ok(true));
        gate.report(8, now, true);
        gate.report(8, now, false);
        assert_eq!(gate.permitted(8, now), Ok(true));
        gate.report(8, now, false);
        assert_eq!(gate.permitted(8, now), Ok(cfg!(feature = "standalone")));
        assert_eq!(gate.permitted(9, now), Ok(true));
        assert_eq!(gate.permitted(8, now + Duration::from_secs(30)), Ok(true));
        gate.limit(now, Duration::from_secs(40));
        gate.limit(now, Duration::from_secs(1));
        assert_eq!(
            gate.permitted(8, now + Duration::from_secs(39)),
            Err(RATE_LIMITED.into())
        );
        assert_eq!(gate.permitted(8, now + Duration::from_secs(40)), Ok(true));
    }

    #[test]
    fn ciphered_web_remix_falls_back_to_visionos_and_preserves_loudness() {
        let started = now();
        let mut web = fixture();
        web["streamingData"]["adaptiveFormats"] = json!([{
            "mimeType": "audio/webm; codecs=\"opus\"",
            "signatureCipher": "s=abc&url=https://fixture.googlevideo.com/videoplayback",
            "bitrate": 160000
        }]);
        let mut vision = fixture();
        vision["playerConfig"] = Value::Null;
        vision["streamingData"]["adaptiveFormats"] = json!([format("vision", 128000)]);
        let mut seen = Vec::new();
        let (stream, err) = resolve_cascade(VID, false, true, started, |client| {
            seen.push(std::mem::discriminant(&client));
            match client {
                transport::PlayerClient::WebRemix => Ok(web.clone()),
                transport::PlayerClient::VisionOs => Ok(vision.clone()),
                _ => panic!("unexpected fallback client"),
            }
        })
        .unwrap();
        assert!(err.is_none());
        assert_eq!(seen.len(), 2);
        match stream.unwrap() {
            OwnedStream::Direct { url, gain, .. } => {
                assert!(url.contains("track=vision"));
                assert_eq!(gain, Some(3.25));
            }
            _ => panic!("expected direct stream"),
        }
    }

    #[test]
    fn skip_fast_and_guest_orders_prefer_visionos_and_include_tv_only_when_signed_in() {
        use transport::PlayerClient;
        let guest: Vec<_> = client_order(true, false)
            .into_iter()
            .map(|c| std::mem::discriminant(&c))
            .collect();
        assert_eq!(
            guest,
            vec![
                std::mem::discriminant(&PlayerClient::VisionOs),
                std::mem::discriminant(&PlayerClient::Ios),
                std::mem::discriminant(&PlayerClient::AndroidVr),
                std::mem::discriminant(&PlayerClient::WebRemix),
            ]
        );
        let guest_normal: Vec<_> = client_order(false, false)
            .into_iter()
            .map(|c| std::mem::discriminant(&c))
            .collect();
        assert_eq!(guest_normal, guest);
        let auth_normal: Vec<_> = client_order(false, true)
            .into_iter()
            .map(|c| std::mem::discriminant(&c))
            .collect();
        assert_eq!(auth_normal[0], std::mem::discriminant(&PlayerClient::WebRemix));
        assert_eq!(auth_normal[1], std::mem::discriminant(&PlayerClient::VisionOs));
        let auth: Vec<_> = client_order(true, true)
            .into_iter()
            .map(|c| std::mem::discriminant(&c))
            .collect();
        assert_eq!(auth.len(), 5);
        assert_eq!(auth[0], std::mem::discriminant(&PlayerClient::VisionOs));
        assert_eq!(auth[1], std::mem::discriminant(&PlayerClient::Ios));
        assert_eq!(auth[3], std::mem::discriminant(&PlayerClient::TvHtml5));
        assert_eq!(auth[4], std::mem::discriminant(&PlayerClient::WebRemix));
    }

    #[test]
    fn login_required_falls_through_and_rate_limit_stops_immediately() {
        let started = now();
        let mut denied = fixture();
        denied["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
        let mut web = fixture();
        web["streamingData"]["adaptiveFormats"] = json!([format("web", 128000)]);
        let mut calls = 0;
        let (stream, _) = resolve_cascade(VID, false, false, started, |client| {
            calls += 1;
            match client {
                transport::PlayerClient::WebRemix => Ok(web.clone()),
                _ => Ok(denied.clone()),
            }
        })
        .unwrap();
        assert_eq!(calls, 4);
        assert!(matches!(stream, Some(OwnedStream::Direct { url, .. }) if url.contains("track=web")));

        let mut limit_calls = 0;
        let err = resolve_cascade(VID, false, true, started, |_| {
            limit_calls += 1;
            Err(Failure::Stop(RATE_LIMITED.into()))
        });
        assert_eq!(limit_calls, 1);
        assert_eq!(err.unwrap_err(), RATE_LIMITED);
    }

    #[test]
    fn hls_manifest_fallback_accepts_only_valid_googlevideo_manifests() {
        let started = now();
        let mut doc = fixture();
        doc["streamingData"]["adaptiveFormats"] = json!([]);
        doc["streamingData"]["hlsManifestUrl"] = json!(
            format!("https://manifest.googlevideo.com/api/manifest/hls_variant/expire/{}/index.m3u8", started + 1800)
        );
        let parsed = parse_player(&doc, VID, started, None, false).unwrap();
        assert!(matches!(parsed, ParsedPlayer::Ready(CandidateStream::Hls(_))));

        for bad in [
            "http://manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8",
            "https://evil.example/api/manifest/hls_variant/index.m3u8",
            "https://user@manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8",
        ] {
            doc["streamingData"]["hlsManifestUrl"] = json!(bad);
            assert!(matches!(
                parse_player(&doc, VID, started, None, false).unwrap(),
                ParsedPlayer::Missing { .. }
            ));
        }
    }

    #[test]
    fn prefer_hls_selects_hls_over_direct_when_both_are_available() {
        let started = now();
        let mut doc = fixture();
        doc["streamingData"]["hlsManifestUrl"] = json!(
            format!("https://manifest.googlevideo.com/api/manifest/hls_variant/expire/{}/index.m3u8", started + 1800)
        );
        assert!(matches!(
            parse_player(&doc, VID, started, None, false).unwrap(),
            ParsedPlayer::Ready(CandidateStream::Direct(_))
        ));
        assert!(matches!(
            parse_player(&doc, VID, started, None, true).unwrap(),
            ParsedPlayer::Ready(CandidateStream::Hls(_))
        ));
    }
}
