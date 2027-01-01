use super::upstream;
use url::Url;

const MAX_MANIFEST: usize = 2 * 1024 * 1024;
const MAX_SEGMENTS: usize = 8192;
const ERR_BAD_MANIFEST: u16 = 502;
const ERR_FORBIDDEN_URL: u16 = 403;
const ERR_TOO_LARGE: u16 = 413;

pub(super) struct Manifest {
    pub body: String,
    pub media: Vec<Part>,
    pub warm: Vec<usize>,
    pub vod: bool,
    pub tag: u64,
}

pub(super) struct Part {
    pub url: String,
    pub suffix: &'static str,
}

fn resolve_url(base: &Url, raw: &str, yt: bool) -> Result<Url, u16> {
    if raw.is_empty()
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ERR_BAD_MANIFEST);
    }
    let url = base.join(raw).map_err(|_| ERR_BAD_MANIFEST)?;
    let ok = if yt {
        upstream::allowed_yt_hls(url.as_str()) || upstream::allowed_yt_segment(url.as_str())
    } else {
        upstream::allowed_sc(url.as_str())
    };
    if !ok {
        return Err(ERR_FORBIDDEN_URL);
    }
    Ok(url)
}

pub(super) fn load(url: &str) -> Result<Manifest, u16> {
    let yt = upstream::allowed_yt_hls(url);
    let (base, text) = upstream::manifest(url)?;
    parse(&text, &base, false, yt, &upstream::manifest)
}

