use std::time::Duration;

const SC_REFRESH_PROXY_URL: &str = "https://soundcloud.com/n/api/refresh-token";
const ACCESS_COOKIE: &str = "oauth_token";
const REFRESH_COOKIE: &str = "oauth_refresh_token";
const MAX_COOKIE_VALUE: usize = 8192;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unauthorized,
    Temporary,
    RetryAfter(Duration),
}

pub fn renew(access: &str, refresh: &str) -> Result<(String, Option<String>), Error> {
    let cookie = cookie_header(access, refresh)?;
    let mut cookie = ureq::http::HeaderValue::from_str(&cookie).map_err(|_| Error::Unauthorized)?;
    cookie.set_sensitive(true);
    let agent: ureq::Agent = crate::direct_network::agent(
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(8))),
    );
    let response = agent
        .post(SC_REFRESH_PROXY_URL)
        .header("Accept", "application/json")
        .header("Cookie", cookie)
        .send_empty()
        .map_err(|_| Error::Temporary)?;
    parse_response(response.status(), response.headers())
}

pub(crate) fn valid_cookie_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_COOKIE_VALUE
        && value.bytes().all(
            |byte| matches!(byte, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e),
        )
}

fn cookie_header(access: &str, refresh: &str) -> Result<String, Error> {
    if !valid_cookie_value(access) || !valid_cookie_value(refresh) {
        return Err(Error::Unauthorized);
    }
    Ok(format!(
        "{ACCESS_COOKIE}={access}; {REFRESH_COOKIE}={refresh}"
    ))
}

#[derive(PartialEq, Eq)]
enum CookieUpdate<'a> {
    Value(&'a str),
    Deleted,
}

