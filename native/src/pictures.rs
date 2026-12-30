use std::collections::{HashMap, VecDeque};
use std::env;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use iced::widget::image::Handle;
use image::{AnimationDecoder, ImageDecoder, ImageReader, Limits};
use crate::catalog::{self, Track};

const MAX_FILE: usize = 4 * 1024 * 1024;
const COVER_CACHE_SIZE: usize = 10;
const COVER_CACHE_BYTES: usize = 9 * 1024 * 1024;
pub const TILE_CACHE_BYTES: usize = 24 * 1024 * 1024;
const THUMB_CACHE_SIZE: usize = 180;
const AMBIENT_CACHE_SIZE: usize = 2;
const MAX_IN_FLIGHT: usize = 6;
const MISS_TTL: Duration = Duration::from_secs(15);
const MAX_SOURCE_ATTEMPTS: u8 = 2;
const EXHAUSTED_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_SOURCE_BYTES: usize = 8192;
const MAX_DISK_FILES: usize = 256;
const PRUNE_INTERVAL: usize = 16;
const COVER_MAX_EDGE: u32 = 440;
const THUMB_MAX_EDGE: u32 = 112;
const BANNER_MAX_WIDTH: u32 = 1080;
const BANNER_MAX_HEIGHT: u32 = 360;
const AMBIENT_MAX_EDGE: u32 = 96;
const AMBIENT_SATURATION: f32 = 1.5;
const AMBIENT_BRIGHTNESS: f32 = 0.5;
// В Deck обложка занимает 130% окна, а радиус размытия составляет 80 px.
fn ambient_sigma(edge: u32) -> f32 {
    80.0 * edge as f32 / (1.3 * 1920.0)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmbientBlur {
    width: u32,
    height: u32,
    sigma_steps: u16,
}

impl AmbientBlur {
    pub fn for_viewport(cover: &Handle, width: f32, height: f32) -> Option<Self> {
        let Handle::Rgba { width: source_w, height: source_h, .. } = cover else {
            return None;
        };
        if (*source_w <= 1 && *source_h <= 1)
            || !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0
        {
            return None;
        }

        let (width_tex, height_tex) = fit_within(*source_w, *source_h, AMBIENT_MAX_EDGE, AMBIENT_MAX_EDGE);
        let cover_scale = 1.3 * (width / width_tex as f32).max(height / height_tex as f32);
        let max_sigma = width_tex.max(height_tex) as f32;
        let sigma_steps = (4.0 * (80.0 / cover_scale).min(max_sigma)).round() as u16;
        Some(Self { width: width_tex, height: height_tex, sigma_steps })
    }

    pub fn render(self, cover: Handle) -> Option<Handle> {
        let Handle::Rgba { width, height, pixels, .. } = cover else {
            return None;
        };
        let source = image::RgbaImage::from_raw(width, height, pixels.as_ref().to_vec())?;
        let source = image::imageops::resize(&source, self.width, self.height, image::imageops::FilterType::Triangle);
        Some(render_ambient(source, self.sigma_steps as f32 / 4.0))
    }
}

const AVATAR_MAX_EDGE: u32 = 96;

#[derive(Clone, Debug)]
pub struct Picture {
    pub cover: Handle,
    pub thumbnail: Handle,
    pub ambient: Handle,
    pub has_cover: bool,
    pub cover_rgb: Option<[u8; 3]>,
}

struct CacheEntry {
    id: String,
    art: Option<Picture>,
    url: Option<String>,
    retry_at: Option<Instant>,
    failures: u8,
    exhausted_until: Option<Instant>,
    variant: ArtworkVariant,
    source: ArtworkSource,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArtworkSize {
    #[default]
    Row,
    Tile(u32),
    Full,
}

impl ArtworkSize {
    pub fn from_cover(cover: bool) -> Self {
        if cover { Self::Full } else { Self::Row }
    }

    pub fn tile(logical: f32, scale: f32) -> Self {
        let edge = (logical * scale).ceil() as u32;
        Self::Tile([160, 224, 256, 320, 384, COVER_MAX_EDGE].into_iter()
            .find(|&tier| tier >= edge).unwrap_or(COVER_MAX_EDGE))
    }

    pub fn cover(self) -> bool { self != Self::Row }

    pub fn tile_bytes(self) -> usize {
        match self { Self::Tile(edge) => edge as usize * edge as usize * 4, _ => 0 }
    }

    fn satisfies(self, requested: Self) -> bool {
        match (self, requested) {
            (_, Self::Row) | (Self::Full, _) => true,
            (Self::Tile(current), Self::Tile(needed)) => current >= needed,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ArtworkVariant {
    size: ArtworkSize,
    artist: bool,
    banner: bool,
}

impl ArtworkVariant {
    fn source_key(self, url: &str) -> String {
        artwork_url_for_size(url, self.banner, self.size)
    }

    fn shares_tile_pixels(self, requested: Self, picture: &Picture) -> bool {
        let (ArtworkSize::Tile(cached_edge), ArtworkSize::Tile(requested_edge)) = (self.size, requested.size)
        else { return false; };
        // Если обложка меньше лимита, декодер уже взял ее в исходном размере.
        !self.banner && picture.has_cover && matches!(
            &picture.cover,
            Handle::Rgba { width, height, .. } if width == height && *width <= requested_edge
                && (cached_edge >= requested_edge || *width < cached_edge)
        )
    }
}

#[derive(Clone, Default)]
enum ArtworkSource {
    #[default]
    Unshared,
    Original,
    Rewritten(Arc<str>),
}

impl ArtworkSource {
    fn url<'a>(&'a self, original: Option<&'a str>) -> Option<&'a str> {
        match self {
            Self::Unshared => None,
            Self::Original => original,
            Self::Rewritten(url) => Some(url.as_ref()),
        }
    }
}

struct InFlight {
    id: String,
    url: Option<String>,
    variant: ArtworkVariant,
    source: ArtworkSource,
}

// Рабочий поток может получить устаревший ответ уже после Ctrl+Shift+R.
#[derive(Clone, Debug, Default)]
pub struct ArtworkBatch(Arc<Mutex<bool>>);

impl ArtworkBatch {
    fn persist(&self, dir: &Path, key: &str, bytes: &[u8]) {
        let retired = self.0.lock().unwrap_or_else(|err| err.into_inner());
        if !*retired {
            write_disk_cache_in(dir, key, bytes);
        }
    }

    pub fn retire_and_clear(self) -> std::io::Result<()> {
        *self.0.lock().unwrap_or_else(|err| err.into_inner()) = true;
        if let Some(dir) = disk_cache_dir() {
            clear_disk_cache_in(&dir)?;
        }
        Ok(())
    }
}

pub struct Cache {
    batch: ArtworkBatch,
    retiring: usize,
    items: VecDeque<CacheEntry>,
    // У больших обложек и карточек отдельные лимиты, чтобы прокрутка не вытесняла обложку плеера.
    covers: VecDeque<String>,
    tiles: VecDeque<String>,
    // Heavy blurred ambient textures stay bounded separately (2 entries, ~72 KB).
    ambients: VecDeque<(String, Handle)>,
    // Playing track ambient is pinned so playlist/card thumbnail fetches never evict it.
    pinned_ambient: Option<(String, Handle)>,
    empty_ambient: Handle,
    in_flight: Vec<InFlight>,
    retry_input_at: Option<Instant>,
    pub revision: u64,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            batch: ArtworkBatch::default(),
            retiring: 0,
            items: VecDeque::new(),
            covers: VecDeque::new(),
            tiles: VecDeque::new(),
            ambients: VecDeque::new(),
            pinned_ambient: None,
            empty_ambient: Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
            in_flight: Vec::new(),
            retry_input_at: None,
            revision: 0,
        }
    }
}

impl Cache {
    pub fn get(&self, id: &str) -> Option<&Picture> {
        self.items.iter().find(|entry| entry.id == id).and_then(|entry| entry.art.as_ref())
    }

    pub fn get_thumbnail(&self, id: &str) -> Option<&Handle> {
        self.get(id).map(|pic| &pic.thumbnail)
    }

    pub fn pin_ambient(&mut self, id: String, handle: Handle) {
        self.pinned_ambient = Some((id, handle));
    }

    pub fn get_ambient(&self, id: &str) -> Option<&Handle> {
        if let Some((pinned_id, handle)) = &self.pinned_ambient {
            if pinned_id == id {
                return Some(handle);
            }
        }
        self.ambients.iter().find(|(k, _)| k == id).map(|(_, handle)| handle)
    }

    pub fn touch_ambient(&mut self, id: &str) {
        if let Some(pos) = self.ambients.iter().position(|(k, _)| k == id) {
            if pos != 0 {
                if let Some(entry) = self.ambients.remove(pos) {
                    self.ambients.push_front(entry);
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn diagnostics(&self) -> serde_json::Value {
        let mut handles = std::collections::HashSet::new();
        let mut bytes = 0usize;
        let mut add = |handle: &Handle| {
            if handles.insert(handle.id()) { bytes += rgba_bytes(handle); }
        };
        for pic in self.items.iter().filter_map(|entry| entry.art.as_ref()) {
            add(&pic.cover);
            add(&pic.thumbnail);
            add(&pic.ambient);
        }
        if let Some((_, pinned)) = &self.pinned_ambient { add(pinned); }
        serde_json::json!({
            "retained": self.items.len(), "tiles": self.tiles.len(), "covers": self.covers.len(),
            "handles": handles.len(), "rgba_bytes": bytes, "pending": self.in_flight.len(),
        })
    }

    pub fn ambient_len(&self) -> usize {
        self.ambients.len()
    }

    pub fn cover_len(&self) -> usize {
        self.covers.len()
    }

    pub fn trim_inactive_tiles(&mut self) {
        // Еще одно представление без сетки уже открылось. Для возврата оставляем последний ряд.
        const WARM_TILES: usize = 12;
        if self.tiles.len() <= WARM_TILES { return; }
        while self.tiles.len() > WARM_TILES {
            let Some(id) = self.tiles.pop_back() else { break };
            if let Some(entry) = self.items.iter_mut().find(|entry| entry.id == id) {
                downgrade_to_row(entry);
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn batch(&self) -> ArtworkBatch { self.batch.clone() }

    pub fn reset(&mut self) -> ArtworkBatch {
        let prior = self.batch();
        *self = Self {
            revision: self.revision.wrapping_add(1),
            retiring: self.retiring + self.in_flight.len(),
            ..Self::default()
        };
        prior
    }

    pub fn accept(&mut self, batch: &ArtworkBatch) -> bool {
        let active = Arc::ptr_eq(&self.batch.0, &batch.0);
        if !active {
            self.retiring = self.retiring.saturating_sub(1);
        }
        active
    }

    pub fn available(&self) -> bool { self.remaining_slots() != 0 }

    pub fn remaining_slots(&self) -> usize { MAX_IN_FLIGHT.saturating_sub(self.in_flight.len() + self.retiring) }

    pub fn allow_cooled_retries(&mut self, now: Instant) -> bool {
        let previous = self.retry_input_at.replace(now);
        self.items.iter().any(|entry| entry.exhausted_until.is_some_and(|deadline| {
            deadline <= now && previous.is_none_or(|input| input < deadline)
        }))
    }

    fn ready_to_request(&self, entry: &CacheEntry, url: Option<&str>, now: Instant) -> bool {
        (url.is_some() && entry.url.as_deref() != url)
            || entry.retry_at.is_some_and(|deadline| deadline <= now)
            || entry.exhausted_until.zip(self.retry_input_at).is_some_and(|(deadline, input)| deadline <= input)
    }

    pub fn can_prepare_cover(&self, id: &str, url: Option<&str>, now: Instant) -> bool {
        if url.is_some_and(|url| url.is_empty() || url.len() > MAX_SOURCE_BYTES) {
            return false;
        }
        self.in_flight.iter().any(|entry| entry.id == id)
            || self.items.iter().find(|entry| entry.id == id).is_none_or(|entry| {
                entry.art.as_ref().is_some_and(|picture| picture.has_cover)
                    || entry.failures == 0
                    || self.ready_to_request(entry, url, now)
            })
    }

    pub fn request(&mut self, id: &str) -> bool {
        self.request_with_cover(id, false)
    }

    /// Requests artwork for `id`. When `want_cover` is true and the entry currently holds
    /// only a thumbnail (or had its large cover evicted), it is re-queued for HD promotion.
    pub fn request_with_cover(&mut self, id: &str, want_cover: bool) -> bool {
        self.request_art(id, None, want_cover, Instant::now())
    }

    pub fn request_with_url(&mut self, id: &str, url: &str, want_cover: bool) -> bool {
        if url.is_empty() || url.len() > MAX_SOURCE_BYTES { return false; }
        self.request_art(id, Some(url), want_cover, Instant::now())
    }

    fn request_art(&mut self, id: &str, url: Option<&str>, want_cover: bool, now: Instant) -> bool {
        self.request_variant_at(id, url, ArtworkVariant { size: ArtworkSize::from_cover(want_cover), ..ArtworkVariant::default() }, false, now)
    }

    pub fn request_variant(&mut self, id: &str, url: Option<&str>, size: ArtworkSize, artist: bool, banner: bool) -> bool {
        if url.is_some_and(|url| url.is_empty() || url.len() > MAX_SOURCE_BYTES) { return false; }
        self.request_variant_at(id, url, ArtworkVariant { size, artist, banner }, true, Instant::now())
    }

    fn request_variant_at(&mut self, id: &str, url: Option<&str>, variant: ArtworkVariant, share: bool, now: Instant) -> bool {
        if !self.available() || self.in_flight.iter().any(|entry| entry.id == id) { return false; }
        if let Some(i) = self.items.iter().position(|entry| entry.id == id) {
            // Keep visible art (including a miss) ahead of off-screen history.
            if i != 0 {
                let item = self.items.remove(i).unwrap();
                self.items.push_front(item);
            }
            let entry = self.items.front().unwrap();
            let same_source = share && entry.failures == 0 && entry.url.as_deref() != url
                && entry.source.url(entry.url.as_deref()).zip(url)
                    .is_some_and(|(key, url)| key == entry.variant.source_key(url).as_str());
            if self.ready_to_request(entry, url, now) && !same_source {
                return self.request_uncached(id, url, variant, share, now);
            }
            if entry.failures > 0 { return false; }
            if entry.art.is_some() && entry.variant.size.satisfies(variant.size)
                && entry.variant.artist == variant.artist && entry.variant.banner == variant.banner
            {
                touch(&mut self.covers, id);
                touch(&mut self.tiles, id);
                return false;
            }
        }
        self.request_uncached(id, url, variant, share, now)
    }

    fn request_uncached(&mut self, id: &str, url: Option<&str>, variant: ArtworkVariant, share: bool, now: Instant) -> bool {
        let source = if let Some(original) = url.filter(|_| share) {
            let key = variant.source_key(original);
            if self.in_flight.iter().any(|job| {
                job.variant == variant && job.source.url(job.url.as_deref()) == Some(key.as_str())
            }) {
                return false;
            }
            let cached = self.items.iter().find(|entry| {
                if entry.failures != 0 || entry.source.url(entry.url.as_deref()) != Some(key.as_str()) {
                    return false;
                }
                entry.art.as_ref().is_some_and(|picture| {
                    entry.variant == variant || (matches!(&entry.source, ArtworkSource::Original)
                        && entry.url.as_deref() == url
                        && entry.variant.artist == variant.artist && entry.variant.banner == variant.banner
                        && entry.variant.shares_tile_pixels(variant, picture))
                })
            });
            let source = if key == original {
                ArtworkSource::Original
            } else if let Some(ArtworkSource::Rewritten(saved)) = cached.map(|entry| &entry.source) {
                ArtworkSource::Rewritten(saved.clone())
            } else {
                ArtworkSource::Rewritten(key.into())
            };
            if let Some(art) = cached.and_then(|entry| entry.art.clone()) {
                self.store(id.to_owned(), url.map(str::to_owned), variant, source, Some(art), now);
                return false;
            }
            source
        } else {
            ArtworkSource::Unshared
        };
        self.in_flight.push(InFlight { id: id.to_owned(), url: url.map(str::to_owned), variant, source });
        true
    }

    pub fn finish(&mut self, id: String, art: Option<Picture>) {
        self.finish_at(id, art, Instant::now());
    }

    pub fn retry_at(&self, id: &str, url: &str) -> Option<Instant> {
        self.source_retry_at(id, Some(url))
    }

    pub fn source_retry_at(&self, id: &str, url: Option<&str>) -> Option<Instant> {
        self.items.iter().find(|entry| entry.id == id && entry.url.as_deref() == url).and_then(|entry| entry.retry_at)
    }

    fn finish_at(&mut self, id: String, mut art: Option<Picture>, now: Instant) {
        if let Some(pic) = art.as_mut() {
            self.share_pixels(pic);
        }
        let job = self.in_flight.iter().position(|job| job.id == id)
            .map(|position| self.in_flight.swap_remove(position));
        let variant = job.as_ref().map(|job| job.variant).unwrap_or_else(|| ArtworkVariant {
            size: ArtworkSize::from_cover(art.as_ref().is_some_and(|picture| picture.has_cover)),
            ..ArtworkVariant::default()
        });
        let (url, source) = job.map(|job| (job.url, job.source)).unwrap_or_default();
        self.store(id, url, variant, source, art, now);
    }

    fn share_pixels(&self, pic: &mut Picture) {
        // У разных треков могут быть общий cover.jpg или разные ссылки на одну обложку.
        // Сравниваем уже обрезанные пиксели. Средний цвет исходников может отличаться.
        let reuse = |handle: &Handle| {
            self.items.iter().filter_map(|entry| entry.art.as_ref())
                .find_map(|other| {
                    if same_rgba(handle, &other.thumbnail) {
                        Some(&other.thumbnail)
                    } else if other.cover.id() != other.thumbnail.id() && same_rgba(handle, &other.cover) {
                        Some(&other.cover)
                    } else {
                        None
                    }
                })
                .unwrap_or(handle)
                .clone()
        };
        let shared_cover = same_rgba(&pic.cover, &pic.thumbnail);
        pic.thumbnail = reuse(&pic.thumbnail);
        if shared_cover {
            pic.cover = pic.thumbnail.clone();
        } else if pic.has_cover {
            pic.cover = reuse(&pic.cover);
        }
        if same_rgba(&pic.ambient, &self.empty_ambient) {
            pic.ambient = self.empty_ambient.clone();
        }
    }

    fn store(&mut self, id: String, url: Option<String>, variant: ArtworkVariant, source: ArtworkSource, art: Option<Picture>, now: Instant) {
        let old = self.items.iter().position(|entry| entry.id == id)
            .and_then(|position| self.items.remove(position));
        let url = url.or_else(|| old.as_ref().and_then(|entry| entry.url.clone()));
        let failures = if art.is_some() { 0 } else {
            old.as_ref().filter(|entry| entry.url == url)
                .map_or(1, |entry| entry.failures.saturating_add(1))
        };
        let retry_at = (failures > 0 && failures < MAX_SOURCE_ATTEMPTS).then_some(now + MISS_TTL);
        let exhausted_until = (failures >= MAX_SOURCE_ATTEMPTS).then_some(now + EXHAUSTED_COOLDOWN);
        if art.is_none() {
            if let Some(CacheEntry { art: Some(art), variant, .. }) = old {
                self.items.push_front(CacheEntry { id, art: Some(art), url, retry_at, failures, exhausted_until, variant, source: ArtworkSource::Unshared });
                return;
            }
        }
        self.covers.retain(|k| *k != id);
        self.tiles.retain(|k| *k != id);
        self.ambients.retain(|(k, _)| *k != id);

        if let Some(ref pic) = art {
            let budget = match variant.size {
                ArtworkSize::Full if pic.has_cover => Some((&mut self.covers, COVER_CACHE_SIZE, COVER_CACHE_BYTES)),
                ArtworkSize::Tile(_) => Some((&mut self.tiles, THUMB_CACHE_SIZE, TILE_CACHE_BYTES)),
                _ => None,
            };
            if let Some((entries, max_entries, max_bytes)) = budget {
                let charge = |size, art: &Picture| match (variant.size, size) {
                    (ArtworkSize::Full, ArtworkSize::Full) => Some((art.cover.id(), rgba_bytes(&art.cover))),
                    // При разных размерах запроса сохраняем прежний запас байтов для каждого размера.
                    (ArtworkSize::Tile(_), size @ ArtworkSize::Tile(_)) => Some((art.cover.id(), size.tile_bytes())),
                    _ => None,
                };
                let mut used = 0;
                let mut refs = HashMap::with_capacity(entries.len() + 1);
                for key in charge(variant.size, pic).into_iter().chain(self.items.iter().filter_map(|entry| {
                    charge(entry.variant.size, entry.art.as_ref()?)
                })) {
                    let bytes = key.1;
                    let count = refs.entry(key).or_insert(0);
                    if *count == 0 { used += bytes; }
                    *count += 1;
                }
                while entries.len() >= max_entries || used > max_bytes {
                    let Some(evicted) = entries.pop_back() else { break; };
                    let Some(entry) = self.items.iter_mut().find(|entry| entry.id == evicted) else { continue; };
                    if let Some(key) = entry.art.as_ref().and_then(|art| charge(entry.variant.size, art)) {
                        if let Some(count) = refs.get_mut(&key) {
                            *count -= 1;
                            if *count == 0 { used -= key.1; }
                        }
                    }
                    downgrade_to_row(entry);
                }
                entries.push_front(id.clone());
            }

            // Skip 1x1 placeholder ambients so thumbnail-only loads never evict real blurred textures.
            if is_real_ambient(&pic.ambient) {
                while self.ambients.len() >= AMBIENT_CACHE_SIZE {
                    if let Some((evicted_id, _)) = self.ambients.pop_back() {
                        if let Some(evicted_pic) = self.items.iter_mut()
                            .find(|entry| entry.id == evicted_id).and_then(|entry| entry.art.as_mut())
                        {
                            evicted_pic.ambient = self.empty_ambient.clone();
                        }
                    }
                }
                self.ambients.push_front((id.clone(), pic.ambient.clone()));
            }
        }

        while self.items.len() >= THUMB_CACHE_SIZE {
            if let Some(evicted) = self.items.pop_back() {
                self.covers.retain(|k| *k != evicted.id);
                self.tiles.retain(|k| *k != evicted.id);
                self.ambients.retain(|(k, _)| *k != evicted.id);
            }
        }
        self.items.push_front(CacheEntry { id, art, url, retry_at, failures, exhausted_until, variant, source });
        self.revision += 1;
    }
}

fn same_rgba(a: &Handle, b: &Handle) -> bool {
    match (a, b) {
        (Handle::Rgba { width: w, height: h, pixels, .. },
         Handle::Rgba { width, height, pixels: other, .. }) =>
            w == width && h == height && (a.id() == b.id() || pixels.as_ref() == other.as_ref()),
        _ => false,
    }
}

fn rgba_bytes(handle: &Handle) -> usize {
    match handle {
        Handle::Rgba { width, height, .. } => *width as usize * *height as usize * 4,
        _ => 0,
    }
}

fn downgrade_to_row(entry: &mut CacheEntry) {
    entry.variant.size = ArtworkSize::Row;
    entry.source = ArtworkSource::Unshared;
    if let Some(picture) = entry.art.as_mut() {
        picture.cover = picture.thumbnail.clone();
        picture.has_cover = false;
    }
}

fn touch(queue: &mut VecDeque<String>, id: &str) {
    if let Some(index) = queue.iter().position(|key| key == id).filter(|&index| index != 0) {
        if let Some(key) = queue.remove(index) { queue.push_front(key); }
    }
}

fn sidecar(audio: &Path) -> Option<Vec<u8>> {
    let parent = audio.parent()?;
    for ext in ["jpg", "png", "jpeg", "webp"] {
        for candidate in [audio.with_extension(ext), parent.join(format!("cover.{ext}")), parent.join(format!("folder.{ext}"))] {
            if candidate == audio { continue; }
            let Ok(f) = File::open(candidate) else { continue };
            let len = f.metadata().ok()?.len();
            if len == 0 || len > MAX_FILE as u64 { continue; }
            let mut bytes = Vec::with_capacity(len as usize);
            if f.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).is_ok() && bytes.len() <= MAX_FILE { return Some(bytes); }
        }
    }
    None
}

const FAST_DECODE_PIXELS: u64 = 1024 * 1024;
const FAST_DECODE_BYTES: u64 = 8 * 1024 * 1024;
static LARGE_DECODE: Mutex<()> = Mutex::new(());

type DecodePermit = Option<MutexGuard<'static, ()>>;

fn large_decode(width: u32, height: u32, bytes: u64) -> bool {
    u64::from(width) * u64::from(height) > FAST_DECODE_PIXELS || bytes > FAST_DECODE_BYTES
}

fn decode_rgba(bytes: &[u8]) -> Option<(image::RgbaImage, DecodePermit)> {
    if bytes.is_empty() || bytes.len() > MAX_FILE {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(40 * 1024 * 1024);
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    let bytes = decoder.total_bytes();
    // Сохраняем резерв выходного буфера, который ImageReader::decode делает сам.
    limits.reserve(bytes).ok()?;
    decoder.set_limits(limits).ok()?;
    // Ограничиваем большие распаковки и ресайзы, оставляя миниатюры независимыми.
    let permit = large_decode(width, height, bytes).then(||
        LARGE_DECODE.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let image = image::DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
    Some((image, permit))
}

const LETTERBOX_MAX_RATIO: f32 = 0.18;
const LETTERBOX_LUMA_THRESHOLD: f32 = 10.0;

fn row_avg_luma(rgba: &image::RgbaImage, y: u32) -> f32 {
    let w = rgba.width();
    if w == 0 {
        return 255.0;
    }
    let step = (w / 64).max(1);
    let mut sum = 0.0_f32;
    let mut count = 0_u32;
    let mut x = 0;
    while x < w {
        let p = rgba.get_pixel(x, y);
        sum += 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
        count += 1;
        x += step;
    }
    if count == 0 { 255.0 } else { sum / count as f32 }
}

fn letterbox_bounds(rgba: &image::RgbaImage) -> (u32, u32) {
    let h = rgba.height();
    let max_trim = ((h as f32) * LETTERBOX_MAX_RATIO).floor() as u32;
    let mut top = 0_u32;
    while top < max_trim && row_avg_luma(rgba, top) < LETTERBOX_LUMA_THRESHOLD {
        top += 1;
    }
    let mut bottom = h;
    let min_bottom = h.saturating_sub(max_trim);
    while bottom > min_bottom && bottom > top + 1 && row_avg_luma(rgba, bottom - 1) < LETTERBOX_LUMA_THRESHOLD {
        bottom -= 1;
    }
    if bottom <= top { (0, h) } else { (top, bottom) }
}

#[cfg(test)]
fn decode_square(bytes: &[u8]) -> Option<image::DynamicImage> {
    let (source, _permit) = decode_rgba(bytes)?;
    let bounds = square_bounds(&source)?;
    Some(image::DynamicImage::ImageRgba8(resize_square(
        source, bounds, bounds.2, image::imageops::FilterType::Triangle,
    )))
}

fn resize_square(
    source: image::RgbaImage,
    (x, y, side): (u32, u32, u32),
    edge: u32,
    filter: image::imageops::FilterType,
) -> image::RgbaImage {
    if edge == side && source.dimensions() == (side, side) {
        return source;
    }
    let square = image::imageops::crop_imm(&source, x, y, side, side);
    if edge == side {
        square.to_image()
    } else {
        image::imageops::resize(&*square, edge, edge, filter)
    }
}

fn square_bounds(rgba: &image::RgbaImage) -> Option<(u32, u32, u32)> {
    let (top, bottom) = letterbox_bounds(rgba);
    let trimmed_h = bottom.saturating_sub(top);
    // Album thumbnails often arrive inside a widescreen matte. Match Deck's square cover crop.
    let side = rgba.width().min(trimmed_h);
    if side == 0 {
        return None;
    }
    Some(((rgba.width() - side) / 2, top + (trimmed_h - side) / 2, side))
}

fn average_cover_rgb(source: &image::RgbaImage) -> Option<[u8; 3]> {
    let (mut sums, mut opacity) = ([0_u64; 3], 0_u64);
    for pixel in source.pixels() {
        let alpha = u64::from(pixel[3]);
        opacity += alpha;
        for (sum, &channel) in sums.iter_mut().zip(pixel.0.iter()) {
            *sum += u64::from(channel) * alpha;
        }
    }
    let pixels = u64::from(source.width()) * u64::from(source.height());
    (opacity != 0 && opacity * 2 >= pixels)
        .then(|| sums.map(|sum| ((sum + opacity / 2) / opacity) as u8))
}

fn fit_within(width: u32, height: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    let scale = (max_w as f32 / width as f32)
        .min(max_h as f32 / height as f32)
        .min(1.0);
    (
        (width as f32 * scale).round().max(1.0) as u32,
        (height as f32 * scale).round().max(1.0) as u32,
    )
}

/// Upgrades known CDN artwork URLs to sharp HD sizes without altering signed or unknown URLs.
#[cfg(test)]
fn upgrade_artwork_url(url: &str, banner: bool) -> String {
    artwork_url_for_size(url, banner, ArtworkSize::Full)
}

fn artwork_url_for_size(url: &str, banner: bool, size: ArtworkSize) -> String {
    if url.contains('?') || url.contains('#') {
        return url.to_owned();
    }
    let Ok(parsed) = url::Url::parse(url) else {
        return url.to_owned();
    };
    let Some(host) = parsed.host_str() else {
        return url.to_owned();
    };
    let host_lc = host.to_ascii_lowercase();

    if host_lc == "lh3.googleusercontent.com" || host_lc == "yt3.googleusercontent.com" {
        let last_slash = url.rfind('/').unwrap_or(0);
        let tail = &url[last_slash..];
        let suffix = if banner {
            "=w1200-h500-p-l90-rj".to_owned()
        } else {
            let edge = match size { ArtworkSize::Row => 160, ArtworkSize::Tile(edge) => edge, ArtworkSize::Full => 544 };
            format!("=w{edge}-h{edge}-l90-rj")
        };
        if let Some(eq_rel) = tail.rfind("=w") {
            let eq_idx = last_slash + eq_rel;
            let params = &url[eq_idx + 2..];
            if let Some((w_part, rest)) = params.split_once("-h") {
                let h_digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                if !w_part.is_empty() && w_part.bytes().all(|b| b.is_ascii_digit()) && h_digits_len > 0 {
                    let mut upgraded = String::with_capacity(eq_idx + suffix.len());
                    upgraded.push_str(&url[..eq_idx]);
                    upgraded.push_str(&suffix);
                    return upgraded;
                }
            }
            return url.to_owned();
        }
        if let Some(eq_rel) = tail.rfind("=s") {
            let eq_idx = last_slash + eq_rel;
            let params = &url[eq_idx + 2..];
            let s_digits_len = params.bytes().take_while(|b| b.is_ascii_digit()).count();
            if s_digits_len > 0 {
                let mut upgraded = String::with_capacity(eq_idx + suffix.len());
                upgraded.push_str(&url[..eq_idx]);
                upgraded.push_str(&suffix);
                return upgraded;
            }
        }
        return url.to_owned();
    }

    if host_lc == "i.ytimg.com" || host_lc == "img.youtube.com" {
        for small in ["/default.jpg", "/mqdefault.jpg"] {
            if let Some(prefix) = url.strip_suffix(small) {
                return format!("{prefix}/hqdefault.jpg");
            }
        }
        return url.to_owned();
    }

    if host_lc == "avatars.yandex.net" {
        for small in ["/50x50", "/100x100", "/200x200", "/%%"] {
            if let Some(prefix) = url.strip_suffix(small) {
                return format!("{prefix}/600x600");
            }
        }
        return url.to_owned();
    }

    if host_lc == "sndcdn.com" || host_lc.ends_with(".sndcdn.com") {
        let mut out = url.to_owned();
        for small in ["-large.", "-t200x200.", "-badge.", "-small."] {
            if out.contains(small) {
                out = out.replace(small, "-t500x500.");
                break;
            }
        }
        return out;
    }

    url.to_owned()
}

fn mask_circle(img: &mut image::RgbaImage) {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return;
    }
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = cx.min(cy);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let dx = x as f32 + 0.5 - cx;
        let dy = y as f32 + 0.5 - cy;
        let dist = (dx * dx + dy * dy).sqrt();
        let coverage = (r - dist + 0.5).clamp(0.0, 1.0);
        px[3] = (f32::from(px[3]) * coverage).round() as u8;
    }
}

fn mask_rounded_rect(img: &mut image::RgbaImage, radius: f32) {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || radius <= 0.0 {
        return;
    }
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    let r = radius.min(half_w).min(half_h);
    let inner_x = half_w - r;
    let inner_y = half_h - r;
    for (x, y, px) in img.enumerate_pixels_mut() {
        let qx = (x as f32 + 0.5 - half_w).abs() - inner_x;
        let qy = (y as f32 + 0.5 - half_h).abs() - inner_y;
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        let dist = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r;
        let coverage = (0.5 - dist).clamp(0.0, 1.0);
        px[3] = (f32::from(px[3]) * coverage).round() as u8;
    }
}

pub fn decode_avatar(bytes: &[u8]) -> Option<Handle> {
    let (source, _permit) = decode_rgba(bytes)?;
    let bounds = square_bounds(&source)?;
    let mut avatar = resize_square(source, bounds, bounds.2.min(AVATAR_MAX_EDGE), image::imageops::FilterType::CatmullRom);
    // tiny-skia does not clip image widgets to border_radius, so mask alpha directly.
    mask_circle(&mut avatar);
    Some(Handle::from_rgba(avatar.width(), avatar.height(), avatar.into_raw()))
}

fn ambient_image(cover: &impl image::GenericImageView<Pixel = image::Rgba<u8>>, enabled: bool) -> Handle {
    if !enabled {
        return Handle::from_rgba(1, 1, vec![0, 0, 0, 0]);
    }
    let (w, h) = fit_within(cover.width(), cover.height(), AMBIENT_MAX_EDGE, AMBIENT_MAX_EDGE);
    let src = image::imageops::resize(cover, w, h, image::imageops::FilterType::Triangle);
    render_ambient(src, ambient_sigma(w.max(h)))
}

fn render_ambient(source: image::RgbaImage, sigma: f32) -> Handle {
    let (w, h) = source.dimensions();
    let mut ambient = if sigma > 0.0 { image::imageops::blur(&source, sigma) } else { source };
    boost_ambient_rgba(ambient.as_mut(), AMBIENT_SATURATION, AMBIENT_BRIGHTNESS);
    Handle::from_rgba(w, h, ambient.into_raw())
}

fn boost_ambient_rgba(rgba: &mut [u8], saturation: f32, brightness: f32) {
    for px in rgba.chunks_exact_mut(4) {
        let r = f32::from(px[0]);
        let g = f32::from(px[1]);
        let b = f32::from(px[2]);
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        px[0] = ((luma + (r - luma) * saturation) * brightness).clamp(0.0, 255.0).round() as u8;
        px[1] = ((luma + (g - luma) * saturation) * brightness).clamp(0.0, 255.0).round() as u8;
        px[2] = ((luma + (b - luma) * saturation) * brightness).clamp(0.0, 255.0).round() as u8;
    }
}

pub fn is_real_ambient(handle: &Handle) -> bool {
    !matches!(handle, Handle::Rgba { width: 1, height: 1, .. })
}

fn fnv1a_64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn disk_cache_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
    base.map(|p| p.join("GoyMusic-Native").join("art-cache"))
}

fn disk_entry(entry: &fs::DirEntry) -> bool {
    entry.file_name().to_str().is_some_and(|key| {
        key.len() == 16 && key.bytes().all(|c| c.is_ascii_hexdigit())
    })
}

fn clear_disk_cache_in(dir: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let metadata = match fs::symlink_metadata(dir) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err(Error::from(ErrorKind::InvalidInput));
        }
    }
    if !metadata.is_dir() {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    let mut first_error = None;
    for result in fs::read_dir(dir)? {
        let deleted = result.and_then(|entry| {
            if disk_entry(&entry) && entry.file_type()?.is_file() {
                fs::remove_file(entry.path())?;
            }
            Ok(())
        });
        if let Err(err) = deleted {
            if err.kind() != ErrorKind::NotFound {
                first_error.get_or_insert(err);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn read_disk_cache_in(dir: &Path, key: &str) -> Option<Vec<u8>> {
    let path = dir.join(key);
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 || len > MAX_FILE as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    if file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).is_ok()
        && !bytes.is_empty()
        && bytes.len() <= MAX_FILE
    {
        return Some(bytes);
    }
    None
}

fn prune_disk_cache_in(dir: &Path, max_files: usize) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(disk_entry)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((modified, entry.path()))
        })
        .collect();
    if files.len() <= max_files {
        return;
    }
    files.sort_by_key(|(modified, _)| *modified);
    let excess = files.len() - max_files;
    for (_, path) in files.into_iter().take(excess) {
        let _ = fs::remove_file(path);
    }
}

fn write_disk_cache_in(dir: &Path, key: &str, bytes: &[u8]) {
    static WRITES: AtomicUsize = AtomicUsize::new(0);
    if bytes.is_empty() || bytes.len() > MAX_FILE {
        return;
    }
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let target = dir.join(key);
    let existed = target.is_file();
    if let Ok(mut temp) = tempfile::NamedTempFile::new_in(dir) {
        if temp.write_all(bytes).is_ok() && temp.flush().is_ok() {
            let _ = temp.persist(&target);
        }
    }
    if !existed && WRITES.fetch_add(1, Ordering::Relaxed) % PRUNE_INTERVAL == 0 {
        prune_disk_cache_in(dir, MAX_DISK_FILES);
    }
}

fn decode_artwork_cached(batch: &ArtworkBatch, url: &str, decode: impl Fn(&[u8]) -> Option<Picture>) -> Option<Picture> {
    let key = fnv1a_64_hex(url.as_bytes());
    let dir = disk_cache_dir();
    if let Some(ref d) = dir {
        if let Some(picture) = read_disk_cache_in(d, &key).and_then(|bytes| decode(&bytes)) {
            return Some(picture);
        }
    }
    let bytes = catalog::artwork(url.to_owned()).ok()?;
    let picture = decode(&bytes)?;
    if bytes.len() <= MAX_FILE {
        if let Some(ref d) = dir {
            batch.persist(d, &key, &bytes);
        }
    }
    Some(picture)
}

#[cfg(test)]
fn decode_picture_bytes(
    bytes: &[u8],
    want_ambient: bool,
    is_artist: bool,
    is_banner: bool,
    want_cover: bool,
) -> Option<Picture> {
    decode_picture_at_size(bytes, want_ambient, is_artist, is_banner, ArtworkSize::from_cover(want_cover))
}

fn decode_picture_at_size(
    bytes: &[u8],
    want_ambient: bool,
    is_artist: bool,
    is_banner: bool,
    size: ArtworkSize,
) -> Option<Picture> {
    let (source, _permit) = decode_rgba(bytes)?;
    let cover_rgb = average_cover_rgb(&source);
    if is_banner {
        let (cw, ch) = fit_within(source.width(), source.height(), BANNER_MAX_WIDTH, BANNER_MAX_HEIGHT);
        let cover = if source.dimensions() == (cw, ch) { source } else {
            image::imageops::resize(&source, cw, ch, image::imageops::FilterType::CatmullRom)
        };
        let thumbnail_size = fit_within(cw, ch, THUMB_MAX_EDGE, THUMB_MAX_EDGE);
        let ambient_handle = ambient_image(&cover, want_ambient);
        let (cover, thumbnail) = cover_handles(cover, thumbnail_size, false);
        return Some(Picture {
            cover,
            thumbnail,
            ambient: ambient_handle,
            has_cover: true,
            cover_rgb,
        });
    }

    let bounds = square_bounds(&source)?;
    let (x, y, side) = bounds;
    if size == ArtworkSize::Row {
        let square = image::imageops::crop_imm(&source, x, y, side, side);
        let ambient_handle = ambient_image(&*square, want_ambient);
        let mut thumb = resize_square(source, bounds, side.min(THUMB_MAX_EDGE), image::imageops::FilterType::Triangle);
        if is_artist {
            mask_circle(&mut thumb);
        }
        let thumb_handle = Handle::from_rgba(thumb.width(), thumb.height(), thumb.into_raw());
        return Some(Picture {
            cover: thumb_handle.clone(),
            thumbnail: thumb_handle,
            ambient: ambient_handle,
            has_cover: false,
            cover_rgb,
        });
    }

    let target_edge = match size { ArtworkSize::Tile(edge) => edge, _ => COVER_MAX_EDGE };
    let edge = side.min(target_edge);
    let cover = resize_square(source, bounds, edge, image::imageops::FilterType::CatmullRom);
    let thumb_edge = edge.min(THUMB_MAX_EDGE);
    let ambient_handle = ambient_image(&cover, want_ambient);
    let (cover, thumbnail) = cover_handles(cover, (thumb_edge, thumb_edge), is_artist);
    Some(Picture {
        cover,
        thumbnail,
        ambient: ambient_handle,
        has_cover: true,
        cover_rgb,
    })
}

fn cover_handles(mut cover: image::RgbaImage, thumbnail_size: (u32, u32), circle: bool) -> (Handle, Handle) {
    let (width, height) = thumbnail_size;
    let thumbnail = if cover.dimensions() == thumbnail_size {
        None
    } else {
        let mut thumbnail = image::imageops::resize(&cover, width, height, image::imageops::FilterType::Triangle);
        if circle {
            mask_circle(&mut thumbnail);
        }
        Some(Handle::from_rgba(width, height, thumbnail.into_raw()))
    };
    if circle {
        mask_circle(&mut cover);
    }
    let cover = Handle::from_rgba(cover.width(), cover.height(), cover.into_raw());
    let thumbnail = thumbnail.unwrap_or_else(|| cover.clone());
    (cover, thumbnail)
}

pub fn load(batch: &ArtworkBatch, track: Track, want_ambient: bool, is_artist: bool, is_banner: bool, size: ArtworkSize) -> Option<Picture> {
    let decode = |bytes: &[u8]| decode_picture_at_size(bytes, want_ambient, is_artist, is_banner, size);
    if let Some(path) = track.local.as_deref() {
        if let Some(picture) = sidecar(path).and_then(|bytes| decode(&bytes)) {
            return Some(picture);
        }
    }
    let source = track.artwork?;
    let upgraded = artwork_url_for_size(&source, is_banner, size);
    decode_artwork_cached(batch, &upgraded, decode).or_else(|| {
        (upgraded != source).then(|| decode_artwork_cached(batch, &source, decode)).flatten()
    })
}

pub struct NyanAnimation {
    frames: Vec<(Handle, Duration)>,
    uniform_delay: Option<Duration>,
}

impl NyanAnimation {
    fn new(frames: Vec<(Handle, Duration)>) -> Self {
        let uniform_delay = frames.first().map(|(_, delay)| *delay)
            .filter(|delay| frames.iter().all(|(_, frame_delay)| frame_delay == delay));
        Self { frames, uniform_delay }
    }

    pub fn image(&self, frame: usize) -> Option<&Handle> {
        self.frames.get(frame).map(|(image, _)| image)
    }

    pub fn next_frame(&self, frame: usize) -> usize {
        (frame + 1) % self.frames.len().max(1)
    }

    pub fn cadence(&self, frame: usize) -> Option<(Duration, Option<usize>)> {
        if self.frames.len() < 2 {
            return None;
        }
        let (_, delay) = self.frames.get(frame)?;
        // При одинаковых задержках подписка остается общей для всех кадров.
        Some((*delay, self.uniform_delay.is_none().then_some(frame)))
    }
}

pub fn nyan_frames() -> NyanAnimation {
    let gif = image::codecs::gif::GifDecoder::new(Cursor::new(include_bytes!("../assets/nyan.gif"))).expect("bundled Deck GIF");
    let frames = gif.into_frames().take(32).map(|frame| {
        let frame = frame.expect("bundled Deck frame");
        let delay = Duration::from(frame.delay()).max(Duration::from_millis(10));
        let frame = frame.into_buffer();
        (Handle::from_rgba(frame.width(), frame.height(), frame.into_raw()), delay)
    }).collect();
    NyanAnimation::new(frames)
}

#[cfg(test)]
mod tests {
    #[test]
    fn hard_reload_only_removes_artwork_entries() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("art-cache");
        clear_disk_cache_in(&dir).unwrap();
        fs::create_dir(&dir).unwrap();
        let keep = dir.join("other.txt");
        fs::write(&keep, b"preserve").unwrap();
        let subdir = dir.join("abcdef0123456789");
        fs::create_dir(&subdir).unwrap();
        let key = fnv1a_64_hex(b"test");
        write_disk_cache_in(&dir, &key, b"discard");
        assert!(read_disk_cache_in(&dir, &key).is_some());
        clear_disk_cache_in(&dir).unwrap();
        assert!(read_disk_cache_in(&dir, &key).is_none());
        assert_eq!(fs::read(keep).unwrap(), b"preserve");
        assert!(subdir.is_dir());
    }

    #[test]
    fn reload_keeps_in_flight_budget_and_discards_late_artwork() {
        let mut cache = Cache::default();
        assert!(cache.request("example"));
        let before = cache.revision;
        let old = cache.reset();
        assert_ne!(cache.revision, before);
        assert_eq!(cache.remaining_slots(), MAX_IN_FLIGHT - 1);
        assert!(cache.request("example"));
        assert!(!cache.accept(&old));
        assert_eq!(cache.remaining_slots(), MAX_IN_FLIGHT - 1);
        let batch = cache.batch();
        assert!(cache.accept(&batch));
        cache.finish("example".to_owned(), None);
        assert_eq!(cache.remaining_slots(), MAX_IN_FLIGHT);
        let dir = tempfile::tempdir().unwrap();
        let key = fnv1a_64_hex(b"image");
        *old.0.lock().unwrap() = true;
        batch.persist(dir.path(), &key, b"fresh");
        old.persist(dir.path(), &key, b"stale");
        assert_eq!(read_disk_cache_in(dir.path(), &key).unwrap(), b"fresh");
    }

    use super::*;

    #[test]
    fn borrowed_crop_has_the_same_pixels_as_resizing_a_copied_square() {
        let source = image::RgbaImage::from_fn(160, 120, |x, y| {
            if !(12..108).contains(&y) {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([x as u8, 24 + y as u8, 180, (x + 3 * y) as u8])
            }
        });
        let bounds @ (x, y, side) = square_bounds(&source).unwrap();
        assert_eq!(bounds, (32, 12, 96));
        let copied = image::imageops::crop_imm(&source, x, y, side, side).to_image();
        for filter in [image::imageops::FilterType::Triangle, image::imageops::FilterType::CatmullRom] {
            for edge in [47, side] {
                let expected = image::imageops::resize(&copied, edge, edge, filter);
                assert_eq!(resize_square(source.clone(), bounds, edge, filter), expected);
            }
        }
        let borrowed = image::imageops::crop_imm(&source, x, y, side, side);
        let pixels = |handle| match handle {
            Handle::Rgba { pixels, .. } => pixels,
            _ => panic!("expected a raw ambient"),
        };
        assert_eq!(pixels(ambient_image(&*borrowed, true)), pixels(ambient_image(&copied, true)));
    }

    #[test]
    fn decode_budget_uses_decoded_size_even_for_small_encoded_files() {
        assert!(!large_decode(440, 440, 440 * 440 * 4));
        assert!(!large_decode(1024, 1024, FAST_DECODE_BYTES));
        assert!(large_decode(1024, 1025, 1024 * 1025 * 4));
        assert!(large_decode(1024, 1024, FAST_DECODE_BYTES + 1));
    }

    #[test]
    fn cover_color_averages_rgb_in_srgb_and_weights_nonzero_alpha() {
        let mut pixels = image::RgbaImage::new(4, 1);
        for (x, pixel) in [
            [240, 0, 0, 255],
            [0, 240, 0, 255],
            [0, 0, 240, 128],
            [255, 255, 255, 0],
        ].into_iter().enumerate() {
            pixels.put_pixel(x as u32, 0, image::Rgba(pixel));
        }
        assert_eq!(average_cover_rgb(&pixels), Some([96, 96, 48]));
        assert_eq!(average_cover_rgb(&image::RgbaImage::new(2, 2)), None);
        let mut barely_visible = image::RgbaImage::new(3, 1);
        barely_visible.put_pixel(0, 0, image::Rgba([255, 0, 0, 1]));
        assert_eq!(average_cover_rgb(&barely_visible), None);
    }

    #[test]
    fn picture_color_uses_source_pixels_outside_its_cropped_thumb() {
        let mut source = image::RgbaImage::from_pixel(6, 2, image::Rgba([240, 0, 0, 255]));
        for x in 2..4 {
            for y in 0..2 {
                source.put_pixel(x, y, image::Rgba([0, 0, 240, 255]));
            }
        }
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let picture = decode_picture_bytes(bytes.get_ref(), false, false, false, false).unwrap();
        assert_eq!(picture.cover_rgb, Some([160, 0, 80]));
    }

    #[test]
    fn equal_size_cover_and_thumbnail_share_pixels_without_changing_masks() {
        for (width, height, banner) in [(112, 112, false), (113, 113, false), (112, 80, true), (113, 80, true)] {
            let rgba = image::RgbaImage::from_pixel(width, height, image::Rgba([144, 71, 23, 255]));
            let mut png = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(rgba).write_to(&mut png, image::ImageFormat::Png).unwrap();
            let picture = decode_picture_at_size(png.get_ref(), false, true, banner, ArtworkSize::Full).unwrap();
            assert!(picture.has_cover);
            assert_eq!(picture.cover.id() == picture.thumbnail.id(), width == 112);
            let Handle::Rgba { width: cover_w, height: cover_h, pixels: cover_data, .. } = &picture.cover else {
                panic!("expected RGBA cover");
            };
            let Handle::Rgba { width: thumb_w, height: thumb_h, pixels: thumb_data, .. } = &picture.thumbnail else {
                panic!("expected RGBA thumbnail");
            };
            assert_eq!((*cover_w, *cover_h), (width, height));
            assert_eq!((*thumb_w, *thumb_h), fit_within(width, height, 112, 112));
            let expected_corner_alpha = if banner { 255 } else { 0 };
            assert_eq!(cover_data.as_ref()[3], expected_corner_alpha);
            assert_eq!(thumb_data.as_ref()[3], expected_corner_alpha);
        }
    }

    fn dummy_picture(seed: u8) -> Picture {
        Picture {
            cover: Handle::from_rgba(2, 2, vec![seed; 16]),
            thumbnail: Handle::from_rgba(1, 1, vec![seed; 4]),
            ambient: Handle::from_rgba(2, 2, vec![seed; 16]),
            has_cover: true,
            cover_rgb: Some([seed; 3]),
        }
    }

    #[test]
    fn artwork_cache_bounds_concurrent_jobs_and_remembers_misses() {
        let mut cache = Cache::default();
        assert!(cache.request("active"));
        assert!(!cache.request("active"));
        for i in 1..MAX_IN_FLIGHT {
            assert!(cache.request(&format!("slot-{i}")));
        }
        assert!(!cache.request("overflow"));
        cache.finish("active".into(), None);
        for i in 1..MAX_IN_FLIGHT {
            cache.finish(format!("slot-{i}"), None);
        }
        for i in 0..(THUMB_CACHE_SIZE + 64) {
            assert!(!cache.request("active"));
            let id = i.to_string();
            assert!(cache.request(&id));
            cache.finish(id, None);
        }
        assert_eq!(cache.items.len(), THUMB_CACHE_SIZE);
        assert_eq!(cache.len(), THUMB_CACHE_SIZE);
        assert!(!cache.request("active"));
        assert!(cache.request("slot-1")); // previously cached, now evicted
    }

    #[test]
    fn artwork_misses_retry_only_after_ttl_or_when_the_source_changes() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let old_url = "https://example.test/old";
        let new_url = "https://example.test/new";
        assert!(cache.request_art("item", Some(old_url), true, now));
        cache.finish_at("item".into(), None, now);
        assert_eq!(cache.retry_at("item", old_url), Some(now + MISS_TTL));
        assert!(!cache.request_art("item", Some(old_url), true, now + MISS_TTL - Duration::from_secs(1)));
        assert!(cache.request_art("item", Some(new_url), true, now));
        cache.finish_at("item".into(), None, now);
        assert_eq!(cache.retry_at("item", old_url), None);
        assert_eq!(cache.retry_at("item", new_url), Some(now + MISS_TTL));
        assert!(cache.request_art("item", Some(new_url), true, now + MISS_TTL));
    }

    #[test]
    fn artwork_source_change_keeps_old_cover_until_new_art_is_available() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let old_url = "https://example.test/old";
        let new_url = "https://example.test/new";
        assert!(cache.request_art("item", Some(old_url), true, now));
        assert!(!cache.request_art("item", Some(new_url), true, now));
        cache.finish_at("item".into(), Some(dummy_picture(10)), now);
        let previous = cache.get("item").unwrap().thumbnail.clone();
        let revision = cache.revision;

        assert!(cache.request_art("item", Some(new_url), true, now));
        cache.finish_at("item".into(), None, now);
        assert_eq!(cache.get("item").unwrap().thumbnail, previous);
        assert_eq!(cache.revision, revision);
        assert_eq!(cache.cover_len(), 1);
        assert!(cache.request_art("item", Some(new_url), true, now + MISS_TTL));
        cache.finish_at("item".into(), Some(dummy_picture(20)), now + MISS_TTL);
        assert_ne!(cache.get("item").unwrap().thumbnail, previous);
        assert!(!cache.request_art("item", Some(new_url), true, now + MISS_TTL));
    }

    #[test]
    fn exhausted_source_only_retries_after_cooldown_and_user_input() {
        let mut cache = Cache::default();
        let start = Instant::now();
        let url = "https://example.test/cover";
        assert!(cache.request_art("active", Some(url), true, start));
        cache.finish_at("active".into(), None, start);
        assert!(cache.request_art("active", Some(url), true, start + MISS_TTL));
        cache.finish_at("active".into(), None, start + MISS_TTL);
        assert_eq!(cache.retry_at("active", url), None);
        assert!(!cache.can_prepare_cover("active", Some(url), start + MISS_TTL));
        let cooled = start + MISS_TTL + EXHAUSTED_COOLDOWN;
        assert!(!cache.allow_cooled_retries(cooled - Duration::from_secs(1)));
        assert!(!cache.request_art("active", Some(url), true, cooled));
        assert!(cache.allow_cooled_retries(cooled));
        assert!(cache.can_prepare_cover("active", Some(url), cooled));
        assert!(cache.request_art("active", Some(url), true, cooled));
        cache.finish_at("active".into(), None, cooled);
        assert_eq!(cache.retry_at("active", url), None);
        assert!(!cache.request_art("active", Some(url), true, cooled + EXHAUSTED_COOLDOWN));
        assert!(cache.request_art("active", Some("https://example.test/replacement"), true, cooled));
    }

    #[test]
    fn active_cover_wait_distinguishes_in_flight_from_backoff_and_invalid_source() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let url = "https://example.test/cover";
        assert!(!cache.can_prepare_cover("active", Some(""), now));
        assert!(cache.can_prepare_cover("active", Some(url), now));
        assert!(cache.request_art("active", Some(url), false, now));
        assert!(cache.can_prepare_cover("active", Some(url), now));
        cache.finish_at("active".into(), None, now);
        assert!(!cache.can_prepare_cover("active", Some(url), now));
        assert!(cache.can_prepare_cover("active", Some(url), now + MISS_TTL));
    }

    #[test]
    fn placeholder_ambient_does_not_evict_real_ambients() {
        let mut cache = Cache::default();
        cache.finish("real".into(), Some(dummy_picture(10)));
        assert_eq!(cache.ambient_len(), 1);
        for i in 0..10 {
            let thumb_only = Picture {
                cover: Handle::from_rgba(2, 2, vec![i as u8; 16]),
                thumbnail: Handle::from_rgba(1, 1, vec![i as u8; 4]),
                ambient: Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
                has_cover: false,
                cover_rgb: None,
            };
            cache.finish(format!("card-{i}"), Some(thumb_only));
        }
        assert_eq!(cache.ambient_len(), 1);
        assert!(cache.get_ambient("real").is_some());
        assert!(cache.get_ambient("card-9").is_none());
    }

    #[test]
    fn disk_cache_roundtrips_and_prunes_excess_files() {
        let dir = tempfile::tempdir().unwrap();
        let key = fnv1a_64_hex(b"https://example.com/cover.jpg");
        assert_eq!(key.len(), 16);
        assert!(read_disk_cache_in(dir.path(), &key).is_none());
        write_disk_cache_in(dir.path(), &key, b"img-bytes");
        assert_eq!(read_disk_cache_in(dir.path(), &key).as_deref(), Some(&b"img-bytes"[..]));

        for i in 0..6 {
            write_disk_cache_in(dir.path(), &format!("{i:016x}"), b"x");
        }
        prune_disk_cache_in(dir.path(), 3);
        let remaining = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(remaining, 3);
    }

    #[test]
    fn cover_cache_evicts_heavy_covers_and_reuses_thumbnail() {
        let mut cache = Cache::default();
        for i in 0..(COVER_CACHE_SIZE + 10) {
            let id = format!("c{i}");
            assert!(cache.request_with_cover(&id, true));
            cache.finish(id, Some(dummy_picture(i as u8)));
        }
        assert_eq!(cache.len(), COVER_CACHE_SIZE + 10);
        assert_eq!(cache.cover_len(), COVER_CACHE_SIZE);
        // Evicted entries drop the 2x2 cover and reuse the warm 1x1 thumbnail handle.
        assert!(cache.get_thumbnail("c0").is_some());
        assert!(matches!(cache.get("c0").unwrap().cover, Handle::Rgba { width: 1, height: 1, .. }));
        // Most recent entries keep their full 2x2 cover handle.
        let latest = format!("c{}", COVER_CACHE_SIZE + 9);
        assert!(matches!(cache.get(&latest).unwrap().cover, Handle::Rgba { width: 2, height: 2, .. }));
    }

    #[test]
    fn card_dimensions_follow_physical_pixels_and_grow_without_shrinking_cached_art() {
        let standard = ArtworkSize::tile(149.0, 1.0);
        let high_dpi = ArtworkSize::tile(149.0, 1.5);
        assert_eq!(standard, ArtworkSize::Tile(160));
        assert_eq!(high_dpi, ArtworkSize::Tile(224));
        let mut cache = Cache::default();
        let url = Some("https://lh3.googleusercontent.com/fixture=w120-h120-l90-rj");
        assert!(cache.request_variant("card", url, standard, false, false));
        cache.finish("card".into(), Some(dummy_picture(1)));
        assert!(cache.request_variant("card", url, high_dpi, false, false));
        assert!(cache.get("card").is_some());
        cache.finish("card".into(), Some(dummy_picture(2)));
        assert!(!cache.request_variant("card", url, standard, false, false));
        assert!(cache.request_variant("card", url, ArtworkSize::Full, false, false));
    }

    #[test]
    fn card_download_and_decoded_texture_target_the_same_physical_resolution() {
        let tile = ArtworkSize::tile(149.0, 1.5);
        assert_eq!(
            artwork_url_for_size("https://lh3.googleusercontent.com/fixture=w120-h120-l90-rj", false, tile),
            "https://lh3.googleusercontent.com/fixture=w224-h224-l90-rj",
        );
        let source = image::RgbaImage::from_pixel(320, 320, image::Rgba([181, 32, 99, 255]));
        let mut bytes = Cursor::new(Vec::new());
        source.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let picture = decode_picture_at_size(bytes.get_ref(), false, false, false, tile).unwrap();
        assert!(matches!(picture.cover, Handle::Rgba { width: 224, height: 224, .. }));
        assert!(matches!(picture.thumbnail, Handle::Rgba { width: 112, height: 112, .. }));
    }

    #[test]
    fn local_album_reuses_only_identical_decoded_pixels() {
        let mut cache = Cache::default();
        for name in ["first", "second"] {
            let mut row = dummy_picture(3);
            row.cover = row.thumbnail.clone();
            row.has_cover = false;
            cache.finish(name.into(), Some(row));
        }
        let first = cache.get_thumbnail("first").unwrap().id();
        assert_eq!(cache.get_thumbnail("second").unwrap().id(), first);
        assert_eq!(cache.get("second").unwrap().cover.id(), first);
        cache.finish("same".into(), Some(dummy_picture(3)));
        let mut full = dummy_picture(3);
        full.cover = Handle::from_rgba(2, 2, vec![7; 16]);
        full.cover_rgb = Some([7; 3]);
        cache.finish("different".into(), Some(full));
        assert_eq!(cache.get_thumbnail("different").unwrap().id(), first);
        assert_ne!(cache.get("different").unwrap().cover.id(), cache.get("same").unwrap().cover.id());
        let mut mask = dummy_picture(3);
        mask.thumbnail = Handle::from_rgba(1, 1, vec![3, 3, 3, 0]);
        cache.finish("mask".into(), Some(mask));
        assert_ne!(cache.get_thumbnail("mask").unwrap().id(), first);
        assert_eq!(cache.get("mask").unwrap().cover.id(), cache.get("same").unwrap().cover.id());
        assert!(!same_rgba(&Handle::from_rgba(1, 4, vec![3; 16]), &cache.get("same").unwrap().cover));
        cache.reset();
        assert_eq!(cache.diagnostics()["rgba_bytes"], 0);
    }

    #[test]
    fn row_and_cover_share_the_same_rgba_allocation() {
        let mut cache = Cache::default();
        let mut full = dummy_picture(3);
        full.ambient = cache.empty_ambient.clone();
        cache.finish("album".into(), Some(full));
        let cover = cache.get("album").unwrap().cover.id();
        let before = cache.diagnostics()["rgba_bytes"].clone();

        let mut row = dummy_picture(3);
        row.thumbnail = row.cover.clone();
        row.has_cover = false;
        row.ambient = cache.empty_ambient.clone();
        cache.finish("track".into(), Some(row));

        assert_eq!(cache.get_thumbnail("track").unwrap().id(), cover);
        assert_eq!(cache.diagnostics()["rgba_bytes"], before);
    }

    #[test]
    fn card_aliases_share_decoding_only_for_the_same_resolution_and_shape() {
        let mut cache = Cache::default();
        let first = Some("https://lh3.googleusercontent.com/fixture=w120-h120-l90-rj");
        let alias = Some("https://lh3.googleusercontent.com/fixture=w240-h240-l90-rj");
        let tile = ArtworkSize::Tile(224);
        assert!(cache.request_variant("first", first, tile, false, false));
        assert!(!cache.request_variant("alias", alias, tile, false, false));
        cache.finish("first".into(), Some(dummy_picture(1)));
        assert!(!cache.request_variant("alias", alias, tile, false, false));
        let first_handle = &cache.get("first").unwrap().cover;
        let alias_handle = &cache.get("alias").unwrap().cover;
        assert_eq!(first_handle.id(), alias_handle.id());
        let source = |id: &str| &cache.items.iter().find(|entry| entry.id == id).unwrap().source;
        assert!(matches!((source("first"), source("alias")),
            (ArtworkSource::Rewritten(first), ArtworkSource::Rewritten(alias)) if Arc::ptr_eq(first, alias)));
        assert!(cache.request_variant("circle", alias, tile, true, false));
        assert!(cache.request_variant("larger", alias, ArtworkSize::Tile(320), false, false));
    }

    #[test]
    fn tile_tiers_reuse_native_pixels_without_upscaling_or_changing_the_requested_size() {
        let mut cache = Cache::default();
        let url = Some("https://example.test/tile.jpg");
        assert!(cache.request_variant("original", url, ArtworkSize::Tile(224), false, false));
        let mut picture = dummy_picture(3);
        picture.cover = Handle::from_rgba(180, 180, vec![7; 180 * 180 * 4]);
        cache.finish("original".into(), Some(picture));
        assert!(matches!(&cache.items.front().unwrap().source, ArtworkSource::Original));
        let handle = cache.get("original").unwrap().cover.id();

        assert!(!cache.request_variant("larger", url, ArtworkSize::Tile(320), false, false));
        assert_eq!(cache.get("larger").unwrap().cover.id(), handle);
        assert!(cache.request_variant("smaller", url, ArtworkSize::Tile(160), false, false));
        assert!(cache.request_variant("circle", url, ArtworkSize::Tile(320), true, false));

        let limited = Some("https://example.test/higher-resolution-tile.jpg");
        assert!(cache.request_variant("limited", limited, ArtworkSize::Tile(160), false, false));
        let mut picture = dummy_picture(5);
        picture.cover = Handle::from_rgba(160, 160, vec![5; 160 * 160 * 4]);
        cache.finish("limited".into(), Some(picture));
        assert!(cache.request_variant("limited-larger", limited, ArtworkSize::Tile(224), false, false));
    }

    #[test]
    fn trimming_inactive_tiles_keeps_the_player_and_row_art() {
        let mut cache = Cache::default();
        assert!(cache.request_with_cover("player", true));
        cache.finish("player".into(), Some(dummy_picture(123)));
        for i in 0..30 {
            let id = i.to_string();
            assert!(cache.request_variant(&id, None, ArtworkSize::Tile(256), false, false));
            cache.finish(id, Some(dummy_picture(i)));
        }
        assert!(!cache.request_variant("1", None, ArtworkSize::Tile(256), false, false));
        cache.trim_inactive_tiles();
        assert_eq!(cache.tiles.len(), 12);
        assert!(cache.get("player").unwrap().has_cover);
        assert!(cache.get("1").unwrap().has_cover);
        assert!(cache.get("29").unwrap().has_cover);
        assert!(!cache.get("0").unwrap().has_cover);
        assert!(cache.get_thumbnail("0").is_some());
        assert!(cache.request_variant("0", None, ArtworkSize::Tile(256), false, false));
    }

    #[test]
    fn tile_budget_keeps_the_latest_working_set_without_evicting_full_covers() {
        let mut cache = Cache::default();
        assert!(cache.request_with_cover("album", true));
        cache.finish("album".into(), Some(dummy_picture(1)));
        let album = cache.get("album").unwrap().cover.id();
        let tile = ArtworkSize::Tile(224);
        let warm = TILE_CACHE_BYTES / tile.tile_bytes();
        let total = warm + 24;
        for index in 0..total {
            let id = index.to_string();
            let url = format!("https://example.test/cards/{index}");
            assert!(cache.request_variant(&id, Some(&url), tile, false, false));
            cache.finish(id, Some(dummy_picture(index as u8 + 2)));
        }
        assert_eq!(cache.get("album").unwrap().cover.id(), album);
        assert!(cache.get("album").unwrap().has_cover);
        assert!(!cache.get("0").unwrap().has_cover);
        for index in (total - warm)..total {
            let id = index.to_string();
            let url = format!("https://example.test/cards/{index}");
            assert!(!cache.request_variant(&id, Some(&url), tile, false, false));
        }
    }

    #[test]
    fn shared_tile_charges_once_until_its_last_cache_entry_is_downgraded() {
        let mut cache = Cache::default();
        let tile = ArtworkSize::Tile(COVER_MAX_EDGE);
        let slots = TILE_CACHE_BYTES / tile.tile_bytes();
        let put = |cache: &mut Cache, id: String, pixel: u8| {
            assert!(cache.request_variant(&id, None, tile, false, false));
            cache.finish(id, Some(dummy_picture(pixel)));
        };

        put(&mut cache, "first".into(), 1);
        put(&mut cache, "alias".into(), 1);
        for index in 1..slots {
            put(&mut cache, index.to_string(), (index + 1) as u8);
        }
        let first = cache.get("first").unwrap();
        assert!(first.has_cover);
        assert_eq!(first.cover.id(), cache.get("alias").unwrap().cover.id());

        put(&mut cache, "extra".into(), (slots + 1) as u8);
        assert!(!cache.get("first").unwrap().has_cover);
        assert!(!cache.get("alias").unwrap().has_cover);
        assert_eq!(cache.tiles.len(), slots);
        assert!(cache.get("1").unwrap().has_cover);
    }

    #[test]
    fn ambient_cache_evicts_heavy_textures_separately_from_thumbnails() {
        let mut cache = Cache::default();
        for i in 0..16 {
            let id = format!("t{i}");
            assert!(cache.request(&id));
            cache.finish(id, Some(dummy_picture(i as u8)));
        }
        assert_eq!(cache.len(), 16);
        assert_eq!(cache.ambient_len(), AMBIENT_CACHE_SIZE);
        // Old thumbnail stays warm while its heavy ambient texture is replaced with 1x1 placeholder.
        assert!(cache.get_thumbnail("t0").is_some());
        assert!(cache.get_ambient("t0").is_none());
        assert!(matches!(cache.get("t0").unwrap().ambient, Handle::Rgba { width: 1, height: 1, .. }));
        // Most recent entries retain real ambient handles.
        assert!(cache.get_ambient("t15").is_some());
        assert!(matches!(cache.get("t15").unwrap().ambient, Handle::Rgba { width: 2, height: 2, .. }));
        // Touching keeps t14 ahead of t15 when t16 arrives (AMBIENT_CACHE_SIZE == 2).
        cache.touch_ambient("t14");
        cache.finish("t16".into(), Some(dummy_picture(16)));
        assert_eq!(cache.ambient_len(), AMBIENT_CACHE_SIZE);
        assert!(cache.get_ambient("t14").is_some());
        assert!(cache.get_ambient("t15").is_none());
    }

    #[test]
    fn decode_avatar_crops_square_without_upscaling() {
        let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([20, 40, 60, 255]));
        let mut buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        let handle = decode_avatar(buf.get_ref()).expect("valid avatar PNG");
        match handle {
            Handle::Rgba { width, height, pixels, .. } => {
                assert_eq!((width, height), (20, 20));
                assert_eq!(pixels[3], 0);
                let center = ((height / 2) * width + (width / 2)) as usize * 4;
                assert_eq!(pixels[center + 3], 255);
            }
            other => panic!("expected RGBA handle, got {other:?}"),
        }
        assert!(decode_avatar(b"not an image").is_none());
    }

    #[test]
    fn mask_circle_and_rounded_rect_transparent_corners_opaque_center() {
        let mut circle = image::RgbaImage::from_pixel(32, 32, image::Rgba([255, 255, 255, 255]));
        mask_circle(&mut circle);
        assert_eq!(circle.get_pixel(0, 0)[3], 0);
        assert_eq!(circle.get_pixel(31, 31)[3], 0);
        assert_eq!(circle.get_pixel(16, 16)[3], 255);

        let mut cover = image::RgbaImage::from_pixel(256, 256, image::Rgba([255, 255, 255, 255]));
        mask_rounded_rect(&mut cover, 13.0);
        assert_eq!(cover.get_pixel(0, 0)[3], 0);
        assert_eq!(cover.get_pixel(255, 0)[3], 0);
        assert_eq!(cover.get_pixel(0, 255)[3], 0);
        assert_eq!(cover.get_pixel(255, 255)[3], 0);
        assert_eq!(cover.get_pixel(128, 128)[3], 255);
        assert_eq!(cover.get_pixel(128, 0)[3], 255);
    }

    #[test]
    fn pinned_ambient_survives_twenty_thumbnail_inserts() {
        let mut cache = Cache::default();
        let active = dummy_picture(77);
        cache.pin_ambient("playing".into(), active.ambient.clone());
        cache.finish("playing".into(), Some(active));
        for i in 0..20 {
            let id = format!("thumb-{i}");
            assert!(cache.request(&id));
            cache.finish(id, Some(dummy_picture(i as u8)));
        }
        assert_eq!(cache.ambient_len(), AMBIENT_CACHE_SIZE);
        assert!(matches!(cache.get_ambient("playing"), Some(Handle::Rgba { width: 2, height: 2, .. })));
    }

    #[test]
    fn ambient_blur_keeps_css_radius_across_logical_viewports() {
        let cover = Handle::from_rgba(96, 96, vec![255; 96 * 96 * 4]);
        for (width, height) in [(1920.0, 1046.0), (683.0, 467.0), (467.0, 683.0)] {
            let blur = AmbientBlur::for_viewport(&cover, width, height).unwrap();
            let rendered_radius = (blur.sigma_steps as f32 / 4.0)
                * (width.max(height) * 1.3 / 96.0);
            assert!((rendered_radius - 80.0).abs() <= 3.25);
        }
        let wide = Handle::from_rgba(96, 48, vec![255; 96 * 48 * 4]);
        let blur = AmbientBlur::for_viewport(&wide, 800.0, 700.0).unwrap();
        assert_eq!((blur.width, blur.height, blur.sigma_steps), (96, 48, 17));
    }

    #[test]
    fn ambient_blur_reuses_small_size_changes_and_bounds_the_texture() {
        let cover = Handle::from_rgba(120, 120, vec![255; 120 * 120 * 4]);
        let blur = AmbientBlur::for_viewport(&cover, 1920.0, 1046.0).unwrap();
        assert_eq!(Some(blur), AmbientBlur::for_viewport(&cover, 1919.0, 1045.0));
        assert!(AmbientBlur::for_viewport(&cover, 0.0, 1046.0).is_none());
        assert!(AmbientBlur::for_viewport(&cover, f32::NAN, 1046.0).is_none());
        let Some(Handle::Rgba { width, height, pixels, .. }) = blur.render(cover) else {
            panic!("expected ambient RGBA");
        };
        assert_eq!((width, height), (96, 96));
        assert_eq!(pixels.len(), 96 * 96 * 4);
        assert!(pixels.chunks_exact(4).all(|p| (127..=128).contains(&p[0]) && p[3] >= 254));
    }

    #[test]
    fn boost_ambient_rgba_saturates_and_scales_brightness_preserving_alpha() {
        let mut px = [200u8, 100, 100, 255];
        boost_ambient_rgba(&mut px, AMBIENT_SATURATION, AMBIENT_BRIGHTNESS);
        assert_eq!(px[3], 255);
        assert!(px[0] > px[1]);
        assert_eq!(px[1], px[2]);
        assert!(px[0] < 200);
    }

    #[test]
    fn upgrade_artwork_url_upgrades_google_and_preserves_others() {
        assert_eq!(
            upgrade_artwork_url("https://lh3.googleusercontent.com/abc=w120-h120-l90-rj", false),
            "https://lh3.googleusercontent.com/abc=w544-h544-l90-rj"
        );
        assert_eq!(
            upgrade_artwork_url("https://yt3.googleusercontent.com/xyz=w60-h60-p-l90-rj", true),
            "https://yt3.googleusercontent.com/xyz=w1200-h500-p-l90-rj"
        );
        let non_google = "https://example.com/abc=w120-h120-l90-rj";
        assert_eq!(upgrade_artwork_url(non_google, false), non_google);
        let signed = "https://lh3.googleusercontent.com/abc=w120-h120-l90-rj?sig=secret";
        assert_eq!(upgrade_artwork_url(signed, false), signed);
        let no_wh = "https://lh3.googleusercontent.com/abc=s120";
        assert_eq!(
            upgrade_artwork_url(no_wh, false),
            "https://lh3.googleusercontent.com/abc=w544-h544-l90-rj"
        );
        assert_eq!(
            upgrade_artwork_url(no_wh, true),
            "https://lh3.googleusercontent.com/abc=w1200-h500-p-l90-rj"
        );
        assert_eq!(
            upgrade_artwork_url("https://i.ytimg.com/vi/abc/mqdefault.jpg", false),
            "https://i.ytimg.com/vi/abc/hqdefault.jpg"
        );
        assert_eq!(
            upgrade_artwork_url("https://img.youtube.com/vi/abc/default.jpg", false),
            "https://img.youtube.com/vi/abc/hqdefault.jpg"
        );
        assert_eq!(
            upgrade_artwork_url("https://avatars.yandex.net/get-music-content/1/2/200x200", false),
            "https://avatars.yandex.net/get-music-content/1/2/600x600"
        );
        assert_eq!(
            upgrade_artwork_url("https://avatars.yandex.net/get-music-content/1/2/%%", false),
            "https://avatars.yandex.net/get-music-content/1/2/600x600"
        );
        assert_eq!(
            upgrade_artwork_url("https://i1.sndcdn.com/artworks-123-large.jpg", false),
            "https://i1.sndcdn.com/artworks-123-t500x500.jpg"
        );
        assert_eq!(
            upgrade_artwork_url("https://i1.sndcdn.com/artworks-123-t200x200.png", false),
            "https://i1.sndcdn.com/artworks-123-t500x500.png"
        );
        let bad_wh = "https://lh3.googleusercontent.com/abc=w-h120";
        assert_eq!(upgrade_artwork_url(bad_wh, false), bad_wh);
    }

    #[test]
    fn decode_banner_preserves_widescreen_aspect_without_baked_corners() {
        let img = image::RgbaImage::from_pixel(600, 200, image::Rgba([40, 80, 120, 255]));
        let mut buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        let pic = decode_picture_bytes(buf.get_ref(), false, false, true, true).expect("banner decode");
        assert!(pic.has_cover);
        match pic.cover {
            Handle::Rgba { width, height, pixels, .. } => {
                assert_eq!((width, height), (600, 200));
                assert_eq!(pixels[3], 255);
                let center = ((height / 2) * width + (width / 2)) as usize * 4;
                assert_eq!(pixels[center + 3], 255);
            }
            other => panic!("expected RGBA cover, got {other:?}"),
        }
        assert!(matches!(pic.ambient, Handle::Rgba { width: 1, height: 1, .. }));
    }

    #[test]
    fn decode_artist_applies_circle_mask_to_cover_and_thumbnail() {
        let img = image::RgbaImage::from_pixel(120, 80, image::Rgba([90, 120, 150, 255]));
        let mut buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        let pic = decode_picture_bytes(buf.get_ref(), false, true, false, true).expect("artist decode");
        for handle in [pic.cover, pic.thumbnail] {
            match handle {
                Handle::Rgba { width, height, pixels, .. } => {
                    assert_eq!((width, height), (80, 80));
                    assert_eq!(pixels[3], 0);
                    // Point (8, 8) is well outside a circle of radius 40 centered at (40, 40).
                    let outside = (8 * width + 8) as usize * 4;
                    assert_eq!(pixels[outside + 3], 0);
                    let center = ((height / 2) * width + (width / 2)) as usize * 4;
                    assert_eq!(pixels[center + 3], 255);
                }
                other => panic!("expected RGBA handle, got {other:?}"),
            }
        }
    }

    #[test]
    fn thumbnail_only_skips_cover_ring_and_promotes_on_cover_request() {
        let mut cache = Cache::default();
        assert!(cache.request_with_cover("thumb1", false));
        let thumb_only = Picture {
            cover: Handle::from_rgba(1, 1, vec![9; 4]),
            thumbnail: Handle::from_rgba(1, 1, vec![9; 4]),
            ambient: Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
            has_cover: false,
            cover_rgb: None,
        };
        cache.finish("thumb1".into(), Some(thumb_only));
        assert_eq!(cache.cover_len(), 0);
        // Thumbnail-only request does not re-fetch.
        assert!(!cache.request_with_cover("thumb1", false));
        // HD cover request promotes and re-queues the item.
        assert!(cache.request_with_cover("thumb1", true));
        cache.finish("thumb1".into(), Some(dummy_picture(9)));
        assert_eq!(cache.cover_len(), 1);
        assert!(!cache.request_with_cover("thumb1", true));
    }

    #[test]
    fn bundled_nyan_is_animated_not_a_static_thumbnail() {
        let frames = nyan_frames();
        assert_eq!(frames.frames.len(), 6);
        assert!(frames.frames.iter().all(|(image, _)| matches!(image, Handle::Rgba { width: 34, height: 21, .. })));
        for frame in 0..6 {
            assert_eq!(frames.cadence(frame), Some((Duration::from_millis(70), None)));
        }
        assert_eq!(frames.next_frame(5), 0);
    }

    #[test]
    fn nyan_restarts_its_timer_for_each_frame_when_gif_delays_differ() {
        let image = Handle::from_rgba(1, 1, vec![0; 4]);
        let short = Duration::from_millis(40);
        let long = Duration::from_millis(120);
        let frames = NyanAnimation::new(vec![(image.clone(), short), (image, long)]);
        assert_eq!(frames.cadence(0), Some((short, Some(0))));
        assert_eq!(frames.cadence(frames.next_frame(0)), Some((long, Some(1))));
        assert_eq!(frames.cadence(frames.next_frame(1)), Some((short, Some(0))));
        assert_eq!(NyanAnimation::new(Vec::new()).cadence(0), None);
    }

    #[test]
    fn decode_square_trims_black_letterbox_bars() {
        // 480x360 image simulating YouTube hqdefault.jpg with 45px black bars top and bottom.
        let mut img = image::RgbaImage::from_pixel(480, 360, image::Rgba([0, 0, 0, 255]));
        for y in 45..315 {
            for x in 0..480 {
                img.put_pixel(x, y, image::Rgba([180, 90, 210, 255]));
            }
        }
        let mut buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        let cropped = decode_square(buf.get_ref()).expect("square decode").to_rgba8();
        assert_eq!(cropped.dimensions(), (270, 270));
        // Top and bottom rows of the square crop must be artwork, not black letterbox bars.
        assert_eq!(cropped.get_pixel(135, 0), &image::Rgba([180, 90, 210, 255]));
        assert_eq!(cropped.get_pixel(135, 269), &image::Rgba([180, 90, 210, 255]));
    }

    #[test]
    fn letterbox_bounds_caps_trim_at_18_percent_and_preserves_nonzero_height() {
        let black = image::RgbaImage::from_pixel(100, 100, image::Rgba([2, 2, 2, 255]));
        assert_eq!(letterbox_bounds(&black), (18, 82));

        let bright = image::RgbaImage::from_pixel(100, 100, image::Rgba([200, 200, 200, 255]));
        assert_eq!(letterbox_bounds(&bright), (0, 100));
    }
}
