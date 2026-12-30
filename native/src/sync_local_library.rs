use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::overrides::{LocalOverrides, OverrideRecovery};

const MANIFEST: &str = "goymusic-overrides.json";
const INPUT_LIMIT: u64 = 16 * 1024 * 1024;

pub fn maybe_run() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--sync-local-library")) {
        return None;
    }
    attach_parent_console();
    let result = parse_args(args).and_then(|(folder, dry_run)| {
        let folder = source_folder(folder)?;
        let count = sync(&folder, &LocalOverrides::default_path(), dry_run, || Ok(()))?;
        if dry_run {
            println!("{count} local audio bindings ready to import.");
        } else {
            println!("Imported {count} local audio bindings into the native index.");
        }
        Ok(())
    });
    Some(match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    })
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<(Option<PathBuf>, bool), String> {
    let mut folder = None;
    let mut dry_run = false;
    for arg in args {
        if arg == "--dry-run" && !dry_run {
            dry_run = true;
        } else if folder.is_none() && !arg.to_string_lossy().starts_with('-') {
            folder = Some(PathBuf::from(arg));
        } else {
            return Err("Usage: --sync-local-library [songs-folder] [--dry-run]".into());
        }
    }
    Ok((folder, dry_run))
}

#[derive(serde::Deserialize)]
struct LibraryPreference {
    local_folder: Option<PathBuf>,
}

fn source_folder(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(folder) = explicit {
        return Ok(folder);
    }
    if let Some(settings) = crate::preferences::equalizer_path().map(|path| path.with_file_name("appearance.json")) {
        if file_stamp(&settings)?.is_some() {
            let file = fs::File::open(settings).map_err(|_| "Cannot read native library preference.")?;
            let prefs: LibraryPreference = serde_json::from_reader(file.take(INPUT_LIMIT))
                .map_err(|_| "Cannot read native library preference. Pass an explicit songs folder.")?;
            if let Some(folder) = prefs.local_folder {
                return Ok(folder);
            }
        }
    }
    crate::local_library::electron_songs_folder().ok_or_else(|| {
        "No Electron songs folder was found. Pass an explicit songs folder.".into()
    })
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp(u64, SystemTime);

fn file_stamp(path: &Path) -> Result<Option<FileStamp>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= INPUT_LIMIT => {
            let modified = metadata.modified().map_err(|_| "Cannot read input modification time.")?;
            Ok(Some(FileStamp(metadata.len(), modified)))
        }
        Ok(_) => Err("A local sync input is a link, oversized, or not a regular file.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Cannot inspect a local sync input.".into()),
    }
}

fn sync(
    folder: &Path,
    destination: &Path,
    dry_run: bool,
    before_check: impl FnOnce() -> Result<(), String>,
) -> Result<usize, String> {
    let folder = folder.canonicalize().map_err(|_| "Cannot resolve the selected songs folder.")?;
    if !folder.is_dir() {
        return Err("The songs source is not a directory.".into());
    }
    let manifest = folder.join(MANIFEST);
    let source_stamp = file_stamp(&manifest)?;
    if source_stamp.is_some() {
        let file = fs::File::open(&manifest).map_err(|_| "Cannot read the Electron songs manifest.")?;
        serde_json::from_reader::<_, Vec<serde::de::IgnoredAny>>(file.take(INPUT_LIMIT))
            .map_err(|_| "Invalid Electron songs manifest.")?;
    }
    let destination_stamp = file_stamp(destination)?;
    let mut store = LocalOverrides::read_index_strict(destination)?;
    let recovery = OverrideRecovery::scan(&folder, &[])?.without_source_urls();
    store.restore_bindings_checked(recovery, !dry_run, || {
        before_check()?;
        if file_stamp(&manifest)? != source_stamp || file_stamp(destination)? != destination_stamp {
            return Err("The songs manifest or native overrides index changed during import. Run it again.".into());
        }
        Ok(())
    })
}

#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS); }
}

#[cfg(not(windows))]
fn attach_parent_console() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("songs");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("fixture.wav"), b"synthetic audio").unwrap();
        fs::write(folder.join(MANIFEST), br#"[{"videoId":"abcdefghijk","filename":"fixture.wav"}]"#).unwrap();
        let index = dir.path().join("native/overrides.json");
        (dir, folder, index)
    }

    #[test]
    fn dry_run_creates_nothing_and_write_is_idempotent() {
        let (_dir, folder, index) = fixture();
        let manifest = fs::read(folder.join(MANIFEST)).unwrap();
        assert_eq!(sync(&folder, &index, true, || Ok(())).unwrap(), 1);
        assert!(!index.parent().unwrap().exists());
        assert_eq!(sync(&folder, &index, false, || Ok(())).unwrap(), 1);
        let native_stamp = file_stamp(&index).unwrap();
        assert_eq!(sync(&folder, &index, false, || panic!("unchanged index must not be written")).unwrap(), 0);
        assert_eq!(file_stamp(&index).unwrap(), native_stamp);
        assert_eq!(fs::read(folder.join(MANIFEST)).unwrap(), manifest);
    }

    #[test]
    fn invalid_native_index_and_concurrent_changes_are_preserved() {
        let (_dir, folder, index) = fixture();
        fs::create_dir(index.parent().unwrap()).unwrap();
        fs::write(&index, b"broken json").unwrap();
        assert!(sync(&folder, &index, false, || Ok(())).is_err());
        assert_eq!(fs::read(&index).unwrap().as_slice(), b"broken json");
        fs::write(&index, b"{}").unwrap();
        assert!(sync(&folder, &index, false, || {
            fs::write(&index, b"{ }").unwrap();
            Ok(())
        }).is_err());
        assert_eq!(fs::read(&index).unwrap().as_slice(), b"{ }");
        assert!(sync(&folder, &index, false, || {
            fs::write(folder.join(MANIFEST), b"[]").unwrap();
            Ok(())
        }).is_err());
        assert_eq!(fs::read(&index).unwrap().as_slice(), b"{ }");
    }

    #[test]
    fn existing_working_binding_wins_and_bad_source_manifest_is_rejected() {
        let (dir, folder, index) = fixture();
        let selected = dir.path().join("selected.wav");
        fs::write(&selected, b"synthetic audio").unwrap();
        fs::create_dir(index.parent().unwrap()).unwrap();
        let before = serde_json::to_vec(&serde_json::json!({ "abcdefghijk": selected })).unwrap();
        fs::write(&index, &before).unwrap();
        assert_eq!(sync(&folder, &index, false, || Ok(())).unwrap(), 0);
        assert_eq!(fs::read(&index).unwrap(), before);
        fs::write(folder.join(MANIFEST), b"{}").unwrap();
        assert!(sync(&folder, &index, true, || Ok(())).is_err());
        assert_eq!(fs::read(&index).unwrap(), before);
    }

    #[test]
    fn parses_explicit_folder_and_dry_run_without_env_or_profile() {
        assert_eq!(parse_args(["--dry-run", "song folder"].map(OsString::from)).unwrap(),
            (Some(PathBuf::from("song folder")), true));
        assert!(parse_args(["--unknown"].map(OsString::from)).is_err());
    }
}
