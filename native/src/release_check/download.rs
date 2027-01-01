use super::{feed, installer::Verified, Transfer};
use std::{
    io::{Read, Write},
    path::Path,
    sync::atomic::Ordering,
    time::{Duration, SystemTime},
};
use ureq::{http::Response, Agent, Body};
use url::Url;

const RELEASES: &str = "https://github.com/Anfi1/goymusic/releases";

const MANIFEST: &str = if cfg!(feature = "standalone") {
    "latest-native.yml"
} else {
    "latest.yml"
};
pub(super) const CACHE: &str = if cfg!(feature = "standalone") {
    "GoyMusic-Standalone.zip"
} else {
    "GoyMusic-Setup.exe"
};

pub(super) enum Outcome {
    Current,
    Changed(String),
    Ready(Verified),
}

pub(super) fn agent() -> Agent {
    crate::direct_network::agent(
        Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_per_read(Some(Duration::from_secs(25)))
            .timeout_global(Some(Duration::from_secs(30 * 60))),
    )
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && match url.host_str() {
            Some("github.com") => url.path().starts_with("/Anfi1/goymusic/releases/"),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com") => true,
            _ => false,
        }
}

pub(super) fn get(agent: &Agent, url: &str) -> Result<Response<Body>, ()> {
    let mut next = Url::parse(url).map_err(|_| ())?;
    let manifest = next.path_segments().and_then(Iterator::last) == Some(MANIFEST);
    let started = std::time::Instant::now();
    for _ in 0..=5 {
        if !allowed(&next) {
            return Err(());
        }
        let budget = if manifest {
            Duration::from_secs(12)
        } else {
            Duration::from_secs(30 * 60)
        };
        let left = budget.checked_sub(started.elapsed()).ok_or(())?;
        let response = agent
            .get(next.as_str())
            .config()
            .timeout_global(Some(left))
            .build()
            .header("User-Agent", "GoyMusic-Native/update")
            .header("Cache-Control", "no-cache")
            .header("Accept-Encoding", "identity")
            .call()
            .map_err(|_| ())?;
        match response.status().as_u16() {
            200 => return Ok(response),
            301 | 302 | 303 | 307 | 308 => {
                let location = response
                    .headers()
                    .get("location")
                    .ok_or(())?
                    .to_str()
                    .map_err(|_| ())?;
                next = next.join(location).map_err(|_| ())?;
            }
            _ => return Err(()),
        }
    }
    Err(())
}

fn latest_tag_from_location(location: &str) -> Option<String> {
    let url = Url::parse("https://github.com/Anfi1/goymusic/releases/latest")
        .ok()?
        .join(location)
        .ok()?;
    if !allowed(&url) {
        return None;
    }
    let tag = url.path().strip_prefix("/Anfi1/goymusic/releases/tag/")?;
    let tag = tag.trim_end_matches('/');
    (!tag.is_empty() && !tag.contains(['/', '?', '#', '\\'])).then(|| tag.to_owned())
}

pub(super) fn manifest(agent: &Agent) -> Result<String, ()> {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| ())?
        .as_millis();
    let tag = agent
        .get(&format!("{RELEASES}/latest?t={stamp}"))
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .header("User-Agent", "GoyMusic-Native/update")
        .header("Cache-Control", "no-cache")
        .call()
        .ok()
        .and_then(|resp| {
            let status = resp.status().as_u16();
            if !(301..=308).contains(&status) {
                return None;
            }
            resp.headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(latest_tag_from_location)
        });
    let url = match tag {
        Some(tag) => format!("{RELEASES}/download/{tag}/{MANIFEST}?t={stamp}"),
        None => format!("{RELEASES}/latest/download/{MANIFEST}?t={stamp}"),
    };
    read_manifest(get(agent, &url)?)
}

pub(super) fn read_manifest(mut response: Response<Body>) -> Result<String, ()> {
    if response.status().as_u16() != 200 {
        return Err(());
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .read_to_vec()
        .map_err(|_| ())?;
    String::from_utf8(bytes).map_err(|_| ())
}

pub(super) fn prepare<R: Read>(
    root: &Path,
    doc: &str,
    current: &str,
    target: &str,
    progress: &Transfer,
    fetch: impl FnOnce(&str) -> Result<R, ()>,
) -> Result<Outcome, ()> {
    let Some(latest) = feed::check(current, doc)? else {
        return Ok(Outcome::Current);
    };
    if feed::version(&latest).ok_or(())? < feed::version(target).ok_or(())? {
        return Ok(Outcome::Changed(latest));
    }
    let package = feed::package(doc)?;
    if package.version != latest {
        return Err(());
    }
    progress.check()?;
    let cache = root.join(CACHE);
    if let Ok(verified) = Verified::open(&cache, &package, progress) {
        progress.percent.store(100, Ordering::Relaxed);
        return Ok(Outcome::Ready(verified));
    }
    let url = format!(
        "{RELEASES}/download/v{}/{}",
        package.version, package.filename
    );
    progress.check()?;
    let mut input = fetch(&url)?;
    let mut output = tempfile::Builder::new()
        .prefix("update-")
        .tempfile_in(root)
        .map_err(|_| ())?;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut count = 0u64;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA512);
    loop {
        let n = input.read(&mut buffer).map_err(|_| ())?;
        progress.check()?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > package.bytes {
            return Err(());
        }
        hash.update(&buffer[..n]);
        output.write_all(&buffer[..n]).map_err(|_| ())?;
        progress
            .percent
            .store((count * 99 / package.bytes) as u8, Ordering::Relaxed);
    }
    if count != package.bytes || hash.finish().as_ref() != package.hash {
        return Err(());
    }
    output.as_file().sync_all().map_err(|_| ())?;
    progress.check()?;
    drop(output.persist(&cache).map_err(|_| ())?);
    let verified = Verified::open(&cache, &package, progress)?;
    progress.percent.store(100, Ordering::Relaxed);
    Ok(Outcome::Ready(verified))
}

#[test]
fn update_redirects_cannot_target_unrelated_hosts_or_protocols() {
    for bad in [
        "http://github.com/Anfi1/goymusic/releases/latest.yml",
        "https://github.com/example/releases/latest.yml",
        "https://github.com:8080/Anfi1/goymusic/releases/",
        "https://release-assets.githubusercontent.com.invalid/setup",
        "https://user@github.com/Anfi1/goymusic/releases/latest.yml",
        "https://127.0.0.1/",
    ] {
        assert!(!allowed(&Url::parse(bad).unwrap()));
    }
    for good in [
        format!("{RELEASES}/latest/download/latest.yml?t=1"),
        "https://release-assets.githubusercontent.com/path".to_owned(),
    ] {
        assert!(allowed(&Url::parse(&good).unwrap()));
    }
    assert_eq!(
        latest_tag_from_location("https://github.com/Anfi1/goymusic/releases/tag/v7.1.53"),
        Some("v7.1.53".to_owned())
    );
    assert_eq!(
        latest_tag_from_location("https://evil.example/Anfi1/goymusic/releases/tag/v7.1.53"),
        None
    );
}
