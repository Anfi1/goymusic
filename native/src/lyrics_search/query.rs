use std::sync::LazyLock;

use regex::Regex;
use url::Url;

const MAX_NAME_CHARS: usize = 512;

static ARTIST_TOPIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*-\s*topic\s*$").unwrap());
static TITLE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[\(\[][^\)\]]*(feat\.?|ft\.?|official|lyric|audio|video|visualizer|prod\.?|remaster|explicit|clean|slowed|sped\s*up)[^\)\]]*[\)\]]").unwrap()
});
static TITLE_FEATURE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*(feat\.?|ft\.?)\s+.*$").unwrap());
static TITLE_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*-\s*(topic|official.*|lyric.*|audio|video)\s*$").unwrap());
static REPEATED_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s{2,}").unwrap());

pub(super) struct Query {
    pub title: String,
    pub artist: String,
    pub duration: Option<u32>,
    oversized: bool,
}

fn bounded(name: &str) -> Option<&str> {
    if name.len() > MAX_NAME_CHARS * 4 {
        return None;
    }
    let name = name.trim();
    name.chars().nth(MAX_NAME_CHARS).is_none().then_some(name)
}

fn clean_artist(artist: &str) -> String {
    if ["unknown", "various artists", "va", "topic"]
        .iter()
        .any(|value| artist.eq_ignore_ascii_case(value))
    {
        return String::new();
    }
    ARTIST_TOPIC.replace(artist, "").trim().to_owned()
}

fn clean_title(title: &str) -> String {
    let tagged = TITLE_TAG.replace_all(title, "");
    let featured = TITLE_FEATURE.replace(&tagged, "");
    let suffix = TITLE_SUFFIX.replace(&featured, "");
    let spaces = REPEATED_SPACE.replace_all(&suffix, " ");
    let normalized = spaces.trim_matches([' ', '-', '\u{2013}', '\u{2014}']);
    if normalized.is_empty() {
        title.to_owned()
    } else {
        normalized.to_owned()
    }
}

fn usable(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.chars().any(char::is_control)
        && name.chars().nth(MAX_NAME_CHARS).is_none()
}

impl Query {
    pub(super) fn new(title: &str, artist: &str, duration: Option<u32>) -> Self {
        let title = bounded(title);
        let artist = bounded(artist);
        Self {
            title: title.map_or_else(String::new, clean_title),
            artist: artist.map_or_else(String::new, clean_artist),
            duration,
            oversized: title.is_none() || artist.is_none(),
        }
    }

    pub(super) fn valid(&self, artist_required: bool) -> bool {
        !self.oversized
            && usable(&self.title)
            && (usable(&self.artist) || (!artist_required && self.artist.is_empty()))
    }

    pub(super) fn exact(&self) -> Option<Url> {
        if !self.valid(true) {
            return None;
        }
        let mut url = Url::parse("https://lrclib.net/api/get").ok()?;
        let mut params = url.query_pairs_mut();
        params
            .append_pair("artist_name", &self.artist)
            .append_pair("track_name", &self.title);
        if let Some(duration) = self.duration.filter(|duration| *duration > 0) {
            params.append_pair("duration", &duration.to_string());
        }
        drop(params);
        Some(url)
    }

    pub(super) fn search(&self) -> Option<Url> {
        if !self.valid(false) {
            return None;
        }
        let mut url = Url::parse("https://lrclib.net/api/search").ok()?;
        let search = if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} {}", self.artist, self.title)
        };
        url.query_pairs_mut().append_pair("q", &search);
        Some(url)
    }

    pub(super) fn ovh(&self) -> Option<Url> {
        if !self.valid(true) {
            return None;
        }
        let mut url = Url::parse("https://api.lyrics.ovh/v1").ok()?;
        url.path_segments_mut()
            .ok()?
            .push(&self.artist)
            .push(&self.title);
        Some(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_artist_and_title_before_building_lrclib_queries() {
        let query = Query::new(
            " Blue Fog (Official Video) [Explicit] ",
            " Snow & Ice - topic ",
            Some(183),
        );
        assert_eq!(query.title, "Blue Fog");
        assert_eq!(query.artist, "Snow & Ice");
        let exact = query.exact().unwrap();
        assert_eq!(
            exact.as_str(),
            "https://lrclib.net/api/get?artist_name=Snow+%26+Ice&track_name=Blue+Fog&duration=183"
        );
        assert_eq!(
            query.search().unwrap().as_str(),
            "https://lrclib.net/api/search?q=Snow+%26+Ice+Blue+Fog"
        );
        assert_eq!(
            Query::new("Rain feat. Mist", "Distant City", None).title,
            "Rain"
        );
        assert_eq!(
            Query::new("Rain - Slowed", "Distant City", None).title,
            "Rain - Slowed"
        );
        assert_eq!(
            Query::new("[Official Video]", "Distant City", None).title,
            "[Official Video]"
        );
        assert_eq!(
            Query::new("Rain", "Distant City", Some(0))
                .exact()
                .unwrap()
                .query_pairs()
                .count(),
            2
        );
    }

    #[test]
    fn builds_separate_path_segments_for_ovh() {
        let query = Query::new("Night / Stars?x#z", "//other.invalid/..", None);
        let url = query.ovh().unwrap();
        assert_eq!(url.host_str(), Some("api.lyrics.ovh"));
        assert_eq!(
            url.path(),
            "/v1/%2F%2Fother.invalid%2F../Night%20%2F%20Stars%3Fx%23z"
        );
        assert!(url.query().is_none());
        assert!(url.fragment().is_none());
    }

    #[test]
    fn title_only_search_is_allowed_and_invalid_inputs_are_rejected() {
        let query = Query::new("Snow", "Various Artists", None);
        assert!(query.artist.is_empty());
        assert!(query.exact().is_none());
        assert!(query.ovh().is_none());
        assert_eq!(query.search().unwrap().query(), Some("q=Snow"));
        for (title, artist) in [
            ("", "Plum"),
            (".", "Plum"),
            ("Snow", ".."),
            ("Sn\u{7}ow", "Plum"),
        ] {
            let query = Query::new(title, artist, None);
            assert!(query.exact().is_none());
            assert!(query.search().is_none());
            assert!(query.ovh().is_none());
        }
        let limit = "水".repeat(MAX_NAME_CHARS);
        assert_eq!(Query::new(&limit, "Plum", None).title, limit);
        let long = format!("{limit}水");
        assert!(Query::new(&long, "Plum", None).search().is_none());
        assert!(Query::new("Snow", &long, None).search().is_none());
    }
}
