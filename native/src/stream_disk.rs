//! Постоянный кеш готовых ссылок. SQLite и DPAPI совместимы с предыдущим клиентом.
use crate::{
    native_stream_store::StreamStore, progressive, stream_cache::ResolvedStream, stream_scope,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const PLAY_MARGIN: i64 = 10;
const PREFETCH_MARGIN: i64 = 600;
const MAX_TTL: i64 = 6 * 3600;

pub(crate) fn enabled() -> bool {
    cfg!(windows) && progressive_enabled()
}

pub(crate) fn progressive_enabled() -> bool {
    cfg!(feature = "standalone") || std::env::var_os("GOYMUSIC_PYTHON_STREAMS").is_none()
}

fn clock() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs()
        .try_into()
        .ok()
}

struct Binding {
    profile: PathBuf,
    stamp: String,
    store: StreamStore,
    menu: crate::catalog::AccountMenu,
    explicit_guest: bool,
}

impl Binding {
    fn new(data: &Path, stamp: &str, electron: Option<PathBuf>) -> Option<Self> {
        let profile = [Some(data.to_path_buf()), electron]
            .into_iter()
            .flatten()
            .find(|path| {
                path.is_absolute() && stream_scope::scope(path).as_deref() == Some(stamp)
            })?;
        Some(Self {
            profile,
            stamp: stamp.to_owned(),
            store: store(data),
            menu: Default::default(),
            explicit_guest: false,
        })
    }

    fn matches(&self) -> bool {
        stream_scope::scope(&self.profile).as_deref() == Some(&self.stamp)
    }
}

// Передаем только привязку, которую подтвердил load_auth. Восстановление кеша само по себе не подтверждает вход.
#[derive(Clone)]
pub(crate) struct Account(Arc<Binding>);

impl Account {
    pub(crate) fn current() -> Option<Self> {
        let state = lock();
        if !state.authenticated {
            return None;
        }
        Some(Self(state.profile.clone()?))
    }

    pub(crate) fn menu(&self) -> &crate::catalog::AccountMenu {
        &self.0.menu
    }

    pub(crate) fn profile(&self) -> Option<&Path> {
        let current = {
            let state = lock();
            state.authenticated
                && state
                    .profile
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &self.0))
        };
        (current && self.0.matches()).then_some(self.0.profile.as_path())
    }
}

fn store(data: &Path) -> StreamStore {
    StreamStore::new(data.join("native-streams.sqlite3"))
}

struct State {
    generation: u64,
    epoch: u64,
    profile: Option<Arc<Binding>>,
    guest_pages: Option<Arc<crate::catalog::SearchPages>>,
    can_recover: bool,
    authenticated: bool,
    pending_invalidations: Vec<String>,
    invalidated: std::collections::VecDeque<Invalidated>,
}
static STATE: Mutex<State> = Mutex::new(State {
    generation: 0,
    epoch: 0,
    profile: None,
    guest_pages: None,
    can_recover: false,
    authenticated: false,
    pending_invalidations: Vec::new(),
    invalidated: std::collections::VecDeque::new(),
});

fn lock() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) static TEST_SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn session_generation() -> u64 {
    lock().generation
}

// До запуска совместимого процесса разрешены ранние запросы. После запуска
// гостевой доступ сохраняет только явно выбранный гостевой профиль.
pub(crate) fn guest_available(generation: u64, data: &Path, no_worker: bool) -> bool {
    let state = lock();
    if state.generation != generation || state.authenticated {
        return false;
    }
    match &state.profile {
        Some(binding) => binding.explicit_guest && binding.profile == data && binding.matches(),
        None => no_worker && !state.can_recover,
    }
}

pub(crate) fn guest_pages(generation: u64) -> Option<Arc<crate::catalog::SearchPages>> {
    let mut state = lock();
    // Привязка кеша есть и у гостя. Вход подтверждает только флаг авторизации.
    if state.generation != generation || state.authenticated {
        return None;
    }
    Some(Arc::clone(
        state.guest_pages.get_or_insert_with(Default::default),
    ))
}

pub(crate) fn reset_session() -> u64 {
    let mut state = lock();
    state.generation = state.generation.wrapping_add(1);
    state.epoch = state.epoch.wrapping_add(1);
    state.profile = None;
    state.guest_pages = None;
    state.authenticated = false;
    state.can_recover = false;
    state.pending_invalidations.clear();
    state.invalidated.clear();
    state.generation
}

