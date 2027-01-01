use super::{feed::Package, Transfer};
use ring::digest::{Context, SHA512};
#[cfg(any(test, not(feature = "standalone")))]
use std::{
    fs,
    process::{Command, Stdio},
};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

pub(super) struct Verified {
    #[cfg(not(feature = "standalone"))]
    path: PathBuf,
    _lock: File,
    #[cfg(feature = "standalone")]
    staged: Option<super::portable::Staged>,
}

// Для ShellExecute при повышении прав нужен обычный путь к локальному файлу.
fn setup_path(path: &Path) -> Result<PathBuf, ()> {
    let dir = path.parent().ok_or(())?.canonicalize().map_err(|_| ())?;
    #[cfg(windows)]
    let dir = {
        use std::path::{Component, Prefix};
        let raw = dir.to_str().ok_or(())?;
        let local = Path::new(raw.strip_prefix(r"\\?\").unwrap_or(raw));
        if !matches!(local.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
            || local.canonicalize().map_err(|_| ())? != dir
        {
            return Err(());
        }
        local
    };
    Ok(dir.join(path.file_name().ok_or(())?))
}

impl Verified {
    pub(super) fn open(path: &Path, package: &Package, progress: &Transfer) -> Result<Self, ()> {
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            };
            // Между проверкой и CreateProcess нельзя подменить файл или открыть его на запись.
            options
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        progress.check()?;
        let path = setup_path(path)?;
        let file = options.open(&path).map_err(|_| ())?;
        let info = file.metadata().map_err(|_| ())?;
        if !info.is_file() || info.len() != package.bytes {
            return Err(());
        }
        let mut count = 0u64;
        let mut file_bytes = (&file).take(package.bytes + 1);
        let mut hash = Context::new(&SHA512);
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            progress.check()?;
            let n = file_bytes.read(&mut buf).map_err(|_| ())?;
            count += n as u64;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if count != package.bytes || hash.finish().as_ref() != package.hash {
            return Err(());
        }
        Ok(Self {
            #[cfg(not(feature = "standalone"))]
            path,
            _lock: file,
            #[cfg(feature = "standalone")]
            staged: None,
        })
    }

    #[cfg(feature = "standalone")]
    pub(super) fn stage(&mut self, version: &str, progress: &Transfer) -> Result<(), ()> {
        self.staged =
            Some(super::portable::prepare(&mut self._lock, version, progress).map_err(|_| ())?);
        Ok(())
    }

    #[cfg(feature = "standalone")]
    pub(super) fn launch(self) -> io::Result<()> {
        self.staged.ok_or(io::ErrorKind::InvalidInput)?.launch()
    }

    #[cfg(not(feature = "standalone"))]
    pub(super) fn launch(self) -> io::Result<()> {
        let install = crate::electron_handoff::install_dir()?;
        let profile = crate::offline_start::electron_dir().ok_or(io::ErrorKind::NotFound)?;
        if !rust_selected(&profile) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        command(&self.path, &install)?.spawn().map(|_| ())
    }
}

#[cfg(any(test, not(feature = "standalone")))]
fn rust_selected(profile: &Path) -> bool {
    let path = profile.join("player-mode.json");
    if !fs::symlink_metadata(&path).is_ok_and(|s| s.is_file() && s.len() <= 256) {
        return false;
    }
    #[derive(serde::Deserialize)]
    struct Mode {
        mode: String,
    }
    File::open(path)
        .ok()
        .and_then(|f| serde_json::from_reader::<_, Mode>(f.take(257)).ok())
        .is_some_and(|saved| saved.mode == "rust")
}

#[cfg(any(test, not(feature = "standalone")))]
fn command(setup: &Path, install: &Path) -> io::Result<Command> {
    let dir = install.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    if !install.is_absolute()
        || !setup.is_absolute()
        || dir.contains('"')
        || dir.chars().any(char::is_control)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(install.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
            || dir.ends_with(['\\', '/'])
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    let mut cmd = Command::new(setup);
    cmd.current_dir(setup.parent().ok_or(io::ErrorKind::InvalidInput)?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove("GOYMUSIC_NATIVE_HANDOFF")
        .env_remove("GOYMUSIC_FFMPEG")
        .env_remove("GOYMUSIC_PYTHON")
        .env_remove("GOYMUSIC_CA_BUNDLE")
        .env_remove("GOYMUSIC_UPDATE_JOB")
        .env_remove("GOYMUSIC_UPDATE_VERSION")
        .args(["--updated", "/S"])
        .arg(format!("--goymusic-rust-parent={}", std::process::id()))
        .arg("--force-run");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // NSIS читает /D до конца командной строки, включая пробелы, без кавычек.
        cmd.raw_arg(format!("/D={dir}"));
    }
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_saved_rust_selection_permits_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("player-mode.json");
        assert!(!rust_selected(dir.path()));
        for value in [
            "{}",
            r#"{"mode":"electron"}"#,
            r#"{"mode":"rust","mode":"rust"}"#,
            "{",
        ] {
            fs::write(&path, value).unwrap();
            assert!(!rust_selected(dir.path()));
        }
        fs::write(&path, r#"{"mode":"rust"}"#).unwrap();
        assert!(rust_selected(dir.path()));
    }
    #[cfg(windows)]
    #[test]
    fn launch_requires_local_installation_and_absolute_paths() {
        let temp = tempfile::tempdir().unwrap();
        let file = setup_path(&temp.path().join("GoyMusic-Setup.exe")).unwrap();
        assert!(!file.to_str().unwrap().starts_with(r"\\?\"));
        let setup = Path::new(r"C:\Cache\GoyMusic-Setup.exe");
        for bad in [
            "relative",
            r"\\example.invalid\path\music",
            r"C:\",
            "C:\\a\nb",
            "C:\\a\"b",
        ] {
            assert!(command(setup, Path::new(bad)).is_err());
        }
        let ok = Path::new(r"D:\Program Files\Goy Music");
        assert!(command(setup, ok).is_ok());
        assert!(command(Path::new("setup.exe"), ok).is_err());
    }
}
