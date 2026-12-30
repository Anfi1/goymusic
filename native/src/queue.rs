use std::{
    collections::HashMap,
    io,
    sync::{Arc, atomic::{AtomicU64, Ordering}},
};

use serde::{Deserialize, Deserializer, Serialize};

#[cfg(test)]
use serde::de::DeserializeOwned;
#[cfg(test)]
use std::{collections::HashSet, fs, io::{BufReader, Read}, path::Path};

use crate::catalog::SoundCloudEntityKind;

mod sql;
pub(crate) use sql::{import_electron_queue, migrate_sql};

const MAX_STATE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SOURCE_ID_BYTES: usize = 2048;

fn safe_source_id(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_SOURCE_ID_BYTES || raw.contains(['?', '#', '\\', '%'])
        || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return None;
    }
    if raw.split('/').any(|part| matches!(part, "." | "..")) { return None; }
    let name = raw.to_ascii_uppercase();
    if matches!(name.as_str(), "AUX" | "CON" | "NUL" | "PRN")
        || ["COM", "LPT"].into_iter().any(|prefix| {
            name.strip_prefix(prefix).is_some_and(|suffix| matches!(suffix.as_bytes(), [b'1'..=b'9']))
        }) {
        return None;
    }
    [SoundCloudEntityKind::Playlist, SoundCloudEntityKind::Artist].into_iter()
        .find_map(|kind| crate::queue_entity_id(raw, kind))
}

fn deserialize_source_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?.as_str().and_then(safe_source_id))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct QueueEntryId(u64);

impl QueueEntryId {
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

struct Entry<T> {
    id: QueueEntryId,
    track: Arc<T>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueueDto<P> {
    entries: Vec<EntryDto<P>>,
    current: Option<QueueEntryId>,
    original_order: Option<Vec<QueueEntryId>>,
    next_id: u64,
    repeat: Repeat,
    autoplay: bool,
    #[serde(default, deserialize_with = "deserialize_source_id", skip_serializing_if = "Option::is_none")]
    source_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EntryDto<P> {
    id: QueueEntryId,
    track: P,
}

static NEXT_QUEUE_INSTANCE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn youtube_recommendation_context(id: Option<&str>) -> Option<&str> {
    let id = id?;
    if id == "MLCT" { return Some(id); }
    let id = id.strip_prefix("VL").unwrap_or(id);
    if id.len() > 2048 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) {
        return None;
    }
    ["OLAK", "PL", "RD"].into_iter().any(|prefix| id.starts_with(prefix)).then_some(id)
}

pub(crate) fn should_replenish_suggestions(
    queue_len: usize,
    current: Option<usize>,
    suggestions: usize,
    context: Option<&str>,
    looking_ahead: bool,
) -> bool {
    let Some(current) = current.filter(|index| *index < queue_len) else { return false; };
    if suggestions >= 5 { return false; }
    let remaining = queue_len - current;
    if looking_ahead {
        remaining <= 5
    } else {
        remaining <= 20 || context.is_some_and(|id| id == "MLCT" || id.starts_with("RD"))
    }
}

#[test]
fn suggestion_refill_distinguishes_playback_start_from_next_track_lookup() {
    let replenish = |remaining: usize, suggestions, context, next|
        should_replenish_suggestions(60, Some(60 - remaining), suggestions, context, next);
    assert!(!replenish(21, 0, None, false));
    assert!(replenish(20, 4, None, false));
    assert!(!replenish(20, 5, None, false));
    assert!(replenish(5, 4, None, true));
    assert!(!replenish(6, 4, None, true));
    assert!(replenish(21, 4, Some("RDAMVMseed"), false));
    assert!(replenish(21, 4, Some("MLCT"), false));
    assert!(!replenish(21, 4, Some("PLalbum"), false));
    assert!(!should_replenish_suggestions(0, None, 0, None, false));
    assert_eq!(youtube_recommendation_context(Some("VLPLmix")), Some("PLmix"));
    assert_eq!(youtube_recommendation_context(Some("LM")), None);
    assert_eq!(youtube_recommendation_context(Some("MPREb123")), None);
    assert_eq!(youtube_recommendation_context(Some("PLbroken?query")), None);
}

fn next_queue_instance() -> u64 {
    NEXT_QUEUE_INSTANCE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("queue instance identity space exhausted")
}

pub struct PlaybackQueue<T> {
    instance: u64,
    order_revision: u64,
    entries: Vec<Entry<T>>,
    indices: HashMap<QueueEntryId, usize>,
    current: Option<QueueEntryId>,
    original_order: Option<Vec<QueueEntryId>>,
    next_id: u64,
    repeat: Repeat,
    autoplay: bool,
    source_id: Option<String>,
}

// Экспортируем каждую строку сразу в буфер файла. В длинной очереди
// полная вторая копия названий, ссылок и путей при смене песни не нужна.
#[cfg(test)]
struct QueueExport<T, F> {
    snapshot: QueueDto<T>,
    project: std::cell::RefCell<F>,
}

#[cfg(test)]
impl<T, F, P> Serialize for QueueExport<T, F>
where F: FnMut(&T) -> Option<P>, P: Serialize {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        struct Rows<I>(std::cell::RefCell<I>);
        impl<I: Iterator> Serialize for Rows<I> where I::Item: Serialize {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_seq(&mut *self.0.borrow_mut())
            }
        }

