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

const PREFETCH_AHEAD: usize = 4;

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
        let manifest = state
            .catalog
            .iter()
            .find(|m| m.tag == tag)
            .cloned()
            .ok_or(404u16)?;
        let part = manifest
            .media
            .get(index)
            .filter(|part| part.suffix == suffix)
            .ok_or(404u16)?;
        let origin = part.url.clone();
        let current = if let Some(buf) = state.media.get(&origin) {
            buf.clone()
        } else {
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
            state.media.insert(origin.clone(), buf.clone());
            buf
        };

        let mut upcoming = Vec::new();
        if !state.standby && !state.parked && manifest.vod && !manifest.body.contains("BYTERANGE") {
            // Прогреваем 4 следующих сегмента (примерно 20-40 с вперед), не трогая standby.
            for next_idx in (index + 1)..=(index + PREFETCH_AHEAD) {
                let Some(next_part) = manifest.media.get(next_idx) else {
                    break;
                };
                if next_part.url == origin {
                    continue;
                }
                if let Some(buf) = state.media.get(&next_part.url) {
                    upcoming.push(buf.clone());
                } else if state
                    .pool
                    .as_ref()
                    .is_none_or(|p| p.extent() < 240 * 1024 * 1024)
                    && state.media.len() < 8192
                {
                    if state.pool.is_none() {
                        let Ok(pool) = Pool::new() else {
                            break;
                        };
                        state.pool = Some(pool);
                    }
                    let disk = Disk::pooled(state.pool.as_ref().unwrap().clone());
                    let buf = Buffer::with_disk(next_part.url.clone(), self.fetch, disk, None);
                    state.media.insert(next_part.url.clone(), buf.clone());
                    upcoming.push(buf);
                }
            }
        }
        drop(state);

        for buf in upcoming {
            buf.prime();
        }
        Ok(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progressive::{ranges, upstream};
    use std::io::Cursor;
    use std::time::{Duration, Instant};

    #[test]
    fn active_segment_prefetches_next_four_vod_segments_without_touching_standby() {
        static REQUESTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

        fn mock_fetch(url: &str, range: ranges::Range) -> Result<upstream::Source, u16> {
            REQUESTED.lock().unwrap().push(url.to_owned());
            let data = b"seg-data";
            let start = range.start as usize;
            let total = data.len() as u64;
            let end = range.end.map_or(total, |e| e.min(total));
            Ok(upstream::Source {
                extent: ranges::Extent {
                    start: range.start,
                    end,
                    total,
                },
                mime: "video/mp2t".into(),
                validator: Some("\"v1\"".into()),
                body: Box::new(Cursor::new(data[start..end as usize].to_vec())),
            })
        }

        REQUESTED.lock().unwrap().clear();
        let hls = Hls::new("https://a.sndcdn.com/t/play.m3u8".into(), mock_fetch);
        let tag = 0x1234_5678_9abc_def0;
        let media = (0..7)
            .map(|i| manifest::Part {
                url: format!("https://a.sndcdn.com/t/seg{i}.ts"),
                suffix: "ts",
            })
            .collect();
        let list = Arc::new(Manifest {
            body: "#EXTM3U\n#EXT-X-ENDLIST\n".into(),
            media,
            warm: Vec::new(),
            vod: true,
            tag,
        });
        hls.state.lock().unwrap().catalog.push_front(list);

        hls.standby();
        let _ = hls.segment(tag, 0, "ts").unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(REQUESTED.lock().unwrap().is_empty());

        hls.activate();
        let _ = hls.segment(tag, 0, "ts").unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let count = REQUESTED.lock().unwrap().len();
            if count >= 4 || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        {
            let seen = REQUESTED.lock().unwrap();
            for i in 1..=4 {
                assert!(
                    seen.iter().any(|u| u.ends_with(&format!("/seg{i}.ts"))),
                    "missing prefetch for seg{i}: {seen:?}"
                );
            }
            assert!(!seen.iter().any(|u| u.ends_with("/seg5.ts")));
            assert!(!seen.iter().any(|u| u.ends_with("/seg6.ts")));
        }

        let _ = hls.segment(tag, 2, "ts").unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let has_5_and_6 = {
                let seen = REQUESTED.lock().unwrap();
                seen.iter().any(|u| u.ends_with("/seg5.ts"))
                    && seen.iter().any(|u| u.ends_with("/seg6.ts"))
            };
            if has_5_and_6 || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let seen = REQUESTED.lock().unwrap();
        assert!(seen.iter().any(|u| u.ends_with("/seg5.ts")));
        assert!(seen.iter().any(|u| u.ends_with("/seg6.ts")));
    }
}
