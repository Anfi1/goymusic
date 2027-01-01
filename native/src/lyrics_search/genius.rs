use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

const MAX_TITLE_CHARS: usize = 512;

static RE_PAREN_FIRST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([^)]+)\)").unwrap());
static RE_PAREN_ALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\([^)]*\)").unwrap());
static RE_NON_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^0-9a-z\u{0430}-\u{044F}\u{0451}\u{00C0}-\u{024F}]+").unwrap());
static RE_ASCII_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9a-z]{4,}").unwrap());
static RE_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\A\s*\d*\s*Contributors?[^\n]*?\bLyrics").unwrap());
static RE_LOCALIZED_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\A\s*\[[^\]]*(?:Текст\s+песни|Lyrics\s+(?:for|of))[^\]]*\]").unwrap()
});
static RE_TRAILING_EMBED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d*Embed\s*\z").unwrap());
static RE_JUNK_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\A(?:(?:\d+\s*)?Contributors?|Voices|Translations?|Lyrics|Embed|You might also like)\z",
    )
    .unwrap()
});
static RE_LOCALIZED_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\A\[?\s*(?:(?:Текс|Текст)\s+песни|Lyrics\s+(?:for|of))\s+["\u{201c}\u{201e}].*["\u{201d}\u{201f}]\s*\]?\z"#,
    )
    .unwrap()
});

fn limit_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn normalize_title(s: &str) -> String {
    let lower = limit_chars(s, MAX_TITLE_CHARS).to_lowercase();
    RE_NON_TITLE.replace_all(&lower, " ").trim().to_owned()
}

fn matches_title(cand: &str, target: &str, target_tokens: &HashSet<&str>) -> bool {
    let norm_cand = normalize_title(cand);
    if norm_cand.is_empty() {
        return false;
    }
    if super::similarity::ratio(&norm_cand, target) >= 0.55 {
        return true;
    }
    if target_tokens.is_empty() {
        return false;
    }
    RE_ASCII_TOKEN
        .find_iter(&norm_cand)
        .any(|m| target_tokens.contains(m.as_str()))
}

fn guard_url(raw: &str) -> Option<url::Url> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("genius.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    // Отсекаем явный порт :443 и пустые учетные данные @, которые нормализует url::Url.
    let rest = raw.trim().get(8..)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if !authority.eq_ignore_ascii_case("genius.com") {
        return None;
    }
    if url.path().len() <= 1
        || url.path_segments().map_or(true, |mut segs| {
            segs.any(|s| s.eq_ignore_ascii_case("artists"))
        })
    {
        return None;
    }
    Some(url)
}

fn queries(artist: &str, title: &str) -> Vec<String> {
    let a = limit_chars(artist, MAX_TITLE_CHARS).trim();
    let t = limit_chars(title, MAX_TITLE_CHARS).trim();

    let mut out = Vec::with_capacity(6);
    let mut push = |raw: String| {
        let q = raw.trim();
        if !q.is_empty() && !out.iter().any(|t| t == q) {
            out.push(q.to_owned());
        }
    };

    if !a.is_empty() {
        push(format!("{a} {t}"));
    }
    // Для не-английских треков пробуем также вариант из скобок и название без скобок.
    if let Some(caps) = RE_PAREN_FIRST.captures(t) {
        let paren = caps[1].trim();
        let base_cow = RE_PAREN_ALL.replace_all(t, "");
        let base = base_cow.trim();
        if !a.is_empty() && !paren.is_empty() {
            push(format!("{a} {paren}"));
        }
        if !a.is_empty() && !base.is_empty() {
            push(format!("{a} {base}"));
        }
        if !paren.is_empty() {
            push(paren.to_owned());
        }
    }
    push(t.to_owned());
    out
}

