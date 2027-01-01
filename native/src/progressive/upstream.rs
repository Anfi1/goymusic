use std::{io::Read, sync::OnceLock, time::Duration};

use ureq::http::HeaderMap;
use url::Url;

use super::ranges::{self, Extent, Range};

const MAX_REDIRECTS: usize = 5;
const MAX_YT_SEGMENT: usize = 8 * 1024 * 1024;
const BAD_GATEWAY: u16 = 502;
const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36"
);

pub(super) struct Source {
    pub extent: Extent,
    pub mime: String,
    pub validator: Option<String>,
    pub body: Box<dyn Read + Send>,
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        crate::direct_network::agent(
            ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_resolve(Some(Duration::from_secs(10)))
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_recv_response(Some(Duration::from_secs(10)))
                .timeout_per_read(Some(Duration::from_secs(10))),
        )
    })
}

fn safe_reference(value: &str) -> bool {
    if value.contains('\\') || value.bytes().any(|byte| byte.is_ascii_control()) {
        return false;
    }
    let authority = value
        .strip_prefix("//")
        .or_else(|| value.split_once("://").map(|(_, rest)| rest));
    authority.is_none_or(|rest| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        !host.is_empty() && !host.contains('@')
    })
}

fn yandex_host(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.ends_with(".storage.yandex.net")
            || (host == "api.music.yandex.net"
                && (url.path().starts_with("/get-") || url.path().starts_with("/download-info/")))
    })
}

fn soundcloud(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|host| host.ends_with(".sndcdn.com") || host.ends_with(".soundcloud.cloud"))
}

fn allowed_url(url: &Url) -> bool {
    if soundcloud(url) {
        return crate::sc_likes::soundcloud_cdn(url);
    }
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.fragment().is_none()
        && !url.path().to_ascii_lowercase().contains(".m3u8")
        && (yandex_host(url)
            || url.host_str().is_some_and(|host| {
                host == "googlevideo.com"
                    || host.ends_with(".googlevideo.com")
                    || host == "youtube.com"
                    || host.ends_with(".youtube.com")
            }))
}

fn checked_url(url: &str) -> Option<Url> {
    let (scheme, _) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") || !safe_reference(url) {
        return None;
    }
    Url::parse(url).ok().filter(allowed_url)
}

pub(super) fn allowed(url: &str) -> bool {
    checked_url(url).is_some_and(|u| !yandex_host(&u) && !soundcloud(&u))
}

pub(super) fn allowed_yandex(url: &str) -> bool {
    checked_url(url).is_some_and(|u| yandex_host(&u))
}

pub(super) fn allowed_sc(url: &str) -> bool {
    url.len() <= 16_384
        && !url.chars().any(char::is_whitespace)
        && checked_url(url).is_some_and(|u| soundcloud(&u))
}

fn youtube_hls_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| {
            host == "googlevideo.com" || host.ends_with(".googlevideo.com")
        })
        && (url.path().starts_with("/api/manifest/hls_")
            || url.path().to_ascii_lowercase().contains(".m3u8"))
}

pub(super) fn allowed_yt_hls(url: &str) -> bool {
    if url.len() > 16_384 || url.chars().any(char::is_whitespace) || !safe_reference(url) {
        return false;
    }
    let Some((scheme, _)) = url.split_once("://") else {
        return false;
    };
    scheme.eq_ignore_ascii_case("https") && Url::parse(url).ok().is_some_and(|u| youtube_hls_url(&u))
}

pub(super) fn allowed_yt_segment(url: &str) -> bool {
    if url.len() > 16_384 || url.chars().any(char::is_whitespace) || !safe_reference(url) {
        return false;
    }
    let Some((scheme, _)) = url.split_once("://") else {
        return false;
    };
    scheme.eq_ignore_ascii_case("https")
        && Url::parse(url).ok().is_some_and(|u| {
            u.scheme() == "https"
                && u.username().is_empty()
                && u.password().is_none()
                && u.port_or_known_default() == Some(443)
                && u.fragment().is_none()
                && u.host_str().is_some_and(|host| {
                    host == "googlevideo.com" || host.ends_with(".googlevideo.com")
                })
        })
}