fn parse(
    text: &str,
    base: &Url,
    nested: bool,
    yt: bool,
    fetch: &dyn Fn(&str) -> Result<(Url, String), u16>,
) -> Result<Manifest, u16> {
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty());
    if text.len() > MAX_MANIFEST || lines.next() != Some("#EXTM3U") {
        return Err(ERR_BAD_MANIFEST);
    }
    if lines.clone().any(|l| l.starts_with("#EXT-X-STREAM-INF:")) {
        if nested
            || lines
                .clone()
                .any(|l| l.starts_with("#EXT-X-KEY:") || l.starts_with("#EXT-X-SESSION-KEY:"))
        {
            return Err(ERR_BAD_MANIFEST);
        }
        let mut audio_uris = lines
            .clone()
            .filter_map(|line| line.strip_prefix("#EXT-X-MEDIA:"))
            .filter_map(extract_audio_media_uri);
        // YouTube перечисляет аудиодорожки от низкого битрейта (233) к высокому (234).
        let audio = if yt {
            audio_uris.last()
        } else {
            audio_uris.next()
        };
        let variant = audio
            .or_else(|| lines.find(|l| !l.starts_with('#')))
            .ok_or(ERR_BAD_MANIFEST)?;
        let url = resolve_url(base, variant, yt)?;
        let (child, text) = fetch(url.as_str())?;
        return parse(&text, &child, true, yt, fetch);
    }

    // У обновленного манифеста свой набор имен. Запоздалый GET не должен получить другой сегмент.
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| 503u16)?;
    let tag = u64::from_le_bytes(bytes);
    let segment_name = |index: usize, suffix: &str| {
        if yt {
            format!("yt-{tag:016x}.{index}.{suffix}")
        } else {
            format!("{tag:016x}.{index}.{suffix}")
        }
    };
    let mut body = String::from("#EXTM3U\n");
    let mut media = Vec::new();
    let mut total = 0usize;
    let mut warm = Vec::new();
    let mut mapped = false;
    let mut count = 0usize;
    let mut vod = false;
    // Повторяющиеся BYTERANGE без смещения продолжают предыдущий ресурс.
    let mut resources = std::collections::HashMap::new();
    let mut add = |raw: &str, default: &'static str| -> Result<(usize, String), u16> {
        let url = resolve_url(base, raw, yt)?;
        let suffix = pick_suffix(&url, default);
        let key = (url, suffix);
        if let Some(index) = resources.get(&key) {
            return Ok((*index, segment_name(*index, suffix)));
        }
        total += key.0.as_str().len();
        if total > MAX_MANIFEST * 2 || media.len() >= MAX_SEGMENTS {
            return Err(ERR_TOO_LARGE);
        }
        let index = media.len();
        media.push(Part {
            url: key.0.as_str().to_owned(),
            suffix,
        });
        resources.insert(key, index);
        Ok((index, segment_name(index, suffix)))
    };
    for line in lines {
        if line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(ERR_BAD_MANIFEST);
        }
        if !line.starts_with('#') {
            let (idx, name) = add(line, if mapped { "m4s" } else { "ts" })?;
            if count < 2 && warm.len() < 3 {
                warm.push(idx);
            }
            count += 1;
            if count > MAX_SEGMENTS {
                return Err(ERR_TOO_LARGE);
            }
            body.push_str(&name);
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            let (uri, range) = parse_map_attrs(attrs)?;
            let (idx, name) = add(uri, "mp4")?;
            if count == 0 {
                warm.clear();
                warm.push(idx);
            }
            mapped = true;
            body.push_str(&format!("#EXT-X-MAP:URI=\"{name}\""));
            if let Some(br) = range {
                body.push_str(&format!(",BYTERANGE=\"{br}\""));
            }
        } else {
            let upper = line.to_ascii_uppercase();
            if upper.contains("URI=")
                || upper.contains("://")
                || upper.starts_with("#EXT-X-KEY")
                || upper.starts_with("#EXT-X-SESSION-KEY")
                || upper.starts_with("#EXT-X-DEFINE")
                || upper.starts_with("#EXT-X-STREAM-INF")
                || upper.starts_with("#EXT-X-MEDIA:")
                || upper.starts_with("#EXT-X-MAP")
            {
                return Err(ERR_BAD_MANIFEST);
            }
            if line
                .strip_prefix("#EXT-X-BYTERANGE:")
                .is_some_and(|s| !is_valid_byterange(s))
            {
                return Err(ERR_BAD_MANIFEST);
            }
            vod |= line == "#EXT-X-ENDLIST";
            body.push_str(line);
        }
        body.push('\n');
        if body.len() > MAX_MANIFEST {
            return Err(ERR_TOO_LARGE);
        }
    }
    if count == 0 {
        return Err(ERR_BAD_MANIFEST);
    }
    if !vod || body.contains("BYTERANGE") {
        warm.clear();
    }
    Ok(Manifest {
        body,
        media,
        warm,
        vod,
        tag,
    })
}

fn pick_suffix(url: &Url, default: &'static str) -> &'static str {
    let ext = url.path().rsplit('.').next().unwrap_or("");
    ["mp4", "m4s", "m4a", "aac", "ts", "mp3", "ogg"]
        .into_iter()
        .find(|s| s.eq_ignore_ascii_case(ext))
        .unwrap_or(default)
}

fn parse_map_attrs(attrs: &str) -> Result<(&str, Option<&str>), u16> {
    if let Some(after_uri) = attrs.strip_prefix("URI=\"") {
        let (uri, rest) = after_uri.split_once('"').ok_or(ERR_BAD_MANIFEST)?;
        if uri.is_empty() {
            return Err(ERR_BAD_MANIFEST);
        }
        if rest.is_empty() {
            return Ok((uri, None));
        }
        let after_br = rest.strip_prefix(",BYTERANGE=\"").ok_or(ERR_BAD_MANIFEST)?;
        let br = after_br.strip_suffix('"').ok_or(ERR_BAD_MANIFEST)?;
        if !is_valid_byterange(br) {
            return Err(ERR_BAD_MANIFEST);
        }
        return Ok((uri, Some(br)));
    }

    if let Some(after_br) = attrs.strip_prefix("BYTERANGE=\"") {
        let (br, rest) = after_br.split_once('"').ok_or(ERR_BAD_MANIFEST)?;
        if !is_valid_byterange(br) {
            return Err(ERR_BAD_MANIFEST);
        }
        let after_uri = rest.strip_prefix(",URI=\"").ok_or(ERR_BAD_MANIFEST)?;
        let uri = after_uri.strip_suffix('"').ok_or(ERR_BAD_MANIFEST)?;
        if uri.is_empty() || uri.contains('"') {
            return Err(ERR_BAD_MANIFEST);
        }
        return Ok((uri, Some(br)));
    }

    Err(ERR_BAD_MANIFEST)
}

fn is_valid_byterange(raw: &str) -> bool {
    match raw.split_once('@') {
        Some((len, off)) => {
            !len.is_empty()
                && !off.is_empty()
                && len.bytes().all(|b| b.is_ascii_digit())
                && off.bytes().all(|b| b.is_ascii_digit())
        }
        None => !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()),
    }
}

