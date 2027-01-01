use super::{catalog, library_db, preferences, qa_driver, yandex_collection, CatalogCall, Deck, EntityTrack,
    Language, LikeStatus, Message, Task};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{atomic::{AtomicU64, Ordering}, Arc};

const MAX_CACHE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct State {
    rows: Vec<EntityTrack>,
    dates: HashMap<String, u64>,
    loaded: bool,
    complete: bool,
    read: Option<CatalogCall>,
    revision: u64,
    pending: HashMap<String, CatalogCall>,
    account: Option<String>,
    cache_opened: bool,
    cache_reading: bool,
    write_revision: Arc<AtomicU64>,
}

#[derive(Clone, Debug)]
pub(super) struct CachedLikes {
    rows: Vec<EntityTrack>,
    dates: HashMap<String, u64>,
    complete: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
struct CacheFile {
    account: String,
    complete: bool,
    tracks: Vec<CachedTrack>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
struct CachedTrack {
    id: String,
    title: String,
    artist: String,
    album: Option<String>,
    album_id: Option<String>,
    artists: Vec<Option<String>>,
    artist_ids: Vec<Option<String>>,
    artwork: Option<String>,
    duration: Option<String>,
    available: Option<bool>,
    #[serde(default)]
    liked_at_ms: Option<u64>,
}

fn cache_artwork(value: &str) -> Option<String> {
    let mut url = url::Url::parse(value).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
        || !matches!(url.host_str(), Some("avatars.mds.yandex.net" | "avatars.yandex.net"))
        || !url.path().starts_with("/get-music-content/")
    {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

fn cache_entity_id(id: &str) -> Option<String> {
    yandex_collection::track_id(id).and_then(catalog::yandex_entity_id)
}

impl CachedTrack {
    fn from_row(row: &EntityTrack, liked_at_ms: Option<u64>) -> Option<Self> {
        let track = &row.track;
        Some(Self {
            id: yandex_collection::track_id(&track.id)?.to_owned(),
            title: track.title.clone(), artist: track.artist.clone(), album: row.album.clone(),
            album_id: row.album_id.as_deref().and_then(cache_entity_id), artists: row.artists.clone(),
            artist_ids: row.artist_ids.iter().map(|id| id.as_deref().and_then(cache_entity_id)).collect(),
            artwork: track.artwork.as_deref().and_then(cache_artwork),
            duration: row.duration.clone(), available: row.is_available,
            liked_at_ms: liked_at_ms.filter(|&ms| ms > 0),
        })
    }

    fn into_row(self) -> Option<EntityTrack> {
        let mut track = catalog::Track::from_saved_catalog(catalog::yandex_entity_id(&self.id)?, self.title, self.artist);
        track.album = self.album.clone();
        track.artwork = self.artwork.as_deref().and_then(cache_artwork);
        track.duration = self.duration.clone();
        Some(EntityTrack::new(catalog::EntityTrackData {
            track, album: self.album, album_id: self.album_id.as_deref().and_then(cache_entity_id),
            artists: self.artists, duration: self.duration,
            artist_ids: self.artist_ids.into_iter().map(|id| id.as_deref().and_then(cache_entity_id)).collect(),
            playlist_id: None, audio_playlist_id: None, views: None, is_popular: false,
            like_status: None, is_available: self.available,
        }))
    }
}

fn open(root: &Path) -> io::Result<Connection> {
    let db = library_db::open(root)?;
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS ya_likes_meta (
            account TEXT PRIMARY KEY NOT NULL,
            complete INTEGER NOT NULL CHECK (complete IN (0, 1))
        );
        CREATE TABLE IF NOT EXISTS ya_likes (
            account TEXT NOT NULL REFERENCES ya_likes_meta(account) ON DELETE CASCADE,
            position INTEGER NOT NULL CHECK (position >= 0),
            track_id TEXT NOT NULL,
            title TEXT NOT NULL,
            artist TEXT NOT NULL,
            album TEXT,
            album_id TEXT,
            artists TEXT NOT NULL,
            artist_ids TEXT NOT NULL,
            artwork TEXT,
            duration TEXT,
            available INTEGER CHECK (available IN (0, 1)),
            liked_at_ms INTEGER,
            PRIMARY KEY (account, position)
        ) WITHOUT ROWID;
    ").map_err(library_db::err)?;
    let has_liked_at = {
        let mut stmt = db.prepare("PRAGMA table_info(ya_likes)").map_err(library_db::err)?;
        let mut cols = stmt.query([]).map_err(library_db::err)?;
        let mut found = false;
        while let Some(col) = cols.next().map_err(library_db::err)? {
            if col.get::<_, String>(1).map_err(library_db::err)? == "liked_at_ms" {
                found = true;
                break;
            }
        }
        found
    };
    if !has_liked_at {
        db.execute("ALTER TABLE ya_likes ADD COLUMN liked_at_ms INTEGER", [])
            .map_err(library_db::err)?;
    }
    Ok(db)
}

fn completeness(db: &Connection, account: &str) -> io::Result<Option<bool>> {
    db.query_row("SELECT complete FROM ya_likes_meta WHERE account = ?1", [account], |row| row.get(0))
        .optional().map_err(library_db::err)
}

fn replace_snapshot(db: &Transaction<'_>, snapshot: &CacheFile) -> io::Result<()> {
    db.execute("INSERT INTO ya_likes_meta (account, complete) VALUES (?1, ?2)
        ON CONFLICT(account) DO UPDATE SET complete = excluded.complete", params![snapshot.account, snapshot.complete])
        .map_err(library_db::err)?;
    db.execute("DELETE FROM ya_likes WHERE account = ?1", [&snapshot.account]).map_err(library_db::err)?;
    let mut insert = db.prepare("INSERT INTO ya_likes
        (account, position, track_id, title, artist, album, album_id, artists, artist_ids, artwork, duration, available, liked_at_ms)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)").map_err(library_db::err)?;
    for (position, track) in snapshot.tracks.iter().enumerate() {
        let artists = serde_json::to_string(&track.artists).map_err(library_db::err)?;
        let artist_ids = serde_json::to_string(&track.artist_ids).map_err(library_db::err)?;
        let position = i64::try_from(position).map_err(library_db::err)?;
        let liked_at_ms = track.liked_at_ms.filter(|&ms| ms > 0).and_then(|ms| i64::try_from(ms).ok());
        insert.execute(params![snapshot.account, position, track.id, track.title, track.artist, track.album,
            track.album_id, artists, artist_ids, track.artwork, track.duration, track.available, liked_at_ms]).map_err(library_db::err)?;
    }
    Ok(())
}

fn read_legacy(root: &Path, account: &str) -> io::Result<Option<CacheFile>> {
    for (extension, complete) in [("json", true), ("partial.json", false)] {
        let path = root.join(format!("yandex-likes-{account}.{extension}"));
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if file.metadata()?.len() > MAX_CACHE_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Yandex likes snapshot too large"));
        }
        let mut cache: CacheFile = serde_json::from_reader(BufReader::new(file).take(MAX_CACHE_BYTES))?;
        if cache.account != account || cache.complete != complete
            || cache.tracks.iter().any(|track| catalog::yandex_numeric_id(&track.id).is_none())
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid Yandex likes snapshot"));
        }
        for track in &mut cache.tracks {
            track.artwork = track.artwork.as_deref().and_then(cache_artwork);
        }
        return Ok(Some(cache));
    }
    Ok(None)
}

fn import_account(db: &Transaction<'_>, root: &Path, account: &str) -> io::Result<()> {
    // Метаданные сохраняются и для пустого списка, чтобы старый JSON не вернул удаленные лайки.
    if completeness(db, account)?.is_none() {
        if let Some(snapshot) = read_legacy(root, account)? {
            replace_snapshot(db, &snapshot)?;
        }
    }
    Ok(())
}

pub(crate) fn migrate_sql(root: &Path) -> io::Result<()> {
    let mut db = open(root)?;
    let mut accounts = BTreeSet::new();
    for entry in std::fs::read_dir(root)? {
        let name = entry?.file_name();
        let account = name.to_str().and_then(|name| name.strip_prefix("yandex-likes-"))
            .and_then(|name| name.strip_suffix(".partial.json").or_else(|| name.strip_suffix(".json")))
            .and_then(catalog::yandex_numeric_id);
        if let Some(account) = account { accounts.insert(account.to_owned()); }
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(library_db::err)?;
    for account in accounts { import_account(&tx, root, &account)?; }
    tx.commit().map_err(library_db::err)
}

fn read_cache(root: &Path, account: &str) -> io::Result<Option<CachedLikes>> {
    let mut db = open(root)?;
    if completeness(&db, account)?.is_none() {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(library_db::err)?;
        import_account(&tx, root, account)?;
        tx.commit().map_err(library_db::err)?;
    }
    let tx = db.transaction().map_err(library_db::err)?;
    let Some(complete) = completeness(&tx, account)? else { return Ok(None); };
    let mut select = tx.prepare("SELECT track_id, title, artist, album, album_id, artists, artist_ids,
        artwork, duration, available, liked_at_ms FROM ya_likes WHERE account = ?1 ORDER BY position").map_err(library_db::err)?;
    let mut rows = Vec::new();
    let mut dates = HashMap::new();
    let mut query = select.query([account]).map_err(library_db::err)?;
    while let Some(row) = query.next().map_err(library_db::err)? {
        let read = || -> rusqlite::Result<_> {
            let liked_at_ms = row.get::<_, Option<i64>>(10)?.and_then(|ms| u64::try_from(ms).ok()).filter(|&ms| ms > 0);
            Ok((CachedTrack {
                id: row.get(0)?, title: row.get(1)?, artist: row.get(2)?, album: row.get(3)?, album_id: row.get(4)?,
                artists: Vec::new(), artist_ids: Vec::new(), artwork: row.get(7)?, duration: row.get(8)?, available: row.get(9)?,
                liked_at_ms,
            }, row.get::<_, String>(5)?, row.get::<_, String>(6)?))
        };
        let (mut track, artists, artist_ids) = read().map_err(library_db::err)?;
        track.artists = serde_json::from_str(&artists)?;
        track.artist_ids = serde_json::from_str(&artist_ids)?;
        if let Some(ms) = track.liked_at_ms {
            dates.insert(format!("yandex:{}", track.id), ms);
        }
        rows.push(track.into_row().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid Yandex likes row"))?);
    }
    Ok(Some(CachedLikes { rows, dates, complete }))
}

fn write_cache(root: &Path, snapshot: &CacheFile, current: &AtomicU64, revision: u64) -> io::Result<()> {
    if current.load(Ordering::Acquire) != revision { return Ok(()); }
    let mut db = open(root)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(library_db::err)?;
    // Проверка после блокировки записи не дает старой задаче затереть уже сохраненный снимок.
    if current.load(Ordering::Acquire) != revision { return Ok(()); }
    import_account(&tx, root, &snapshot.account)?;
    if snapshot.complete || completeness(&tx, &snapshot.account)? != Some(true) {
        replace_snapshot(&tx, snapshot)?;
    }
    tx.commit().map_err(library_db::err)
}

impl State {
    fn cache_location(&self) -> Option<(String, PathBuf)> {
        let account = self.account.as_ref()?;
        let profile = preferences::equalizer_path()?;
        catalog::yandex_numeric_id(account)?;
        Some((account.clone(), profile.parent()?.to_owned()))
    }

    fn apply_remote(&mut self, snapshot: catalog::YandexLikes) -> bool {
        if snapshot.account_id != self.account { return false; }
        self.loaded = true;
        if !snapshot.complete && (self.complete || snapshot.tracks.is_empty()) { return false; }
        let mut ids = HashSet::new();
        self.rows = snapshot.tracks.into_iter().filter(|row| yandex_collection::track_id(&row.track.id)
            .is_some_and(|id| ids.insert(id.to_owned()))).collect();
        let mut merged = HashMap::with_capacity(self.rows.len());
        for row in &self.rows {
            if let Some(num) = yandex_collection::track_id(&row.track.id) {
                let key = format!("yandex:{num}");
                if let Some(&ms) = snapshot.dates.get(&key).or_else(|| self.dates.get(&key)).filter(|&&ms| ms > 0) {
                    merged.insert(key, ms);
                }
            }
        }
        self.dates = merged;
        self.complete = snapshot.complete;
        true
    }
}

impl Deck {
    pub(super) fn set_yandex_likes_account(&mut self, account: Option<String>) {
        if self.yandex_likes.account != account {
            self.reset_yandex_likes();
            self.yandex_likes.account = account;
        }
    }

    pub(super) fn sync_yandex_likes(&mut self) {
        let empty = HashMap::new();
        let (rows, dates) = if self.yandex_ready() {
            (self.yandex_likes.rows.as_slice(), &self.yandex_likes.dates)
        } else {
            (&[][..], &empty)
        };
        self.liked_index.hydrate_yandex(rows);
        self.entity.set_yandex_likes(rows, dates);
        self.entity.sync_artist_likes(&self.liked_index);
    }

    pub(super) fn merge_electron_yandex_like_dates(&mut self, dates: &HashMap<String, u64>) {
        let mut changed = false;
        for (id, &ms) in dates {
            if ms > 0 {
                if let std::collections::hash_map::Entry::Vacant(slot) = self.yandex_likes.dates.entry(id.clone()) {
                    slot.insert(ms);
                    changed = true;
                }
            }
        }
        self.entity.merge_yandex_like_dates(dates);
        if changed && self.yandex_ready() {
            self.sync_yandex_likes();
        }
    }

    pub(super) fn reset_yandex_likes(&mut self) {
        self.yandex_likes.revision = self.yandex_likes.revision.wrapping_add(1);
        if let Some(call) = self.yandex_likes.read.take() { call.cancel(); }
        for (_, call) in self.yandex_likes.pending.drain() { call.cancel(); }
        self.yandex_likes.rows = Vec::new();
        self.yandex_likes.dates.clear();
        self.yandex_likes.loaded = false;
        self.yandex_likes.complete = false;
        self.yandex_likes.cache_opened = false;
        self.yandex_likes.cache_reading = false;
        self.sync_yandex_likes();
    }

    pub(super) fn refresh_yandex_likes(&mut self, force: bool) -> Task<Message> {
        if !self.yandex_ready() || self.yandex_updating || qa_driver::live_soundcloud() { return Task::none(); }
        let state = &mut self.yandex_likes;
        if state.cache_reading || state.read.is_some() || !state.pending.is_empty() || (state.loaded && !force) {
            return Task::none();
        }
        state.revision = state.revision.wrapping_add(1);
        let revision = state.revision;
        if !state.cache_opened {
            state.cache_opened = true;
            if let Some((account, path)) = state.cache_location() {
                state.cache_reading = true;
                return Task::perform(async move {
                    tokio::task::spawn_blocking(move || read_cache(&path, &account).ok().flatten())
                        .await.ok().flatten()
                }, move |cache| Message::YandexLikesCacheLoaded(revision, cache));
            }
        }
        let call = CatalogCall::new();
        state.read = Some(call.clone());
        Task::perform(async move {
            tokio::task::spawn_blocking(move || catalog::yandex_liked_tracks(call))
                .await.map_err(|error| error.to_string())?
        }, move |result| Message::YandexLikesLoaded(revision, result))
    }

    pub(super) fn yandex_likes_cache_loaded(&mut self, revision: u64, cache: Option<CachedLikes>) -> Task<Message> {
        if revision != self.yandex_likes.revision || !self.yandex_likes.cache_reading { return Task::none(); }
        self.yandex_likes.cache_reading = false;
        let artwork = if let Some(cache) = cache {
            self.yandex_likes.rows = cache.rows;
            self.yandex_likes.dates = cache.dates;
            self.yandex_likes.complete = cache.complete;
            self.sync_yandex_likes();
            self.fetch_pictures()
        } else { Task::none() };
        Task::batch([self.refresh_yandex_likes(false), artwork])
    }

    fn write_yandex_likes_cache(&self) -> Task<Message> {
        let state = &self.yandex_likes;
        let Some((account, path)) = state.cache_location() else { return Task::none(); };
        let rows = state.rows.clone();
        let dates = state.dates.clone();
        let complete = state.complete;
        let current = state.write_revision.clone();
        let revision = current.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        Task::perform(async move {
            let _ = tokio::task::spawn_blocking(move || {
                let tracks = rows.iter().map(|row| {
                    let ms = yandex_collection::track_id(&row.track.id)
                        .and_then(|num| dates.get(&format!("yandex:{num}")).copied());
                    CachedTrack::from_row(row, ms)
                }).collect::<Option<Vec<_>>>();
                if let Some(tracks) = tracks {
                    let _ = write_cache(&path, &CacheFile { account, complete, tracks }, &current, revision);
                }
            }).await;
        }, |_| Message::YandexLikesCacheWritten)
    }

    pub(super) fn yandex_likes_loaded(&mut self, revision: u64, result: Result<catalog::YandexLikes, String>) -> Task<Message> {
        if revision != self.yandex_likes.revision || self.yandex_likes.read.take().is_none() {
            return Task::none();
        }
        if result.ok().is_some_and(|snapshot| self.yandex_likes.apply_remote(snapshot)) {
            self.sync_yandex_likes();
            return Task::batch([self.write_yandex_likes_cache(), self.fetch_pictures()]);
        }
        Task::none()
    }

    pub(super) fn yandex_like_pending(&self, id: &str) -> bool {
        yandex_collection::track_id(id).is_some_and(|id| self.yandex_likes.pending.contains_key(id))
    }

    pub(super) fn rate_yandex_track(&mut self, id: String, status: LikeStatus) -> Task<Message> {
        if !self.yandex_ready() || self.yandex_updating || status == LikeStatus::Dislike
            || qa_driver::live_soundcloud() { return Task::none(); }
        let Some(track_id) = yandex_collection::track_id(&id).map(str::to_owned) else { return Task::none(); };
        if self.yandex_likes.cache_reading || self.yandex_likes.pending.contains_key(&track_id) { return Task::none(); }
        let liked = status == LikeStatus::Like;
        let row = liked.then(|| self.liked_rating_row(&id)).flatten();
        if let Some(call) = self.yandex_likes.read.take() {
            self.yandex_likes.revision = self.yandex_likes.revision.wrapping_add(1);
            call.cancel();
        }
        let revision = self.yandex_likes.revision;
        let call = CatalogCall::new();
        self.yandex_likes.pending.insert(track_id.clone(), call.clone());
        let remote_id = track_id.clone();
        Task::perform(async move {
            tokio::task::spawn_blocking(move || catalog::yandex_set_liked(remote_id, liked, call))
                .await.map_err(|error| error.to_string())?
        }, move |result| Message::YandexTrackRated(revision, track_id.clone(), liked, row.clone(), result))
    }

    pub(super) fn yandex_track_rated(&mut self, revision: u64, id: String, liked: bool,
        row: Option<EntityTrack>, result: Result<(), String>) -> Task<Message>
    {
        if revision != self.yandex_likes.revision || self.yandex_likes.pending.remove(&id).is_none() {
            return Task::none();
        }
        if result.is_err() {
            self.show_toast(super::ui::ToastKind::Error, match self.prefs.appearance.language {
                Language::En => "Could not update the Yandex Music like",
                Language::Ru => "Не удалось изменить лайк в Яндекс Музыке",
            });
            return self.refresh_yandex_likes(true);
        }
        let can_save = !liked || row.is_some();
        if can_save {
            self.yandex_likes.rows.retain(|row| yandex_collection::track_id(&row.track.id) != Some(id.as_str()));
            self.yandex_likes.dates.remove(&format!("yandex:{id}"));
        }
        if liked {
            if let Some(mut row) = row {
                if !row.track.id.starts_with("yandex:") { row.track.id = format!("yandex:{id}"); }
                self.yandex_likes.rows.insert(0, row);
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                if now_ms > 0 {
                    self.yandex_likes.dates.insert(format!("yandex:{id}"), now_ms);
                }
            } else {
                self.yandex_likes.loaded = false;
            }
        }
        self.sync_yandex_likes();
        // После подтверждения достаточно обновить одну строку. Прерванную первичную загрузку продолжаем.
        let cache = if can_save { self.write_yandex_likes_cache() } else { Task::none() };
        Task::batch([self.refresh_yandex_likes(false), self.fetch_pictures(), cache])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> CachedTrack {
        CachedTrack {
            id: id.into(), title: "A track".into(), artist: "An artist".into(),
            album: Some("An album".into()), album_id: Some("yandex:42".into()),
            artists: vec![Some("An artist".into())], artist_ids: vec![Some("yandex:3".into())],
            artwork: Some("https://avatars.yandex.net/get-music-content/42/400x400?remove=1".into()),
            duration: Some("2:35".into()), available: Some(true), liked_at_ms: None,
        }
    }

    #[test]
    fn disk_cache_is_account_bound_and_prefers_full_snapshots() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        let path = root.join("yandex-likes-10.partial.json");
        let current = AtomicU64::new(1);
        let partial = CacheFile { account: "10".into(), complete: false, tracks: vec![track("17")] };
        let legacy = serde_json::to_vec(&partial).unwrap();
        std::fs::write(&path, &legacy).unwrap();
        assert!(!read_cache(root, "10").unwrap().unwrap().complete);
        let full = CacheFile { account: "10".into(), complete: true, tracks: vec![track("17"), track("18")] };
        write_cache(root, &full, &current, 1).unwrap();
        write_cache(root, &partial, &current, 1).unwrap();
        let cached = read_cache(root, "10").unwrap().unwrap();
        assert!(cached.complete);
        assert_eq!(cached.rows.len(), 2);
        assert_eq!(cached.rows[0].track.id, "yandex:17");
        assert_eq!(cached.rows[1].track.id, "yandex:18");
        assert_eq!(cached.rows[0].album_id.as_deref(), Some("yandex:42"));
        assert_eq!(cached.rows[0].track.artwork.as_deref(), Some("https://avatars.yandex.net/get-music-content/42/400x400"));
        assert!(read_cache(root, "20").unwrap().is_none());

        let empty = CacheFile { account: "10".into(), complete: true, tracks: Vec::new() };
        write_cache(root, &empty, &current, 0).unwrap();
        assert_eq!(read_cache(root, "10").unwrap().unwrap().rows.len(), 2);
        write_cache(root, &empty, &current, 1).unwrap();
        migrate_sql(root).unwrap();
        let cached = read_cache(root, "10").unwrap().unwrap();
        assert!(cached.complete);
        assert!(cached.rows.is_empty());
        assert_eq!(std::fs::read(path).unwrap(), legacy);
    }

    #[test]
    fn migration_is_transactional_and_preserves_every_account_and_order() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        let full = CacheFile { account: "10".into(), complete: true, tracks: vec![track("42"), track("3")] };
        let partial = CacheFile { account: "20".into(), complete: false, tracks: vec![track("97")] };
        let conflicting = CacheFile { account: "10".into(), complete: false, tracks: vec![track("9")] };
        std::fs::write(root.join("yandex-likes-10.json"), serde_json::to_vec(&full).unwrap()).unwrap();
        std::fs::write(root.join("yandex-likes-10.partial.json"), serde_json::to_vec(&conflicting).unwrap()).unwrap();
        let partial_path = root.join("yandex-likes-20.partial.json");
        std::fs::write(&partial_path, b"incomplete write").unwrap();
        assert!(migrate_sql(root).is_err());
        let db = open(root).unwrap();
        assert_eq!(completeness(&db, "10").unwrap(), None);
        assert_eq!(std::fs::read(&partial_path).unwrap(), b"incomplete write");
        std::fs::write(partial_path, serde_json::to_vec(&partial).unwrap()).unwrap();
        migrate_sql(root).unwrap();
        let primary = read_cache(root, "10").unwrap().unwrap();
        assert!(primary.complete);
        assert_eq!(primary.rows, full.tracks.into_iter().map(|track| track.into_row().unwrap()).collect::<Vec<_>>());
        let secondary = read_cache(root, "20").unwrap().unwrap();
        assert!(!secondary.complete);
        assert_eq!(secondary.rows, partial.tracks.into_iter().map(|track| track.into_row().unwrap()).collect::<Vec<_>>());
    }

    #[test]
    fn incomplete_or_wrong_account_sync_leaves_full_snapshot_intact() {
        let mut state = State { account: Some("10".into()), ..State::default() };
        let snapshot = |account: &str, complete, ids: &[&str]| catalog::YandexLikes {
            account_id: Some(account.into()), complete,
            tracks: ids.iter().map(|id| track(id).into_row().unwrap()).collect(),
            dates: HashMap::new(),
        };
        assert!(state.apply_remote(snapshot("10", true, &["11", "12"])));
        assert!(!state.apply_remote(snapshot("20", true, &["15"])));
        assert!(!state.apply_remote(snapshot("10", false, &["11"])));
        assert!(!state.apply_remote(snapshot("10", false, &[])));
        assert_eq!(state.rows.len(), 2);
        assert!(state.apply_remote(snapshot("10", true, &[])));
        assert!(state.rows.is_empty());
    }

    #[test]
    fn only_public_artwork_and_catalog_identifiers_are_serialized() {
        let mut row = track("17").into_row().unwrap();
        row.track.local = Some(PathBuf::from("private-directory/audio.wav"));
        row.track.artwork = Some("https://audio.example.invalid/play?token=private-value".into());
        let data = serde_json::to_string(&CachedTrack::from_row(&row, Some(1_700_000_000_000)).unwrap()).unwrap();
        assert!(!data.contains("private-directory"));
        assert!(!data.contains("private-value"));
        let restored = serde_json::from_str::<CachedTrack>(&data).unwrap().into_row().unwrap();
        assert!(restored.track.needs_catalog());
        assert!(restored.track.artwork.is_none());
    }

    #[test]
    fn sqlite_migrates_missing_liked_at_ms_and_round_trips_dates() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        {
            let db = library_db::open(root).unwrap();
            db.execute_batch("
                CREATE TABLE ya_likes_meta (account TEXT PRIMARY KEY NOT NULL, complete INTEGER NOT NULL CHECK (complete IN (0, 1)));
                CREATE TABLE ya_likes (
                    account TEXT NOT NULL REFERENCES ya_likes_meta(account) ON DELETE CASCADE,
                    position INTEGER NOT NULL CHECK (position >= 0),
                    track_id TEXT NOT NULL, title TEXT NOT NULL, artist TEXT NOT NULL,
                    album TEXT, album_id TEXT, artists TEXT NOT NULL, artist_ids TEXT NOT NULL,
                    artwork TEXT, duration TEXT, available INTEGER CHECK (available IN (0, 1)),
                    PRIMARY KEY (account, position)
                ) WITHOUT ROWID;
                INSERT INTO ya_likes_meta (account, complete) VALUES ('10', 1);
                INSERT INTO ya_likes (account, position, track_id, title, artist, artists, artist_ids)
                VALUES ('10', 0, '11', 'Old', 'Artist', '[]', '[]');
            ").unwrap();
        }
        let migrated = read_cache(root, "10").unwrap().unwrap();
        assert!(migrated.dates.is_empty());

        let mut dated = track("12");
        dated.liked_at_ms = Some(1_750_000_000_000);
        let current = AtomicU64::new(1);
        write_cache(root, &CacheFile { account: "10".into(), complete: true, tracks: vec![dated] }, &current, 1).unwrap();
        let loaded = read_cache(root, "10").unwrap().unwrap();
        assert_eq!(loaded.dates.get("yandex:12"), Some(&1_750_000_000_000));
    }
}