        let snapshot = &self.snapshot;
        let mut map = serializer.serialize_map(None)?;
        let mut retained = HashSet::with_capacity(snapshot.entries.len());
        let mut project = self.project.borrow_mut();
        let rows = snapshot.entries.iter().filter_map(|entry| {
            let track = project(&entry.track)?;
            retained.insert(entry.id);
            Some(EntryDto { id: entry.id, track })
        });
        map.serialize_entry("entries", &Rows(std::cell::RefCell::new(rows)))?;
        map.serialize_entry("current", &snapshot.current.filter(|id| retained.contains(id)))?;
        let order = snapshot.original_order.as_ref().map(|order|
            Rows(std::cell::RefCell::new(order.iter().filter(|id| retained.contains(*id)))));
        map.serialize_entry("original_order", &order)?;
        map.serialize_entry("next_id", &snapshot.next_id)?;
        map.serialize_entry("repeat", &snapshot.repeat)?;
        map.serialize_entry("autoplay", &snapshot.autoplay)?;
        if !retained.is_empty() {
            if let Some(source) = snapshot.source_id.as_deref().and_then(safe_source_id) {
                map.serialize_entry("source_id", &source)?;
            }
        }
        map.end()
    }
}

#[cfg(test)]
impl<T> QueueDto<T> {
    pub(crate) fn save_filtered<P: Serialize>(self, path: &Path, project: impl FnMut(&T) -> Option<P>) -> io::Result<()> {
        let dto = QueueExport { snapshot: self, project: std::cell::RefCell::new(project) };
        let dir = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        crate::profile_writer::write_json_bounded(&mut temp, &dto, MAX_STATE_BYTES, "queue state exceeds the size limit")?;
        temp.persist(path)?;
        Ok(())
    }
}

