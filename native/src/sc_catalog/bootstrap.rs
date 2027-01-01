//! Публичная конфигурация веб-каталога. Сессия пользователя сюда не передается.
use std::io::Read;
use std::sync::LazyLock;
use std::time::Duration;

use regex::bytes::Regex;

use super::transport::UNAVAILABLE;

const HOME: &str = "https://soundcloud.com/";
const HTML_LIMIT: u64 = 2 * 1024 * 1024;
const SCRIPT_LIMIT: u64 = 8 * 1024 * 1024;
const MAX_SCRIPTS: usize = 12;

// Разрешаем только статические имена файлов с фиксированного CDN, без query и редиректов.
static SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?-u)(?i:<script)[ \t\r\n]+(?:[^<>]{0,1024}?[ \t\r\n]+)?src[ \t]*=[ \t]*["'](https://a-v2\.sndcdn\.com/assets/[A-Za-z0-9._-]{1,192}\.js)["']"#
).unwrap()
});
static PUBLIC_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?-u)(?:^|[^A-Za-z0-9_$])["']?client_id["']?[ \t\r\n]{0,24}[:=][ \t\r\n]{0,24}["']([a-zA-Z0-9]{20,128})["']"#
).unwrap()
});

fn scripts(html: &[u8]) -> Vec<&str> {
    let mut urls = Vec::new();
    for capture in SCRIPT.captures_iter(html) {
        let Some(url) = capture
            .get(1)
            .and_then(|m| std::str::from_utf8(m.as_bytes()).ok())
        else {
            continue;
        };
        if !urls.contains(&url) {
            if urls.len() == MAX_SCRIPTS {
                urls.remove(0);
            }
            urls.push(url);
        }
    }
    urls.reverse();
    urls
}

fn public_id(
    mut reader: impl Read,
    check: impl Fn() -> Result<(), String>,
) -> Result<Option<String>, String> {
    // Перекрытие больше максимальной длины поля с пробелами и кавычками.
    const OVERLAP: usize = 224;
    let mut bytes = [0; 16384 + OVERLAP];
    let mut len = 0;
    loop {
        check()?;
        let n = reader
            .read(&mut bytes[len..])
            .map_err(|_| UNAVAILABLE.to_owned())?;
        check()?;
        if n == 0 {
            return Ok(None);
        }
        len += n;
        if let Some(value) = PUBLIC_ID.captures(&bytes[..len]).and_then(|m| m.get(1)) {
            return Ok(std::str::from_utf8(value.as_bytes())
                .ok()
                .map(str::to_owned));
        }
        if len > OVERLAP {
            bytes.copy_within(len - OVERLAP..len, 0);
            len = OVERLAP;
        }
    }
}

#[derive(Debug)]
pub(super) enum Failure {
    Stop(String),
    Cooldown(&'static str, Duration),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        if error == UNAVAILABLE {
            Self::Cooldown(UNAVAILABLE, Duration::from_secs(3))
        } else {
            Self::Stop(error)
        }
    }
}

fn retry_delay(value: &str, now: Duration) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let parts: Vec<_> = value.split_ascii_whitespace().take(7).collect();
    let [_, day, month, year, time, "GMT"] = parts.as_slice() else {
        return None;
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| name == month)?
        + 1;
    let ms = super::timestamp(&format!("{year}-{month:02}-{day}T{time}Z"));
    (ms > 0).then(|| Duration::from_millis(ms).saturating_sub(now))
}

