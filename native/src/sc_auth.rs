use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

use crate::sc_refresh;

const EARLY_REFRESH: u64 = 180;
const RETRY_DELAY: Duration = Duration::from_secs(60);
pub const UNAUTHORIZED: &str = "SoundCloud sign-in required";
const CANCELLED: &str = "SoundCloud account changed";
const TEMPORARY: &str = "SoundCloud session refresh unavailable";

#[derive(Clone)]
pub enum Edit {
    Access(String),
    Refresh(String),
}

impl std::fmt::Debug for Edit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Clone, Default)]
pub struct Draft {
    pub access: String,
    pub refresh: String,
}

impl Draft {
    pub fn edit(&mut self, field: Edit) {
        match field {
            Edit::Access(value) => self.access = value,
            Edit::Refresh(value) => self.refresh = value,
        }
    }

    pub fn into_session(self) -> Result<Session, String> {
        let refresh = self.refresh.trim();
        Session::new(
            self.access.trim().to_owned(),
            (!refresh.is_empty()).then(|| refresh.to_owned()),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInIssue {
    Closed,
    Timeout,
    Browser,
    Invalid,
    Expired,
    Verification,
    Storage,
}

impl SignInIssue {
    pub fn from_browser(error: &str) -> Self {
        match error {
            "cancelled" | "SoundCloud login closed" | "Login cancelled or failed" => Self::Closed,
            "timeout" | "SoundCloud sign-in timed out" | "Catalog session timed out" => Self::Timeout,
            _ => Self::Browser,
        }
    }

    pub fn from_profile(error: &str, manual: bool) -> Self {
        match error {
            UNAUTHORIZED if manual => Self::Invalid,
            UNAUTHORIZED => Self::Expired,
            _ => Self::Verification,
        }
    }

    pub fn key(self, retry: bool) -> &'static str {
        match self {
            Self::Closed => "settings.sc_login_closed",
            Self::Timeout => "settings.sc_login_timeout",
            Self::Browser => "settings.sc_browser_failed",
            Self::Invalid => "settings.sc_invalid",
            Self::Expired => "settings.sc_expired",
            Self::Verification if retry => "settings.sc_retry",
            Self::Verification => "settings.sc_unavailable",
            Self::Storage => "settings.sc_save_failed",
        }
    }
}

#[test]
fn login_errors_only_report_expiry_for_rejected_sessions() {
    assert_eq!(SignInIssue::from_profile(UNAUTHORIZED, true), SignInIssue::Invalid);
    assert_eq!(SignInIssue::from_profile(UNAUTHORIZED, false), SignInIssue::Expired);
    for failure in ["HTTP 403", "HTTP 429", TEMPORARY, "timeout"] {
        let issue = SignInIssue::from_profile(failure, true);
        assert_eq!(issue.key(false), "settings.sc_unavailable");
        assert_eq!(issue.key(true), "settings.sc_retry");
    }
    assert_eq!(SignInIssue::Closed.key(true), "settings.sc_login_closed");
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SignInState {
    Idle,
    WaitingForBrowser,
    BrowserOpened,
    Verifying,
    Failed(SignInIssue),
    RenewalFailed,
}

impl SignInState {
    pub fn busy(self) -> bool {
        matches!(self, Self::WaitingForBrowser | Self::Verifying)
    }

    pub fn after_renewal(self, forced: bool, success: bool) -> Self {
        if success {
            Self::Idle
        } else if forced {
            Self::RenewalFailed
        } else {
            self
        }
    }

    pub fn notice(self, retry: bool) -> Option<(&'static str, bool)> {
        match self {
            Self::Idle => None,
            Self::WaitingForBrowser => Some(("settings.sc_waiting", false)),
            Self::BrowserOpened => Some(("settings.sc_manual_site", false)),
            Self::Verifying => Some(("settings.sc_checking", false)),
            Self::Failed(issue) => Some((issue.key(retry), issue != SignInIssue::Closed)),
            Self::RenewalFailed => Some(("settings.sc_refresh_error", true)),
        }
    }
}

#[test]
fn sign_in_notices_distinguish_waiting_verification_and_recovery() {
    use SignInState::*;
    assert!(WaitingForBrowser.busy() && Verifying.busy());
    assert_ne!(WaitingForBrowser.notice(false), Verifying.notice(false));
    assert_eq!(Failed(SignInIssue::Verification).notice(true), Some(("settings.sc_retry", true)));
    assert_eq!(Failed(SignInIssue::Invalid).notice(true), Some(("settings.sc_invalid", true)));
    assert_eq!(Failed(SignInIssue::Closed).notice(false), Some(("settings.sc_login_closed", false)));
    assert!(!Failed(SignInIssue::Timeout).busy() && !RenewalFailed.busy());
    assert_eq!(Idle.notice(false), None);
}

#[test]
fn automatic_retry_preserves_manual_error_until_recovery() {
    use SignInState::*;
    let failed = Idle.after_renewal(true, false);
    assert_eq!(failed.notice(false), Some(("settings.sc_refresh_error", true)));
    assert_eq!(failed.after_renewal(false, false).notice(false), failed.notice(false));
    assert_eq!(failed.after_renewal(false, true).notice(false), None);
    assert_eq!(Idle.after_renewal(false, false).notice(false), None);
}

pub enum Login {
    Browser(Option<std::path::PathBuf>),
    Manual(Draft),
    Restore(String),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub access: String,
    pub refresh: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) oauth: Option<crate::sc_oauth::Grant>,
}

impl Session {
    pub fn new(access: String, refresh: Option<String>) -> Result<Self, String> {
        if !valid_token(&access) || refresh.as_deref().is_some_and(|s| !valid_token(s)) {
            return Err("Invalid SoundCloud session".into());
        }
        Ok(Self {
            access,
            refresh,
            account_id: None,
            oauth: None,
        })
    }

    fn from_record(value: String) -> Option<Self> {
        if value.starts_with('{') {
            let pair: Self = serde_json::from_str(&value).ok()?;
            let mut session = Self::new(pair.access, pair.refresh).ok()?;
            if pair.oauth.as_ref().is_some_and(|grant| !grant.valid() || session.refresh.is_none()) {
                return None;
            }
            session.oauth = pair.oauth;
            session.account_id = pair.account_id;
            Some(session)
        } else {
            // До поддержки обновления DPAPI защищал только строку доступа.
            Self::new(value, None).ok()
        }
    }

    fn due(&self, now: u64) -> bool {
        self.refresh.is_some()
            && self.oauth.as_ref().map(|g| g.expires_at).or_else(|| expires_at(&self.access))
                .is_some_and(|exp| exp <= now.saturating_add(EARLY_REFRESH))
    }
}

use crate::sc_refresh::valid_cookie_value as valid_token;

// exp нужен только для планирования. Учетную запись подтверждает ответ сервиса.
fn expires_at(access: &str) -> Option<u64> {
    let mut parts = access.split('.');
    let (header, payload, signature) = (parts.next()?, parts.next()?, parts.next()?);
    if header.is_empty() || payload.is_empty() || signature.is_empty() || parts.next().is_some() {
        return None;
    }
    let payload = payload.trim_end_matches('=');
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()?
        .get("exp")?
        .as_u64()
}

pub(crate) fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    pending: Option<Session>,
    previous_access: Option<String>,
    generation: u64,
    retry_after: Option<Instant>,
    reauth: bool,
    rotations: u64,
    retry_save_at: Option<Instant>,
}

impl State {
    fn save_due(&self) -> bool {
        self.retry_save_at.is_some_and(|at| Instant::now() >= at)
    }

