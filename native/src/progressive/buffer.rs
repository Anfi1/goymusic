use super::{disk::Disk, ranges::Range, Fetch};
use std::io::{self, Read};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Condvar, Mutex, Weak,
};
use std::time::{Duration, Instant};

pub(crate) const MAX_TRACK: u64 = 256 * 1024 * 1024;
const STANDBY: u64 = 2 * 1024 * 1024;
const WAIT_PRIME: Duration = Duration::from_millis(600);

pub(super) struct Buffer {
    fetch: Fetch,
    state: Mutex<State>,
    ready: Condvar,
}
struct Metadata {
    total: u64,
    mime: String,
    validator: Option<String>,
}
struct Opening {
    id: u64,
    cursor: u64,
    end: u64,
    prime: Option<Instant>,
}
struct State {
    origin: String,
    alternate: Option<Arc<super::Alternate>>,
    disk: Disk,
    meta: Option<Metadata>,
    jobs: Vec<Opening>,
    next: u64,
    limit: u64,
    errors: std::collections::VecDeque<(u64, u16)>,
    limited: bool,
}

// Ограничение относится ко всем трекам, включая медленные соединения после переключения.
static FETCHES: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        FETCHES.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Buffer {
    pub(super) fn new(
        origin: String,
        fetch: Fetch,
        alternate: Option<Arc<super::Alternate>>,
    ) -> io::Result<Arc<Self>> {
        Ok(Self::with_disk(origin, fetch, Disk::new()?, alternate))
    }

    pub(super) fn with_disk(
        origin: String,
        fetch: Fetch,
        disk: Disk,
        alternate: Option<Arc<super::Alternate>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            fetch,
            ready: Condvar::new(),
            state: Mutex::new(State {
                origin,
                alternate,
                disk,
                meta: None,
                jobs: Vec::new(),
                next: 0,
                limit: MAX_TRACK,
                errors: Default::default(),
                limited: false,
            }),
        })
    }
    pub fn standby(&self) {
        self.state.lock().unwrap().limit = STANDBY;
    }
    pub fn activate(&self) {
        let mut state = self.state.lock().unwrap();
        state.limit = MAX_TRACK;
        state.errors.retain(|(_, code)| *code != 409 && *code != 502);
        self.ready.notify_all();
    }
    pub fn parked(&self) -> bool {
        self.state.lock().unwrap().limit == 0
    }
    pub fn park(&self) {
        let mut state = self.state.lock().unwrap();
        state.jobs.clear();
        state.limit = 0;
        state.errors.clear();
        state.limited = false;
        // После дальнего seek размер файла может значительно превышать объем загрузки.
        if state.disk.extent() > 16 * 1024 * 1024 {
            let _ = state.disk.retain_prefix(512 * 1024);
        }
        self.ready.notify_all();
    }
    pub(super) fn fully_cached(&self) -> Option<bool> {
        let state = self.state.try_lock().ok()?;
        Some(
            state.limit > 0
                && state
                    .meta
                    .as_ref()
                    .is_some_and(|meta| meta.total > 0 && state.disk.cached_bytes() == meta.total),
        )
    }
    pub fn metadata(&self) -> (u64, String) {
        let state = self.state.lock().unwrap();
        let meta = state.meta.as_ref().expect("metadata before data");
        (meta.total, meta.mime.clone())
    }
    pub fn prime(self: &Arc<Self>) {
        let mut state = self.state.lock().unwrap();
        if state.limit > 0
            && state.jobs.is_empty()
            && state.disk.next_start(0) != Some(0)
            && !state.limited
            && state.errors.is_empty()
        {
            let _ = self.open(&mut state, 0, true);
        }
    }

    fn open(self: &Arc<Self>, state: &mut State, pos: u64, prime: bool) -> Result<(), u16> {
        let mut end = state.disk.next_start(pos);
        let standby = state.limit == STANDBY;
        if standby {
            // Оставляем место для индекса в конце контейнера с учетом открытых запросов.
            let reserved: u64 = state
                .jobs
                .iter()
                .map(|job| job.end.saturating_sub(job.cursor))
                .sum();
            let available = STANDBY.saturating_sub(state.disk.cached_bytes() + reserved);
            let budget = if pos == 0 {
                available.min(STANDBY - 256 * 1024)
            } else {
                available
            };
            if budget == 0 {
                return Err(409);
            }
            let stop = pos.saturating_add(budget).min(MAX_TRACK);
            end = Some(end.unwrap_or(stop).min(stop));
        }
        let max_workers = if standby || prime { 8 } else { 12 };
        if state.jobs.len() >= 4
            || FETCHES
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < max_workers).then_some(n + 1)
                })
                .is_err()
        {
            // У фоновой загрузки меньше слотов. Дождемся activate(), чтобы
            // локальная нехватка слотов не превратилась в 410 для ссылки с диска.
            return Err(if standby { 409 } else { 503 });
        }
        let permit = Permit;
        state.next += 1;
        let id = state.next;
        let weak = Arc::downgrade(self);
        let url = state.origin.clone();
        let alternate = state.alternate.clone();
        let fetch = self.fetch;
        // Заголовки и тело читаются без блокировки кеша, в том числе при дальнем seek.
        std::thread::Builder::new()
            .name("media-range".into())
            .spawn(move || {
                let _permit = permit;
                let range = Range { start: pos, end };
                let result = Self::fill(&weak, id, fetch, &url, range, alternate.as_deref());
                if let Some(buf) = weak.upgrade() {
                    let mut state = buf.state.lock().unwrap();
                    if let Some(index) = state.jobs.iter().position(|job| job.id == id) {
                        let job = state.jobs.swap_remove(index);
                        if let Err(code) = result {
                            if code == 429 {
                                state.limited = true;
                            }
                            if state.errors.len() >= 8 {
                                state.errors.pop_front();
                            }
                            state.errors.push_back((job.cursor, code));
                        }
                    }
                    buf.ready.notify_all();
                }
            })
            .map_err(|_| if standby { 409u16 } else { 503u16 })?;
        state.jobs.push(Opening {
            id,
            cursor: pos,
            end: end.unwrap_or(MAX_TRACK),
            prime: prime.then(Instant::now),
        });
        Ok(())
    }

    fn switch_before_open(weak: &Weak<Self>, id: u64, alternate: &super::Alternate) -> bool {
        if alternate.generation != crate::stream_disk::session_generation()
            || crate::stream_disk::expiry(&alternate.url, Some(alternate.expires)).is_none()
        {
            return false;
        }
        let Some(buf) = weak.upgrade() else {
            return false;
        };
        let mut state = buf.state.lock().unwrap();
        // После принятия заголовков или при параллельной перемотке формат уже зафиксирован.
        if state.meta.is_some()
            || state.limited
            || state.limit == 0
            || !matches!(state.jobs.as_slice(), [job] if job.id == id)
            || state.alternate.is_none()
        {
            return false;
        }
        state.origin.clone_from(&alternate.url);
        state.alternate = None;
        true
    }

    fn fill(
        weak: &Weak<Self>,
        id: u64,
        fetch: Fetch,
        url: &str,
        range: Range,
        alternate: Option<&super::Alternate>,
    ) -> Result<(), u16> {
        let mut source = match fetch(url, range) {
            Err(code @ (500 | 502 | 503 | 504)) if range.start == 0 => {
                let Some(next) = alternate.filter(|alt| Self::switch_before_open(weak, id, alt))
                else {
                    return Err(code);
                };
                fetch(&next.url, range)?
            }
            result => result?,
        };
        let mut extent = source.extent;
        if extent.total > MAX_TRACK || range.end.is_some_and(|end| extent.end > end) {
            return Err(502);
        }
        let expected_validator = source.validator.clone();
        let expected_mime = source.mime.clone();
        {
            let Some(buf) = weak.upgrade() else {
                return Ok(());
            };
            let mut state = buf.state.lock().unwrap();
            let Some(job) = state.jobs.iter_mut().find(|job| job.id == id) else {
                return Ok(());
            };
            job.end = extent.end;
            if let Some(meta) = &state.meta {
                if meta.total != extent.total
                    || meta.validator != source.validator
                    || meta.mime != source.mime
                {
                    crate::diag_log::warn(
                        "proxy",
                        &format!(
                            "upstream meta mismatch total_eq={} validator_eq={} mime_eq={}",
                            meta.total == extent.total,
                            meta.validator == source.validator,
                            meta.mime == source.mime
                        ),
                    );
                    return Err(502);
                }
            } else {
                let limit = state.limit;
                state.disk.reserve(extent.total, limit)?;
                state.alternate = None;
                state.meta = Some(Metadata {
                    total: extent.total,
                    mime: source.mime,
                    validator: source.validator,
                });
            }
        }
        let mut data = [0u8; 16384];
        let mut pos = extent.start;
        let mut mid_retries = 0u8;
        while pos < extent.end {
            let count = match source.body.read(&mut data) {
                Ok(n) if n > 0 && (n as u64) <= extent.end - pos => n,
                _ if pos > extent.start && mid_retries < 2 => {
                    mid_retries += 1;
                    crate::diag_log::warn(
                        "proxy",
                        &format!(
                            "mid-body read interrupted pos={pos}/{} retry={mid_retries}",
                            extent.end
                        ),
                    );
                    let boundary = {
                        let Some(buf) = weak.upgrade() else {
                            return Ok(());
                        };
                        let state = buf.state.lock().unwrap();
                        if state.limit == 0 || !state.jobs.iter().any(|job| job.id == id) {
                            return Ok(());
                        }
                        state
                            .disk
                            .next_start(pos)
                            .unwrap_or(extent.end)
                            .min(extent.end)
                    };
                    if pos >= boundary {
                        return Ok(());
                    }
                    #[cfg(not(test))]
                    std::thread::sleep(Duration::from_millis(if mid_retries == 1 { 150 } else { 400 }));
                    let next = fetch(
                        url,
                        Range {
                            start: pos,
                            end: range.end,
                        },
                    )
                    .map_err(|_| 502u16)?;
                    if next.extent.start != pos
                        || next.extent.total != extent.total
                        || next.extent.end <= pos
                        || next.validator != expected_validator
                        || next.mime != expected_mime
                    {
                        return Err(502);
                    }
                    if next.extent.end < extent.end {
                        extent.end = next.extent.end.min(boundary);
                        if let Some(buf) = weak.upgrade() {
                            let mut state = buf.state.lock().unwrap();
                            if let Some(job) = state.jobs.iter_mut().find(|job| job.id == id) {
                                job.end = extent.end;
                            }
                        }
                    }
                    source = next;
                    continue;
                }
                _ => return Err(502),
            };
            let Some(buf) = weak.upgrade() else {
                return Ok(());
            };
            let mut state = buf.state.lock().unwrap();
            let Some(index) = state.jobs.iter().position(|job| job.id == id) else {
                return Ok(());
            };
            // Встречный диапазон уже загружен другим запросом перемотки.
            let boundary = state
                .disk
                .next_start(pos)
                .unwrap_or(extent.end)
                .min(extent.end);
            let take = count.min((boundary - pos) as usize);
            if take == 0 {
                break;
            }
            state.disk.write(pos, &data[..take]).map_err(|_| 503u16)?;
            pos += take as u64;
            state.jobs[index].cursor = pos;
            state.jobs[index].prime = None;
            buf.ready.notify_all();
            if take < count {
                break;
            }
        }
        Ok(())
    }

    pub fn read(self: &Arc<Self>, pos: u64, out: &mut [u8]) -> Result<usize, u16> {
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut state = self.state.lock().unwrap();
        loop {
            if state.limit == 0 {
                return Err(409);
            }
            if state.meta.as_ref().is_some_and(|m| pos >= m.total) {
                return Err(416);
            }
            if pos >= MAX_TRACK {
                return Err(502);
            }
            let n = state.disk.read(pos, out).map_err(|_| 503u16)?;
            if n > 0 {
                return Ok(n);
            }
            if let Some(index) = state.errors.iter().position(|&(at, _)| at == pos) {
                return Err(state.errors.remove(index).unwrap().1);
            }
            let now = Instant::now();
            if now >= deadline {
                if state.limit != STANDBY {
                    crate::diag_log::warn(
                        "proxy",
                        &format!("buffer read timeout pos={pos} standby=false"),
                    );
                }
                return Err(if state.limit == STANDBY { 409 } else { 504 });
            }
            let mut wake = deadline;
            let mut waiting = false;
            if let Some(index) = state
                .jobs
                .iter()
                .position(|job| job.cursor == pos && job.end > pos)
            {
                let job = &state.jobs[index];
                if let Some(t) = job.prime {
                    wake = wake.min(t + WAIT_PRIME);
                }
                if wake <= now {
                    state.jobs.swap_remove(index);
                    wake = deadline;
                } else {
                    waiting = true;
                }
            }
            if !waiting {
                if state.limited {
                    return Err(429);
                }
                match self.open(&mut state, pos, false) {
                    // Подготовленный декодер мог исчерпать лимит до активации.
                    Err(409) if state.limit == STANDBY => (),
                    result => result?,
                }
            }
            state = self
                .ready
                .wait_timeout(state, wake.saturating_duration_since(now))
                .unwrap()
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_standby_waits_for_activation_without_expiring_the_url() {
        let buffer = Buffer::new(String::new(), |_, _| unreachable!(), None).unwrap();
        buffer.standby();
        let mut state = buffer.state.lock().unwrap();
        for id in 1..=4 {
            state.jobs.push(Opening {
                id,
                cursor: id * 1024,
                end: id * 1024 + 128,
                prime: None,
            });
        }
        assert_eq!(buffer.open(&mut state, 0, false), Err(409));
        drop(state);
        buffer.activate();
        assert_eq!(buffer.read(0, &mut [0u8; 1]), Err(503));
    }

    #[test]
    fn mid_body_disconnect_resumes_seamlessly_from_last_byte() {
        use std::sync::atomic::AtomicUsize;

        struct DropAfterFour {
            bytes: &'static [u8],
            pos: usize,
        }
        impl Read for DropAfterFour {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.pos >= 4 {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "simulated drop",
                    ));
                }
                let take = out.len().min(4 - self.pos);
                out[..take].copy_from_slice(&self.bytes[self.pos..self.pos + take]);
                self.pos += take;
                Ok(take)
            }
        }

        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn fetch(_: &str, range: Range) -> Result<super::super::upstream::Source, u16> {
            const DATA: &[u8] = b"0123456789";
            let call = CALLS.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                assert_eq!(range.start, 0);
                Ok(super::super::upstream::Source {
                    extent: super::super::ranges::Extent {
                        start: 0,
                        end: DATA.len() as u64,
                        total: DATA.len() as u64,
                    },
                    mime: "audio/mp4".into(),
                    validator: Some("\"v1\"".into()),
                    body: Box::new(DropAfterFour { bytes: DATA, pos: 0 }),
                })
            } else {
                assert_eq!(range.start, 4);
                let tail = DATA[4..].to_vec();
                Ok(super::super::upstream::Source {
                    extent: super::super::ranges::Extent {
                        start: 4,
                        end: DATA.len() as u64,
                        total: DATA.len() as u64,
                    },
                    mime: "audio/mp4".into(),
                    validator: Some("\"v1\"".into()),
                    body: Box::new(io::Cursor::new(tail)),
                })
            }
        }

        let buffer = Buffer::new("resume-test".into(), fetch, None).unwrap();
        let mut collected = Vec::new();
        let mut chunk = [0u8; 4];
        while collected.len() < 10 {
            let n = buffer.read(collected.len() as u64, &mut chunk).unwrap();
            collected.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(&collected, b"0123456789");
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    }
}