pub(crate) fn bind(generation: u64, data: &Path, stamp: Option<&str>, authenticated: bool) {
    if !enabled() {
        return;
    }
    let binding = stamp.and_then(|s| Binding::new(data, s, crate::offline_start::electron_dir()));
    set_binding(generation, binding, authenticated);
}

// Нужен положительный признак гостя: восстановление кеша не подтверждает режим входа.
pub(crate) fn bind_guest(generation: u64, data: &Path) {
    if !enabled() {
        return;
    }
    let binding = stream_scope::scope(data)
        .and_then(|stamp| Binding::new(data, &stamp, None))
        .map(|mut binding| {
            binding.explicit_guest = true;
            binding
        });
    set_binding(generation, binding, false);
}

fn set_binding(generation: u64, binding: Option<Binding>, authenticated: bool) {
    let mut state = lock();
    if state.generation == generation {
        state.can_recover = binding.is_none();
        state.authenticated = authenticated && binding.is_some();
        if state.authenticated {
            state.guest_pages = None;
        }
        state.invalidated.clear();
        state.profile = binding.map(Arc::new);
    }
}

// После неудачного load_auth только новый ответ того же поколения может вернуть кеш.
pub(crate) struct Recovery {
    epoch: u64,
    id: String,
}

pub(crate) fn recovery(id: &str, skip_fast: bool) -> Option<Recovery> {
    if skip_fast || !crate::catalog::youtube_video_id(id) {
        return None;
    }
    let state = lock();
    state.can_recover.then(|| Recovery {
        epoch: state.epoch,
        id: id.into(),
    })
}

impl Recovery {
    pub(crate) fn finish(self, data: &Path, stamp: &str) -> Option<Request> {
        let binding = Arc::new(Binding::new(
            data,
            stamp,
            crate::offline_start::electron_dir(),
        )?);
        let mut state = lock();
        if self.epoch != state.epoch {
            return None;
        }
        if state.can_recover {
            if !state.pending_invalidations.is_empty() {
                let keys = state
                    .pending_invalidations
                    .drain(..)
                    .map(|id| key(stamp, &id));
                let _ = binding.store.invalidate(keys);
            }
            state.profile = Some(Arc::clone(&binding));
            state.can_recover = false;
        }
        let current = state.profile.as_ref()?;
        if current.stamp != stamp || current.profile != binding.profile {
            return None;
        }
        Some(Request {
            binding: Arc::clone(current),
            epoch: self.epoch,
            key: key(stamp, &self.id),
            retry: NativeRetry::Resolve,
        })
    }
}

pub(crate) fn clear(data: &Path) -> Result<(), String> {
    // Завершившийся позже сетевой запрос не должен заполнить очищенную базу.
    let mut state = lock();
    state.epoch = state.epoch.wrapping_add(1);
    state.invalidated.clear();
    store(data)
        .clear()
        .map_err(|_| "Could not clear the stream cache".into())
}

fn key(stamp: &str, id: &str) -> [u8; 32] {
    // В Python json.dumps([scope, track]) оставляет пробел после запятой.
    // Оба значения проверены до вызова и содержат только ASCII.
    let pair = format!(
        "[{}, {}]",
        serde_json::Value::String(stamp.to_owned()),
        serde_json::Value::String(id.to_owned())
    );
    fingerprint(pair.as_bytes())
}

fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .try_into()
        .unwrap()
}

#[cfg(windows)]
fn protected(bytes: &[u8], key: &[u8; 32], encrypt: bool) -> Option<Vec<u8>> {
    crate::protected_data::apply(bytes, Some(key), encrypt)
}
#[cfg(not(windows))]
fn protected(_bytes: &[u8], _key: &[u8; 32], _encrypt: bool) -> Option<Vec<u8>> {
    None
}

// Привязка следует за конкретным потоком, даже если для той же песни уже готов другой.
#[derive(Debug, PartialEq)]
pub(crate) struct Origin {
    generation: u64,
    key: [u8; 32],
    digest: [u8; 32],
    from_disk: bool,
}

struct Invalidated {
    key: [u8; 32],
    digest: Option<[u8; 32]>,
}

enum NativeRetry {
    Resolve,
    Different([u8; 32]),
    Skip(Option<[u8; 32]>),
}

