use base64::{engine::general_purpose::STANDARD, Engine as _};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Package {
    pub version: String,
    pub filename: String,
    pub bytes: u64,
    pub hash: [u8; 64],
}

pub(super) fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.');
    let major = parse_component(parts.next()?)?;
    let minor = parse_component(parts.next()?)?;
    let patch = parse_component(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some([major, minor, patch])
}

fn parse_component(part: &str) -> Option<u32> {
    let bytes = part.as_bytes();
    if bytes.is_empty() || (bytes.len() > 1 && bytes[0] == b'0') {
        return None;
    }

    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    part.parse().ok()
}

// В манифесте сборки используются простые значения без экранирования.
fn parse_scalar(rest: &str) -> Option<&str> {
    if !matches!(rest.as_bytes().first(), Some(b' ' | b'\t')) {
        return None;
    }
    let t = rest.trim_matches([' ', '\t']);
    let raw = if let Some(s) = t.strip_prefix('\'') {
        s.strip_suffix('\'').filter(|v| !v.contains('\''))?
    } else if let Some(s) = t.strip_prefix('"') {
        s.strip_suffix('"').filter(|v| !v.contains(['"', '\\']))?
    } else if t.contains(['\'', '"', '\\', '#', ' ', '\t'])
        || t.starts_with([
            '&', '*', '!', '|', '>', '{', '[', '?', '-', ':', '%', '@', '`',
        ])
    {
        return None;
    } else {
        t
    };
    (!raw.trim().is_empty() && !raw.bytes().any(|b| b < 0x20 || b == 0x7f)).then_some(raw)
}

fn parse_version_value(rest: &str) -> Option<(&str, [u32; 3])> {
    let raw = parse_scalar(rest)?;
    Some((raw, version(raw)?))
}

fn parse_sha512(rest: &str) -> Option<[u8; 64]> {
    let raw = parse_scalar(rest).filter(|s| s.len() == 88)?;
    STANDARD.decode(raw).ok()?.try_into().ok()
}

fn parse_size(rest: &str) -> Option<u64> {
    let raw = parse_scalar(rest)?;
    let b = raw.as_bytes();
    (!b.is_empty() && b[0] != b'0' && b.iter().all(u8::is_ascii_digit))
        .then(|| raw.parse::<u64>().ok().filter(|&n| n < (1 << 30)))
        .flatten()
}

fn set_once<T>(slot: &mut Option<T>, val: Option<T>) -> Result<(), ()> {
    if slot.is_some() {
        return Err(());
    }
    *slot = Some(val.ok_or(())?);
    Ok(())
}

pub(super) fn check(current: &str, feed: &str) -> Result<Option<String>, ()> {
    let current = version(current).ok_or(())?;
    let mut found = None;
    for line in feed.strip_prefix('\u{FEFF}').unwrap_or(feed).lines() {
        if let Some(rest) = line.strip_prefix("version:") {
            set_once(&mut found, parse_version_value(rest))?;
        }
    }
    let (latest_raw, latest) = found.ok_or(())?;
    Ok((latest > current).then(|| latest_raw.to_owned()))
}

pub(super) fn filename(version: &str) -> String {
    if cfg!(feature = "standalone") {
        format!("GoyMusic-Standalone-{version}.zip")
    } else {
        format!("GoyMusic-Setup-{version}.exe")
    }
}

