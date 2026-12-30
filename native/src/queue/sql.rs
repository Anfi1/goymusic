use super::{
    invalid_state, safe_source_id, Entry, EntryDto, PlaybackQueue, QueueDto, QueueEntryId, Repeat,
    MAX_STATE_BYTES,
};
use crate::library_db::{err, open};
use crate::{catalog::Track, SavedTrack};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::de::{DeserializeOwned, DeserializeSeed, Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::sync::Arc;

const INSERT_ENTRY: &str =
    "INSERT INTO queue_entries(position, entry_id, track_json) VALUES (?1, ?2, ?3)";

struct State {
    current: Option<QueueEntryId>,
    next_id: u64,
    repeat: Repeat,
    autoplay: bool,
    shuffled: bool,
    source_id: Option<String>,
}

fn connect(root: &Path) -> io::Result<Connection> {
    let db = open(root)?;
    // У SQLite целые знаковые. Бинарная запись сохраняет весь диапазон u64 и порядок сравнения.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS queue_entries (
            position INTEGER PRIMARY KEY,
            entry_id BLOB NOT NULL UNIQUE CHECK(length(entry_id) = 8),
            track_json TEXT
         );
         CREATE TABLE IF NOT EXISTS queue_original_order (
            position INTEGER PRIMARY KEY,
            entry_id BLOB NOT NULL UNIQUE REFERENCES queue_entries(entry_id) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS queue_state (
            singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
            current_id BLOB REFERENCES queue_entries(entry_id),
            next_id BLOB NOT NULL CHECK(length(next_id) = 8),
            repeat INTEGER NOT NULL CHECK(repeat IN (0, 1, 2)),
            autoplay INTEGER NOT NULL CHECK(autoplay IN (0, 1)),
            shuffled INTEGER NOT NULL CHECK(shuffled IN (0, 1)),
            source_id TEXT
         );",
    )
    .map_err(err)?;
    Ok(db)
}

fn read_state(db: &Connection) -> io::Result<Option<State>> {
    let row = db
        .query_row(
            "SELECT current_id, next_id, repeat, autoplay, shuffled, source_id FROM queue_state",
            [],
            |row| {
                let current: Option<[u8; 8]> = row.get(0)?;
                let source_id: Option<String> = row.get(5)?;
                Ok(State {
                    current: current.map(|id| QueueEntryId(u64::from_be_bytes(id))),
                    next_id: u64::from_be_bytes(row.get(1)?),
                    repeat: match row.get::<_, u8>(2)? {
                        0 => Repeat::Off,
                        1 => Repeat::All,
                        2 => Repeat::One,
                        _ => return Err(rusqlite::Error::InvalidQuery),
                    },
                    autoplay: row.get(3)?,
                    shuffled: row.get(4)?,
                    source_id: source_id.as_deref().and_then(safe_source_id),
                })
            },
        )
        .optional()
        .map_err(err)?;
    Ok(row)
}

fn write_state(db: &Connection, state: &State) -> io::Result<()> {
    db.execute(
        "INSERT INTO queue_state
         SELECT 1,
                (SELECT entry_id FROM queue_entries WHERE entry_id = ?1),
                ?2, ?3, ?4, ?5,
                CASE WHEN EXISTS (SELECT 1 FROM queue_entries) THEN ?6 END",
        params![
            state.current.map(|id| id.0.to_be_bytes()),
            state.next_id.to_be_bytes(),
            match state.repeat {
                Repeat::Off => 0,
                Repeat::All => 1,
                Repeat::One => 2,
            },
            state.autoplay,
            state.shuffled,
            state.source_id,
        ],
    )
    .map_err(err)?;
    Ok(())
}

fn write_original_order(db: &Connection, order: &[QueueEntryId], filtered: bool) -> io::Result<()> {
    let query = if filtered {
        "INSERT INTO queue_original_order
         SELECT ?1, entry_id FROM queue_entries WHERE entry_id = ?2"
    } else {
        "INSERT INTO queue_original_order VALUES (?1, ?2)"
    };
    let mut insert = db.prepare(query).map_err(err)?;
    for (position, id) in order.iter().enumerate() {
        insert
            .execute(params![position, id.0.to_be_bytes()])
            .map_err(|error| {
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
                    invalid_state("original_order must contain each queue entry exactly once")
                } else {
                    err(error)
                }
            })?;
    }
    Ok(())
}

