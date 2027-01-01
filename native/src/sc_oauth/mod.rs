use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::browser::LoginAttempt;
use crate::sc_auth::{Session, SignInIssue};
use crate::sc_refresh::Error;

mod callback;

const AUTHORIZE: &str = "https://secure.soundcloud.com/authorize";
const TOKEN: &str = "https://secure.soundcloud.com/oauth/token";
const REDIRECT: &str = "http://127.0.0.1:49512/sc/callback";

#[derive(Deserialize)]
struct Client {
    client_id: String,
    client_secret: String,
}

// Конфигурация принадлежит владельцу собственной регистрации. Секрет не входит в дистрибутив.
fn path() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    dir.is_absolute()
        .then(|| dir.join("GoyMusic-Native").join("sc-client.dpapi"))
}

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| client().is_some())
}

#[cfg(windows)]
fn client() -> Option<Client> {
    use std::io::Read;
    let mut encrypted = Vec::new();
    std::fs::File::open(path()?)
        .ok()?
        .take(8193)
        .read_to_end(&mut encrypted)
        .ok()?;
    if encrypted.len() > 8192 {
        return None;
    }
    let raw = crate::protected_data::apply(&encrypted, Some(b"GoyMusic.SC.Client.1"), false)?;
    let value: Client = serde_json::from_slice(&raw).ok()?;
    (valid_id(&value.client_id)
        && !value.client_secret.is_empty()
        && value.client_secret.len() <= 2048
        && value.client_secret.bytes().all(|b| b.is_ascii_graphic()))
    .then_some(value)
}

#[cfg(not(windows))]
fn client() -> Option<Client> {
    None
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Grant {
    client_id: String,
    pub(super) expires_at: u64,
}

impl Grant {
    pub(crate) fn valid(&self) -> bool {
        valid_id(&self.client_id) && self.expires_at != 0
    }
}

struct Attempt {
    state: String,
    verifier: String,
}

fn nonce() -> Result<String, SignInIssue> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| SignInIssue::Verification)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

impl Attempt {
    fn new() -> Result<Self, SignInIssue> {
        Ok(Self {
            state: nonce()?,
            verifier: nonce()?,
        })
    }

    fn url(&self, id: &str) -> Url {
        use ring::digest::{digest, SHA256};
        let challenge = URL_SAFE_NO_PAD.encode(digest(&SHA256, self.verifier.as_bytes()));
        let mut url = Url::parse(AUTHORIZE).expect("constant OAuth URL");
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", id),
            ("redirect_uri", REDIRECT),
            ("state", self.state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ]);
        url
    }
}

pub(crate) fn login(browser: &Path, attempt: &LoginAttempt) -> Result<Session, SignInIssue> {
    let client = client().ok_or(SignInIssue::Storage)?;
    let flow = Attempt::new()?;
    let port = Url::parse(REDIRECT)
        .ok()
        .and_then(|u| u.port())
        .ok_or(SignInIssue::Browser)?;
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|_| SignInIssue::Browser)?;
    let check = || {
        if attempt.cancelled() {
            Err(SignInIssue::Closed)
        } else {
            Ok(())
        }
    };
    check()?;
    let url = flow.url(&client.client_id);
    std::process::Command::new(browser)
        .arg(url.as_str())
        .spawn()
        .map_err(|_| SignInIssue::Browser)?;
    let code = callback::receive(
        listener,
        &flow.state,
        || attempt.cancelled(),
        Duration::from_secs(600),
    )?;
    check()?;
    let result = client.exchange(&[
        ("grant_type", "authorization_code"),
        ("redirect_uri", REDIRECT),
        ("code_verifier", &flow.verifier),
        ("code", &code),
    ]);
    check()?;
    result.map_err(|_| SignInIssue::Verification)
}

pub(crate) fn refresh(grant: &Grant, refresh: &str) -> Result<Session, Error> {
    let client = client()
        .filter(|c| c.client_id == grant.client_id)
        .ok_or(Error::Unauthorized)?;
    let session =
        client.exchange(&[("grant_type", "refresh_token"), ("refresh_token", refresh)])?;
    if session.refresh.as_deref() == Some(refresh) {
        return Err(Error::Temporary);
    }
    Ok(session)
}

impl Client {
    fn exchange(&self, fields: &[(&str, &str)]) -> Result<Session, Error> {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &self.client_id)
            .append_pair("client_secret", &self.client_secret)
            .extend_pairs(fields.iter().copied())
            .finish();
        let agent = crate::direct_network::agent(
            ureq::Agent::config_builder()
                .https_only(true)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(4)))
                .timeout_global(Some(Duration::from_secs(12))),
        );
        let issued = crate::sc_auth::unix_time();
        let mut response = agent
            .post(TOKEN)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(form.as_bytes())
            .map_err(|_| Error::Temporary)?;
        let status = response.status();
        if status.as_u16() == 429 {
            let retry = response
                .headers()
                .get("retry-after")
                .and_then(|s| s.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(60);
            return Err(Error::RetryAfter(Duration::from_secs(
                retry.clamp(60, 3600),
            )));
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(32 * 1024)
            .read_to_vec()
            .map_err(|_| Error::Temporary)?;
        parse(status.as_u16(), &bytes, issued, &self.client_id)
    }
}