// Принимаем ровно один файл своего канала.
pub(super) fn package(doc: &str) -> Result<Package, ()> {
    let (mut ver, mut path, mut top_hash, mut rel_date) = (None, None, None, None);
    let (mut file_url, mut file_hash, mut file_size) = (None, None, None);
    let (mut saw_files, mut in_files, mut saw_item) = (false, false, false);
    for line in doc.strip_prefix('\u{FEFF}').unwrap_or(doc).lines() {
        if line.contains('\r') {
            return Err(());
        }
        if line.trim_matches([' ', '\t']).is_empty() {
            continue;
        }
        if let Some(item) = line
            .strip_prefix("  - ")
            .or_else(|| line.strip_prefix("    "))
        {
            if !in_files || line.starts_with("  - ") == saw_item {
                return Err(());
            }
            saw_item = true;
            match item.split_once(':') {
                Some(("url", r)) => set_once(&mut file_url, parse_scalar(r))?,
                Some(("sha512", r)) => set_once(&mut file_hash, parse_sha512(r))?,
                Some(("size", r)) => set_once(&mut file_size, parse_size(r))?,
                _ => return Err(()),
            }
            continue;
        }
        in_files = false;
        match line.split_once(':') {
            Some(("version", r)) => set_once(&mut ver, parse_version_value(r).map(|v| v.0))?,
            Some(("files", r)) if !saw_files && r.trim_matches([' ', '\t']).is_empty() => {
                (saw_files, in_files) = (true, true)
            }
            Some(("path", r)) => set_once(&mut path, parse_scalar(r))?,
            Some(("sha512", r)) => set_once(&mut top_hash, parse_sha512(r))?,
            Some(("releaseDate", r)) => set_once(&mut rel_date, parse_scalar(r))?,
            _ => return Err(()),
        }
    }
    let (ver, hash, bytes) = (ver.ok_or(())?, file_hash.ok_or(())?, file_size.ok_or(())?);
    let filename = filename(ver);
    if file_url != Some(filename.as_str())
        || path != Some(filename.as_str())
        || top_hash != Some(hash)
    {
        return Err(());
    }
    Ok(Package {
        version: ver.to_owned(),
        filename,
        bytes,
        hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_semver() {
        assert_eq!(version("0.0.0"), Some([0, 0, 0]));
        assert_eq!(version("1.2.3"), Some([1, 2, 3]));
        assert_eq!(version("10.20.30"), Some([10, 20, 30]));
        assert_eq!(
            version("4294967295.0.4294967295"),
            Some([u32::MAX, 0, u32::MAX])
        );
    }

    #[test]
    fn rejects_invalid_semver() {
        let cases = [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1..2",
            "1.2.",
            ".1.2",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "00.0.0",
            "1.2.00",
            " 1.2.3",
            "1.2.3 ",
            "1. 2.3",
            "1.2.3\n",
            "1.2.3\r",
            "1.2.3\t",
            "+1.2.3",
            "-1.2.3",
            "1.+2.3",
            "1.-2.3",
            "4294967296.0.0",
            "0.4294967296.0",
            "0.0.4294967296",
            "99999999999999999999.0.0",
            "v1.2.3",
            "1.2.3-beta.1",
            "1.2.3+build.1",
            "^1.2.3",
            ">=1.2.3",
            "~1.2.3",
            "\u{0661}.2.3",
        ];

        for input in cases {
            assert_eq!(version(input), None, "expected None for {input:?}");
        }
    }

    #[test]
    fn compares_versions_numerically() {
        assert_eq!(check("1.9.9", "version: 2.0.0\n"), Ok(Some("2.0.0".into())));
        assert_eq!(
            check("1.9.0", "version: 1.10.0\n"),
            Ok(Some("1.10.0".into()))
        );
        assert_eq!(check("6.5.2", "version: 6.5.3\n"), Ok(Some("6.5.3".into())));
        assert_eq!(check("6.5.2", "version: 6.5.2\n"), Ok(None));
        assert_eq!(check("6.5.2", "version: 6.5.1\n"), Ok(None));
        assert_eq!(check("6.5.2", "version: 6.4.9\n"), Ok(None));
        assert_eq!(check("10.0.0", "version: 2.0.0\n"), Ok(None));
    }

    #[test]
    fn supports_quotes_crlf_bom_and_unrelated_yaml() {
        let feed = "\u{FEFF}---\r\n\
            # version: 9.9.9\r\n\
            versionExtra: 9.9.9\r\n\
            versions: 9.9.9\r\n\
            files:\r\n\
            \x20\x20- url: App-Setup-6.5.3.exe\r\n\
            \x20\x20\x20\x20version: 9.9.9\r\n\
            \tversion: 9.9.9\r\n\
            path: App-Setup-6.5.3.exe\r\n\
            sha512: abcdef==\r\n\
            version:   '6.5.3'  \t\r\n\
            releaseDate: '2026-01-01T00:00:00.000Z'\r\n";

        assert_eq!(check("6.5.2", feed), Ok(Some("6.5.3".into())));
        assert_eq!(
            check("6.5.2", "\u{FEFF}version: \"6.5.3\"\r\n"),
            Ok(Some("6.5.3".into()))
        );
        assert_eq!(
            check("6.5.2", "version:\t6.5.3\n"),
            Ok(Some("6.5.3".into()))
        );
    }

    #[test]
    fn rejects_missing_duplicate_and_malformed_feeds() {
        assert_eq!(check("bad", "version: 1.2.3\n"), Err(()));
        assert_eq!(check("1.0.0", ""), Err(()));
        assert_eq!(check("1.0.0", "versionExtra: 2.0.0\n"), Err(()));
        assert_eq!(check("1.0.0", "  version: 2.0.0\n"), Err(()));
        assert_eq!(check("1.0.0", "\tversion: 2.0.0\n"), Err(()));
        assert_eq!(check("1.0.0", "- version: 2.0.0\n"), Err(()));
        assert_eq!(check("1.0.0", "# version: 2.0.0\n"), Err(()));
        assert_eq!(check("1.0.0", "\u{FEFF}\u{FEFF}version: 2.0.0\n"), Err(()));

        let invalid_feeds = [
            "version: 2.0.0\nversion: 2.0.0\n",
            "version: 2.0.0\nversion: 3.0.0\n",
            "version: 2.0.0\nversion: invalid\n",
            "version: invalid\nversion: 2.0.0\n",
            "version:\n",
            "version:   \n",
            "version:2.0.0\n",
            "version: ''\n",
            "version: \"\"\n",
            "version: '2.0.0\"\n",
            "version: \"2.0.0'\n",
            "version: '2.0.0\n",
            "version: \"2.0.0\n",
            "version: ' 2.0.0'\n",
            "version: \"2.0.0 \"\n",
            "version: 2.0.0 # comment\n",
            "version: '2.0.0' # comment\n",
            "version: \"2.0.0\" # comment\n",
            "version: '2.0.0' # 'comment'\n",
            "version: >=2.0.0\n",
            "version: ^2.0.0\n",
            "version: 2.0.0 - 3.0.0\n",
            "version: 2.0.0-rc.1\n",
            "version: 2.0.0+build.1\n",
            "version: v2.0.0\n",
            "version: 02.0.0\n",
            "version: +2.0.0\n",
            "version: 4294967296.0.0\n",
            "version: 2.0.0\r",
        ];

        for feed in invalid_feeds {
            assert_eq!(check("1.0.0", feed), Err(()), "expected Err for {feed:?}");
        }
    }
}
