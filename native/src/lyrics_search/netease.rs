use super::{LyricsData, Query, Url, MISS, UNAVAILABLE};
use std::collections::BTreeSet;

fn words(text: &str) -> BTreeSet<&str> {
    text.split_whitespace().collect()
}

// Как в token_set_ratio, совпадение всех слов короткого запроса дает полный балл.
fn score(query: &BTreeSet<&str>, candidate: &str) -> f64 {
    let other = words(candidate);
    if query.is_empty() || other.is_empty() {
        return 0.;
    }
    if query.is_subset(&other) || other.is_subset(query) {
        return 100.;
    }
    let join = |v: Vec<&str>| v.join(" ");
    let common = join(query.intersection(&other).copied().collect());
    let a = join(query.difference(&other).copied().collect());
    let b = join(other.difference(query).copied().collect());
    let width = common.chars().count();
    let prefix = width + usize::from(width > 0);
    let b: Vec<_> = b.chars().collect();
    let mut lcs = vec![0usize; b.len() + 1];
    let mut n = 0;
    for x in a.chars() {
        n += 1;
        let mut prev = 0;
        for (i, &y) in b.iter().enumerate() {
            let next = lcs[i + 1];
            lcs[i + 1] = if x == y { prev + 1 } else { lcs[i].max(next) };
            prev = next;
        }
    }
    let full = (prefix + lcs[b.len()]) as f64 / (prefix * 2 + n + b.len()) as f64;
    let shared = width as f64 / (width + prefix + n.min(b.len())) as f64;
    200. * full.max(shared)
}

fn select(raw: &[u8], term: &str) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct Response {
        result: Songs,
    }
    #[derive(serde::Deserialize)]
    struct Songs {
        songs: Vec<Song>,
    }
    #[derive(Default, serde::Deserialize)]
    #[serde(default)]
    struct Song {
        id: u64,
        name: String,
        artists: Vec<Artist>,
    }
    #[derive(serde::Deserialize)]
    struct Artist {
        name: String,
    }
    let doc: Response = serde_json::from_slice(raw).ok()?;
    let query = words(term);
    let mut best = None;
    let mut high = 0.;
    for song in doc.result.songs.into_iter().take(10) {
        let id = song.id;
        let name = song.name;
        if id == 0 || name.is_empty() {
            continue;
        }
        let Some(artist) = song.artists.first().map(|a| &a.name) else {
            continue;
        };
        if name.chars().nth(512).is_some() || artist.chars().nth(512).is_some() {
            continue;
        }
        let rank = score(&query, &format!("{name} {artist}"));
        if rank > high && rank.round_ties_even() >= 65. {
            high = rank;
            best = Some(id);
            if high >= 100. {
                break;
            }
        }
    }
    best
}

fn parse(raw: &[u8]) -> Option<LyricsData> {
    #[derive(serde::Deserialize)]
    struct Payload {
        lrc: Text,
    }
    #[derive(serde::Deserialize)]
    struct Text {
        lyric: String,
    }
    let value: Payload = serde_json::from_slice(raw).ok()?;
    let text = value.lrc.lyric.trim();
    if text.is_empty() || text.len() > 1024 * 1024 {
        return None;
    }
    let mut data = LyricsData::from_text(Some("netease".into()), false, Some(text), None);
    let count = data.lines.iter().filter(|l| l.time_ms.is_some()).count();
    if count > 2 {
        data.lines.retain(|l| l.time_ms.is_some());
    } else {
        // Пара меток не делает обычный текст синхронным. Не теряем строки без меток.
        static STRIP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?mi)^(?:\[(?:[0-9]+:[0-9]+(?:[.:][0-9]+)?|(?:ar|ti|al|by|offset|re|ve|length):[^\]\r\n]*)\][ \t]*)+").unwrap()
        });
        let stripped = STRIP.replace_all(text, "");
        data = LyricsData::from_text(Some("netease".into()), false, None, Some(stripped.trim()));
    }
    data.lines
        .iter()
        .any(|l| !l.text.is_empty())
        .then_some(data)
}

pub(super) fn fetch(
    query: &Query,
    mut get: impl FnMut(Url) -> Result<Vec<u8>, String>,
) -> super::Outcome {
    let term = format!("{} {}", query.artist, query.title);
    let mut url = Url::parse("https://music.163.com/api/search/pc").unwrap();
    url.query_pairs_mut().extend_pairs([
        ("s", term.trim()),
        ("limit", "10"),
        ("type", "1"),
        ("offset", "0"),
    ]);
    let id = select(&get(url)?, term.trim()).ok_or(MISS)?;
    let mut url = Url::parse("https://music.163.com/api/song/lyric").unwrap();
    url.query_pairs_mut()
        .append_pair("id", &id.to_string())
        .append_pair("lv", "1");
    let bytes = get(url)?;
    if bytes.is_empty() {
        return Err(UNAVAILABLE.into());
    }
    parse(&bytes).ok_or_else(|| MISS.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_selects_matching_artist_and_title_once() {
        let bytes=br#"{"result":{"songs":[{"id":1,"name":"Irrelevant","artists":[{"name":"Unrelated"}]},{"id":42,"name":"Sample","artists":[{"name":"Test"}]},{"id":43,"name":"Sample","artists":[{"name":"Test"}]}]}}"#;
        assert_eq!(select(bytes, "Test Sample"), Some(42));
        assert_eq!(select(bytes, "XYZ"), None);
        assert!(score(&words("red green blue"), "blue green red") > 99.);
        assert!(score(&words("a a b"), "a b c") > 99.);
    }
    #[test]
    fn three_timestamps_required_and_metadata_excluded() {
        let data =
            parse(br#"{"lrc":{"lyric":"[ar:mock]\n[00:00.01]QA1\n[00:00.50]QA2"}}"#).unwrap();
        assert!(!data.synced && data.lines.len() == 2 && data.lines[0].time_ms.is_none());
        let mixed = parse(br#"{"lrc":{"lyric":"First\n[00:00.01]QA1\nThird"}}"#).unwrap();
        assert_eq!(
            mixed
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["First", "QA1", "Third"]
        );
        let data =
            parse(br#"{"lrc":{"lyric":"[ar:mock]\n[00:00.01]QA1\n[00:00.50]QA2\n[00:01.00]QA3"}}"#)
                .unwrap();
        assert!(data.synced && data.lines.len() == 3 && data.lines[1].time_ms == Some(500));
    }
}
