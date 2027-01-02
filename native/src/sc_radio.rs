use std::collections::{HashMap, HashSet};

use icu_normalizer::ComposingNormalizer;

use crate::catalog::{self, CatalogCall, EntityTrack, SearchFilter, SearchPage, Track};

const MAX_RESULTS: usize = 200;
const DURATION_TOLERANCE: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Sources {
    pub youtube: bool,
    pub soundcloud: bool,
}

impl Sources {
    pub fn new(
        youtube: bool,
        soundcloud: bool,
        seed: Option<&Track>,
        soundcloud_enabled: bool,
    ) -> Self {
        let soundcloud =
            soundcloud_enabled && (soundcloud || seed.is_some_and(|track| is_external(track)));
        Self {
            youtube: youtube || !soundcloud,
            soundcloud,
        }
    }

    pub fn iter(self) -> impl Iterator<Item = Source> {
        [
            self.youtube.then_some(Source::YouTube),
            self.soundcloud.then_some(Source::SoundCloud),
        ].into_iter().flatten()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    YouTube,
    SoundCloud,
    Yandex,
}

impl Source {
    pub fn from_track(track: &Track) -> Self {
        if crate::yandex_collection::is_yandex_id(&track.id) {
            Self::Yandex
        } else if is_external(track) {
            Self::SoundCloud
        } else {
            Self::YouTube
        }
    }