impl<T> PlaybackQueue<T> {
    pub fn new() -> Self {
        Self {
            instance: next_queue_instance(),
            order_revision: 0,
            entries: Vec::new(),
            indices: HashMap::new(),
            current: None,
            original_order: None,
            next_id: 1,
            repeat: Repeat::Off,
            autoplay: true,
            source_id: None,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn structure_key(&self) -> (u64, u64) {
        (self.instance, self.order_revision)
    }

    fn mark_structure_changed(&mut self) {
        self.order_revision = self.order_revision.checked_add(1).expect("queue order revision exhausted");
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn clear_for_replacement(&mut self, upcoming: usize) {
        // Учитываем округление емкости HashMap, но освобождаем буферы при резком сокращении очереди.
        let reusable = upcoming..=upcoming.saturating_mul(3);
        if reusable.contains(&self.entries.capacity()) {
            self.entries.clear();
        } else {
            self.entries = Vec::new();
            self.entries.reserve_exact(upcoming);
        }
        if reusable.contains(&self.indices.capacity()) {
            self.indices.clear();
        } else {
            self.indices = HashMap::new();
            self.indices.reserve(upcoming);
        }
        self.current = None;
        self.original_order = None;
        self.source_id = None;
        self.mark_structure_changed();
    }

    pub fn source_id(&self) -> Option<&str> {
        self.source_id.as_deref()
    }

    pub fn set_source_id(&mut self, source_id: Option<String>) {
        self.source_id = if self.is_empty() { None } else { source_id };
    }

    pub fn iter(&self) -> impl Iterator<Item = (QueueEntryId, &T)> {
        self.entries.iter().map(|entry| (entry.id, entry.track.as_ref()))
    }

    pub fn get_index(&self, id: QueueEntryId) -> Option<usize> {
        self.indices.get(&id).copied()
    }

    pub fn get_at(&self, index: usize) -> Option<(QueueEntryId, &T)> {
        self.entries
            .get(index)
            .map(|entry| (entry.id, entry.track.as_ref()))
    }

    pub fn get(&self, id: QueueEntryId) -> Option<&T> {
        self.get_at(self.get_index(id)?)
            .map(|(_, track)| track)
    }

    pub fn current(&self) -> Option<(QueueEntryId, &T)> {
        self.current.and_then(|id| self.get(id).map(|track| (id, track)))
    }

    pub fn current_track_mut(&mut self) -> Option<&mut T> where T: Clone {
        let index = self.current_index()?;
        self.entries.get_mut(index).map(|entry| Arc::make_mut(&mut entry.track))
    }

    pub fn current_id(&self) -> Option<QueueEntryId> {
        self.current
    }

    pub fn current_index(&self) -> Option<usize> {
        self.get_index(self.current?)
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
    }

    pub fn autoplay(&self) -> bool {
        self.autoplay
    }

    pub fn set_autoplay(&mut self, autoplay: bool) {
        self.autoplay = autoplay;
    }

    pub fn is_shuffled(&self) -> bool {
        self.original_order.is_some()
    }

    // Индекс нужен только живой очереди. Снимок для фоновой записи разделяет треки до их изменения.
    pub(crate) fn snapshot<P>(&self, mut project: impl FnMut(&Arc<T>) -> P) -> QueueDto<P> {
        QueueDto {
            entries: self.entries.iter().map(|entry| EntryDto { id: entry.id, track: project(&entry.track) }).collect(),
            current: self.current,
            original_order: self.original_order.clone(),
            next_id: self.next_id,
            repeat: self.repeat,
            autoplay: self.autoplay,
            source_id: self.source_id.clone(),
        }
    }

    /// Saves only the track projection supplied by the consumer.
    #[cfg(test)]
    pub fn save<P, F>(&self, path: &Path, mut project: F) -> io::Result<()>
    where
        P: Serialize,
        F: FnMut(&T) -> P,
    {
        self.save_filtered(path, |track| Some(project(track)))
    }

    #[cfg(test)]
    pub fn save_filtered<P, F>(&self, path: &Path, mut project: F) -> io::Result<()>
    where
        P: Serialize,
        F: FnMut(&T) -> Option<P>,
    {
        self.snapshot(Arc::clone).save_filtered(path, |track| project(track))
    }

    /// Loads a complete snapshot or returns an error without exposing partial entries.
    #[cfg(test)]
    pub fn load<P, F>(path: &Path, mut restore: F) -> io::Result<Self>
    where
        P: DeserializeOwned,
        F: FnMut(P) -> T,
    {
        let file = fs::File::open(path)?;
        if file.metadata()?.len() > MAX_STATE_BYTES {
            return Err(invalid_state("queue state exceeds the size limit"));
        }
        let mut input = BufReader::with_capacity(64 * 1024, file.take(MAX_STATE_BYTES + 1));
        let dto: QueueDto<P> = serde_json::from_reader(&mut input)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if input.get_ref().limit() == 0 {
            return Err(invalid_state("queue state exceeds the size limit"));
        }
        if dto.next_id == 0 {
            return Err(invalid_state("next_id must be greater than zero"));
        }
        if dto.next_id == u64::MAX {
            return Err(invalid_state("next_id must allow another append"));
        }

        let mut indices = HashMap::with_capacity(dto.entries.len());
        for (index, entry) in dto.entries.iter().enumerate() {
            if entry.id.0 == 0 || entry.id.0 >= dto.next_id {
                return Err(invalid_state(
                    "entry IDs must be nonzero and less than next_id",
                ));
            }
            if indices.insert(entry.id, index).is_some() {
                return Err(invalid_state("queue entry IDs must be unique"));
            }
        }
        match dto.current {
            Some(current) if indices.contains_key(&current) => {}
            Some(_) => return Err(invalid_state("current entry does not exist")),
            None => {}
        }
        if let Some(order) = &dto.original_order {
            if order.len() != dto.entries.len() {
                return Err(invalid_state(
                    "original_order must contain every queue entry",
                ));
            }
            let mut original_ids = HashSet::with_capacity(order.len());
            for id in order {
                if !indices.contains_key(id) || !original_ids.insert(*id) {
                    return Err(invalid_state(
                        "original_order must contain each queue entry exactly once",
                    ));
                }
            }
        }

        let source_id = if indices.is_empty() { None } else { dto.source_id };
        let entries = dto
            .entries
            .into_iter()
            .map(|entry| Entry {
                id: entry.id,
                track: Arc::new(restore(entry.track)),
            })
            .collect();
        Ok(Self {
            instance: next_queue_instance(),
            order_revision: 0,
            entries,
            indices,
            current: dto.current,
            original_order: dto.original_order,
            next_id: dto.next_id,
            repeat: dto.repeat,
            autoplay: dto.autoplay,
            source_id,
        })
    }

    pub fn append(&mut self, track: T) -> QueueEntryId {
        let id = self.insert(self.entries.len(), track);
        if let Some(order) = &mut self.original_order {
            order.push(id);
        }
        id
    }

    pub fn play_next(&mut self, track: T) -> QueueEntryId {
        let index = self.current_index().map_or(self.entries.len(), |index| index + 1);
        let id = self.insert(index, track);
        if let Some(order) = &mut self.original_order {
            order.push(id);
        }
        id
    }

    pub fn select(&mut self, id: QueueEntryId) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        self.current = Some(id);
        true
    }

    pub fn next_position_for(&self, id: QueueEntryId) -> Option<usize> {
        let from = self.get_index(id)?;
        let current = self.current_index()?;
        // Если запись была выше текущей, при удалении обе позиции сдвинутся на одну.
        let target = current + usize::from(from >= current);
        (target != from && target < self.len()).then_some(target)
    }

    pub fn move_entry(&mut self, from: usize, to: usize) -> bool {
        if from >= self.entries.len() || to >= self.entries.len() || from == to {
            return false;
        }
        let entry = self.entries.remove(from);
        self.entries.insert(to, entry);
        self.reindex_from(from.min(to));
        true
    }

    pub fn remove(&mut self, id: QueueEntryId) -> Option<Arc<T>> {
        let index = self.get_index(id)?;
        let entry = self.entries.remove(index);
        self.indices.remove(&id);
        self.reindex_from(index);
        if let Some(order) = &mut self.original_order {
            let original_index = order
                .iter()
                .position(|original_id| *original_id == id)
                .expect("shuffled entry must have an original position");
            order.remove(original_index);
        }
        if self.current == Some(id) {
            self.current = if self.entries.is_empty() {
                None
            } else {
                Some(self.entries[index.min(self.entries.len() - 1)].id)
            };
        }
        if self.entries.is_empty() {
            self.source_id = None;
        }
        Some(entry.track)
    }

    pub fn previous(&mut self) -> Option<QueueEntryId> {
        let index = self.current_index()?.checked_sub(1)?;
        self.select_index(index)
    }

    // Выбор меняется в begin, когда предыдущая обложка уже сохранена для плавного перехода.
    pub fn next_matching(&self, ended: bool, playable: impl Fn(&T) -> bool) -> Option<QueueEntryId> {
        let current = self.current_index()?;
        let count = self.entries.len();
        if ended && self.repeat == Repeat::One && playable(&self.entries[current].track) {
            return self.current;
        }
        let limit = if self.repeat == Repeat::All { count } else { count - current - 1 };
        (1..=limit).map(|step| &self.entries[(current + step) % count])
            .find(|entry| playable(&entry.track))
            .map(|entry| entry.id)
    }

    pub fn next_manual(&mut self) -> Option<QueueEntryId> {
        self.advance()
    }

    pub fn next_ended(&mut self) -> Option<QueueEntryId> {
        if self.repeat == Repeat::One {
            return self.current;
        }
        self.advance()
    }

    /// The chooser receives an inclusive upper bound and returns an index in `0..=upper`.
    pub fn shuffle<F>(&mut self, mut choose_index: F)
    where
        F: FnMut(usize) -> usize,
    {
        if self.is_shuffled() {
            return;
        }
        self.original_order = Some(self.entries.iter().map(|entry| entry.id).collect());
        for upper in (1..self.entries.len()).rev() {
            let chosen = choose_index(upper);
            assert!(
                chosen <= upper,
                "shuffle index {chosen} exceeds inclusive upper bound {upper}"
            );
            self.swap_entries(upper, chosen);
        }
        if let Some(current) = self.current_index() {
            self.swap_entries(0, current);
        }
        self.mark_structure_changed();
    }

    pub fn restore_order(&mut self) {
        let Some(order) = self.original_order.take() else {
            return;
        };
        let mut entries: HashMap<QueueEntryId, Entry<T>> = self
            .entries
            .drain(..)
            .map(|entry| (entry.id, entry))
            .collect();
        for id in order {
            let entry = entries
                .remove(&id)
                .expect("original shuffle position must reference an existing entry");
            self.entries.push(entry);
        }
        assert!(
            entries.is_empty(),
            "original shuffle order must contain every entry"
        );
        self.reindex();
    }

    fn insert(&mut self, index: usize, track: T) -> QueueEntryId {
        let id = QueueEntryId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("queue entry identity space exhausted");
        self.entries.insert(index, Entry { id, track: Arc::new(track) });
        self.reindex_from(index);
        if self.current.is_none() {
            self.current = Some(id);
        }
        id
    }

    fn swap_entries(&mut self, first: usize, second: usize) {
        self.entries.swap(first, second);
        self.indices.insert(self.entries[first].id, first);
        self.indices.insert(self.entries[second].id, second);
    }

    fn reindex(&mut self) {
        self.indices.clear();
        self.indices.reserve(self.entries.len());
        self.reindex_from(0);
    }

    fn reindex_from(&mut self, start: usize) {
        self.mark_structure_changed();
        for (offset, entry) in self.entries[start..].iter().enumerate() {
            self.indices.insert(entry.id, start + offset);
        }
    }

    fn select_index(&mut self, index: usize) -> Option<QueueEntryId> {
        let id = self.entries.get(index)?.id;
        self.current = Some(id);
        Some(id)
    }

    fn advance(&mut self) -> Option<QueueEntryId> {
        let next = self.current_index()? + 1;
        if next < self.entries.len() {
            self.select_index(next)
        } else if self.repeat == Repeat::All {
            self.select_index(0)
        } else {
            None
        }
    }
}

fn invalid_state(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl<T> Default for PlaybackQueue<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io, path::Path};

    use serde::{Deserialize, Serialize};
    use serde_json::{json, Value};

    use super::{PlaybackQueue, QueueEntryId, Repeat, MAX_STATE_BYTES};

    #[derive(Debug, Eq, PartialEq)]
    struct TestTrack {
        id: &'static str,
        label: &'static str,
    }

    impl TestTrack {
        fn new(id: &'static str, label: &'static str) -> Self {
            Self { id, label }
        }
    }

    #[test]
    fn replacing_large_shuffled_queue_releases_storage_and_preserves_playback_preferences() {
        let mut queue = PlaybackQueue::new();
        let last = (0..4431).map(|track| queue.append(track)).last().unwrap();
        queue.select(last);
        queue.shuffle(|_| 0);
        queue.set_repeat(Repeat::All);
        queue.set_autoplay(false);
        queue.set_source_id(Some("PLold".into()));
        let (instance, revision) = queue.structure_key();

        queue.clear_for_replacement(1);

        assert!(queue.is_empty());
        assert!(queue.indices.is_empty());
        assert_eq!(queue.current_id(), None);
        assert_eq!(queue.source_id(), None);
        assert!(!queue.is_shuffled());
        assert_eq!(queue.repeat(), Repeat::All);
        assert!(!queue.autoplay());
        assert_eq!(queue.structure_key(), (instance, revision + 1));
        assert!(queue.entries.capacity() < 16);
        assert!(queue.indices.capacity() < 16);

        let capacities = (queue.entries.capacity(), queue.indices.capacity());
        let first = queue.append(4431);
        assert_eq!(first.as_u64(), last.as_u64() + 1);
        assert_eq!(queue.current(), Some((first, &4431)));
        assert_eq!((queue.entries.capacity(), queue.indices.capacity()), capacities);
    }

    #[test]
    fn replacement_reserves_capacity_for_new_queue() {
        let mut queue = PlaybackQueue::new();
        queue.clear_for_replacement(4431);
        let capacities = (queue.entries.capacity(), queue.indices.capacity());
        for track in 0..4431 {
            queue.append(track);
        }
        assert_eq!((queue.entries.capacity(), queue.indices.capacity()), capacities);

        queue.clear_for_replacement(4431);
        assert_eq!((queue.entries.capacity(), queue.indices.capacity()), capacities);
    }

    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    struct SavedTrack {
        id: String,
        label: String,
    }

    #[derive(Debug, Eq, PartialEq)]
    struct RuntimeTrack {
        saved: SavedTrack,
        stream_url: &'static str,
        persistent: bool,
    }

    impl RuntimeTrack {
        fn new(id: &str, label: &str) -> Self {
            Self {
                saved: SavedTrack {
                    id: id.to_owned(),
                    label: label.to_owned(),
                },
                stream_url: "https://stream.invalid/signed?token=do-not-persist",
                persistent: true,
            }
        }

        fn direct(secret: &'static str) -> Self {
            Self {
                saved: SavedTrack {
                    id: secret.to_owned(),
                    label: secret.to_owned(),
                },
                stream_url: secret,
                persistent: false,
            }
        }
    }

    fn load_saved(path: &Path) -> io::Result<PlaybackQueue<RuntimeTrack>> {
        PlaybackQueue::load(path, |saved| RuntimeTrack {
            saved,
            stream_url: "",
            persistent: true,
        })
    }

    fn assert_indices<T>(queue: &PlaybackQueue<T>) {
        for (index, (id, track)) in queue.iter().enumerate() {
            assert_eq!(queue.get_index(id), Some(index));
            let (indexed_id, indexed_track) = queue.get_at(index).unwrap();
            assert_eq!(indexed_id, id);
            assert!(std::ptr::eq(indexed_track, track));
            assert!(std::ptr::eq(queue.get(id).unwrap(), track));
        }
        assert!(queue.get_at(queue.len()).is_none());
    }

    fn saved_snapshot() -> Value {
        json!({
            "entries": [
                {"id": 1, "track": {"id": "same", "label": "first"}},
                {"id": 2, "track": {"id": "same", "label": "duplicate"}}
            ],
            "current": 2,
            "original_order": [2, 1],
            "next_id": 3,
            "repeat": "one",
            "autoplay": true
        })
    }

    fn labels(queue: &PlaybackQueue<TestTrack>) -> Vec<&'static str> {
        queue.iter().map(|(_, track)| track.label).collect()
    }

