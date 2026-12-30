use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, BufReader};
#[cfg(test)]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

pub const MAX_ENTRIES: usize = 10_000;
const DEDUP_WINDOW_SECS: u64 = 30;
const RECORD_AFTER_SECS: u64 = 5;
const FLUSH_EVERY_SECS: u64 = 15;
const SECS_PER_DAY: u64 = 86_400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Retention {
    #[default]
    None,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Privacy {
    pub history: bool,
    pub mirror_likes: bool,
    pub retention: Retention,
}

impl Default for Privacy {
    fn default() -> Self {
        Self { history: true, mirror_likes: true, retention: Retention::None }
    }
}

impl Privacy {
    pub fn cutoff(self, now: u64) -> Option<u64> {
        if !self.history { return None; }
        let days = match self.retention {
            Retention::None => return None,
            Retention::Weekly => 7,
            Retention::Monthly => 30,
            Retention::Yearly => 365,
        };
        now.checked_sub(days * SECS_PER_DAY)
    }

    pub fn accepts_import(self, played: u64, now: u64) -> bool {
        self.history && self.cutoff(now).is_none_or(|limit| played > limit)
    }
}

#[cfg(test)]
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayInfo {
    pub listened_seconds: u64,
    pub album: Option<String>,
    pub album_id: Option<String>,
    pub artists: Vec<Option<String>>,
    pub artist_ids: Vec<Option<String>>,
}

impl PlayInfo {
    fn enrich(&mut self, newer: Self) -> bool {
        let mut changed = false;
        if newer.listened_seconds > self.listened_seconds {
            self.listened_seconds = newer.listened_seconds;
            changed = true;
        }
        if self.album.is_none() && newer.album.is_some() {
            self.album = newer.album;
            changed = true;
        }
        if self.album_id.is_none() && newer.album_id.is_some() {
            self.album_id = newer.album_id;
            changed = true;
        }
        if !newer.artists.is_empty() && (self.artists.is_empty()
            || (!self.artist_ids.iter().any(Option::is_some) && newer.artist_ids.iter().any(Option::is_some)))
        {
            self.artists = newer.artists;
            self.artist_ids = newer.artist_ids;
            changed = true;
        }
        changed
    }
}

#[derive(Default)]
pub struct ListenedTime {
    fraction: f64,
    total: u64,
    unsaved: u64,
}

impl ListenedTime {
    pub fn advance(&mut self, previous: f64, next: f64, continuous: bool) -> u64 {
        // Учитываем только ход аудиочасов. Пауза, буферизация и переход к другой позиции не добавляют время.
        let delta = next - previous;
        if !continuous || !delta.is_finite() || delta <= 0.0 { return 0; }
        self.fraction += delta;
        let seconds = self.fraction.floor();
        self.fraction -= seconds;
        let seconds = seconds as u64;
        self.total = self.total.saturating_add(seconds);
        self.unsaved = self.unsaved.saturating_add(seconds);
        seconds
    }

    pub fn recordable_seconds(&self) -> Option<u64> {
        (self.total >= RECORD_AFTER_SECS).then_some(self.total)
    }

    pub fn flush_due(&self) -> bool {
        self.unsaved >= FLUSH_EVERY_SECS
    }

    pub fn mark_saved(&mut self) {
        self.unsaved = 0;
    }
}

pub fn provider(id: &str, local: bool, needs_catalog: bool) -> Option<&'static str> {
    if local { Some("local") }
    else if crate::sc_likes::is_track_id(id) { Some("soundcloud") }
    else if crate::yandex_collection::is_yandex_id(id) { Some("yandex") }
    else if needs_catalog { Some("youtube") }
    else { None }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    #[serde(flatten)]
    pub info: PlayInfo,
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub artwork: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
    pub played_at_secs: u64,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HistoryKey(u64);

impl HistoryKey {
    pub(crate) fn new() -> Self {
        static NEXT_KEY: AtomicU64 = AtomicU64::new(0);
        Self(NEXT_KEY.try_update(Ordering::Relaxed, Ordering::Relaxed, |value| value.checked_add(1))
            .expect("History record IDs exhausted"))
    }
}

#[derive(Clone, Debug)]
pub struct HistoryRecord {
    key: HistoryKey,
    entry: HistoryEntry,
}

impl HistoryRecord {
    fn new(entry: HistoryEntry) -> Arc<Self> {
        Arc::new(Self { key: HistoryKey::new(), entry })
    }

    pub fn key(&self) -> HistoryKey { self.key }
}

impl std::ops::Deref for HistoryRecord {
    type Target = HistoryEntry;

    fn deref(&self) -> &Self::Target { &self.entry }
}

impl std::ops::DerefMut for HistoryRecord {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.entry }
}

impl PartialEq for HistoryRecord {
    fn eq(&self, other: &Self) -> bool { self.entry == other.entry }
}

impl Eq for HistoryRecord {}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryStore {
    #[serde(with = "shared_entries")]
    entries: Vec<Arc<HistoryRecord>>,
    cleared_at: Option<u64>,
    #[serde(skip)]
    load_issue: Option<HistoryLoadIssue>,
    #[serde(skip)]
    sql: Option<Arc<Mutex<SqlHistory>>>,
}

