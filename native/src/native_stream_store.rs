use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Result};
use std::{path::PathBuf, time::Duration};

const BUSY_TIMEOUT: Duration = Duration::from_millis(50);
pub(crate) const MAX_ENTRIES: i64 = 128;
const MAX_PROTECTED_BYTES: usize = 128 * 1024;

pub(crate) struct ProtectedStream {
    pub(crate) protected: Vec<u8>,
    pub(crate) alternate: Option<Vec<u8>>,
    pub(crate) expires: i64,
}

pub(crate) struct StreamStore {
    path: PathBuf,
}

fn legacy_schema(db: &Connection, error: &rusqlite::Error) -> bool {
    if !matches!(error, rusqlite::Error::SqlInputError { .. })
        && error.sqlite_error_code() != Some(rusqlite::ErrorCode::Unknown)
    {
        return false;
    }
    db.prepare("SELECT * FROM streams LIMIT 0")
        .is_ok_and(|s| s.column_index("alternate").is_err())
}

impl StreamStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn connect(&self, flags: OpenFlags) -> Result<Connection> {
        let connection = Connection::open_with_flags(&self.path, flags)?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        Ok(connection)
    }

    pub(crate) fn get(&self, key: &[u8; 32], now: i64) -> Result<Option<ProtectedStream>> {
        if !self.path.is_file() {
            return Ok(None);
        }
        let db = self.connect(OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // До первой записи у старого кеша может не быть столбца alternate.
        let mut query = db.prepare(
            "SELECT protected, expires,
                CASE WHEN typeof(alternate) = 'blob' AND length(alternate) BETWEEN 1 AND ?3
                     THEN alternate END
             FROM streams WHERE cache_key = ?1 AND expires > ?2 AND length(protected) BETWEEN 1 AND ?3"
        ).or_else(|error| {
            if !legacy_schema(&db, &error) { return Err(error); }
            db.prepare(
                "SELECT protected, expires, NULL FROM streams
                 WHERE cache_key = ? AND expires > ? AND length(protected) BETWEEN 1 AND ?"
            )
        })?;
        query
            .query_row(
                params![key.as_slice(), now, MAX_PROTECTED_BYTES as i64],
                |row| {
                    Ok(ProtectedStream {
                        protected: row.get(0)?,
                        expires: row.get(1)?,
                        alternate: row.get(2)?,
                    })
                },
            )
            .optional()
    }

    #[cfg(test)]
    pub(crate) fn put(
        &self,
        key: &[u8; 32],
        protected: &[u8],
        expires: i64,
        now: i64,
    ) -> Result<()> {
        self.put_with_alternate(key, protected, None, expires, now)
    }

    pub(crate) fn put_with_alternate(
        &self,
        key: &[u8; 32],
        protected: &[u8],
        alternate: Option<&[u8]>,
        expires: i64,
        now: i64,
    ) -> Result<()> {
        if expires <= now || protected.is_empty() || protected.len() > MAX_PROTECTED_BYTES {
            return Ok(());
        }
        let mut connection =
            self.connect(OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE)?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute_batch(
            "CREATE TABLE IF NOT EXISTS streams (
                cache_key BLOB PRIMARY KEY NOT NULL,
                protected BLOB NOT NULL,
                expires INTEGER NOT NULL,
                alternate BLOB
            )",
        )?;
        let alternate = alternate.filter(|blob| (1..=MAX_PROTECTED_BYTES).contains(&blob.len()));
        transaction.execute("DELETE FROM streams WHERE expires <= ?", [now])?;
        const INSERT: &str =
            "INSERT OR REPLACE INTO streams (cache_key, protected, expires, alternate) VALUES (?, ?, ?, ?)";
        let values = params![key.as_slice(), protected, expires, alternate];
        if let Err(error) = transaction.execute(INSERT, values) {
            if !legacy_schema(&transaction, &error) {
                return Err(error);
            }
            transaction.execute_batch("ALTER TABLE streams ADD COLUMN alternate BLOB")?;
            transaction.execute(INSERT, values)?;
        }
        transaction.execute(
            "DELETE FROM streams WHERE rowid IN (
                SELECT rowid FROM streams ORDER BY rowid DESC LIMIT -1 OFFSET ?
            )",
            [MAX_ENTRIES],
        )?;
        transaction.commit()
    }

    pub(crate) fn invalidate(&self, keys: impl IntoIterator<Item = [u8; 32]>) -> Result<()> {
        if !self.path.is_file() {
            return Ok(());
        }
        let mut connection = self.connect(OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut delete = tx.prepare("DELETE FROM streams WHERE cache_key = ?")?;
            for key in keys {
                delete.execute([key.as_slice()])?;
            }
        }
        tx.commit()
    }

    // Пока проверяли адрес, предзагрузка могла заменить запись для той же песни.
    pub(crate) fn remove_unchanged(&self, key: &[u8; 32], protected: &[u8]) -> Result<()> {
        self.connect(OpenFlags::SQLITE_OPEN_READ_WRITE)?.execute(
            "DELETE FROM streams WHERE cache_key = ? AND protected = ?",
            params![key.as_slice(), protected],
        )?;
        Ok(())
    }

    pub(crate) fn clear(&self) -> Result<()> {
        if self.path.is_file() {
            self.connect(OpenFlags::SQLITE_OPEN_READ_WRITE)?
                .execute("DELETE FROM streams", [])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_store() -> (tempfile::TempDir, StreamStore) {
        let directory = tempfile::tempdir().unwrap();
        let store = StreamStore::new(directory.path().join("streams.sqlite3"));
        (directory, store)
    }

    #[test]
    fn missing_cache_and_invalid_writes_do_not_create_database() {
        let (_directory, store) = temporary_store();
        assert!(store.get(&[1; 32], 10).unwrap().is_none());
        store.invalidate([[1; 32]]).unwrap();
        store.clear().unwrap();
        store.put(&[1; 32], b"fixture", 10, 10).unwrap();
        store.put(&[1; 32], b"", 11, 10).unwrap();
        assert!(!store.path.exists());
    }

    #[test]
    fn failed_stream_cannot_remove_newer_prefetch_for_same_track() {
        let (_directory, store) = temporary_store();
        let key = [5; 32];
        store.put(&key, b"old", 20, 1).unwrap();
        store.put(&key, b"updated", 30, 2).unwrap();
        store.remove_unchanged(&key, b"old").unwrap();
        assert_eq!(store.get(&key, 3).unwrap().unwrap().protected, b"updated");
        store.remove_unchanged(&key, b"updated").unwrap();
        assert!(store.get(&key, 3).unwrap().is_none());
    }

    #[test]
    fn reads_legacy_schema_and_updates_or_removes_records() {
        let (_directory, store) = temporary_store();
        let existing = Connection::open(&store.path).unwrap();
        existing
            .execute_batch(
                "CREATE TABLE streams (cache_key BLOB PRIMARY KEY NOT NULL,
                                   protected BLOB NOT NULL, expires INTEGER NOT NULL)",
            )
            .unwrap();
        existing
            .execute(
                "INSERT INTO streams VALUES (?, ?, ?)",
                params![&[1u8; 32][..], &b"legacy"[..], 20],
            )
            .unwrap();
        let record = store.get(&[1; 32], 10).unwrap().unwrap();
        assert_eq!(record.protected, b"legacy");
        assert_eq!(record.expires, 20);
        assert!(store.get(&[1; 32], 20).unwrap().is_none());

        assert!(record.alternate.is_none());
        store
            .put_with_alternate(&[1; 32], b"primary", Some(b"reserve"), 25, 10)
            .unwrap();
        let upgraded = store.get(&[1; 32], 11).unwrap().unwrap();
        assert_eq!(upgraded.alternate.as_deref(), Some(&b"reserve"[..]));
        existing
            .execute(
                "INSERT OR REPLACE INTO streams (cache_key, protected, expires) VALUES (?, ?, ?)",
                params![&[1u8; 32][..], &b"replacement"[..], 25],
            )
            .unwrap();
        assert!(store
            .get(&[1; 32], 11)
            .unwrap()
            .unwrap()
            .alternate
            .is_none());
        store.put(&[2; 32], b"other", 30, 10).unwrap();
        assert_eq!(
            store.get(&[1; 32], 20).unwrap().unwrap().protected,
            b"replacement"
        );
        store.invalidate([[1; 32]]).unwrap();
        assert!(store.get(&[1; 32], 10).unwrap().is_none());
        assert!(store.get(&[2; 32], 10).unwrap().is_some());
        store.clear().unwrap();
        assert!(store.get(&[2; 32], 10).unwrap().is_none());
    }

    #[test]
    fn oversized_legacy_blob_is_a_cache_miss() {
        let (_directory, store) = temporary_store();
        let key = [1; 32];
        let maximum = vec![1; MAX_PROTECTED_BYTES];
        store.put(&key, &maximum, 20, 10).unwrap();
        assert_eq!(store.get(&key, 10).unwrap().unwrap().protected, maximum);

        let existing = Connection::open(&store.path).unwrap();
        existing
            .execute(
                "UPDATE streams SET alternate = zeroblob(?)",
                [(MAX_PROTECTED_BYTES + 1) as i64],
            )
            .unwrap();
        assert!(store.get(&key, 10).unwrap().unwrap().alternate.is_none());
        existing
            .execute(
                "UPDATE streams SET protected = zeroblob(?) WHERE cache_key = ?",
                params![(MAX_PROTECTED_BYTES + 1) as i64, key.as_slice()],
            )
            .unwrap();
        assert!(store.get(&key, 10).unwrap().is_none());
    }

    #[test]
    fn prunes_expired_rows_and_retains_most_recent_writes() {
        let (_directory, store) = temporary_store();
        store.put(&[255; 32], b"expired", 5, 0).unwrap();
        store.put(&[0; 32], b"retained", 60, 10).unwrap();
        let reader = Connection::open(&store.path).unwrap();
        let count = || {
            reader
                .query_row("SELECT COUNT(*) FROM streams", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(count(), 1);

        for key in 1..128 {
            store.put(&[key; 32], b"fixture", 60, 10).unwrap();
        }
        store.put(&[0; 32], b"newest", 60, 10).unwrap();
        store.put(&[128; 32], b"latest", 60, 10).unwrap();
        assert_eq!(count(), MAX_ENTRIES);
        assert!(store.get(&[0; 32], 10).unwrap().is_some());
        assert!(store.get(&[1; 32], 10).unwrap().is_none());
        assert!(store.get(&[128; 32], 10).unwrap().is_some());
    }
}
