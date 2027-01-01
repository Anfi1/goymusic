use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine as _;
use serde_json::Value;
use url::Url;

const MAX_QUERY_FIELDS: usize = 256;
const MAX_EPOCH_DIGITS: usize = 12;
const MAX_EPOCH: i64 = 999_999_999_999;
const MAX_POLICY_LEN: usize = 8192;
const NO_DEADLINE_CAP: i64 = 600;

pub(crate) fn expiry(url: &str, now: i64, fallback: i64) -> Option<i64> {
    if fallback <= 0 {
        return None;
    }
    let parsed = Url::parse(url).ok()?;
    let mut min_deadline: Option<i64> = None;
    let mut fields = 0usize;

    for (key, value) in parsed.query_pairs() {
        fields += 1;
        if fields > MAX_QUERY_FIELDS {
            return None;
        }
        if key.eq_ignore_ascii_case("expire")
            || key.eq_ignore_ascii_case("expires")
            || key.eq_ignore_ascii_case("exp")
        {
            if let Some(ts) = parse_epoch_str(&value) {
                min_deadline = Some(min_deadline.map_or(ts, |cur| cur.min(ts)));
            }
        } else if key.eq_ignore_ascii_case("policy") {
            let ts = parse_policy(&value)?;
            min_deadline = Some(min_deadline.map_or(ts, |cur| cur.min(ts)));
        }
    }

    let result = match min_deadline {
        Some(deadline) => deadline.min(now.checked_add(fallback)?),
        None => now.checked_add(fallback.min(NO_DEADLINE_CAP))?,
    };

    if result <= now || result <= 0 {
        return None;
    }
    Some(result)
}

fn parse_epoch_str(raw: &str) -> Option<i64> {
    if raw.is_empty() || raw.len() > MAX_EPOCH_DIGITS || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<i64>().ok()
}

fn parse_policy(raw: &str) -> Option<i64> {
    if raw.is_empty() || raw.len() > MAX_POLICY_LEN || !raw.is_ascii() {
        return None;
    }
    let mut b64 = String::with_capacity(raw.len());
    for b in raw.bytes() {
        b64.push(match b {
            b'-' => '+',
            b'_' => '=',
            b'~' => '/',
            _ => b as char,
        });
    }
    let decoded = if b64.ends_with('=') {
        STANDARD.decode(&b64)
    } else {
        STANDARD_NO_PAD.decode(&b64)
    }
    .ok()?;
    let json: Value = serde_json::from_slice(&decoded).ok()?;
    let statements = json.as_object()?.get("Statement")?.as_array()?;
    let mut min_deadline: Option<i64> = None;

    for stmt in statements {
        let epoch_val = stmt
            .get("Condition")?
            .get("DateLessThan")?
            .get("AWS:EpochTime")?;
        let ts = match epoch_val {
            Value::Number(n) => n.as_i64().filter(|&v| (0..=MAX_EPOCH).contains(&v))?,
            Value::String(s) => parse_epoch_str(s)?,
            _ => return None,
        };
        min_deadline = Some(min_deadline.map_or(ts, |cur| cur.min(ts)));
    }

    min_deadline
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_policy(json: &str, padded: bool) -> String {
        let raw = if padded {
            STANDARD.encode(json)
        } else {
            STANDARD_NO_PAD.encode(json)
        };
        raw.chars()
            .map(|c| match c {
                '+' => '-',
                '=' => '_',
                '/' => '~',
                _ => c,
            })
            .collect()
    }

    #[test]
    fn query_deadline_and_fallback_cap() {
        let now = 1_700_000_000;
        let url = "https://cdn.example.test/track?EXPIRE=1700000500&Exp=1700000200&expires=bad";
        assert_eq!(expiry(url, now, 3600), Some(1_700_000_200));
        assert_eq!(expiry(url, now, 100), Some(1_700_000_100));
        assert_eq!(
            expiry("https://cdn.example.test/track?expire=0", now, 3600),
            None
        );
    }

    #[test]
    fn no_deadlines_uses_capped_fallback() {
        let now = 1_700_000_000;
        let url = "https://cdn.example.test/track?fixture=1";
        assert_eq!(expiry(url, now, 3600), Some(now + 600));
        assert_eq!(expiry(url, now, 120), Some(now + 120));
    }

    #[test]
    fn policy_padded_unpadded_and_malformed() {
        let now = 1_700_000_000;
        let p_int = encode_policy(
            r#"{"Statement":[{"Resource":"https://cdn.example.test/>>>>>?????","Condition":{"DateLessThan":{"AWS:EpochTime":1700000300}}}]}"#,
            true,
        );
        assert!(p_int.contains('-') && p_int.contains('~') && p_int.contains('_'));
        let u1 = format!("https://cdn.example.test/track?Policy={p_int}");
        assert_eq!(expiry(&u1, now, 3600), Some(1_700_000_300));

        let p_str = encode_policy(
            r#"{"Statement":[{"Resource":"https://cdn.example.test/a/>>>>?????","Condition":{"DateLessThan":{"AWS:EpochTime":"1700000250"}}}]}"#,
            false,
        );
        assert!(p_str.contains('-') && p_str.contains('~') && !p_str.contains('_'));
        let u2 = format!("https://cdn.example.test/track?policy={p_str}&expire=1700000500");
        assert_eq!(expiry(&u2, now, 3600), Some(1_700_000_250));

        let bad = "https://cdn.example.test/track?policy=not!base64&expire=1700000500";
        assert_eq!(expiry(bad, now, 3600), None);
    }

    #[test]
    fn rejects_invalid_url_expired_and_overflow() {
        let now = 1_700_000_000;
        assert_eq!(expiry("not a url", now, 600), None);
        assert_eq!(
            expiry("https://cdn.example.test/a?expire=1700000000", now, 600),
            None
        );
        assert_eq!(
            expiry("https://cdn.example.test/a?expire=1700000100", now, 0),
            None
        );
        assert_eq!(expiry("https://cdn.example.test/a", i64::MAX - 5, 60), None);
        assert_eq!(
            expiry(
                "https://cdn.example.test/a?expire=1700000100",
                i64::MAX - 5,
                60
            ),
            None
        );
    }

    #[test]
    fn enforces_query_field_and_policy_limits() {
        let now = 1_700_000_000;
        let mut pairs = Vec::with_capacity(256);
        for i in 0..255 {
            pairs.push(format!("k{i}=1"));
        }
        pairs.push("expire=1700000300".to_string());
        let ok_url = format!("https://cdn.example.test/a?{}", pairs.join("&"));
        assert_eq!(expiry(&ok_url, now, 3600), Some(1_700_000_300));

        let over_url = format!("{ok_url}&extra=1");
        assert_eq!(expiry(&over_url, now, 3600), None);

        let long_policy = format!(
            "https://cdn.example.test/a?policy={}",
            "A".repeat(MAX_POLICY_LEN + 1)
        );
        assert_eq!(expiry(&long_policy, now, 3600), None);
    }
}