    fn slot(self) -> usize {
        match self {
            Self::YouTube => 0,
            Self::SoundCloud => 1,
            Self::Yandex => 2,
        }
    }
}

pub fn is_external(track: &Track) -> bool {
    crate::sc_likes::is_track_id(&track.id)
}

pub struct RadioRequest {
    pub video_id: Option<String>,
    pub playlist_id: Option<String>,
    pub seed: Option<Track>,
    pub soundcloud_token: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RadioResults {
    pub youtube: Vec<EntityTrack>,
    pub soundcloud: Vec<EntityTrack>,
    pub yandex: Vec<EntityTrack>,
}

impl RadioResults {
    pub fn is_empty(&self) -> bool {
        self.youtube.is_empty() && self.soundcloud.is_empty() && self.yandex.is_empty()
    }
}

pub fn fetch_source(request: RadioRequest, source: Source, call: &CatalogCall) -> Result<RadioResults, String> {
    let query = request.seed.as_ref().map(seed_query).unwrap_or_default();
    match source {
        Source::YouTube => youtube_radio(&request, &query, call).map(|youtube| RadioResults {
            youtube,
            ..RadioResults::default()
        }),
        Source::SoundCloud => soundcloud_radio(
                request.seed.as_ref(),
                &query,
                request.soundcloud_token,
                call,
            ).map(|soundcloud| RadioResults { soundcloud, ..RadioResults::default() }),
        Source::Yandex => yandex_radio(request.seed.as_ref(), &query, call)
            .map(|yandex| RadioResults { yandex, ..RadioResults::default() }),
    }
}

fn seed_query(track: &Track) -> String {
    let artist = track.artist.split(',').next().unwrap_or_default();
    format!("{} {}", artist.trim(), track.title.trim())
        .trim()
        .to_owned()
}

fn youtube_radio(request: &RadioRequest, query: &str, call: &CatalogCall) -> Result<Vec<EntityTrack>, String> {
    let youtube_seed = if let Some(seed) = request.seed.as_ref().filter(|track| Source::from_track(track) != Source::YouTube)
    {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let SearchPage::Songs(candidates) =
            catalog::search_more(query.to_owned(), 0, SearchFilter::Songs, call.clone())?
        else {
            return Ok(Vec::new());
        };
        let Some(matched) = best_match(seed, candidates.iter()) else {
            return Ok(Vec::new());
        };
        Some(matched.id.clone())
    } else {
        request.video_id.clone()
    };
    catalog::get_queue_recommendations(
        youtube_seed,
        request.playlist_id.clone(),
        None,
        call.clone(),
    )
}

fn yandex_track_id(track: &Track) -> Option<&str> {
    track.id.strip_prefix("yandex:").or_else(|| track.id.strip_prefix("ya:"))
        .and_then(catalog::yandex_numeric_id)
}

fn yandex_radio(seed: Option<&Track>, query: &str, call: &CatalogCall) -> Result<Vec<EntityTrack>, String> {
    let (id, extras) = if let Some(id) = seed.and_then(yandex_track_id) {
        (Some(id.to_owned()), None)
    } else {
        if query.is_empty() { return Ok(Vec::new()); }
        let rows = catalog::queue_yandex_search(query, call.clone())?;
        let id = seed.and_then(|track| best_match(track, rows.iter().take(3).map(|row| &row.track)))
            .and_then(yandex_track_id).map(str::to_owned);
        (id, Some(rows))
    };
    let related = id.as_deref().map_or_else(
        || Ok(Vec::new()),
        |id| catalog::queue_yandex_recommendations(id, call.clone()),
    );
    if query.is_empty() || related.as_ref().is_ok_and(|tracks| tracks.len() >= 10) {
        return related;
    }
    let extra = extras.map_or_else(|| catalog::queue_yandex_search(query, call.clone()), Ok);
    match (related, extra) {
        (Ok(mut related), Ok(extra)) => { related.extend(extra); Ok(related) }
        (Ok(related), Err(_)) if !related.is_empty() => Ok(related),
        (_, Ok(extra)) => Ok(extra),
        (_, Err(error)) => Err(error),
    }
}

fn soundcloud_radio(
    seed: Option<&Track>,
    query: &str,
    token: Option<String>,
    call: &CatalogCall,
) -> Result<Vec<EntityTrack>, String> {
    let mut url = seed.and_then(|track| {
        catalog::soundcloud_track_url(&track.id).or_else(|| crate::sc_likes::track_urn(&track.id))
    });
    if let Some(seed) = seed.filter(|_| url.is_none() && !query.is_empty()) {
        match catalog::radio_soundcloud_search(query.to_owned(), 3, call.clone()) {
            Ok(candidates) => {
                url = best_soundcloud_seed_match(seed, &candidates).map(|track| track.id.clone());
            }
            Err(err) => {
                crate::diag_log::warn("radio", &format!("sc_seed_search failed: {err}"));
            }
        }
    }
    let related = url.map_or_else(
        || Ok(Vec::new()),
        |url| {
            let res = catalog::radio_soundcloud_related(url, token, call.clone());
            if let Err(ref err) = res {
                crate::diag_log::warn("radio", &format!("sc_related failed: {err}"));
            }
            res
        },
    );
    if related.as_ref().is_ok_and(|tracks| tracks.len() >= 10) || query.is_empty() {
        return related;
    }
    let mut combined = match (
        related,
        catalog::radio_soundcloud_search(query.to_owned(), 25, call.clone()),
    ) {
        (Ok(mut related), Ok(extra)) => {
            extend_unique_by_id(&mut related, extra);
            Ok(related)
        }
        (Ok(related), Err(err)) if !related.is_empty() => {
            crate::diag_log::warn("radio", &format!("sc_search fallback failed: {err}"));
            Ok(related)
        }
        (Err(_), Ok(extra)) => Ok(extra),
        (_, Err(error)) => {
            crate::diag_log::warn("radio", &format!("sc_search fallback failed: {error}"));
            Err(error)
        }
    };
    if let Some(artist) = seed
        .and_then(|track| track.artist.split(',').next())
        .map(str::trim)
        .filter(|artist| artist.chars().count() >= 2 && !artist.eq_ignore_ascii_case(query))
    {
        if combined.as_ref().is_ok_and(|tracks| tracks.len() < 10) {
            match catalog::radio_soundcloud_search(artist.to_owned(), 25, call.clone()) {
                Ok(extra) => {
                    if let Ok(ref mut tracks) = combined {
                        extend_unique_by_id(tracks, extra);
                    }
                }
                Err(err) => {
                    crate::diag_log::warn("radio", &format!("sc_artist_search fallback failed: {err}"));
                }
            }
        }
    }
    combined
}

fn extend_unique_by_id(target: &mut Vec<EntityTrack>, extra: Vec<EntityTrack>) {
    let mut seen: HashSet<String> = target.iter().map(|entry| entry.track.id.clone()).collect();
    for entry in extra {
        if seen.insert(entry.track.id.clone()) {
            target.push(entry);
        }
    }
}

pub fn merge<'a>(
    results: RadioResults,
    queue: impl IntoIterator<Item = &'a Track>,
) -> Vec<EntityTrack> {
    if results.is_empty() { return Vec::new(); }
    let mut dedup = DedupIndex::default();
    for track in queue {
        dedup.add(Prepared::new(track));
    }
    let mut accepted = [Vec::new(), Vec::new(), Vec::new()];
    for (pool, result) in accepted
        .iter_mut()
        .zip([results.youtube, results.soundcloud, results.yandex])
    {
        for entry in result {
            if entry.is_available != Some(false) && dedup.insert(&entry.track) {
                pool.push(entry);
            }
        }
    }
    let mut accepted = accepted.map(Vec::into_iter);
    std::iter::from_fn(|| {
        let round = accepted.each_mut().map(|stream| stream.next());
        round.iter().any(Option::is_some).then_some(round)
    })
    .flatten()
    .flatten()
    .take(MAX_RESULTS)
    .collect()
}

pub fn yandex_metadata_only(track: &Track, has_local_copy: bool) -> bool {
    Source::from_track(track) == Source::Yandex && track.needs_catalog() && !has_local_copy
}

pub fn interleave_tail(tracks: &mut Vec<Track>, protected: usize, metadata_only: impl Fn(&Track) -> bool) {
    let protected = tracks.iter().take(protected).filter(|track| !metadata_only(track)).count();
    let (ordinary, deferred): (Vec<_>, Vec<_>) = std::mem::take(tracks).into_iter()
        .partition(|track| !metadata_only(track));
    *tracks = ordinary;
    let start = tracks[..protected].last().map_or(0, |track| (Source::from_track(track).slot() + 1) % 3);
    let mut buckets = [Vec::new(), Vec::new(), Vec::new()];
    for track in tracks.drain(protected..) {
        buckets[Source::from_track(&track).slot()].push(track);
    }
    let mut streams = buckets.map(Vec::into_iter);
    while streams.iter().any(|stream| stream.len() != 0) {
        for offset in 0..streams.len() {
            if let Some(track) = streams[(start + offset) % 3].next() {
                tracks.push(track);
            }
        }
    }
    tracks.extend(deferred);
}

fn nfc_lower(raw: &str) -> String {
    ComposingNormalizer::new_nfc().normalize(raw).to_lowercase()
}

fn normalize(raw: &str) -> String {
    nfc_lower(raw)
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .collect()
}

fn duration_seconds(track: &Track) -> u32 {
    track
        .duration
        .as_deref()
        .and_then(|value| {
            value.split(':').try_fold(0_u32, |acc, part| {
                acc.checked_mul(60)?
                    .checked_add(part.trim().parse::<u32>().ok()?)
            })
        })
        .unwrap_or(0)
}

fn title_without_brackets(title: &str) -> String {
    let mut depth = 0_u32;
    let title: String = title
        .chars()
        .filter(|ch| match ch {
            '(' | '[' | '{' => {
                depth += 1;
                false
            }
            ')' | ']' | '}' if depth > 0 => {
                depth -= 1;
                false
            }
            _ => depth == 0,
        })
        .collect();
    normalize(&title)
}

fn transliterate(raw: &str) -> String {
    const RUSSIAN: &str = "абвгдеёжзийклмнопрстуфхцчшщъыьэюя";
    const LATIN: [&str; 33] = [
        "a", "b", "v", "g", "d", "e", "yo", "zh", "z", "i", "y", "k", "l", "m", "n", "o", "p", "r",
        "s", "t", "u", "f", "kh", "ts", "ch", "sh", "sch", "", "y", "", "e", "yu", "ya",
    ];
    let mut text = String::new();
    for ch in raw.chars() {
        if let Some(index) = RUSSIAN.chars().position(|russian| russian == ch) {
            text.push_str(LATIN[index]);
        } else {
            text.push(ch);
        }
    }
    text
}

fn artist_tokens(artist: &str) -> Vec<String> {
    nfc_lower(artist)
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| {
            !matches!(
                *token,
                "topic"
                    | "official"
                    | "vevo"
                    | "music"
                    | "records"
                    | "feat"
                    | "ft"
                    | "and"
                    | "the"
                    | "x"
                    | "и"
            )
        })
        .map(transliterate)
        .filter(|token| token.chars().count() >= 2)
        .collect()
}

