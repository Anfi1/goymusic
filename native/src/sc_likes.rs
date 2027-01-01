use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::catalog::{
    self, soundcloud_track_url, CatalogCall, EntityTrack, SoundCloudEntityKind, Track,
};

#[path = "sc_likes_sql.rs"]
mod sql;

const API_ORIGIN: &str = "https://api.soundcloud.com";
const MAX_CACHED_TRACKS: usize = 6_000;
const MAX_LOCAL_TRACKS: usize = 1_000;
pub const LOCAL_SYNC_BATCH: usize = 30;
const MAX_CACHE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TRACK_ALIASES: usize = 6;
const LIKED_HEAD_SIZE: usize = 5;
pub const LEGACY_ACCESS_DENIED: &str = "SoundCloud web-session access unavailable";

#[derive(Clone, Debug)]
pub struct LikedTrack {
    pub urn: String,
    pub row: EntityTrack,
    pub liked_at_ms: Option<u64>,
    pub aliases: Vec<String>,
}

impl LikedTrack {
    fn add_alias(&mut self, alias: &str) {
        if self.aliases.len() >= MAX_TRACK_ALIASES {
            return;
        }
        if let Some(alias) = url_key(alias) {
            if alias != self.row.track.id && !self.aliases.contains(&alias) {
                self.aliases.push(alias);
            }
        }
    }

    fn inherit_metadata(&mut self, old: LikedTrack) {
        self.add_alias(&old.row.track.id);
        for alias in old.aliases {
            self.add_alias(&alias);
        }
        self.liked_at_ms = self.liked_at_ms.or(old.liked_at_ms);
        if self.row.track.artwork.is_none() {
            self.row.track.artwork = old.row.track.artwork.clone();
        }
        if self.row.track.artist.is_empty() {
            self.row.track.artist = old.row.track.artist.clone();
            self.row.artists = old.row.artists.clone();
        }
        if self.row.artist_ids.is_empty() {
            self.row.artist_ids = old.row.artist_ids.clone();
        }
        if self.row.duration.is_none() {
            self.row.duration = old.row.duration.clone();
            self.row.track.duration = old.row.track.duration.clone();
        }
    }
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    tracks: Vec<LikedTrack>,
    complete: bool,
    virtual_count: Option<usize>,
}

pub struct LikesFingerprint {
    count: usize,
    head: Vec<String>,
}

impl LikesFingerprint {
    fn matches(&self, count: usize, head_ids: &[String]) -> bool {
        self.count == count && !self.head.is_empty() && !head_ids.is_empty()
            && self.head.iter().zip(head_ids).all(|(stored, remote)| {
                TrackId::Text(remote.clone()).urn().as_ref() == Some(stored)
            })
    }
}

#[derive(Default)]
pub struct State {
    pub rows: Vec<LikedTrack>,
    local_rows: Vec<LikedTrack>,
    local_unavailable: HashSet<String>,
    pub account_epoch: u64,
    pub epoch: u64,
    pub loaded: bool,
    pub reading: bool,
    virtual_count: Option<usize>,
    active_rating: Option<RatingRequest>,
    queued_ratings: VecDeque<(String, bool)>,
    rating_seq: u64,
    interrupted_read: bool,
    cache: Option<CacheBinding>,
    cache_ready: bool,
    local_ready: bool,
    cache_revision: Arc<Mutex<u64>>,
    remote_revision: Arc<Mutex<u64>>,
}

#[derive(Clone, Debug)]
pub struct RatingRequest {
    pub id: String,
    pub liked: bool,
    seq: u64,
}

pub struct RatingFinish {
    pub accepted: bool,
    pub next: Option<RatingRequest>,
    pub refresh: bool,
}

struct CacheBinding {
    account: String,
    path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct CacheRead {
    account: String,
    path: PathBuf,
    account_epoch: u64,
    revision: u64,
}

#[derive(Clone, Debug)]
pub struct CacheSnapshot {
    account: String,
    account_epoch: u64,
    revision: u64,
    tracks: Vec<LikedTrack>,
    local_rows: Vec<LikedTrack>,
    local_unavailable: HashSet<String>,
    exists: bool,
    virtual_count: Option<usize>,
}

pub struct CacheWrite {
    path: PathBuf,
    account: String,
    tracks: Vec<LikedTrack>,
    virtual_count: Option<usize>,
    revision: u64,
    current: Arc<Mutex<u64>>,
}

#[derive(Deserialize, Serialize)]
struct CacheFile {
    account: String,
    tracks: Vec<CacheTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    virtual_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    local_tracks: Vec<LocalTrackRecord>,
}

#[derive(Deserialize, Serialize)]
struct CacheTrack {
    urn: String,
    url: String,
    title: String,
    artist: String,
    artist_url: Option<String>,
    artwork: Option<String>,
    seconds: Option<u64>,
    liked_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    aliases: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct LocalTrackRecord {
    id: String,
    #[serde(default)]
    urn: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    unavailable: bool,
    title: String,
    artist: String,
    artwork: Option<String>,
    duration: Option<String>,
}

impl LocalTrackRecord {
    #[cfg(test)]
    fn from_track(entry: &LikedTrack, unavailable: bool) -> Self {
        let track = &entry.row.track;
        Self {
            id: track.id.clone(),
            urn: track_urn(&entry.urn),
            aliases: entry.aliases.clone(),
            unavailable,
            title: track.title.chars().take(350).collect(),
            artist: track.artist.chars().take(180).collect(),
            artwork: track.artwork.as_deref().and_then(cache_artwork),
            duration: track.duration.as_deref().map(|value| value.chars().take(20).collect()),
        }
    }

