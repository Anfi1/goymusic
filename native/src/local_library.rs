use std::env;
use std::fs;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use tempfile::NamedTempFile;

use crate::catalog::{ElectronLocalTrackMetadata, Track};

/// Supported local audio file extensions (lowercase).
pub const AUDIO_EXT: &[&str] = &[
    "mp3", "flac", "m4a", "wav", "ogg", "opus", "aac", "aiff", "wma", "webm", "mp4", "mka",
];

const MAX_DEPTH: usize = 8;
const MAX_TRACKS: usize = 10_000;

fn electron_data_dir() -> Option<PathBuf> {
    env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("goymusic"))
}

fn electron_window_config_path() -> Option<PathBuf> {
    electron_data_dir().map(|dir| dir.join("window-config.json"))
}

fn read_songs_path_from(config_path: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(config_path).ok()?;
    let value = serde_json::from_str::<Value>(&text).ok()?;
    let raw = value.get("songsPath")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    path.is_dir().then_some(path)
}

fn save_songs_path_to(config_path: &Path, songs_path: &Path) -> Result<(), String> {
    let mut obj: Map<String, Value> = match fs::read_to_string(config_path) {
        Ok(text) => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        Err(_) => Map::new(),
    };
    obj.insert(
        "songsPath".to_owned(),
        Value::String(songs_path.to_string_lossy().into_owned()),
    );

    let parent = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("Cannot create window-config directory: {e}"))?;
    let bytes = serde_json::to_vec_pretty(&Value::Object(obj))
        .map_err(|e| format!("Cannot serialize window-config.json: {e}"))?;
    let mut tmp = NamedTempFile::new_in(parent)
        .map_err(|e| format!("Cannot create temp window-config.json: {e}"))?;
    tmp.write_all(&bytes)
        .map_err(|e| format!("Cannot write temp window-config.json: {e}"))?;
    tmp.flush()
        .map_err(|e| format!("Cannot flush temp window-config.json: {e}"))?;
    tmp.persist(config_path)
        .map_err(|e| format!("Cannot replace window-config.json: {}", e.error))?;
    Ok(())
}

/// Returns the default songs folder: Electron's `window-config.json` `songsPath` first,
/// then `%APPDATA%\goymusic\songs`, then `~/Music` (each verified to exist as a directory).
pub fn default_songs_folder() -> Option<PathBuf> {
    if let Some(dir) = electron_songs_folder() {
        return Some(dir);
    }
    let home = env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("HOME").filter(|v| !v.is_empty()))?;
    let music = PathBuf::from(home).join("Music");
    music.is_dir().then_some(music)
}

pub fn electron_songs_folder() -> Option<PathBuf> {
    if let Some(config_path) = electron_window_config_path() {
        if let Some(dir) = read_songs_path_from(&config_path) {
            return Some(dir);
        }
    }
    if let Some(electron_songs) = electron_data_dir().map(|dir| dir.join("songs")) {
        if electron_songs.is_dir() {
            return Some(electron_songs);
        }
    }
    None
}

/// Updates only `songsPath` in `%APPDATA%\goymusic\window-config.json`, preserving all other keys.
pub fn save_electron_songs_path(path: &Path) -> Result<(), String> {
    let config_path = electron_window_config_path()
        .ok_or_else(|| "APPDATA is unavailable for window-config.json".to_owned())?;
    save_songs_path_to(&config_path, path)
}

/// Recursively scans `dir` for local audio files in deterministic sorted order.
/// Ignores symlinks, missing/unreadable entries, and caps depth/count for safety.
pub fn scan_local_folder(dir: &Path) -> Vec<Track> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut paths = Vec::new();
    collect_audio_files(dir, 0, &mut paths);
    paths.sort();
    paths.truncate(MAX_TRACKS);
    paths.into_iter().map(Track::local_path).collect()
}

pub fn project_local_tracks(
    tracks: Vec<Track>,
    overrides: &crate::overrides::LocalOverrides,
    metadata: &HashMap<String, ElectronLocalTrackMetadata>,
    linked_only: bool,
) -> Vec<Track> {
    let mut bindings = HashMap::new();
    for (id, path, added_at) in overrides.local_bindings() {
        if let Ok(path) = path.canonicalize() {
            let binding = bindings.entry(path).or_insert((id, added_at));
            if added_at > binding.1 { *binding = (id, added_at); }
        }
    }
    let mut tracks: Vec<_> = tracks.into_iter().filter_map(|mut track| {
        let binding = track.local.as_ref().and_then(|path| path.canonicalize().ok())
            .and_then(|path| bindings.get(&path)).copied();
        let Some((id, added_at)) = binding else { return (!linked_only).then_some((0, track)); };
        track.artist.clear();
        if let Some(card) = metadata.get(id) {
            if !card.title.is_empty() && card.title != id { track.title.clone_from(&card.title); }
            track.artist.clone_from(&card.artist);
            track.artwork.clone_from(&card.artwork);
            track.duration = (!card.duration.is_empty()).then(|| card.duration.clone());
        }
        Some((added_at, track))
    }).collect();
    if linked_only {
        tracks.sort_by_key(|(added_at, _)| std::cmp::Reverse(*added_at));
    }
    tracks.into_iter().map(|(_, track)| track).collect()
}

pub fn validate_imported_metadata(mut card: ElectronLocalTrackMetadata) -> Option<ElectronLocalTrackMetadata> {
    if card.id.is_empty() || card.id.len() > 512 || card.title.len() > 2048 || card.artist.len() > 2048
        || card.duration.len() > 256
    {
        return None;
    }
    card.artwork = card.artwork.filter(|raw| {
        let Some((host, _)) = raw.strip_prefix("https://").and_then(|value| value.split_once('/')) else {
            return false;
        };
        let trusted_host = matches!(host, "i.ytimg.com" | "lh3.googleusercontent.com" | "yt3.googleusercontent.com" | "yt3.ggpht.com" | "avatars.yandex.net")
            || host.strip_suffix(".sndcdn.com").is_some_and(|label| {
                !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            });
        trusted_host && raw.len() <= 1024 && !raw.contains(['?', '#', '\\'])
            && !raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
            && url::Url::parse(raw).is_ok()
    });
    Some(card)
}

