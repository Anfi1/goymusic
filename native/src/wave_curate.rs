use std::collections::{hash_map::RandomState, HashSet};
use std::hash::BuildHasher;
use std::time::Duration;

use iced::futures::{stream, StreamExt};

use crate::catalog::{self, CatalogCall, EntityTrack, WaveStation};
use crate::discovery_view::{wave_category, WaveFilter};

pub const STATION_ID: &str = "curated";
pub const SOURCE_ID: &str = "my-wave";
const PER_MOOD: usize = 2;
const PLAYLIST_LIMIT: usize = 30;
const MIX_LIMIT: usize = 60;
const IN_FLIGHT: usize = 4;
const BUILD_TIMEOUT: Duration = Duration::from_secs(30);

pub fn pick_mixes(moods: &[WaveFilter], stations: &[WaveStation]) -> Vec<String> {
    let choices: Vec<_> = stations.iter()
        .filter(|station| station.source == "youtube" && !station.id.trim().is_empty())
        .filter_map(|station| Some((wave_category(&station.title)?, &station.id)))
        .collect();
    let mut used = HashSet::new();
    let mut matched = HashSet::new();
    let mut chosen = Vec::new();
    for mood in moods.iter().filter(|&&mood| mood_key(mood).is_some() && matched.insert(mood)) {
        chosen.extend(choices.iter().filter(|(category, _)| category == mood).map(|(_, id)| *id)
            .filter(|id| used.insert(id.as_str())).take(PER_MOOD).cloned());
    }
    chosen
}

pub fn mood_key(mood: WaveFilter) -> Option<&'static str> {
    use WaveFilter::*;
    Some(match mood {
        MyMix => "personal",
        GoodMood => "happy",
        Sad => "sad",
        Sleep => "sleep",
        Chill => "chill",
        Energy => "energy",
        Party => "party",
        Focus => "focus",
        Throwback => "throwback",
        Discovery => "discovery",
        _ => return None,
    })
}

pub fn saved_moods(keys: &[String]) -> Vec<WaveFilter> {
    let mut result = Vec::new();
    for key in keys.iter().take(WaveFilter::CURATE_POOL.len()) {
        if let Some(mood) = WaveFilter::CURATE_POOL.into_iter().find(|&mood| mood_key(mood) == Some(key.as_str())) {
            if !result.contains(&mood) {
                result.push(mood);
            }
        }
    }
    result
}

#[derive(Clone, Debug)]
pub struct Build {
    pub rows: Vec<EntityTrack>,
    pub failed: usize,
}

#[derive(Clone, Debug)]
pub struct CuratedMix {
    pub moods: Vec<WaveFilter>,
    pub tracks: Vec<catalog::Track>,
}

pub async fn build(requests: Vec<(String, CatalogCall)>) -> Build {
    let calls: Vec<_> = requests.iter().map(|(_, call)| call.clone()).collect();
    let pending = stream::iter(requests.into_iter().enumerate().map(|(index, (id, call))| async move {
        let response = tokio::task::spawn_blocking(move ||
            catalog::get_playlist_tracks(id, Some(PLAYLIST_LIMIT), None, call)
        ).await;
        (index, response)
    })).buffer_unordered(IN_FLIGHT);
    iced::futures::pin_mut!(pending);
    let deadline = tokio::time::Instant::now() + BUILD_TIMEOUT;
    let mut replies = Vec::with_capacity(calls.len());
    while let Ok(Some((index, reply))) = tokio::time::timeout_at(deadline, pending.next()).await {
        replies.push((index, reply.ok().and_then(Result::ok).map(|page| page.tracks)));
    }
    if replies.len() != calls.len() {
        for call in &calls { call.cancel(); }
    }
    mix_replies(calls.len(), replies)
}

fn mix_replies(planned: usize, mut replies: Vec<(usize, Option<Vec<EntityTrack>>)>) -> Build {
    let mut failed = planned.saturating_sub(replies.len());
    replies.sort_by_key(|(index, _)| *index);
    let mut lists = Vec::with_capacity(replies.len());
    for (index, reply) in replies {
        match reply {
            Some(mut rows) => {
                rows.truncate(PLAYLIST_LIMIT);
                shuffle(&mut rows, RandomState::new().hash_one(index) | 1);
                lists.push(rows);
            }
            _ => failed += 1,
        }
    }
    Build { rows: blend(lists, MIX_LIMIT), failed }
}

fn shuffle<T>(rows: &mut [T], mut random: u64) {
    for index in (1..rows.len()).rev() {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        rows.swap(index, (random % (index as u64 + 1)) as usize);
    }
}

fn blend(lists: Vec<Vec<EntityTrack>>, cap: usize) -> Vec<EntityTrack> {
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).filter(|rows| rows.len() != 0).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    while out.len() < cap {
        let mut progressed = false;
        for rows in &mut lists {
            let Some(row) = rows.next() else { continue; };
            progressed = true;
            if row.track.id.trim().is_empty() || row.is_available == Some(false)
                || crate::yandex_collection::is_yandex_id(&row.track.id)
            {
                continue;
            }
            if seen.insert(dedup_key(&row)) {
                out.push(row);
                if out.len() == cap { return out; }
            }
        }
        if !progressed { break; }
    }
    out
}