pub(crate) struct Request {
    binding: Arc<Binding>,
    epoch: u64,
    key: [u8; 32],
    retry: NativeRetry,
}

pub(crate) fn begin(id: &str, skip_fast: bool, failed: Option<&Origin>) -> Option<Request> {
    if !crate::catalog::youtube_video_id(id) {
        return None;
    }
    if skip_fast {
        let mut state = lock();
        let binding = state.profile.as_ref().filter(|b| b.matches()).cloned();
        if let Some(previous) = failed {
            if previous.generation != state.generation
                || previous.key != key(&binding.as_ref()?.stamp, id)
            {
                return None;
            }
        }
        state.epoch = state.epoch.wrapping_add(1);
        if let Some(binding) = binding {
            let cache_key = key(&binding.stamp, id);
            // После отказа свежего адреса сразу оставляем прежний резерв.
            // Для копии из SQLite сначала пробуем обновить адрес в той же сессии.
            if state.invalidated.len() == crate::stream_cache::MAX_ENTRIES {
                state.invalidated.pop_front();
            }
            state.invalidated.push_back(Invalidated {
                key: cache_key,
                digest: failed.map(|origin| origin.digest),
            });
            let retry = match failed {
                Some(origin) => NativeRetry::Different(origin.digest),
                None => NativeRetry::Resolve,
            };
            let request = Request {
                binding,
                epoch: state.epoch,
                key: cache_key,
                retry,
            };
            if let Some(origin) = failed {
                drop(state);
                request.invalidate_matching(origin);
            } else {
                let _ = request.binding.store.invalidate([cache_key]);
            }
            return Some(request);
        }
        state.invalidated.clear();
        if state.can_recover
            && !state
                .pending_invalidations
                .iter()
                .any(|pending| pending == id)
        {
            // До проверки профиля нельзя удалять ключи из кеша другой учетной записи.
            if state.pending_invalidations.len() == crate::native_stream_store::MAX_ENTRIES as usize
            {
                state.pending_invalidations.remove(0);
            }
            state.pending_invalidations.push(id.into());
        }
        return None;
    }
    let (binding, epoch) = {
        let state = lock();
        (state.profile.clone()?, state.epoch)
    };
    if !binding.matches() {
        return None;
    }
    let key = key(&binding.stamp, id);
    Some(Request {
        binding,
        epoch,
        key,
        retry: NativeRetry::Resolve,
    })
}

fn valid_until(origin: &str, now: i64, backend: Option<u64>) -> Option<i64> {
    if !progressive::supports(origin) {
        return None;
    }
    let deadline = crate::stream_expiry::expiry(origin, now, MAX_TTL)?;
    let limit = match backend {
        Some(ts) => deadline.min(ts.try_into().ok()?),
        None => deadline,
    };
    (limit > now + PLAY_MARGIN).then_some(limit)
}

pub(crate) fn expiry(origin: &str, backend: Option<u64>) -> Option<u64> {
    valid_until(origin, clock()?, backend)?.try_into().ok()
}

impl Request {
    pub(crate) fn origin(&self, stamp: Option<&str>, url: &str) -> Option<Arc<Origin>> {
        let state = lock();
        (stamp == Some(self.binding.stamp.as_str()) && self.valid(&state)).then(|| {
            Arc::new(Origin {
                generation: state.generation,
                key: self.key,
                digest: fingerprint(url.as_bytes()),
                from_disk: false,
            })
        })
    }

    pub(crate) fn allow_native(&self) -> bool {
        !matches!(self.retry, NativeRetry::Skip(_))
    }

    // С момента выдачи запроса могли сбросить соседний трек. Отменяем только свой.
    // После полного сброса или переполнения журнала устаревшие ответы не принимаем.
    fn not_invalidated(&self, state: &State) -> bool {
        let count = state.epoch.wrapping_sub(self.epoch);
        count <= state.invalidated.len() as u64
            && !state
                .invalidated
                .iter()
                .rev()
                .take(count as usize)
                .any(|item| item.key == self.key)
    }

    fn rejected(&self, digest: &[u8; 32]) -> bool {
        matches!(&self.retry, NativeRetry::Different(previous) | NativeRetry::Skip(Some(previous)) if previous == digest)
    }

    fn alternate_allowed(&self, state: &State, digest: &[u8; 32]) -> bool {
        !self.rejected(digest)
            && !state
                .invalidated
                .iter()
                .any(|item| item.key == self.key && item.digest.as_ref() == Some(digest))
    }