fn check_next_id(next_id: u64) -> io::Result<()> {
    if matches!(next_id, 0 | u64::MAX) {
        return Err(invalid_state("next_id must allow another append"));
    }
    Ok(())
}

impl<T> QueueDto<T> {
    pub(crate) fn save_filtered_sql<P: Serialize>(
        self,
        root: &Path,
        mut project: impl FnMut(&T) -> Option<P>,
    ) -> io::Result<()> {
        check_next_id(self.next_id)?;
        let mut db = connect(root)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        tx.execute_batch("DELETE FROM queue_state; DELETE FROM queue_entries;")
            .map_err(err)?;
        {
            let mut insert = tx.prepare(INSERT_ENTRY).map_err(err)?;
            for (position, entry) in self.entries.iter().enumerate() {
                let Some(track) = project(&entry.track) else {
                    continue;
                };
                let payload = serde_json::to_string(&track)
                    .map_err(|_| invalid_state("queue track cannot be serialized"))?;
                insert
                    .execute(params![position, entry.id.0.to_be_bytes(), payload])
                    .map_err(err)?;
            }
        }
        if let Some(order) = &self.original_order {
            write_original_order(&tx, order, true)?;
        }
        write_state(
            &tx,
            &State {
                current: self.current,
                next_id: self.next_id,
                repeat: self.repeat,
                autoplay: self.autoplay,
                shuffled: self.original_order.is_some(),
                source_id: self.source_id.as_deref().and_then(safe_source_id),
            },
        )?;
        tx.commit().map_err(err)
    }
}

impl<T> PlaybackQueue<T> {
    pub(crate) fn load_sql<P: DeserializeOwned>(
        root: &Path,
        mut restore: impl FnMut(P) -> T,
    ) -> io::Result<Self> {
        let mut db = connect(root)?;
        migrate(&mut db, root)?;
        let tx = db.transaction().map_err(err)?;
        let state = read_state(&tx)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "queue snapshot does not exist")
        })?;
        check_next_id(state.next_id)?;

        let mut queue = Self::new();
        {
            let mut query = tx
                .prepare("SELECT entry_id, track_json FROM queue_entries ORDER BY position")
                .map_err(err)?;
            let mut rows = query.query([]).map_err(err)?;
            while let Some(row) = rows.next().map_err(err)? {
                let id = QueueEntryId(u64::from_be_bytes(row.get(0).map_err(err)?));
                if id.0 == 0 || id.0 >= state.next_id {
                    return Err(invalid_state(
                        "entry IDs must be nonzero and less than next_id",
                    ));
                }
                let payload = row.get_ref(1).map_err(err)?.as_bytes().map_err(err)?;
                let track = serde_json::from_slice(payload)
                    .map_err(|_| invalid_state("invalid queue track"))?;
                queue.entries.push(Entry {
                    id,
                    track: Arc::new(restore(track)),
                });
            }
        }
        queue.reindex();
        if state
            .current
            .is_some_and(|id| !queue.indices.contains_key(&id))
        {
            return Err(invalid_state("current entry does not exist"));
        }
        {
            let mut query = tx
                .prepare("SELECT entry_id FROM queue_original_order ORDER BY position")
                .map_err(err)?;
            let mut rows = query.query([]).map_err(err)?;
            if state.shuffled {
                let mut order = Vec::with_capacity(queue.len());
                while let Some(row) = rows.next().map_err(err)? {
                    let id = QueueEntryId(u64::from_be_bytes(row.get(0).map_err(err)?));
                    if !queue.indices.contains_key(&id) {
                        return Err(invalid_state("original_order references an unknown entry"));
                    }
                    order.push(id);
                }
                if order.len() != queue.len() {
                    return Err(invalid_state(
                        "original_order must contain every queue entry",
                    ));
                }
                queue.original_order = Some(order);
            } else if rows.next().map_err(err)?.is_some() {
                return Err(invalid_state("unshuffled queue has an original order"));
            }
        }
        queue.current = state.current;
        queue.next_id = state.next_id;
        queue.repeat = state.repeat;
        queue.autoplay = state.autoplay;
        if !queue.is_empty() {
            queue.source_id = state.source_id;
        }
        tx.commit().map_err(err)?;
        Ok(queue)
    }
}