fn parse(status: u16, bytes: &[u8], issued: u64, client_id: &str) -> Result<Session, Error> {
    #[derive(Deserialize)]
    struct Tokens {
        access_token: String,
        refresh_token: String,
        expires_in: u64,
    }
    if status != 200 {
        // Отказ регистрации приложения не аннулирует пользовательскую сессию.
        let invalid = matches!(status, 400 | 401)
            && serde_json::from_slice::<serde_json::Value>(bytes)
                .is_ok_and(|v| v["error"] == "invalid_grant");
        return Err(if invalid {
            Error::Unauthorized
        } else {
            Error::Temporary
        });
    }
    let pair: Tokens = serde_json::from_slice(bytes).map_err(|_| Error::Temporary)?;
    if pair.expires_in == 0 || pair.access_token == pair.refresh_token {
        return Err(Error::Temporary);
    }
    let mut session =
        Session::new(pair.access_token, Some(pair.refresh_token)).map_err(|_| Error::Temporary)?;
    session.oauth = Some(Grant {
        client_id: client_id.to_owned(),
        expires_at: issued
            .checked_add(pair.expires_in)
            .ok_or(Error::Temporary)?,
    });
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PAIR: &[u8] =
        br#"{"access_token":"sample-a","refresh_token":"sample-b","expires_in":3600}"#;

    #[test]
    fn authorize_sends_challenge_only_and_binds_registered_callback() {
        let flow = Attempt::new().unwrap();
        let other = Attempt::new().unwrap();
        assert_ne!(flow.state, other.state);
        assert_ne!(flow.verifier, other.verifier);
        assert_eq!(flow.verifier.len(), 43);
        assert_ne!(flow.state, flow.verifier);
        let url = flow.url("registered");
        assert!(!url.as_str().contains(&flow.verifier));
        assert_eq!(
            url.origin().ascii_serialization(),
            "https://secure.soundcloud.com"
        );
        assert_eq!(url.path(), "/authorize");
        let p = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(p.len(), 6);
        assert_eq!(p["state"], flow.state);
        assert_eq!(p["response_type"], "code");
        assert_eq!(p["redirect_uri"], REDIRECT);
        assert_eq!(p["client_id"], "registered");
        assert_eq!(p["code_challenge_method"], "S256");
        let known = Attempt {
            state: "fixture".into(),
            verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into(),
        };
        assert!(known
            .url("demo")
            .query_pairs()
            .any(|(k, v)| k == "code_challenge"
                && v == "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
    }

    #[test]
    fn oauth_has_explicit_deadline_and_requires_a_complete_rotated_pair() {
        let session = parse(200, PAIR, 500, "test").unwrap();
        let grant = session.oauth.unwrap();
        assert_eq!(grant.expires_at, 4100);
        assert_eq!(grant.client_id, "test");
        assert!(grant.valid());
        for body in [
            r#"{"access_token":"a","expires_in":500}"#,
            r#"{"access_token":"a","refresh_token":"b","expires_in":0}"#,
            r#"{"access_token":"a","refresh_token":"a","expires_in":500}"#,
            r#"{"access_token":"a","refresh_token":"bad\ninput","expires_in":500}"#,
            r#"{"access_token":"a","refresh_token":"b","expires_in":18446744073709551615}"#,
        ] {
            assert!(parse(200, body.as_bytes(), 500, "test").is_err());
        }
        assert!(matches!(
            parse(400, br#"{"error":"invalid_grant"}"#, 500, "test"),
            Err(Error::Unauthorized)
        ));
        assert!(matches!(
            parse(401, br#"{"error":"invalid_client"}"#, 500, "test"),
            Err(Error::Temporary)
        ));
        assert!(matches!(
            parse(503, PAIR, 500, "test"),
            Err(Error::Temporary)
        ));
    }

    #[test]
    fn cancellation_and_timeout_release_port() {
        for cancel in [true, false] {
            let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let addr = socket.local_addr().unwrap();
            let result = callback::receive(socket, "state", || cancel, Duration::from_millis(10));
            assert_eq!(
                result,
                Err(if cancel {
                    SignInIssue::Closed
                } else {
                    SignInIssue::Timeout
                })
            );
            assert!(TcpListener::bind(addr).is_ok());
        }
    }
}