fn match_title(title: &str) -> String {
    let bare = title_without_brackets(title);
    if bare.is_empty() {
        normalize(title)
    } else {
        bare
    }
}

fn normalized_title_matches(seed_title: &str, candidate_title: &str) -> bool {
    let roman_seed = transliterate(seed_title);
    let roman_candidate = transliterate(candidate_title);
    seed_title == candidate_title
        || (seed_title.chars().count() >= 4 && roman_candidate.contains(&roman_seed))
        || (candidate_title.chars().count() >= 4 && roman_seed.contains(&roman_candidate))
}

fn title_matches(seed_title: &str, candidate_title: &str) -> bool {
    let bare_seed = match_title(seed_title);
    if bare_seed.is_empty() {
        return true;
    }
    let bare_candidate = match_title(candidate_title);
    if normalized_title_matches(&bare_seed, &bare_candidate) {
        return true;
    }
    let full_seed = normalize(seed_title);
    let full_candidate = normalize(candidate_title);
    !full_seed.is_empty() && normalized_title_matches(&full_seed, &full_candidate)
}

fn matches_seed(seed: &Track, candidate: &Track) -> bool {
    if !title_matches(&seed.title, &candidate.title) {
        return false;
    }
    let title = match_title(&seed.title);
    let roman_title = transliterate(&title);
    let candidate_title = match_title(&candidate.title);
    let roman_candidate = transliterate(&candidate_title);
    let artists = artist_tokens(&seed.artist);
    let candidates = artist_tokens(&candidate.artist);
    artists.is_empty()
        || artists.iter().any(|token| {
            candidates.contains(token) || (token.len() >= 3 && roman_candidate.contains(token))
        })
        || candidates
            .iter()
            .any(|token| token.len() >= 3 && roman_title.contains(token))
}

