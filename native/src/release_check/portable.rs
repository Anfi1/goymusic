use super::{feed, Transfer, VERSION};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MARKER: &str = "goymusic-standalone.version";
const MAGIC: &str = "GoyMusic-Standalone/1\n";
const APP: &str = "goymusic-native.exe";
const PREFIX: &str = ".goymusic-update-";
const BACKUP: &str = "GOYMUSIC_PORTABLE_BACKUP";
const DIRS: [&str; 2] = ["tools", "tools/ffmpeg-licenses"];

// Программа заменяется последней. В пакет никогда не входят файлы профиля.
const FILES: [(&str, u64); 12] = [
    ("tools/ffmpeg.exe", 192 << 20),
    ("cacert.pem", 4 << 20),
    ("tools/certifi-LICENSE.txt", 1 << 20),
    ("tools/ffmpeg-licenses/BUILD.txt", 1 << 20),
    ("tools/ffmpeg-licenses/imageio-LICENSE.txt", 1 << 20),
    ("tools/ffmpeg-licenses/LICENSE.md", 1 << 20),
    ("tools/ffmpeg-licenses/COPYING.GPLv2", 1 << 20),
    ("tools/ffmpeg-licenses/COPYING.GPLv3", 1 << 20),
    ("tools/ffmpeg-licenses/COPYING.LGPLv2.1", 1 << 20),
    ("tools/ffmpeg-licenses/COPYING.LGPLv3", 1 << 20),
    (MARKER, 80),
    (APP, 128 << 20),
];

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn inspect(path: &Path, directory: bool) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(invalid());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
    }
    Ok(meta)
}

fn validate_dir(root: &Path, version: &str) -> io::Result<()> {
    inspect(root, true)?;
    for dir in DIRS {
        inspect(&root.join(dir), true)?;
    }
    for (name, cap) in FILES {
        let size = inspect(&root.join(name), false)?.len();
        if size == 0 || size > cap {
            return Err(invalid());
        }
    }
    if fs::read(root.join(MARKER))? != format!("{MAGIC}{version}\n").as_bytes() {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn install_dir() -> io::Result<PathBuf> {
    if !cfg!(windows) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let exe = std::env::current_exe()?;
    if !exe.file_name().is_some_and(|s| s.eq_ignore_ascii_case(APP)) {
        return Err(invalid());
    }
    let root = exe.parent().ok_or_else(invalid)?.canonicalize()?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
    }
    if root.parent().is_none() {
        return Err(invalid());
    }
    validate_dir(&root, VERSION)?;
    Ok(root)
}

fn create_tree(path: &Path) -> io::Result<()> {
    fs::create_dir(path)?;
    for dir in DIRS {
        fs::create_dir(path.join(dir))?;
    }
    Ok(())
}

// На время передачи из фоновой загрузки окну разрешаем переименование, но не запись.
struct Pinned {
    name: &'static str,
    file: File,
}

impl Pinned {
    fn open(root: &Path, name: &'static str) -> io::Result<Self> {
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
            };
            options
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(root.join(name))?;
        Ok(Self { name, file })
    }

    fn verify(&self, root: &Path) -> io::Result<()> {
        let other = Self::open(root, self.name)?;
        #[cfg(windows)]
        fn id(f: &File) -> io::Result<(u32, u32, u32)> {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
            };
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((
                info.dwVolumeSerialNumber,
                info.nFileIndexHigh,
                info.nFileIndexLow,
            ))
        }
        #[cfg(not(windows))]
        fn id(f: &File) -> io::Result<(u64, u64)> {
            use std::os::unix::fs::MetadataExt;
            let info = f.metadata()?;
            Ok((info.dev(), info.ino()))
        }
        if id(&self.file)? != id(&other.file)? {
            return Err(invalid());
        }
        Ok(())
    }
}

