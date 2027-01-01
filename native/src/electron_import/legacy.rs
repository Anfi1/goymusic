//! Контракт старого ответа для сравнительных тестов на снимке.
use crate::catalog::*;
use serde::Deserialize;

#[derive(Default, Deserialize)]
struct LegacyAuth {
    #[serde(default)]
    yandex: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LegacyImport {
    #[serde(default, deserialize_with = "sync_rows::<_, _, false>")]
    history: Vec<ElectronSyncHistoryItem>,
    #[serde(
        default,
        alias = "liked_ids",
        deserialize_with = "sync_rows::<_, _, false>"
    )]
    liked_ids: Vec<String>,
    #[serde(
        default,
        alias = "liked_tracks",
        deserialize_with = "sync_rows::<_, _, true>"
    )]
    liked_tracks: Vec<ElectronSyncLikedTrack>,
    #[serde(
        default,
        alias = "soundcloud_likes",
        deserialize_with = "sync_rows::<_, _, false>"
    )]
    soundcloud_likes: Vec<ElectronSyncSoundCloudLike>,
    #[serde(alias = "local_overrides")]
    local_overrides: Option<Vec<serde_json::Value>>,
    #[serde(alias = "local_track_metadata")]
    local_track_metadata: Option<Vec<serde_json::Value>>,
    #[serde(alias = "songs_path")]
    songs_path: Option<String>,
    auth: Option<LegacyAuth>,
}

impl LegacyImport {
    pub(super) fn into_electron_sync(self) -> ElectronSyncData {
        ElectronSyncData {
            history: self.history,
            liked_ids: self.liked_ids,
            liked_tracks: self.liked_tracks,
            soundcloud_likes: self.soundcloud_likes,
            local_overrides: self
                .local_overrides
                .unwrap_or_default()
                .into_iter()
                .filter_map(|row| serde_json::from_value(row).ok())
                .collect(),
            local_track_metadata: self
                .local_track_metadata
                .unwrap_or_default()
                .into_iter()
                .take(1024)
                .filter_map(|row| serde_json::from_value(row).ok())
                .collect(),
            songs_path: self.songs_path.filter(|s| !s.trim().is_empty()),
            yandex_source: self.auth.unwrap_or_default().yandex,
        }
    }
}

// В импорте тысячи записей. Держим промежуточный JSON только одной строки.
// Только у карточек лайков контракт разрешает пропустить поврежденную строку.
fn sync_rows<'de, D, T, const SKIP_BAD: bool>(de: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
    struct Rows<T, const SKIP: bool>(std::marker::PhantomData<T>);

    impl<'de, T: serde::de::DeserializeOwned, const SKIP: bool> Visitor<'de> for Rows<T, SKIP> {
        type Value = Vec<T>;

        fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
            out.write_str("an optional list of imported records")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut rows = Vec::new();
            while let Some(row) = seq.next_element::<serde_json::Value>()? {
                match serde_json::from_value(row) {
                    Ok(item) => rows.push(item),
                    Err(_) if SKIP => continue,
                    Err(_) => {
                        while seq.next_element::<IgnoredAny>()?.is_some() {}
                        return Ok(Vec::new());
                    }
                }
            }
            Ok(rows)
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<T>, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Vec::new())
        }
        fn visit_unit<E>(self) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_str<E>(self, _: &str) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_bool<E>(self, _: bool) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_i64<E>(self, _: i64) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_u64<E>(self, _: u64) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_f64<E>(self, _: f64) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
    }

    de.deserialize_any(Rows::<T, SKIP_BAD>(std::marker::PhantomData))
}

#[test]
fn sync_rows_preserve_field_errors_and_read_the_following_fields() {
    let reply: LegacyImport = serde_json::from_str(
        r#"{
        "history":[{"id":"a"},false,{"id":"b"}],
        "likedIds":["a",null,"b"],
        "likedTracks":[{"id":"a"},{"id":1},{"id":"b"}],
        "soundcloudLikes":{"invalid":[1,2]},
        "auth":{"yandex":true}
    }"#,
    )
    .unwrap();
    let sync = reply.into_electron_sync();
    assert!(
        sync.history.is_empty() && sync.liked_ids.is_empty() && sync.soundcloud_likes.is_empty()
    );
    assert_eq!(
        sync.liked_tracks
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(sync.yandex_source);
    let missing: LegacyImport = serde_json::from_str(
        r#"{"history":null,"liked_ids":false,"liked_tracks":2,"soundcloud_likes":"no"}"#,
    )
    .unwrap();
    assert_eq!(missing.into_electron_sync(), ElectronSyncData::default());
}

