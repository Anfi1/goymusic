use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::NamedTempFile;

use crate::local_library;

const ELECTRON_MANIFEST_NAME: &str = "goymusic-overrides.json";

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedOverrides {
    Versioned {
        bindings: BTreeMap<String, PathBuf>,
        skip_manifest: bool,
        #[serde(default)]
        metadata: BTreeMap<String, ElectronOverrideEntry>,
    },
    Legacy(BTreeMap<String, PathBuf>),
}

#[derive(Serialize)]
struct SavedOverrideIndex<'a> {
    bindings: &'a BTreeMap<String, PathBuf>,
    skip_manifest: bool,
    metadata: &'a BTreeMap<String, ElectronOverrideEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ElectronOverrideEntry {
    #[serde(rename = "videoId")]
    video_id: String,
    filename: String,
    #[serde(rename = "sourceUrl", default)]
    source_url: String,
    #[serde(rename = "sourceType", default = "default_source_type")]
    source_type: String,
    #[serde(rename = "gainDb", default)]
    gain_db: f64,
    #[serde(rename = "addedAt", default)]
    added_at: u64,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

fn default_source_type() -> String {
    "local".to_owned()
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn resolve_manifest_path(songs_dir: &Path, canonical_dir: &Path, filename: &str) -> Option<PathBuf> {
    let p = PathBuf::from(filename);
    let path = if p.is_absolute() {
        p
    } else {
        if !p.components().all(|part| matches!(part, std::path::Component::Normal(_))) {
            return None;
        }
        songs_dir.join(p)
    };
    if !local_library::is_audio_file(&path) || !path.is_file() {
        return None;
    }
    path.canonicalize().ok()?.starts_with(canonical_dir).then_some(path)
}

fn manifest_filename_for(songs_dir: &Path, path: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(songs_dir) {
        rel.to_string_lossy().into_owned()
    } else {
        path.to_string_lossy().into_owned()
    }
}

fn measured_gain(entry: &ElectronOverrideEntry) -> Option<f64> {
    let measured = match entry.extra.get("gainMeasured").and_then(Value::as_bool) {
        Some(value) => value,
        None => entry.gain_db != 0.0,
    };
    (measured && entry.gain_db.is_finite()).then_some(entry.gain_db)
}

#[derive(Clone, Debug)]
pub struct OverrideRecovery {
    entries: Vec<(ElectronOverrideEntry, PathBuf)>,
}

impl OverrideRecovery {
    pub fn scan(songs_dir: &Path, known_ids: &[String]) -> Result<Self, String> {
        let files = fs::read_dir(songs_dir)
            .map_err(|e| format!("Cannot read songs folder: {e}"))?;
        let mut files_by_name = BTreeMap::new();
        for file in files {
            let file = file.map_err(|e| format!("Cannot read songs folder entry: {e}"))?;
            if !file.file_type().map_err(|e| e.to_string())?.is_file() {
                continue;
            }
            let path = file.path();
            let is_audio = path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
                local_library::AUDIO_EXT.iter().any(|audio| ext.eq_ignore_ascii_case(audio))
            });
            if is_audio {
                if let Ok(filename) = file.file_name().into_string() {
                    files_by_name.insert(filename, path);
                }
            }
        }

        let manifest = fs::read_to_string(songs_dir.join(ELECTRON_MANIFEST_NAME))
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok())
            .unwrap_or_default();
        let mut entries = BTreeMap::new();
        let mut manifest_files = BTreeSet::new();
        for raw in manifest {
            let Ok(mut entry) = serde_json::from_value::<ElectronOverrideEntry>(raw) else { continue };
            entry.video_id = entry.video_id.trim().to_owned();
            if entry.video_id.is_empty() {
                continue;
            }
            if let Some(path) = files_by_name.get(&entry.filename) {
                manifest_files.insert(entry.filename.clone());
                entries.insert(entry.video_id.clone(), (entry, path.clone()));
            }
        }
        let ids_by_filename: BTreeMap<_, _> = known_ids.iter().map(|id| (song_file_id(id), id)).collect();
        let mut from_names: BTreeMap<String, (ElectronOverrideEntry, PathBuf)> = BTreeMap::new();
        for (filename, path) in files_by_name {
            if manifest_files.contains(&filename) {
                continue;
            }
            let Some((file_id, added_at)) = parse_song_filename(&filename) else { continue };
            let video_id = if let Some(id) = ids_by_filename.get(file_id) {
                (*id).clone()
            } else if file_id.len() == 11 && file_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
                file_id.to_owned()
            } else {
                continue;
            };
            if entries.contains_key(&video_id)
                || from_names.get(&video_id).is_some_and(|(entry, _)| entry.added_at >= added_at)
            {
                continue;
            }
            from_names.insert(video_id.clone(), (ElectronOverrideEntry {
                video_id,
                source_url: filename.clone(),
                filename,
                source_type: default_source_type(),
                gain_db: 0.0,
                added_at,
                extra: BTreeMap::new(),
            }, path));
        }
        Ok(Self { entries: entries.into_values().chain(from_names.into_values()).collect() })
    }

    pub fn without_source_urls(mut self) -> Self {
        for (entry, _) in &mut self.entries {
            entry.source_url.clear();
            entry.extra.retain(|key, _| key == "gainMeasured");
        }
        self
    }
}

