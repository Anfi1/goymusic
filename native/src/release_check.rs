use std::time::Duration;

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
    fn only_a_newer_stable_release_is_offered() {
        assert_eq!(newer("7.1.9", "version: 7.1.10\r\nfiles:").as_deref(), Some("7.1.10"));
        for invalid in ["7.1.8", "7.1.9", "7.1.10-beta.1", "7.1.10.1", "x", ""] {
            assert_eq!(newer("7.1.9", &format!("version: {invalid}")), None);
        }
    }
}