fn select(bytes: &[u8], title: &str) -> Option<url::Url> {
    let target = normalize_title(title);
    if target.is_empty() {
        return None;
    }
    let target_tokens: HashSet<&str> = RE_ASCII_TOKEN
        .find_iter(&target)
        .map(|m| m.as_str())
        .collect();

    let root: Value = serde_json::from_slice(bytes).ok()?;
    let sections = root.get("response")?.get("sections")?.as_array()?;

    for section in sections.iter().take(20) {
        let kind = section.get("type").and_then(Value::as_str);
        if !matches!(kind, Some("top_hit" | "song")) {
            continue;
        }
        let Some(hits) = section.get("hits").and_then(Value::as_array) else {
            continue;
        };
        for hit in hits.iter().take(40) {
            let Some(res) = hit.get("result") else {
                continue;
            };
            if res.get("_type").and_then(Value::as_str) != Some("song") {
                continue;
            }
            let Some(raw_url) = res.get("url").and_then(Value::as_str) else {
                continue;
            };
            let Some(url) = guard_url(raw_url) else {
                continue;
            };
            let cand = res
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| res.get("full_title").and_then(Value::as_str))
                .unwrap_or("");
            if matches_title(cand, &target, &target_tokens) {
                return Some(url);
            }
        }
    }
    None
}

fn clean(text: &str) -> String {
    // Genius склеивает шапку в одну строку без переносов, поэтому снимаем ее до построчного фильтра.
    let step1 = RE_HEADER.replace(text, "");
    let step2 = RE_LOCALIZED_PREFIX.replace(&step1, "");
    let step3 = RE_TRAILING_EMBED.replace(&step2, "");

    let mut cleaned = Vec::new();
    for line in step3.lines() {
        let stripped = line.trim();
        if stripped.is_empty()
            || RE_JUNK_LINE.is_match(stripped)
            || RE_LOCALIZED_LINE.is_match(stripped)
        {
            continue;
        }
        cleaned.push(line);
    }
    cleaned.join("\n").trim().to_owned()
}

fn containers(html: &[u8]) -> Option<String> {
    use html5gum::{DefaultEmitter, Token, Tokenizer};
    let mut emitter = DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    let mut current = None;
    let mut modern = String::new();
    let mut legacy = String::new();
    let mut depth = 0usize;
    let mut skip = false;
    for token in Tokenizer::new_with_emitter(html, emitter) {
        let token = token.ok()?;
        if skip {
            if matches!(token, Token::EndTag(_)) {
                skip = false;
            }
            continue;
        }
        let output = match current {
            Some(true) => &mut modern,
            Some(false) => &mut legacy,
            None => &mut modern,
        };
        match token {
            Token::StartTag(tag) => match tag.name.as_slice() {
                b"script" | b"style" | b"title" | b"textarea" => skip = true,
                b"div" if depth > 0 => depth += 1,
                b"div" => {
                    let attr = |name: &[u8]| tag.attributes.get(name).map(|a| a.value.as_slice());
                    if attr(b"data-lyrics-container") == Some(b"true") {
                        current = Some(true);
                    } else if attr(b"class") == Some(b"lyrics") {
                        current = Some(false);
                    }
                    if current.is_some() {
                        depth = 1;
                    }
                }
                b"br" if current.is_some() => output.push('\n'),
                _ => {}
            },
            Token::EndTag(tag) if tag.name.as_slice() == b"div" && depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    output.push('\n');
                    current = None;
                }
            }
            Token::String(text) if current.is_some() => {
                output.push_str(std::str::from_utf8(&text.value).ok()?)
            }
            _ => {}
        }
        if output.len() > 1024 * 1024 {
            return None;
        }
    }
    let mut plain = clean(&modern);
    if plain.is_empty() {
        plain = clean(&legacy);
    }
    (!plain.is_empty()).then_some(plain)
}

pub(super) fn fetch(
    query: &super::Query,
    mut get: impl FnMut(url::Url) -> Result<Vec<u8>, String>,
) -> super::Outcome {
    let mut error = super::MISS;
    for term in queries(&query.artist, &query.title) {
        let mut url = url::Url::parse("https://genius.com/api/search/multi").unwrap();
        url.query_pairs_mut().append_pair("q", &term);
        let data = match get(url) {
            Ok(data) => data,
            Err(e) if e == super::MISS => continue,
            Err(e) if e == super::UNAVAILABLE => {
                error = super::UNAVAILABLE;
                continue;
            }
            Err(e) => return Err(e),
        };
        let Some(url) = select(&data, &query.title) else {
            continue;
        };
        let text = containers(&get(url)?).ok_or(super::MISS)?;
        return Ok(super::LyricsData::from_text(
            Some("genius".into()),
            false,
            None,
            Some(&text),
        ));
    }
    Err(error.into())
}