    #[test]
    fn indexed_access_stays_synchronized_with_every_mutation() {
        let mut queue = PlaybackQueue::new();
        let first = queue.append(TestTrack::new("a", "a"));
        queue.append(TestTrack::new("b", "b"));
        queue.append(TestTrack::new("c", "c"));
        assert_indices(&queue);

        assert!(queue.move_entry(0, 2));
        assert_eq!(queue.get_index(first), Some(2));
        assert_indices(&queue);
        queue.play_next(TestTrack::new("d", "d"));
        assert_indices(&queue);
        queue.shuffle(|_| 0);
        assert_indices(&queue);
        queue.restore_order();
        assert_indices(&queue);

        let current = queue.current_id().unwrap();
        queue.remove(current);
        assert_indices(&queue);
        assert_eq!(queue.get_index(current), None);
    }

    #[test]
    fn duplicate_occurrences_keep_identity_when_selected_moved_and_removed() {
        let mut queue = PlaybackQueue::new();
        let first = queue.append(TestTrack::new("same", "first"));
        let middle = queue.append(TestTrack::new("other", "middle"));
        let duplicate = queue.append(TestTrack::new("same", "duplicate"));

        assert_ne!(first, duplicate);
        assert!(queue.select(duplicate));
        assert_eq!(queue.current().unwrap().1.label, "duplicate");
        assert!(queue.move_entry(2, 0));
        assert_eq!(queue.current_id(), Some(duplicate));
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(labels(&queue), ["duplicate", "first", "middle"]);

        assert_eq!(queue.remove(first).unwrap().label, "first");
        assert_eq!(queue.current_id(), Some(duplicate));
        assert_eq!(queue.get(duplicate).unwrap().id, "same");
        assert!(queue.select(middle));
        assert!(!queue.select(first));
        assert_eq!(queue.current_id(), Some(middle));
    }