fn best_match<'a>(seed: &Track, candidates: impl Iterator<Item = &'a Track>) -> Option<&'a Track> {
    let target = duration_seconds(seed);
    candidates
        .filter(|candidate| matches_seed(seed, candidate))
        .map(|candidate| {
            let distance = if target == 0 {
                0
            } else {
                target.abs_diff(duration_seconds(candidate))
            };
            (distance, candidate)
        })
        .filter(|(distance, _)| *distance <= 15)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, track)| track)
}

fn best_soundcloud_seed_match<'a>(seed: &Track, candidates: &'a [EntityTrack]) -> Option<&'a Track> {
    if candidates.is_empty() {
        return None;
    }
    if let Some(strict) = best_match(seed, candidates.iter().map(|c| &c.track)) {
        return Some(strict);
    }
    let target = duration_seconds(seed);
    let distance = |track: &Track| {
        if target == 0 {
            0
        } else {
            target.abs_diff(duration_seconds(track))
        }
    };
    if let Some(title_dur) = candidates
        .iter()
        .map(|c| &c.track)
        .filter(|c| title_matches(&seed.title, &c.title))
        .map(|c| (distance(c), c))
        .filter(|(d, _)| *d <= 15)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
    {
        return Some(title_dur);
    }
    if target == 0 {
        return candidates.first().map(|c| &c.track);
    }
    if let Some(dur_only) = candidates
        .iter()
        .map(|c| &c.track)
        .map(|c| (distance(c), c))
        .filter(|(d, _)| *d <= 15)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
    {
        return Some(dur_only);
    }
    candidates
        .iter()
        .map(|c| &c.track)
        .filter(|c| title_matches(&seed.title, &c.title))
        .min_by_key(|c| distance(c))
}

