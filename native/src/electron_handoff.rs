use std::ffi::OsStr;
use std::io::{self, BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

const ELECTRON_EXE: &str = "GoyMusic.exe";
const HANDOFF_ENV: &str = "GOYMUSIC_NATIVE_HANDOFF";

#[cfg(windows)]
const MAX_LINK_BYTES: usize = 32 * 1024;

#[cfg(windows)]
fn link_mailbox(root: &Path, owner: u32) -> PathBuf {
    root.join(format!("electron-link-{owner}"))
}

#[cfg(windows)]
pub fn send_link(root: &Path, owner: u32, link: &str) -> io::Result<()> {
    if link.len() > MAX_LINK_BYTES || crate::links::parse_deep_link(link).is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mailbox = link_mailbox(root, owner);
    let pending = mailbox.with_extension(format!("{}.tmp", std::process::id()));
    let result = std::fs::write(&pending, link).and_then(|_| std::fs::rename(&pending, &mailbox));
    if result.is_err() { let _ = std::fs::remove_file(pending); }
    result
}

#[cfg(windows)]
pub fn take_link(root: &Path) -> Option<crate::links::ParsedDeepLink> {
    let mailbox = link_mailbox(root, std::process::id());
    let consuming = mailbox.with_extension("read");
    std::fs::rename(mailbox, &consuming).ok()?;
    let mut link = String::new();
    let read = std::fs::File::open(&consuming).and_then(|file|
        file.take(MAX_LINK_BYTES as u64 + 1).read_to_string(&mut link));
    let _ = std::fs::remove_file(consuming);
    read.ok()?;
    crate::links::parse_deep_link(&link)
}

#[cfg(windows)]
pub fn reset_link_mailbox(root: &Path) {
    let mailbox = link_mailbox(root, std::process::id());
    let _ = std::fs::remove_file(mailbox.with_extension("read"));
    let _ = std::fs::remove_file(mailbox);
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedLogin {
    pub account: String,
    pub access: String,
}

static SHARED_LOGIN: std::sync::Mutex<Option<SharedLogin>> = std::sync::Mutex::new(None);

pub fn take_login() -> Option<SharedLogin> {
    SHARED_LOGIN.lock().ok()?.take()
}

fn read_login(pipe: &mut impl BufRead) -> io::Result<Option<SharedLogin>> {
    // Старый формат начинался с JSON очереди. Не забираем из нее ни одного байта.
    if pipe.fill_buf()?.first() != Some(&b'@') { return Ok(None); }
    let mut line = Vec::new();
    pipe.take(17 * 1024).read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') { return Err(io::ErrorKind::InvalidData.into()); }
    Ok(serde_json::from_slice::<SharedLogin>(&line[1..]).ok().filter(|s| {
        !s.account.is_empty() && s.account.len() <= 20 && s.account.bytes().all(|c| c.is_ascii_digit())
            && crate::sc_refresh::valid_cookie_value(&s.access)
    }))
}

pub fn receive(root: &Path) -> io::Result<()> {
    let mut pipe = std::io::stdin().lock();
    let login = read_login(&mut pipe)?;
    crate::queue::import_electron_queue(root, &mut pipe)?;
    // При собственной очереди Rust не разбирает снимок, но должен освободить канал отправителя.
    let mut tail = pipe.take(8 * 1024 * 1024 + 1);
    std::io::copy(&mut tail, &mut std::io::sink())?;
    if tail.limit() == 0 { return Err(io::ErrorKind::InvalidData.into()); }
    if let Ok(mut slot) = SHARED_LOGIN.lock() { *slot = login; }
    Ok(())
}

fn packaged_install_dir(native_exe: &Path) -> Option<&Path> {
    let native_dir = native_exe.parent()?;
    let resources = native_dir.parent()?;
    if !native_exe.is_absolute()
        || native_exe.components().any(|part| matches!(part, Component::ParentDir))
        || !native_exe.file_name()?.eq_ignore_ascii_case("goymusic-native.exe")
        || !native_dir.file_name()?.eq_ignore_ascii_case("native")
        || !resources.file_name()?.eq_ignore_ascii_case("resources")
    {
        return None;
    }

    let install = resources.parent()?;
    let regular_file = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|info| info.is_file());
    (regular_file(native_exe) && regular_file(&install.join(ELECTRON_EXE))).then_some(install)
}

pub(crate) fn install_dir() -> io::Result<PathBuf> {
    if !cfg!(windows) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Electron handoff requires Windows"));
    }
    let native_exe = std::env::current_exe()?;
    packaged_install_dir(&native_exe).map(Path::to_path_buf)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Packaged GoyMusic.exe was not found"))
}