    fn saved(&mut self, result: Result<(), String>) {
        self.retry_save_at = result.err().map(|_| Instant::now() + RETRY_DELAY);
    }

    fn replace(&mut self, session: Option<Session>) {
        *self = Self {
            session,
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }
}

#[derive(Default)]
struct Broker {
    state: Mutex<State>,
    renewing: Mutex<()>,
}

impl Broker {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn rejected(&self, access: &str, profile_rejected: bool) {
        let mut state = self.state();
        if state
            .session
            .as_ref()
            .is_some_and(|session| session.access == access)
        {
            // Отказ в доступе к отдельной функции не означает выход из аккаунта.
            state.reauth |= profile_rejected;
            state.retry_after = Some(Instant::now() + RETRY_DELAY);
        }
    }

    #[cfg(test)]
    fn resolve(
        &self,
        expected: &str,
        force: bool,
        renew: impl FnOnce(&str, &str) -> Result<(String, Option<String>), sc_refresh::Error>,
        persist: impl FnMut(&Session) -> Result<(), String>,
    ) -> Result<String, String> {
        self.resolve_checked(expected, force, renew, |_| Ok("fixture".into()), persist)
    }

    fn resolve_checked(
        &self,
        expected: &str,
        force: bool,
        renew: impl FnOnce(&str, &str) -> Result<(String, Option<String>), sc_refresh::Error>,
        verify: impl FnOnce(&str) -> Result<String, String>,
        mut persist: impl FnMut(&Session) -> Result<(), String>,
    ) -> Result<String, String> {
        // Один запрос на одноразовый refresh. Выход не ждет сеть и меняет поколение.
        let _guard = self.renewing.lock().unwrap_or_else(|e| e.into_inner());
        let (generation, current, pending) = {
            let mut state = self.state();
            if state.reauth {
                return Err(UNAUTHORIZED.into());
            }
            let session = state.session.as_ref().ok_or(CANCELLED)?;
            if session.access != expected {
                if state.previous_access.as_deref() == Some(expected) {
                    return Ok(session.access.clone());
                }
                return Err(CANCELLED.into());
            }
            // Если при первом входе /me не ответил, сначала подтверждаем исходного владельца.
            if session.account_id.is_none() {
                return if force {
                    Err(UNAUTHORIZED.into())
                } else {
                    Ok(session.access.clone())
                };
            }
            // Повторная запись не зависит от таймера и сетевых ошибок обновления.
            if state.save_due() {
                let result = persist(session);
                state.saved(result);
            }
            let session = state.session.as_ref().ok_or(CANCELLED)?;
            if !force && !session.due(unix_time()) && state.pending.is_none() {
                return Ok(session.access.clone());
            }
            if session.refresh.is_none() {
                return Err(UNAUTHORIZED.into());
            }
            if state.retry_after.is_some_and(|when| Instant::now() < when) {
                return Err(TEMPORARY.into());
            }
            (state.generation, session.clone(), state.pending.clone())
        };
        let refresh = current.refresh.as_deref().ok_or(UNAUTHORIZED)?;
        let response = match (pending, &current.oauth) {
            (Some(next), _) => Ok(next),
            (None, Some(grant)) => crate::sc_oauth::refresh(grant, refresh),
            (None, None) => renew(&current.access, refresh).and_then(|(access, refresh)| {
                Session::new(access, refresh.or(current.refresh))
                    .map_err(|_| sc_refresh::Error::Temporary)
            }),
        };
        if generation != self.state().generation {
            return Err(CANCELLED.into());
        }
        let checked = response.map(|next| {
            let profile = verify(&next.access);
            (next, profile)
        });
        let mut state = self.state();
        if generation != state.generation {
            return Err(CANCELLED.into());
        }
        state.retry_after = Some(Instant::now() + RETRY_DELAY);
        match checked {
            Ok((mut next, profile)) => {
                // Проверяем владельца до повтора операции, в том числе при ручном вводе пары.
                let account = match profile {
                    Ok(account)
                        if !account.is_empty()
                            && state
                                .session
                                .as_ref()
                                .and_then(|s| s.account_id.as_ref())
                                .is_some_and(|id| id == &account) =>
                    {
                        account
                    }
                    Err(error) if error != UNAUTHORIZED => {
                        // Повторно проверяем уже выданную пару, не расходуем одноразовый refresh.
                        state.pending = Some(next);
                        return Err(TEMPORARY.into());
                    }
                    _ => {
                        state.pending = None;
                        state.reauth = true;
                        return Err(UNAUTHORIZED.into());
                    }
                };
                state.pending = None;
                next.account_id = Some(account);
                // Сервер мог уже отозвать предыдущую пару. Сохраняем новую в памяти даже при ошибке диска.
                state.saved(persist(&next));
                if next.access != current.access {
                    state.previous_access = Some(current.access);
                    state.rotations = state.rotations.wrapping_add(1);
                    if !next.due(unix_time()) {
                        state.retry_after = None;
                    }
                }
                let access = next.access.clone();
                state.session = Some(next);
                Ok(access)
            }
            Err(sc_refresh::Error::Unauthorized) => {
                state.reauth = true;
                Err(UNAUTHORIZED.into())
            }
            Err(sc_refresh::Error::RetryAfter(duration)) => {
                state.retry_after = Some(Instant::now() + duration);
                Err(TEMPORARY.into())
            }
            Err(sc_refresh::Error::Temporary) => Err(TEMPORARY.into()),
        }
    }
}

fn broker() -> &'static Broker {
    static BROKER: OnceLock<Broker> = OnceLock::new();
    BROKER.get_or_init(|| {
        let session = storage::load().and_then(Session::from_record);
        Broker {
            state: Mutex::new(State {
                session,
                ..State::default()
            }),
            ..Broker::default()
        }
    })
}

pub fn accept_electron(login: crate::electron_handoff::SharedLogin) -> Result<crate::catalog::ServiceAuthStatus, SignInIssue> {
    let mut session = Session::new(login.access, None).map_err(|_| SignInIssue::Invalid)?;
    let owner = broker();
    let generation = {
        let state = owner.state();
        if state.session.is_some() || storage::exists() { return Err(SignInIssue::Closed); }
        state.generation
    };
    let status = crate::catalog::sc_me(session.access.clone(), crate::catalog::CatalogCall::new())
        .map_err(|err| SignInIssue::from_profile(&err, false))?;
    if !status.connected || status.account_id.as_deref() != Some(login.account.as_str()) {
        return Err(SignInIssue::Verification);
    }
    session.account_id = Some(login.account);
    // Временный доступ живет только в этом процессе. Ротация остается у исходной сессии.
    let mut state = owner.state();
    if state.generation != generation || state.session.is_some() || storage::exists() {
        return Err(SignInIssue::Closed);
    }
    state.replace(Some(session));
    Ok(status)
}

fn persist(session: &Session) -> Result<(), String> {
    let data = serde_json::to_string(session).map_err(|_| "Could not encode SoundCloud session")?;
    storage::save(&data)
}

pub fn save(session: Session) -> Result<(), String> {
    let mut state = broker().state();
    persist(&session)?;
    state.replace(Some(session));
    Ok(())
}

pub fn token() -> Option<String> {
    broker()
        .state()
        .session
        .as_ref()
        .map(|session| session.access.clone())
}

pub fn clear() -> Result<(), String> {
    let mut state = broker().state();
    storage::remove()?;
    state.replace(None);
    Ok(())
}

pub fn account_id() -> Option<String> {
    broker().state().session.as_ref()?.account_id.clone()
}

pub(crate) fn is_oauth() -> bool {
    broker()
        .state()
        .session
        .as_ref()
        .is_some_and(|s| s.oauth.is_some())
}

pub fn confirm_account(account: &str) -> Result<(), String> {
    let mut state = broker().state();
    let session = state.session.as_mut().ok_or(CANCELLED)?;
    match session.account_id.as_deref() {
        Some(id) if id != account => {
            state.reauth = true;
            return Err(UNAUTHORIZED.into());
        }
        None => {
            session.account_id = Some(account.into());
            let result = persist(session);
            state.saved(result);
        }
        _ => {}
    }
    Ok(())
}

pub fn needs_login() -> bool {
    broker().state().reauth
}

pub fn refreshable() -> bool {
    broker()
        .state()
        .session
        .as_ref()
        .is_some_and(|s| s.refresh.is_some())
}

pub fn due() -> bool {
    let state = broker().state();
    !state.reauth
        && state.session.as_ref().is_some_and(|session| {
            state.save_due()
                || ((session.due(unix_time()) || state.pending.is_some())
                    && !state.retry_after.is_some_and(|when| Instant::now() < when))
        })
}

pub fn unsaved() -> bool {
    broker().state().retry_save_at.is_some()
}

pub fn rotations() -> u64 {
    broker().state().rotations
}

pub fn refresh(expected: &str, force: bool) -> Result<String, String> {
    broker().resolve_checked(
        expected,
        force,
        sc_refresh::renew,
        |access| {
            let status =
                crate::catalog::sc_me(access.to_owned(), crate::catalog::CatalogCall::new())?;
            if !status.connected {
                return Err(UNAUTHORIZED.into());
            }
            status.account_id.ok_or_else(|| TEMPORARY.to_owned())
        },
        persist,
    )
}

pub fn with_session<T>(
    expected: &str,
    request: impl FnMut(&str) -> Result<T, String>,
) -> Result<T, String> {
    if account_id().is_none() {
        return Err(UNAUTHORIZED.into());
    }
    authenticated(expected, false, request)
}

// Явно введенную пару можно обновить до первого входа. Сохраненный сеанс
// проходит отдельную проверку владельца, его здесь не заменяем.
pub fn check_manual(
    session: &mut Session,
) -> Result<crate::catalog::ServiceAuthStatus, SignInIssue> {
    verify_manual(session, sc_refresh::renew, |access| {
        crate::catalog::sc_me(access.to_owned(), crate::catalog::CatalogCall::new())
    })
}

fn verify_manual<T>(
    session: &mut Session,
    renew: impl FnOnce(&str, &str) -> Result<(String, Option<String>), sc_refresh::Error>,
    mut profile: impl FnMut(&str) -> Result<T, String>,
) -> Result<T, SignInIssue> {
    match profile(&session.access) {
        Ok(status) => return Ok(status),
        Err(error) if error == UNAUTHORIZED && session.account_id.is_none() => {}
        Err(error) => return Err(SignInIssue::from_profile(&error, true)),
    }
    let refresh = session.refresh.as_deref().ok_or(SignInIssue::Invalid)?;
    let (access, rotated) = renew(&session.access, refresh).map_err(|error| match error {
        sc_refresh::Error::Unauthorized => SignInIssue::Invalid,
        sc_refresh::Error::Temporary | sc_refresh::Error::RetryAfter(_) => SignInIssue::Verification,
    })?;
    if access == session.access {
        return Err(SignInIssue::Invalid);
    }
    let candidate = Session::new(access, rotated.or_else(|| session.refresh.clone()))
        .map_err(|_| SignInIssue::Invalid)?;
    let status = profile(&candidate.access).map_err(|error| SignInIssue::from_profile(&error, true))?;
    *session = candidate;
    Ok(status)
}

pub fn check_profile(expected: &str) -> Result<crate::catalog::ServiceAuthStatus, String> {
    authenticated(expected, true, |access| {
        crate::catalog::sc_me(access.to_owned(), crate::catalog::CatalogCall::new())
    })
}

fn authenticated<T>(
    expected: &str,
    profile: bool,
    mut request: impl FnMut(&str) -> Result<T, String>,
) -> Result<T, String> {
    let access = match refresh(expected, false) {
        Ok(access) => access,
        Err(e) if e == TEMPORARY => token().filter(|s| s == expected).ok_or(CANCELLED)?,
        Err(e) => return Err(e),
    };
    match request(&access) {
        Err(e) if e == UNAUTHORIZED => {
            let rotated = match refresh(&access, true) {
                Ok(new) if new != access => new,
                Err(error) if error != UNAUTHORIZED => return Err(error),
                _ => {
                    broker().rejected(&access, profile);
                    return Err(UNAUTHORIZED.into());
                }
            };
            let retried = request(&rotated);
            if retried.as_ref().is_err_and(|error| error == UNAUTHORIZED) {
                broker().rejected(&rotated, profile);
            }
            retried
        }
        result => result,
    }
}

#[cfg(windows)]
mod storage {
    use std::{
        env, fs,
        io::{self, Read, Write},
        path::{Path, PathBuf},
    };
    const MAX_PROTECTED_BYTES: u64 = 32 * 1024;

