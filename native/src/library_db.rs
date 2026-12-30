use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::io;
use std::path::Path;
use std::time::Duration;

pub const FILE: &str = "library.sqlite3";

pub fn err(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

pub fn open(root: &Path) -> io::Result<Connection> {
    std::fs::create_dir_all(root)?;
    let conn = Connection::open(root.join(FILE)).map_err(err)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(err)?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;
        PRAGMA cache_size=-1024; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;").map_err(err)?;
    Ok(conn)
}

fn ids_db(root: &Path) -> io::Result<Connection> {
    let conn = open(root)?;
    ids_schema(&conn)?;
    Ok(conn)
}

fn ids_schema(conn: &Connection) -> io::Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS liked_ids(id TEXT PRIMARY KEY NOT NULL) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS liked_state(singleton INTEGER PRIMARY KEY CHECK(singleton=1), skip_import INTEGER NOT NULL);").map_err(err)?;
    Ok(())
}

pub(crate) fn replace_ids(tx: &Connection, ids: &std::collections::HashSet<String>, skip: bool) -> io::Result<()> {
    ids_schema(tx)?;
    tx.execute("DELETE FROM liked_ids", []).map_err(err)?;
    let mut insert = tx.prepare("INSERT INTO liked_ids(id) VALUES (?)").map_err(err)?;
    for id in ids { insert.execute([id]).map_err(err)?; }
    tx.execute("INSERT OR REPLACE INTO liked_state VALUES (1, ?)", params![skip]).map_err(err)?;
    Ok(())
}

pub fn save_ids(root: &Path, ids: &std::collections::HashSet<String>, skip: bool) -> io::Result<()> {
    let mut conn = ids_db(root)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    replace_ids(&tx, ids, skip)?;
    tx.commit().map_err(err)
}

pub fn load_ids(root: &Path) -> io::Result<(std::collections::HashSet<String>, bool)> {
    let mut conn = ids_db(root)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
    let state: Option<bool> = tx.query_row("SELECT skip_import FROM liked_state WHERE singleton=1", [], |row| row.get(0))
        .optional().map_err(err)?;
    let Some(skip) = state else {
        let path = root.join("liked_cache.json");
        if !path.try_exists()? { return Ok(Default::default()); }
        let file = std::fs::File::open(path)?;
        let (values, skip) = match serde_json::from_reader(std::io::BufReader::new(file))? {
            crate::CachedLikes::Ids(ids) => (ids, false),
            crate::CachedLikes::LocalOnly { ids } => (ids, true),
        };
        let ids = values.into_iter().filter(|s| !s.is_empty()).collect();
        replace_ids(&tx, &ids, skip)?;
        tx.commit().map_err(err)?;
        return Ok((ids, skip));
    };
    let mut query = tx.prepare("SELECT id FROM liked_ids").map_err(err)?;
    let rows = query.query_map([], |row| row.get::<_, String>(0)).map_err(err)?;
    Ok((rows.collect::<rusqlite::Result<_>>().map_err(err)?, skip))
}

pub fn verify(root: &Path) -> io::Result<()> {
    let conn = open(root)?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).map_err(err)?;
    let fk: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)", [], |r| r.get(0)).map_err(err)?;
    if integrity != "ok" || fk { return Err(err("Invalid database")); }
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0)).map_err(err)?;
    if busy != 0 { return Err(err("Library is busy")); }
    Ok(())
}

// Для явного переноса работаем с копией профиля. Публикация базы возможна
// только после успешного импорта всех провайдеров и проверки целостности.
pub fn migrate(root: &Path) -> io::Result<()> {
    crate::queue::migrate_sql(root)?;
    crate::history_store::migrate_sql(root)?;
    load_ids(root)?;
    crate::liked_mirror::migrate_sql(root)?;
    crate::sc_likes::migrate_sql(root)?;
    crate::yandex_likes::migrate_sql(root)?;
    verify(root)
}

#[test]
fn cleared_ids_do_not_return_from_old_profile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("liked_cache.json"), r#"["a","b","a"]"#).unwrap();
    assert_eq!(load_ids(root).unwrap().0.len(), 2);
    save_ids(root, &Default::default(), true).unwrap();
    assert_eq!(load_ids(root).unwrap(), (Default::default(), true));
    verify(root).unwrap();
}