pub(crate) fn migrate_sql(root: &Path) -> io::Result<()> {
    let mut db = connect(root)?;
    migrate(&mut db, root)
}

fn migrate(db: &mut Connection, root: &Path) -> io::Result<()> {
    if read_state(db)?.is_some() {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err)?;
    if read_state(&tx)?.is_some() {
        return Ok(());
    }
    let file = match File::open(root.join("queue.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > MAX_STATE_BYTES {
        return Err(invalid_state("queue state exceeds the size limit"));
    }
    import_snapshot(tx, file, MAX_STATE_BYTES, false)
}

pub(crate) fn import_electron_queue(root: &Path, pipe: impl Read) -> io::Result<()> {
    use std::io::BufRead;
    let mut db = connect(root)?;
    migrate(&mut db, root)?;
    if read_state(&db)?.is_some() { return Ok(()); }
    let mut input = BufReader::new(pipe);
    if input.fill_buf()?.is_empty() { return Ok(()); }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    if read_state(&tx)?.is_some() { return Ok(()); }
    import_snapshot(tx, input, 8 * 1024 * 1024, true)
}

fn import_snapshot(tx: rusqlite::Transaction<'_>, reader: impl Read, limit: u64, electron: bool) -> io::Result<()> {
    let mut input = BufReader::with_capacity(64 * 1024, reader.take(limit + 1));
    let (state, order, count) = {
        let mut parser = serde_json::Deserializer::from_reader(&mut input);
        let metadata = parser
            .deserialize_map(QueueVisitor(&tx, electron))
            .map_err(|_| invalid_state("invalid legacy queue state"))?;
        parser
            .end()
            .map_err(|_| invalid_state("invalid legacy queue state"))?;
        metadata
    };
    if input.get_ref().limit() == 0 {
        return Err(invalid_state("queue state exceeds the size limit"));
    }
    check_next_id(state.next_id)?;
    let (bad_id, has_current): (bool, bool) = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM queue_entries WHERE entry_id = zeroblob(8) OR entry_id >= ?1),
                    EXISTS(SELECT 1 FROM queue_entries WHERE entry_id = ?2)",
            params![state.next_id.to_be_bytes(), state.current.map(|id| id.0.to_be_bytes())],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(err)?;
    if bad_id {
        return Err(invalid_state(
            "entry IDs must be nonzero and less than next_id",
        ));
    }
    if state.current.is_some() && !has_current {
        return Err(invalid_state("current entry does not exist"));
    }
    if let Some(order) = order {
        if order.len() != count {
            return Err(invalid_state(
                "original_order must contain every queue entry",
            ));
        }
        write_original_order(&tx, &order, false)?;
    }
    // Сначала проверяем исходные ID, затем каскадно убираем из порядка записи,
    // которые не проходят актуальные правила сохранения.
    tx.execute("DELETE FROM queue_entries WHERE track_json IS NULL", [])
        .map_err(err)?;
    write_state(&tx, &state)?;
    tx.commit().map_err(err)
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum LegacyField {
    Entries,
    Current,
    OriginalOrder,
    NextId,
    Repeat,
    Autoplay,
    SourceId,
}

struct QueueVisitor<'a>(&'a Connection, bool);