    #[test]
    fn move_next_keeps_the_exact_entry_and_does_not_duplicate_tracks() {
        let mut q = PlaybackQueue::new();
        let a = q.append(TestTrack::new("x", "first"));
        let selected = q.append(TestTrack::new("y", "active"));
        let b = q.append(TestTrack::new("x", "second"));
        let c = q.append(TestTrack::new("z", "last"));
        assert!(q.select(selected));
        assert_eq!(q.next_position_for(b), None);
        for id in [a, c] {
            let from = q.get_index(id).unwrap();
            let to = q.next_position_for(id).unwrap();
            assert!(q.move_entry(from, to));
            assert_eq!(q.get_at(q.current_index().unwrap() + 1).unwrap().0, id);
            assert_eq!(q.current_id(), Some(selected));
        }
        assert_eq!(labels(&q), ["active", "last", "first", "second"]);
        assert_eq!(q.next_position_for(selected), Some(1));
        q.remove(c);
        assert_eq!(q.next_position_for(c), None);
        assert!(q.select(b));
        assert_eq!(q.next_position_for(b), None);
    }

    #[test]
    fn append_and_play_next_insert_at_the_expected_positions() {
        let mut queue = PlaybackQueue::new();
        let first = queue.play_next(TestTrack::new("a", "a"));
        assert_eq!(queue.current_id(), Some(first));

        let last = queue.append(TestTrack::new("c", "c"));
        let next = queue.play_next(TestTrack::new("b", "b"));
        assert_eq!(labels(&queue), ["a", "b", "c"]);
        assert_eq!(queue.current_id(), Some(first));
        assert_eq!(queue.next_manual(), Some(next));
        assert_eq!(queue.next_manual(), Some(last));
    }

    #[test]
    fn next_matching_skips_disconnected_sources_without_changing_selection() {
        let mut queue = PlaybackQueue::new();
        let first = queue.append("local");
        let blocked = queue.append("disconnected");
        let last = queue.append("another");
        let available = |id: &&str| *id != "disconnected";
        assert_eq!(queue.next_matching(true, available), Some(last));
        assert_eq!(queue.current_id(), Some(first));
        queue.set_repeat(Repeat::One);
        assert_eq!(queue.next_matching(true, available), Some(first));
        assert_eq!(queue.next_matching(false, available), Some(last));
        queue.select(blocked);
        assert_eq!(queue.next_matching(true, available), Some(last));
        queue.set_repeat(Repeat::All);
        queue.select(last);
        assert_eq!(queue.next_matching(true, available), Some(first));
        assert_eq!(queue.next_matching(true, |_| false), None);
        assert_eq!(queue.current_id(), Some(last));
    }