    fn path() -> Option<PathBuf> {
        env::var_os("LOCALAPPDATA")
            .filter(|base| !base.is_empty())
            .map(|base| {
                PathBuf::from(base)
                    .join("GoyMusic-Native")
                    .join("soundcloud-session.dpapi")
            })
    }

    pub fn exists() -> bool {
        path().is_none_or(|p| p.try_exists().unwrap_or(true))
    }

    pub fn load() -> Option<String> {
        read_protected(&path()?)
    }

    pub fn save(token: &str) -> Result<(), String> {
        let path = path().ok_or("SoundCloud session storage is unavailable.")?;
        let encrypted =
            dpapi(token.as_bytes(), true).ok_or("Could not protect the SoundCloud session.")?;
        write_protected(&path, &encrypted)
            .map_err(|_| "Could not save the protected SoundCloud session.".to_owned())
    }

    pub fn remove() -> Result<(), String> {
        path().map_or(Ok(()), |path| remove_at(&path))
    }

    fn remove_at(path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("Could not remove the protected SoundCloud session.".to_owned()),
        }
    }

    fn read_protected(path: &Path) -> Option<String> {
        let mut protected = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_PROTECTED_BYTES + 1)
            .read_to_end(&mut protected)
            .ok()?;
        if protected.len() as u64 > MAX_PROTECTED_BYTES {
            return None;
        }
        String::from_utf8(dpapi(&protected, false)?).ok()
    }

    fn write_protected(path: &Path, encrypted: &[u8]) -> io::Result<()> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(encrypted)?;
        temporary.as_file().sync_all()?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    fn dpapi(bytes: &[u8], protect: bool) -> Option<Vec<u8>> {
        crate::protected_data::apply(bytes,None,protect)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn protected_storage_replaces_and_removes_fixture_without_plaintext() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("session.dpapi");
            for token in ["fixture-token-one", "fixture-token-two"] {
                let encrypted = dpapi(token.as_bytes(), true).unwrap();
                assert!(!encrypted
                    .windows(token.len())
                    .any(|bytes| bytes == token.as_bytes()));
                write_protected(&path, &encrypted).unwrap();
                assert!(read_protected(&path).is_some_and(|saved| saved == token));
            }
            remove_at(&path).unwrap();
            remove_at(&path).unwrap();
            assert!(read_protected(&path).is_none());
        }
    }
}