fn song_file_id(id: &str) -> String {
    let replaced = id.replace(['<', '>', ':', '"', '/', '\\', '|', '?', '*', ' '], "-");
    let mut filename = replaced.trim_matches('-').to_owned();
    while filename.contains("..") {
        filename = filename.replace("..", "-");
    }
    if filename.is_empty() { "Unknown".to_owned() } else { filename }
}

fn parse_song_filename(filename: &str) -> Option<(&str, u64)> {
    let (stem, _) = filename.rsplit_once('.')?;
    let (id, timestamp) = stem.rsplit_once('_')?;
    if timestamp.len() != 13 || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = id.strip_prefix("dl_direct_").unwrap_or(id);
    Some((id, timestamp.parse().ok()?))
}

fn atomic_write_json(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create overrides directory: {e}"))?;
    let mut tmp = NamedTempFile::new_in(parent)
        .map_err(|e| format!("Cannot create temp overrides file: {e}"))?;
    tmp.write_all(bytes)
        .map_err(|e| format!("Cannot write temp overrides file: {e}"))?;
    tmp.flush()
        .map_err(|e| format!("Cannot flush temp overrides file: {e}"))?;
    tmp.persist(target)
        .map_err(|e| format!("Cannot replace overrides file: {}", e.error))?;
    Ok(())
}

const PROBE_RETRY: Duration = Duration::from_secs(8);
const AVAILABILITY_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub(crate) struct Probe {
    pub id: String,
    pub path: PathBuf,
    started_at: Instant,
}

#[derive(Default)]
pub(crate) struct Availability {
    checked: HashMap<String, (PathBuf, Option<bool>, Instant)>,
    pending: HashMap<String, Instant>,
}

impl Availability {
    pub fn contains(&self, id: &str, path: &Path, now: Instant) -> bool {
        self.checked.get(id).is_some_and(|(previous, exists, at)| {
            previous.as_path() == path && *exists == Some(true)
                && now.saturating_duration_since(*at) < AVAILABILITY_TTL
        })
    }

    pub fn request(&mut self, id: &str, path: &Path, now: Instant, force: bool) -> Option<Probe> {
        if self.pending.contains_key(id) || self.checked.get(id).is_some_and(|(previous, _, at)| {
            previous.as_path() == path
                && (*at >= now || (!force && now.saturating_duration_since(*at) < PROBE_RETRY))
        }) {
            return None;
        }
        let id = id.to_owned();
        self.pending.insert(id.clone(), now);
        Some(Probe { id, path: path.to_owned(), started_at: now })
    }

    pub fn pending(&self) -> usize { self.pending.len() }

    pub fn finish(&mut self, probe: Probe, binding: Option<&Path>, result: Option<bool>) {
        if self.pending.get(&probe.id) != Some(&probe.started_at) { return; }
        self.pending.remove(&probe.id);
        if binding == Some(probe.path.as_path()) {
            self.record(probe.id, probe.path, probe.started_at, result);
        }
    }

    pub fn record(&mut self, id: String, path: PathBuf, at: Instant, result: Option<bool>) {
        if !self.checked.get(&id).is_some_and(|(_, _, last)| *last > at) {
            self.checked.insert(id, (path, result, at));
        }
    }
}

pub(crate) async fn check_path(path: PathBuf, workers: Arc<tokio::sync::Semaphore>) -> Option<bool> {
    let check = async {
        let permit = workers.acquire_owned().await.ok()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            path.is_file()
        }).await.ok()
    };
    tokio::time::timeout(Duration::from_secs(2), check).await.ok().flatten()
}