fn classify(status: u16, retry_after: Option<&str>, asset: bool) -> Result<bool, Failure> {
    let reason = match status {
        200 => return Ok(true),
        403 => "HTTP 403",
        429 => "HTTP 429",
        503 if retry_after.is_some() => "HTTP 503",
        404 | 410 | 500..=599 if asset => return Ok(false),
        _ => return Err(UNAVAILABLE.to_owned().into()),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let delay = retry_after
        .and_then(|s| retry_delay(s, now))
        .unwrap_or(Duration::from_secs(60))
        .clamp(Duration::from_secs(3), Duration::from_secs(86400));
    Err(Failure::Cooldown(reason, delay))
}

fn document(
    agent: &ureq::Agent,
    url: &str,
    remaining: Duration,
) -> Result<Option<ureq::Body>, Failure> {
    let mut request = agent
        .get(url)
        .config()
        .timeout_global(Some(remaining.min(Duration::from_secs(10))))
        .timeout_connect(Some(remaining.min(Duration::from_secs(4))))
        .timeout_recv_body(Some(remaining.min(Duration::from_secs(6))))
        .build()
        .header("User-Agent", "GoyMusic-Native/catalog");
    if url == HOME {
        request = request.header("Accept", "text/html");
    }
    let response = match request.call() {
        Ok(response) => response,
        Err(_) if url != HOME => return Ok(None),
        Err(_) => return Err(UNAVAILABLE.to_owned().into()),
    };
    let retry = response
        .headers()
        .get("Retry-After")
        .and_then(|v| v.to_str().ok());
    if classify(response.status().as_u16(), retry, url != HOME)? {
        Ok(Some(response.into_parts().1))
    } else {
        Ok(None)
    }
}

pub(super) fn load(
    agent: &ureq::Agent,
    remaining: impl Fn() -> Result<Duration, String>,
) -> Result<String, Failure> {
    let check = || remaining().map(|_| ());
    let mut body = document(agent, HOME, remaining()?)?.ok_or_else(|| UNAVAILABLE.to_owned())?;
    let html = super::super::read_catalog_body(&mut body, HTML_LIMIT, check, UNAVAILABLE)?;
    let locations = scripts(&html)
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    drop(html);
    for url in locations {
        let Some(mut body) = document(agent, &url, remaining()?)? else {
            continue;
        };
        let reader = body.with_config().limit(SCRIPT_LIMIT).reader();
        match public_id(reader, check) {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => continue,
            Err(error) if error == UNAVAILABLE => continue,
            Err(error) => return Err(error.into()),
        }
    }
    check()?;
    Err(UNAVAILABLE.to_owned().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn skip_only_failed_optional_assets_and_preserve_backoff() {
        assert!(!classify(502, None, true).unwrap());
        assert!(classify(502, None, false).is_err());
        assert!(
            matches!(classify(429, Some("120"), true), Err(Failure::Cooldown("HTTP 429", d)) if d.as_secs()==120)
        );
        assert!(
            matches!(classify(503, Some("12"), true), Err(Failure::Cooldown("HTTP 503", d)) if d.as_secs()==12)
        );
        assert!(matches!(
            classify(403, None, true),
            Err(Failure::Cooldown("HTTP 403", _))
        ));
        assert_eq!(
            retry_delay("Thu, 01 Jan 1970 00:01:07 GMT", Duration::from_secs(7)),
            Some(Duration::from_secs(60))
        );
        assert_eq!(retry_delay("unknown", Duration::ZERO), None);
    }

    #[test]
    fn only_deduplicated_static_assets_in_reverse_order() {
        let html = br#"
            <script src="https://a-v2.sndcdn.com/assets/first.js"></script>
            <script src="https://a-v2.sndcdn.com.evil.example/assets/x.js"></script>
            <script src="https://a-v2.sndcdn.com/assets/../x.js"></script>
            <script src="https://a-v2.sndcdn.com/assets/x.js?other=1"></script>
            <script src="https://a-v2.sndcdn.com/assets/first.js"></script>
            <script defer src='https://a-v2.sndcdn.com/assets/last-123.js'></script>
        "#;
        assert_eq!(
            scripts(html),
            [
                "https://a-v2.sndcdn.com/assets/last-123.js",
                "https://a-v2.sndcdn.com/assets/first.js"
            ]
        );
    }

    #[test]
    fn public_setting_can_cross_the_read_boundary() {
        for offset in [0, 16375, 16383, 16384] {
            let mut data = vec![b' '; offset];
            let public = "a".repeat(32);
            data.extend(format!("client_id : \"{public}\"").as_bytes());
            assert_eq!(
                public_id(Cursor::new(data), || Ok(())).unwrap(),
                Some(public)
            );
        }
        for field in ["other_client_id", "client_secret", "id"] {
            let data = format!("{field}=\"{}\"", "x".repeat(32));
            assert!(public_id(data.as_bytes(), || Ok(())).unwrap().is_none());
        }
    }

    #[test]
    fn cancellation_after_read_prevents_cache_publication() {
        let calls = std::cell::Cell::new(0);
        let fixture = format!("client_id=\"{}\"", "a".repeat(32));
        let result = public_id(fixture.as_bytes(), || {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Ok(())
            } else {
                Err("cancel".to_owned())
            }
        });
        assert!(matches!(result,Err(error) if error=="cancel"));
    }
}