struct Prepared {
    id: String,
    title: String,
    artist: String,
    artist_tokens: Vec<String>,
    signature: Vec<char>,
    seconds: u32,
    source: Source,
}

impl Prepared {
    fn new(track: &Track) -> Self {
        let title = normalize(&track.title);
        let artist = normalize(&track.artist);
        let signature = title.chars().chain(artist.chars()).collect();
        Self {
            id: track.id.clone(),
            title,
            artist,
            signature,
            seconds: duration_seconds(track),
            artist_tokens: nfc_lower(&track.artist)
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|token| token.chars().count() >= 4)
                .map(str::to_owned)
                .collect(),
            source: Source::from_track(track),
        }
    }

    fn fuzzy_duplicate(&self, other: &Self) -> bool {
        if self.seconds > 0
            && other.seconds > 0
            && self.seconds.abs_diff(other.seconds) > DURATION_TOLERANCE
        {
            return false;
        }
        let max_edits = self.signature.len().max(other.signature.len()) * 15 / 100;
        similar_edit_distance(&self.signature, &other.signature, max_edits)
            || (self.artist.chars().count() >= 8 && other.title.contains(&self.artist))
            || (other.artist.chars().count() >= 8 && self.title.contains(&other.artist))
            || ((self.source == Source::SoundCloud || other.source == Source::SoundCloud)
                && (self.is_reupload_of(other) || other.is_reupload_of(self)))
    }

    fn is_reupload_of(&self, other: &Self) -> bool {
        other.title.chars().count() >= 12
            && (self.title == other.title
                || (self.title.contains(&other.title)
                    && other
                        .artist_tokens
                        .iter()
                        .any(|token| self.title.contains(token))))
    }
}

fn similar_edit_distance(a: &[char], b: &[char], max: usize) -> bool {
    if a.len().abs_diff(b.len()) > max {
        return false;
    }
    if max == 0 {
        return a == b;
    }
    let mut prev: Vec<_> = (0..=b.len()).collect();
    let mut next = vec![max + 1; b.len() + 1];
    for (i, ch) in a.iter().enumerate() {
        let start = (i + 1).saturating_sub(max).max(1);
        let end = (i + 1 + max).min(b.len());
        next[start - 1] = if start == 1 { i + 1 } else { max + 1 };
        if end < b.len() {
            next[end + 1] = max + 1;
        }
        for j in start..=end {
            next[j] = (prev[j] + 1)
                .min(next[j - 1] + 1)
                .min(prev[j - 1] + usize::from(*ch != b[j - 1]));
        }
        std::mem::swap(&mut prev, &mut next);
    }
    prev[b.len()] <= max
}

#[derive(Default)]
struct DedupIndex {
    ids: HashSet<String>,
    signatures: HashSet<Vec<char>>,
    unknown_duration: Vec<Prepared>,
    buckets: HashMap<u32, Vec<Prepared>>,
}

impl DedupIndex {
    fn add(&mut self, track: Prepared) {
        self.ids.insert(track.id.clone());
        self.signatures.insert(track.signature.clone());
        if !track.signature.is_empty() {
            if track.seconds == 0 {
                self.unknown_duration.push(track);
            } else {
                self.buckets
                    .entry(track.seconds / DURATION_TOLERANCE)
                    .or_default()
                    .push(track);
            }
        }
    }