pub fn is_audio_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    AUDIO_EXT.iter().any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

pub fn same_folder(first: &Path, second: &Path) -> bool {
    first == second || first.canonicalize().ok()
        .zip(second.canonicalize().ok())
        .is_some_and(|(first, second)| first == second)
}

fn collect_audio_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH || out.len() >= MAX_TRACKS {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        if out.len() >= MAX_TRACKS {
            break;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            if depth < MAX_DEPTH {
                subdirs.push(path);
            }
        } else if file_type.is_file() && is_audio_file(&path) {
            out.push(path);
        }
    }
    subdirs.sort();
    for subdir in subdirs {
        if out.len() >= MAX_TRACKS {
            break;
        }
        collect_audio_files(&subdir, depth + 1, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn electron_local_projects_bound_files_and_keeps_native_playback_identity() {
        let dir = tempfile::tempdir().unwrap();
        let bound = dir.path().join("abcdefghijk_1234567890123.opus");
        let unbound = dir.path().join("unbound.wav");
        fs::write(&bound, b"fixture").unwrap();
        fs::write(&unbound, b"fixture").unwrap();
        let mut overrides = crate::overrides::LocalOverrides::load_from(dir.path().join("native.json"));
        overrides.set("abcdefghijk".into(), bound.clone());
        let metadata = HashMap::from([("abcdefghijk".into(), ElectronLocalTrackMetadata {
            id: "abcdefghijk".into(), title: "Title".into(), artist: "Artist".into(), duration: "2:03".into(),
            artwork: Some("https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg".into()),
        })]);
        let tracks = scan_local_folder(dir.path());
        let projected = project_local_tracks(tracks.clone(), &overrides, &metadata, true);
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].id, Track::local_path(bound.clone()).id);
        assert_eq!(projected[0].local.as_ref(), Some(&bound));
        assert_eq!(projected[0].title, "Title");
        assert_eq!(projected[0].artist, "Artist");
        assert_eq!(projected[0].duration.as_deref(), Some("2:03"));
        assert_eq!(projected[0].artwork, metadata["abcdefghijk"].artwork);
        assert_eq!(project_local_tracks(tracks, &overrides, &metadata, false).len(), 2);
    }

    #[test]
    fn imported_local_artwork_rejects_non_public_authorities_and_query_strings() {
        for invalid in [
            "http://i.ytimg.com/pic", "https://i.ytimg.com.invalid/pic", "https://@i.ytimg.com/pic",
            "https://i1.sndcdn.com/pic?fixture=1", "https://i.ytimg.com:443/pic",
        ] {
            let card = validate_imported_metadata(ElectronLocalTrackMetadata {
                id: "abcdefghijk".into(), artwork: Some(invalid.into()), ..Default::default()
            }).unwrap();
            assert!(card.artwork.is_none(), "{invalid}");
        }
    }

    #[test]
    fn scans_audio_extensions_case_insensitively_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("Artist/Album");
        fs::create_dir_all(&sub).unwrap();
        fs::write(dir.path().join("z_last.MP3"), b"").unwrap();
        fs::write(dir.path().join("ignore.txt"), b"").unwrap();
        fs::write(sub.join("a_first.flac"), b"").unwrap();
        fs::write(sub.join("b_second.OpUs"), b"").unwrap();
        fs::write(sub.join("cover.jpg"), b"").unwrap();

        let tracks = scan_local_folder(dir.path());
        let names: Vec<_> = tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(names, vec!["a_first", "b_second", "z_last"]);
        assert!(tracks.iter().all(|t| t.local.is_some()));
    }

    #[test]
    fn missing_folder_and_file_path_return_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        assert!(scan_local_folder(&missing).is_empty());

        let file = dir.path().join("song.mp3");
        fs::write(&file, b"").unwrap();
        assert!(scan_local_folder(&file).is_empty());
    }

    #[test]
    fn respects_max_depth() {
        let dir = tempfile::tempdir().unwrap();
        let mut deep = dir.path().to_path_buf();
        for i in 0..=MAX_DEPTH + 1 {
            deep = deep.join(format!("d{i}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("too_deep.wav"), b"").unwrap();
        assert!(scan_local_folder(dir.path()).is_empty());
    }

    #[test]
    fn window_config_songs_path_preserves_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let songs = dir.path().join("songs");
        fs::create_dir_all(&songs).unwrap();
        let cfg = dir.path().join("window-config.json");
        fs::write(
            &cfg,
            r#"{"x":10,"y":20,"width":1200,"songsPath":"C:\\missing\\dir","custom":true}"#,
        )
        .unwrap();

        assert_eq!(read_songs_path_from(&cfg), None);
        save_songs_path_to(&cfg, &songs).unwrap();
        assert_eq!(read_songs_path_from(&cfg), Some(songs.clone()));

        let parsed: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(parsed.get("x").and_then(Value::as_i64), Some(10));
        assert_eq!(parsed.get("y").and_then(Value::as_i64), Some(20));
        assert_eq!(parsed.get("width").and_then(Value::as_i64), Some(1200));
        assert_eq!(parsed.get("custom").and_then(Value::as_bool), Some(true));
        assert_eq!(
            parsed.get("songsPath").and_then(Value::as_str),
            Some(songs.to_string_lossy().as_ref())
        );
    }
}