    fn into_track(self) -> Result<LikedTrack, String> {
        let id = local_key(&self.id).ok_or("Invalid local SoundCloud track identifier")?;
        let urn = self.urn.as_deref().and_then(track_urn).unwrap_or_else(|| id.clone());
        let mut row = make_track(urn, id, self.title, self.artist, self.artwork.as_deref().and_then(cache_artwork), None)?;
        for alias in self.aliases {
            row.add_alias(&alias);
        }
        row.row.duration = self.duration.clone();
        row.row.track.duration = self.duration;
        Ok(row)
    }
}

fn local_key(id: &str) -> Option<String> {
    track_urn(id).or_else(|| url_key(id))
}

fn matches_local_track(entry: &LikedTrack, id: &str) -> bool {
    entry.urn == id || entry.row.track.id == id || entry.aliases.iter().any(|alias| alias == id)
}

#[derive(Deserialize, Serialize)]
struct LocalLikesFile {
    account: String,
    tracks: Vec<LocalTrackRecord>,
}

fn local_likes_path(cache: &Path) -> PathBuf {
    cache.with_extension("local.json")
}

fn load_local_likes(path: &Path, account: &str) -> Result<Option<Vec<LocalTrackRecord>>, String> {
    let file = match File::open(local_likes_path(path)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not read the local SoundCloud likes".into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_CACHE_BYTES + 1).read_to_end(&mut bytes)
        .map_err(|_| "Could not read the local SoundCloud likes")?;
    if bytes.len() as u64 > MAX_CACHE_BYTES {
        return Err("The local SoundCloud likes exceed the size limit".into());
    }
    let data: LocalLikesFile = serde_json::from_slice(&bytes)
        .map_err(|_| "Invalid local SoundCloud likes")?;
    if data.account != account {
        return Err("Invalid local SoundCloud account".into());
    }
    Ok(Some(data.tracks))
}

fn checked_account(account: &str) -> bool {
    !account.is_empty() && account.len() <= 96
        && account.bytes().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_'))
}

fn legacy_cache_path(root: &Path, account: &str) -> PathBuf {
    root.join("soundcloud-library").join(format!("sc-{account}.json"))
}

fn sql_root(path: &Path) -> io::Result<&Path> {
    path.parent().and_then(Path::parent).ok_or_else(|| crate::library_db::err("Missing SoundCloud library root"))
}

pub(crate) fn migrate_sql(root: &Path) -> io::Result<()> {
    let files = match fs::read_dir(root.join("soundcloud-library")) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut accounts = std::collections::BTreeSet::new();
    for file in files {
        let name = file?.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(name) = name.strip_prefix("sc-") else { continue };
        let account = name.strip_suffix(".local.json").or_else(|| name.strip_suffix(".json"));
        if let Some(account) = account {
            if !checked_account(account) {
                return Err(crate::library_db::err("Invalid SoundCloud account filename"));
            }
            accounts.insert(account.to_owned());
        }
    }
    for account in accounts {
        sql::migrate(root, &legacy_cache_path(root, &account), &account)?;
    }
    Ok(())
}

fn read_legacy_cache(path: &Path, account: &str) -> io::Result<Option<sql::Stored>> {
    let local = load_local_likes(path, account).map_err(crate::library_db::err)?;
    let cache = match File::open(path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(MAX_CACHE_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_CACHE_BYTES {
                return Err(crate::library_db::err("The SoundCloud library cache exceeds its size limit"));
            }
            let cache: CacheFile = serde_json::from_slice(&bytes).map_err(crate::library_db::err)?;
            if cache.account != account {
                return Err(crate::library_db::err("The SoundCloud library cache belongs to another account"));
            }
            Some(cache)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if local.is_none() && cache.is_none() {
        return Ok(None);
    }
    let (remote, embedded_local, count) = if let Some(cache) = cache {
        let tracks = cache.tracks.into_iter().map(CacheTrack::into_track)
            .collect::<Result<Vec<_>, _>>().map_err(crate::library_db::err)?;
        (Some(tracks), cache.local_tracks, cache.virtual_count)
    } else {
        (None, Vec::new(), None)
    };
    // Отдельный файл был последним источником локальных лайков, даже если его список пуст.
    let local = local.unwrap_or(embedded_local).into_iter().map(|record| {
        let unavailable = record.unavailable;
        record.into_track().map(|row| (row, unavailable))
    }).collect::<Result<Vec<_>, _>>().map_err(crate::library_db::err)?;
    Ok(Some(sql::Stored { remote, local, count }))
}

fn same_local_track(a: &LikedTrack, b: &LikedTrack) -> bool {
    matches_local_track(a, &b.urn)
        || matches_local_track(a, &b.row.track.id)
        || b.aliases.iter().any(|key| matches_local_track(a, key))
}

fn merge_local_identity(row: &mut LikedTrack, other: &LikedTrack) {
    if track_urn(&row.urn).is_none() {
        if let Some(urn) = track_urn(&other.urn) {
            row.urn = urn;
        }
    }
    row.inherit_metadata(other.clone());
}

fn deduplicate_local(rows: Vec<LikedTrack>, known: &[LikedTrack]) -> Vec<LikedTrack> {
    let mut merged: Vec<LikedTrack> = Vec::with_capacity(rows.len());
    for mut row in rows {
        if let Some(identity) = known.iter().find(|identity| same_local_track(identity, &row)) {
            merge_local_identity(&mut row, identity);
        }
        let mut position = merged.len();
        let mut index = 0;
        while index < merged.len() {
            if same_local_track(&row, &merged[index]) {
                let other = merged.remove(index);
                position = position.min(index);
                merge_local_identity(&mut row, &other);
                index = 0;
            } else {
                index += 1;
            }
        }
        merged.insert(position.min(merged.len()), row);
    }
    merged
}

fn cache_lock(current: &Mutex<u64>) -> std::sync::MutexGuard<'_, u64> {
    current
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl CacheRead {
    pub fn read(self) -> Result<CacheSnapshot, String> {
        let root = sql_root(&self.path).map_err(|error| error.to_string())?;
        let stored = sql::read(root, &self.path, &self.account).map_err(|error| error.to_string())?;
        let exists = stored.remote.is_some();
        let tracks = stored.remote.unwrap_or_default();
        let mut local_rows = Vec::new();
        let mut blocked = Vec::new();
        for (row, unavailable) in stored.local {
            if unavailable {
                blocked.push(row.clone());
            }
            local_rows.push(row);
        }
        let local_rows = deduplicate_local(local_rows, &tracks);
        let local_unavailable = local_rows.iter()
            .filter(|row| blocked.iter().any(|blocked| same_local_track(row, blocked)))
            .map(|row| row.urn.clone()).collect();
        Ok(CacheSnapshot {
            account: self.account,
            account_epoch: self.account_epoch,
            revision: self.revision,
            tracks,
            local_rows,
            local_unavailable,
            exists,
            virtual_count: stored.count,
        })
    }
}

impl CacheWrite {
    pub fn write(self) -> Result<(), String> {
        let current = cache_lock(&self.current);
        if *current == self.revision {
            let root = sql_root(&self.path).map_err(|error| error.to_string())?;
            sql::write(root, &self.path, &self.account, Some((&self.tracks, self.virtual_count)), None)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

impl CacheTrack {
    #[cfg(test)]
    fn from_track(entry: &LikedTrack) -> Option<Self> {
        let track = &entry.row.track;
        let seconds = track.duration.as_deref().and_then(|duration| {
            duration.split(':').try_fold(0_u64, |total, part| {
                total.checked_mul(60)?.checked_add(part.parse().ok()?)
            })
        });
        Some(Self {
            urn: track_urn(&entry.urn)?,
            url: url_key(&track.id)?,
            title: track.title.chars().take(350).collect(),
            artist: track.artist.chars().take(180).collect(),
            artist_url: entry.row.artist_ids.iter().flatten().find_map(|value| {
                catalog::soundcloud_entity_url(value, SoundCloudEntityKind::Artist)
            }),
            artwork: track.artwork.as_deref().and_then(cache_artwork),
            seconds,
            liked_at_ms: entry.liked_at_ms,
            aliases: entry
                .aliases
                .iter()
                .take(MAX_TRACK_ALIASES)
                .filter_map(|alias| url_key(alias))
                .collect(),
        })
    }

    fn into_track(self) -> Result<LikedTrack, String> {
        let urn = track_urn(&self.urn).ok_or("Invalid cached SoundCloud track identifier")?;
        let url = url_key(&self.url).ok_or("Invalid cached SoundCloud track URL")?;
        let mut track = make_track(
            urn,
            url,
            self.title,
            self.artist,
            self.artwork.as_deref().and_then(cache_artwork),
            self.seconds,
        )?;
        track.liked_at_ms = self.liked_at_ms;
        attach_artist(&mut track, self.artist_url.as_deref());
        for alias in self.aliases.into_iter().take(MAX_TRACK_ALIASES) {
            track.add_alias(&alias);
        }
        Ok(track)
    }
}

fn cache_artwork(value: &str) -> Option<String> {
    let mut url = Url::parse(value).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url
            .host_str()
            .is_some_and(|host| host.ends_with(".sndcdn.com"))
    {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

impl State {
    pub fn load_account(
        &mut self,
        account_id: &str,
        profile_dir: &Path,
    ) -> Result<CacheRead, String> {
        let account = account_id
            .strip_prefix("soundcloud:users:")
            .unwrap_or(account_id);
        if !checked_account(account) {
            self.disconnect();
            return Err("Invalid SoundCloud account identifier".into());
        }
        let path = legacy_cache_path(profile_dir, account);
        if !self
            .cache
            .as_ref()
            .is_some_and(|binding| binding.account == account && binding.path == path)
        {
            self.disconnect();
        }
        self.cache = Some(CacheBinding {
            account: account.into(),
            path: path.clone(),
        });
        Ok(CacheRead {
            account: account.into(),
            path,
            account_epoch: self.account_epoch,
            revision: *cache_lock(&self.cache_revision),
        })
    }

    pub fn disconnect(&mut self) {
        self.invalidate_read();
        self.account_epoch = self.account_epoch.wrapping_add(1);
        self.rows.clear();
        self.local_rows.clear();
        self.local_unavailable.clear();
        self.loaded = false;
        self.virtual_count = None;
        self.cancel_ratings();
        self.cache = None;
        self.cache_ready = false;
        self.local_ready = false;
        self.bump_remote_revision();
    }

    pub fn apply_cache(&mut self, snapshot: CacheSnapshot) -> bool {
        if self.account_epoch != snapshot.account_epoch
            || !self
                .cache
                .as_ref()
                .is_some_and(|binding| binding.account == snapshot.account)
            || *cache_lock(&self.cache_revision) != snapshot.revision
        {
            return false;
        }
        if !self.loaded {
            self.rows = snapshot.tracks;
            self.loaded = snapshot.exists;
            self.virtual_count = snapshot.virtual_count;
        }
        self.local_rows = snapshot.local_rows;
        self.local_unavailable = snapshot.local_unavailable;
        self.cache_ready = true;
        self.local_ready = true;
        true
    }

    pub fn cache_write(&self) -> Option<CacheWrite> {
        let binding = self.cache.as_ref().filter(|_| self.cache_ready && self.local_ready)?;
        if !self.loaded && self.rows.is_empty() {
            return None;
        }
        Some(CacheWrite {
            path: binding.path.clone(),
            account: binding.account.clone(),
            tracks: self.rows.clone(),
            virtual_count: self.virtual_count,
            revision: *cache_lock(&self.remote_revision),
            current: Arc::clone(&self.remote_revision),
        })
    }

    fn bump_remote_revision(&self) {
        let mut remote = cache_lock(&self.remote_revision);
        *remote = remote.wrapping_add(1);
        let mut current = cache_lock(&self.cache_revision);
        *current = current.wrapping_add(1);
    }

    pub fn entry(&self, id: &str) -> Option<&LikedTrack> {
        let key = track_urn(id).or_else(|| url_key(id))?;
        self.rows.iter().find(|entry| {
            entry.urn == key || entry.row.track.id == key || entry.aliases.contains(&key)
        })
    }

    pub fn owns_local_likes(&self, account_id: &str) -> bool {
        let account = account_id.strip_prefix("soundcloud:users:").unwrap_or(account_id);
        self.local_ready && self.cache.as_ref().is_some_and(|binding| binding.account == account)
    }

    pub fn local_count(&self) -> usize {
        self.local_rows.len()
    }

    pub fn local_available_count(&self) -> usize {
        self.local_rows.iter().filter(|row| !self.local_unavailable.contains(&row.urn)).count()
    }

    fn save_local_rows(&mut self, rows: Vec<LikedTrack>, unavailable: HashSet<String>) -> Result<(), String> {
        self.save_synced_rows(rows, unavailable, None)
    }

    fn save_synced_rows(
        &mut self,
        rows: Vec<LikedTrack>,
        unavailable: HashSet<String>,
        remote: Option<(&[LikedTrack], Option<usize>)>,
    ) -> Result<(), String> {
        let owner = self.cache.as_ref().filter(|_| self.local_ready)
            .ok_or("The local SoundCloud library is unavailable")?;
        let root = sql_root(&owner.path).map_err(|error| error.to_string())?;
        let stored: Vec<_> = rows.iter().map(|row| (row, unavailable.contains(&row.urn))).collect();
        let mut remote_revision = remote.is_some().then(|| cache_lock(&self.remote_revision));
        let mut revision = cache_lock(&self.cache_revision);
        sql::write(root, &owner.path, &owner.account, remote, Some(&stored)).map_err(|error| error.to_string())?;
        if let Some(remote_revision) = remote_revision.as_mut() {
            **remote_revision = remote_revision.wrapping_add(1);
        }
        *revision = revision.wrapping_add(1);
        self.local_rows = rows;
        self.local_unavailable = unavailable;
        Ok(())
    }

    pub fn is_local(&self, id: &str) -> bool {
        local_key(id).is_some_and(|key| {
            let known = self.entry(&key);
            self.local_rows.iter().any(|row| matches_local_track(row, &key)
                || known.is_some_and(|known| same_local_track(row, known)))
        })
    }

    pub fn change_local(&mut self, id: &str, liked: bool, known: Option<&Track>) -> Result<bool, String> {
        let id = local_key(id).ok_or("Invalid SoundCloud track identifier")?;
        let remote = self.entry(&id);
        let mut rows = self.local_rows.clone();
        let mut unavailable = self.local_unavailable.clone();
        if self.is_local(&id) == liked {
            return Ok(false);
        }
        if liked {
            if rows.len() >= MAX_LOCAL_TRACKS {
                return Err("The local SoundCloud likes list is full".into());
            }
            let fallback = id.rsplit('/').next().unwrap_or(&id).replace('-', " ");
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let mut row = make_track(
                id.clone(), id,
                known.filter(|track| !track.title.is_empty()).map_or(fallback, |track| track.title.clone()),
                known.map_or_else(String::new, |track| track.artist.clone()),
                known.and_then(|track| track.artwork.as_deref()).and_then(cache_artwork),
                (now_ms > 0).then_some(now_ms),
            )?;
            row.row.duration = known.and_then(|track| track.duration.clone());
            row.row.track.duration = row.row.duration.clone();
            if let Some(remote) = remote {
                merge_local_identity(&mut row, remote);
            }
            rows.insert(0, row);
        } else {
            rows.retain(|row| {
                let remove = matches_local_track(row, &id) || remote.is_some_and(|remote| same_local_track(row, remote));
                if remove {
                    unavailable.remove(&row.urn);
                }
                !remove
            });
        }
        self.save_local_rows(rows, unavailable)?;
        Ok(true)
    }

    pub fn merge_local_snapshot_identities(&mut self) -> Result<(), String> {
        if self.local_rows.is_empty() || !self.local_ready {
            return Ok(());
        }
        let rows = deduplicate_local(self.local_rows.clone(), &self.rows);
        if rows.len() == self.local_rows.len() && rows.iter().zip(&self.local_rows)
            .all(|(updated, old)| updated.urn == old.urn && updated.aliases == old.aliases)
        {
            return Ok(());
        }
        let unavailable = rows.iter().filter(|row| self.local_rows.iter().any(|old| {
            self.local_unavailable.contains(&old.urn) && same_local_track(row, old)
        })).map(|row| row.urn.clone()).collect();
        self.save_local_rows(rows, unavailable)
    }

    pub fn visible_rows(&self) -> std::borrow::Cow<'_, [LikedTrack]> {
        use std::borrow::Cow;
        if self.local_rows.is_empty() {
            return Cow::Borrowed(&self.rows);
        }
        let remote_ids: HashSet<_> = self.rows.iter().flat_map(|row| {
            [row.urn.as_str(), row.row.track.id.as_str()]
                .into_iter().chain(row.aliases.iter().map(String::as_str))
        }).collect();
        let mut rows = self.local_rows.iter().filter(|row| !remote_ids.contains(row.urn.as_str()))
            .cloned().collect::<Vec<_>>();
        rows.extend(self.rows.iter().cloned());
        Cow::Owned(rows)
    }

    pub fn local_sync_batch(&self, account: &str) -> Vec<String> {
        if !self.owns_local_likes(account) {
            return Vec::new();
        }
        deduplicate_local(self.local_rows.clone(), &self.rows).into_iter()
            .filter(|row| !self.local_unavailable.contains(&row.urn)
                && !self.local_rows.iter().any(|old| self.local_unavailable.contains(&old.urn) && same_local_track(row, old)))
            .take(LOCAL_SYNC_BATCH)
            .map(|row| row.urn)
            .collect()
    }

    pub fn complete_local_sync(&mut self, successful: Vec<(String, LikedTrack)>, skipped: &[String]) -> Result<(), String> {
        if successful.is_empty() && skipped.is_empty() {
            return Ok(());
        }
        let mut rows = deduplicate_local(self.local_rows.clone(), &self.rows);
        let mut unavailable = self.local_unavailable.clone();
        let confirmed = successful.into_iter().map(|(id, mut track)| {
            track.add_alias(&id);
            rows.retain(|row| !matches_local_track(row, &id) && !same_local_track(row, &track));
            track
        }).collect::<Vec<_>>();
        let mut blocked = deduplicate_local(self.local_rows.iter().filter(|row| {
            self.local_unavailable.contains(&row.urn)
        }).cloned().collect(), &self.rows);
        for id in skipped {
            if let Some(row) = rows.iter().find(|row| matches_local_track(row, id)) {
                blocked.push(row.clone());
            }
        }
        unavailable.clear();
        unavailable.extend(rows.iter().filter(|row| blocked.iter().any(|old| same_local_track(row, old)))
            .map(|row| row.urn.clone()));
        if confirmed.is_empty() {
            return self.save_local_rows(rows, unavailable);
        }
        let mut remote = self.rows.clone();
        let mut count = self.virtual_count;
        for track in confirmed {
            Self::update_confirmed(&mut remote, &mut count, track, true);
        }
        self.save_synced_rows(rows, unavailable, Some((&remote, count)))?;
        self.rows = remote;
        self.virtual_count = count;
        Ok(())
    }

    fn rating_key(&self, id: &str) -> Option<String> {
        self.entry(id)
            .map(|entry| entry.urn.clone())
            .or_else(|| track_urn(id))
            .or_else(|| url_key(id))
    }

    pub fn requested_rating(&self, id: &str) -> Option<bool> {
        let key = self.rating_key(id)?;
        self.queued_ratings
            .iter()
            .find(|(id, _)| id == &key)
            .map(|(_, liked)| *liked)
            .or_else(|| {
                self.active_rating
                    .as_ref()
                    .filter(|request| request.id == key)
                    .map(|request| request.liked)
            })
    }

    pub fn has_pending_ratings(&self) -> bool {
        self.active_rating.is_some()
    }

    pub fn queue_rating(&mut self, id: &str, liked: bool) -> Option<RatingRequest> {
        let id = self.rating_key(id)?;
        if self.active_rating.is_some() {
            self.queued_ratings.retain(|(queued, _)| queued != &id);
            self.queued_ratings.push_back((id, liked));
            return None;
        }
        Some(self.begin_rating(id, liked))
    }

    fn begin_rating(&mut self, id: String, liked: bool) -> RatingRequest {
        self.rating_seq = self.rating_seq.wrapping_add(1);
        let request = RatingRequest {
            id,
            liked,
            seq: self.rating_seq,
        };
        self.interrupted_read |= self.reading;
        self.invalidate_read();
        self.active_rating = Some(request.clone());
        request
    }

    pub fn finish_rating(
        &mut self,
        request: &RatingRequest,
        confirmed: Option<LikedTrack>,
    ) -> RatingFinish {
        if !self
            .active_rating
            .as_ref()
            .is_some_and(|active| active.seq == request.seq)
        {
            return RatingFinish {
                accepted: false,
                next: None,
                refresh: false,
            };
        }
        self.active_rating = None;
        if let Some(mut track) = confirmed {
            track.add_alias(&request.id);
            let mut last_alias = None;
            self.queued_ratings.retain(|(key, desired)| {
                if key == &request.id
                    || key == &track.urn
                    || key == &track.row.track.id
                    || track.aliases.contains(key)
                {
                    last_alias = Some(*desired);
                    false
                } else {
                    true
                }
            });
            if let Some(desired) = last_alias.filter(|desired| *desired != request.liked) {
                self.queued_ratings.push_front((track.urn.clone(), desired));
            }
            self.confirmed(track, request.liked);
        }
        let next = self
            .queued_ratings
            .pop_front()
            .map(|(id, liked)| self.begin_rating(id, liked));
        let refresh =
            next.is_none() && (std::mem::take(&mut self.interrupted_read) || !self.loaded);
        RatingFinish {
            accepted: true,
            next,
            refresh,
        }
    }

    pub fn cancel_ratings(&mut self) {
        self.active_rating = None;
        self.queued_ratings.clear();
        self.interrupted_read = false;
    }

    pub fn invalidate_read(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.reading = false;
    }

    pub fn likes_fingerprint(&self) -> Option<LikesFingerprint> {
        let count = self.virtual_count?;
        if !self.loaded || self.rows.is_empty() {
            return None;
        }
        let head = self.rows.iter().take(LIKED_HEAD_SIZE).map(|row| row.urn.clone()).collect();
        Some(LikesFingerprint { count, head })
    }

    pub fn confirmed(&mut self, track: LikedTrack, liked: bool) {
        Self::update_confirmed(&mut self.rows, &mut self.virtual_count, track, liked);
        self.bump_remote_revision();
    }

    fn update_confirmed(rows: &mut Vec<LikedTrack>, count: &mut Option<usize>, mut track: LikedTrack, liked: bool) {
        let existing = rows.iter().position(|entry| entry.urn == track.urn);
        if let Some(index) = existing {
            let old = rows.remove(index);
            if liked {
                track.inherit_metadata(old);
            }
        }
        if liked {
            if track.liked_at_ms.is_none() {
                track.liked_at_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|elapsed| elapsed.as_millis().try_into().ok());
            }
            rows.insert(0, track);
        }
        if let Some(count) = count.as_mut() {
            match (existing.is_some(), liked) {
                (false, true) => *count = count.saturating_add(1),
                (true, false) => *count = count.saturating_sub(1),
                _ => {}
            }
        }
    }

    pub fn apply_snapshot(&mut self, mut snapshot: Snapshot) {
        self.cache_ready |= snapshot.complete;
        let mut received: HashMap<_, _> = snapshot
            .tracks
            .iter_mut()
            .map(|track| (track.urn.clone(), track))
            .collect();
        let mut missing = Vec::new();
        for old in self.rows.drain(..) {
            if let Some(new) = received.get_mut(&old.urn) {
                new.inherit_metadata(old);
            } else if !snapshot.complete {
                missing.push(old);
            }
        }
        if !snapshot.complete {
            snapshot.tracks.extend(missing);
        }
        self.rows = snapshot.tracks;
        self.loaded = true;
        self.virtual_count = snapshot.complete.then(|| snapshot.virtual_count.unwrap_or(self.rows.len()));
        self.bump_remote_revision();
    }
}

#[derive(Deserialize)]
struct User {
    username: Option<String>,
    permalink_url: Option<String>,
}

#[derive(Deserialize)]
struct RemoteTrack {
    urn: Option<String>,
    id: Option<TrackId>,
    title: String,
    permalink_url: String,
    artwork_url: Option<String>,
    duration: Option<u64>,
    user: Option<User>,
}

#[derive(Deserialize)]
struct LikesPage {
    collection: Vec<serde_json::Value>,
    next_href: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TrackId {
    Numeric(u64),
    Text(String),
}

impl TrackId {
    fn urn(&self) -> Option<String> {
        let value = match self {
            TrackId::Numeric(id) => id.to_string(),
            TrackId::Text(id) => id.clone(),
        };
        track_urn(&value).or_else(|| track_urn(&format!("sc:{value}")))
    }
}

impl RemoteTrack {
    fn canonical_urn(&self) -> Result<String, String> {
        self.urn
            .as_deref()
            .and_then(track_urn)
            .or_else(|| self.id.as_ref().and_then(TrackId::urn))
            .ok_or_else(|| "Invalid SoundCloud track identifier".into())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyTrack {
    url: String,
    title: String,
    artist: Option<String>,
    duration: Option<u64>,
    thumb_url: Option<String>,
    sc_id: TrackId,
    liked_at: Option<u64>,
    uploader_url: Option<String>,
}

pub fn track_urn(id: &str) -> Option<String> {
    let tail = id
        .strip_prefix("soundcloud:tracks:")
        .or_else(|| id.strip_prefix("sc:"))
        .or_else(|| id.strip_prefix("soundcloud:"))?;
    if tail.is_empty()
        || !tail
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_'))
    {
        return None;
    }
    Some(format!("soundcloud:tracks:{tail}"))
}

pub fn url_key(id: &str) -> Option<String> {
    let id = id.trim();
    if id.len() > 2_048
        || !id
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        return None;
    }
    let mut url = Url::parse(&soundcloud_track_url(id)?).ok()?;
    if matches!(
        url.host_str(),
        Some("www.soundcloud.com" | "m.soundcloud.com")
    ) {
        url.set_host(Some("soundcloud.com")).ok()?;
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Some(url.into())
}

pub fn is_track_id(id: &str) -> bool {
    track_urn(id).is_some() || url_key(id).is_some()
}

fn entity(remote: RemoteTrack) -> Result<LikedTrack, String> {
    let id = url_key(&remote.permalink_url).ok_or("Invalid SoundCloud track URL")?;
    let urn = remote.canonical_urn()?;
    let artist = remote
        .user
        .as_ref()
        .and_then(|user| user.username.clone())
        .unwrap_or_default();
    let mut track = make_track(
        urn,
        id,
        remote.title,
        artist,
        remote.artwork_url,
        remote.duration.map(|ms| ms / 1_000),
    )?;
    attach_artist(
        &mut track,
        remote
            .user
            .as_ref()
            .and_then(|user| user.permalink_url.as_deref()),
    );
    Ok(track)
}

// Снимок из Electron нужен для чтения до входа. Никогда не записываем его в кеш аккаунта.
// Импорт не подтверждает вход и никогда не заменяет синхронизированную коллекцию аккаунта.
pub(crate) fn electron_snapshot(root: &Path) -> io::Result<Vec<LikedTrack>> {
    sql::read(root, &root.join("electron-sc-import.json"), "electron-import")
        .map(|saved| saved.remote.unwrap_or_default())
}

pub(crate) fn save_electron_snapshot(root: &Path, rows: &[LikedTrack]) -> io::Result<()> {
    sql::write(root, &root.join("electron-sc-import.json"), "electron-import", Some((rows, Some(rows.len()))), None)
}

pub fn from_electron(entries: Vec<catalog::ElectronSyncSoundCloudLike>) -> Vec<LikedTrack> {
    let mut keys = HashSet::new();
    let mut rows = Vec::new();
    for entry in entries {
        if entry.source != "soundcloud" || entry.title.trim().is_empty() {
            continue;
        }
        let url = entry.url.as_deref().and_then(url_key);
        let urn = entry.urn.as_deref().and_then(track_urn);
        let Some(id) = url.as_ref().or(urn.as_ref()).cloned() else { continue };
        if [url.as_ref(), urn.as_ref()].into_iter().flatten().any(|key| keys.contains(key)) {
            continue;
        }
        let artwork = entry.artwork.as_deref().and_then(cache_artwork);
        let Ok(mut track) = make_track(urn.unwrap_or_else(|| id.clone()), id, entry.title, entry.artist, artwork, None) else {
            continue;
        };
        track.liked_at_ms = entry.liked_at_ms.filter(|at| *at > 0);
        track.row.duration = entry.duration.clone();
        track.row.track.duration = entry.duration;
        keys.insert(track.urn.clone());
        keys.insert(track.row.track.id.clone());
        rows.push(track);
        if rows.len() == MAX_CACHED_TRACKS { break; }
    }
    rows
}

fn legacy_entity(row: LegacyTrack) -> Result<LikedTrack, String> {
    let id = url_key(&row.url).ok_or("Invalid SoundCloud track URL")?;
    let urn = row
        .sc_id
        .urn()
        .ok_or("Invalid SoundCloud track identifier")?;
    let mut track = make_track(
        urn,
        id,
        row.title,
        row.artist.unwrap_or_default(),
        row.thumb_url,
        row.duration,
    )?;
    track.liked_at_ms = row.liked_at.filter(|at| *at > 0);
    attach_artist(&mut track, row.uploader_url.as_deref());
    Ok(track)
}

fn attach_artist(track: &mut LikedTrack, url: Option<&str>) {
    if let Some(url) =
        url.and_then(|url| catalog::soundcloud_entity_url(url, SoundCloudEntityKind::Artist))
    {
        track.row.artist_ids = vec![Some(url)];
    }
}

fn make_track(
    urn: String,
    id: String,
    title: String,
    artist: String,
    artwork: Option<String>,
    seconds: Option<u64>,
) -> Result<LikedTrack, String> {
    if title.trim().is_empty() {
        return Err("Invalid SoundCloud track title".into());
    }
    let duration = seconds.map(|secs| format!("{}:{:02}", secs / 60, secs % 60));
    let mut track = Track::from_saved_catalog(id, title, artist.clone());
    track.artwork = artwork;
    track.duration = duration.clone();
    Ok(LikedTrack {
        urn,
        liked_at_ms: None,
        aliases: Vec::new(),
        row: EntityTrack::new(crate::catalog::EntityTrackData {
            track,
            artists: vec![Some(artist)],
            artist_ids: Vec::new(),
            album: None,
            album_id: None,
            playlist_id: None,
            audio_playlist_id: None,
            duration,
            views: None,
            is_popular: false,
            like_status: None,
            is_available: None,
        }),
    })
}

pub(crate) fn agent() -> ureq::Agent {
    crate::direct_network::agent(
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false),
    )
}

pub(crate) fn authorization(token: &str) -> Result<String, String> {
    let token = token.trim();
    if token.is_empty() || token.chars().any(|ch| !ch.is_ascii_graphic()) {
        return Err("Connect a SoundCloud account".into());
    }
    Ok(format!("OAuth {token}"))
}

pub(crate) fn checked_api_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "Invalid SoundCloud API link")?;
    if url.scheme() != "https"
        || url.host_str() != Some("api.soundcloud.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Invalid SoundCloud API link".into());
    }
    Ok(url)
}

fn check_status(status: u16) -> Result<(), String> {
    match status {
        200..=299 => Ok(()),
        401 => Err(crate::sc_auth::UNAUTHORIZED.into()),
        403 => Err("SoundCloud declined access. Check the connected account.".into()),
        429 => Err("SoundCloud rate limit reached. Try again later.".into()),
        code => Err(format!("SoundCloud returned HTTP {code}")),
    }
}

pub(crate) fn get(
    agent: &ureq::Agent,
    url: &Url,
    auth: &str,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    agent
        .get(url.as_str())
        .header("Accept", "application/json")
        .header("Authorization", auth)
        .call()
        .map_err(|_| "Could not reach SoundCloud".into())
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(
    mut res: ureq::http::Response<ureq::Body>,
) -> Result<T, String> {
    check_status(res.status().as_u16())?;
    let bytes = res
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_vec()
        .map_err(|_| "Could not read the SoundCloud response")?;
    serde_json::from_slice(&bytes).map_err(|_| "Invalid SoundCloud response".into())
}

#[derive(Default)]
struct SnapshotBuilder {
    seen: HashSet<String>,
    tracks: Vec<LikedTrack>,
    invalid: bool,
}

impl SnapshotBuilder {
    fn push(&mut self, result: Result<LikedTrack, String>) {
        match result {
            Ok(track) if self.seen.insert(track.urn.clone()) => self.tracks.push(track),
            Ok(_) => {}
            Err(_) => self.invalid = true,
        }
    }

    fn finish(self, complete: bool) -> Result<Snapshot, String> {
        let complete = complete && !self.invalid;
        if !complete && self.tracks.is_empty() {
            return Err("SoundCloud returned no valid likes".into());
        }
        Ok(Snapshot { tracks: self.tracks, complete, virtual_count: None })
    }
}

#[cfg(test)]
fn collect_snapshot(
    results: impl IntoIterator<Item = Result<LikedTrack, String>>,
    complete: bool,
) -> Result<Snapshot, String> {
    let mut snapshot = SnapshotBuilder::default();
    for row in results {
        snapshot.push(row);
    }
    snapshot.finish(complete)
}

fn fetch_public(token: &str) -> Result<Snapshot, String> {
    let agent = agent();
    let auth = authorization(token)?;
    let mut url = checked_api_url(&format!(
        "{API_ORIGIN}/me/likes/tracks?linked_partitioning=true&limit=200"
    ))?;
    let mut links = HashSet::new();
    let mut entries = SnapshotBuilder::default();
    while links.len() < 100 && links.insert(url.clone()) {
        let response = get(&agent, &url, &auth)?;
        let page: LikesPage = read_json(response)?;
        for remote in page.collection {
            entries.push(
                serde_json::from_value(remote)
                    .map_err(|_| "Invalid SoundCloud track".to_owned())
                    .and_then(entity),
            );
        }
        let Some(next) = page.next_href.filter(|next| !next.is_empty()) else {
            return entries.finish(true);
        };
        url = checked_api_url(&next)?;
    }
    Err("SoundCloud likes pagination did not complete".into())
}

pub fn fetch(token: &str, cached: Option<LikesFingerprint>) -> Result<Option<Snapshot>, String> {
    crate::sc_auth::with_session(token, |token| {
        refresh_likes(cached.as_ref(), catalog::sc_liked_meta(token, CatalogCall::new()), || {
            fetch_with_fallback(
                |emit| catalog::sc_liked_tracks(token, CatalogCall::new(), emit),
                || fetch_public(token),
            )
        })
    })
}

fn refresh_likes(
    cached: Option<&LikesFingerprint>,
    remote: Result<(usize, Vec<String>), String>,
    full_fetch: impl FnOnce() -> Result<Snapshot, String>,
) -> Result<Option<Snapshot>, String> {
    let (count, expect_tracks) = match remote {
        Ok((count, head)) => {
            if cached.is_some_and(|cached| cached.matches(count, &head)) {
                return Ok(None);
            }
            (Some(count), count > 0 || !head.is_empty())
        }
        Err(error) if error == LEGACY_ACCESS_DENIED => (None, false),
        Err(error) => return Err(error),
    };
    let mut snapshot = full_fetch()?;
    // Пустая страница вопреки сводке не должна очищать сохраненную библиотеку.
    if expect_tracks && snapshot.tracks.is_empty() {
        return Err("SoundCloud returned no valid likes".into());
    }
    snapshot.virtual_count = count.filter(|&count| count > 0);
    Ok(Some(snapshot))
}

fn fetch_with_fallback(
    read: impl FnOnce(&mut dyn FnMut(serde_json::Value)) -> Result<bool, String>,
    public: impl FnOnce() -> Result<Snapshot, String>,
) -> Result<Snapshot, String> {
    // Собираем только готовые записи. При ошибке не публикуем недочитанный список.
    let mut snapshot = SnapshotBuilder::default();
    let result = read(&mut |value| {
        snapshot.push(serde_json::from_value(value)
            .map_err(|_| "Invalid SoundCloud track".to_owned())
            .and_then(legacy_entity));
    });
    match result {
        Ok(complete) => snapshot.finish(complete),
        Err(error) if error == LEGACY_ACCESS_DENIED => {
            drop(snapshot);
            public()
        }
        Err(error) => Err(error),
    }
}

fn resolve_track(agent: &ureq::Agent, auth: &str, id: &str) -> Result<RemoteTrack, String> {
    if let Some(urn) = track_urn(id) {
        read_json(get(
            agent,
            &checked_api_url(&format!("{API_ORIGIN}/tracks/{urn}"))?,
            auth,
        )?)
    } else {
        let track_url = url_key(id).ok_or("Invalid SoundCloud track URL")?;
        let mut resolve = checked_api_url(&format!("{API_ORIGIN}/resolve"))?;
        resolve.query_pairs_mut().append_pair("url", &track_url);
        let response = get(agent, &resolve, auth)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("Location")
                .and_then(|value| value.to_str().ok())
                .ok_or("Invalid SoundCloud track redirect")?;
            let target = resolve
                .join(location)
                .map_err(|_| "Invalid SoundCloud track redirect")?;
            read_json(get(agent, &checked_api_url(target.as_str())?, auth)?)
        } else {
            read_json(response)
        }
    }
}

pub(crate) fn resolve_track_urn(token: &str, id: &str) -> Result<String, String> {
    crate::sc_auth::with_session(token, |token| resolve_track_urn_raw(token, id))
}

fn resolve_track_urn_raw(token: &str, id: &str) -> Result<String, String> {
    if let Some(urn) = track_urn(id) {
        return Ok(urn);
    }
    let remote = resolve_track(&agent(), &authorization(token)?, id)?;
    remote.canonical_urn()
}

pub(crate) fn checked_stream_url(raw: &str) -> Result<String, String> {
    if crate::audio::is_loopback_proxy_url(raw) && (raw.ends_with(".sc.m3u8") || raw.ends_with(".sc.audio")) {
        let path = raw.split("/s/").nth(1).unwrap_or_default();
        if path.split('/').count() == 2 && !path.contains(['?', '#']) {
            return Ok(raw.into());
        }
    }
    if !crate::progressive::soundcloud_url(raw) {
        return Err("Invalid SoundCloud stream location".into());
    }
    Ok(raw.into())
}

pub(crate) fn is_preview(value: &str) -> bool {
    value.split(|c: char| !c.is_ascii_alphabetic()).any(|part| {
        part.eq_ignore_ascii_case("preview") || part.eq_ignore_ascii_case("snip") || part.eq_ignore_ascii_case("snipped")
    })
}

pub(crate) fn soundcloud_cdn(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty() && url.password().is_none()
        && url.port().is_none() && url.fragment().is_none() && url.as_str().len() <= 16_384
        && url.host_str().is_some_and(|host| !is_preview(host)
            && (host.ends_with(".sndcdn.com") || host.ends_with(".soundcloud.cloud")))
        && !is_preview(&percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy())
        && !url.query_pairs().any(|(key, _)| {
            matches!(key.to_ascii_lowercase().as_str(), "oauth_token" | "access_token" | "track_authorization")
        })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ApiV2LikeOutcome {
    Ok,
    Unauthorized,
    DataDomeChallenge,
    Forbidden,
    RateLimited,
    Error(String),
}

fn is_datadome_challenge(status: u16, headers: &ureq::http::HeaderMap, body: &str) -> bool {
    if status != 403 {
        return false;
    }
    if headers.contains_key("x-datadome") || headers.contains_key("x-dd-b") {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("datadome") || lower.contains("captcha-delivery")
}

fn extract_set_cookie_datadome(headers: &ureq::http::HeaderMap) -> Option<String> {
    for raw in headers.get_all("set-cookie").iter() {
        let Ok(text) = raw.to_str() else { continue };
        let Some((pair, _)) = text.split_once(';').or(Some((text, ""))) else {
            continue;
        };
        let Some(val) = pair.trim().strip_prefix("datadome=") else {
            continue;
        };
        let val = val.trim();
        if !val.is_empty() && val.len() <= 2048 && !val.chars().any(|c| c.is_control() || c == ';') {
            return Some(val.to_owned());
        }
    }
    None
}

pub(crate) fn try_api_v2_like(
    uid: &str,
    track_id: u64,
    client_id: &str,
    token: &str,
    liked: bool,
    datadome: Option<&str>,
    user_agent: Option<&str>,
) -> ApiV2LikeOutcome {
    let Ok(auth) = authorization(token) else {
        return ApiV2LikeOutcome::Unauthorized;
    };
    let mut url = match Url::parse(&format!(
        "https://api-v2.soundcloud.com/users/{uid}/track_likes/{track_id}"
    )) {
        Ok(u) => u,
        Err(_) => return ApiV2LikeOutcome::Error("Invalid SoundCloud like URL".into()),
    };
    url.query_pairs_mut().append_pair("client_id", client_id);
    let ua = user_agent.unwrap_or("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36");
    let cookie_val = match datadome.filter(|s| !s.is_empty()) {
        Some(dd) => format!("oauth_token={token}; datadome={dd}"),
        None => format!("oauth_token={token}"),
    };
    let Ok(mut cookie_hdr) = ureq::http::HeaderValue::from_str(&cookie_val) else {
        return ApiV2LikeOutcome::Error("Invalid SoundCloud session".into());
    };
    cookie_hdr.set_sensitive(true);
    let Ok(mut auth_hdr) = ureq::http::HeaderValue::from_str(&auth) else {
        return ApiV2LikeOutcome::Unauthorized;
    };
    auth_hdr.set_sensitive(true);
    let agent = agent();
    let result = if liked {
        agent
            .put(url.as_str())
            .header("Authorization", auth_hdr)
            .header("Cookie", cookie_hdr)
            .header("Origin", "https://soundcloud.com")
            .header("Referer", "https://soundcloud.com/")
            .header("Accept", "application/json, text/javascript, */*; q=0.01")
            .header("User-Agent", ua)
            .send_empty()
    } else {
        agent
            .delete(url.as_str())
            .header("Authorization", auth_hdr)
            .header("Cookie", cookie_hdr)
            .header("Origin", "https://soundcloud.com")
            .header("Referer", "https://soundcloud.com/")
            .header("Accept", "application/json, text/javascript, */*; q=0.01")
            .header("User-Agent", ua)
            .call()
    };
    let mut response = match result {
        Ok(resp) => resp,
        Err(_) => return ApiV2LikeOutcome::Error("Could not update the SoundCloud like".into()),
    };
    let status = response.status().as_u16();
    if let Some(fresh_dd) = extract_set_cookie_datadome(response.headers()) {
        crate::cdp_login::save_sc_datadome(&fresh_dd, ua);
    }
    if (200..=299).contains(&status) || (!liked && status == 404) {
        return ApiV2LikeOutcome::Ok;
    }
    if status == 401 {
        return ApiV2LikeOutcome::Unauthorized;
    }
    if status == 429 {
        return ApiV2LikeOutcome::RateLimited;
    }
    if status == 403 {
        let body = response
            .body_mut()
            .with_config()
            .limit(64 * 1024)
            .read_to_string()
            .unwrap_or_default();
        if is_datadome_challenge(status, response.headers(), &body) {
            return ApiV2LikeOutcome::DataDomeChallenge;
        }
        return ApiV2LikeOutcome::Forbidden;
    }
    ApiV2LikeOutcome::Error(format!("SoundCloud returned HTTP {status}"))
}

pub fn rate(token: &str, id: &str, liked: bool) -> Result<LikedTrack, String> {
    rate_with_browser(token, id, liked, None, None, false)
}

pub fn rate_interactive(
    token: &str,
    id: &str,
    liked: bool,
    browser_path: Option<PathBuf>,
    bounds: Option<[i32; 4]>,
) -> Result<LikedTrack, String> {
    rate_with_browser(token, id, liked, browser_path, bounds, true)
}

fn rate_with_browser(
    token: &str,
    id: &str,
    liked: bool,
    browser_path: Option<PathBuf>,
    bounds: Option<[i32; 4]>,
    allow_browser: bool,
) -> Result<LikedTrack, String> {
    crate::sc_auth::with_session(token, |token| {
        rate_raw(token, id, liked, browser_path.as_deref(), bounds, allow_browser)
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum LocalSyncError {
    TrackUnavailable,
    Stop,
}

fn local_sync_error(error: &str) -> LocalSyncError {
    match error {
        "SoundCloud returned HTTP 404" | "SoundCloud returned HTTP 410" => LocalSyncError::TrackUnavailable,
        _ => LocalSyncError::Stop,
    }
}

pub fn local_sync_matches(entry: &LikedTrack, id: &str) -> bool {
    local_key(id).is_some_and(|key| matches_local_track(entry, &key))
}

pub fn rate_local_like(token: &str, id: &str) -> Result<LikedTrack, LocalSyncError> {
    rate(token, id, true).map_err(|error| local_sync_error(&error))
}

fn rate_raw(
    token: &str,
    id: &str,
    liked: bool,
    browser_path: Option<&Path>,
    bounds: Option<[i32; 4]>,
    allow_browser: bool,
) -> Result<LikedTrack, String> {
    if crate::sc_auth::is_oauth() {
        let agent = agent();
        let auth = authorization(token)?;
        let track = entity(resolve_track(&agent, &auth, id)?)?;
        let route = format!("{API_ORIGIN}/likes/tracks/{}", track.urn);
        let response = if liked {
            agent
                .post(&route)
                .header("Authorization", &auth)
                .send_empty()
        } else {
            agent.delete(&route).header("Authorization", &auth).call()
        }
        .map_err(|_| "Could not update the SoundCloud like")?;
        check_status(response.status().as_u16())?;
        return Ok(track);
    }

    let (uid, track_id, raw_track) = crate::catalog::sc_resolve_track_v2(token, id)?;
    let remote: RemoteTrack =
        serde_json::from_value(raw_track).map_err(|_| "Invalid SoundCloud track response")?;
    let track_url = remote.permalink_url.clone();
    let track = entity(remote)?;
    let mut client_id = crate::catalog::sc_client_id()?;
    let cached = crate::cdp_login::load_sc_datadome();
    let mut outcome = try_api_v2_like(
        &uid,
        track_id,
        &client_id,
        token,
        liked,
        cached.as_ref().map(|(dd, _)| dd.as_str()),
        cached.as_ref().map(|(_, ua)| ua.as_str()),
    );
    if outcome == ApiV2LikeOutcome::Forbidden {
        crate::diag_log::warn("sc_likes", "api-v2 like returned 403 (non-datadome), refreshing client_id");
        if let Ok(fresh_id) = crate::catalog::sc_refresh_client_id() {
            if fresh_id != client_id {
                client_id = fresh_id;
                outcome = try_api_v2_like(
                    &uid,
                    track_id,
                    &client_id,
                    token,
                    liked,
                    cached.as_ref().map(|(dd, _)| dd.as_str()),
                    cached.as_ref().map(|(_, ua)| ua.as_str()),
                );
            }
        }
    }
    match outcome {
        ApiV2LikeOutcome::Ok => {
            crate::diag_log::info("sc_likes", &format!("api-v2 like ok track_id={track_id} liked={liked}"));
            Ok(track)
        }
        ApiV2LikeOutcome::Unauthorized => {
            crate::diag_log::warn("sc_likes", "api-v2 like unauthorized (401)");
            Err(crate::sc_auth::UNAUTHORIZED.into())
        }
        ApiV2LikeOutcome::RateLimited => {
            crate::diag_log::warn("sc_likes", "api-v2 like rate limited (429)");
            Err("SoundCloud rate limit reached. Try again later.".into())
        }
        ApiV2LikeOutcome::DataDomeChallenge | ApiV2LikeOutcome::Forbidden if allow_browser => {
            crate::diag_log::warn(
                "sc_likes",
                &format!("api-v2 like blocked ({outcome:?}), opening browser verification track_id={track_id} liked={liked}"),
            );
            crate::cdp_login::soundcloud_verify_like(
                token,
                &uid,
                track_id,
                &track_url,
                liked,
                &client_id,
                browser_path,
                bounds,
            )?;
            Ok(track)
        }
        ApiV2LikeOutcome::DataDomeChallenge | ApiV2LikeOutcome::Forbidden => {
            crate::diag_log::warn("sc_likes", &format!("api-v2 like blocked ({outcome:?}), browser disabled"));
            Err("SoundCloud declined access. Check the connected account.".into())
        }
        ApiV2LikeOutcome::Error(err) => {
            crate::diag_log::warn("sc_likes", &format!("api-v2 like error: {err}"));
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn electron_snapshot_retains_the_original_track_without_account_writes() {
        let row = catalog::ElectronSyncSoundCloudLike {
            source: "soundcloud".into(), title: "Test".into(),
            urn: Some("sc:123".into()), url: Some("https://soundcloud.com/demo/demo".into()),
            duration: Some("3:01".into()), liked_at_ms: Some(321),
            artwork: Some("https://example.org/invalid.jpg".into()),
            ..Default::default()
        };
        let mut other = row.clone();
        other.source = "youtube".into();
        other.urn = Some("sc:456".into());
        other.url = None;
        let rows = from_electron(vec![row.clone(), row, other]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].urn, "soundcloud:tracks:123");
        assert_eq!(rows[0].liked_at_ms, Some(321));
        assert_eq!(rows[0].row.duration.as_deref(), Some("3:01"));
        assert!(rows[0].row.track.artwork.is_none());
    }

    #[test]
    fn stream_requires_authorized_https_media_without_account_credentials() {
        for url in [
            "http://media.sndcdn.com/x",
            "https://media.sndcdn.com.example.com/x",
            "https://user@media.sndcdn.com/x",
            "https://media.sndcdn.com:8080/x",
            "https://media.sndcdn.com/x?access_token=invalid",
            "https://media.soundcloud.cloud.example.com/x",
        ] {
            assert!(checked_stream_url(url).is_err());
        }
        let url = "https://media.sndcdn.com/fixture.m3u8";
        assert_eq!(checked_stream_url(url).unwrap(), url);
        assert!(checked_stream_url("https://media.soundcloud.cloud/fixture.m3u8").is_ok());
        assert!(checked_stream_url("http://127.0.0.1:8000/s/fixture/id.sc.m3u8").is_ok());
        assert!(checked_stream_url("http://127.0.0.1:8000/s/fixture/id.sc.audio").is_ok());
        assert!(checked_stream_url("http://127.0.0.1:8000/s/fixture/id").is_err());
        assert!(checked_stream_url("http://example.test:8000/s/fixture/id.sc.m3u8").is_err());
    }

    #[test]
    fn normalizes_track_aliases_and_checks_api_destination() {
        assert_eq!(
            url_key("https://m.soundcloud.com/artist/song/?utm_source=test").as_deref(),
            Some("https://soundcloud.com/artist/song")
        );
        assert_eq!(
            track_urn("sc:123").as_deref(),
            Some("soundcloud:tracks:123")
        );
        assert!(!is_track_id("youtube_track"));
        assert!(checked_api_url("https://api.soundcloud.com.example/me").is_err());
        assert!(checked_api_url("https://api.soundcloud.com/me").is_ok());
    }

    #[test]
    fn keeps_confirmed_likes_on_failed_response() {
        let remote = serde_json::from_value(serde_json::json!({
            "urn": "soundcloud:tracks:123", "title": "Test",
            "permalink_url": "https://soundcloud.com/artist/song", "duration": 62_000
        }))
        .unwrap();
        let track = entity(remote).unwrap();
        let mut state = State::default();
        state.confirmed(track.clone(), true);
        assert_eq!(state.rows[0].row.track.duration.as_deref(), Some("1:02"));
        let timeout = fetch_with_fallback(|_| Err("timeout".into()), || {
            panic!("Сбой сети не переключает чтение на запасной API")
        });
        let unauthorized = fetch_with_fallback(|_| Err(crate::sc_auth::UNAUTHORIZED.into()), || {
            panic!("401 обрабатывает текущая сессия")
        });
        for result in [timeout, unauthorized] {
            match result {
                Ok(snapshot) => state.apply_snapshot(snapshot),
                Err(_) => assert_eq!(state.rows.len(), 1),
            }
        }
        assert_eq!(state.rows.len(), 1);
        state.confirmed(track, false);
        assert!(state.rows.is_empty());
    }

    #[test]
    fn preserves_older_rows_when_legacy_page_contains_an_invalid_record() {
        let previous = entity(
            serde_json::from_value(serde_json::json!({
                "id": 123, "title": "Existing", "permalink_url": "https://soundcloud.com/artist/old"
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = State::default();
        state.confirmed(previous, true);

        let snapshot = fetch_with_fallback(|emit| {
            emit(serde_json::json!({
                "scId": "456", "title": "New", "url": "https://soundcloud.com/artist/new", "duration": 62
            }));
            emit(serde_json::json!({"scId": 123}));
            Ok(true)
        }, || panic!("Успешное чтение использует данные за один запрос")).unwrap();
        assert!(!snapshot.complete);
        state.apply_snapshot(snapshot);

        let mut index = crate::liked_index::LikedIndex::new();
        index.hydrate_soundcloud(&state.rows);
        assert!(index.is_liked("https://www.soundcloud.com/artist/new"));
        assert!(index.is_liked("soundcloud:tracks:123"));
        assert_eq!(index.len(), 2);

        let invalid =
            fetch_with_fallback(|emit| {
                emit(serde_json::json!({"scId": 123}));
                Ok(true)
            }, || {
                panic!("Ошибки строк не меняют источник списка")
            });
        assert!(invalid.is_err());
        assert_eq!(state.rows.len(), 2);
    }

    fn fixture(id: u64) -> LikedTrack {
        entity(serde_json::from_value(serde_json::json!({
            "id": id, "title": "Test", "permalink_url": format!("https://soundcloud.com/artist/song-{id}"),
            "artwork_url": "https://i1.sndcdn.com/art.jpg?private=value", "duration": 62_000
        })).unwrap()).unwrap()
    }

    #[test]
    fn likes_reject_an_empty_result_that_contradicts_the_summary() {
        for summary in [(2, vec![]), (0, vec!["7".into()])] {
            assert!(refresh_likes(None, Ok(summary), || collect_snapshot([], true)).is_err());
        }
        let empty = refresh_likes(None, Ok((0, vec![])), || collect_snapshot([], true))
            .unwrap().unwrap();
        assert!(empty.complete && empty.tracks.is_empty());
    }

    #[test]
    fn sync_uses_restored_remote_count_and_head_without_local_likes() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let initial = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(initial));
        let snapshot = refresh_likes(None, Ok((12, vec!["2".into(), "1".into()])), || {
            collect_snapshot([Ok(fixture(2)), Ok(fixture(1))], true)
        }).unwrap().unwrap();
        state.apply_snapshot(snapshot);
        state.save_local_rows(vec![fixture(3)], HashSet::new()).unwrap();
        state.cache_write().unwrap().write().unwrap();

        let mut restarted = State::default();
        assert!(restarted.likes_fingerprint().is_none());
        let recovered = restarted.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(restarted.apply_cache(recovered));
        assert_eq!(restarted.local_count(), 1);
        let cached = restarted.likes_fingerprint().unwrap();
        assert!(refresh_likes(Some(&cached), Ok((12, vec!["2".into(), "1".into()])), || {
            panic!("Совпадающий снимок не требует полной загрузки")
        }).unwrap().is_none());
        assert!(refresh_likes(Some(&cached), Ok((12, vec!["1".into(), "2".into()])), || {
            collect_snapshot([Ok(fixture(1)), Ok(fixture(2))], true)
        }).unwrap().is_some());
        assert!(refresh_likes(Some(&cached), Ok((13, vec!["2".into(), "1".into()])), || {
            collect_snapshot([Ok(fixture(2)), Ok(fixture(1))], true)
        }).unwrap().is_some());
    }

    #[test]
    fn sync_keeps_partial_snapshots_and_failed_summaries_out_of_fast_path() {
        let mut state = State::default();
        state.apply_snapshot(collect_snapshot([Ok(fixture(1))], true).unwrap());
        let cached = state.likes_fingerprint().unwrap();
        let failure = refresh_likes(Some(&cached), Err("summary failed".into()), || {
            panic!("Ошибка сверки не должна перезаписывать зеркало")
        });
        assert!(failure.is_err());

        let partial = refresh_likes(Some(&cached), Ok((2, vec!["2".into()])), || {
            collect_snapshot([Ok(fixture(2))], false)
        }).unwrap().unwrap();
        state.apply_snapshot(partial);
        assert_eq!(state.rows.len(), 2);
        assert!(state.likes_fingerprint().is_none());

        let fallback = refresh_likes(None, Err(LEGACY_ACCESS_DENIED.into()), || {
            collect_snapshot([Ok(fixture(2))], true)
        }).unwrap().unwrap();
        assert!(fallback.complete);
    }

    #[test]
    fn confirmed_ratings_adjust_only_the_remote_count() {
        let mut state = State::default();
        let mut snapshot = collect_snapshot([Ok(fixture(1))], true).unwrap();
        snapshot.virtual_count = Some(12);
        state.apply_snapshot(snapshot);
        state.confirmed(fixture(1), true);
        state.confirmed(fixture(2), false);
        assert_eq!(state.likes_fingerprint().unwrap().count, 12);
        state.confirmed(fixture(2), true);
        assert_eq!(state.likes_fingerprint().unwrap().count, 13);
        state.confirmed(fixture(1), false);
        assert_eq!(state.likes_fingerprint().unwrap().count, 12);
    }

    #[test]
    fn local_likes_round_trip_and_stay_scoped_to_the_verified_account() {
        let dir = tempfile::tempdir().unwrap();
        let track = fixture(1);
        let id = track.row.track.id.clone();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        assert_eq!(state.change_local(&id, true, Some(&track.row.track)), Ok(true));
        state.confirmed(fixture(2), true);
        assert!(state.rows.iter().all(|row| row.row.track.id != id));
        assert_eq!(state.visible_rows().len(), 2);
        assert_eq!(state.local_sync_batch("42"), [id.clone()]);
        assert!(state.local_sync_batch("43").is_empty());
        state.cache_write().unwrap().write().unwrap();

        let read = state.load_account("43", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        assert!(state.local_sync_batch("42").is_empty());
        assert_eq!(state.local_count(), 0);

        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        assert_eq!(state.local_sync_batch("soundcloud:users:42"), [id]);
    }

    #[test]
    fn local_sync_only_removes_confirmed_tracks_and_does_not_include_other_likes() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        let completed = fixture(1);
        let completed_id = completed.row.track.id.clone();
        let waiting = fixture(2).row.into_track().id;
        assert_eq!(state.change_local(&completed_id, true, None), Ok(true));
        assert_eq!(state.change_local(&waiting, true, None), Ok(true));
        state.confirmed(fixture(3), true);
        state.complete_local_sync(vec![(completed_id.clone(), completed)], &[]).unwrap();
        assert!(state.entry(&completed_id).is_some());
        assert!(!state.is_local(&completed_id));
        assert_eq!(state.local_sync_batch("42"), [waiting]);
        assert_eq!(state.visible_rows().len(), 3);
    }

    #[test]
    fn local_commit_survives_disconnect_and_an_old_remote_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        state.confirmed(fixture(2), true);
        let old_remote_write = state.cache_write().unwrap();
        let id = fixture(1).row.into_track().id;
        assert_eq!(state.change_local(&id, true, None), Ok(true));
        state.disconnect();
        old_remote_write.write().unwrap();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        assert_eq!(state.local_sync_batch("42"), [id]);
    }

    #[test]
    fn pending_remote_write_and_local_edit_persist_independently() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        state.confirmed(fixture(1), true);
        let pending = state.cache_write().unwrap();
        assert!(state.change_local(&fixture(2).row.track.id, true, None).unwrap());
        pending.write().unwrap();

        let read = State::default().load_account("42", dir.path()).unwrap().read().unwrap();
        assert_eq!(read.tracks[0].urn, "soundcloud:tracks:1");
        assert_eq!(read.local_rows[0].row.track.id, "https://soundcloud.com/artist/song-2");
    }

    #[test]
    fn failed_local_commit_does_not_change_the_live_list() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap();
        assert!(state.apply_cache(read.read().unwrap()));
        let db = crate::library_db::open(dir.path()).unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_local_likes BEFORE INSERT ON sc_likes WHEN NEW.local=1
             BEGIN SELECT RAISE(ABORT, 'fixture rejection'); END;",
        ).unwrap();
        assert!(state.change_local(&fixture(1).row.track.id, true, None).is_err());
        assert_eq!(state.local_count(), 0);
    }

    #[test]
    fn corrupt_local_file_is_not_treated_as_empty_or_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap();
        let sidecar = local_likes_path(&read.path);
        fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
        fs::write(&sidecar, b"incomplete fixture").unwrap();
        assert!(read.read().is_err());
        assert!(!state.owns_local_likes("42"));
        assert!(state.change_local(&fixture(1).row.track.id, true, None).is_err());
        assert_eq!(fs::read(&sidecar).unwrap(), b"incomplete fixture");
        fs::write(&sidecar, br#"{"account":"42","tracks":[]}"#).unwrap();
        let retry = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(retry));
        assert!(state.owns_local_likes("42"));
    }

    #[test]
    fn migration_preserves_scopes_order_and_never_uses_legacy_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = legacy_cache_path(dir.path(), "42");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut first = fixture(2);
        first.add_alias("https://soundcloud.com/artist/previous");
        first.liked_at_ms = Some(123_456);
        let legacy = serde_json::to_vec(&CacheFile {
            account: "42".into(),
            tracks: [first, fixture(1)].iter().map(|row| CacheTrack::from_track(row).unwrap()).collect(),
            virtual_count: Some(12),
            local_tracks: vec![LocalTrackRecord::from_track(&fixture(3), false)],
        }).unwrap();
        let sidecar = serde_json::to_vec(&LocalLikesFile {
            account: "42".into(),
            tracks: vec![LocalTrackRecord::from_track(&fixture(4), true)],
        }).unwrap();
        fs::write(&path, &legacy).unwrap();
        fs::write(local_likes_path(&path), &sidecar).unwrap();
        migrate_sql(dir.path()).unwrap();

        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        assert_eq!(state.rows.iter().map(|row| row.urn.as_str()).collect::<Vec<_>>(),
            ["soundcloud:tracks:2", "soundcloud:tracks:1"]);
        assert_eq!(state.rows[0].liked_at_ms, Some(123_456));
        assert!(state.entry("https://soundcloud.com/artist/previous").is_some());
        assert_eq!(state.likes_fingerprint().unwrap().count, 12);
        assert_eq!(state.local_rows[0].urn, "soundcloud:tracks:4");
        assert_eq!(state.local_available_count(), 0);

        state.apply_snapshot(collect_snapshot([], true).unwrap());
        state.cache_write().unwrap().write().unwrap();
        state.save_local_rows(Vec::new(), HashSet::new()).unwrap();
        migrate_sql(dir.path()).unwrap();
        let read = State::default().load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(read.exists && read.tracks.is_empty() && read.local_rows.is_empty());
        assert_eq!(fs::read(&path).unwrap(), legacy);
        assert_eq!(fs::read(local_likes_path(&path)).unwrap(), sidecar);
    }

    #[test]
    fn local_sync_persists_both_scopes_without_a_remote_cache_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        let mut liked = fixture(1);
        liked.row.artist_ids.push(Some("https://soundcloud.com/artist".into()));
        liked.row.album = Some("Fixture album".into());
        liked.liked_at_ms = Some(123);
        state.save_local_rows(vec![liked.clone()], HashSet::new()).unwrap();
        state.complete_local_sync(vec![(liked.urn.clone(), liked.clone())], &[]).unwrap();

        let read = State::default().load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(read.local_rows.is_empty());
        assert_eq!(read.tracks[0].row.album, liked.row.album);
        assert_eq!(read.tracks[0].row.artist_ids, liked.row.artist_ids);
        assert_eq!(read.tracks[0].liked_at_ms, liked.liked_at_ms);
    }

    #[test]
    fn unavailable_track_does_not_block_the_next_local_batch() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        let next = fixture(2).row.into_track().id;
        let unavailable = fixture(1).row.into_track().id;
        assert_eq!(state.change_local(&next, true, None), Ok(true));
        assert_eq!(state.change_local(&unavailable, true, None), Ok(true));
        assert_eq!(local_sync_error("SoundCloud returned HTTP 404"), LocalSyncError::TrackUnavailable);
        assert_eq!(local_sync_error("SoundCloud rate limit reached. Try again later."), LocalSyncError::Stop);
        state.complete_local_sync(Vec::new(), &[unavailable.clone()]).unwrap();
        state.disconnect();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        assert!(state.is_local(&unavailable));
        assert_eq!(state.local_sync_batch("42"), [next]);
    }

    #[test]
    fn url_urn_bridge_registers_both_identities_before_deduplication() {
        let bridge = fixture(1);
        let url = bridge.row.track.id.clone();
        let urn = bridge.urn.clone();
        let url_only = make_track(url.clone(), url.clone(), "Fixture".into(), String::new(), None, None).unwrap();
        let urn_only = make_track(urn.clone(), urn.clone(), "Fixture".into(), String::new(), None, None).unwrap();
        let deduplicated = deduplicate_local(vec![url_only.clone(), bridge.clone(), urn_only.clone()], &[]);
        assert_eq!(deduplicated.len(), 1);
        assert!(matches_local_track(&deduplicated[0], &url));
        assert!(matches_local_track(&deduplicated[0], &urn));

        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state.load_account("42", dir.path()).unwrap().read().unwrap();
        assert!(state.apply_cache(read));
        state.save_local_rows(vec![url_only, urn_only], HashSet::new()).unwrap();
        state.complete_local_sync(vec![(url, bridge)], &[]).unwrap();
        assert_eq!(state.local_count(), 0);
        assert!(state.entry(&urn).is_some());
    }

    #[test]
    fn cache_is_account_scoped_and_old_jobs_cannot_replace_the_latest_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let initial = state
            .load_account("soundcloud:users:42", dir.path())
            .unwrap()
            .read()
            .unwrap();
        assert!(state.apply_cache(initial));
        state.confirmed(fixture(1), true);
        let old = state.cache_write().unwrap();
        state.confirmed(fixture(2), true);
        state.cache_write().unwrap().write().unwrap();
        old.write().unwrap();
        let from_disk = state
            .load_account("42", dir.path())
            .unwrap()
            .read()
            .unwrap();
        assert_eq!(from_disk.tracks.len(), 2);
        assert_eq!(
            from_disk.tracks[0].row.track.artwork.as_deref(),
            Some("https://i1.sndcdn.com/art.jpg")
        );
        let other = state
            .load_account("43", dir.path())
            .unwrap()
            .read()
            .unwrap();
        assert!(!state.apply_cache(from_disk));
        assert!(state.apply_cache(other));
        assert!(state.rows.is_empty());
        assert!(state.load_account("../other", dir.path()).is_err());
    }

    #[test]
    fn slow_cache_read_cannot_resurrect_a_confirmed_removal() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let read = state
            .load_account("42", dir.path())
            .unwrap()
            .read()
            .unwrap();
        assert!(state.apply_cache(read));
        state.confirmed(fixture(1), true);
        state.cache_write().unwrap().write().unwrap();
        state.disconnect();
        let read = state.load_account("42", dir.path()).unwrap();
        state.confirmed(fixture(1), false);
        assert!(!state.apply_cache(read.read().unwrap()));
        assert!(state.rows.is_empty());
        assert!(state.cache_write().is_none());
    }

    #[test]
    fn serializes_repeated_ratings_and_rejects_late_responses() {
        let mut state = State::default();
        let url = "https://soundcloud.com/artist/song-1";
        let like = state.queue_rating(url, true).unwrap();
        assert!(state.queue_rating("sc:1", false).is_none());
        assert!(state.rows.is_empty());
        let unlike = state.finish_rating(&like, Some(fixture(1))).next.unwrap();
        assert_eq!(unlike.id, "soundcloud:tracks:1");
        assert!(!unlike.liked);
        assert_eq!(state.requested_rating(url), Some(false));
        assert!(state.entry("sc:1").is_some());
        assert!(state.finish_rating(&unlike, None).accepted);
        assert!(!state.has_pending_ratings());
        assert!(state.entry(url).is_some());
        state.disconnect();
        assert!(!state.finish_rating(&like, Some(fixture(1))).accepted);
        assert!(state.entry(url).is_none());
    }

    #[test]
    fn last_request_wins_across_urn_and_permalink_aliases() {
        let mut state = State::default();
        let old_url = "https://soundcloud.com/artist/old";
        let launch = state.queue_rating(old_url, true).unwrap();
        assert!(state.queue_rating("sc:1", false).is_none());
        assert!(state.queue_rating(old_url, true).is_none());
        assert!(state
            .finish_rating(&launch, Some(fixture(1)))
            .next
            .is_none());
        let dated = state.entry(old_url).unwrap().liked_at_ms;
        let mut renamed = fixture(1);
        renamed.row.track.id = "https://soundcloud.com/artist/renamed".into();
        state.apply_snapshot(collect_snapshot([Ok(renamed)], true).unwrap());
        let mut index = crate::liked_index::LikedIndex::new();
        index.hydrate_soundcloud(&state.rows);
        assert_eq!(state.entry(old_url).unwrap().liked_at_ms, dated);
        assert!(index.is_liked(old_url));
        assert!(index.is_liked("https://soundcloud.com/artist/song-1"));
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn only_explicit_legacy_denial_uses_public_fallback() {
        assert_eq!(check_status(401).unwrap_err(), crate::sc_auth::UNAUTHORIZED);
        assert_ne!(check_status(403).unwrap_err(), crate::sc_auth::UNAUTHORIZED);
        let snapshot = fetch_with_fallback(|_| Err(LEGACY_ACCESS_DENIED.into()), || {
            collect_snapshot([Ok(fixture(1))], true)
        })
        .unwrap();
        assert_eq!(snapshot.tracks.len(), 1);
    }

    #[test]
    fn detects_datadome_challenges_and_extracts_cookie() {
        let mut headers = ureq::http::HeaderMap::new();
        assert!(!is_datadome_challenge(403, &headers, "forbidden"));
        assert!(is_datadome_challenge(403, &headers, "https://geo.captcha-delivery.com/captcha"));
        headers.insert("x-datadome", "protected".parse().unwrap());
        assert!(is_datadome_challenge(403, &headers, ""));
        assert!(!is_datadome_challenge(200, &headers, "datadome"));

        headers.append(
            "set-cookie",
            "other=1; Path=/".parse().unwrap(),
        );
        headers.append(
            "set-cookie",
            "datadome=dd_fresh_token_123; Domain=.soundcloud.com; Secure; Path=/".parse().unwrap(),
        );
        assert_eq!(
            extract_set_cookie_datadome(&headers).as_deref(),
            Some("dd_fresh_token_123")
        );
    }
}


#[cfg(test)]
#[test]
#[ignore = "Проверка метаданных активной сессии по явному запросу, без загрузки аудио"]
fn active_session_stream_metadata() {
    assert_eq!(std::env::var("GOYMUSIC_QA_SC_METADATA").as_deref(), Ok("1"));
    let token = crate::sc_auth::token().expect("No session");
    let account = crate::catalog::sc_me(token.clone(), crate::catalog::CatalogCall::new());
    let owner = crate::sc_auth::account_id();
    let verified = account.is_ok_and(|status| status.connected && owner.is_some() && status.account_id == owner);
    println!("SC_QA matched={verified} can_refresh={}", crate::sc_auth::refreshable());
    assert!(verified);
    let (queue, _, _) = crate::restore_queue();
    let queued = queue.current().filter(|(_, track)| is_track_id(&track.id))
        .or_else(|| queue.iter().find(|(_, track)| is_track_id(&track.id)));
    println!("SC_QA queued={}", queued.is_some());
    let (_, track) = queued.expect("No SoundCloud track in the queue");
    let result = crate::catalog::sc_stream(&token, &track.id, &crate::catalog::CatalogCall::new());
    let label = match result.as_deref() {
        Ok(_) => "resolved",
        Err(msg) if msg == crate::sc_auth::UNAUTHORIZED => "unauthorized",
        Err(msg) if msg.contains("declined") => "forbidden",
        Err(msg) if msg.contains("rate limit") => "rate_limit",
        Err(msg) if msg.contains("stream unavailable") => "no_format",
        Err(msg) if msg.contains("stream location") => "bad_location",
        Err(msg) if msg.contains("Invalid SoundCloud track") => "bad_id",
        Err(msg) if msg.contains("request failed") => "transport",
        Err(msg) if msg.contains("404") => "missing",
        Err(msg) if msg.contains("reach SoundCloud") => "network",
        Err(_) => "other",
    };
    println!("SC_QA metadata={label} loopback={}", result.as_ref().is_ok_and(|url| crate::audio::is_loopback_proxy_url(url)));
    crate::catalog::shutdown();
    assert!(result.is_ok());
}
