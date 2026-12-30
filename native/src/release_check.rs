use std::{fs, io, path::Path, process::{Child, Stdio}, time::{Duration, Instant}};

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Checking,
    Current,
    Available(String),
    Downloading(u8),
    Installing,
    Failed,
}

pub struct Job {
    child: Child,
    directory: tempfile::TempDir,
    deadline: Instant,
    installing: bool,
}

impl Job {
    pub fn start(root: &Path, target: Option<&str>) -> io::Result<Self> {
        let directory = tempfile::Builder::new().prefix("update-").rand_bytes(12).tempdir_in(root)?;
        let mut command = crate::electron_handoff::command()?;
        command.arg("--native-update")
            .env("GOYMUSIC_UPDATE_JOB", directory.path().file_name().unwrap())
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(version) = target { command.env("GOYMUSIC_UPDATE_VERSION", version); }
        let child = command.spawn()?;
        let seconds = if target.is_some() { 30 * 60 } else { 45 };
        Ok(Self { child, directory, deadline: Instant::now() + Duration::from_secs(seconds), installing: target.is_some() })
    }

    pub fn poll(&mut self) -> Option<State> {
        let exited = match self.child.try_wait() {
            Ok(Some(status)) if status.success() => true,
            Ok(None) if Instant::now() < self.deadline => false,
            _ => return Some(State::Failed),
        };
        let path = self.directory.path().join("status");
        let text = fs::read_to_string(path).unwrap_or_default();
        parse_status(&text, self.installing, exited)
    }

    pub fn cancel(mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    pub fn confirm(mut self) -> io::Result<()> {
        // Установщик ждет и подтверждения от плеера, и освобождения исполняемого файла.
        if self.child.try_wait()?.is_some() { return Err(io::ErrorKind::BrokenPipe.into()); }
        if let Err(error) = fs::File::create_new(self.directory.path().join("install")) {
            self.cancel();
            return Err(error);
        }
        let _ = self.directory.keep();
        Ok(())
    }
}

fn parse_status(text: &str, installing: bool, exited: bool) -> Option<State> {
    if exited {
        if text == "current" { return Some(State::Current); }
        if let Some(offered) = text.strip_prefix("available ").filter(|s| version(s).is_some()) {
            return Some(State::Available(offered.to_owned()));
        }
        return Some(State::Failed);
    }
    if installing && text == "ready" { return Some(State::Installing); }
    if installing {
        if let Some(progress) = text.strip_prefix("progress ").and_then(|s| s.parse::<u8>().ok()).filter(|p| *p <= 100) {
            return Some(State::Downloading(progress));
        }
    }
    None
}


pub const VERSION: &str = match option_env!("npm_package_version") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.');
    let parsed = [parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?];
    parts.next().is_none().then_some(parsed)
}

fn newer(current: &str, feed: &str) -> Option<String> {
    let latest = feed.lines().find_map(|line| line.strip_prefix("version:"))?.trim();
    (version(latest)? > version(current)?).then(|| latest.to_owned())
}

// Используем тот же стабильный канал. Установку и проверку пакета выполняет electron-updater.
pub fn available() -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .build().into();
    let mut response = agent.get("https://github.com/Anfi1/goymusic/releases/latest/download/latest.yml")
        .call().ok()?;
    let feed = response.body_mut().with_config().limit(256 * 1024).read_to_string().ok()?;
    newer(VERSION, &feed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_live_download_can_trigger_restart() {
        assert_eq!(parse_status("ready", true, false), Some(State::Installing));
        assert_eq!(parse_status("ready", false, false), None);
        assert_eq!(parse_status("ready", true, true), Some(State::Failed));
        assert_eq!(parse_status("progress 100", true, false), Some(State::Downloading(100)));
        assert_eq!(parse_status("progress 101", true, false), None);
        assert_eq!(parse_status("current", false, true), Some(State::Current));
        assert_eq!(parse_status("available 7.1.48", true, true), Some(State::Available("7.1.48".into())));
        assert_eq!(parse_status("available junk", false, true), Some(State::Failed));
        assert_eq!(parse_status("", true, true), Some(State::Failed));
    }
    #[test]
    fn only_a_newer_stable_release_is_offered() {
        assert_eq!(newer("7.1.9", "version: 7.1.10\r\nfiles:").as_deref(), Some("7.1.10"));
        for invalid in ["7.1.8", "7.1.9", "7.1.10-beta.1", "7.1.10.1", "x", ""] {
            assert_eq!(newer("7.1.9", &format!("version: {invalid}")), None);
        }
    }
}