    #[test]
    fn previous_manual_next_and_ended_honor_repeat_modes() {
        let mut queue = PlaybackQueue::new();
        let first = queue.append(TestTrack::new("a", "a"));
        let second = queue.append(TestTrack::new("b", "b"));

        assert_eq!(queue.previous(), None);
        queue.set_repeat(Repeat::One);
        assert_eq!(queue.next_manual(), Some(second));
        assert_eq!(queue.next_ended(), Some(second));
        assert_eq!(queue.current_id(), Some(second));

        queue.set_repeat(Repeat::Off);
        assert_eq!(queue.next_manual(), None);
        assert_eq!(queue.next_ended(), None);
        assert_eq!(queue.previous(), Some(first));

        queue.set_repeat(Repeat::All);
        assert_eq!(queue.next_manual(), Some(second));
        assert_eq!(queue.next_manual(), Some(first));
        queue.set_repeat(Repeat::One);
        assert_eq!(queue.next_ended(), Some(first));
        assert_eq!(queue.next_manual(), Some(second));
    }

    #[test]
    fn removing_current_selects_its_remaining_successor_without_skipping() {
        let mut queue = PlaybackQueue::new();
        let first = queue.append(TestTrack::new("a", "a"));
        let second = queue.append(TestTrack::new("b", "b"));
        let third = queue.append(TestTrack::new("c", "c"));
        let fourth = queue.append(TestTrack::new("d", "d"));

        assert!(queue.select(second));
        queue.remove(first);
        assert_eq!(queue.current_id(), Some(second));
        queue.remove(second);
        assert_eq!(queue.current_id(), Some(third));
        assert_eq!(queue.current().unwrap().1.label, "c");
        assert_eq!(queue.next_manual(), Some(fourth));

        queue.remove(fourth);
        assert_eq!(queue.current_id(), Some(third));
        queue.remove(third);
        assert_eq!(queue.current_id(), None);
        assert!(queue.is_empty());
    }

    #[test]
    fn deterministic_shuffle_puts_current_first_and_restores_all_occurrences() {
        let mut queue = PlaybackQueue::new();
        let first = queue.append(TestTrack::new("same", "first"));
        let current = queue.append(TestTrack::new("other", "current"));
        let duplicate = queue.append(TestTrack::new("same", "duplicate"));
        assert!(queue.select(current));

        let mut bounds = Vec::new();
        queue.shuffle(|upper| {
            bounds.push(upper);
            0
        });
        assert_eq!(bounds, [2, 1]);
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(queue.current_id(), Some(current));
        assert_eq!(queue.len(), 3);

        let appended = queue.append(TestTrack::new("same", "appended"));
        let next = queue.play_next(TestTrack::new("next", "next"));
        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(queue.iter().nth(1).unwrap().0, next);
        assert!(queue.move_entry(0, queue.len() - 1));
        assert_eq!(queue.current_id(), Some(current));

        assert_eq!(queue.remove(first).unwrap().label, "first");
        queue.restore_order();
        let restored: Vec<QueueEntryId> = queue.iter().map(|(id, _)| id).collect();
        assert_eq!(restored, [current, duplicate, appended, next]);
        assert_eq!(queue.current_id(), Some(current));
        assert!(!queue.is_shuffled());
    }

    #[test]
    fn persistence_round_trip_restores_duplicate_occurrences_and_shuffle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("queue.json");
        let mut queue = PlaybackQueue::new();
        let first = queue.append(RuntimeTrack::new("same", "first"));
        let current = queue.append(RuntimeTrack::new("other", "current"));
        let duplicate = queue.append(RuntimeTrack::new("same", "duplicate"));
        assert!(queue.select(current));
        queue.set_repeat(Repeat::One);
        queue.set_autoplay(false);
        queue.shuffle(|_| 0);
        let before: Vec<_> = queue
            .iter()
            .map(|(id, track)| (id, track.saved.clone()))
            .collect();

        queue.save(&path, |track| track.saved.clone()).unwrap();
        let json = fs::read_to_string(&path).unwrap();
        assert!(!json.contains("stream_url"));
        assert!(!json.contains("do-not-persist"));

        let mut restored = load_saved(&path).unwrap();
        let after: Vec<_> = restored
            .iter()
            .map(|(id, track)| (id, track.saved.clone()))
            .collect();
        assert_eq!(after, before);
        assert_eq!(restored.current_id(), Some(current));
        assert_eq!(restored.current_index(), Some(0));
        assert_eq!(restored.repeat(), Repeat::One);
        assert!(!restored.autoplay());
        assert!(restored.is_shuffled());
        assert_indices(&restored);