fn redirect(current: &Url, location: &str, yt_seg: bool) -> Result<Url, u16> {
    if location.is_empty() {
        return Err(BAD_GATEWAY);
    }
    if !safe_reference(location) {
        return Err(403);
    }
    let target = current.join(location).map_err(|_| BAD_GATEWAY)?;
    if yt_seg {
        return if allowed_yt_segment(target.as_str()) {
            Ok(target)
        } else {
            Err(403)
        };
    }
    if allowed_url(&target)
        && yandex_host(current) == yandex_host(&target)
        && soundcloud(current) == soundcloud(&target)
    {
        Ok(target)
    } else {
        Err(403)
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, u16> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().map(|value| value.to_str()).transpose();
    if values.next().is_some() {
        return Err(BAD_GATEWAY);
    }
    value.map_err(|_| BAD_GATEWAY)
}

fn media_type(headers: &HeaderMap) -> Result<&str, u16> {
    if header(headers, "content-encoding")?
        .is_some_and(|encoding| !encoding.trim().eq_ignore_ascii_case("identity"))
    {
        return Err(BAD_GATEWAY);
    }
    let mime = header(headers, "content-type")?.unwrap_or("application/octet-stream");
    let media = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if (media.starts_with("audio/") || media.starts_with("video/"))
        && !media.contains("mpegurl")
        && !media.contains("m3u8")
        || matches!(
            media.as_str(),
            "application/octet-stream" | "binary/octet-stream"
        )
    {
        Ok(mime)
    } else {
        Err(BAD_GATEWAY)
    }
}

fn range_header(range: Range) -> Result<String, u16> {
    match range.end {
        Some(end) if end > range.start => Ok(format!("bytes={}-{}", range.start, end - 1)),
        Some(_) => Err(416),
        None => Ok(format!("bytes={}-", range.start)),
    }
}

fn open(
    mut current: Url,
    range: Option<Range>,
    yt_seg: bool,
) -> Result<(Url, ureq::http::Response<ureq::Body>), u16> {
    let requested = range.map(range_header).transpose()?;
    for hop in 0..=MAX_REDIRECTS {
        let mut request = agent()
            .get(current.as_str())
            .header("User-Agent", USER_AGENT)
            .header("Accept", "*/*")
            .header("Accept-Encoding", "identity");
        if let Some(value) = &requested {
            request = request.header("Range", value.as_str());
        }
        if soundcloud(&current) {
            request = request
                .header("Referer", "https://soundcloud.com/")
                .header("Origin", "https://soundcloud.com");
        } else if !yandex_host(&current) {
            request = request
                .header("Referer", "https://music.youtube.com/")
                .header("Origin", "https://music.youtube.com");
        }
        let response = match request.call() {
            Ok(response) => response,
            Err(err) => {
                let host = current.host_str().unwrap_or("unknown");
                crate::diag_log::warn(
                    "proxy",
                    &format!("upstream transport error host={host} err={err}"),
                );
                return Err(BAD_GATEWAY);
            }
        };
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) && hop < MAX_REDIRECTS {
            let location = header(response.headers(), "location")?.ok_or(BAD_GATEWAY)?;
            current = redirect(&current, location, yt_seg)?;
            continue;
        }
        if !matches!(status, 200 | 206) {
            let host = current.host_str().unwrap_or("unknown");
            crate::diag_log::warn("proxy", &format!("upstream status {status} host={host}"));
            return Err(if (400..600).contains(&status) {
                status
            } else {
                BAD_GATEWAY
            });
        }

        return Ok((current, response));
    }
    Err(BAD_GATEWAY)
}