impl PartialEq for HistoryStore {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries && self.cleared_at == other.cleared_at
            && self.load_issue == other.load_issue
    }
}

impl Eq for HistoryStore {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryLoadIssue {
    TooLarge,
    Unreadable,
}

impl HistoryLoadIssue {
    pub fn message_key(self) -> &'static str {
        match self {
            Self::TooLarge => "history.saved_too_large",
            Self::Unreadable => "history.saved_unreadable",
        }
    }
}

mod shared_entries {
    use super::*;
    use serde::ser::SerializeSeq;

    pub fn serialize<S: serde::Serializer>(entries: &[Arc<HistoryRecord>], serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(entries.len()))?;
        for entry in entries { sequence.serialize_element(&entry.entry)?; }
        sequence.end()
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Arc<HistoryRecord>>, D::Error> {
        Vec::<HistoryEntry>::deserialize(deserializer).map(|entries| entries.into_iter().map(HistoryRecord::new).collect())
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn history_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    base.map(|p| p.join("GoyMusic-Native").join("history.json"))
}

const HISTORY_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS history_state (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        revision INTEGER NOT NULL,
        cleared_at INTEGER,
        play_order TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS history_plays (
        row_id INTEGER PRIMARY KEY,
        track_id TEXT NOT NULL,
        title TEXT NOT NULL,
        artist TEXT NOT NULL,
        artwork TEXT,
        duration TEXT,
        played_at_secs INTEGER NOT NULL,
        source TEXT,
        listened_seconds INTEGER NOT NULL,
        album TEXT,
        album_id TEXT,
        artists TEXT NOT NULL,
        artist_ids TEXT NOT NULL
    );
";

#[derive(Debug, Default)]
struct SqlHistory {
    clear_unreadable: bool,
    revision: Option<i64>,
    cleared_at: Option<u64>,
    order: Vec<i64>,
    records: HashMap<HistoryKey, (i64, Weak<HistoryRecord>)>,
}

fn open_history(root: &Path) -> io::Result<Connection> {
    let conn = crate::library_db::open(root)?;
    conn.execute_batch(HISTORY_SCHEMA).map_err(crate::library_db::err)?;
    Ok(conn)
}

fn write_play(tx: &Transaction<'_>, row_id: Option<i64>, entry: &HistoryEntry) -> io::Result<i64> {
    let artists = serde_json::to_string(&entry.info.artists).map_err(crate::library_db::err)?;
    let artist_ids = serde_json::to_string(&entry.info.artist_ids).map_err(crate::library_db::err)?;
    tx.prepare_cached("INSERT INTO history_plays (row_id, track_id, title, artist, artwork, duration,
        played_at_secs, source, listened_seconds, album, album_id, artists, artist_ids)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
        ON CONFLICT(row_id) DO UPDATE SET track_id = excluded.track_id, title = excluded.title,
        artist = excluded.artist, artwork = excluded.artwork, duration = excluded.duration,
        played_at_secs = excluded.played_at_secs, source = excluded.source,
        listened_seconds = excluded.listened_seconds, album = excluded.album, album_id = excluded.album_id,
        artists = excluded.artists, artist_ids = excluded.artist_ids RETURNING row_id")
        .and_then(|mut stmt| stmt.query_row(params![row_id, entry.id, entry.title, entry.artist, entry.artwork,
            entry.duration, entry.played_at_secs as i64, entry.source, entry.info.listened_seconds as i64,
            entry.info.album, entry.info.album_id, artists, artist_ids], |row| row.get(0)))
        .map_err(crate::library_db::err)
}

fn write_history_state(tx: &Transaction<'_>, revision: i64, cleared_at: Option<u64>, order: &[i64]) -> io::Result<()> {
    let order = serde_json::to_string(order).map_err(crate::library_db::err)?;
    tx.execute("INSERT INTO history_state (id, revision, cleared_at, play_order) VALUES (1, ?1, ?2, ?3)
        ON CONFLICT(id) DO UPDATE SET revision = excluded.revision, cleared_at = excluded.cleared_at,
        play_order = excluded.play_order", params![revision, cleared_at.map(|timestamp| timestamp as i64), order])
        .map_err(crate::library_db::err)?;
    Ok(())
}

fn history_revision(tx: &Transaction<'_>) -> io::Result<Option<i64>> {
    tx.query_row("SELECT revision FROM history_state WHERE id = 1", [], |row| row.get(0))
        .optional().map_err(crate::library_db::err)
}

#[derive(Deserialize)]
struct LegacyHistory {
    entries: Vec<HistoryEntry>,
    cleared_at: Option<u64>,
}

pub(crate) fn migrate_sql(root: &Path) -> io::Result<()> {
    let mut conn = open_history(root)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(crate::library_db::err)?;
    if history_revision(&tx)?.is_some() { return Ok(()); }
    let has_plays: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM history_plays)", [], |row| row.get(0))
        .map_err(crate::library_db::err)?;
    if has_plays { return Err(io::Error::new(io::ErrorKind::InvalidData, "History migration state is missing")); }
    let file = match fs::File::open(root.join("history.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let legacy: LegacyHistory = serde_json::from_reader(BufReader::new(file)).map_err(crate::library_db::err)?;
    if legacy.entries.is_empty() && legacy.cleared_at.is_none() { return Ok(()); }
    let order = legacy.entries.iter().map(|entry| write_play(&tx, None, entry))
        .collect::<io::Result<Vec<_>>>()?;
    write_history_state(&tx, 1, legacy.cleared_at, &order)?;
    tx.commit().map_err(crate::library_db::err)
}

fn read_credits(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<Vec<Option<String>>> {
    let value: String = row.get(column)?;
    serde_json::from_str(&value).map_err(|error| rusqlite::Error::FromSqlConversionFailure(
        column, rusqlite::types::Type::Text, Box::new(error)))
}

fn load_sql(root: &Path) -> io::Result<HistoryStore> {
    migrate_sql(root)?;
    let mut conn = open_history(root)?;
    let tx = conn.transaction().map_err(crate::library_db::err)?;
    let state: Option<(i64, Option<i64>, String)> = tx.query_row(
        "SELECT revision, cleared_at, play_order FROM history_state WHERE id = 1", [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(crate::library_db::err)?;
    let (revision, cleared_at, order) = match state {
        Some((revision, cleared_at, order)) => (Some(revision), cleared_at.map(|timestamp| timestamp as u64),
            serde_json::from_str::<Vec<i64>>(&order).map_err(crate::library_db::err)?),
        None => (None, None, Vec::new()),
    };
    let mut rows = {
        let mut stmt = tx.prepare("SELECT row_id, track_id, title, artist, artwork, duration,
            played_at_secs, source, listened_seconds, album, album_id, artists, artist_ids FROM history_plays")
            .map_err(crate::library_db::err)?;
        let values = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, HistoryRecord::new(HistoryEntry {
                id: row.get(1)?, title: row.get(2)?, artist: row.get(3)?, artwork: row.get(4)?, duration: row.get(5)?,
                played_at_secs: row.get::<_, i64>(6)? as u64, source: row.get(7)?,
                info: PlayInfo { listened_seconds: row.get::<_, i64>(8)? as u64, album: row.get(9)?, album_id: row.get(10)?,
                    artists: read_credits(row, 11)?, artist_ids: read_credits(row, 12)? },
            })))
        }).map_err(crate::library_db::err)?;
        values.collect::<rusqlite::Result<HashMap<_, _>>>().map_err(crate::library_db::err)?
    };
    if rows.len() != order.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "History playback order is incomplete"));
    }
    let mut entries = Vec::with_capacity(order.len());
    let mut records = HashMap::with_capacity(order.len());
    for row_id in &order {
        let entry = rows.remove(row_id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "History playback order contains an invalid entry"))?;
        records.insert(entry.key(), (*row_id, Arc::downgrade(&entry)));
        entries.push(entry);
    }
    tx.commit().map_err(crate::library_db::err)?;
    let sql = SqlHistory { clear_unreadable: false, revision, cleared_at, order, records };
    Ok(HistoryStore { entries, cleared_at, load_issue: None, sql: Some(Arc::new(Mutex::new(sql))) })
}

