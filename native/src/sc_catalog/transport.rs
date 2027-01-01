use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant};

use serde_json::Value;
use url::Url;

use super::super::{check_call, CatalogCall};
use super::bootstrap::Failure;
use super::Read;

const ORIGIN: &str = "https://api-v2.soundcloud.com";
const BAD_URL: &str = "Invalid SoundCloud catalog URL";
pub(super) const UNAVAILABLE: &str = "SoundCloud catalog unavailable";
const TIMEOUT: &str = "SoundCloud catalog timed out";

static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
enum Bootstrap {
    Empty,
    Ready(Arc<str>),
    UnavailableUntil(Instant, &'static str),
}
static CLIENT_ID: Mutex<Bootstrap> = Mutex::new(Bootstrap::Empty);

pub(super) struct Client<'a> {
    token: Option<&'a str>,
    call: &'a CatalogCall,
    deadline: Instant,
}

impl<'a> Client<'a> {
    pub(super) fn new(token: Option<&'a str>, timeout: Duration, call: &'a CatalogCall) -> Self {
        Self {
            token: token.filter(|s| !s.trim().is_empty()),
            deadline: Instant::now() + timeout,
            call,
        }
    }

    fn remaining(&self) -> Result<Duration, String> {
        check_call(self.call)?;
        self.deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| TIMEOUT.into())
    }

    // Конкурирующие вкладки ждут один публичный идентификатор. Токен аккаунта в кеш не попадает.
    fn public_id(
        &self,
        cache: &Mutex<Bootstrap>,
        stale: Option<&Arc<str>>,
        bootstrap: impl FnOnce(bool) -> Result<String, Failure>,
    ) -> Result<Arc<str>, String> {
        let mut slot = loop {
            let remaining = self.remaining()?;
            match cache.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(err)) => break err.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    std::thread::sleep(remaining.min(Duration::from_millis(10)))
                }
            }
        };
        match &*slot {
            Bootstrap::Ready(value) if !stale.is_some_and(|id| Arc::ptr_eq(value, id)) => {
                return Ok(value.clone())
            }
            Bootstrap::UnavailableUntil(until, reason) if Instant::now() < *until => {
                return Err((*reason).into())
            }
            _ => {}
        }
        let result = bootstrap(stale.is_some());
        self.remaining()?;
        match result {
            Ok(id) => {
                let fresh: Arc<str> = id.into();
                *slot = Bootstrap::Ready(fresh.clone());
                Ok(fresh)
            }
            Err(Failure::Cooldown(reason, delay)) => {
                *slot = Bootstrap::UnavailableUntil(Instant::now() + delay, reason);
                Err(reason.into())
            }
            Err(Failure::Stop(error)) => Err(error),
        }
    }

    pub(super) fn public_client_id(&self) -> Result<String, String> {
        let agent = AGENT.get_or_init(crate::sc_likes::agent);
        self.public_id(&CLIENT_ID, None, |_| {
            super::bootstrap::load(agent, || self.remaining())
        })
        .map(|id| id.to_string())
    }

    pub(super) fn refresh_public_client_id(&self) -> Result<String, String> {
        let agent = AGENT.get_or_init(crate::sc_likes::agent);
        let stale = match &*CLIENT_ID.lock().unwrap_or_else(|e| e.into_inner()) {
            Bootstrap::Ready(id) => Some(id.clone()),
            _ => None,
        };
        self.public_id(&CLIENT_ID, stale.as_ref(), |_| {
            super::bootstrap::load(agent, || self.remaining())
        })
        .map(|id| id.to_string())
    }

    fn request(&self, url: Url) -> Result<Value, String> {
        let agent = AGENT.get_or_init(crate::sc_likes::agent);
        self.request_with(
            &CLIENT_ID,
            |_| super::bootstrap::load(agent, || self.remaining()),
            |url, remaining| {
                send(agent, url, self.token, remaining, || {
                    self.remaining().map(|_| ())
                })
            },
            url,
        )
    }

    fn request_with(
        &self,
        cache: &Mutex<Bootstrap>,
        bootstrap: impl Fn(bool) -> Result<String, Failure>,
        send: impl Fn(Url, Duration) -> Result<Value, String>,
        url: Url,
    ) -> Result<Value, String> {
        let id = self.public_id(cache, None, &bootstrap)?;
        let fetch = |mut target: Url, client_id: &str| {
            target.query_pairs_mut().append_pair("client_id", client_id);
            let result = send(target, self.remaining()?.min(Duration::from_secs(12)));
            self.remaining()?;
            result
        };
        let result = fetch(url.clone(), &id);
        if result
            .as_ref()
            .is_err_and(|e| e == crate::sc_auth::UNAUTHORIZED)
        {
            if let Ok(fresh) = self.public_id(cache, Some(&id), bootstrap) {
                if self.token.is_none() || fresh.as_ref() != id.as_ref() {
                    return fetch(url, &fresh);
                }
            }
        }
        result
    }
}

