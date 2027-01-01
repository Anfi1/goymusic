use crate::catalog::{self, LikedPageRead, PlaylistPage};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 32 * 1024 * 1024;
const RECHECK_SECS: u64 = 15 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    total: Option<usize>,
    unavailable: usize,
    continued: bool,
    rows: Vec<String>,
    targets: Vec<String>,
}

impl Head {
    pub fn added_prefix(&self, before: &Self) -> &[String] {
        let Some(n) = self.total.zip(before.total).and_then(|(a,b)| a.checked_sub(b)) else { return &[]; };
        if n == 0 || n >= self.rows.len() || before.rows.is_empty() || self.unavailable != before.unavailable {
            return &[];
        }
        let overlap = before.rows.len().min(self.rows.len() - n);
        if self.rows[n..n + overlap] != before.rows[..overlap] { return &[]; }
        &self.rows[..n]
    }

    pub fn from(read: &LikedPageRead) -> Self {
        Self {
            total: read.reported,
            unavailable: read.page.unavailable_count,
            continued: read.page.continuation.is_some(),
            rows: read.page.tracks.iter().map(|row| row.track.id.clone()).collect(),
            targets: read.targets.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stamp {
    pub head: Head,
    pub checked: u64,
    pub count: usize,
}

impl Stamp {
    pub fn matches(&self, head: &Head, count: usize, now: u64) -> bool {
        self.head == *head && self.count == count
            && now.checked_sub(self.checked).is_some_and(|age| age < RECHECK_SECS)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Progress {
    #[serde(default)]
    pub native_browse: bool,
    pub cursor: String,
    pub pages: usize,
    pub targets: Vec<String>,
    pub rpc_rows: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub authoritative: bool,
    pub page: PlaylistPage,
    pub stamp: Option<Stamp>,
    pub progress: Option<Progress>,
    #[serde(skip)]
    pub aliases: Vec<(String, String)>,
    #[serde(skip)]
    pub dates: HashMap<String, u64>,
}

#[derive(Clone, Debug)]
pub struct Files {
    pub complete: PathBuf,
    pub partial: PathBuf,
}

impl Files {
    pub fn for_account(channel: &str) -> Option<Self> {
        if !catalog::youtube_channel_id(channel) { return None; }
        let root = crate::liked_cache_path()?.parent()?.join("youtube-library");
        // NTFS нечувствительна к регистру, а идентификаторы каналов различают регистр.
        let key: String = channel.bytes().map(|b| format!("{b:02x}")).collect();
        Some(Self { complete: root.join(format!("{key}.json")), partial: root.join(format!("{key}.pending")) })
    }
}

fn read_legacy(path: &Path) -> Option<Saved> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_BYTES { return None; }
    let saved: Saved = serde_json::from_reader(BufReader::new(file)).ok()?;
    if !matches!(saved.page.id.as_str(), "LM" | "VLLM")
        || saved.page.tracks.iter().any(|row| !catalog::youtube_video_id(&row.track.id))
        || saved.stamp.as_ref().is_some_and(|s| s.count != saved.page.tracks.len())
        || saved.progress.as_ref().is_some_and(|p| p.cursor.is_empty() || p.pages > crate::MAX_LIKED_CONTINUATIONS)
    {
        return None;
    }
    Some(saved)
}

use crate::library_db::{err, open};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

fn database(root: &Path) -> io::Result<Connection> {
    let db = open(root)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS yt_collections (
        collection TEXT PRIMARY KEY, present INTEGER NOT NULL, row_count INTEGER NOT NULL, metadata TEXT);
        CREATE TABLE IF NOT EXISTS yt_likes (
        collection TEXT NOT NULL REFERENCES yt_collections(collection) ON DELETE CASCADE,
        position INTEGER NOT NULL, track_id TEXT NOT NULL, title TEXT NOT NULL, artist TEXT NOT NULL,
        metadata TEXT NOT NULL, PRIMARY KEY(collection, position)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS yt_track_id ON yt_likes(track_id);
        CREATE TABLE IF NOT EXISTS yt_like_targets (
            collection TEXT NOT NULL REFERENCES yt_collections(collection) ON DELETE CASCADE,
            playback TEXT NOT NULL, target TEXT NOT NULL,
            PRIMARY KEY(collection,playback,target)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS yt_like_dates (
            collection TEXT NOT NULL REFERENCES yt_collections(collection) ON DELETE CASCADE,
            track_id TEXT NOT NULL, liked_at_ms INTEGER NOT NULL CHECK(liked_at_ms > 0),
            PRIMARY KEY(collection,track_id)) WITHOUT ROWID;").map_err(err)?;
    Ok(db)
}

fn location(path: &Path) -> io::Result<(&Path, &str)> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let root = if parent.ends_with("youtube-library") { parent.parent().ok_or(io::ErrorKind::InvalidInput)? } else { parent };
    Ok((root, path.file_name().and_then(|v| v.to_str()).ok_or(io::ErrorKind::InvalidInput)?))
}

fn put(tx: &Connection, key: &str, mut header: Saved) -> io::Result<()> {
    let tracks = std::mem::take(&mut header.page.tracks);
    let count = tracks.len();
    tx.execute("INSERT INTO yt_collections VALUES(?1,1,?2,?3)
        ON CONFLICT(collection) DO UPDATE SET present=1,row_count=excluded.row_count,metadata=excluded.metadata",
        params![key, count, serde_json::to_string(&header)?]).map_err(err)?;
    tx.execute("DELETE FROM yt_like_targets WHERE collection=?", [key]).map_err(err)?;
    store_targets(tx, key, &header.aliases)?;
    tx.execute("DELETE FROM yt_like_dates WHERE collection=?", [key]).map_err(err)?;
    if header.progress.is_none() {
        store_dates(tx, key, &header.dates)?;
    }
    store_tracks(tx, key, 0, &tracks)?;
    tx.execute("DELETE FROM yt_likes WHERE collection=? AND position>=?", params![key,count]).map_err(err)?;
    Ok(())
}

fn store_dates(tx: &Connection, key: &str, dates: &HashMap<String, u64>) -> io::Result<()> {
    let mut add = tx.prepare("INSERT INTO yt_like_dates(collection,track_id,liked_at_ms) VALUES(?,?,?)").map_err(err)?;
    for (id, liked_at_ms) in dates {
        if !catalog::youtube_video_id(id) {
            return Err(err("Invalid YouTube date identifier"));
        }
        add.execute(params![key, id, liked_at_ms]).map_err(err)?;
    }
    Ok(())
}

fn store_targets(tx: &Connection, key: &str, pairs: &[(String,String)]) -> io::Result<()> {
    let mut add = tx.prepare("INSERT OR IGNORE INTO yt_like_targets VALUES(?,?,?)").map_err(err)?;
    for (playback,target) in pairs {
        if !catalog::youtube_video_id(playback) || !catalog::youtube_video_id(target) {
            return Err(err("Invalid YouTube rating identifier"));
        }
        add.execute(params![key,playback,target]).map_err(err)?;
    }
    Ok(())
}

fn store_tracks(tx: &Connection, key: &str, offset: usize, tracks: &[catalog::EntityTrack]) -> io::Result<()> {
    let mut add = tx.prepare("INSERT INTO yt_likes VALUES(?1,?2,?3,?4,?5,?6)
        ON CONFLICT(collection,position) DO UPDATE SET track_id=excluded.track_id,title=excluded.title,
        artist=excluded.artist,metadata=excluded.metadata WHERE yt_likes.metadata<>excluded.metadata").map_err(err)?;
    let mut buffer = Vec::new();
    for (pos, row) in tracks.iter().enumerate() {
        if !catalog::youtube_video_id(&row.track.id) || row.track.local.is_some() {
            return Err(err("Invalid YouTube row"));
        }
        buffer.clear();
        serde_json::to_writer(&mut buffer, row)?;
        let metadata = std::str::from_utf8(&buffer).map_err(err)?;
        add.execute(params![key, offset + pos, row.track.id, row.track.title, row.track.artist, metadata]).map_err(err)?;
    }
    Ok(())
}

pub struct PageDelta {
    pub previous_cursor: String,
    pub start: usize,
    pub rows: Vec<catalog::EntityTrack>,
    pub pairs: Vec<(String, String)>,
    pub cursor: String,
    pub unavailable: usize,
    pub rpc_rows: usize,
    pub pages: usize,
    pub checked: u64,
}

pub fn append(path: &Path, delta: PageDelta) -> io::Result<()> {
    let (root,key) = location(path)?;
    let mut db = database(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    let (offset, metadata): (usize,String) = tx.query_row(
        "SELECT row_count,metadata FROM yt_collections WHERE collection=? AND present=1",
        [key], |r| Ok((r.get(0)?,r.get(1)?))).map_err(err)?;
    let mut saved: Saved = serde_json::from_str(&metadata)?;
    let progress = saved.progress.as_mut().ok_or_else(|| err("Missing YouTube progress"))?;
    let stamp = saved.stamp.as_mut().ok_or_else(|| err("Missing YouTube stamp"))?;
    if offset != delta.start || progress.cursor != delta.previous_cursor || progress.pages + 1 != delta.pages {
        return Err(err("Out of order YouTube checkpoint"));
    }
    let count = offset + delta.rows.len();
    store_tracks(&tx, key, offset, &delta.rows)?;
    store_targets(&tx, key, &delta.pairs)?;
    progress.cursor = delta.cursor;
    progress.pages = delta.pages;
    progress.rpc_rows = delta.rpc_rows;
    stamp.count = count;
    stamp.checked = delta.checked;
    saved.page.unavailable_count = delta.unavailable;
    tx.execute("UPDATE yt_collections SET row_count=?,metadata=? WHERE collection=?",
        params![count,serde_json::to_string(&saved)?,key]).map_err(err)?;
    tx.commit().map_err(err)
}

fn import_one(db: &mut Connection, path: &Path, key: &str) -> io::Result<()> {
    if !path.try_exists()? { return Ok(()); }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    if tx.query_row("SELECT 1 FROM yt_collections WHERE collection=?", [key], |_| Ok(())).optional().map_err(err)?.is_none() {
        let saved = read_legacy(path).ok_or_else(|| err("Cannot import YouTube library"))?;
        put(&tx, key, saved)?;
    }
    tx.commit().map_err(err)
}

pub(crate) fn migrate_sql(root: &Path) -> io::Result<()> {
    let dir = root.join("youtube-library");
    let mut db = database(root)?;
    if !dir.try_exists()? { return Ok(()); }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if matches!(path.extension().and_then(|ext| ext.to_str()), Some("json" | "pending")) {
            import_one(&mut db, &path, location(&path)?.1)?;
        }
    }
    Ok(())
}

pub fn read_sql(path: &Path) -> io::Result<Option<Saved>> {
    let (root, key) = location(path)?;
    let mut db = database(root)?;
    import_one(&mut db, path, key)?;
    let tx = db.transaction().map_err(err)?;
    let Some((count, header)) = tx.query_row(
        "SELECT row_count, metadata FROM yt_collections WHERE collection=? AND present=1",
        [key], |r| Ok((r.get::<_,usize>(0)?,r.get::<_,String>(1)?))).optional().map_err(err)? else {return Ok(None)};
    let mut saved: Saved = serde_json::from_str(&header)?;
    if saved.progress.is_none() {
        let mut query = tx.prepare("SELECT track_id,liked_at_ms FROM yt_like_dates WHERE collection=?").map_err(err)?;
        let dates = query.query_map([key], |r| Ok((r.get::<_,String>(0)?, r.get::<_,u64>(1)?))).map_err(err)?;
        saved.dates = dates.collect::<rusqlite::Result<_>>().map_err(err)?;
    }
    let mut links = tx.prepare("SELECT playback,target FROM yt_like_targets WHERE collection=?").map_err(err)?;
    let pairs = links.query_map([key], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?))).map_err(err)?;
    for pair in pairs {
        let (playback, target) = pair.map_err(err)?;
        if let Some(progress) = saved.progress.as_mut() { progress.targets.push(target.clone()); }
        if playback != target { saved.aliases.push((playback, target)); }
    }
    saved.page.tracks.reserve(count.min(8192));
    let mut query = tx.prepare("SELECT position,track_id,metadata FROM yt_likes WHERE collection=? ORDER BY position").map_err(err)?;
    let mut rows = query.query([key]).map_err(err)?;
    while let Some(row) = rows.next().map_err(err)? {
        let item: catalog::EntityTrack = serde_json::from_str(row.get_ref(2).map_err(err)?.as_str().map_err(err)?)?;
        if row.get::<_, usize>(0).map_err(err)? != saved.page.tracks.len()
            || row.get_ref(1).map_err(err)?.as_str().map_err(err)? != item.track.id
            || !catalog::youtube_video_id(&item.track.id) { return Err(err("Invalid YouTube row")); }
        saved.page.tracks.push(item);
    }
    if saved.page.tracks.len() != count { return Err(err("Incomplete YouTube library")); }
    Ok(Some(saved))
}

#[cfg(test)]
pub fn read(path: &Path) -> Option<Saved> {
    read_sql(path).ok().flatten()
}

pub fn commit(files: &Files, saved: Saved, ids: Option<&std::collections::HashSet<String>>) -> io::Result<()> {
    let (root, key) = location(&files.complete)?;
    let mut db = database(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    put(&tx, key, saved)?;
    if let Some(ids) = ids { crate::library_db::replace_ids(&tx, ids, false)?; }
    tx.execute("INSERT OR REPLACE INTO yt_collections VALUES(?,0,0,NULL)", [location(&files.partial)?.1]).map_err(err)?;
    tx.commit().map_err(err)
}

pub fn store_import(path: &Path, page: std::sync::Arc<catalog::PlaylistPage>, dates: HashMap<String, u64>) -> io::Result<()> {
    let (root,key) = location(path)?;
    let mut db = database(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM yt_collections WHERE collection=? AND present=1)",
        [key], |r| r.get::<_,bool>(0)).map_err(err)? {
        let mut insert = tx.prepare("INSERT OR IGNORE INTO yt_like_dates(collection, track_id, liked_at_ms)
            SELECT ?1,?2,?3 WHERE EXISTS (SELECT 1 FROM yt_likes WHERE collection=?1 AND track_id=?2)").map_err(err)?;
        for (id, at) in dates { insert.execute(params![key,id,at]).map_err(err)?; }
    } else if !page.tracks.is_empty() {
        put(&tx, key, Saved { authoritative: false, dates, aliases: Vec::new(),
            page: std::sync::Arc::unwrap_or_clone(page), stamp: None, progress: None })?;
    }
    tx.commit().map_err(err)
}

pub fn write(path: &Path, saved: Saved) -> io::Result<()> {
    let (root,key) = location(path)?;
    let mut db = database(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    put(&tx,key,saved)?;
    tx.commit().map_err(err)
}

pub fn remove(path: &Path) -> io::Result<()> {
    let (root,key) = location(path)?;
    let db = database(root)?;
    // Метка удаления не дает снова импортировать старую копию при перезапуске.
    db.execute("INSERT OR REPLACE INTO yt_collections VALUES(?,0,0,NULL)", [key]).map_err(err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_growing_head_with_the_previous_prefix_dates_new_likes() {
        let head = |ids: &[&str], n| Head::from(&crate::liked_response_fixture(ids, Some("more"), n));
        let old = head(&["testaudioA0", "testaudioA1"], 10);
        let new = head(&["testaudioA2", "testaudioA0", "testaudioA1"], 11);
        assert_eq!(new.added_prefix(&old), ["testaudioA2"]);
        assert!(new.added_prefix(&head(&["testaudioA0"], 11)).is_empty());
        assert!(new.added_prefix(&head(&["testaudioA1"], 10)).is_empty());
    }

    #[test]
    fn electron_dates_survive_an_interrupted_first_sync_without_replacing_existing_dates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.json");
        let page = std::sync::Arc::new(crate::liked_response_fixture(&["testaudioA0", "testaudioA1"], None, 2).page);
        store_import(&path, page.clone(), [("testaudioA0".into(), 500)].into()).unwrap();
        store_import(&path, page, [("testaudioA0".into(), 700), ("testaudioA1".into(), 800)].into()).unwrap();
        let saved = read_sql(&path).unwrap().unwrap();
        assert!(!saved.authoritative);
        assert_eq!(saved.page.tracks.len(), 2);
        assert_eq!(saved.dates["testaudioA0"], 500);
        assert_eq!(saved.dates["testaudioA1"], 800);
    }

    #[test]
    fn delta_requires_contiguous_offset_and_restores_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.pending");
        let first = crate::liked_response_fixture(&["testaudioA0"], Some("second"), 3);
        let head = Head::from(&first);
        write(&path, Saved {
            authoritative: false, page: first.page,
            stamp: Some(Stamp { head, checked: 1, count: 1 }),
            progress: Some(Progress { native_browse: false, cursor: "second".into(), pages: 1, targets: vec![], rpc_rows: 1 }),
            aliases: vec![("testaudioA0".into(),"testaudioA0".into())],
            dates: [("testaudioA0".into(), 500)].into(),
        }).unwrap();
        let next = |start| PageDelta {
            previous_cursor: "second".into(), cursor: "third".into(), start,
            rows: crate::liked_response_fixture(&["testaudioA1"], Some("third"), 3).page.tracks,
            pairs: vec![("testaudioA1".into(),"testaudioB1".into())],
            unavailable: 0, rpc_rows: 2, pages: 2, checked: 2,
        };
        assert!(append(&path, next(0)).is_err());
        assert_eq!(read(&path).unwrap().page.tracks.len(), 1);
        append(&path, next(1)).unwrap();
        assert!(append(&path, next(1)).is_err());
        let restored = read(&path).unwrap();
        assert_eq!(restored.page.tracks.len(), 2);
        assert_eq!(restored.progress.unwrap().targets, ["testaudioA0", "testaudioB1"]);
        assert_eq!(restored.aliases, vec![("testaudioA1".into(), "testaudioB1".into())]);
        assert!(restored.dates.is_empty());
    }

    #[test]
    fn restart_preserves_order_metadata_and_excludes_transient_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mirror");
        let mut readback = crate::liked_response_fixture(&["testaudioB1", "testaudioA0"], Some("not-in-page"), 2);
        readback.page.tracks[0].album = Some("Album".into());
        let head = Head::from(&readback);
        let stamp = Stamp { head: head.clone(), checked: 1, count: 2 };
        assert!(stamp.matches(&head, 2, 900));
        assert!(!stamp.matches(&head, 2, 901));
        assert!(!stamp.matches(&head, 1, 21));
        let mut other = head.clone();
        other.targets.reverse();
        assert!(!stamp.matches(&other, 2, 21));
        let original = Saved {
            authoritative: true, page: readback.page, stamp: Some(stamp), progress: None,
            aliases: Vec::new(), dates: HashMap::new(),
        };
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let saved = read(&path).unwrap();
        assert_eq!(saved.page.tracks[0].track.id, "testaudioB1");
        assert_eq!(saved.page.tracks[0].album.as_deref(), Some("Album"));
        assert!(saved.page.continuation.is_none());
        assert!(!std::fs::read_to_string(&path).unwrap().contains("not-in-page"));
        assert!(Files::for_account("../invalid").is_none());
        remove(&path).unwrap();
        assert!(read(&path).is_none());
        write(&path, original.clone()).unwrap();
        assert_eq!(read(&path).unwrap().page.tracks.len(), 2);
        let files = Files { complete: path.clone(), partial: path.with_extension("pending") };
        write(&files.partial, original.clone()).unwrap();
        let ids = ["testaudioB1".to_owned()].into_iter().collect();
        commit(&files, original.clone(), Some(&ids)).unwrap();
        assert!(read(&files.partial).is_none());
        assert_eq!(crate::library_db::load_ids(location(&path).unwrap().0).unwrap().0, ids);
        let mut bad = original;
        bad.page.tracks[0].track.id.clear();
        assert!(write(&path, bad).is_err());
        assert_eq!(read(&path).unwrap().page.tracks.len(), 2);
    }

    #[test]
    fn dates_are_sql_only_and_replaced_per_collection_with_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.json");
        let second = dir.path().join("second.json");
        let make = |dates| Saved {
            authoritative: true,
            page: crate::liked_response_fixture(&["testaudioA0", "testaudioA1"], None, 2).page,
            stamp: None, progress: None, aliases: Vec::new(), dates,
        };
        let original = [("testaudioA0".into(), 100), ("testaudioA1".into(), 200)].into();
        let snapshot = make(original);
        assert!(serde_json::to_value(&snapshot).unwrap().get("dates").is_none());
        write(&first, snapshot.clone()).unwrap();
        write(&second, snapshot.clone()).unwrap();
        assert_eq!(read(&first).unwrap().dates, snapshot.dates);

        let replacement = make([("testaudioA1".into(), 300)].into());
        write(&first, replacement.clone()).unwrap();
        assert_eq!(read(&first).unwrap().dates, replacement.dates);
        let invalid = make([("testaudioA1".into(), 0)].into());
        assert!(write(&first, invalid).is_err());
        assert_eq!(read(&first).unwrap().dates, replacement.dates);
        remove(&first).unwrap();
        assert!(read(&first).is_none());
        write(&first, make(HashMap::new())).unwrap();
        assert!(read(&first).unwrap().dates.is_empty());
        assert_eq!(read(&second).unwrap().dates, snapshot.dates);
    }
}