/// Converts Unix days since 1970-01-01 to proleptic Gregorian (year, month, day).
/// Uses Howard Hinnant's civil_from_days formula.
fn days_to_ymd(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn day_label(entry_secs: u64, now_secs: u64) -> String {
    let entry_day = entry_secs / SECS_PER_DAY;
    let today = now_secs / SECS_PER_DAY;
    if entry_day == today {
        return "Today".to_owned();
    }
    if today > 0 && entry_day == today - 1 {
        return "Yesterday".to_owned();
    }
    let (year, month, day) = days_to_ymd(entry_day as i64);
    format!("{year:04}-{month:02}-{day:02}")
}

impl HistoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load() -> Self {
        let Some(path) = history_path() else { return Self::default(); };
        let root = path.parent().expect("History path has a parent");
        load_sql(root).unwrap_or_else(|_| Self { load_issue: Some(HistoryLoadIssue::Unreadable), ..Self::default() })
    }

    #[cfg(test)]
    fn load_from(path: &Path) -> Self {
        Self::load_with_limit(path, MAX_FILE_BYTES)
    }

    #[cfg(test)]
    fn load_with_limit(path: &Path, limit: u64) -> Self {
        let protected = |issue| Self { load_issue: Some(issue), ..Self::default() };
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::default(),
            Err(_) => return protected(HistoryLoadIssue::Unreadable),
        };
        if file.metadata().is_ok_and(|metadata| metadata.len() > limit) {
            return protected(HistoryLoadIssue::TooLarge);
        }
        let mut reader = BufReader::new(file).take(limit.saturating_add(1));
        let decoded = serde_json::from_reader::<_, Self>(&mut reader);
        if reader.limit() == 0 {
            return protected(HistoryLoadIssue::TooLarge);
        }
        let Ok(mut store) = decoded else {
            return protected(HistoryLoadIssue::Unreadable);
        };
        store.entries.truncate(MAX_ENTRIES);
        store
    }

    pub fn load_issue(&self) -> Option<HistoryLoadIssue> {
        self.load_issue
    }

    pub fn save(&self) -> io::Result<()> {
        let path = history_path()
            .ok_or_else(|| io::Error::other("History folder is unavailable"))?;
        self.save_sql(path.parent().expect("History path has a parent"))
    }

    fn save_sql(&self, root: &Path) -> io::Result<()> {
        let sql = self.sql.as_ref().ok_or_else(|| io::Error::other("Saved history could not be read"))?;
        let mut state = sql.lock().map_err(crate::library_db::err)?;
        if self.entries.is_empty() && self.cleared_at.is_none() && state.revision.is_none() { return Ok(()); }

        let mut conn = open_history(root)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(crate::library_db::err)?;
        let revision = history_revision(&tx)?;
        if state.clear_unreadable {
            tx.execute("DELETE FROM history_plays", []).map_err(crate::library_db::err)?;
        } else if revision != state.revision {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "Saved history changed in another session"));
        }
        let mut records = HashMap::with_capacity(self.entries.len());
        let mut order = Vec::with_capacity(self.entries.len());
        let mut changed = false;
        for entry in &self.entries {
            let previous = state.records.get(&entry.key());
            let snapshot = Arc::downgrade(entry);
            let row_id = match previous {
                Some((row_id, saved)) if saved.ptr_eq(&snapshot) => *row_id,
                _ => {
                    changed = true;
                    write_play(&tx, previous.map(|(row_id, _)| *row_id), entry)?
                }
            };
            order.push(row_id);
            records.insert(entry.key(), (row_id, snapshot));
        }
        for (key, (row_id, _)) in &state.records {
            if !records.contains_key(key) {
                tx.execute("DELETE FROM history_plays WHERE row_id = ?1", [row_id])
                    .map_err(crate::library_db::err)?;
            }
        }
        let reordered = order != state.order;
        if !changed && !reordered && state.cleared_at == self.cleared_at { return Ok(()); }
        let revision = revision.unwrap_or(0).checked_add(1)
            .ok_or_else(|| io::Error::other("History revision exhausted"))?;
        if reordered || state.cleared_at != self.cleared_at || state.revision.is_none() {
            write_history_state(&tx, revision, self.cleared_at, &order)?;
        } else {
            tx.execute("UPDATE history_state SET revision = ?1 WHERE id = 1", [revision])
                .map_err(crate::library_db::err)?;
        }
        tx.commit().map_err(crate::library_db::err)?;
        *state = SqlHistory { clear_unreadable: false, revision: Some(revision), cleared_at: self.cleared_at, order, records };
        Ok(())
    }

    #[cfg(test)]
    fn save_to(&self, path: &Path) -> io::Result<()> {
        self.save_with_limit(path, MAX_FILE_BYTES)
    }

    #[cfg(test)]
    fn save_with_limit(&self, path: &Path, limit: u64) -> io::Result<()> {
        if self.load_issue.is_some() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "saved history could not be read"));
        }
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("Invalid history file path"))?;
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        crate::profile_writer::write_json_bounded(&mut temp, self, limit, "history exceeds the size limit")?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    /// Inserts a played track at the front (newest first).
    /// Skips consecutive plays of the same track ID within 30 seconds.
    pub fn record(&mut self, entry: HistoryEntry) -> bool {
        if let Some(latest) = self.entries.first() {
            if latest.id == entry.id
                && latest.played_at_secs.abs_diff(entry.played_at_secs) <= DEDUP_WINDOW_SECS
            {
                return false;
            }
        }
        self.entries.insert(0, HistoryRecord::new(entry));
        self.entries.truncate(MAX_ENTRIES);
        true
    }

    /// Merges incoming history entries, deduplicating by `(id, played_at_secs)`,
    /// sorting newest-first, capping at `MAX_ENTRIES`, and returning how many new entries remain.
    pub fn merge_entries(&mut self, incoming: Vec<HistoryEntry>) -> (usize, bool) {
        let mut incoming = incoming;
        if let Some(limit) = self.cleared_at {
            incoming.retain(|entry| entry.played_at_secs > limit);
        }
        if incoming.is_empty() { return (0, false); }
        let mut seen: HashMap<(String, u64), usize> = self.entries.iter().enumerate()
            .map(|(i, e)| ((e.id.clone(), e.played_at_secs), i)).collect();
        let mut added_keys = HashSet::new();
        let mut enriched = false;
        for entry in incoming {
            let key = (entry.id.clone(), entry.played_at_secs);
            if let Some(&index) = seen.get(&key) {
                enriched |= Arc::make_mut(&mut self.entries[index]).info.enrich(entry.info);
            } else {
                seen.insert(key.clone(), self.entries.len());
                added_keys.insert(key);
                self.entries.push(HistoryRecord::new(entry));
            }
        }
        if added_keys.is_empty() { return (0, enriched); }
        self.entries.sort_by(|a, b| b.played_at_secs.cmp(&a.played_at_secs));
        self.entries.truncate(MAX_ENTRIES);
        let added = self.entries.iter()
            .filter(|e| added_keys.contains(&(e.id.clone(), e.played_at_secs))).count();
        (added, added > 0 || enriched)
    }

    pub fn advance_listening(&mut self, seconds: u64, id: &str, key: HistoryKey) -> Option<(usize, u64)> {
        let index = self.entries.iter().position(|entry| entry.key() == key && entry.id == id)?;
        let entry = Arc::make_mut(&mut self.entries[index]);
        entry.info.listened_seconds = entry.info.listened_seconds.saturating_add(seconds);
        Some((index, entry.info.listened_seconds))
    }

    pub fn entries(&self) -> &[Arc<HistoryRecord>] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn grouped_by_day(&self, now_secs: u64) -> Vec<(String, Vec<&HistoryEntry>)> {
        let mut groups: Vec<(String, Vec<&HistoryEntry>)> = Vec::new();
        for entry in &self.entries {
            let label = day_label(entry.played_at_secs, now_secs);
            if let Some(pos) = groups.iter().position(|(existing, _)| existing == &label) {
                groups[pos].1.push(entry);
            } else {
                groups.push((label, vec![entry]));
            }
        }
        groups
    }

    pub fn expire(&mut self, policy: Privacy, now: u64) -> usize {
        let Some(limit) = policy.cutoff(now) else { return 0 };
        let before = self.entries.len();
        self.entries.retain(|entry| entry.played_at_secs > limit);
        before - self.entries.len()
    }

    pub fn expire_and_save(&mut self, policy: Privacy, now: u64, path: Option<&Path>) -> io::Result<usize> {
        let Some(limit) = policy.cutoff(now) else { return Ok(0) };
        if !self.entries.iter().any(|entry| entry.played_at_secs <= limit) { return Ok(0); }
        let mut next = self.clone();
        let removed = next.expire(policy, now);
        match path {
            Some(root) => next.save_sql(root)?,
            None => next.save()?,
        }
        *self = next;
        Ok(removed)
    }

    pub fn clear(&mut self) {
        if self.sql.is_none() && self.load_issue.is_some() {
            self.sql = Some(Arc::new(Mutex::new(SqlHistory { clear_unreadable: true, ..Default::default() })));
        }
        self.entries.clear();
        self.load_issue = None;
        // Записываем границу импорта вместе с индексом, чтобы синхронизация не вернула удаленные записи.
        self.cleared_at = Some(now_secs());
    }

    pub fn remove_key(&mut self, key: HistoryKey) -> Option<usize> {
        let index = self.entries.iter().position(|entry| entry.key() == key)?;
        self.entries.remove(index);
        Some(index)
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_migration_preserves_order_duplicates_metadata_and_original_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let mut first = sample("same-id", 120);
        first.info.listened_seconds = 42;
        first.info.album = Some("Album".into());
        first.info.album_id = Some("album-id".into());
        first.info.artists = vec![Some("Artist".into()), None];
        first.info.artist_ids = vec![None, Some("artist-id".into())];
        let mut second = first.clone();
        second.title = "Second occurrence".into();
        second.info.listened_seconds = 9;
        let mut third = sample("played-earlier", 110);
        third.source = Some("yandex".into());
        let expected = vec![third, first, second];
        let original = serde_json::to_vec(&serde_json::json!({"entries": expected, "cleared_at": 10})).unwrap();
        fs::write(&path, &original).unwrap();
        migrate_sql(dir.path()).unwrap();
        migrate_sql(dir.path()).unwrap();
        let loaded = load_sql(dir.path()).unwrap();
        let actual: Vec<_> = loaded.entries().iter().map(|entry| &entry.entry).collect();
        assert_eq!(actual, expected.iter().collect::<Vec<_>>());
        assert_eq!(loaded.cleared_at, Some(10));
        assert_eq!(fs::read(path).unwrap(), original);
    }

    #[test]
    fn incomplete_legacy_source_is_retryable_and_clear_does_not_restore_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        assert!(load_sql(dir.path()).unwrap().is_empty());
        fs::write(&path, b"{\"entries\":[]}").unwrap();
        assert!(load_sql(dir.path()).unwrap().is_empty());
        fs::write(&path, b"{\"entries\":[").unwrap();
        assert!(migrate_sql(dir.path()).is_err());
        fs::write(&path, serde_json::to_vec(&serde_json::json!({"entries":[sample("legacy", 100)]})).unwrap()).unwrap();
        let mut history = load_sql(dir.path()).unwrap();
        assert_eq!(history.len(), 1);
        history.clear();
        history.save_sql(dir.path()).unwrap();
        let mut restarted = load_sql(dir.path()).unwrap();
        assert!(restarted.is_empty());
        assert_eq!(restarted.merge_entries(vec![sample("legacy", 100)]), (0, false));
        assert!(path.exists());
    }

    #[test]
    fn only_explicit_clear_replaces_unreadable_history() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("history.json"), b"{").unwrap();
        let mut history = HistoryStore { load_issue: Some(HistoryLoadIssue::Unreadable), ..Default::default() };
        assert!(history.save_sql(dir.path()).is_err());
        history.clear();
        history.save_sql(dir.path()).unwrap();
        assert!(load_sql(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn listening_flush_updates_one_sql_row_and_rejects_stale_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = load_sql(dir.path()).unwrap();
        store.record(sample("first", 100));
        store.record(sample("second", 200));
        store.save_sql(dir.path()).unwrap();
        let stale_session = load_sql(dir.path()).unwrap();
        let conn = open_history(dir.path()).unwrap();
        conn.execute_batch("CREATE TABLE history_test_updates (row_id INTEGER);
            CREATE TRIGGER history_test_update AFTER UPDATE ON history_plays
            BEGIN INSERT INTO history_test_updates VALUES (NEW.row_id); END;").unwrap();
        let key = store.entries()[0].key();
        assert_eq!(store.advance_listening(15, "second", key), Some((0, 15)));
        store.save_sql(dir.path()).unwrap();
        store.save_sql(dir.path()).unwrap();
        let updates: usize = conn.query_row("SELECT count(*) FROM history_test_updates", [], |row| row.get(0)).unwrap();
        assert_eq!(updates, 1);
        assert_eq!(stale_session.save_sql(dir.path()).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(load_sql(dir.path()).unwrap(), store);
    }

    #[test]
    fn write_snapshot_keeps_its_entries_and_wire_format_after_live_changes() {
        let mut history = HistoryStore::new();
        assert!(history.record(sample("first", 100)));
        assert!(!history.record(sample("first", 120)));
        let snapshot = history.clone();
        assert!(Arc::ptr_eq(&history.entries()[0], &snapshot.entries()[0]));
        let key = history.entries()[0].key();
        assert_eq!(history.advance_listening(7, "first", key), Some((0, 7)));
        assert!(history.record(sample("second", 200)));
        assert_eq!(snapshot.entries().len(), 1);
        assert_eq!(snapshot.entries()[0].info.listened_seconds, 0);
        assert_eq!(history.entries()[1].info.listened_seconds, 7);

        let serialized = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(serialized["entries"][0]["id"], "first");
        assert_eq!(serde_json::from_value::<HistoryStore>(serialized).unwrap(), snapshot);
    }

    fn sample(id: &str, played_at_secs: u64) -> HistoryEntry {
        HistoryEntry {
            info: PlayInfo::default(),
            id: id.to_owned(),
            title: format!("Track {id}"),
            artist: "Artist".to_owned(),
            artwork: Some("https://example.com/art.jpg".to_owned()),
            duration: Some("3:21".to_owned()),
            played_at_secs,
            source: Some("youtube".to_owned()),
        }
    }

    #[test]
    fn old_history_gets_album_and_listening_time_once() {
        let mut old: HistoryStore = serde_json::from_str(
            r#"{"entries":[{"id":"a","played_at_secs":15,"title":"Track","artist":"Artist"}]}"#,
        ).unwrap();
        let mut from_electron = sample("a", 15);
        from_electron.info.listened_seconds = 42;
        from_electron.info.album = Some("Record".into());
        assert_eq!(old.merge_entries(vec![from_electron.clone()]), (0, true));
        let key = old.entries()[0].key();
        assert_eq!(old.advance_listening(2, "a", key), Some((0, 44)));
        assert_eq!(old.merge_entries(vec![from_electron]), (0, false));
        assert_eq!(old.entries()[0].info.album.as_deref(), Some("Record"));
        assert_eq!(old.entries()[0].info.listened_seconds, 44);
        assert_eq!(old.advance_listening(2, "b", key), None);
    }

    #[test]
    fn listening_clock_skips_seeks_and_frozen_positions() {
        let mut time = ListenedTime::default();
        assert_eq!(time.advance(0.0, 0.5, true), 0);
        assert_eq!(time.advance(0.5, 65.0, false), 0);
        assert_eq!(time.advance(65.0, 65.0, true), 0);
        assert_eq!(time.advance(65.0, 66.5, true), 2);
    }

    #[test]
    fn first_record_includes_seconds_played_before_pause_and_seek() {
        let mut time = ListenedTime::default();
        time.advance(0.0, 2.75, true);
        time.advance(2.75, 2.75, false);
        time.advance(2.75, 80.0, false);
        time.advance(80.0, 82.0, true);
        assert_eq!(time.recordable_seconds(), None);
        time.advance(82.0, 82.25, true);
        assert_eq!(time.recordable_seconds(), Some(5));
    }

    #[test]
    fn listening_flush_uses_new_audio_time_since_last_save() {
        let mut time = ListenedTime::default();
        time.advance(0.0, 5.0, true);
        time.mark_saved();
        time.advance(5.0, 19.5, true);
        assert!(!time.flush_due());
        time.advance(19.5, 90.0, false);
        assert!(!time.flush_due());
        time.advance(90.0, 90.5, true);
        assert!(time.flush_due());
        time.mark_saved();
        assert!(!time.flush_due());
        assert_eq!(time.recordable_seconds(), Some(20));
    }

    #[test]
    fn identifies_catalog_providers_and_keeps_direct_audio_unspecified() {
        assert_eq!(provider("local-track", true, false), Some("local"));
        assert_eq!(provider("video-id", false, true), Some("youtube"));
        assert_eq!(provider("https://soundcloud.com/artist/track", false, true), Some("soundcloud"));
        assert_eq!(provider("yandex:123", false, true), Some("yandex"));
        assert_eq!(provider("direct", false, false), None);
    }

    #[test]
    fn record_inserts_newest_first_and_deduplicates_within_30s() {
        let mut store = HistoryStore::new();
        store.record(sample("a", 1000));
        store.record(sample("a", 1029));
        store.record(sample("a", 1030));
        assert_eq!(store.len(), 1);
        assert_eq!(store.entries()[0].played_at_secs, 1000);

        store.record(sample("a", 1031));
        assert_eq!(store.len(), 2);
        assert_eq!(store.entries()[0].played_at_secs, 1031);

        store.record(sample("b", 1065)); // different track -> recorded
        store.record(sample("a", 1070)); // non-consecutive repeat -> recorded
        assert_eq!(store.len(), 4);
        assert_eq!(store.entries()[0].id, "a");
        assert_eq!(store.entries()[1].id, "b");
        assert_eq!(store.entries()[2].id, "a");
        assert_eq!(store.entries()[3].id, "a");
    }

    #[test]
    fn record_caps_at_max_entries_keeping_newest() {
        let mut store = HistoryStore::new();
        for i in 0..(MAX_ENTRIES + 25) {
            store.record(sample(&format!("track-{i}"), 10_000 + i as u64));
        }
        assert_eq!(store.len(), MAX_ENTRIES);
        assert_eq!(store.entries()[0].id, format!("track-{}", MAX_ENTRIES + 24));
        assert_eq!(store.entries()[MAX_ENTRIES - 1].id, "track-25");
    }

    #[test]
    fn grouped_by_day_labels_today_yesterday_and_iso_dates() {
        // 2026-01-01 12:00:00 UTC = 1767268800 (20454 days * 86400 + 43200)
        assert_eq!(days_to_ymd(0), (1970, 1, 1));
        assert_eq!(days_to_ymd(19_782), (2024, 2, 29)); // leap day
        assert_eq!(days_to_ymd(20_453), (2025, 12, 31));
        assert_eq!(days_to_ymd(20_454), (2026, 1, 1));

        let now = 20_454 * SECS_PER_DAY + 43_200; // 2026-01-01 12:00 UTC
        let mut store = HistoryStore::new();
        store.record(sample("old", 19_782 * SECS_PER_DAY + 100)); // 2024-02-29
        store.record(sample("yest", 20_453 * SECS_PER_DAY + 50_000)); // 2025-12-31
        store.record(sample("today-1", 20_454 * SECS_PER_DAY + 10)); // 2026-01-01
        store.record(sample("today-2", 20_454 * SECS_PER_DAY + 3_600)); // 2026-01-01

        let groups = store.grouped_by_day(now);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].0, "Today");
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[0].1[0].id, "today-2");
        assert_eq!(groups[0].1[1].id, "today-1");
        assert_eq!(groups[1].0, "Yesterday");
        assert_eq!(groups[1].1[0].id, "yest");
        assert_eq!(groups[2].0, "2024-02-29");
        assert_eq!(groups[2].1[0].id, "old");
    }

    #[test]
    fn save_and_load_roundtrip_and_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");

        // Missing file returns empty store.
        assert!(HistoryStore::load_from(&path).is_empty());

        let mut store = HistoryStore::new();
        store.record(sample("first", 1_700_000_000));
        store.record(sample("second", 1_700_000_120));
        store.save_to(&path).unwrap();

        let loaded = HistoryStore::load_from(&path);
        assert_eq!(loaded, store);

        // Поврежденный файл нельзя заменить пустым снимком.
        fs::write(&path, b"{not valid json").unwrap();
        let malformed = HistoryStore::load_from(&path);
        assert!(malformed.is_empty());
        assert_eq!(malformed.load_issue(), Some(HistoryLoadIssue::Unreadable));
        assert!(malformed.save_to(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{not valid json");
    }

    #[test]
    fn oversized_history_write_preserves_previous_snapshot_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let mut history = HistoryStore::new();
        history.record(sample("saved", 100));
        let size = serde_json::to_vec(&history).unwrap().len() as u64;
        history.save_with_limit(&path, size).unwrap();
        let original = fs::read(&path).unwrap();
        let mut next = history.clone();
        next.record(sample("second", 200));
        assert!(next.save_with_limit(&path, size).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        let restarted = HistoryStore::load_with_limit(&path, size);
        assert_eq!(restarted, history);
        assert_eq!(restarted.load_issue(), None);
    }

    #[test]
    fn oversized_saved_file_is_protected_until_explicit_clear() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let mut legacy = HistoryStore::new();
        let mut entry = sample("legacy", 100);
        entry.title = "x".repeat(512);
        legacy.record(entry);
        legacy.save_to(&path).unwrap();
        let original = fs::read(&path).unwrap();
        let limit = original.len() as u64 - 1;
        let mut restarted = HistoryStore::load_with_limit(&path, limit);
        assert_eq!(restarted.load_issue(), Some(HistoryLoadIssue::TooLarge));
        restarted.record(sample("new", 200));
        assert!(restarted.save_to(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(HistoryStore::load_from(&path), legacy);

        restarted.clear();
        restarted.save_with_limit(&path, limit).unwrap();
        let cleared = HistoryStore::load_with_limit(&path, limit);
        assert!(cleared.is_empty());
        assert_eq!(cleared.load_issue(), None);
    }

    #[test]
    fn retention_is_opt_in_and_clear_survives_electron_auto_import() {
        let mut policy: Privacy = serde_json::from_str("{}").unwrap();
        let now = 1_800_000_000;
        assert!(policy.accepts_import(1, now));
        for (interval, days) in [(Retention::Weekly, 7), (Retention::Monthly, 30), (Retention::Yearly, 365)] {
            policy.retention = interval;
            let limit = now - days * SECS_PER_DAY;
            assert_eq!(policy.cutoff(now), Some(limit));
            assert!(!policy.accepts_import(limit, now));
            assert!(policy.accepts_import(limit + 1, now));
            let mut store = HistoryStore::new();
            for offset in 0..=1 {
                store.record(HistoryEntry {
                    info: PlayInfo::default(),
                    id: offset.to_string(), title: String::new(), artist: String::new(),
                    artwork: None, duration: None, played_at_secs: limit + offset, source: None,
                });
            }
            assert_eq!(store.expire(policy, now), 1);
            assert_eq!(store.entries()[0].played_at_secs, limit + 1);
        }
        let dir = tempfile::tempdir().unwrap();
        let mut store = load_sql(dir.path()).unwrap();
        store.record(sample("kept", 1));
        assert_eq!(store.expire_and_save(policy, now, Some(dir.path())).unwrap(), 1);
        store.clear();
        let at = store.cleared_at.unwrap();
        store.save_sql(dir.path()).unwrap();
        let mut restored = load_sql(dir.path()).unwrap();
        assert_eq!(restored.merge_entries(vec![sample("old", at), sample("fresh", at + 1)]), (1, true));
        assert_eq!(restored.entries()[0].id, "fresh");
        policy.history = false;
        assert_eq!(policy.cutoff(now), None);
        assert!(!policy.accepts_import(now, now));
    }

    #[test]
    fn remove_and_clear_work_safely() {
        let mut store = HistoryStore::new();
        store.record(sample("one", 100));
        store.record(sample("two", 200));
        store.record(sample("three", 300));

        let selected = store.entries()[1].key();
        assert_eq!(store.remove_key(selected), Some(1));
        assert_eq!(store.remove_key(selected), None);
        assert_eq!(store.entries().iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["three", "one"]);

        store.clear();
        assert!(store.is_empty());
        assert_eq!(store.remove_key(selected), None);
    }

    #[test]
    fn history_selection_distinguishes_identical_loaded_rows_after_enrichment_and_insert() {
        let entry = sample("same", 123);
        let mut store: HistoryStore = serde_json::from_value(serde_json::json!({
            "entries": [entry.clone(), entry],
        })).unwrap();
        let selected = store.entries()[0].key();
        let sibling = store.entries()[1].key();
        assert_ne!(selected, sibling);

        let snapshot = store.clone();
        assert_eq!(store.advance_listening(7, "same", selected), Some((0, 7)));
        assert_eq!(store.entries()[0].key(), selected);
        assert!(store.record(sample("inserted", 456)));
        assert_eq!(store.remove_key(selected), Some(1));
        assert_eq!(store.entries()[1].key(), sibling);
        assert_eq!(store.entries()[1].info.listened_seconds, 0);
        assert_eq!(store.remove_key(selected), None);
        assert_eq!(snapshot.entries().len(), 2);
    }

    #[test]
    fn listening_follows_the_selected_key_after_merge_and_stops_after_remove_or_clear() {
        let entry = sample("same", 123);
        let mut store: HistoryStore = serde_json::from_value(serde_json::json!({
            "entries": [entry.clone(), entry],
        })).unwrap();
        let selected = store.entries()[0].key();
        let sibling = store.entries()[1].key();
        assert_eq!(store.merge_entries(vec![sample("newer", 900), sample("older", 20)]), (2, true));
        assert_eq!(store.advance_listening(5, "same", selected), Some((1, 5)));
        assert_eq!(store.entries()[2].key(), sibling);
        assert_eq!(store.entries()[2].info.listened_seconds, 0);
        assert_eq!(store.remove_key(selected), Some(1));
        assert_eq!(store.advance_listening(9, "same", selected), None);
        assert_eq!(store.entries()[1].info.listened_seconds, 0);

        store.clear();
        assert!(store.record(sample("same", 123)));
        let replacement = store.entries()[0].key();
        assert_ne!(replacement, sibling);
        assert_eq!(store.advance_listening(5, "same", sibling), None);
        assert_eq!(store.advance_listening(3, "same", replacement), Some((0, 3)));
    }

    #[test]
    fn merge_entries_dedups_sorts_newest_first_and_returns_added_count() {
        let mut store = HistoryStore::new();
        store.record(sample("a", 200));
        store.record(sample("b", 100));

        let added = store.merge_entries(vec![
            sample("a", 200), // duplicate of existing
            sample("c", 300), // newest
            sample("c", 300), // duplicate within incoming
            sample("a", 150), // same id, different timestamp -> kept
            sample("d", 50),  // oldest
        ]);

        assert_eq!(added, (3, true));
        let got: Vec<(&str, u64)> = store
            .entries()
            .iter()
            .map(|e| (e.id.as_str(), e.played_at_secs))
            .collect();
        assert_eq!(
            got,
            vec![("c", 300), ("a", 200), ("a", 150), ("b", 100), ("d", 50)]
        );

        let readded = store.merge_entries(vec![sample("c", 300), sample("b", 100)]);
        assert_eq!(readded, (0, false));
        assert_eq!(store.len(), 5);
    }
}