fn dedup_key(row: &EntityTrack) -> String {
    if !crate::sc_likes::is_track_id(&row.track.id) {
        return row.track.id.clone();
    }
    let duration = row.duration.as_deref().or(row.track.duration.as_deref()).unwrap_or_default();
    let parts: Vec<_> = duration.split(':').map(str::parse::<u64>).collect();
    let seconds = match parts.as_slice() {
        [Ok(minutes), Ok(seconds)] => minutes.saturating_mul(60).saturating_add(*seconds),
        [Ok(hours), Ok(minutes), Ok(seconds)] => hours.saturating_mul(3600)
            .saturating_add(minutes.saturating_mul(60)).saturating_add(*seconds),
        _ => 0,
    };
    format!("sc:{}:{}", row.track.title.to_lowercase(), seconds / 2 * 2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Track;

    fn station(id: &str, title: &str, source: &str) -> WaveStation {
        WaveStation { id: id.into(), title: title.into(), thumb_url: None, source: source.into() }
    }

    fn track(id: impl Into<String>) -> EntityTrack {
        let id = id.into();
        EntityTrack::new(crate::catalog::EntityTrackData {
            track: Track::from_saved_catalog(id.clone(), id, "Artist".into()),
            artists: vec![], artist_ids: vec![], album: None, album_id: None, playlist_id: None,
            audio_playlist_id: None, duration: None, views: None, is_popular: false, like_status: None, is_available: None,
        })
    }

    #[test]
    fn picks_two_youtube_stations_per_mood_in_selection_order() {
        let stations = vec![
            station("other", "Good Mood", "soundcloud"),
            station("happy1", "Good  Mood Supermix 1", "youtube"),
            station("happy2", "Микс хорошего настроения 2", "youtube"),
            station("happy3", "Good Mood Supermix 3", "youtube"),
            station("chill", "Chill Supermix 1", "youtube"),
        ];
        assert_eq!(pick_mixes(&[WaveFilter::Chill, WaveFilter::GoodMood], &stations), ["chill", "happy1", "happy2"]);
        assert!(pick_mixes(&[WaveFilter::Party], &stations).is_empty());
        assert_eq!(saved_moods(&["chill".into(), "chill".into(), "yandex".into()]), [WaveFilter::Chill]);
    }

    #[test]
    fn round_robin_deduplicates_caps_and_tolerates_missing_or_unavailable_rows() {
        let mut unavailable = track("unavailable");
        unavailable.is_available = Some(false);
        let short = blend(vec![vec![track("same"), track("a")], vec![], vec![unavailable, track("same"), track("b")]], MIX_LIMIT);
        assert_eq!(short.iter().map(|row| row.track.id.as_str()).collect::<Vec<_>>(), ["same", "a", "b"]);
        let lists = (0..3).map(|index| (0..PLAYLIST_LIMIT).map(|n| track(format!("{index}-{n}"))).collect()).collect();
        let capped = blend(lists, MIX_LIMIT);
        assert_eq!(capped.len(), 60);
        assert_eq!(capped[0].track.id, "0-0");
        assert_eq!(capped[1].track.id, "1-0");
        assert_eq!(capped[2].track.id, "2-0");
    }

    #[test]
    fn soundcloud_dedup_uses_case_fold_and_duration_bucket() {
        let mut a = track("https://soundcloud.com/fixture/one");
        a.track.title = "Fixture".into();
        a.duration = Some("3:00".into());
        let mut b = track("https://soundcloud.com/fixture/two");
        b.track.title = "fixture".into();
        b.duration = Some("3:01".into());
        let mut c = b.clone();
        c.duration = Some("3:02".into());
        let blended = blend(vec![vec![a], vec![b, c]], MIX_LIMIT);
        assert_eq!(blended.len(), 2);
    }

    #[test]
    fn partial_failures_keep_mix_order_and_set_the_failure_count() {
        let built = mix_replies(4, vec![
            (2, Some(vec![track("third")])),
            (1, None),
            (0, Some(vec![track("first")])),
        ]);
        assert_eq!(built.failed, 2);
        assert_eq!(built.rows.iter().map(|row| row.track.id.as_str()).collect::<Vec<_>>(), ["first", "third"]);
    }

    #[test]
    fn prefs_round_trip_only_stable_mood_keys() {
        let moods = [WaveFilter::Discovery, WaveFilter::MyMix];
        let prefs = crate::preferences::Preferences {
            wave_curated_moods: moods.into_iter().filter_map(mood_key).map(str::to_owned).collect(),
            ..crate::preferences::Preferences::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        let restored: crate::preferences::Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(saved_moods(&restored.wave_curated_moods), moods);
        assert!(serde_json::from_str::<crate::preferences::Preferences>("{}").unwrap().wave_curated_moods.is_empty());
    }
}