fn unpack(
    file: &mut File,
    next: &Path,
    version: &str,
    progress: &Transfer,
) -> io::Result<Vec<Pinned>> {
    let mut pins = Vec::with_capacity(FILES.len());
    file.rewind()?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| invalid())?;
    if zip.len() != FILES.len() {
        return Err(invalid());
    }
    let mut buffer = vec![0u8; 64 * 1024];
    for i in 0..zip.len() {
        let mut member = zip.by_index(i).map_err(|_| invalid())?;
        let (name, cap) = FILES
            .iter()
            .copied()
            .find(|(path, _)| path.as_bytes() == member.name_raw())
            .ok_or_else(invalid)?;
        let size = member.size();
        if !member.is_file() || member.is_symlink() || member.encrypted() || size == 0 || size > cap
        {
            return Err(invalid());
        }
        let mut output = File::create_new(next.join(name))?;
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        let mut remaining = size;
        loop {
            progress.check().map_err(|_| io::ErrorKind::Interrupted)?;
            let n = member.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            remaining = remaining.checked_sub(n as u64).ok_or_else(invalid)?;
            digest.update(&buffer[..n]);
            output.write_all(&buffer[..n])?;
        }
        if remaining != 0 {
            return Err(invalid());
        }
        output.sync_all()?;
        drop(output);
        let mut pin = Pinned::open(next, name)?;
        let mut actual = ring::digest::Context::new(&ring::digest::SHA256);
        let mut reader = (&mut pin.file).take(size + 1);
        loop {
            progress.check().map_err(|_| io::ErrorKind::Interrupted)?;
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            actual.update(&buffer[..n]);
        }
        if actual.finish().as_ref() != digest.finish().as_ref() {
            return Err(invalid());
        }
        pins.push(pin);
    }
    validate_dir(next, version)?;
    Ok(pins)
}

pub(super) struct Staged {
    pins: Vec<Pinned>,
    folder: tempfile::TempDir,
    target: String,
}

pub(super) fn prepare(file: &mut File, version: &str, progress: &Transfer) -> io::Result<Staged> {
    if feed::version(version).ok_or_else(invalid)? <= feed::version(VERSION).ok_or_else(invalid)? {
        return Err(invalid());
    }
    let root = install_dir()?;
    let folder = tempfile::Builder::new()
        .prefix(PREFIX)
        .rand_bytes(16)
        .tempdir_in(&root)?;
    let next = folder.path().join("next");
    create_tree(&next)?;
    create_tree(&folder.path().join("previous"))?;
    let pins = unpack(file, &next, version, progress)?;
    Ok(Staged {
        pins,
        folder,
        target: version.to_owned(),
    })
}

#[cfg(windows)]
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if to.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

impl Staged {
    pub(super) fn launch(self) -> io::Result<()> {
        let previous = self.apply(&install_dir()?, |root, backup| {
            Command::new(root.join(APP))
                .arg("--updated")
                .current_dir(root)
                .env(BACKUP, backup)
                .env_remove("GOYMUSIC_NATIVE_HANDOFF")
                .env_remove("GOYMUSIC_CA_BUNDLE")
                .env_remove("GOYMUSIC_FFMPEG")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map(|_| ())
        })?;
        // Блокировка привязана к прежней версии и освобождается ОС при завершении процесса.
        static PREVIOUS: std::sync::OnceLock<File> = std::sync::OnceLock::new();
        let _ = PREVIOUS.set(previous);
        Ok(())
    }

    fn apply(
        self,
        root: &Path,
        launch: impl FnOnce(&Path, &str) -> io::Result<()>,
    ) -> io::Result<File> {
        let stage = self.folder.path();
        if stage.parent() != Some(root) {
            return Err(invalid());
        }
        let backup = stage
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(invalid)?;
        let previous = stage.join("previous");
        let next = stage.join("next");
        validate_dir(root, VERSION)?;
        validate_dir(&next, &self.target)?;
        inspect(stage, true)?;
        inspect(&previous, true)?;
        for dir in DIRS {
            inspect(&previous.join(dir), true)?;
        }
        let owner = File::open(root.join(MARKER))?;
        owner.try_lock().map_err(io::Error::from)?;
        let mut version = String::new();
        (&owner).take(81).read_to_string(&mut version)?;
        if version != format!("{MAGIC}{VERSION}\n") {
            return Err(invalid());
        }
        let mut replaced = Vec::with_capacity(FILES.len() * 2);
        let mut change = |from: PathBuf, to: PathBuf| -> io::Result<()> {
            move_file(&from, &to)?;
            replaced.push((from, to));
            Ok(())
        };
        let result = (|| {
            for (name, _) in FILES {
                change(root.join(name), previous.join(name))?;
                change(next.join(name), root.join(name))?;
            }
            for pin in &self.pins {
                pin.verify(root)?;
            }
            launch(root, backup)
        })();
        if result.is_err() {
            // При отказе ОС сохраняем даже частично восстановленную резервную копию.
            let mut failed = false;
            for (from, to) in replaced.iter().rev() {
                failed |= retry_locked(|| move_file(to, from)).is_err();
            }
            if failed {
                let _ = self.folder.keep();
            }
        } else {
            // Windows освободит прежний EXE только после завершения этого процесса.
            let _ = self.folder.keep();
        }
        result.map(|_| owner)
    }
}

