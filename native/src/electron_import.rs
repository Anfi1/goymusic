//! Импорт библиотеки из снимка Chromium. Исходная база остается закрытой для записи.
mod hydrate;
mod idb;
#[cfg(test)]
mod legacy;
mod level;

use crate::catalog::ElectronSyncData;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

type Rows = HashMap<String, Vec<(Value, Value)>>;
type Check<'a> = &'a dyn Fn() -> Result<(), String>;
const INDEXED_DB: &str = "IndexedDB/file__0.indexeddb.leveldb";
const SNAPSHOT_ERROR: &str = "Cannot read Electron library snapshot";

fn snappy(src: &[u8], limit: usize) -> Option<Vec<u8>> {
    if snap::raw::decompress_len(src).ok()? > limit {
        return None;
    }
    snap::raw::Decoder::new().decompress_vec(src).ok()
}

fn database_file(name: &str) -> bool {
    let numbered = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    name == "CURRENT"
        || name.strip_prefix("MANIFEST-").is_some_and(numbered)
        || name
            .split_once('.')
            .is_some_and(|(n, ext)| numbered(n) && matches!(ext, "log" | "ldb" | "sst"))
}

fn inventory(
    src: &Path,
    check: Check<'_>,
) -> io::Result<BTreeMap<String, (u64, std::time::SystemTime)>> {
    let mut files = BTreeMap::new();
    let mut size = 0u64;
    for entry in fs::read_dir(src)? {
        check().map_err(io::Error::other)?;
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !database_file(&name) {
            continue;
        }
        let info = entry.metadata()?;
        size = size.saturating_add(info.len());
        if !info.is_file() || files.len() >= 32768 || size > 1 << 30 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        files.insert(name, (info.len(), info.modified()?));
    }
    Ok(files)
}

fn snapshot(src: &Path, check: Check<'_>) -> Result<tempfile::TempDir, String> {
    // Пока открыт Electron, он может заменить таблицы или дописать журнал между копиями.
    for _ in 0..2 {
        check()?;
        let tmp = tempfile::Builder::new()
            .prefix("goymusic-import-")
            .tempdir()
            .map_err(|_| SNAPSHOT_ERROR)?;
        let Ok(files) = inventory(src, check) else {
            continue;
        };
        let mut complete = true;
        let mut buffer = vec![0; 128 * 1024];
        for (name, &(size, _)) in &files {
            check()?;
            let mut copy = || -> io::Result<()> {
                let mut input = fs::File::open(src.join(name))?.take(size);
                let mut output = fs::File::create_new(tmp.path().join(name))?;
                while input.limit() > 0 {
                    check().map_err(io::Error::other)?;
                    let n = input.read(&mut buffer)?;
                    if n == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    output.write_all(&buffer[..n])?;
                }
                Ok(())
            };
            if copy().is_err() {
                complete = false;
                break;
            }
        }
        if complete && inventory(src, check).is_ok_and(|after| files == after) {
            return Ok(tmp);
        }
    }
    check()?;
    Err(SNAPSHOT_ERROR.into())
}

#[derive(Deserialize)]
struct Folder {
    #[serde(rename = "songsPath")]
    songs_path: String,
}

fn songs_folder(root: &Path) -> Option<String> {
    let file = root.join("window-config.json");
    if file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
    {
        if let Some(config) = fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Folder>(&b).ok())
        {
            let path = config.songs_path.trim();
            if !path.is_empty() {
                return Some(path.to_owned());
            }
        }
    }
    let songs = root.join("songs");
    songs.is_dir().then(|| songs.to_string_lossy().into_owned())
}

fn from_profile(
    root: &Path,
    local_ids: &[String],
    check: Check<'_>,
) -> Result<ElectronSyncData, String> {
    check()?;
    let src = root.join(INDEXED_DB);
    let mut data = match src.try_exists() {
        Ok(false) => ElectronSyncData::default(),
        Err(_) => return Err(SNAPSHOT_ERROR.into()),
        Ok(true) => {
            let files = snapshot(&src, check)?;
            let pairs = level::read(files.path(), check)?;
            drop(files);
            hydrate::hydrate(idb::extract(pairs, check)?, local_ids, check)?
        }
    };
    check()?;
    data.songs_path = songs_folder(root);
    // Это только повод запросить статус у сервиса при ручном импорте. Сеанс проверяет сам провайдер.
    data.yandex_source = root
        .join("yandex.json")
        .metadata()
        .is_ok_and(|file| file.is_file() && file.len() > 2);
    Ok(data)
}