fn send(
    agent: &ureq::Agent,
    url: Url,
    token: Option<&str>,
    timeout: Duration,
    check: impl Fn() -> Result<(), String>,
) -> Result<Value, String> {
    let mut request = agent
        .get(url.as_str())
        .config()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout.min(Duration::from_secs(5))))
        .timeout_recv_body(Some(timeout.min(Duration::from_secs(6))))
        .build()
        .header("User-Agent", "GoyMusic-Native/catalog")
        .header("Accept", "application/json");
    if let Some(token) = token {
        let mut header = ureq::http::HeaderValue::try_from(crate::sc_likes::authorization(token)?)
            .map_err(|_| "Invalid SoundCloud session")?;
        header.set_sensitive(true);
        request = request.header("Authorization", header);
    }
    let mut response = request.call().map_err(|_| "SoundCloud connection failed")?;
    let status = response.status();
    if status.as_u16() == 401 {
        return Err(crate::sc_auth::UNAUTHORIZED.into());
    }
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let bytes = super::super::read_catalog_body(
        response.body_mut(),
        8 * 1024 * 1024,
        check,
        "Incomplete SoundCloud response",
    )?;
    serde_json::from_slice(&bytes).map_err(|_| "Invalid SoundCloud response".to_owned())
}

fn endpoint(path: &str) -> Result<Url, String> {
    if !path.starts_with('/')
        || path[1..].split('/').any(|p| {
            p.is_empty()
                || matches!(p, "." | "..")
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-' | b'.'))
        })
    {
        return Err(BAD_URL.into());
    }
    Url::parse(&format!("{ORIGIN}{path}")).map_err(|_| BAD_URL.into())
}

pub(super) fn page_url(raw: &str) -> Result<Url, String> {
    let relative = raw.strip_prefix(ORIGIN).unwrap_or(raw);
    if raw.len() > 8192 || raw.contains(['#', '\\']) || raw.chars().any(|c| c.is_control()) {
        return Err(BAD_URL.into());
    }
    let (path, query) = relative
        .split_once('?')
        .filter(|(_, q)| !q.is_empty())
        .ok_or(BAD_URL)?;
    let mut url = endpoint(path)?;
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match name.as_ref() {
            "client_id" => continue,
            "oauth_token" | "access_token" | "token" => return Err(BAD_URL.into()),
            _ => {
                url.query_pairs_mut().append_pair(&name, &value);
            }
        }
    }
    if url.query().is_none() {
        return Err(BAD_URL.into());
    }
    Ok(url)
}