    fn insert(&mut self, track: &Track) -> bool {
        let track = Prepared::new(track);
        if self.ids.contains(&track.id) || self.signatures.contains(&track.signature) {
            return false;
        }
        let close = |candidate: &Prepared| track.fuzzy_duplicate(candidate);
        let bin = track.seconds / DURATION_TOLERANCE;
        let known_matches = if track.seconds == 0 {
            self.buckets.values().flatten().any(close)
        } else {
            (bin.saturating_sub(1)..=bin + 1)
                .filter_map(|bin| self.buckets.get(&bin))
                .flatten()
                .any(close)
        };
        if !track.signature.is_empty() && (known_matches || self.unknown_duration.iter().any(close))
        {
            return false;
        }
        self.add(track);
        true
    }
}

pub fn install_station(
    queue: &mut crate::queue::PlaybackQueue<Track>,
    tracks: Vec<Track>,
) -> Option<crate::queue::QueueEntryId> {
    let mut tracks = tracks.into_iter();
    let first = tracks.next()?;
    queue.clear_for_replacement(tracks.len() + 1);
    queue.set_autoplay(true);
    let first = queue.append(first);
    for track in tracks {
        queue.append(track);
    }
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_provider_response_does_not_visit_queue_rows() {
        let queued = std::iter::from_fn(|| -> Option<&'static Track> { panic!("empty result should skip queue") });
        assert!(merge(RadioResults::default(), queued).is_empty());
    }

    fn track(id: &str, title: &str, artist: &str, duration: &str) -> Track {
        let mut track = Track::local_path("fixture".into());
        track.id = id.to_owned();
        track.title = title.to_owned();
        track.artist = artist.to_owned();
        track.duration = Some(duration.to_owned());
        track.local = None;
        track
    }

    fn item(track: Track) -> EntityTrack {
        EntityTrack::new(crate::catalog::EntityTrackData {
            track,
            artists: Vec::new(),
            artist_ids: Vec::new(),
            album: None,
            album_id: None,
            playlist_id: None,
            audio_playlist_id: None,
            duration: None,
            views: None,
            is_popular: false,
            like_status: None,
            is_available: None,
        })
    }

    #[test]
    fn station_replaces_queue_in_backend_order_after_nonempty_response() {
        let mut queue = crate::queue::PlaybackQueue::new();
        let old = queue.append(track("old", "Old", "Artist", "3:20"));
        queue.select(old);
        queue.set_autoplay(false);
        queue.set_repeat(crate::queue::Repeat::One);
        queue.set_source_id(Some("PLold".into()));
        queue.shuffle(|_| 0);
        let previous_structure = queue.structure_key();
        assert!(install_station(&mut queue, Vec::new()).is_none());
        assert_eq!(queue.current_id(), Some(old));
        assert!(!queue.autoplay());
        assert!(queue.is_shuffled());
        assert_eq!(queue.source_id(), Some("PLold"));
        assert_eq!(queue.structure_key(), previous_structure);

        let station = vec![
            track(
                "https://soundcloud.com/artist/second",
                "Second",
                "Artist",
                "3:20",
            ),
            track(
                "https://soundcloud.com/artist/first",
                "First",
                "Artist",
                "3:20",
            ),
        ];
        let first = install_station(&mut queue, station).unwrap();
        assert_eq!(first.as_u64(), old.as_u64() + 1);
        assert!(queue.get(old).is_none());
        assert!(queue.autoplay());
        assert!(!queue.is_shuffled());
        assert_eq!(queue.repeat(), crate::queue::Repeat::One);
        assert_eq!(queue.source_id(), None);
        assert_eq!(queue.current_id(), Some(first));
        assert_eq!(queue.get_at(0).unwrap().0, first);
        assert_eq!(
            queue
                .iter()
                .map(|(_, track)| track.title.as_str())
                .collect::<Vec<_>>(),
            ["Second", "First"]
        );
    }

    #[test]
    fn disabled_soundcloud_falls_back_to_youtube_even_with_sc_seed() {
        let seed = track(
            "https://soundcloud.com/artist/track",
            "Track",
            "Artist",
            "3:20",
        );
        let disabled = Sources::new(false, true, Some(&seed), false);
        assert!(disabled.youtube);
        assert!(!disabled.soundcloud);
        let enabled = Sources::new(false, false, Some(&seed), true);
        assert!(!enabled.youtube);
        assert!(enabled.soundcloud);
    }

    #[test]
    fn match_checks_credits_transliteration_and_duration() {
        let seed = track(
            "yt",
            "\u{041d}\u{043e}\u{0447}\u{043d}\u{043e}\u{0439} \u{0441}\u{0432}\u{0435}\u{0442}",
            "\u{041b}\u{0443}\u{043d}\u{0430}",
            "3:00",
        );
        let wrong_artist = track("sc:a", "Nochnoy svet", "Unknown", "3:00");
        let wrong_duration = track("sc:b", "Nochnoy svet", "Luna", "4:00");
        let remix = track("sc:c", "Luna - Nochnoy svet [Official]", "Uploader", "3:02");
        assert_eq!(
            best_match(&seed, [&wrong_artist, &wrong_duration, &remix].into_iter())
                .unwrap()
                .id,
            "sc:c"
        );
    }

    #[test]
    fn merge_skips_unavailable_and_queued_tracks_and_prefers_youtube_duplicates() {
        let queued = track("queued", "Parallel Signals", "Night Transit", "3:17");
        let yt = item(track("yt1", "Quiet Broadcast", "North Shore", "4:00"));
        let yt_next = item(track("yt2", "Second Video", "Coast", "2:03"));
        let sc_duplicate = item(track(
            "https://soundcloud.com/artist/dup",
            "Quiet Broadcast",
            "Uploader",
            "4:04",
        ));
        let sc_queued = item(track(
            "https://soundcloud.com/artist/queue",
            "Night Transit - Parallel Signals",
            "Uploader",
            "3:18",
        ));
        let sc = item(track(
            "https://soundcloud.com/artist/track",
            "Independent Track",
            "Orange",
            "2:45",
        ));
        let sc_id = sc.track.id.clone();
        let mut unavailable = item(track("yt3", "Unavailable Video", "Coast", "2:54"));
        unavailable.is_available = Some(false);
        let merged = merge(
            RadioResults {
                youtube: vec![yt, unavailable, yt_next],
                soundcloud: vec![sc_duplicate, sc_queued, sc],
                ..RadioResults::default()
            },
            [&queued],
        );
        let ids: Vec<_> = merged.iter().map(|entry| entry.track.id.as_str()).collect();
        assert_eq!(ids, ["yt1", sc_id.as_str(), "yt2"]);
    }

    #[test]
    fn normalizes_canonical_unicode_and_bounds_fuzzy_comparison() {
        assert_eq!(
            normalize("caf\u{0065}\u{0301} / Midnight"),
            normalize("caf\u{00e9} midnight")
        );
        assert!(similar_edit_distance(&['a', 'b', 'c'], &['a', 'x', 'c'], 1));
        assert!(!similar_edit_distance(
            &['a', 'b', 'c'],
            &['x', 'y', 'c'],
            1
        ));
        assert!(similar_edit_distance(&['a', 'b', 'c'], &['a', 'b'], 1));
    }

    #[test]
    fn late_sources_mix_after_the_visible_prefix_without_readding_queued_tracks() {
        let queued = track("picked", "Already queued", "First artist", "1:30");
        let yt_first = track("yt-a", "Visible first", "Second artist", "2:03");
        let yt_second = track("yt-b", "Visible second", "Third artist", "2:56");
        let yt_tail = track("yt-c", "Existing tail", "Fourth artist", "3:07");
        let sc = track("https://soundcloud.com/fixture/sc-song", "New Clouds", "Another artist", "4:09");
        let ya = track("yandex:123456", "Yandex new", "Different artist", "5:14");
        let mut visible = vec![yt_first, yt_second, yt_tail];
        let batch = merge(
            RadioResults {
                youtube: vec![item(queued.clone()), item(visible[0].clone())],
                soundcloud: vec![item(sc)],
                yandex: vec![item(ya)],
            },
            std::iter::once(&queued).chain(&visible),
        );
        visible.extend(batch.into_iter().map(|entry| entry.into_track()));
        interleave_tail(&mut visible, 2, |_| false);
        assert_eq!(
            visible.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(),
            ["yt-a", "yt-b", "https://soundcloud.com/fixture/sc-song", "yandex:123456", "yt-c"],
        );
    }

    #[test]
    fn playables_from_a_late_source_precede_yandex_metadata() {
        let mut visible = vec![
            track("yandex:1", "Earlier Yandex", "Artist", "3:07"),
            track("yandex:2", "Later Yandex", "Artist", "4:09"),
            track("yt-a", "YouTube song", "Artist", "5:14"),
            track("yandex:3", "Local copy", "Artist", "6:31"),
        ];
        interleave_tail(&mut visible, 2, |track| yandex_metadata_only(track, track.id == "yandex:3"));
        assert_eq!(
            visible.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(),
            ["yt-a", "yandex:3", "yandex:1", "yandex:2"],
        );
    }

    #[test]
    fn matches_seed_handles_bracketed_subtitle_on_soundcloud_reupload() {
        let seed = track(
            "m2fH3GnsxCk",
            "Kys (Keep Yourself Safe)",
            "BRN1NG BRAIN SOUND INDUSTRIES",
            "3:13",
        );
        let candidate = track(
            "https://soundcloud.com/panicparadiseraveinc/chu-chu-vs-posca-von-gabba-kys-keep-yourself-safe",
            "CHU CHU VS POSCA VON GABBA - KYS [KEEP YOURSELF SAFE]",
            "BRN1NG BRA1N SOUND INDUSTRIES ☆",
            "3:13",
        );
        assert!(title_matches(&seed.title, &candidate.title));
        assert!(matches_seed(&seed, &candidate));
    }

    #[test]
    fn best_soundcloud_seed_match_uses_strict_then_title_then_duration_fallbacks() {
        let seed = track(
            "m2fH3GnsxCk",
            "Kys (Keep Yourself Safe)",
            "BRN1NG BRAIN SOUND INDUSTRIES",
            "3:13",
        );
        let fan_reupload = item(track(
            "https://soundcloud.com/pepsi-cat-192500539/kys-keep-yourself-safe",
            "Kys (Keep Yourself Safe)",
            "swaggot",
            "3:13",
        ));
        let official_like = item(track(
            "https://soundcloud.com/panicparadiseraveinc/chu-chu-vs-posca-von-gabba-kys-keep-yourself-safe",
            "CHU CHU VS POSCA VON GABBA - KYS [KEEP YOURSELF SAFE]",
            "BRN1NG BRA1N SOUND INDUSTRIES ☆",
            "3:13",
        ));
        // Exact artist+title match wins over fan reupload.
        assert_eq!(
            best_soundcloud_seed_match(&seed, &[fan_reupload.clone(), official_like.clone()])
                .unwrap()
                .id,
            official_like.track.id
        );
        // Fan reupload with matching title & duration works when strict match is absent.
        assert_eq!(
            best_soundcloud_seed_match(&seed, &[fan_reupload]).unwrap().id,
            "https://soundcloud.com/pepsi-cat-192500539/kys-keep-yourself-safe"
        );
        // Duration-only fallback within 15s (legacy pickBestScMatch parity).
        let renamed = item(track(
            "https://soundcloud.com/someone/completely-different",
            "Unrelated Name",
            "Unknown",
            "3:16",
        ));
        assert_eq!(
            best_soundcloud_seed_match(&seed, &[renamed]).unwrap().id,
            "https://soundcloud.com/someone/completely-different"
        );
        // Slowed upload with matching title works even outside 15s tolerance.
        let slowed = item(track(
            "https://soundcloud.com/someone/kys-slowed",
            "Kys (Keep Yourself Safe) [Slowed]",
            "Unknown",
            "4:10",
        ));
        assert_eq!(
            best_soundcloud_seed_match(&seed, &[slowed]).unwrap().id,
            "https://soundcloud.com/someone/kys-slowed"
        );
    }
}