fn retry_locked<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for delay in [15, 30, 60, 120, 240] {
        match op() {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    op()
}

fn backup_dir(root: &Path, name: &str) -> io::Result<PathBuf> {
    let suffix = name.strip_prefix(PREFIX).ok_or_else(invalid)?;
    if suffix.len() != 16 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid());
    }
    let stage = root.join(name);
    let previous = stage.join("previous");
    inspect(&stage, true)?;
    inspect(&previous, true)?;
    inspect(&previous.join(MARKER), false)?;
    Ok(stage)
}

fn cleanup(root: &Path, name: &str) -> io::Result<()> {
    let stage = backup_dir(root, name)?;
    let previous = stage.join("previous");
    let marker = previous.join(MARKER);
    if inspect(&marker, false)?.len() > 80 {
        return Err(invalid());
    }
    let line = fs::read_to_string(marker)?;
    let version = line
        .strip_prefix(MAGIC)
        .and_then(|v| v.strip_suffix('\n'))
        .ok_or_else(invalid)?;
    if feed::version(version).ok_or_else(invalid)? >= feed::version(VERSION).ok_or_else(invalid)? {
        return Err(invalid());
    }
    validate_dir(&previous, version)?;
    for filename in std::iter::once(APP)
        .chain(
            FILES
                .iter()
                .map(|(name, _)| *name)
                .filter(|n| *n != APP && *n != MARKER),
        )
        .chain(std::iter::once(MARKER))
    {
        retry_locked(|| fs::remove_file(previous.join(filename)))?;
    }
    for dir in [previous, stage.join("next")] {
        inspect(&dir, true)?;
        inspect(&dir.join("tools"), true)?;
        for sub in DIRS.iter().rev() {
            fs::remove_dir(dir.join(sub))?;
        }
        fs::remove_dir(dir)?;
    }
    fs::remove_dir(stage)
}

static PENDING: std::sync::OnceLock<(PathBuf, String)> = std::sync::OnceLock::new();

pub(super) fn after_update() {
    let Some(name) = std::env::var(BACKUP).ok() else {
        return;
    };
    std::env::remove_var(BACKUP);
    if !std::env::args_os().any(|a| a == "--updated") {
        return;
    }
    let Ok(root) = install_dir() else {
        return;
    };
    let Ok(stage) = backup_dir(&root, &name) else {
        return;
    };
    let Ok(parent) = File::open(stage.join("previous").join(MARKER)) else {
        return;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match parent.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(_) => std::process::exit(4),
        }
    }
    let _ = PENDING.set((root, name));
}

pub(super) fn window_ready() {
    if let Some((root, name)) = PENDING.get() {
        let _ = std::thread::Builder::new()
            .name("release-cleanup".into())
            .spawn(move || {
                let _ = cleanup(root, name);
            });
    }
}

#[cfg(all(test, windows))]
mod smoke;

#[cfg(test)]
mod tests {
    use super::*;
    const NEXT: &str = "90.10.3";

    fn content(name: &str, version: &str) -> String {
        if name == MARKER {
            format!("{MAGIC}{version}\n")
        } else {
            format!("{name}:{version}")
        }
    }

