use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

const MAX_BYTES: u64 = 256 * 1024 * 1024;
const PREFIX_BYTES: usize = 32 * 1024;

// Все сегменты одного HLS-потока делят один временный файл. Отдельный диапазон
// резервируется по Content-Length при первом ответе для каждого ресурса.
pub(super) struct Pool(Mutex<(File, u64)>);

impl Pool {
    pub fn new() -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self(Mutex::new((tempfile::tempfile()?, 0)))))
    }
    pub fn extent(&self) -> u64 {
        self.0.lock().unwrap().1
    }
}

enum Backing {
    Prefix(Vec<u8>),
    File(File),
    Pooled(Arc<Pool>, Option<(u64, u64)>),
}

pub(super) struct Disk {
    file: Backing,
    // Непересекающиеся полуоткрытые диапазоны. Соседние записи объединяются.
    ranges: BTreeMap<u64, u64>,
    cached_bytes: u64,
}

impl Disk {
    pub fn new() -> io::Result<Self> {
        // Первые блоки и запрос к серверу не ждут создания файла под общей блокировкой.
        // HLS по-прежнему выделяет один файл на весь поток, без буфера на каждый сегмент.
        let mut prefix = Vec::new();
        prefix
            .try_reserve_exact(PREFIX_BYTES)
            .map_err(io::Error::other)?;
        Ok(Self {
            file: Backing::Prefix(prefix),
            ranges: BTreeMap::new(),
            cached_bytes: 0,
        })
    }

    pub fn pooled(pool: Arc<Pool>) -> Self {
        Self {
            file: Backing::Pooled(pool, None),
            ranges: BTreeMap::new(),
            cached_bytes: 0,
        }
    }

    pub fn reserve(&mut self, total: u64, limit: u64) -> Result<(), u16> {
        if let Backing::Pooled(pool, base @ None) = &mut self.file {
            let mut store = pool.0.lock().unwrap();
            let start = store.1;
            let end = start
                .checked_add(total)
                .filter(|v| *v <= MAX_BYTES)
                .ok_or(503u16)?;
            if end > limit {
                return Err(409);
            }
            store.1 = end;
            *base = Some((start, total));
        }
        Ok(())
    }

    fn access(
        &mut self,
        pos: u64,
        len: u64,
        op: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        match &mut self.file {
            Backing::File(file) => {
                file.seek(SeekFrom::Start(pos))?;
                op(file)
            }
            Backing::Pooled(pool, Some((base, total))) if pos <= *total && len <= *total - pos => {
                let mut store = pool.0.lock().unwrap();
                store.0.seek(SeekFrom::Start(*base + pos))?;
                op(&mut store.0)
            }
            _ => Err(io::Error::other("Invalid HLS segment offset")),
        }
    }