pub fn available() -> bool {
    if cfg!(feature = "standalone") { return false; }
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| install_dir().is_ok())
}

fn is_handoff_env(key: &OsStr) -> bool {
    let key = key.to_string_lossy().to_ascii_uppercase();
    key == HANDOFF_ENV || key == "GOYMUSIC_ELECTRON_PROFILE" || key.starts_with("GOYMUSIC_IMPORT_") || key.starts_with("GOYMUSIC_QA_") || key.starts_with("QA_")
}

pub fn command() -> io::Result<Command> {
    let install = install_dir()?;
    let mut command = Command::new(install.join(ELECTRON_EXE));
    // Канал READY уже закрыт первым Electron. Не передаем его новому процессу.
    command.current_dir(install)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for (key, _) in std::env::vars_os().filter(|(key, _)| is_handoff_env(key)) {
        command.env_remove(key);
    }
    command.env_remove("GOYMUSIC_UPDATE_JOB").env_remove("GOYMUSIC_UPDATE_VERSION");
    Ok(command)
}

pub fn launch() -> io::Result<Child> {
    command()?.arg("--return-to-electron").spawn()
}

pub fn notify_ready() {
    if !cfg!(windows)
        || std::env::var_os(HANDOFF_ENV).as_deref() != Some(OsStr::new("1"))
        || !std::env::args_os().skip(1).any(|arg| arg == "--from-electron")
    {
        return;
    }
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "GOYMUSIC_NATIVE_READY");
    let _ = stdout.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reads_sc_header_without_touching_queue_or_old_launches() {
        let queue = br#"{"entries":[]}"#;
        let mut old = queue.as_slice();
        assert!(read_login(&mut old).unwrap().is_none());
        assert_eq!(old, queue);
        let mut input = &b"@{\"account\":\"42\",\"access\":\"fixture\"}\n{\"entries\":[]}"[..];
        assert_eq!(read_login(&mut input).unwrap().unwrap().account, "42");
        assert_eq!(input, queue);
        assert!(read_login(&mut &b"@{}\n"[..]).unwrap().is_none());
        assert!(read_login(&mut &b"@incomplete"[..]).is_err());
    }

    #[test]
    fn resolves_only_the_fixed_executable_next_to_the_packaged_resources() {
        let temp = tempfile::tempdir().unwrap();
        let install = temp.path();
        let native = install.join("resources/native/goymusic-native.exe");
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        fs::write(&native, []).unwrap();
        assert_eq!(packaged_install_dir(&native), None);

        let electron = install.join(ELECTRON_EXE);
        fs::create_dir(&electron).unwrap();
        assert_eq!(packaged_install_dir(&native), None);
        fs::remove_dir(&electron).unwrap();
        fs::write(&electron, []).unwrap();
        assert_eq!(packaged_install_dir(&native), Some(install));
    }

    #[test]
    fn rejects_standalone_and_misplaced_native_executables() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(ELECTRON_EXE), []).unwrap();
        for path in [
            "target/release/goymusic-native.exe",
            "resources/goymusic-native.exe",
            "resources/preview/goymusic-native.exe",
            "resources/native/other.exe",
        ] {
            let candidate = temp.path().join(path);
            fs::create_dir_all(candidate.parent().unwrap()).unwrap();
            fs::write(&candidate, []).unwrap();
            assert_eq!(packaged_install_dir(&candidate), None);
        }
        assert_eq!(packaged_install_dir(Path::new("resources/native/goymusic-native.exe")), None);
    }

    #[test]
    fn removes_handoff_and_qa_environment_keys_case_insensitively() {
        for key in ["GOYMUSIC_NATIVE_HANDOFF", "goymusic_qa_script", "QaFixture", "Qa_Fixture", "PATH"] {
            let expected = ["GOYMUSIC_NATIVE_HANDOFF", "goymusic_qa_script", "Qa_Fixture"].contains(&key);
            assert_eq!(is_handoff_env(OsStr::new(key)), expected, "{key}");
        }
    }
}