impl<'de> Visitor<'de> for QueueVisitor<'_> {
    type Value = (State, Option<Vec<QueueEntryId>>, usize);

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a legacy queue snapshot")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        fn read_field<'de, T: Deserialize<'de>, A: MapAccess<'de>>(
            field: &mut Option<T>,
            map: &mut A,
            name: &'static str,
        ) -> Result<(), A::Error> {
            if field.is_some() {
                return Err(A::Error::duplicate_field(name));
            }
            *field = Some(map.next_value()?);
            Ok(())
        }

        let (mut count, mut current, mut order, mut next_id, mut repeat, mut autoplay, mut source) =
            (None, None, None, None, None, None, None);
        while let Some(field) = map.next_key()? {
            match field {
                LegacyField::Entries => {
                    if count.is_some() {
                        return Err(A::Error::duplicate_field("entries"));
                    }
                    count = Some(map.next_value_seed(EntriesVisitor(self.0, self.1))?);
                }
                LegacyField::Current => read_field(&mut current, &mut map, "current")?,
                LegacyField::OriginalOrder => read_field(&mut order, &mut map, "original_order")?,
                LegacyField::NextId => read_field(&mut next_id, &mut map, "next_id")?,
                LegacyField::Repeat => read_field(&mut repeat, &mut map, "repeat")?,
                LegacyField::Autoplay => read_field(&mut autoplay, &mut map, "autoplay")?,
                LegacyField::SourceId => read_field(&mut source, &mut map, "source_id")?,
            }
        }
        let order: Option<Vec<QueueEntryId>> = order.flatten();
        let state = State {
            current: current.flatten(),
            next_id: next_id.ok_or_else(|| A::Error::missing_field("next_id"))?,
            repeat: repeat.ok_or_else(|| A::Error::missing_field("repeat"))?,
            autoplay: autoplay.ok_or_else(|| A::Error::missing_field("autoplay"))?,
            shuffled: order.is_some(),
            source_id: source
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .and_then(safe_source_id),
        };
        Ok((
            state,
            order,
            count.ok_or_else(|| A::Error::missing_field("entries"))?,
        ))
    }
}

struct EntriesVisitor<'a>(&'a Connection, bool);

impl<'de> DeserializeSeed<'de> for EntriesVisitor<'_> {
    type Value = usize;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<usize, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for EntriesVisitor<'_> {
    type Value = usize;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a queue entry sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut rows: A) -> Result<Self::Value, A::Error> {
        let mut insert = self.0.prepare(INSERT_ENTRY).map_err(A::Error::custom)?;
        let mut count = 0;
        while let Some(entry) = rows.next_element::<EntryDto<SavedTrack>>()? {
            if self.1 {
                let t = &entry.track;
                if t.local.is_some() || !(crate::catalog::youtube_video_id(&t.id)
                    || crate::sc_likes::is_track_id(&t.id)
                    || crate::yandex_collection::track_id(&t.id).is_some()) {
                    return Err(A::Error::custom("invalid catalog track in handoff"));
                }
            }
            let payload = sanitize_legacy_track(entry.track)
                .map(|track| serde_json::to_string(&track))
                .transpose()
                .map_err(A::Error::custom)?;
            insert
                .execute(params![count, entry.id.0.to_be_bytes(), payload])
                .map_err(A::Error::custom)?;
            count += 1;
        }
        Ok(count)
    }
}

