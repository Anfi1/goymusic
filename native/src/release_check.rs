use std::{
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, TryRecvError},
        Arc,
    },
    time::{Duration, Instant},
};

mod download;
mod feed;
mod installer;
#[cfg(feature = "standalone")]
mod portable;
#[cfg(test)]
mod update_tests;
use download::Outcome;
use feed::version;
use installer::Verified;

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

#[derive(Default)]
struct Transfer {
    percent: AtomicU8,
    cancelled: AtomicBool,
}

impl Transfer {
    fn check(&self) -> Result<(), ()> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(())
        } else {
            Ok(())
        }
    }
}

pub struct Job {
    agent: Option<ureq::Agent>,
    result: mpsc::Receiver<Result<Outcome, ()>>,
    progress: Arc<Transfer>,
    deadline: Instant,
    ready: Option<Verified>,
}

impl Job {
    pub fn start_install(root: &Path, target: &str) -> io::Result<Self> {
        if !matches!((version(VERSION),version(target)),(Some(current),Some(offered)) if offered > current)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let target = target.to_owned();
        let root = root.to_path_buf();
        let agent = download::agent();
        let client = agent.clone();
        Self::start(agent, move |progress| {
            let doc = download::manifest(&client).map_err(|_| ())?;
            let result = download::prepare(&root, &doc, VERSION, &target, progress, |url| {
                Ok(download::get(&client, url)?.into_body().into_reader())
            })?;
            #[cfg(feature = "standalone")]
            if let Outcome::Ready(mut verified) = result {
                verified.stage(&feed::package(&doc)?.version, progress)?;
                return Ok(Outcome::Ready(verified));
            }
            Ok(result)
        })
    }

    fn start(
        agent: ureq::Agent,
        work: impl FnOnce(&Transfer) -> Result<Outcome, ()> + Send + 'static,
    ) -> io::Result<Self> {
        let (send, result) = mpsc::sync_channel(1);
        let progress = Arc::new(Transfer::default());
        let counter = progress.clone();
        std::thread::Builder::new()
            .name("release-download".into())
            .spawn(move || {
                let _ = send.send(work(&counter));
            })?;
        Ok(Self {
            agent: Some(agent),
            result,
            progress,
            ready: None,
            deadline: Instant::now() + Duration::from_secs(30 * 60),
        })
    }

    pub fn poll(&mut self) -> Option<State> {
        if self.ready.is_some() {
            return Some(State::Installing);
        }
        if Instant::now() >= self.deadline {
            self.progress.cancelled.store(true, Ordering::Release);
            return Some(State::Failed);
        }
        Some(match self.result.try_recv() {
            Ok(Ok(Outcome::Current)) => State::Current,
            Ok(Ok(Outcome::Changed(version))) => State::Available(version),
            Ok(Ok(Outcome::Ready(verified))) => {
                self.ready = Some(verified);
                State::Installing
            }
            Err(TryRecvError::Empty) => {
                State::Downloading(self.progress.percent.load(Ordering::Relaxed))
            }
            Ok(Err(())) | Err(TryRecvError::Disconnected) => State::Failed,
        })
    }

    pub fn cancel(self) {
        drop(self);
    }

    pub fn confirm(mut self) -> io::Result<()> {
        self.ready
            .take()
            .ok_or(io::ErrorKind::InvalidInput)?
            .launch()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancelled.store(true, Ordering::Release);
        if let Some(agent) = self.agent.take() {
            agent.shutdown();
        }
    }
}

pub const VERSION: &str = match (
    cfg!(feature = "standalone"),
    option_env!("GOYMUSIC_NATIVE_VERSION"),
) {
    (true, Some(version)) => version,
    _ => INTEGRATED_VERSION,
};

const INTEGRATED_VERSION: &str = match option_env!("npm_package_version") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

pub fn supported() -> bool {
    #[cfg(feature = "standalone")]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| portable::install_dir().is_ok())
    }
    #[cfg(not(feature = "standalone"))]
    {
        crate::electron_handoff::available()
    }
}

#[cfg(feature = "standalone")]
pub fn after_update() {
    portable::after_update()
}

#[cfg(feature = "standalone")]
pub fn window_ready() {
    portable::window_ready();
}

pub fn check() -> Result<Option<String>, ()> {
    let doc = download::manifest(&download::agent())?;
    #[cfg(feature = "standalone")]
    feed::package(&doc)?;
    feed::check(VERSION, &doc)
}

pub(crate) fn restarted() -> bool {
    supported() && std::env::args_os().any(|arg| arg == "--updated")
}

pub fn available() -> Option<String> {
    check().ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    fn fixture(status: u16, body: &[u8]) -> Result<Option<String>, ()> {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/latest.yml", server.local_addr().unwrap());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = [0; 4096];
                let mut used = 0;
                while !bytes[..used].windows(4).any(|s| s == b"\r\n\r\n") {
                    let n = socket.read(&mut bytes[used..]).unwrap();
                    assert!(n > 0);
                    used += n;
                }
                let request = String::from_utf8_lossy(&bytes[..used]).to_ascii_lowercase();
                assert!(request.starts_with("get /latest.yml "));
                assert!(!request.contains("authorization:") && !request.contains("cookie:"));
                write!(
                    socket,
                    "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                let _ = socket.write_all(body);
            });
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::from_secs(3)))
                .build()
                .into();
            download::read_manifest(agent.get(&url).call().map_err(|_| ())?)
                .and_then(|doc| feed::check("7.1.51", &doc))
        })
    }

    #[test]
    fn native_feed_distinguishes_current_new_and_unavailable() {
        assert_eq!(
            fixture(200, b"version: 7.1.52\n"),
            Ok(Some("7.1.52".into()))
        );
        assert_eq!(fixture(200, b"version: 7.1.51\n"), Ok(None));
        assert_eq!(fixture(404, b"version: 7.1.52\n"), Err(()));
        assert_eq!(fixture(200, b"<html>not a feed</html>"), Err(()));
        let mut too_big = b"version: 7.1.52\n".to_vec();
        too_big.resize(256 * 1024 + 1, b' ');
        assert_eq!(fixture(200, &too_big), Err(()));
    }

    #[test]
    fn closing_or_confirming_before_verification_never_starts_installation() {
        let (send, recv) = mpsc::channel::<()>();
        let mut job = Job::start(download::agent(), move |progress| {
            progress.percent.store(50, Ordering::Relaxed);
            let _ = recv.recv_timeout(Duration::from_secs(1));
            Err(())
        })
        .unwrap();
        assert!(matches!(job.poll(), Some(State::Downloading(0 | 50))));
        assert!(job.confirm().is_err());
        drop(send);
    }

    #[test]
    fn only_a_newer_stable_release_is_offered() {
        let newer = |current: &str, doc: &str| feed::check(current, doc).ok().flatten();
        assert_eq!(
            newer("7.1.9", "version: 7.1.10\r\nfiles:").as_deref(),
            Some("7.1.10")
        );
        for invalid in ["7.1.8", "7.1.9", "7.1.10-beta.1", "7.1.10.1", "x", ""] {
            assert_eq!(newer("7.1.9", &format!("version: {invalid}")), None);
        }
    }
}
