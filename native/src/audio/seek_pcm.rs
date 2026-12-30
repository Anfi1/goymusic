use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const MAX_PREFIX_BYTES: usize = 240 * 1024;
const RETAINED_PREFIXES: usize = 2;

pub(super) type Prefix = Arc<Vec<f32>>;

pub(super) struct Capture {
    samples: Mutex<Option<Vec<f32>>>,
    channels: usize,
    limit: usize,
    minimum: usize,
}

impl Capture {
    pub(super) fn new(rate: u32, channels: usize) -> Option<Arc<Self>> {
        let rate = rate as usize;
        let limit = (rate * 9 / 20).min(MAX_PREFIX_BYTES / size_of::<f32>() / channels) * channels;
        let minimum = (rate / 4).max(1) * channels;
        (limit >= minimum).then(|| Arc::new(Self {
            samples: Mutex::new(Some(Vec::with_capacity(limit))),
            channels,
            limit,
            minimum,
        }))
    }

    pub(super) fn append(&self, bytes: &[u8]) -> bool {
        let mut state = self.samples.lock().unwrap();
        let Some(samples) = &mut *state else { return false };
        let vacant = self.limit - samples.len();
        samples.extend(bytes.chunks_exact(4).take(vacant)
            .map(|w| f32::from_le_bytes([w[0], w[1], w[2], w[3]])));
        samples.len() < self.limit
    }

    pub(super) fn take_complete(&self) -> Option<Prefix> {
        let mut state = self.samples.lock().unwrap();
        if state.as_ref()?.len() < self.limit { return None; }
        state.take().map(Arc::new)
    }

    pub(super) fn take(&self) -> Option<Prefix> {
        let mut samples = self.samples.lock().unwrap().take()?;
        if samples.len() < self.minimum { return None; }
        samples.truncate(samples.len() - samples.len() % self.channels);
        Some(Arc::new(samples))
    }

    pub(super) fn clear(&self) { self.samples.lock().unwrap().take(); }
}

#[derive(Default)]
pub(super) struct Cache(VecDeque<(f64, Prefix)>);

impl Cache {
    pub(super) fn remember(&mut self, offset: f64, samples: Prefix) {
        self.0.retain(|(start, _)| *start != offset);
        if self.0.len() == RETAINED_PREFIXES { self.0.pop_back(); }
        self.0.push_front((offset, samples));
    }

    pub(super) fn get(&mut self, offset: f64) -> Option<Prefix> {
        let index = self.0.iter().position(|(start, _)| *start == offset)?;
        let entry = self.0.remove(index).unwrap();
        let samples = entry.1.clone();
        self.0.push_front(entry);
        Some(samples)
    }
}

#[test]
fn compact_head_waits_for_complete_pcm_and_is_consumed_once() {
    let capture = Capture::new(48000, 2).unwrap();
    let data = vec![0_u8; 48000 * 2 * 4 / 4];
    assert!(capture.append(&data));
    assert!(capture.take_complete().is_none());
    assert!(!capture.append(&data));
    let samples = capture.take_complete().unwrap();
    assert_eq!(samples.len(), 43200);
    assert!(capture.take().is_none());
}
