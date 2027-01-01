use super::buffer::Buffer;
use super::disk::{Disk, Pool};
use super::manifest::{self, Manifest};
use super::Fetch;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

pub(super) struct Hls {
    origin: String,
    fetch: Fetch,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    parked: bool,
    standby: bool,
    loading: Arc<Mutex<()>>,
    catalog: VecDeque<Arc<Manifest>>,
    media: HashMap<String, Arc<Buffer>>,
    pool: Option<Arc<Pool>>,
}

impl Hls {
    pub fn new(origin: String, fetch: Fetch) -> Self {
        Self {
            origin,
            fetch,
            state: Mutex::default(),
        }
    }

    pub fn standby(&self) {
        let mut state = self.state.lock().unwrap();
        state.standby = true;
        state.parked = false;
        for buf in state.media.values() {
            buf.standby();
        }
    }
    pub fn activate(&self) {
        let mut state = self.state.lock().unwrap();
        state.standby = false;
        state.parked = false;
        for buf in state.media.values() {
            buf.activate();
        }
    }
    pub fn park(&self) {
        let mut state = self.state.lock().unwrap();
        state.loading = Arc::default();
        state.parked = true;
        for buf in state.media.values() {
            buf.park();
        }
        if state
            .pool
            .as_ref()
            .is_some_and(|p| p.extent() > 16 * 1024 * 1024)
        {
            state.pool = None;
            state.media.clear();
        }
    }

    pub fn playlist(&self, prime: bool) -> Result<Arc<Manifest>, u16> {
        // Один сетевой запрос при одновременном открытии декодером и измерителем громкости.
        let loading = self.state.lock().unwrap().loading.clone();
        let _load = loading.lock().unwrap();
        {
            let state = self.state.lock().unwrap();
            if state.parked || !Arc::ptr_eq(&loading, &state.loading) {
                return Err(409);
            }
            if let Some(existing) = state.catalog.front().filter(|m| m.vod) {
                return Ok(existing.clone());
            }
        }
        let manifest = Arc::new(manifest::load(&self.origin)?);
        if prime && !manifest.vod {
            return Err(409);
        }
        let mut state = self.state.lock().unwrap();
        if state.parked || !Arc::ptr_eq(&loading, &state.loading) {
            return Err(409);
        }
        state.catalog.push_front(manifest.clone());
        state.catalog.truncate(2);
        drop(state);
        if prime {
            for &idx in &manifest.warm {
                let part = &manifest.media[idx];
                if let Ok(buf) = self.segment(manifest.tag, idx, part.suffix) {
                    buf.prime();
                }
            }
        }
        Ok(manifest)
    }

    pub fn segment(&self, tag: u64, index: usize, suffix: &str) -> Result<Arc<Buffer>, u16> {
        let mut state = self.state.lock().unwrap();
        if state.parked {
            return Err(409);
        }
        let part = state
            .catalog
            .iter()
            .find(|m| m.tag == tag)
            .and_then(|m| m.media.get(index))
            .filter(|part| part.suffix == suffix)
            .ok_or(404u16)?;
        if let Some(buf) = state.media.get(&part.url) {
            return Ok(buf.clone());
        }
        let origin = part.url.clone();
        if state.standby
            && state
                .pool
                .as_ref()
                .is_some_and(|p| p.extent() >= 2 * 1024 * 1024)
        {
            return Err(409);
        }
        // На длинных миксах освобождаем старые части. Активные читатели сохраняют свой файл.
        if state
            .pool
            .as_ref()
            .is_some_and(|p| p.extent() >= 240 * 1024 * 1024)
            || state.media.len() >= 8192
        {
            state.media.clear();
            state.pool = None;
        }
        if state.pool.is_none() {
            state.pool = Some(Pool::new().map_err(|_| 503u16)?);
        }
        let disk = Disk::pooled(state.pool.as_ref().unwrap().clone());
        let buf = Buffer::with_disk(origin.clone(), self.fetch, disk, None);
        if state.standby {
            buf.standby();
        }
        state.media.insert(origin, buf.clone());
        Ok(buf)
    }
}