fn sanitize_legacy_track(saved: SavedTrack) -> Option<SavedTrack> {
    if saved.local.is_none() && saved.id.starts_with("direct:") {
        return None;
    }
    let mut track = Track::from_saved_catalog(saved.id, saved.title, saved.artist);
    track.local = saved.local;
    track.duration = saved.duration;
    track.artwork = saved.artwork;
    track.album = saved.album;
    SavedTrack::project(
        &track,
        saved.artist_id.as_deref(),
        saved.album_id.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::fs;

    #[test]
    fn electron_queue_is_atomic_and_never_replaces_native_state() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut data = legacy_snapshot();
        for row in data["entries"].as_array_mut().unwrap() {
            row["track"]["id"] = json!("testaudioA0");
        }
        let import = |data: &Value| import_electron_queue(root, data.to_string().as_bytes());
        assert!(import(&data).is_err());
        assert!(read_state(&connect(root).unwrap()).unwrap().is_none());
        data["entries"][2]["track"]["local"] = Value::Null;
        import(&data).unwrap();
        data["current"] = json!(1);
        import(&data).unwrap();
        let q = PlaybackQueue::load_sql(root, |t: SavedTrack| t).unwrap();
        assert_eq!(q.current, Some(QueueEntryId(3)));
        assert_eq!(q.len(), 3);
        assert_eq!(q.original_order.unwrap(), [QueueEntryId(1), QueueEntryId(3), QueueEntryId(4)]);
        assert_eq!(q.repeat, Repeat::One);
        assert!(!q.autoplay);
        PlaybackQueue::<SavedTrack>::new().snapshot(|_| ()).save_filtered_sql(root, |_| Some(())).unwrap();
        import(&data).unwrap();
        assert!(PlaybackQueue::load_sql(root, |t: SavedTrack| t).unwrap().is_empty());
    }

    fn legacy_snapshot() -> Value {
        json!({
            "autoplay": false,
            "current": 3,
            "entries": [
                {"id": 3, "track": {"id": "same", "title": "Second occurrence", "artist": "Artist",
                    "album": "Album", "duration": "2:03", "local": null,
                    "artwork": "https://i.ytimg.com/vi/same/hqdefault.jpg",
                    "artist_id": "UCfixture", "album_id": "MPREfixture"}},
                {"id": 1, "track": {"id": "same", "title": "First occurrence", "artist": "Artist",
                    "artwork": "https://i.ytimg.com/vi/same/hqdefault.jpg?signature=test", "local": null}},
                {"id": 4, "track": {"id": "local:audio.wav", "title": "Local", "artist": "Artist",
                    "local": "audio.wav"}}
            ],
            "next_id": u64::MAX - 2,
            "original_order": [1, 3, 4],
            "repeat": "one",
            "source_id": "VLPLfixture"
        })
    }

    #[test]
    fn migration_preserves_queue_fields_and_occurrences() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let legacy = serde_json::to_vec(&legacy_snapshot()).unwrap();
        fs::write(root.join("queue.json"), &legacy).unwrap();
        migrate_sql(root).unwrap();
        migrate_sql(root).unwrap();

        let mut links = crate::QueueLinks::default();
        let mut queue =
            PlaybackQueue::load_sql(root, |track: SavedTrack| track.restore(&mut links)).unwrap();
        assert_eq!(
            queue.iter().map(|(id, _)| id.0).collect::<Vec<_>>(),
            [3, 1, 4]
        );
        let (id, current) = queue.current().unwrap();
        assert_eq!(id.0, 3);
        assert_eq!(current.id, "same");
        assert_eq!(current.title, "Second occurrence");
        assert_eq!(current.artist, "Artist");
        assert_eq!(current.album.as_deref(), Some("Album"));
        assert_eq!(current.duration.as_deref(), Some("2:03"));
        assert_eq!(
            current.artwork.as_deref(),
            Some("https://i.ytimg.com/vi/same/hqdefault.jpg"),
        );
        assert_eq!(links.artists["same"], "UCfixture");
        assert_eq!(links.albums["same"], "MPREfixture");
        assert!(queue.get(QueueEntryId(1)).unwrap().artwork.is_none());
        assert_eq!(
            queue.get(QueueEntryId(4)).unwrap().local.as_deref(),
            Some(Path::new("audio.wav"))
        );
        assert_eq!(queue.repeat(), Repeat::One);
        assert!(!queue.autoplay());
        assert!(queue.is_shuffled());
        assert_eq!(queue.source_id(), Some("VLPLfixture"));
        queue.restore_order();
        assert_eq!(
            queue.iter().map(|(id, _)| id.0).collect::<Vec<_>>(),
            [1, 3, 4]
        );
        assert_eq!(
            queue.append(Track::local_path("next.wav".into())).0,
            u64::MAX - 2
        );
        assert_eq!(fs::read(root.join("queue.json")).unwrap(), legacy);
    }

    #[test]
    fn queue_migration_rolls_back_invalid_metadata_and_retries_with_fixed_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("queue.json");
        let mut legacy = legacy_snapshot();
        for invalid in [json!([1, 1, 4]), json!([1, 3, 8]), json!([1, 3])] {
            legacy["original_order"] = invalid;
            fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
            assert_eq!(
                migrate_sql(root).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            let db = connect(root).unwrap();
            let count: usize = db
                .query_row("SELECT COUNT(*) FROM queue_entries", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 0);
            assert!(read_state(&db).unwrap().is_none());
        }
        fs::write(&path, serde_json::to_vec(&legacy_snapshot()).unwrap()).unwrap();
        migrate_sql(root).unwrap();
        assert_eq!(
            PlaybackQueue::load_sql(root, |track: SavedTrack| track)
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn cleared_queue_does_not_restore_legacy_rows() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut legacy = legacy_snapshot();
        legacy["entries"][0]["track"]["id"] =
            json!("https://example.test/temporary?signature=test");
        legacy["entries"][0]["track"]["artist_id"] =
            json!("https://example.test/artist?token=test");
        legacy["source_id"] = json!("https://soundcloud.com/user/sets/test?secret_token=test");
        let path = root.join("queue.json");
        let old = serde_json::to_vec(&legacy).unwrap();
        fs::write(&path, &old).unwrap();
        let mut queue = PlaybackQueue::load_sql(root, |track: SavedTrack| track).unwrap();
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.current_id(), None);
        assert_eq!(queue.source_id(), None);
        queue.restore_order();
        assert_eq!(queue.iter().map(|(id, _)| id.0).collect::<Vec<_>>(), [1, 4]);
        queue.shuffle(|_| 0);
        queue
            .snapshot(Arc::clone)
            .save_filtered_sql(root, |_| None::<SavedTrack>)
            .unwrap();

        migrate_sql(root).unwrap();
        let mut queue = PlaybackQueue::load_sql(root, |track: SavedTrack| track).unwrap();
        assert!(queue.is_empty());
        assert!(queue.is_shuffled());
        assert_eq!(queue.current_id(), None);
        assert_eq!(queue.repeat(), Repeat::One);
        assert!(!queue.autoplay());
        queue.restore_order();
        let track = Track::local_path("next.wav".into());
        assert_eq!(
            queue
                .append(SavedTrack::project(&track, None, None).unwrap())
                .0,
            u64::MAX - 2
        );
        assert_eq!(fs::read(&path).unwrap(), old);
    }

    #[test]
    fn sql_snapshot_filter_and_rollback_preserve_the_previous_state() {
        struct Reject;
        impl Serialize for Reject {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("serialization fixture"))
            }
        }

        let root = tempfile::tempdir().unwrap();
        let mut queue = PlaybackQueue::new();
        let first = queue.append(String::from("first"));
        let next = queue.append(String::from("next"));
        queue.select(next);
        queue.set_repeat(Repeat::All);
        queue.set_source_id(Some("PLfixture".to_owned()));
        queue.shuffle(|_| 0);
        queue
            .snapshot(Arc::clone)
            .save_filtered_sql(root.path(), |value| {
                (value.as_str() != "next").then(|| value.as_ref().clone())
            })
            .unwrap();
        assert!(queue
            .snapshot(Arc::clone)
            .save_filtered_sql(root.path(), |_| Some(Reject))
            .is_err());
        let mut restored = PlaybackQueue::load_sql(root.path(), |row: String| row).unwrap();
        assert_eq!(restored.current_id(), None);
        assert_eq!(restored.source_id(), Some("PLfixture"));
        assert_eq!(restored.repeat(), Repeat::All);
        assert!(restored.is_shuffled());
        restored.restore_order();
        assert_eq!(
            restored
                .iter()
                .map(|(id, row)| (id, row.as_str()))
                .collect::<Vec<_>>(),
            [(first, "first")]
        );
        assert_eq!(restored.append("new".to_owned()).0, next.0 + 1);
    }
}