fn parse_response(
    status: ureq::http::StatusCode,
    headers: &ureq::http::HeaderMap,
) -> Result<(String, Option<String>), Error> {
    if status == ureq::http::StatusCode::UNAUTHORIZED {
        return Err(Error::Unauthorized);
    }
    if status == ureq::http::StatusCode::TOO_MANY_REQUESTS {
        if let Some(seconds) = headers
            .get(ureq::http::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
        {
            return Err(Error::RetryAfter(Duration::from_secs(
                seconds.clamp(60, 3600),
            )));
        }
    }
    if !status.is_success() {
        return Err(Error::Temporary);
    }
    let (mut access, mut refresh) = (None, None);
    for header in headers.get_all(ureq::http::header::SET_COOKIE) {
        let header = header.to_str().map_err(|_| Error::Temporary)?;
        let mut parts = header.split(';');
        let Some((name, value)) = parts.next().and_then(|part| part.split_once('=')) else {
            continue;
        };
        let slot = match name.trim() {
            ACCESS_COOKIE => &mut access,
            REFRESH_COOKIE => &mut refresh,
            _ => continue,
        };
        let mut deleted = false;
        let mut valid_domain = true;
        for attribute in parts {
            let Some((name, value)) = attribute.trim().split_once('=') else {
                continue;
            };
            if name.eq_ignore_ascii_case("Max-Age") {
                deleted |= value
                    .trim()
                    .parse::<i64>()
                    .is_ok_and(|seconds| seconds <= 0);
            } else if name.eq_ignore_ascii_case("Domain") {
                valid_domain &= value
                    .trim()
                    .strip_prefix('.')
                    .unwrap_or(value.trim())
                    .eq_ignore_ascii_case("soundcloud.com");
            }
        }
        if !valid_domain {
            continue;
        }
        let value = value.trim();
        let update = if deleted || value.is_empty() {
            CookieUpdate::Deleted
        } else if valid_cookie_value(value) {
            CookieUpdate::Value(value)
        } else {
            return Err(Error::Temporary);
        };
        if slot.as_ref().is_some_and(|existing| existing != &update) {
            return Err(Error::Temporary);
        }
        *slot = Some(update);
    }
    match (access, refresh) {
        (Some(CookieUpdate::Deleted), _) | (_, Some(CookieUpdate::Deleted)) => {
            Err(Error::Unauthorized)
        }
        (Some(CookieUpdate::Value(access)), Some(CookieUpdate::Value(refresh))) => {
            Ok((access.to_owned(), Some(refresh.to_owned())))
        }
        (Some(CookieUpdate::Value(access)), None) => Ok((access.to_owned(), None)),
        (None, _) => Err(Error::Temporary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::http::{header::SET_COOKIE, HeaderMap, HeaderValue, StatusCode};

    fn response(
        status: StatusCode,
        cookies: &[&'static str],
    ) -> Result<(String, Option<String>), Error> {
        let mut headers = HeaderMap::new();
        for cookie in cookies {
            headers.append(SET_COOKIE, HeaderValue::from_static(cookie));
        }
        parse_response(status, &headers)
    }

    #[test]
    fn refresh_accepts_separate_cookie_headers_and_preserves_unrotated_refresh() {
        let access = "oauth_token=fixture-access; Secure; Domain=.soundcloud.com; Expires=Wed, 21 Oct 2037 07:28:00 GMT";
        let refresh = "oauth_refresh_token=fixture-refresh; Secure; HttpOnly; Path=/";
        let ignored = "other_session=fixture-ignored; Secure; HttpOnly";
        assert!(
            matches!(response(StatusCode::OK, &[access, ignored, refresh]), Ok((a, Some(r))) if a == "fixture-access" && r == "fixture-refresh")
        );
        assert!(
            matches!(response(StatusCode::OK, &[access]), Ok((a, None)) if a == "fixture-access")
        );
    }

    #[test]
    fn refresh_rejects_bad_values_ambiguous_headers_and_invalid_domains() {
        for value in [
            "",
            "fake\r\nExtra: injected",
            "fake; extra=1",
            "\"fake\"",
            "fake,other",
            "fake value",
        ] {
            assert!(matches!(
                cookie_header(value, "fixture-refresh"),
                Err(Error::Unauthorized)
            ));
            assert!(matches!(
                cookie_header("fixture-access", value),
                Err(Error::Unauthorized)
            ));
        }
        assert!(matches!(
            response(StatusCode::OK, &["oauth_token=one", "oauth_token=two"]),
            Err(Error::Temporary)
        ));
        assert!(matches!(
            response(StatusCode::OK, &["oauth_token=one; Domain=example.test"]),
            Err(Error::Temporary)
        ));
        assert!(matches!(
            response(StatusCode::OK, &["oauth_token=one, other=two"]),
            Err(Error::Temporary)
        ));
    }

    #[test]
    fn refresh_respects_bounded_retry_after() {
        for (requested, seconds) in [("1", 60), ("180", 180), ("99999", 3600)] {
            let mut headers = HeaderMap::new();
            headers.insert(
                ureq::http::header::RETRY_AFTER,
                HeaderValue::from_static(requested),
            );
            assert!(
                matches!(parse_response(StatusCode::TOO_MANY_REQUESTS, &headers),
                Err(Error::RetryAfter(delay)) if delay == Duration::from_secs(seconds))
            );
        }
    }

    #[test]
    fn refresh_distinguishes_revocation_from_transient_errors() {
        assert!(matches!(
            response(StatusCode::UNAUTHORIZED, &[]),
            Err(Error::Unauthorized)
        ));
        assert!(matches!(
            response(StatusCode::OK, &["oauth_token="]),
            Err(Error::Unauthorized)
        ));
        assert!(matches!(
            response(
                StatusCode::OK,
                &[
                    "oauth_token=fixture-access",
                    "oauth_refresh_token=fixture-refresh; Max-Age=0"
                ]
            ),
            Err(Error::Unauthorized)
        ));
        for status in [
            StatusCode::FOUND,
            StatusCode::FORBIDDEN,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::BAD_GATEWAY,
        ] {
            assert!(matches!(response(status, &[]), Err(Error::Temporary)));
        }
        assert!(matches!(
            response(StatusCode::OK, &[]),
            Err(Error::Temporary)
        ));
    }
}