pub(super) fn manifest(raw: &str) -> Result<(Url, String), u16> {
    let yt = allowed_yt_hls(raw);
    if !yt && !allowed_sc(raw) {
        return Err(403);
    }
    let mut current = Url::parse(raw).map_err(|_| 403u16)?;
    let (base, response) = if yt {
        // Манифест YouTube может перенаправляться между узлами googlevideo с сохранением пути HLS.
        let mut found = None;
        for hop in 0..=MAX_REDIRECTS {
            let response = agent()
                .get(current.as_str())
                .header("User-Agent", USER_AGENT)
                .header("Accept", "*/*")
                .header("Accept-Encoding", "identity")
                .header("Referer", "https://www.youtube.com/")
                .header("Origin", "https://www.youtube.com")
                .call()
                .map_err(|_| BAD_GATEWAY)?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) && hop < MAX_REDIRECTS {
                let location = header(response.headers(), "location")?.ok_or(BAD_GATEWAY)?;
                if location.is_empty() {
                    return Err(BAD_GATEWAY);
                }
                if !safe_reference(location) {
                    return Err(403);
                }
                let target = current.join(location).map_err(|_| BAD_GATEWAY)?;
                if !youtube_hls_url(&target) {
                    return Err(403);
                }
                current = target;
                continue;
            }
            if status != 200 {
                return Err(if (400..600).contains(&status) {
                    status
                } else {
                    BAD_GATEWAY
                });
            }
            found = Some((current, response));
            break;
        }
        found.ok_or(BAD_GATEWAY)?
    } else {
        open(current, None, false)?
    };
    if response.status().as_u16() != 200
        || header(response.headers(), "content-encoding")?
            .is_some_and(|v| !v.trim().eq_ignore_ascii_case("identity"))
    {
        return Err(BAD_GATEWAY);
    }
    const MAX: usize = 2 * 1024 * 1024;
    let mut text = String::new();
    response
        .into_body()
        .into_reader()
        .take(MAX as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| BAD_GATEWAY)?;
    if text.len() > MAX {
        return Err(BAD_GATEWAY);
    }
    Ok((base, text))
}

fn slice_yt_chunked_segment(buf: Vec<u8>, range: Range) -> Result<(u64, u64, u64, Vec<u8>), u16> {
    if buf.is_empty() || buf.len() > MAX_YT_SEGMENT {
        return Err(BAD_GATEWAY);
    }
    let len = buf.len() as u64;
    if range.start >= len {
        return Err(416);
    }
    let end = range.end.map_or(len, |e| e.min(len));
    if end <= range.start {
        return Err(416);
    }
    let slice = if range.start == 0 && end == len {
        buf
    } else {
        buf[range.start as usize..end as usize].to_vec()
    };
    Ok((range.start, end, len, slice))
}

fn fetch_once(url: &str, range: Range, yt_seg: bool) -> Result<Source, u16> {
    let current = if yt_seg {
        Url::parse(url).map_err(|_| 403_u16)?
    } else {
        checked_url(url).ok_or(403_u16)?
    };
    let (_, response) = open(current, Some(range), yt_seg)?;
    let status = response.status().as_u16();
    let headers = response.headers();
    let mime = media_type(headers)?.to_owned();
    let content_length = header(headers, "content-length")?;
    let content_range = header(headers, "content-range")?;
    let validator = header(headers, "etag")?
        .filter(|value| !value.is_empty())
        .or(header(headers, "last-modified")?)
        .map(str::to_owned);
    if status == 200
        && content_length.is_none()
        && content_range.is_none()
        && yt_seg
    {
        // Сегменты YouTube HLS приходят с chunked transfer encoding без Content-Length.
        let mut buf = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(MAX_YT_SEGMENT as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| BAD_GATEWAY)?;
        let (start, end, total, slice) = slice_yt_chunked_segment(buf, range)?;
        return Ok(Source {
            extent: Extent { start, end, total },
            mime,
            validator,
            body: Box::new(std::io::Cursor::new(slice)),
        });
    }
    let extent = ranges::extent(range, status, content_length, content_range).ok_or(BAD_GATEWAY)?;
    let length = extent.end - extent.start;
    let body = response.into_body().into_reader().take(length);
    Ok(Source {
        extent,
        mime,
        validator,
        body: Box::new(body),
    })
}

