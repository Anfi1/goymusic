use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_TTL: Duration = Duration::from_secs(20 * 60);
pub const SAFETY_MARGIN: Duration = Duration::from_secs(120);
// В локальном прокси 64 адреса, часть нужна для SoundCloud и повторных запросов.
pub const MAX_ENTRIES: usize = 48;

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedStream {
    pub url: String,
    pub loudness: Option<f64>,
    pub expires: Option<u64>,
    pub(crate) origin: Option<std::sync::Arc<crate::stream_disk::Origin>>,
}

impl ResolvedStream {
    pub fn new(url: String, loudness: Option<f64>) -> Self {
        Self { url, loudness: loudness.filter(|value| value.is_finite()), expires: None, origin: None }
    }
}

#[derive(Clone, Debug)]
struct CachedStream {
    source: ResolvedStream,
    expires_at: Instant,
    order: u64,
}

/// Bounded in-memory cache for resolved stream URLs.
/// Parses YouTube `expire=<unix>` query parameters when present and applies a safety margin.
#[derive(Clone, Debug)]
pub struct StreamCache {
    entries: HashMap<String, CachedStream>,
    max_entries: usize,
    default_ttl: Duration,
    safety_margin: Duration,
    next_order: u64,
}

impl Default for StreamCache {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamCache {
    pub fn new() -> Self {
        Self::with_config(MAX_ENTRIES, DEFAULT_TTL, SAFETY_MARGIN)
    }

    pub fn with_config(max_entries: usize, default_ttl: Duration, safety_margin: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: max_entries.max(1),
            default_ttl,
            safety_margin,
            next_order: 1,
        }
    }

    fn fresh(&self, id: &str) -> Option<&ResolvedStream> {
        let entry = self.entries.get(id)?;
        (entry.expires_at > Instant::now() && crate::progressive::can_reuse(&entry.source.url))
            .then_some(&entry.source)
    }

    pub fn contains_fresh(&self, id: &str) -> bool {
        self.fresh(id).is_some()
    }

    pub fn get(&self, id: &str) -> Option<ResolvedStream> {
        self.fresh(id).cloned()
    }

    pub fn put(&mut self, id: String, source: ResolvedStream) {
        if id.trim().is_empty() || source.url.trim().is_empty() {
            return;
        }
        let now = Instant::now();
        self.prune_expired(now);
        let lifetime = if crate::sc_likes::is_track_id(&id) {
            self.default_ttl.min(Duration::from_secs(210))
        } else { self.default_ttl };
        // Локальный адрес скрывает срок подписанной ссылки на сервере.
        let wall = SystemTime::now();
        let ttl = compute_ttl(&source.url, lifetime, self.safety_margin, wall);
        let ttl = match source.expires {
            Some(expiry) => ttl.and_then(|ttl| {
                let remaining = expiry.checked_sub(wall.duration_since(UNIX_EPOCH).ok()?.as_secs())?;
                let margin = self.safety_margin.as_secs().min(10);
                let safe = remaining.checked_sub(margin)?;
                (safe > 0).then_some(ttl.min(Duration::from_secs(safe)))
            }),
            None => ttl,
        };
        let Some(ttl) = ttl else {
            // URL is already expired or within the safety margin; drop any stale copy and skip caching.
            self.entries.remove(&id);
            return;
        };
        if !self.entries.contains_key(&id) && self.entries.len() >= self.max_entries {
            self.evict_oldest();
        }
        let order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        self.entries.insert(
            id,
            CachedStream {
                source,
                expires_at: now + ttl,
                order,
            },
        );
    }

    /// Removes a cached stream URL (e.g. before retrying with `skipFast`).
    pub fn invalidate(&mut self, id: &str) {
        self.entries.remove(id);
    }

    pub fn clear_yandex(&mut self) {
        self.entries.retain(|id, _| !crate::yandex_collection::is_yandex_id(id));
    }

    pub fn clear_soundcloud(&mut self) {
        self.entries.retain(|id, _| !crate::sc_likes::is_track_id(id));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn prune_expired(&mut self, now: Instant) {
        self.entries.retain(|_, entry| entry.expires_at > now);
    }

    fn evict_oldest(&mut self) {
        if let Some(oldest_key) = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.order)
            .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest_key);
        }
    }
}

fn parse_expire_param(url: &str) -> Option<u64> {
    let (_, query_and_frag) = url.split_once('?')?;
    let query = query_and_frag.split('#').next().unwrap_or(query_and_frag);
    for pair in query.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            if key.eq_ignore_ascii_case("expire") {
                return value.parse::<u64>().ok();
            }
        }
    }
    None
}