pub(crate) fn read(
    local_ids: &[String],
    check: impl Fn() -> Result<(), String>,
) -> Result<ElectronSyncData, String> {
    static IMPORT: Mutex<()> = Mutex::new(());
    let deadline = Instant::now() + Duration::from_secs(60);
    let active = || {
        if Instant::now() >= deadline {
            return Err("Electron import timed out".into());
        }
        check()
    };
    let _guard = loop {
        active()?;
        match IMPORT.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::Poisoned(err)) => break err.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(25))
            }
        }
    };
    let Some(root) = crate::offline_start::electron_dir() else {
        return Ok(ElectronSyncData::default());
    };
    from_profile(&root, local_ids, &active)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_library_fixture_and_ignores_non_database_files() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join(INDEXED_DB);
        fs::create_dir_all(&db).unwrap();
        fs::write(db.join("CURRENT"), "MANIFEST-000001\n").unwrap();
        // Журнал 3, следующий файл 4, последний номер последовательности 3.
        fs::write(
            db.join("MANIFEST-000001"),
            [33, 174, 182, 117, 6, 0, 1, 2, 3, 3, 4, 4, 3],
        )
        .unwrap();
        let wal = include_bytes!("electron_import/fixture.wal");
        fs::write(db.join("000003.log"), wal).unwrap();
        fs::write(db.join("LOG"), "unrelated").unwrap();
        fs::write(db.join("LOCK"), "").unwrap();
        fs::write(db.join("ignored.log"), "unrelated").unwrap();
        let data = from_profile(root.path(), &[], &|| Ok(())).unwrap();
        assert_eq!(data.history.len(), 1);
        assert_eq!(data.history[0].title, "Fixture Alpha");
        assert_eq!(data.history[0].played_at_secs, 1765000000);
        assert_eq!(data.history[0].info.listened_seconds, 42);
        assert_eq!(data.liked_ids, ["testaudioA0"]);
        assert_eq!(data.liked_tracks[0].liked_at_ms, Some(1765000000000));
        assert_eq!(fs::read(db.join("000003.log")).unwrap(), wal);
        assert_eq!(inventory(&db, &|| Ok(())).unwrap().len(), 3);
        assert_eq!(
            from_profile(root.path(), &[], &|| Err("cancelled".into())).unwrap_err(),
            "cancelled"
        );
    }

    #[test]
    fn snapshot_can_stop_mid_copy_and_leave_live_journal_intact() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("000001.log");
        fs::write(&file, vec![0; 1024 * 1024]).unwrap();
        let calls = std::cell::Cell::new(0);
        let error = snapshot(root.path(), &|| {
            calls.set(calls.get() + 1);
            if calls.get() > 5 {
                Err("cancelled".into())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error, "cancelled");
        assert_eq!(file.metadata().unwrap().len(), 1024 * 1024);
    }

    #[test]
    fn missing_database_still_finds_songs_and_manual_status_hint() {
        let root = tempfile::tempdir().unwrap();
        let read = || from_profile(root.path(), &[], &|| Ok(())).unwrap();
        assert_eq!(read(), ElectronSyncData::default());
        fs::create_dir(root.path().join("songs")).unwrap();
        fs::write(root.path().join("window-config.json"), "{").unwrap();
        assert_eq!(
            read().songs_path,
            Some(root.path().join("songs").to_string_lossy().into_owned())
        );
        fs::write(
            root.path().join("window-config.json"),
            r#"{"songsPath":" D:/Example "}"#,
        )
        .unwrap();
        fs::write(root.path().join("yandex.json"), "{}").unwrap();
        assert_eq!(read().songs_path.as_deref(), Some("D:/Example"));
        assert!(!read().yandex_source);
        fs::write(root.path().join("yandex.json"), r#"{"example":true}"#).unwrap();
        assert!(read().yandex_source);
    }
}