    fn archive(wrong_name: Option<&str>, marker: &str) -> File {
        let mut writer = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for (name, _) in FILES {
            let path = if name == APP {
                wrong_name.unwrap_or(APP)
            } else {
                name
            };
            writer
                .start_file(
                    path,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(content(name, marker).as_bytes()).unwrap();
        }
        writer.finish().unwrap()
    }

    fn fill(dir: &Path, version: &str) {
        create_tree(dir).unwrap();
        for (name, _) in FILES {
            fs::write(dir.join(name), content(name, version)).unwrap();
        }
    }

    fn staged(root: &Path) -> Staged {
        let folder = tempfile::Builder::new()
            .prefix(PREFIX)
            .rand_bytes(16)
            .tempdir_in(root)
            .unwrap();
        fill(&folder.path().join("next"), NEXT);
        create_tree(&folder.path().join("previous")).unwrap();
        let pins = FILES
            .iter()
            .map(|(name, _)| Pinned::open(&folder.path().join("next"), name).unwrap())
            .collect();
        Staged {
            pins,
            folder,
            target: NEXT.into(),
        }
    }

    fn assert_install(root: &Path, version: &str) {
        for (name, _) in FILES {
            assert_eq!(
                fs::read(root.join(name)).unwrap(),
                content(name, version).as_bytes()
            );
        }
        assert_eq!(fs::read(root.join("queue.sqlite3")).unwrap(), b"private");
    }

    pub(super) fn initial() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Goy Music");
        fill(&root, VERSION);
        fs::write(root.join("queue.sqlite3"), "private").unwrap();
        (temp, root)
    }

    #[test]
    fn only_a_complete_matching_zip_is_accepted() {
        for path in [
            "../other",
            "other.exe",
            "GOYMUSIC-NATIVE.EXE",
            "tools\\old",
            "session.db",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let next = temp.path().join("next");
            create_tree(&next).unwrap();
            assert!(unpack(
                &mut archive(Some(path), NEXT),
                &next,
                NEXT,
                &Transfer::default()
            )
            .is_err());
            assert!(!temp.path().join("other").exists());
        }
        for (version, cancel, ok) in [
            (NEXT, false, true),
            (VERSION, false, false),
            (NEXT, true, false),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let next = temp.path().join("next");
            create_tree(&next).unwrap();
            let progress = Transfer::default();
            progress
                .cancelled
                .store(cancel, std::sync::atomic::Ordering::Release);
            assert_eq!(
                unpack(&mut archive(None, version), &next, NEXT, &progress).is_ok(),
                ok
            );
        }
    }

    #[test]
    fn rollback_restores_files_after_partial_swap_and_launch_failure() {
        let (_temp, root) = initial();
        let mut launched = false;
        let failure = staged(&root);
        fs::write(
            failure.folder.path().join("previous").join(MARKER),
            "occupied",
        )
        .unwrap();
        assert!(failure
            .apply(&root, |_, _| {
                launched = true;
                Ok(())
            })
            .is_err());
        assert!(!launched);
        assert_install(&root, VERSION);

        assert!(staged(&root)
            .apply(&root, |r, _| {
                assert_install(r, NEXT);
                Err(io::ErrorKind::PermissionDenied.into())
            })
            .is_err());
        assert_install(&root, VERSION);
        assert!(cleanup(&root, "../other").is_err());
    }

    #[test]
    fn never_adopts_an_unmarked_directory_or_another_install() {
        let (_temp, root) = initial();
        let (_other, second) = initial();
        let start = |_: &Path, _: &str| -> io::Result<()> { panic!("unexpected launch") };
        assert!(staged(&root).apply(&second, start).is_err());
        fs::remove_file(root.join(MARKER)).unwrap();
        assert!(staged(&root).apply(&root, start).is_err());
        assert_install(&second, VERSION);
    }

    #[test]
    fn substituted_file_fails_before_launch_and_rolls_back() {
        let (_temp, root) = initial();
        let package = staged(&root);
        let path = package.folder.path().join("next").join(APP);
        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::write(&path, "replaced").unwrap();
        assert!(package
            .apply(&root, |_, _| panic!("unexpected launch"))
            .is_err());
        assert_install(&root, VERSION);
    }

    #[test]
    fn successful_update_leaves_unrelated_files_alone() {
        let (_temp, root) = initial();
        staged(&root)
            .apply(&root, |dir, name| {
                assert!(name.starts_with(PREFIX));
                assert_eq!(
                    fs::read(dir.join(name).join("previous").join(APP))?,
                    content(APP, VERSION).as_bytes()
                );
                Ok(())
            })
            .unwrap();
        assert_install(&root, NEXT);
    }
}