pub(super) fn fetch(url: &str, range: Range) -> Result<Source, u16> {
    // Сегменты YouTube HLS могут содержать index.m3u8 внутри пути до /sq/.../file/seg.ts.
    let yt_seg = allowed_yt_segment(url);
    let can_retry = yt_seg || allowed_sc(url) || range.start > 0;
    match fetch_once(url, range, yt_seg) {
        Err(code @ (502 | 503 | 504)) if can_retry => {
            crate::diag_log::warn(
                "proxy",
                &format!("upstream transient {code}, retrying start={} yt_seg={yt_seg}", range.start),
            );
            #[cfg(not(test))]
            std::thread::sleep(Duration::from_millis(150));
            fetch_once(url, range, yt_seg)
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_https_youtube_media_hosts() {
        assert!(allowed(
            "https://r1.googlevideo.com:443/videoplayback?fixture=1"
        ));
        assert!(allowed("https://youtube.com/media"));
        for value in [
            "http://googlevideo.com/media",
            "https://youtube.com:444/media",
            "https://user@youtube.com/media",
            "https://@youtube.com/media",
            "https://youtube.com.example.test/media",
            "https://notgooglevideo.com/media",
            "https://youtube.com/playlist.M3U8",
            "https:///youtube.com/media",
        ] {
            assert!(!allowed(value), "{value}");
        }
    }

    #[test]
    fn yandex_does_not_expand_youtube_urls_or_redirects() {
        let media = "https://mds.storage.yandex.net/get-mp3/fixture";
        let api = Url::parse("https://api.music.yandex.net/get-mp3/fixture").unwrap();
        let other = Url::parse("https://example.googlevideo.com/videoplayback").unwrap();
        assert!(allowed_yandex(media));
        assert!(!allowed(media));
        assert!(!allowed_yandex(other.as_str()));
        assert!(redirect(&api, media, false).is_ok());
        assert_eq!(redirect(&other, media, false), Err(403));
        assert_eq!(redirect(&api, other.as_str(), false), Err(403));
        for url in [
            "https://mds.storage.yandex.net.evil.example/a",
            "https://mds.storage.yandex.net:88/a",
            "https://@mds.storage.yandex.net/a",
            "https://mds.storage.yandex.net/file.m3u8",
            "https://other.yandex.net/a",
            "http://mds.storage.yandex.net/a",
        ] {
            assert!(!allowed_yandex(url));
        }
    }

    #[test]
    fn soundcloud_stays_within_audio_cdns() {
        let manifest = "https://media.sndcdn.com/test.m3u8";
        let sound = Url::parse(manifest).unwrap();
        assert!(allowed_sc(manifest));
        assert!(!allowed(manifest));
        assert!(!allowed("https://media.sndcdn.com/a"));
        assert!(!allowed_yandex(manifest));
        assert!(redirect(&sound, "https://a.soundcloud.cloud/path", false).is_ok());
        for target in [
            "https://a.googlevideo.com/a",
            "https://mds.storage.yandex.net/b",
            "https://m.sndcdn.com.invalid/b",
            "//m.sndcdn.com/c?oauth_token=x",
            "/x?track_authorization=y",
            "https://api-v2.soundcloud.com/tracks",
            "/a/preview/frag.ts",
            "/a/%73nipped/x",
        ] {
            assert!(redirect(&sound, target, false).is_err());
        }
    }

    #[test]
    fn resolves_and_checks_each_redirect_target() {
        let base = checked_url("https://r1.googlevideo.com/path/stream").unwrap();
        assert_eq!(
            redirect(&base, "../next?q=x", false).unwrap().as_str(),
            "https://r1.googlevideo.com/next?q=x"
        );
        assert_eq!(redirect(&base, "//example.test/media", false), Err(403));
        assert_eq!(redirect(&base, "//@youtube.com/media", false), Err(403));
        assert_eq!(redirect(&base, "", false), Err(BAD_GATEWAY));
    }

    #[test]
    fn validates_media_headers() {
        let mut headers = HeaderMap::new();
        assert_eq!(media_type(&headers), Ok("application/octet-stream"));
        headers.insert("content-type", "Audio/WebM; codecs=opus".parse().unwrap());
        assert_eq!(media_type(&headers), Ok("Audio/WebM; codecs=opus"));
        headers.insert("content-encoding", "gzip".parse().unwrap());
        assert_eq!(media_type(&headers), Err(BAD_GATEWAY));
        headers.remove("content-encoding");
        headers.insert("content-type", "audio/x-mpegurl".parse().unwrap());
        assert_eq!(media_type(&headers), Err(BAD_GATEWAY));
    }

    #[test]
    fn youtube_hls_stays_within_googlevideo_manifests() {
        assert!(allowed_yt_hls(
            "https://manifest.googlevideo.com/api/manifest/hls_variant/expire/9999999999/index.m3u8"
        ));
        assert!(allowed_yt_hls(
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/expire/9999999999/id/abc"
        ));
        for bad in [
            "http://manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8",
            "https://manifest.googlevideo.com:8443/api/manifest/hls_variant/index.m3u8",
            "https://user@manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8",
            "https://example.invalid/api/manifest/hls_variant/index.m3u8",
            "https://rr1.googlevideo.com/videoplayback?expire=9999999999",
        ] {
            assert!(!allowed_yt_hls(bad), "{bad}");
        }
        assert!(allowed_yt_segment(
            "https://rr1.googlevideo.com/videoplayback?expire=9999999999"
        ));
        assert!(allowed_yt_segment(
            "https://rr1---sn-u14g55-5f.googlevideo.com/videoplayback/id/abc/file/seg.ts"
        ));
        let nested_seg = "https://rr2---sn-4g5ednre.googlevideo.com/videoplayback/id/abc/playlist/index.m3u8/sq/0/file/seg.ts";
        assert!(allowed_yt_segment(nested_seg));
        assert!(!allowed(nested_seg));
        assert_eq!(
            redirect(
                &Url::parse(nested_seg).unwrap(),
                "https://rr1.googlevideo.com/videoplayback/id/abc/playlist/index.m3u8/sq/0/file/seg.ts",
                true,
            )
            .is_ok(),
            true
        );
        assert_eq!(
            redirect(
                &Url::parse(nested_seg).unwrap(),
                "https://evil.example/videoplayback/seg.ts",
                true,
            ),
            Err(403)
        );
        assert!(!allowed_yt_segment("https://evil.example/videoplayback"));
        assert!(!allowed_yt_segment("http://rr1.googlevideo.com/videoplayback/id/abc/file/seg.ts"));
    }

    #[test]
    fn converts_exclusive_end_to_http_range() {
        assert_eq!(
            range_header(Range {
                start: 5,
                end: Some(12)
            })
            .unwrap(),
            "bytes=5-11"
        );
        assert_eq!(
            range_header(Range {
                start: 5,
                end: None
            })
            .unwrap(),
            "bytes=5-"
        );
        assert_eq!(
            range_header(Range {
                start: 5,
                end: Some(5)
            }),
            Err(416)
        );
    }

    #[test]
    fn slices_yt_chunked_segment_subranges() {
        let data = b"0123456789".to_vec();
        assert_eq!(
            slice_yt_chunked_segment(data.clone(), Range { start: 0, end: None }).unwrap(),
            (0, 10, 10, b"0123456789".to_vec())
        );
        assert_eq!(
            slice_yt_chunked_segment(data.clone(), Range { start: 4, end: None }).unwrap(),
            (4, 10, 10, b"456789".to_vec())
        );
        assert_eq!(
            slice_yt_chunked_segment(data.clone(), Range { start: 2, end: Some(7) }).unwrap(),
            (2, 7, 10, b"23456".to_vec())
        );
        assert_eq!(
            slice_yt_chunked_segment(data.clone(), Range { start: 0, end: Some(4) }).unwrap(),
            (0, 4, 10, b"0123".to_vec())
        );
        assert_eq!(
            slice_yt_chunked_segment(data, Range { start: 10, end: None }).unwrap_err(),
            416
        );
        assert_eq!(
            slice_yt_chunked_segment(Vec::new(), Range { start: 0, end: None }).unwrap_err(),
            BAD_GATEWAY
        );
    }
}