#[test]
fn modern_nested_containers_and_classic_fallback() {
    let html=br#"<script>const text='<div data-lyrics-container="true">ignore</div>'</script>
        <div class="lyrics">legacy</div>
        <div data-lyrics-container='true'>8 ContributorsFixture LyricsSample &amp; One<br /><a href="/abc">Two</a><script>hidden</script></div>
        <div data-lyrics-container="true"><div>Three</div></div>"#;
    assert_eq!(
        containers(html).as_deref(),
        Some("Sample & One\nTwo\nThree")
    );
    assert_eq!(
        containers(br#"<div class="lyrics">A<br>B</div>"#).as_deref(),
        Some("A\nB")
    );
    assert_eq!(
        containers(br#"<div data-lyrics-container="true">Contributors<br>Lyrics</div>"#),
        None
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_builds_variants_and_limits_utf8() {
        assert_eq!(
            queries("Synth Band", "Тень (Shadow)"),
            vec![
                "Synth Band Тень (Shadow)",
                "Synth Band Shadow",
                "Synth Band Тень",
                "Shadow",
                "Тень (Shadow)",
            ]
        );

        let long_title = "ж".repeat(600);
        let q = queries("", &long_title);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].chars().count(), MAX_TITLE_CHARS);
    }

    #[test]
    fn select_guards_urls_and_matches_song() {
        let payload = br#"{
            "response": {
                "sections": [
                    {
                        "type": "artist",
                        "hits": [
                            { "result": { "_type": "song", "title": "Shadow", "url": "https://genius.com/Wrong-section-lyrics" } }
                        ]
                    },
                    {
                        "type": "song",
                        "hits": [
                            { "result": { "_type": "artist", "title": "Shadow", "url": "https://genius.com/Band-shadow-lyrics" } },
                            { "result": { "_type": "song", "title": "Shadow", "url": "http://genius.com/Band-shadow-lyrics" } },
                            { "result": { "_type": "song", "title": "Shadow", "url": "https://sub.genius.com/Band-shadow-lyrics" } },
                            { "result": { "_type": "song", "title": "Shadow", "url": "https://user:pass@genius.com/Band-shadow-lyrics" } },
                            { "result": { "_type": "song", "title": "Shadow", "url": "https://genius.com:443/Band-shadow-lyrics" } },
                            { "result": { "_type": "song", "title": "Shadow", "url": "https://genius.com/Band-shadow-lyrics?q=1" } },
                            { "result": { "_type": "song", "title": "Shadow", "url": "https://genius.com/Band-shadow-lyrics#frag" } },
                            { "result": { "_type": "song", "title": "Shadow", "url": "https://genius.com/artists/Shadow" } },
                            { "result": { "_type": "song", "title": "Unrelated", "url": "https://genius.com/Band-unrelated-lyrics" } },
                            { "result": { "_type": "song", "title": "", "full_title": "Shadow", "url": "https://genius.com/Synth-band-shadow-lyrics" } }
                        ]
                    }
                ]
            }
        }"#;

        let found = select(payload, "Тень (Shadow)");
        assert_eq!(
            found.as_ref().map(url::Url::as_str),
            Some("https://genius.com/Synth-band-shadow-lyrics")
        );
    }

    #[test]
    fn clean_removes_service_lines_and_keeps_lyrics() {
        let raw = concat!(
            "7 ContributorsSynthetic Title Lyrics[Текст песни «Synthetic»]\n",
            "Voices\n",
            "Translations\n",
            "12 Contributors\n",
            "[Куплет 1]\n",
            "First synthetic line\n",
            "[Текс песни \"Synthetic\"]\n",
            "You might also like\n",
            "Lyrics for “Synthetic”\n",
            "Second synthetic line42Embed\n"
        );
        assert_eq!(
            clean(raw),
            "[Куплет 1]\nFirst synthetic line\nSecond synthetic line"
        );
    }
}