fn compute_ttl(
    url: &str,
    default_ttl: Duration,
    safety_margin: Duration,
    now_wall: SystemTime,
) -> Option<Duration> {
    let Some(expire_unix) = parse_expire_param(url) else {
        return (!default_ttl.is_zero()).then_some(default_ttl);
    };
    let now_unix = now_wall.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let remaining = expire_unix.checked_sub(now_unix)?;
    let safe_secs = remaining.checked_sub(safety_margin.as_secs())?;
    if safe_secs == 0 {
        return None;
    }
    let clamped = Duration::from_secs(safe_secs).min(default_ttl);
    (!clamped.is_zero()).then_some(clamped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn cache_preserves_loudness_only_for_its_resolved_source() {
        let mut cache = StreamCache::new();
        let original = ResolvedStream::new("https://example.test/first".into(), Some(8.5));
        cache.put("track".into(), original.clone());
        assert_eq!(cache.get("track"), Some(original));
        let next = ResolvedStream::new("https://example.test/second".into(), None);
        cache.put("track".into(), next.clone());
        assert_eq!(cache.get("track"), Some(next));
        assert_eq!(ResolvedStream::new("source".into(), Some(f64::NAN)).loudness, None);
    }

    #[test]
    fn yandex_logout_keeps_other_sources() {
        let mut cache = StreamCache::new();
        for id in ["yandex:1", "ya:2", "sc:1", "video"] {
            cache.put(id.into(), ResolvedStream::new("source".into(), None));
        }
        cache.clear_yandex();
        assert_eq!(cache.len(), 2);
        assert!(cache.contains_fresh("video"));
        assert!(cache.contains_fresh("sc:1"));
    }

    #[test]
    fn loopback_must_not_outlive_original_link() {
        let mut cache = StreamCache::new();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let mut item = ResolvedStream::new("http://127.0.0.1:5000/s/test/source".into(), None);
        item.expires = Some(now + 210);
        cache.put("track".into(), item.clone());
        assert!(cache.contains_fresh("track"));
        item.expires = Some(now + 9);
        cache.put("track".into(), item);
        assert!(cache.is_empty());
    }

    #[test]
    fn hit_miss_invalidate_and_clear() {
        let mut cache = StreamCache::new();
        assert!(cache.is_empty());
        assert_eq!(cache.get("a"), None);

        cache.put("a".into(), ResolvedStream::new("https://example.com/audio.webm".into(), None));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get("a").map(|stream| stream.url), Some("https://example.com/audio.webm".into()));

        cache.invalidate("a");
        assert_eq!(cache.get("a"), None);
        assert!(cache.is_empty());

        cache.put("b".into(), ResolvedStream::new("https://example.com/b.webm".into(), None));
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.get("b"), None);
    }

    #[test]
    fn parses_expire_param_and_applies_safety_margin() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        // 600s remaining minus 120s margin = 480s
        let future_url = "https://rr1.googlevideo.com/videoplayback?itag=251&expire=1700000600&sig=abc";
        assert_eq!(
            compute_ttl(future_url, DEFAULT_TTL, SAFETY_MARGIN, now),
            Some(Duration::from_secs(480))
        );
        // Clamped to default_ttl when far in the future
        let far_url = "https://rr1.googlevideo.com/videoplayback?expire=1700010000#frag";
        assert_eq!(
            compute_ttl(far_url, DEFAULT_TTL, SAFETY_MARGIN, now),
            Some(DEFAULT_TTL)
        );
        // Inside safety margin -> not cached
        let soon_url = "https://rr1.googlevideo.com/videoplayback?expire=1700000100";
        assert_eq!(compute_ttl(soon_url, DEFAULT_TTL, SAFETY_MARGIN, now), None);
        // Already expired -> not cached
        let past_url = "https://rr1.googlevideo.com/videoplayback?expire=1699999000";
        assert_eq!(compute_ttl(past_url, DEFAULT_TTL, SAFETY_MARGIN, now), None);
    }

    #[test]
    fn evicts_expired_entries() {
        let mut cache = StreamCache::with_config(8, Duration::from_millis(25), Duration::ZERO);
        cache.put("short".into(), ResolvedStream::new("https://example.com/short".into(), None));
        assert!(cache.get("short").is_some());
        thread::sleep(Duration::from_millis(40));
        assert_eq!(cache.get("short"), None);
        // Next insert prunes expired entries from the map.
        cache.put("fresh".into(), ResolvedStream::new("https://example.com/fresh".into(), None));
        assert_eq!(cache.len(), 1);
        assert!(cache.get("fresh").is_some());
    }

    #[test]
    fn enforces_capacity_cap_by_evicting_oldest() {
        let mut cache = StreamCache::with_config(2, DEFAULT_TTL, SAFETY_MARGIN);
        cache.put("k1".into(), ResolvedStream::new("https://example.com/1".into(), None));
        cache.put("k2".into(), ResolvedStream::new("https://example.com/2".into(), None));
        cache.put("k3".into(), ResolvedStream::new("https://example.com/3".into(), None));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get("k1"), None);
        assert_eq!(cache.get("k2").map(|stream| stream.url), Some("https://example.com/2".into()));
        assert_eq!(cache.get("k3").map(|stream| stream.url), Some("https://example.com/3".into()));
    }

    #[test]
    fn put_with_soon_to_expire_url_invalidates_stale_entry() {
        let mut cache = StreamCache::new();
        cache.put("vid".into(), ResolvedStream::new("https://example.com/old".into(), None));
        let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        cache.put("vid".into(), ResolvedStream::new(format!("https://example.com/new?expire={}", now_unix + 30), None));
        assert_eq!(cache.get("vid"), None);
    }
}