#[cfg(not(windows))]
mod storage {
    pub fn exists() -> bool { false }
    pub fn load() -> Option<String> {
        None
    }
    pub fn save(_: &str) -> Result<(), String> {
        Ok(())
    }
    pub fn remove() -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Broker {
        let broker = Broker::default();
        let mut session = Session::new("one".into(), Some("old".into())).unwrap();
        session.account_id = Some("fixture".into());
        broker.state().replace(Some(session));
        broker
    }

    #[test]
    fn refresh_is_scheduled_only_with_a_deadline_and_a_refresh_token() {
        let access = format!("test.{}.opaque", URL_SAFE_NO_PAD.encode(br#"{"exp":1180}"#));
        let pair = Session::new(access.clone(), Some("refresh".into())).unwrap();
        assert_eq!(expires_at(&format!("{access}.extra")), None);
        assert_eq!(expires_at(access.trim_start_matches("test")), None);
        assert_eq!(expires_at(access.trim_end_matches(".opaque")), None);
        assert!(!pair.due(999));
        assert!(pair.due(1000));
        assert!(Session::from_record(serde_json::to_string(&pair).unwrap())
            .unwrap()
            .due(1001));
        assert!(!Session::from_record(access).unwrap().due(2000));
        assert!(Session::from_record("{broken".into()).is_none());
        assert!(!Session::new("opaque".into(), Some("refresh".into()))
            .unwrap()
            .due(u64::MAX));
    }

    #[test]
    fn concurrent_unauthorized_requests_share_one_rotation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let broker = fixture();
        let calls = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let result = broker.resolve(
                        "one",
                        true,
                        |_, _| {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Ok(("two".into(), Some("new".into())))
                        },
                        |_| Ok(()),
                    );
                    assert!(result.is_ok_and(|token| token == "two"));
                });
            }
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(broker.state().session.as_ref().unwrap().refresh.as_deref() == Some("new"));
    }

    #[test]
    fn removal_during_renewal_cannot_restore_previous_account() {
        let broker = fixture();
        let value = broker.resolve(
            "one",
            true,
            |_, _| {
                broker.state().replace(None);
                Ok(("discarded".into(), None))
            },
            |_| panic!("unexpected save"),
        );
        assert!(value.as_deref() == Err(&CANCELLED.to_owned()));
        assert!(broker.state().session.is_none());
    }

    #[test]
    fn only_the_current_account_profile_can_force_sign_in() {
        let broker = fixture();
        broker.rejected("one", false);
        assert!(!broker.state().reauth);
        assert!(broker.state().retry_after.is_some());
        broker.rejected("other", true);
        assert!(!broker.state().reauth);
        broker.rejected("one", true);
        assert!(broker.state().reauth);
    }

    #[test]
    fn only_a_rejected_session_requires_new_login() {
        let broker = fixture();
        assert!(broker
            .resolve(
                "one",
                true,
                |_, _| Err(sc_refresh::Error::Temporary),
                |_| Ok(())
            )
            .is_err());
        assert!(broker
            .resolve("one", true, |_, _| panic!("cooldown"), |_| Ok(()))
            .is_err());
        assert!(!broker.state().reauth);
        assert!(broker
            .resolve("one", false, |_, _| unreachable!(), |_| Ok(()))
            .is_ok());
        broker.state().retry_after = None;
        assert!(broker
            .resolve(
                "one",
                true,
                |_, _| Err(sc_refresh::Error::Unauthorized),
                |_| Ok(())
            )
            .is_err());
        assert!(broker.state().reauth);
    }

    #[test]
    fn persistence_failure_keeps_the_rotated_session_in_memory() {
        let broker = fixture();
        let value = broker.resolve(
            "one",
            true,
            |_, _| Ok(("rotated".into(), None)),
            |_| Err("disk".into()),
        );
        assert!(value.is_ok_and(|s| s == "rotated"));
        let state = broker.state();
        assert!(state.retry_save_at.is_some());
        assert!(state.session.as_ref().unwrap().refresh.as_deref() == Some("old"));
    }

    #[test]
    fn manual_login_rotates_only_after_rejection_and_rechecks_the_new_session() {
        for rotate_both in [false, true] {
            let mut session = Session::new("first".into(), Some("pair".into())).unwrap();
            let mut calls = 0;
            let response = verify_manual(&mut session, |_, _| {
                Ok(("second".into(), rotate_both.then(|| "newpair".into())))
            }, |access| {
                calls += 1;
                if access == "second" { Ok(24) } else { Err(UNAUTHORIZED.to_owned()) }
            });
            assert!(matches!(response, Ok(24)));
            assert_eq!(calls, 2);
            assert!(session.access == "second");
            assert!(session.refresh.as_deref() == Some(if rotate_both { "newpair" } else { "pair" }));
        }
    }

    #[test]
    fn manual_login_leaves_existing_profiles_and_transient_failures_alone() {
        let mut session = Session::new("first".into(), None).unwrap();
        let rejected = |_: &str| Err::<(), _>(UNAUTHORIZED.to_owned());
        assert!(matches!(verify_manual(&mut session, |_, _| unreachable!(), rejected), Err(SignInIssue::Invalid)));
        session.refresh = Some("pair".into());
        assert!(matches!(verify_manual(&mut session, |_, _| unreachable!(), |_| Err::<(), _>(TEMPORARY.to_owned())), Err(SignInIssue::Verification)));
        assert!(matches!(verify_manual(&mut session, |_, _| Ok(("second".into(), None)), rejected), Err(SignInIssue::Invalid)));
        assert!(session.access == "first");
        session.account_id = Some("owner".into());
        assert!(matches!(verify_manual(&mut session, |_, _| unreachable!(), rejected), Err(SignInIssue::Invalid)));
    }

    #[test]
    fn manual_fields_are_private_and_refresh_is_optional() {
        let mut draft = Draft::default();
        for field in [Edit::Access(" a ".into()), Edit::Refresh(" b ".into())] {
            assert_eq!(format!("{field:?}"), "[redacted]");
            draft.edit(field);
        }
        let session = std::mem::take(&mut draft).into_session().unwrap();
        assert!(draft.access.is_empty() && draft.refresh.is_empty());
        assert!(session.access == "a" && session.refresh.as_deref() == Some("b"));
        draft.edit(Edit::Refresh("b".into()));
        assert!(std::mem::take(&mut draft).into_session().is_err());
        draft.edit(Edit::Access("a".into()));
        draft.edit(Edit::Refresh("  ".into()));
        assert!(std::mem::take(&mut draft)
            .into_session()
            .unwrap()
            .refresh
            .is_none());
        draft.edit(Edit::Access("a".into()));
        draft.edit(Edit::Refresh("b\nbad".into()));
        assert!(draft.into_session().is_err());
    }

    #[test]
    fn retry_after_disk_failure_does_not_repeat_the_rotation() {
        let broker = fixture();
        broker
            .resolve(
                "one",
                true,
                |_, _| Ok(("two".into(), Some("next".into()))),
                |_| Err("disk".into()),
            )
            .unwrap();
        let attempt = || {
            broker.resolve(
                "two",
                false,
                |_, _| unreachable!(),
                |_| panic!("unexpected write"),
            )
        };
        assert!(attempt().is_ok());
        broker.state().retry_save_at = Some(Instant::now());
        let mut wrote = false;
        broker
            .resolve(
                "two",
                false,
                |_, _| unreachable!(),
                |pair| {
                    wrote = pair.access == "two" && pair.refresh.as_deref() == Some("next");
                    Ok(())
                },
            )
            .unwrap();
        assert!(wrote && broker.state().retry_save_at.is_none());
        assert!(attempt().is_ok());
        assert_eq!(broker.state().rotations, 1);
    }

    #[test]
    fn oauth_record_keeps_its_own_expiry_and_reads_old_sessions() {
        let raw=r#"{"access":"one","refresh":"sample","account_id":"fixture","oauth":{"client_id":"test-app","expires_at":1000}}"#;
        let pair=Session::from_record(raw.to_owned()).unwrap();
        assert!(!pair.due(819));
        assert!(pair.due(820));
        let saved=serde_json::to_string(&pair).unwrap();
        assert!(Session::from_record(saved).unwrap().oauth.is_some());
        assert!(Session::from_record(raw.replace("test-app", "")).is_none());
        assert!(Session::from_record(raw.replace("\"sample\"", "null")).is_none());
        let before=Session::from_record(r#"{"access":"one","refresh":"sample"}"#.into()).unwrap();
        assert!(before.oauth.is_none() && !before.due(900));
        assert!(Session::from_record("old".into()).unwrap().oauth.is_none());
    }

    #[test]
    fn different_profile_cannot_replace_the_session_or_retry_an_action() {
        let broker = fixture();
        broker.state().session.as_mut().unwrap().account_id = Some("first".into());
        let result = broker.resolve_checked(
            "one",
            true,
            |_, _| Ok(("two".into(), None)),
            |_| Ok("second".into()),
            |_| panic!("unexpected write"),
        );
        assert!(result.as_deref() == Err(&UNAUTHORIZED.to_owned()));
        let state = broker.state();
        assert!(state.reauth && state.rotations == 0 && state.pending.is_none());
        assert!(state.session.as_ref().unwrap().access == "one");
    }

    #[test]
    fn temporary_profile_failure_rechecks_the_candidate_without_new_renewal() {
        let broker = fixture();
        broker.state().session.as_mut().unwrap().account_id = Some("first".into());
        let result = broker.resolve_checked(
            "one",
            true,
            |_, _| Ok(("two".into(), Some("next".into()))),
            |_| Err("offline".into()),
            |_| panic!("unexpected write"),
        );
        assert!(result.is_err() && broker.state().pending.is_some());
        assert!(broker.state().session.as_ref().unwrap().access == "one");
        broker.state().retry_after = None;
        let result = broker.resolve_checked(
            "one",
            false,
            |_, _| unreachable!(),
            |new| {
                assert!(new == "two");
                Ok("first".into())
            },
            |pair| {
                assert!(pair.refresh.as_deref() == Some("next"));
                Ok(())
            },
        );
        assert!(result.is_ok_and(|value| value == "two"));
        assert!(broker.state().pending.is_none());
    }

    #[test]
    fn sign_out_during_profile_check_discards_the_candidate() {
        let broker = fixture();
        let result = broker.resolve_checked(
            "one",
            true,
            |_, _| Ok(("two".into(), None)),
            |_| {
                broker.state().replace(None);
                Ok("fixture".into())
            },
            |_| panic!("unexpected write"),
        );
        assert!(result.is_err() && broker.state().session.is_none());
    }

    #[test]
    fn disk_retry_precedes_the_next_rate_limited_renewal() {
        let broker = fixture();
        broker.state().retry_save_at = Some(Instant::now());
        let mut saved = false;
        let result = broker.resolve(
            "one",
            true,
            |_, _| Err(sc_refresh::Error::RetryAfter(RETRY_DELAY)),
            |_| {
                saved = true;
                Ok(())
            },
        );
        assert!(saved && result.is_err() && broker.state().retry_save_at.is_none());
    }

    #[test]
    fn unverified_browser_session_requires_original_profile_before_rotation() {
        let broker = fixture();
        let access = format!("test.{}.opaque", URL_SAFE_NO_PAD.encode(br#"{"exp":1}"#));
        broker.state().replace(Some(
            Session::new(access.clone(), Some("old".into())).unwrap(),
        ));
        let resolve =
            |force| broker.resolve(&access, force, |_, _| unreachable!(), |_| unreachable!());
        assert!(resolve(false).is_ok_and(|value| value == access));
        assert!(resolve(true).is_err());
        assert!(broker.state().rotations == 0);
    }

    #[test]
    fn tokens_must_be_nonempty_printable_ascii() {
        assert!(valid_token("fixture-token"));
        assert!(!valid_token(""));
        assert!(!valid_token("fixture\r\nvalue"));
        assert!(!valid_token(&"a".repeat(8193)));
    }
}