/// Persistent mapping from catalog track IDs to local audio file overrides.
#[derive(Clone, Debug)]
pub struct LocalOverrides {
    path: PathBuf,
    songs_dir: Option<PathBuf>,
    map: BTreeMap<String, PathBuf>,
    electron_entries: BTreeMap<String, ElectronOverrideEntry>,
    skip_manifest: bool,
}

impl Default for LocalOverrides {
    fn default() -> Self {
        Self {
            path: Self::default_path(),
            songs_dir: None,
            map: BTreeMap::new(),
            electron_entries: BTreeMap::new(),
            skip_manifest: false,
        }
    }
}

impl LocalOverrides {
    /// Default persistence location: `%LOCALAPPDATA%\GoyMusic-Native\overrides.json`.
    pub fn default_path() -> PathBuf {
        let base = env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| env::var_os("APPDATA").filter(|v| !v.is_empty()))
            .or_else(|| env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir);
        base.join("GoyMusic-Native").join("overrides.json")
    }

    /// Loads overrides from the default path merged with Electron's `goymusic-overrides.json`
    /// inside `local_library::default_songs_folder()` when available.
    pub fn load() -> Self {
        Self::load_with_songs_dir(Self::default_path(), local_library::default_songs_folder())
    }

    /// Loads overrides from a specific file path without touching Electron's manifest.
    pub fn load_from(path: impl AsRef<Path>) -> Self {
        Self::load_with_songs_dir(path, None)
    }

    /// Loads Rust overrides from `path` and optionally merges Electron's `goymusic-overrides.json`
    /// from `songs_dir`.
    pub fn load_with_songs_dir(path: impl AsRef<Path>, songs_dir: Option<PathBuf>) -> Self {
        let path = path.as_ref().to_path_buf();
        let saved = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<SavedOverrides>(&text).ok());
        Self::from_index(path, saved, songs_dir)
    }

    pub fn read_index_strict(path: &Path) -> Result<Self, String> {
        let saved = match fs::File::open(path) {
            Ok(file) => Some(serde_json::from_reader(file).map_err(|_| "Invalid native overrides index.".to_owned())?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("Cannot open native overrides index: {error}")),
        };
        Ok(Self::from_index(path.to_owned(), saved, None))
    }

    fn from_index(path: PathBuf, saved: Option<SavedOverrides>, songs_dir: Option<PathBuf>) -> Self {
        let (map, skip_manifest, electron_entries) = match saved {
            Some(SavedOverrides::Versioned { bindings, skip_manifest, metadata }) => (bindings, skip_manifest, metadata),
            Some(SavedOverrides::Legacy(bindings)) => (bindings, false, BTreeMap::new()),
            None => (BTreeMap::new(), false, BTreeMap::new()),
        };
        let mut store = Self {
            path,
            songs_dir: None,
            map,
            electron_entries,
            skip_manifest,
        };
        if let Some(dir) = songs_dir {
            store.set_songs_dir(Some(dir));
        }
        store
    }

    /// Sets the active songs directory and merges its `goymusic-overrides.json` if present.
    pub fn set_songs_dir(&mut self, songs_dir: Option<PathBuf>) -> usize {
        self.songs_dir = songs_dir.filter(|d| d.is_dir());
        let Some(dir) = self.songs_dir.clone() else {
            return 0;
        };
        if self.skip_manifest { 0 } else { self.merge_electron_manifest(&dir) }
    }

    /// Reads `goymusic-overrides.json` inside `songs_dir`, resolves relative filenames,
    /// and merges valid entries with the in-memory map. Returns the number of merged entries.
    pub fn merge_electron_manifest(&mut self, songs_dir: &Path) -> usize {
        let Ok(canonical_dir) = songs_dir.canonicalize() else { return 0 };
        let manifest_path = songs_dir.join(ELECTRON_MANIFEST_NAME);
        if !manifest_path.canonicalize().is_ok_and(|path| path.starts_with(&canonical_dir)) {
            return 0;
        }
        let Ok(text) = fs::read_to_string(&manifest_path) else {
            return 0;
        };
        let Ok(entries) = serde_json::from_str::<Vec<Value>>(&text) else {
            return 0;
        };

        let mut merged = 0usize;
        for raw in entries {
            let Ok(mut entry) = serde_json::from_value::<ElectronOverrideEntry>(raw) else { continue };
            let id = entry.video_id.trim().to_owned();
            if id.is_empty() || entry.filename.trim().is_empty() {
                continue;
            }
            let Some(resolved) = resolve_manifest_path(songs_dir, &canonical_dir, &entry.filename) else { continue };
            let existing_valid = self.map.get(&id).is_some_and(|p| p.is_file());
            if !existing_valid {
                self.map.insert(id.clone(), resolved.clone());
                merged += 1;
            }
            if self.map.get(&id) == Some(&resolved) {
                entry.filename = resolved.to_string_lossy().into_owned();
                self.electron_entries.insert(id, entry);
            }
        }
        merged
    }

    pub fn sync_electron_folder(
        &mut self,
        folder: &Path,
        entries: Vec<crate::catalog::ElectronSyncLocalOverride>,
        persist: bool,
    ) -> Result<usize, String> {
        let canonical_dir = folder.canonicalize().map_err(|error| error.to_string())?;
        let mut next = self.clone();
        let mut count = next.set_songs_dir(Some(folder.to_owned()));
        if !next.skip_manifest {
            for entry in entries {
                let id = entry.video_id;
                let filename = Path::new(&entry.filename);
                if id.trim().is_empty()
                    || filename.file_name() != Some(filename.as_os_str())
                    || !entry.gain_db.is_finite()
                    || next.map.get(&id).is_some_and(|path| path.is_file())
                {
                    continue;
                }
                let Some(path) = resolve_manifest_path(folder, &canonical_dir, &entry.filename) else { continue };
                let extra = entry.gain_measured.into_iter()
                    .map(|measured| ("gainMeasured".to_owned(), Value::Bool(measured))).collect();
                next.map.insert(id.clone(), path.clone());
                next.electron_entries.insert(id.clone(), ElectronOverrideEntry {
                    video_id: id,
                    filename: path.to_string_lossy().into_owned(),
                    source_url: String::new(),
                    source_type: default_source_type(),
                    gain_db: entry.gain_db,
                    added_at: entry.added_at,
                    extra,
                });
                count += 1;
            }
        }
        if persist && (next.map != self.map || next.electron_entries != self.electron_entries) {
            next.save_index()?;
        }
        *self = next;
        Ok(count)
    }

    /// Atomically persists overrides to Rust's `overrides.json`, and also writes back
    /// Electron's `goymusic-overrides.json` inside `songs_dir` when configured and existing.
    pub fn save(&self) -> Result<(), String> {
        self.save_index()?;
        if self.skip_manifest {
            return Ok(());
        }
        if let Some(dir) = &self.songs_dir {
            if dir.is_dir() {
                let manifest_path = dir.join(ELECTRON_MANIFEST_NAME);
                let out = self.build_electron_manifest(dir);
                let manifest_bytes = serde_json::to_vec_pretty(&out)
                    .map_err(|e| format!("Cannot serialize Electron overrides manifest: {e}"))?;
                atomic_write_json(&manifest_path, &manifest_bytes)?;
            }
        }
        Ok(())
    }

    fn save_index(&self) -> Result<(), String> {
        let bytes = if self.skip_manifest || !self.electron_entries.is_empty() {
            serde_json::to_vec_pretty(&SavedOverrideIndex {
                bindings: &self.map,
                skip_manifest: self.skip_manifest,
                metadata: &self.electron_entries,
            })
        } else {
            serde_json::to_vec_pretty(&self.map)
        }
            .map_err(|e| format!("Cannot serialize overrides: {e}"))?;
        atomic_write_json(&self.path, &bytes)
    }

    pub fn reset_bindings(&mut self) -> Result<(), String> {
        let mut next = Self {
            path: self.path.clone(),
            songs_dir: self.songs_dir.clone(),
            map: BTreeMap::new(),
            electron_entries: self.electron_entries.clone(),
            skip_manifest: true,
        };
        next.save_index()?;
        std::mem::swap(self, &mut next);
        Ok(())
    }

    pub fn restore_bindings(&mut self, recovery: OverrideRecovery) -> Result<usize, String> {
        self.restore_bindings_checked(recovery, true, || Ok(()))
    }

    pub fn restore_bindings_checked(
        &mut self, recovery: OverrideRecovery, persist: bool, before_save: impl FnOnce() -> Result<(), String>,
    ) -> Result<usize, String> {
        let mut next = self.clone();
        let mut used: BTreeSet<_> = next.map.values().cloned().collect();
        let mut count = 0;
        for (mut entry, path) in recovery.entries {
            if next.get(&entry.video_id).is_some() || !path.is_file() || !used.insert(path.clone()) {
                continue;
            }
            if !entry.extra.contains_key("gainMeasured") && measured_gain(&entry).is_none() {
                if let Some(previous) = next.metadata_for(&entry.video_id, &path) {
                    entry = previous.clone();
                }
            }
            entry.filename = path.to_string_lossy().into_owned();
            next.map.insert(entry.video_id.clone(), path);
            next.electron_entries.insert(entry.video_id.clone(), entry);
            count += 1;
        }
        if count > 0 && persist {
            before_save()?;
            next.save_index()?;
            *self = next;
        }
        Ok(count)
    }

    fn build_electron_manifest(&self, songs_dir: &Path) -> Vec<ElectronOverrideEntry> {
        let mut out = Vec::with_capacity(self.map.len());
        for (id, path) in &self.map {
            if let Some(existing) = self.metadata_for(id, path) {
                let filename = manifest_filename_for(songs_dir, path);
                let mut updated = existing.clone();
                updated.filename = filename.clone();
                if updated.source_url.is_empty() {
                    updated.source_url = filename;
                }
                out.push(updated);
            } else {
                let filename = manifest_filename_for(songs_dir, path);
                out.push(ElectronOverrideEntry {
                    video_id: id.clone(),
                    filename: filename.clone(),
                    source_url: filename,
                    source_type: default_source_type(),
                    gain_db: 0.0,
                    added_at: now_millis(),
                    extra: BTreeMap::new(),
                });
            }
        }
        out
    }

    pub fn binding(&self, id: &str) -> Option<(&Path, Option<f64>)> {
        let path = self.map.get(id)?.as_path();
        Some((path, self.metadata_for(id, path).and_then(measured_gain)))
    }

    /// Returns the overridden local path only if the file currently exists on disk.
    pub fn get(&self, id: &str) -> Option<&PathBuf> {
        self.map.get(id).filter(|path| path.is_file())
    }

    pub fn local_bindings(&self) -> impl Iterator<Item = (&str, &Path, u64)> {
        self.map.iter().map(|(id, path)| {
            let added_at = self.metadata_for(id, path).map_or(0, |entry| entry.added_at);
            (id.as_str(), path.as_path(), added_at)
        })
    }

    fn metadata_for(&self, id: &str, path: &Path) -> Option<&ElectronOverrideEntry> {
        let entry = self.electron_entries.get(id)?;
        (Path::new(&entry.filename) == path).then_some(entry)
    }

    pub fn gain_db(&self, id: &str) -> Option<f64> {
        measured_gain(self.metadata_for(id, self.get(id)?)?)
    }

    pub fn set(&mut self, id: String, path: PathBuf) {
        if !id.trim().is_empty() {
            if self.metadata_for(&id, &path).is_none() {
                self.electron_entries.remove(&id);
            }
            self.map.insert(id, path);
        }
    }

    pub fn remove(&mut self, id: &str) {
        self.map.remove(id);
        self.electron_entries.remove(id);
    }

    /// Reports whether an override record exists for `id` (even if the target file was moved/deleted).
    pub fn contains(&self, id: &str) -> bool {
        self.map.contains_key(id)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_badges_are_bounded_by_probe_age_and_current_path() {
        let start = Instant::now();
        let path = PathBuf::from("first.opus");
        let replacement = PathBuf::from("replacement.opus");
        let mut availability = Availability::default();
        let probe = availability.request("track", &path, start, false).unwrap();
        assert!(availability.request("track", &path, start, false).is_none());
        assert!(!availability.contains("track", &path, start));

        availability.finish(probe, Some(&replacement), Some(true));
        assert!(!availability.contains("track", &replacement, start));
        let probe = availability.request("track", &replacement, start, false).unwrap();
        availability.finish(probe, Some(&replacement), Some(true));
        assert!(availability.contains("track", &replacement, start));
        assert!(availability.request("track", &replacement, start, true).is_none());
        assert!(!availability.contains("track", &path, start));
        assert!(!availability.contains("track", &replacement, start + AVAILABILITY_TTL));

        let later = start + Duration::from_secs(10);
        let probe = availability.request("track", &replacement, later, true).unwrap();
        availability.record("track".into(), replacement.clone(), later + Duration::from_secs(1), Some(false));
        availability.finish(probe, Some(&replacement), Some(true));
        assert!(!availability.contains("track", &replacement, later + Duration::from_secs(2)));
    }

    #[test]
    fn background_probe_finds_a_removed_or_restored_override() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("override.opus");
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let workers = Arc::new(tokio::sync::Semaphore::new(1));
        assert_eq!(rt.block_on(check_path(path.clone(), Arc::clone(&workers))), Some(false));
        fs::write(&path, "fixture only").unwrap();
        assert_eq!(rt.block_on(check_path(path.clone(), Arc::clone(&workers))), Some(true));
        fs::remove_file(&path).unwrap();
        assert_eq!(rt.block_on(check_path(path, workers)), Some(false));
    }


    #[test]
    fn set_get_only_when_file_exists_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("track.flac");
        let missing = dir.path().join("missing.mp3");
        fs::write(&file, b"audio").unwrap();

        let mut overrides = LocalOverrides::load_from(dir.path().join("overrides.json"));
        overrides.set("t1".into(), file.clone());
        overrides.set("t2".into(), missing);

        assert!(overrides.contains("t1"));
        assert!(overrides.contains("t2"));
        assert_eq!(overrides.get("t1"), Some(&file));
        assert_eq!(overrides.get("t2"), None);

        overrides.remove("t1");
        assert!(!overrides.contains("t1"));
        assert_eq!(overrides.get("t1"), None);
    }

    #[test]
    fn atomic_save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("nested/overrides.json");
        let audio = dir.path().join("song.wav");
        fs::write(&audio, b"wav").unwrap();

        let mut overrides = LocalOverrides::load_from(&json_path);
        overrides.set("vid1".into(), audio.clone());
        overrides.save().unwrap();
        assert!(json_path.is_file());

        let reloaded = LocalOverrides::load_from(&json_path);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded.get("vid1"), Some(&audio));
    }

    #[test]
    fn missing_or_corrupt_json_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = LocalOverrides::load_from(dir.path().join("none.json"));
        assert!(missing.is_empty());

        let corrupt_path = dir.path().join("corrupt.json");
        fs::write(&corrupt_path, b"{not json").unwrap();
        let corrupt = LocalOverrides::load_from(&corrupt_path);
        assert!(corrupt.is_empty());
    }

    #[test]
    fn reset_survives_reload_without_touching_audio_or_the_backup_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("song.opus");
        fs::write(&file, b"fixture").unwrap();
        let manifest = dir.path().join(ELECTRON_MANIFEST_NAME);
        let backup = br#"[{"videoId":"saved","filename":"song.opus","gainDb":4.5}]"#;
        fs::write(&manifest, backup).unwrap();
        let index = dir.path().join("native-overrides.json");
        let songs = Some(dir.path().to_owned());
        let mut store = LocalOverrides::load_with_songs_dir(&index, songs.clone());
        assert_eq!(store.get("saved"), Some(&file));
        store.reset_bindings().unwrap();
        store.save().unwrap();
        store = LocalOverrides::load_with_songs_dir(&index, songs.clone());
        assert!(store.is_empty());
        assert_eq!(fs::read(&file).unwrap(), b"fixture");
        assert_eq!(fs::read(&manifest).unwrap(), backup);

        let recovery = OverrideRecovery::scan(dir.path(), &[]).unwrap();
        assert_eq!(store.restore_bindings(recovery).unwrap(), 1);
        let loaded = LocalOverrides::load_with_songs_dir(index, songs);
        assert_eq!(loaded.get("saved"), Some(&file));
    }

    #[test]
    fn restore_keeps_existing_bindings_and_prefers_manifest_then_latest_filename() {
        let dir = tempfile::tempdir().unwrap();
        let write_file = |name| {
            let path = dir.path().join(name);
            fs::write(&path, b"fixture").unwrap();
            path
        };
        let kept = write_file("keep.flac");
        let from_manifest = write_file("abcdefghijk_1774472485650.opus");
        write_file("abcdefghijk_1774472485651.opus");
        write_file("xyz123xyz12_1774472485650.opus");
        let latest = write_file("dl_direct_xyz123xyz12_1774472485651.opus");
        write_file("123456789ab_1774472485651.txt");
        let sc_id = "https://soundcloud.com/fixture/song".to_owned();
        let sc_file = write_file(&format!("{}_1774472485650.FLAC", song_file_id(&sc_id)));
        fs::write(dir.path().join(ELECTRON_MANIFEST_NAME), br#"[
            {"videoId":"existing","filename":"keep.flac"},
            {"videoId":"alias","filename":"keep.flac"},
            {"videoId":"abcdefghijk","filename":"abcdefghijk_1774472485650.opus","gainDb":4.5},
            {"videoId":17,"filename":"bad.opus"}
        ]"#).unwrap();
        let mut store = LocalOverrides::load_from(dir.path().join("native-overrides.json"));
        store.set("existing".into(), kept.clone());
        store.set("abcdefghijk".into(), dir.path().join("missing.opus"));
        let recovery = OverrideRecovery::scan(dir.path(), &[sc_id.clone()]).unwrap();
        assert_eq!(store.restore_bindings(recovery).unwrap(), 3);
        assert_eq!(store.get("existing"), Some(&kept));
        assert!(!store.contains("alias"));
        assert!(!store.contains("123456789ab"));
        assert_eq!(store.get("abcdefghijk"), Some(&from_manifest));
        assert_eq!(store.get("xyz123xyz12"), Some(&latest));
        assert_eq!(store.get(&sc_id), Some(&sc_file));
        assert_eq!(store.electron_entries["abcdefghijk"].gain_db, 4.5);
    }

    #[test]
    fn restored_measured_gain_survives_reset_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let songs = Some(dir.path().to_owned());
        let index = dir.path().join("native.json");
        let file = dir.path().join("abcdefghijk_1774472485650.opus");
        fs::write(&file, b"fixture").unwrap();
        let manifest = dir.path().join(ELECTRON_MANIFEST_NAME);
        fs::write(&manifest, br#"[{
            "videoId":"abcdefghijk",
            "filename":"abcdefghijk_1774472485650.opus",
            "gainDb":0,
            "gainMeasured":true,
            "sourceUrl":"fixture-origin",
            "sourceType":"soundcloud",
            "addedAt":1774472485650,
            "custom":"retained"
        }]"#).unwrap();
        let mut store = LocalOverrides::load_with_songs_dir(&index, songs.clone());
        assert_eq!(store.gain_db("abcdefghijk"), Some(0.0));
        store.reset_bindings().unwrap();
        fs::remove_file(manifest).unwrap();

        store = LocalOverrides::load_with_songs_dir(&index, songs);
        assert_eq!(store.gain_db("abcdefghijk"), None);
        let found = OverrideRecovery::scan(dir.path(), &[]).unwrap();
        assert_eq!(store.restore_bindings(found).unwrap(), 1);
        store = LocalOverrides::load_from(index);
        assert_eq!(store.gain_db("abcdefghijk"), Some(0.0));
        let restored = &store.electron_entries["abcdefghijk"];
        assert_eq!(restored.source_url, "fixture-origin");
        assert_eq!(restored.source_type, "soundcloud");
        assert_eq!(restored.added_at, 1_774_472_485_650);
        assert_eq!(restored.extra["custom"], "retained");

        let replacement = dir.path().join("replacement.opus");
        fs::write(&replacement, b"fixture").unwrap();
        store.set("abcdefghijk".to_owned(), replacement);
        assert_eq!(store.gain_db("abcdefghijk"), None);
    }

    #[test]
    fn gain_requires_a_live_file_and_a_measured_value() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["legacy.opus", "pending.opus"] {
            fs::write(dir.path().join(file), b"fixture").unwrap();
        }
        fs::write(dir.path().join(ELECTRON_MANIFEST_NAME), br#"[
            {"videoId":"legacy","filename":"legacy.opus","gainDb":-3.5},
            {"videoId":"pending","filename":"pending.opus","gainDb":3.5,"gainMeasured":false},
            {"videoId":"missing","filename":"missing.opus","gainDb":1,"gainMeasured":true}
        ]"#).unwrap();
        let store = LocalOverrides::load_with_songs_dir(dir.path().join("native.json"), Some(dir.path().to_owned()));
        assert_eq!(store.gain_db("legacy"), Some(-3.5));
        assert_eq!(store.gain_db("pending"), None);
        assert_eq!(store.gain_db("missing"), None);
    }

    #[test]
    fn failed_index_write_does_not_change_live_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("abcdefghijk_1774472485650.opus");
        fs::write(&audio, b"fixture").unwrap();
        let mut store = LocalOverrides::load_from(dir.path().join("blocked").join("index.json"));
        fs::write(dir.path().join("blocked"), b"fixture").unwrap();
        store.set("existing".into(), audio.clone());
        assert!(store.reset_bindings().is_err());
        assert_eq!(store.get("existing"), Some(&audio));
        store.remove("existing");
        let recovery = OverrideRecovery::scan(dir.path(), &[]).unwrap();
        assert!(store.restore_bindings(recovery).is_err());
        assert!(store.is_empty());
    }

    #[test]
    fn electron_manifest_roundtrip_and_relative_filename_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let songs_dir = dir.path().join("songs");
        fs::create_dir_all(&songs_dir).unwrap();
        let electron_audio = songs_dir.join("vidA_1774472485646.opus");
        let rust_audio = songs_dir.join("vidB.flac");
        fs::write(&electron_audio, b"opus").unwrap();
        fs::write(&rust_audio, b"flac").unwrap();

        let rust_json = dir.path().join("native/overrides.json");
        fs::create_dir_all(rust_json.parent().unwrap()).unwrap();
        let mut initial_rust = BTreeMap::new();
        initial_rust.insert("vidB".to_owned(), rust_audio.clone());
        fs::write(&rust_json, serde_json::to_vec(&initial_rust).unwrap()).unwrap();

        let manifest_path = songs_dir.join(ELECTRON_MANIFEST_NAME);
        let manifest = r#"[
            {
                "videoId": "vidA",
                "filename": "vidA_1774472485646.opus",
                "sourceUrl": "vidA_1774472485646.opus",
                "sourceType": "local",
                "gainDb": 6.47,
                "addedAt": 1774472485646,
                "gainMeasured": true
            }
        ]"#;
        fs::write(&manifest_path, manifest).unwrap();

        let mut store = LocalOverrides::load_with_songs_dir(&rust_json, Some(songs_dir.clone()));
        assert_eq!(store.len(), 2);
        assert_eq!(store.get("vidA"), Some(&electron_audio));
        assert_eq!(store.get("vidB"), Some(&rust_audio));

        let added_audio = songs_dir.join("vidC.wav");
        fs::write(&added_audio, b"wav").unwrap();
        store.set("vidC".to_owned(), added_audio.clone());
        store.save().unwrap();

        let written: Vec<ElectronOverrideEntry> =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(written.len(), 3);

        let a = written.iter().find(|e| e.video_id == "vidA").unwrap();
        assert_eq!(a.filename, "vidA_1774472485646.opus");
        assert_eq!(a.source_type, "local");
        assert!((a.gain_db - 6.47).abs() < 1e-6);
        assert_eq!(a.added_at, 1_774_472_485_646);
        assert_eq!(a.extra.get("gainMeasured").and_then(Value::as_bool), Some(true));

        let c = written.iter().find(|e| e.video_id == "vidC").unwrap();
        assert_eq!(c.filename, "vidC.wav");
        assert_eq!(c.source_type, "local");

        let reloaded = LocalOverrides::load_with_songs_dir(&rust_json, Some(songs_dir));
        assert_eq!(reloaded.get("vidA"), Some(&electron_audio));
        assert_eq!(reloaded.get("vidB"), Some(&rust_audio));
        assert_eq!(reloaded.get("vidC"), Some(&added_audio));
    }

    #[test]
    fn sync_uses_manifest_then_indexeddb_without_writing_the_electron_folder() {
        let dir = tempfile::tempdir().unwrap();
        let songs = dir.path().join("songs");
        fs::create_dir(&songs).unwrap();
        for name in ["manifest.wav", "fallback.wav", "wrong.wav"] {
            fs::write(songs.join(name), b"fixture").unwrap();
        }
        fs::write(dir.path().join("outside.wav"), b"fixture").unwrap();
        let manifest = br#"[
            {"videoId":"from-manifest","filename":"manifest.wav"},
            {"videoId":"outside","filename":"../outside.wav"},
            {"invalid":true}
        ]"#;
        fs::write(songs.join(ELECTRON_MANIFEST_NAME), manifest).unwrap();
        let index = dir.path().join("index.json");
        let mut store = LocalOverrides::load_with_songs_dir(&index, None);
        let row = |id: &str, filename: &str| crate::catalog::ElectronSyncLocalOverride {
            video_id: id.into(), filename: filename.into(), gain_db: 0.0, gain_measured: Some(true), added_at: 5,
        };
        let imported = vec![
            row("from-manifest", "wrong.wav"),
            row("from-idb", "fallback.wav"),
            row("outside", "../outside.wav"),
        ];
        assert_eq!(store.sync_electron_folder(&songs, imported.clone(), true).unwrap(), 2);
        assert_eq!(store.get("from-manifest"), Some(&songs.join("manifest.wav")));
        assert_eq!(store.get("from-idb"), Some(&songs.join("fallback.wav")));
        assert_eq!(store.gain_db("from-idb"), Some(0.0));
        assert!(store.get("outside").is_none());
        assert_eq!(fs::read(songs.join(ELECTRON_MANIFEST_NAME)).unwrap().as_slice(), manifest);
        let mut reloaded = LocalOverrides::load_with_songs_dir(&index, None);
        assert_eq!(reloaded.get("from-idb"), store.get("from-idb"));
        reloaded.reset_bindings().unwrap();
        assert_eq!(reloaded.sync_electron_folder(&songs, imported, true).unwrap(), 0);
        assert!(reloaded.get("from-idb").is_none());
    }
}