#[test]
fn legacy_sync_and_local_metadata() {
    let sync = serde_json::from_value::<LegacyImport>(serde_json::json!({
            "status": "ok",
            "history": [{
                "id": "v1", "title": "Song", "artist": "Art",
                "artwork": "https://img", "duration": "3:10",
                "played_at_secs": 1700000000, "source": "youtube"
            }],
            "local_track_metadata": [{
                "id": "v1", "artist": "Artist", "title": "Linked track", "duration": "3:10",
                "artwork": "https://yt3.googleusercontent.com/fixture"
            }],
            "liked_ids": ["v1", "sc:2"],
            "liked_tracks": [
                {"id": "v1", "title": "Song", "artist": "Art"},
                {"id": 100, "title": "Wrong type"},
                {"id": "abcdef-123_", "title": "Fallback", "youtube_liked": true, "liked_at_ms": 1700000000000_u64}
            ],
            "soundcloud_likes": [{
                "source": "soundcloud", "urn": "soundcloud:tracks:2",
                "url": "https://soundcloud.com/fixture/song", "account_id": null,
                "title": "Imported Song", "artist": "Fixture", "artwork": null,
                "duration": "3:10", "liked_at_ms": 1700000000000_u64, "local_only": true
            }],
            "songs_path": "H:\\Programs\\GoyMusicSongs",
            "auth": {"youtube": true, "soundcloud": false, "yandex": true}
        })).unwrap().into_electron_sync();
    assert_eq!(sync.history.len(), 1);
    assert_eq!(sync.history[0].played_at_secs, 1700000000);
    assert_eq!(sync.liked_ids, vec!["v1", "sc:2"]);
    let card =
        crate::local_library::validate_imported_metadata(sync.local_track_metadata[0].clone())
            .unwrap();
    assert_eq!(
        card.artwork.as_deref(),
        Some("https://yt3.googleusercontent.com/fixture")
    );
    assert_eq!(sync.liked_tracks.len(), 2);
    assert_eq!(sync.liked_tracks[1].liked_at_ms, Some(1700000000000));
    assert!(sync.liked_tracks[1].clone().into_youtube().is_some());
    assert!(sync.liked_tracks[0].clone().into_youtube().is_none());
    let local = ElectronSyncLikedTrack {
        id: "abcdef-123_".into(),
        youtube_liked: true,
        album: Some("Record".into()),
        artist_ids: vec![None, Some("UC2".into())],
        ..Default::default()
    }
    .into_youtube()
    .unwrap();
    assert_eq!(local.track.album.as_deref(), Some("Record"));
    assert_eq!(local.artist_ids[1].as_deref(), Some("UC2"));
    assert_eq!(sync.soundcloud_likes.len(), 1);
    assert!(sync.soundcloud_likes[0].local_only);
    assert_eq!(sync.soundcloud_likes[0].account_id, None);
    assert_eq!(sync.soundcloud_likes[0].liked_at_ms, Some(1700000000000));
    let legacy = serde_json::from_value::<LegacyImport>(serde_json::json!({"status": "ok"}))
        .unwrap()
        .into_electron_sync();
    assert!(legacy.soundcloud_likes.is_empty());
    assert_eq!(
        sync.songs_path.as_deref(),
        Some("H:\\Programs\\GoyMusicSongs")
    );
    assert!(sync.yandex_source);
}
#[test]
#[ignore = "Требуется изолированная копия библиотеки и результат прежнего импортера в stdin"]
fn compare_snapshot() {
    use std::io::Write;
    let profile = std::env::var_os("GOYMUSIC_IMPORT_FIXTURE").expect("Missing fixture");
    let start = std::time::Instant::now();
    let data = super::from_profile(std::path::Path::new(&profile), &[], &|| Ok(())).unwrap();
    println!("import_ms={}", start.elapsed().as_millis());
    std::io::stdout().flush().unwrap();
    let old = serde_json::from_reader::<_, LegacyImport>(std::io::stdin().lock())
        .ok()
        .expect("Invalid legacy fixture")
        .into_electron_sync();
    let mut same = true;
    macro_rules! compare {
        ($name:ident) => {{
            let a = &data.$name;
            let b = &old.$name;
            let mismatch = a.iter().zip(b).filter(|(x, y)| x != y).count();
            println!(
                "rows {} current={} previous={} different={}",
                stringify!($name),
                a.len(),
                b.len(),
                mismatch
            );
            same &= a == b;
        }};
    }
    compare!(history);
    compare!(liked_ids);
    compare!(liked_tracks);
    compare!(soundcloud_likes);
    compare!(local_overrides);
    compare!(local_track_metadata);
    if !same {
        let pairs = data.local_overrides.iter().zip(&old.local_overrides);
        println!(
            "diff_overrides order={} gains={} raw_gain={} dates={} filename={}",
            pairs
                .clone()
                .filter(|(a, b)| a.video_id != b.video_id)
                .count(),
            pairs
                .clone()
                .filter(|(a, b)| (a.gain_db - b.gain_db).abs() > 1e-10)
                .count(),
            pairs
                .clone()
                .filter(|(a, b)| a.gain_db != b.gain_db)
                .count(),
            pairs
                .clone()
                .filter(|(a, b)| a.added_at != b.added_at)
                .count(),
            pairs.filter(|(a, b)| a.filename != b.filename).count()
        );
        let pairs = data
            .local_track_metadata
            .iter()
            .zip(&old.local_track_metadata);
        println!(
            "diff_metadata order={} artwork={} artist={} title={} duration={}",
            pairs.clone().filter(|(a, b)| a.id != b.id).count(),
            pairs
                .clone()
                .filter(|(a, b)| a.artwork != b.artwork)
                .count(),
            pairs.clone().filter(|(a, b)| a.artist != b.artist).count(),
            pairs.clone().filter(|(a, b)| a.title != b.title).count(),
            pairs.filter(|(a, b)| a.duration != b.duration).count()
        );
    }
    assert!(same, "The library differs from the prior import");
}