fn extract_audio_media_uri(attrs: &str) -> Option<&str> {
    let parsed = parse_attr_list(attrs)?;
    let mut is_audio = false;
    let mut uri = None;
    for (key, val, quoted) in parsed {
        if key == "TYPE" && !quoted && val == "AUDIO" {
            is_audio = true;
        } else if key == "URI" && quoted && !val.is_empty() {
            uri = Some(val);
        }
    }
    if is_audio {
        uri
    } else {
        None
    }
}

fn parse_attr_list(mut rest: &str) -> Option<Vec<(&str, &str, bool)>> {
    let mut attrs = Vec::new();
    while !rest.is_empty() {
        let eq = rest.find('=')?;
        let key = rest[..eq].trim();
        if key.is_empty() {
            return None;
        }
        rest = &rest[eq + 1..];
        let (val, quoted) = if let Some(after_quote) = rest.strip_prefix('"') {
            let end = after_quote.find('"')?;
            let val = &after_quote[..end];
            rest = &after_quote[end + 1..];
            if let Some(next) = rest.strip_prefix(',') {
                rest = next;
                if rest.is_empty() {
                    return None;
                }
            } else if !rest.is_empty() {
                return None;
            }
            (val, true)
        } else if let Some(comma) = rest.find(',') {
            let val = &rest[..comma];
            rest = &rest[comma + 1..];
            if rest.is_empty() {
                return None;
            }
            (val, false)
        } else {
            let val = rest;
            rest = "";
            (val, false)
        };
        if attrs.len() >= 64 {
            return None;
        }
        attrs.push((key, val, quoted));
    }
    Some(attrs)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse_fixture(s: &str) -> Result<Manifest, u16> {
        let base = Url::parse("https://a.sndcdn.com/t/play.m3u8").unwrap();
        parse(s, &base, false, false, &|_| panic!("unexpected nested request"))
    }

    #[test]
    fn reuses_relative_names_for_adjacent_ranges() {
        let list=parse_fixture("\u{feff}#EXTM3U\r\n#EXT-X-BYTERANGE:10@0\ntrack.ts\n#EXT-X-BYTERANGE:20\ntrack.ts\n#EXT-X-ENDLIST").unwrap();
        assert_eq!(list.media.len(), 1);
        assert!(list.vod && list.warm.is_empty());
        assert_eq!(
            list.body
                .matches(&format!("{:016x}.0.ts", list.tag))
                .count(),
            2
        );
        assert_eq!(list.media[0].url, "https://a.sndcdn.com/t/track.ts");
        assert!(!list.body.contains("sndcdn.com"));
    }

    #[test]
    fn variant_audio_and_mapped_init_keep_local_paths() {
        let base = Url::parse("https://a.sndcdn.com/t/master.m3u8").unwrap();
        let master="#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,NAME=\"Sound, A\",URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=200\nvideo.m3u8";
        let result=parse(master,&base,false,false,&|url| {
            assert_eq!(url,"https://a.sndcdn.com/t/audio.m3u8");
            Ok((Url::parse("https://b.soundcloud.cloud/alt/list").unwrap(),
                "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:3,\nseg?test=1\nnext.m4s\n#EXT-X-ENDLIST".into()))
        }).unwrap();
        assert_eq!(result.warm, vec![0, 1, 2]);
        assert!(result.body.contains(".0.mp4\"") && result.body.contains(".1.m4s"));
        assert!(!result.body.contains('?'));
        assert_eq!(
            result.media[1].url,
            "https://b.soundcloud.cloud/alt/seg?test=1"
        );
        assert!(parse(master, &base, true, false, &|_| unreachable!()).is_err());
    }

    #[test]
    fn rejects_dangerous_or_unbounded_inputs() {
        for raw in [
            "bad\nx",
            "#EXTM3U",
            "#EXTM3U\n#EXT-X-MAP:URI=\"i.mp4\"",
            "#EXTM3U\nfile:///C:/bad",
            "#EXTM3U\n//foreign.example/bad",
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"file\"\nx.ts",
            "#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=NONE\nx.ts",
            "#EXTM3U\n#EXT-X-DEFINE:NAME=\"a\",VALUE=\"b\"\nx.ts",
            "#EXTM3U\n#EXT-X-MAP:URI=\"https://foreign.example/key\"\na.m4s",
            "#EXTM3U\n#EXT-X-BYTERANGE:not-a-range\ntrack.ts",
            "#EXTM3U\nseg.mp4?access_token=x",
            "#EXTM3U\ntrack.ts#bad",
            "#EXTM3U\nhttp://a.sndcdn.com/track.ts",
        ] {
            assert!(parse_fixture(raw).is_err());
        }
        let large = format!("#EXTM3U\n{}", "a.ts\n".repeat(MAX_SEGMENTS + 1));
        assert_eq!(parse_fixture(&large).err(), Some(ERR_TOO_LARGE));
    }

    #[test]
    fn youtube_selects_last_audio_variant_while_soundcloud_selects_first() {
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,NAME=\"Low\",URI=\"https://rr1.googlevideo.com/api/manifest/hls_playlist/low.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,NAME=\"High\",URI=\"https://rr1.googlevideo.com/api/manifest/hls_playlist/high.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=200\n\
            https://rr1.googlevideo.com/api/manifest/hls_playlist/video.m3u8";
        let yt_base = Url::parse("https://manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8").unwrap();
        let yt_seen = std::cell::RefCell::new(None);
        let _ = parse(master, &yt_base, false, true, &|url| {
            *yt_seen.borrow_mut() = Some(url.to_owned());
            Ok((
                Url::parse(url).unwrap(),
                "#EXTM3U\n#EXTINF:5,\nhttps://rr1.googlevideo.com/videoplayback/seg0.ts\n#EXT-X-ENDLIST".into(),
            ))
        })
        .unwrap();
        assert_eq!(
            yt_seen.into_inner().as_deref(),
            Some("https://rr1.googlevideo.com/api/manifest/hls_playlist/high.m3u8")
        );

        let sc_master = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,NAME=\"First\",URI=\"first.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,NAME=\"Second\",URI=\"second.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=200\nvideo.m3u8";
        let sc_base = Url::parse("https://a.sndcdn.com/t/master.m3u8").unwrap();
        let sc_seen = std::cell::RefCell::new(None);
        let _ = parse(sc_master, &sc_base, false, false, &|url| {
            *sc_seen.borrow_mut() = Some(url.to_owned());
            Ok((
                Url::parse(url).unwrap(),
                "#EXTM3U\n#EXTINF:3,\nseg0.ts\n#EXT-X-ENDLIST".into(),
            ))
        })
        .unwrap();
        assert_eq!(sc_seen.into_inner().as_deref(), Some("https://a.sndcdn.com/t/first.m3u8"));
    }
}