impl Read for Client<'_> {
    fn authorized(&self) -> bool {
        self.token.is_some()
    }

    fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
        let mut url = endpoint(path)?;
        if !params.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(params.iter().map(|(k, v)| (*k, v.as_str())));
        }
        self.request(url)
    }

    fn next(&self, url: &str) -> Result<Value, String> {
        self.request(page_url(url)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    #[test]
    fn only_a_valid_origin_and_path_can_reach_the_agent() {
        for bad in [
            "https://api-v2.soundcloud.com.evil.example/me?a=1",
            "https://api-v2.soundcloud.com@evil.example/me?a=1",
            "https://api-v2.soundcloud.com:443/me?a=1",
            "http://api-v2.soundcloud.com/me?a=1",
            "//evil.example/users/1?x=3",
            "/users/1/../me?a=1",
            "/%2e%2e/me?a=1",
            "/me?oauth_token=x",
            "/me?off=1#frag",
            "/me?x=3\n",
        ] {
            assert!(page_url(bad).is_err());
        }
        let page = page_url(
            "https://api-v2.soundcloud.com/users/4/tracks?client_id=unused&offset=a%2Bb%3D&limit=2",
        )
        .unwrap();
        assert_eq!(page.query(), Some("offset=a%2Bb%3D&limit=2"));
    }

    #[test]
    fn refreshes_client_id_once_on_unauthorized_when_changed() {
        for (token, status, count) in [
            (None, crate::sc_auth::UNAUTHORIZED, 2),
            (Some("fixture"), crate::sc_auth::UNAUTHORIZED, 2),
            (None, "HTTP 403", 1),
            (None, "HTTP 429", 1),
            (Some("fixture"), "HTTP 429", 1),
        ] {
            let call = CatalogCall::new();
            let client = Client::new(token, Duration::from_secs(2), &call);
            let cache = Mutex::new(Bootstrap::Empty);
            let attempts = AtomicUsize::new(0);
            let result = client.request_with(
                &cache,
                |force| Ok(if force { "two" } else { "one" }.to_owned()),
                |url, _| {
                    let index = attempts.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(
                        url.query(),
                        Some(if index == 0 {
                            "client_id=one"
                        } else {
                            "client_id=two"
                        })
                    );
                    Err(status.to_owned())
                },
                endpoint("/me").unwrap(),
            );
            assert_eq!(result.unwrap_err(), status);
            assert_eq!(attempts.load(Ordering::Relaxed), count);
        }
    }

    #[test]
    fn transient_failures_are_shared_but_cancellation_is_local() {
        let call = CatalogCall::new();
        let client = Client::new(None, Duration::from_secs(1), &call);
        let cache = Mutex::new(Bootstrap::Empty);
        assert_eq!(
            client
                .public_id(&cache, None, |_| Err(UNAVAILABLE.to_owned().into()))
                .unwrap_err(),
            UNAVAILABLE
        );
        assert_eq!(
            client
                .public_id(&cache, None, |_| unreachable!())
                .unwrap_err(),
            UNAVAILABLE
        );
        *cache.lock().unwrap() = Bootstrap::UnavailableUntil(Instant::now(), UNAVAILABLE);
        let _ = client.public_id(&cache, None, |_| {
            Err(crate::catalog::CANCELLED.to_owned().into())
        });
        assert!(client
            .public_id(&cache, None, |_| Ok("fixture".to_owned()))
            .is_ok());
    }

    #[test]
    fn concurrent_unauthorized_responses_refresh_only_once() {
        let call = CatalogCall::new();
        let client = Client::new(None, Duration::from_secs(3), &call);
        let stale: Arc<str> = "old".into();
        let cache = Mutex::new(Bootstrap::Ready(stale.clone()));
        let barrier = std::sync::Barrier::new(2);
        let refreshes = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    let id = client
                        .public_id(&cache, Some(&stale), |force| {
                            assert!(force);
                            refreshes.fetch_add(1, Ordering::Relaxed);
                            Ok("fresh".into())
                        })
                        .unwrap();
                    assert_eq!(&*id, "fresh");
                });
            }
        });
        assert_eq!(refreshes.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn shared_bootstrap_does_not_hold_the_catalog_and_cancelled_waiters_leave() {
        let call = CatalogCall::new();
        let cache = Mutex::new(Bootstrap::Empty);
        let starts = AtomicUsize::new(0);
        let client = Client::new(None, Duration::from_secs(4), &call);
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    client
                        .public_id(&cache, None, |_| {
                            starts.fetch_add(1, Ordering::Relaxed);
                            thread::sleep(Duration::from_millis(25));
                            Ok("public".into())
                        })
                        .unwrap();
                });
            }
        });
        assert_eq!(starts.load(Ordering::Relaxed), 1);
        let _held = cache.lock().unwrap();
        call.cancel();
        assert_eq!(
            client
                .public_id(&cache, None, |_| unreachable!())
                .unwrap_err(),
            crate::catalog::CANCELLED
        );
        let fresh = CatalogCall::new();
        let expired = Client::new(None, Duration::from_millis(1), &fresh);
        assert_eq!(
            expired
                .public_id(&cache, None, |_| unreachable!())
                .unwrap_err(),
            TIMEOUT
        );
    }

    #[test]
    fn real_http_preserves_session_and_never_replays_on_redirect_or_logs_urls() {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        for status in [200, 302, 401, 403, 429, 503] {
            let socket = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!(
                "http://{}/me?client_id=fixture",
                socket.local_addr().unwrap()
            ))
            .unwrap();
            let server = thread::spawn(move || {
                let (mut stream, _) = socket.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut lines = BufReader::new(&stream)
                    .lines()
                    .map(Result::unwrap)
                    .take_while(|line| !line.is_empty());
                assert!(lines
                    .next()
                    .unwrap()
                    .starts_with("GET /me?client_id=fixture "));
                assert!(lines.any(|s| s.eq_ignore_ascii_case("Authorization: OAuth fixture")));
                let body = r#"{"id":42}"#;
                write!(stream,"HTTP/1.1 {status} Reply\r\nLocation: /blocked\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            });
            let result = send(&agent, url, Some("fixture"), Duration::from_secs(3), || {
                Ok(())
            });
            server.join().unwrap();
            match status {
                200 => assert_eq!(result.unwrap(), json!({"id":42})),
                401 => assert_eq!(result.unwrap_err(), crate::sc_auth::UNAUTHORIZED),
                _ => assert_eq!(result.unwrap_err(), format!("HTTP {status}")),
            }
        }
    }
}