        let appended = restored.append(RuntimeTrack::new("last", "last"));
        assert_eq!(appended.as_u64(), 4);
        restored.restore_order();
        let order: Vec<_> = restored.iter().map(|(id, _)| id).collect();
        assert_eq!(order, [first, current, duplicate, appended]);
        assert_indices(&restored);
    }

    #[test]
    fn filtered_save_retains_only_one_projected_row_at_a_time() {
        #[derive(serde::Serialize)]
        struct Row {
            index: u32,
            #[serde(skip)]
            _live: std::rc::Rc<()>,
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = PlaybackQueue::new();
        for index in 0..6000_u32 { queue.append(index); }
        let live = std::rc::Rc::new(());
        queue.save_filtered(&path, |index| {
            assert_eq!(std::rc::Rc::strong_count(&live), 1);
            Some(Row { index: *index, _live: live.clone() })
        }).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["entries"].as_array().unwrap().len(), 6000);
    }

    #[test]
    fn filtered_save_preserves_identity_shuffle_and_drops_temporary_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let secret = "https://media.invalid/private.wav?signature=filtered-current-secret";
        let mut queue = PlaybackQueue::new();
        let first = queue.append(RuntimeTrack::new("first", "first"));
        let temporary_current = queue.append(RuntimeTrack::direct(secret));
        let third = queue.append(RuntimeTrack::new("third", "third"));
        assert!(queue.select(temporary_current));
        queue.set_repeat(Repeat::All);
        queue.set_autoplay(false);
        queue.shuffle(|_| 0);

        queue
            .save_filtered(&path, |track| {
                track.persistent.then(|| track.saved.clone())
            })
            .unwrap();
        let json = fs::read_to_string(&path).unwrap();
        assert!(!json.contains(secret));
        let state: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            state,
            json!({
                "entries": [
                    {"id": third.as_u64(), "track": {"id": "third", "label": "third"}},
                    {"id": first.as_u64(), "track": {"id": "first", "label": "first"}}
                ],
                "current": null,
                "original_order": [first.as_u64(), third.as_u64()],
                "next_id": 4,
                "repeat": "all",
                "autoplay": false
            })
        );

        let mut restored = load_saved(&path).unwrap();
        assert_eq!(restored.current_id(), None);
        assert_eq!(restored.current(), None);
        assert_eq!(restored.repeat(), Repeat::All);
        assert!(!restored.autoplay());
        assert!(restored.is_shuffled());
        restored.restore_order();
        let order: Vec<_> = restored.iter().map(|(id, _)| id).collect();
        assert_eq!(order, [first, third]);
        assert_eq!(restored.current_id(), None);
        assert_eq!(restored.append(RuntimeTrack::new("last", "last")).as_u64(), 4);
        assert_indices(&restored);
    }

    #[test]
    fn filtering_every_entry_restores_an_empty_queue_with_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let secrets = [
            "https://media.invalid/one.wav?signature=first-secret",
            "https://media.invalid/two.wav?signature=second-secret",
        ];
        let mut queue = PlaybackQueue::new();
        for secret in secrets {
            queue.append(RuntimeTrack::direct(secret));
        }
        queue.set_repeat(Repeat::One);
        queue.set_autoplay(false);
        queue.shuffle(|_| 0);

        queue.save_filtered(&path, |_| None::<SavedTrack>).unwrap();
        let json = fs::read_to_string(&path).unwrap();
        for secret in secrets {
            assert!(!json.contains(secret));
        }
        let state: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            state,
            json!({
                "entries": [],
                "current": null,
                "original_order": [],
                "next_id": 3,
                "repeat": "one",
                "autoplay": false
            })
        );

        let mut restored = load_saved(&path).unwrap();
        assert!(restored.is_empty());
        assert_eq!(restored.current_id(), None);
        assert_eq!(restored.repeat(), Repeat::One);
        assert!(!restored.autoplay());
        assert!(restored.is_shuffled());
        assert_eq!(restored.append(RuntimeTrack::new("last", "last")).as_u64(), 3);
        assert_indices(&restored);
    }

    #[test]
    fn persistence_snapshot_keeps_original_queue_and_metadata_after_live_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = PlaybackQueue::new();
        let first = queue.append(RuntimeTrack::new("first", "first"));
        queue.select(first);
        queue.set_source_id(Some("release-fixture".into()));
        queue.set_repeat(Repeat::All);
        let snapshot = queue.snapshot(|track| track.saved.clone());

        queue.remove(first);
        queue.append(RuntimeTrack::new("second", "second"));
        snapshot.save_filtered(&path, |track| Some(track.clone())).unwrap();
        let restored = load_saved(&path).unwrap();
        assert_eq!(restored.current().unwrap().1.saved.id, "first");
        assert_eq!(restored.source_id(), Some("release-fixture"));
        assert_eq!(restored.repeat(), Repeat::All);
    }

    #[test]
    fn duration_edits_and_removal_do_not_mutate_in_flight_tracks() {
        let mut queue = PlaybackQueue::new();
        let first = queue.append(String::from("unknown"));
        let second = queue.append(String::from("second"));
        let snapshot = queue.snapshot(std::sync::Arc::clone);
        assert!(std::ptr::eq(queue.get(first).unwrap(), snapshot.entries[0].track.as_ref()));
        *queue.current_track_mut().unwrap() = String::from("2:36");
        queue.remove(second);
        assert_eq!(snapshot.entries[0].track.as_str(), "unknown");
        assert_eq!(snapshot.entries[1].track.as_str(), "second");
        assert_eq!(queue.get(first).unwrap(), "2:36");
        assert_indices(&queue);
    }

    #[test]
    fn source_id_round_trips_valid_ids_and_is_optional_in_older_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        fs::write(&path, serde_json::to_vec(&saved_snapshot()).unwrap()).unwrap();
        let mut queue = load_saved(&path).unwrap();
        assert_eq!(queue.source_id(), None);

        for (supplied, canonical) in [
            ("release-fixture_2", "release-fixture_2"),
            ("LM", "LM"),
            ("VLLM", "VLLM"),
            ("https://www.soundcloud.com/artist/sets/album/", "https://soundcloud.com/artist/sets/album"),
            ("https://soundcloud.com/artist", "https://soundcloud.com/artist"),
        ] {
            queue.set_source_id(Some(supplied.into()));
            assert_eq!(queue.source_id(), Some(supplied));
            queue.save(&path, |track| track.saved.clone()).unwrap();
            let restored = load_saved(&path).unwrap();
            assert_eq!(restored.source_id(), Some(canonical));
            assert_eq!(restored.len(), 2);
        }
    }

    #[test]
    fn source_id_drops_unsafe_values_on_write_and_read_without_discarding_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = PlaybackQueue::new();
        queue.append(RuntimeTrack::new("one", "one"));
        for source in [
            "https://soundcloud.com/artist/sets/album?secret_token=fixture",
            "https://soundcloud.com/artist/sets/album#fragment",
            "https://fixture@www.soundcloud.com/artist/sets/album",
            "https://soundcloud.com/artist/hidden/../sets/album",
            "https://soundcloud.com/artist/track",
            "https://snd.sc/fixture",
            "https://other.invalid/artist/sets/album",
            "D:\\fixture\\song.mp3", "../song", "NUL", "com7", " padded ",
        ] {
            queue.set_source_id(Some(source.into()));
            assert_eq!(queue.source_id(), Some(source));
            queue.save(&path, |track| track.saved.clone()).unwrap();
            let snapshot: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert!(snapshot.get("source_id").is_none());

            let mut snapshot = saved_snapshot();
            snapshot["source_id"] = json!(source);
            fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
            let restored = load_saved(&path).unwrap();
            assert_eq!(restored.len(), 2);
            assert_eq!(restored.source_id(), None);
        }
        let mut snapshot = saved_snapshot();
        snapshot["source_id"] = json!({"invalid": true});
        fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        assert_eq!(load_saved(&path).unwrap().source_id(), None);
    }

    #[test]
    fn source_id_clears_after_the_last_entry_or_an_empty_projection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut queue = PlaybackQueue::new();
        queue.set_source_id(Some("LM".into()));
        assert_eq!(queue.source_id(), None);
        let first = queue.append(RuntimeTrack::new("one", "one"));
        let second = queue.append(RuntimeTrack::new("two", "two"));
        queue.set_source_id(Some("LM".into()));
        queue.save_filtered(&path, |_| None::<SavedTrack>).unwrap();
        assert_eq!(load_saved(&path).unwrap().source_id(), None);

        queue.remove(first);
        assert_eq!(queue.source_id(), Some("LM"));
        queue.remove(second);
        queue.append(RuntimeTrack::new("replacement", "replacement"));
        assert_eq!(queue.source_id(), None);
    }

    #[test]
    fn load_rejects_invalid_queue_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        let mut invalid = Vec::new();

        let mut duplicate_ids = saved_snapshot();
        duplicate_ids["entries"][1]["id"] = json!(1);
        invalid.push(duplicate_ids);

        let mut missing_current = saved_snapshot();
        missing_current["current"] = json!(99);
        invalid.push(missing_current);

        let mut duplicate_original = saved_snapshot();
        duplicate_original["original_order"] = json!([1, 1]);
        invalid.push(duplicate_original);

        let mut unknown_original = saved_snapshot();
        unknown_original["original_order"] = json!([1, 99]);
        invalid.push(unknown_original);

        let mut incomplete_original = saved_snapshot();
        incomplete_original["original_order"] = json!([1]);
        invalid.push(incomplete_original);

        let mut reused_next_id = saved_snapshot();
        reused_next_id["next_id"] = json!(2);
        invalid.push(reused_next_id);

        let mut zero_next_id = saved_snapshot();
        zero_next_id["next_id"] = json!(0);
        invalid.push(zero_next_id);

        let mut exhausted_next_id = saved_snapshot();
        exhausted_next_id["next_id"] = json!(u64::MAX);
        invalid.push(exhausted_next_id);

        let mut zero_entry_id = saved_snapshot();
        zero_entry_id["entries"][0]["id"] = json!(0);
        invalid.push(zero_entry_id);

        for value in invalid {
            fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            let result = load_saved(&path);
            assert!(
                matches!(&result, Err(error) if error.kind() == io::ErrorKind::InvalidData)
            );
        }
    }

    #[test]
    fn load_rejects_malformed_and_oversized_files_without_partial_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        fs::write(
            &path,
            br#"{"entries":[{"id":1,"track":{"id":"a","label":"a"}}],"current":1,"original_order":null,"next_id":2,"repeat":"off""#,
        )
        .unwrap();
        assert!(
            matches!(&load_saved(&path), Err(error) if error.kind() == io::ErrorKind::InvalidData)
        );

        fs::write(&path, vec![b' '; MAX_STATE_BYTES as usize + 1]).unwrap();
        assert!(
            matches!(&load_saved(&path), Err(error) if error.kind() == io::ErrorKind::InvalidData)
        );
    }

    #[test]
    fn failed_save_leaves_the_previous_snapshot_untouched() {
        struct Reject;

        impl Serialize for Reject {
            fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                Err(serde::ser::Error::custom("track cannot be persisted"))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        fs::write(&path, b"previous snapshot").unwrap();
        let mut queue = PlaybackQueue::new();
        queue.append(RuntimeTrack::new("a", "a"));

        assert!(queue.save(&path, |_| Reject).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"previous snapshot");
    }

    #[test]
    fn oversized_save_is_rejected_and_preserves_previous_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.json");
        fs::write(&path, b"previous snapshot").unwrap();
        let mut queue = PlaybackQueue::new();
        queue.append(RuntimeTrack::new("a", "a"));

        let result = queue.save(&path, |_| SavedTrack {
            id: "a".to_owned(),
            label: "x".repeat(MAX_STATE_BYTES as usize + 1),
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"previous snapshot");
    }

    #[test]
    fn invalid_moves_and_out_of_range_shuffle_choices_do_not_corrupt_order() {
        let mut queue = PlaybackQueue::new();
        queue.append(TestTrack::new("a", "a"));
        queue.append(TestTrack::new("b", "b"));
        let before: Vec<QueueEntryId> = queue.iter().map(|(id, _)| id).collect();

        assert!(!queue.move_entry(0, 2));
        assert!(!queue.move_entry(2, 0));
        assert!(!queue.move_entry(1, 1));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            queue.shuffle(|_| 2);
        }));
        assert!(result.is_err());
        assert_indices(&queue);
        queue.restore_order();
        let after: Vec<QueueEntryId> = queue.iter().map(|(id, _)| id).collect();
        assert_eq!(after, before);
    }
}