    pub fn write(&mut self, pos: u64, bytes: &[u8]) -> io::Result<()> {
        let Some(mut end) = pos
            .checked_add(bytes.len() as u64)
            .filter(|end| *end <= MAX_BYTES)
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cache range exceeds 256 MiB",
            ));
        };
        if bytes.is_empty() {
            return Ok(());
        }

        if let Backing::Prefix(prefix) = &mut self.file {
            if end <= PREFIX_BYTES as u64 {
                prefix.resize(prefix.len().max(end as usize), 0);
                prefix[pos as usize..end as usize].copy_from_slice(bytes);
            } else {
                let mut file = tempfile::tempfile()?;
                file.write_all(prefix)?;
                if pos != prefix.len() as u64 {
                    file.seek(SeekFrom::Start(pos))?;
                }
                file.write_all(bytes)?;
                self.file = Backing::File(file);
            }
        } else {
            self.access(pos, bytes.len() as u64, |file| file.write_all(bytes))?;
        }

        let mut start = pos;
        if let Some((&previous, &previous_end)) = self.ranges.range(..=pos).next_back() {
            if previous_end >= pos {
                start = previous;
                end = end.max(previous_end);
                self.ranges.remove(&previous);
                self.cached_bytes -= previous_end - previous;
            }
        }
        while let Some((&next, &next_end)) = self.ranges.range(start..=end).next() {
            self.ranges.remove(&next);
            self.cached_bytes -= next_end - next;
            end = end.max(next_end);
        }
        self.ranges.insert(start, end);
        self.cached_bytes += end - start;
        Ok(())
    }

    pub fn read(&mut self, pos: u64, out: &mut [u8]) -> io::Result<usize> {
        let Some((_, &end)) = self.ranges.range(..=pos).next_back() else {
            return Ok(0);
        };
        let count = end.saturating_sub(pos).min(out.len() as u64) as usize;
        if count == 0 {
            return Ok(0);
        }
        if let Backing::Prefix(prefix) = &self.file {
            let start = pos as usize;
            out[..count].copy_from_slice(&prefix[start..start + count]);
        } else {
            self.access(pos, count as u64, |file| file.read_exact(&mut out[..count]))?;
        }
        Ok(count)
    }

    pub fn next_start(&self, pos: u64) -> Option<u64> {
        if self
            .ranges
            .range(..=pos)
            .next_back()
            .is_some_and(|(_, &end)| pos < end)
        {
            return Some(pos);
        }
        self.ranges.range(pos..).next().map(|(&start, _)| start)
    }

    pub fn retain_prefix(&mut self, limit: u64) -> io::Result<()> {
        match &mut self.file {
            Backing::Prefix(v) => v.truncate(limit.min(PREFIX_BYTES as u64) as usize),
            Backing::File(file) => {
                if file.metadata()?.len() > limit {
                    file.set_len(limit)?;
                }
            }
            Backing::Pooled(..) => return Ok(()),
        }
        self.ranges.retain(|&start, end| {
            *end = (*end).min(limit);
            start < limit
        });
        self.cached_bytes = self.ranges.iter().map(|(&start, &end)| end - start).sum();
        Ok(())
    }

    pub fn extent(&self) -> u64 {
        self.ranges.values().next_back().copied().unwrap_or(0)
    }

    pub fn cached_bytes(&self) -> u64 {
        self.cached_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backing_len(disk: &Disk) -> u64 {
        match &disk.file {
            Backing::File(file) => file.metadata().unwrap().len(),
            Backing::Prefix(bytes) => bytes.len() as u64,
            _ => panic!("standalone storage expected"),
        }
    }

    #[test]
    fn small_ranges_avoid_disk_and_crossing_the_limit_keeps_holes_and_overlaps() {
        let mut disk = Disk::new().unwrap();
        let boundary = PREFIX_BYTES as u64;
        disk.write(0, b"start").unwrap();
        disk.write(boundary - 4, b"ABCD").unwrap();
        assert!(matches!(&disk.file, Backing::Prefix(v) if v.len() == PREFIX_BYTES));
        disk.write(boundary - 2, b"cdEF").unwrap();
        assert!(matches!(&disk.file, Backing::File(_)));
        assert_eq!(disk.cached_bytes(), 11);
        let mut buf = [0; 6];
        assert_eq!(disk.read(5, &mut buf).unwrap(), 0);
        assert_eq!(disk.read(boundary - 4, &mut buf).unwrap(), 6);
        assert_eq!(&buf, b"ABcdEF");
        disk.retain_prefix(5).unwrap();
        assert_eq!(backing_len(&disk), 5);
        assert_eq!(disk.read(0, &mut buf).unwrap(), 5);
        assert_eq!(&buf[..5], b"start");
        assert_eq!(disk.next_start(5), None);
    }

    #[test]
    fn segments_share_storage_without_crossing_boundaries() {
        let pool = Pool::new().unwrap();
        let mut a = Disk::pooled(pool.clone());
        let mut b = Disk::pooled(pool.clone());
        assert!(a.write(0, b"bad").is_err());
        a.reserve(5, MAX_BYTES).unwrap();
        assert_eq!(b.reserve(3, 7), Err(409));
        assert_eq!(pool.extent(), 5);
        b.reserve(3, MAX_BYTES).unwrap();
        b.write(0, b"xyz").unwrap();
        a.write(3, b"ab").unwrap();
        assert!(a.write(4, b"zz").is_err());
        let mut out = [0; 5];
        assert_eq!(a.read(3, &mut out).unwrap(), 2);
        assert_eq!(&out[..2], b"ab");
        assert_eq!(b.read(0, &mut out).unwrap(), 3);
        assert_eq!(&out[..3], b"xyz");
        assert_eq!(pool.extent(), 8);
        assert!(Disk::pooled(pool).reserve(MAX_BYTES, MAX_BYTES).is_err());
    }

    #[test]
    fn reads_only_written_bytes_after_a_seek() {
        let mut disk = Disk::new().unwrap();
        let later = 8 * 1024 * 1024;
        disk.write(1, b"ab").unwrap();
        disk.write(later, b"cd").unwrap();
        assert_eq!(disk.extent(), later + 2);
        assert_eq!(disk.cached_bytes(), 4);

        let mut output = [0; 8];
        assert_eq!(disk.read(0, &mut output).unwrap(), 0);
        assert_eq!(disk.next_start(0), Some(1));
        assert_eq!(disk.next_start(2), Some(2));
        assert_eq!(disk.read(1, &mut output).unwrap(), 2);
        assert_eq!(&output[..2], b"ab");
        assert_eq!(disk.read(3, &mut output).unwrap(), 0);
        assert_eq!(disk.next_start(3), Some(later));
        assert_eq!(disk.read(later, &mut output).unwrap(), 2);
        assert_eq!(&output[..2], b"cd");
        assert_eq!(disk.next_start(later + 2), None);
        assert_eq!(disk.cached_bytes(), 4);
    }

    #[test]
    fn merges_adjacent_and_overlapping_writes() {
        let mut disk = Disk::new().unwrap();
        disk.write(0, b"ab").unwrap();
        disk.write(4, b"ef").unwrap();
        disk.write(7, b"h").unwrap();
        disk.write(2, b"cdefg").unwrap();
        disk.write(3, b"DE").unwrap();

        let mut output = [0; 8];
        assert_eq!(disk.cached_bytes(), 8);
        assert_eq!(disk.read(0, &mut output).unwrap(), 8);
        assert_eq!(&output, b"abcDEfgh");
    }

    #[test]
    fn truncation_keeps_only_written_bytes_below_the_limit() {
        let mut disk = Disk::new().unwrap();
        disk.write(2, b"abcd").unwrap();
        disk.write(9, b"ef").unwrap();
        disk.retain_prefix(5).unwrap();
        disk.retain_prefix(100).unwrap();

        let mut output = [0; 8];
        assert_eq!(disk.cached_bytes(), 3);
        assert_eq!(disk.read(2, &mut output).unwrap(), 3);
        assert_eq!(&output[..3], b"abc");
        assert_eq!(disk.next_start(5), None);
        assert_eq!(backing_len(&disk), 5);
        disk.retain_prefix(0).unwrap();
        assert_eq!(disk.cached_bytes(), 0);
        assert_eq!(disk.next_start(0), None);
        assert_eq!(backing_len(&disk), 0);
    }

    #[test]
    fn rejects_writes_past_the_limit_and_ignores_empty_writes() {
        let mut disk = Disk::new().unwrap();
        for pos in [MAX_BYTES - 1, u64::MAX] {
            let error = disk.write(pos, b"ab").unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        disk.write(MAX_BYTES, b"").unwrap();
        assert_eq!(backing_len(&disk), 0);
        assert_eq!(disk.cached_bytes(), 0);
        assert_eq!(disk.next_start(0), None);
    }
}