    fn invalidate_matching(&self, failed: &Origin) {
        let store = &self.binding.store;
        let Ok(Some(row)) = store.get(&self.key, 0) else {
            return;
        };
        let Some((origin, _, _)) = self.decode(&row) else {
            return;
        };
        if fingerprint(origin.as_bytes()) == failed.digest && self.current() {
            let _ = store.remove_unchanged(&self.key, &row.protected);
        }
    }

    pub(crate) fn current(&self) -> bool {
        self.valid(&lock())
    }

    fn valid(&self, state: &State) -> bool {
        self.not_invalidated(state)
            && state
                .profile
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &self.binding))
            && self.binding.matches()
    }

    fn register(
        &self,
        url: String,
        gain: Option<f64>,
        expires: u64,
        alternate: Option<(&str, u64)>,
        from_disk: bool,
    ) -> Option<ResolvedStream> {
        let digest = fingerprint(url.as_bytes());
        // В самостоятельной сборке после сетевого сбоя разрешен еще один прямой запрос.
        // Совпавший адрес при этом не возвращаем на диск.
        if !from_disk && !self.allow_native() {
            return None;
        }
        let state = lock();
        // Между чтением SQLite и удалением старой строки мог начаться новый запрос.
        if from_disk
            && state
                .invalidated
                .iter()
                .rev()
                .find(|item| item.key == self.key)
                .is_some_and(|item| item.digest == Some(digest))
        {
            return None;
        }
        if !self.valid(&state) {
            return None;
        }
        let alternate = alternate
            .filter(|(url, _)| self.alternate_allowed(&state, &fingerprint(url.as_bytes())));
        let local = progressive::register_cached(url, alternate, state.generation)?;
        Some(ResolvedStream {
            url: local,
            origin: Some(Arc::new(Origin {
                generation: state.generation,
                key: self.key,
                digest,
                from_disk,
            })),
            loudness: gain,
            expires: Some(expires),
        })
    }

    pub(crate) fn fresh(
        &self,
        url: &str,
        gain: Option<f64>,
        expires: u64,
        alternate: Option<(&str, u64)>,
    ) -> Option<ResolvedStream> {
        let alternate = alternate.and_then(|(other, end)| {
            if other == url {
                return None;
            }
            Some((other, expiry(other, Some(end))?))
        });
        let source = self.register(url.to_owned(), gain, expires, alternate, false)?;
        self.save_with_alternate(Some(&self.binding.stamp), url, gain, expires, alternate);
        self.current().then_some(source)
    }

    pub(crate) fn load(&self, prefetch: bool) -> Option<ResolvedStream> {
        let margin = if prefetch {
            PREFETCH_MARGIN
        } else {
            PLAY_MARGIN
        };
        let row = self
            .binding
            .store
            .get(&self.key, clock()? + margin)
            .ok()??;
        let (origin, gain, expires) = self.decode(&row)?;
        let now = clock()?;
        let limit = valid_until(&origin, now, Some(expires.try_into().ok()?))?;
        if limit <= now + margin {
            return None;
        }
        let alternate = Self::decode_alternate(&row, now, margin);
        self.register(
            origin,
            gain,
            limit as u64,
            alternate.as_ref().map(|(url, end)| (url.as_str(), *end)),
            true,
        )
    }

    fn decode_alternate(
        row: &crate::native_stream_store::ProtectedStream,
        now: i64,
        margin: i64,
    ) -> Option<(String, u64)> {
        let sealed = row.alternate.as_deref()?;
        let bytes = protected(sealed, &fingerprint(&row.protected), false)?;
        let (url, end): (String, u64) = serde_json::from_slice(&bytes).ok()?;
        let limit = valid_until(&url, now, Some(end))?;
        (limit > now + margin).then_some((url, limit as u64))
    }

    fn decode(
        &self,
        row: &crate::native_stream_store::ProtectedStream,
    ) -> Option<(String, Option<f64>, i64)> {
        let payload = protected(&row.protected, &self.key, false)?;
        let decoded: (String, Option<f64>, i64) = serde_json::from_slice(&payload).ok()?;
        (decoded.2 == row.expires).then_some(decoded)
    }

    pub(crate) fn save(&self, stamp: Option<&str>, origin: &str, gain: Option<f64>, expires: u64) {
        self.save_with_alternate(stamp, origin, gain, expires, None);
    }

    fn save_with_alternate(
        &self,
        stamp: Option<&str>,
        origin: &str,
        gain: Option<f64>,
        expires: u64,
        alternate: Option<(&str, u64)>,
    ) {
        if stamp != Some(self.binding.stamp.as_str())
            || (!matches!(self.retry, NativeRetry::Resolve)
                && self.rejected(&fingerprint(origin.as_bytes())))
        {
            return;
        }
        let Ok(payload) = serde_json::to_vec(&(origin, gain, expires)) else {
            return;
        };
        let Some(data) = protected(&payload, &self.key, true) else {
            return;
        };
        // Старый клиент по-прежнему читает тройку. Резерв привязан к этой записи.
        let alternate = alternate.and_then(|(url, end)| {
            let payload = serde_json::to_vec(&(url, end)).ok()?;
            let sealed = protected(&payload, &fingerprint(&data), true)?;
            Some((fingerprint(url.as_bytes()), sealed))
        });
        let state = lock();
        if !self.valid(&state) {
            return;
        }
        if let Some(now) = clock() {
            let alternate = alternate
                .filter(|(digest, _)| self.alternate_allowed(&state, digest))
                .map(|(_, blob)| blob);
            let _ = self.binding.store.put_with_alternate(
                &self.key,
                &data,
                alternate.as_deref(),
                expires as i64,
                now,
            );
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    const TRACK: &str = "testaudioA0";

    #[test]
    fn guest_playback_does_not_follow_recovered_or_changed_profiles() {
        let _guard = TEST_SESSION.lock().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let generation = reset_session();
        assert!(guest_available(generation, data, true));
        assert!(!guest_available(generation, data, false));
        bind_guest(generation, data);
        let guest = begin(TRACK, false, None).unwrap();
        assert!(guest_available(generation, data, false));
        assert!(!guest_available(generation, &data.join("other"), false));
        assert!(!guest_available(generation, &data.join("other"), true));
        bind(generation, data, None, false);
        assert!(!guest.current());
        assert!(!guest_available(generation, data, false));
        assert!(!guest_available(generation, data, true));
        let stamp = stream_scope::scope(data).unwrap();
        let recovered = recovery(TRACK, false)
            .unwrap()
            .finish(data, &stamp)
            .unwrap();
        assert!(recovered.current());
        assert!(!guest_available(generation, data, true));
        assert!(!guest_available(generation, data, false));
        bind(generation, data, Some(&stamp), true);
        assert!(!guest_available(generation, data, true));
        assert!(!guest_available(generation, data, false));
        bind_guest(generation, data);
        let newer = begin(TRACK, false, None).unwrap();
        std::fs::write(data.join("browser.json"), b"{}").unwrap();
        assert!(!newer.current());
        assert!(!guest_available(generation, data, true));
        assert!(!guest_available(generation, data, false));
        reset_session();
        assert!(!guest_available(generation, data, true));
        bind_guest(generation, data);
        assert!(begin(TRACK, false, None).is_none());
    }
    #[test]
    fn paired_source_is_versioned_by_its_primary_and_honors_each_deadline() {
        let _guard = TEST_SESSION.lock().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let generation = reset_session();
        bind_guest(generation, data);
        let request = begin(TRACK, false, None).unwrap();
        let now = clock().unwrap();
        let end = (now + 7200) as u64;
        let primary = format!("https://example.googlevideo.com/videoplayback?expire={end}&id=main");
        let spare =
            format!("https://example.googlevideo.com/videoplayback?expire={end}&id=alternate");
        let earlier = (now + 120) as u64;
        let play = request
            .fresh(&primary, Some(1.0), end, Some((&spare, earlier)))
            .unwrap();
        let row = store(data).get(&request.key, now).unwrap().unwrap();
        assert_eq!(
            request.decode(&row),
            Some((primary.clone(), Some(1.0), end as i64))
        );
        assert_eq!(
            Request::decode_alternate(&row, now, PLAY_MARGIN),
            Some((spare.clone(), earlier))
        );
        assert!(Request::decode_alternate(&row, now + 121, PLAY_MARGIN).is_none());
        assert!(Request::decode_alternate(&row, now, PREFETCH_MARGIN).is_none());
        assert_eq!(request.load(false).unwrap().url, play.url);
        assert!(request.load(true).is_some());
        assert!(!std::fs::read(data.join("native-streams.sqlite3"))
            .unwrap()
            .windows(spare.len())
            .any(|part| part == spare.as_bytes()));
        let mut bad = row;
        bad.protected[0] ^= 1;
        assert!(Request::decode_alternate(&bad, now, PLAY_MARGIN).is_none());
        bad.protected[0] ^= 1;
        bad.alternate = Some(vec![1, 2, 3]);
        assert!(Request::decode_alternate(&bad, now, PLAY_MARGIN).is_none());
        assert!(request.decode(&bad).is_some());
        let retry = begin(TRACK, true, request.load(false).unwrap().origin.as_deref()).unwrap();
        retry
            .fresh(&spare, Some(1.0), end, Some((&primary, end)))
            .unwrap();
        let row = store(data).get(&retry.key, now).unwrap().unwrap();
        assert!(row.alternate.is_none());
        assert!(retry.load(false).is_some());
        reset_session();
    }

    #[test]
    fn encrypted_hits_recheck_session_retry_and_deletion_epoch() {
        let _guard = TEST_SESSION.lock().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let marker = data.join("browser.json");
        std::fs::write(&marker, b"{}").unwrap();
        let stamp = stream_scope::scope(data).unwrap();
        let generation = reset_session();
        lock().profile = Binding::new(data, &stamp, None).map(Arc::new);
        let fresh = begin(TRACK, false, None).unwrap();
        let now = clock().unwrap();
        let url = format!("https://fixture.googlevideo.com/test?expire={}", now + 7200);
        let end = expiry(&url, None).unwrap();
        assert_eq!(end, (now + 7200) as u64);
        assert!(expiry("https://example.test/other", None).is_none());
        assert!(expiry(&url, Some((now + 3) as u64)).is_none());
        fresh.save(Some("different"), &url, None, end);
        assert!(fresh.load(false).is_none());
        fresh.save(Some(&stamp), &url, Some(-2.5), end);
        let source = fresh.load(true).unwrap();
        assert!(progressive::owns(&source.url));
        assert_eq!(source.expires, Some(end));
        assert_eq!(source.loudness, Some(-2.5));
        assert!(begin("testaudioB1", false, None)
            .unwrap()
            .load(false)
            .is_none());
        let sealed = std::fs::read(data.join("native-streams.sqlite3")).unwrap();
        assert!(!sealed.windows(url.len()).any(|part| part == url.as_bytes()));
        let prefetch = begin("testaudioB1", false, None).unwrap();
        assert!(begin("testaudioB1", true, source.origin.as_deref()).is_none());
        assert!(fresh.current() && prefetch.current());
        let retry = begin(TRACK, true, source.origin.as_deref()).unwrap();
        assert!(retry.allow_native());
        assert!(prefetch.current());
        assert!(retry.current());
        assert!(retry.load(false).is_none());
        assert!(retry.fresh(&url, Some(2.0), end, None).is_some());
        assert!(store(data).get(&retry.key, now).unwrap().is_none());
        let concurrent = begin(TRACK, false, None).unwrap();
        assert!(concurrent
            .register(url.clone(), None, end, None, true)
            .is_none());
        let replacement = format!("{url}&revision=2");
        let new_stream = retry.fresh(&replacement, Some(2.0), end, None).unwrap();
        let other_load = retry.load(true).unwrap();
        assert_ne!(other_load.origin, new_stream.origin);
        let fallback = begin(TRACK, true, new_stream.origin.as_deref()).unwrap();
        assert!(fallback.allow_native());
        assert!(prefetch.current());
        prefetch.save(Some(&stamp), &url, None, end);
        assert!(begin("testaudioB1", false, None)
            .unwrap()
            .load(true)
            .is_some());
        assert!(!retry.current());
        assert!(fresh.fresh(&url, Some(2.0), end, None).is_none());
        fresh.save(Some(&stamp), &url, None, end);
        let second = begin(TRACK, false, None).unwrap();
        assert!(second.load(false).is_none());
        fallback.save(Some(&stamp), &replacement, Some(1.0), end);
        assert!(store(data).get(&second.key, now).unwrap().is_none());
        assert!(second.load(false).is_none());
        fallback.save(Some(&stamp), &format!("{url}&revision=3"), Some(1.0), end);
        assert_eq!(second.load(false).unwrap().loudness, Some(1.0));
        second.save(Some(&stamp), &url, None, (now + 120) as u64);
        assert!(second.load(false).is_some());
        assert!(second.load(true).is_none());
        clear(data).unwrap();
        assert!(!prefetch.current());
        assert!(!fallback.current());
        let same_track = begin(TRACK, false, None).unwrap();
        same_track.save(Some(&stamp), &url, None, end);
        let active = same_track.load(false).unwrap();
        let other = same_track.fresh(&replacement, None, end, None).unwrap();
        assert_ne!(other.origin, active.origin);
        let late = begin(TRACK, true, active.origin.as_deref()).unwrap();
        assert!(late.allow_native());
        let newer = late.load(false).unwrap();
        assert_eq!(
            newer.origin.as_ref().unwrap().digest,
            fingerprint(replacement.as_bytes())
        );
        clear(data).unwrap();
        let stale_neighbor = begin("testaudioB1", false, None).unwrap();
        for _ in 0..crate::stream_cache::MAX_ENTRIES {
            begin(TRACK, true, None).unwrap();
        }
        assert!(stale_neighbor.current());
        begin(TRACK, true, None).unwrap();
        assert!(!stale_neighbor.current());
        assert!(second.fresh(&url, None, end, None).is_none());
        second.save(Some(&stamp), &url, None, end);
        let third = begin(TRACK, false, None).unwrap();
        assert!(third.load(false).is_none());
        third.save(Some(&stamp), &url, None, end);
        std::fs::write(marker, b"null").unwrap();
        assert!(third.load(false).is_none());
        assert!(third.fresh(&url, None, end, None).is_none());
        assert!(begin(TRACK, false, None).is_none());
        reset_session();
        bind(generation, data, Some(&stamp), true);
        assert!(begin(TRACK, false, None).is_none());
        assert!(recovery(TRACK, false).is_none());

        let stamp = stream_scope::scope(data).unwrap();
        let generation = reset_session();
        bind(generation, data, None, false);
        assert!(recovery(TRACK, true).is_none());
        assert!(recovery(TRACK, false)
            .unwrap()
            .finish(data, "wrong")
            .is_none());
        let stale = recovery(TRACK, false).unwrap();
        clear(data).unwrap();
        assert!(stale.finish(data, &stamp).is_none());
        let stale = recovery(TRACK, false).unwrap();
        let k = key(&stamp, TRACK);
        store(data).put(&k, &[1, 2], end as i64, now).unwrap();
        assert!(begin(TRACK, true, None).is_none());
        assert!(stale.finish(data, &stamp).is_none());
        assert!(store(data).get(&k, now).unwrap().is_some());
        let delayed = recovery(TRACK, false).unwrap();
        let recovered = recovery(TRACK, false)
            .unwrap()
            .finish(data, &stamp)
            .unwrap();
        assert!(store(data).get(&k, now).unwrap().is_none());
        recovered.save(Some(&stamp), &url, None, end);
        assert!(begin(TRACK, false, None).unwrap().load(false).is_some());
        reset_session();
        assert!(delayed.finish(data, &stamp).is_none());
        assert!(recovery(TRACK, false).is_none());
        let generation = reset_session();
        bind(generation, data, Some(&stamp), false);
        assert!(Account::current().is_none());
        let guest = guest_pages(generation).unwrap();
        assert!(Arc::ptr_eq(&guest, &guest_pages(generation).unwrap()));
        clear(data).unwrap();
        let before_login = begin(TRACK, false, None).unwrap();
        bind(generation, data, Some(&stamp), true);
        before_login.save(Some(&stamp), &url, None, end);
        assert!(begin(TRACK, false, None).unwrap().load(false).is_none());
        assert!(guest_pages(generation).is_none());
        let account = Account::current().unwrap();
        assert_eq!(account.profile(), Some(data));
        let next = reset_session();
        assert!(guest_pages(generation).is_none());
        assert!(!Arc::ptr_eq(&guest, &guest_pages(next).unwrap()));
        assert!(account.profile().is_none());
        let generation = reset_session();
        bind(generation, data, Some(&stamp), true);
        let active = Account::current().unwrap();
        let other_profile = begin(TRACK, false, None).unwrap();
        assert!(begin(TRACK, true, source.origin.as_deref()).is_none());
        assert!(other_profile.current());
        assert!(account.profile().is_none());
        std::fs::write(data.join("browser.json"), b"{}").unwrap();
        assert!(active.profile().is_none());
        reset_session();
    }
}
