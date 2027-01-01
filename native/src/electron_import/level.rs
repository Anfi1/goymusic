use indexmap::IndexMap;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const TABLE_MAGIC: [u8; 8] = [0x57, 0xfb, 0x80, 0x8b, 0x24, 0x75, 0x47, 0xdb];
const LOG_BLOCK: usize = 32 * 1024;
const MAX_BLOCK: usize = 32 * 1024 * 1024;
const MAX_KEY: usize = 1024 * 1024;
const MAX_DB: usize = 256 * 1024 * 1024;
const MAX_FILES: usize = 32_768;
const MAX_SEQ: u64 = u64::MAX >> 8;

type Result<T> = std::result::Result<T, String>;
type Check<'a> = &'a dyn Fn() -> Result<()>;

fn invalid(what: &str) -> String {
    format!("Invalid LevelDB snapshot: {what}")
}

fn io_error(error: io::Error) -> String {
    invalid(&format!("I/O error ({})", error.kind()))
}

fn take<'a>(src: &mut &'a [u8], size: usize) -> Result<&'a [u8]> {
    if size > src.len() {
        return Err(invalid("truncated field"));
    }
    let (value, rest) = src.split_at(size);
    *src = rest;
    Ok(value)
}

fn varint(src: &mut &[u8]) -> Result<u64> {
    let mut result = 0;
    for shift in (0..64).step_by(7) {
        let byte = take(src, 1)?[0];
        if shift == 63 && byte > 1 {
            return Err(invalid("varint overflow"));
        }
        result |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
    }
    Err(invalid("varint overflow"))
}

fn size(src: &mut &[u8]) -> Result<usize> {
    usize::try_from(varint(src)?).map_err(|_| invalid("size overflow"))
}

fn field<'a>(src: &mut &'a [u8]) -> Result<&'a [u8]> {
    let length = size(src)?;
    take(src, length)
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ (0x82f63b78 & 0u32.wrapping_sub(crc & 1));
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

fn masked_crc(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for part in parts {
        for &byte in *part {
            crc = (crc >> 8) ^ CRC_TABLE[((crc as u8) ^ byte) as usize];
        }
    }
    (!crc).rotate_right(15).wrapping_add(0xa282ead8)
}

fn log_records(
    file: File,
    check: Check<'_>,
    mut record: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut file = io::BufReader::new(file);
    let mut fragment: Option<Vec<u8>> = None;
    let mut buffer = [0u8; LOG_BLOCK];
    loop {
        check()?;
        let mut filled = 0;
        while filled < buffer.len() {
            let count = file.read(&mut buffer[filled..]).map_err(io_error)?;
            if count == 0 {
                break;
            }
            filled += count;
        }
        let mut block = &buffer[..filled];
        while block.len() >= 7 {
            check()?;
            let header = take(&mut block, 7)?;
            let length = u16::from_le_bytes([header[4], header[5]]) as usize;
            let kind = header[6];
            if kind == 0 && length == 0 {
                fragment = None;
                break;
            }
            if length > block.len() && filled < LOG_BLOCK {
                break;
            }
            let payload = take(&mut block, length)?;
            let crc = u32::from_le_bytes(header[..4].try_into().unwrap());
            if crc != masked_crc(&[&[kind], payload]) {
                return Err(invalid("journal checksum"));
            }
            match kind {
                1 => {
                    fragment = None;
                    record(payload)?;
                }
                2 => fragment = Some(payload.to_vec()),
                3 | 4 => {
                    let chain = fragment
                        .as_mut()
                        .ok_or_else(|| invalid("orphan journal fragment"))?;
                    if chain.len() + payload.len() > MAX_BLOCK {
                        return Err(invalid("journal record too large"));
                    }
                    chain.extend_from_slice(payload);
                    if kind == 4 {
                        record(&fragment.take().unwrap())?;
                    }
                }
                _ => return Err(invalid("journal record type")),
            }
        }
        if filled < LOG_BLOCK {
            return Ok(());
        }
    }
}

#[derive(Default)]
struct Manifest {
    tables: BTreeSet<u64>,
    log: u64,
    prev_log: u64,
}

impl Manifest {
    fn apply(&mut self, mut edit: &[u8], check: Check<'_>) -> Result<()> {
        let mut deleted = BTreeSet::new();
        let mut added = BTreeSet::new();
        while !edit.is_empty() {
            check()?;
            let tag = varint(&mut edit)?;
            match tag {
                1 => {
                    field(&mut edit)?;
                }
                2 => self.log = varint(&mut edit)?,
                3 | 4 => {
                    varint(&mut edit)?;
                }
                5 => {
                    varint(&mut edit)?;
                    field(&mut edit)?;
                }
                6 | 7 => {
                    varint(&mut edit)?;
                    let number = varint(&mut edit)?;
                    if tag == 6 {
                        deleted.insert(number);
                    } else {
                        varint(&mut edit)?;
                        field(&mut edit)?;
                        field(&mut edit)?;
                        added.insert(number);
                    }
                }
                9 => self.prev_log = varint(&mut edit)?,
                _ => return Err(invalid("unsupported manifest tag")),
            }
            if deleted.len() + added.len() > MAX_FILES {
                return Err(invalid("too many manifest entries"));
            }
        }
        self.tables.retain(|number| !deleted.contains(number));
        self.tables.extend(added);
        if self.tables.len() > MAX_FILES {
            return Err(invalid("too many live tables"));
        }
        Ok(())
    }
}

fn read_manifest(dir: &Path, check: Check<'_>) -> Result<Option<Manifest>> {
    let current = match File::open(dir.join("CURRENT")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    let mut name = String::new();
    current
        .take(100)
        .read_to_string(&mut name)
        .map_err(io_error)?;
    let name = name.trim();
    let valid = name.strip_prefix("MANIFEST-").is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    });
    if !valid || name.len() > 40 {
        return Err(invalid("manifest filename"));
    }
    let mut manifest = Manifest::default();
    let mut saw_edit = false;
    log_records(
        File::open(dir.join(name)).map_err(io_error)?,
        check,
        |edit| {
            manifest.apply(edit, check)?;
            saw_edit = true;
            Ok(())
        },
    )?;
    if !saw_edit {
        return Err(invalid("empty manifest"));
    }
    Ok(Some(manifest))
}

fn read_block(
    file: &mut File,
    data_end: u64,
    mut handle: &[u8],
    check: Check<'_>,
) -> Result<Vec<u8>> {
    check()?;
    let offset = varint(&mut handle)?;
    let size = size(&mut handle)?;
    if size > MAX_BLOCK
        || offset
            .checked_add(size as u64 + 5)
            .is_none_or(|end| end > data_end)
    {
        return Err(invalid("table block bounds"));
    }
    let mut block = vec![0; size + 5];
    file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
    file.read_exact(&mut block).map_err(io_error)?;
    let crc = u32::from_le_bytes(block[size + 1..].try_into().unwrap());
    if crc != masked_crc(&[&block[..size + 1]]) {
        return Err(invalid("table block checksum"));
    }
    let compression = block[size];
    block.truncate(size);
    match compression {
        0 => Ok(block),
        1 => super::snappy(&block, MAX_BLOCK).ok_or_else(|| invalid("Snappy block")),
        _ => Err(invalid("table block compression")),
    }
}

fn block_entries(
    block: &[u8],
    check: Check<'_>,
    mut entry: impl FnMut(&[u8], &[u8]) -> Result<()>,
) -> Result<()> {
    let Some((count, count_bytes)) = block.len().checked_sub(4).map(|pos| block.split_at(pos))
    else {
        return Err(invalid("table restart count"));
    };
    let restarts = u32::from_le_bytes(count_bytes.try_into().unwrap()) as usize;
    let entries_end = restarts
        .checked_mul(4)
        .and_then(|bytes| count.len().checked_sub(bytes))
        .ok_or_else(|| invalid("table restart bounds"))?;
    let (mut entries, offsets) = count.split_at(entries_end);
    let mut offsets = offsets
        .chunks_exact(4)
        .map(|raw| u32::from_le_bytes(raw.try_into().unwrap()) as usize)
        .peekable();
    if offsets.peek().copied() != Some(0) {
        return Err(invalid("missing first table restart"));
    }
    if entries.is_empty() && restarts == 1 {
        return Ok(());
    }
    let mut key = Vec::new();
    while !entries.is_empty() {
        check()?;
        let position = entries_end - entries.len();
        let shared = size(&mut entries)?;
        let suffix = size(&mut entries)?;
        let length = size(&mut entries)?;
        if offsets.peek().is_some_and(|&offset| offset <= position) {
            if offsets.next() != Some(position) || shared != 0 {
                return Err(invalid("invalid table restart"));
            }
        }
        if shared > key.len() || shared.checked_add(suffix).is_none_or(|n| n > MAX_KEY) {
            return Err(invalid("table key length"));
        }
        key.truncate(shared);
        key.extend_from_slice(take(&mut entries, suffix)?);
        entry(&key, take(&mut entries, length)?)?;
    }
    if offsets.next().is_some() {
        return Err(invalid("unused table restarts"));
    }
    Ok(())
}

fn table(mut file: File, latest: &mut Latest<'_>, check: Check<'_>) -> Result<()> {
    let end = file
        .metadata()
        .map_err(io_error)?
        .len()
        .checked_sub(48)
        .ok_or_else(|| invalid("short table footer"))?;
    let mut footer = [0; 48];
    file.seek(SeekFrom::Start(end)).map_err(io_error)?;
    file.read_exact(&mut footer).map_err(io_error)?;
    if footer[40..] != TABLE_MAGIC {
        return Err(invalid("table magic"));
    }
    let mut handles = &footer[..40];
    varint(&mut handles)?;
    varint(&mut handles)?;
    let index = read_block(&mut file, end, handles, check)?;
    block_entries(&index, check, |_, handle| {
        let data = read_block(&mut file, end, handle, check)?;
        block_entries(&data, check, |internal, value| {
            let offset = internal
                .len()
                .checked_sub(8)
                .ok_or_else(|| invalid("short internal key"))?;
            let (key, trailer) = internal.split_at(offset);
            let trailer = u64::from_le_bytes(trailer.try_into().unwrap());
            latest.apply(key, trailer >> 8, trailer as u8, value)
        })
    })
}

fn batch(mut record: &[u8], latest: &mut Latest<'_>, check: Check<'_>) -> Result<()> {
    let start = u64::from_le_bytes(take(&mut record, 8)?.try_into().unwrap());
    let count = u32::from_le_bytes(take(&mut record, 4)?.try_into().unwrap());
    if count as usize > record.len() / 2 {
        return Err(invalid("journal batch count"));
    }
    for index in 0..count {
        check()?;
        let kind = take(&mut record, 1)?[0];
        let key = field(&mut record)?;
        let value = if kind == 1 { field(&mut record)? } else { &[] };
        let seq = start
            .checked_add(u64::from(index))
            .ok_or_else(|| invalid("sequence overflow"))?;
        latest.apply(key, seq, kind, value)?;
    }
    if !record.is_empty() {
        return Err(invalid("extra journal batch bytes"));
    }
    Ok(())
}

struct Latest<'a> {
    data: IndexMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
    bytes: usize,
    accept: &'a dyn Fn(&[u8]) -> bool,
}

fn metadata_key(key: &[u8]) -> bool {
    let Some((&header, key)) = key.split_first() else {
        return false;
    };
    let db_len = usize::from(header >> 5) + 1;
    let store_len = usize::from((header >> 2) & 7) + 1;
    let index_len = usize::from(header & 3) + 1;
    if key.len() < db_len + store_len + index_len {
        return false;
    }
    let (db, rest) = key.split_at(db_len);
    let (store, rest) = rest.split_at(store_len);
    let (index, suffix) = rest.split_at(index_len);
    let db = db.iter().any(|&byte| byte != 0);
    let store = store.iter().any(|&byte| byte != 0);
    !store
        && index.iter().all(|&byte| byte == 0)
        && suffix.first().copied() == Some(if db { 50 } else { 201 })
}

impl Latest<'_> {
    fn apply(&mut self, key: &[u8], seq: u64, kind: u8, value: &[u8]) -> Result<()> {
        if key.len() > MAX_KEY || seq > MAX_SEQ || kind > 1 || (kind == 0 && !value.is_empty()) {
            return Err(invalid("internal entry"));
        }
        if !(self.accept)(key) {
            return Ok(());
        }
        let old_size = match self.data.get(key) {
            Some((previous, _)) if seq < *previous => return Ok(()),
            Some((_, value)) => value.as_ref().map_or(0, Vec::len),
            None => {
                self.bytes += key.len() + 128;
                0
            }
        };
        self.bytes = self.bytes - old_size + value.len();
        if self.bytes > MAX_DB {
            return Err(invalid("live data limit"));
        }
        self.data
            .insert(key.to_vec(), (seq, (kind == 1).then(|| value.to_vec())));
        Ok(())
    }
}

fn live_files(dir: &Path, check: Check<'_>) -> Result<Vec<(PathBuf, bool)>> {
    check()?;
    let manifest = read_manifest(dir, check)?;
    let mut files = Vec::new();
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(dir).map_err(io_error)? {
        check()?;
        let entry = entry.map_err(io_error)?;
        let Some(manifest) = &manifest else {
            return Err(invalid("missing CURRENT"));
        };
        let name = entry.file_name();
        let Some((number, extension)) = name.to_str().and_then(|s| s.split_once('.')) else {
            continue;
        };
        let Ok(number) = number.parse::<u64>() else {
            continue;
        };
        let is_table =
            extension.eq_ignore_ascii_case("ldb") || extension.eq_ignore_ascii_case("sst");
        let is_log = extension.eq_ignore_ascii_case("log");
        if !(is_table || is_log) || !entry.file_type().map_err(io_error)?.is_file() {
            continue;
        }
        if is_table && !manifest.tables.contains(&number) {
            continue;
        }
        if is_log && number < manifest.log && number != manifest.prev_log {
            continue;
        }
        if is_table {
            found.insert(number);
        }
        files.push((entry.path(), is_log));
        if files.len() > MAX_FILES {
            return Err(invalid("too many database files"));
        }
    }
    if manifest.is_some_and(|manifest| manifest.tables != found) {
        return Err(invalid("missing live table"));
    }
    files.sort_unstable();
    Ok(files)
}

fn read_pass(
    files: &[(PathBuf, bool)],
    check: Check<'_>,
    accept: &dyn Fn(&[u8]) -> bool,
) -> Result<IndexMap<Vec<u8>, Vec<u8>>> {
    let mut latest = Latest {
        data: IndexMap::new(),
        bytes: 0,
        accept,
    };
    for (path, is_log) in files {
        check()?;
        let file = File::open(path).map_err(io_error)?;
        if *is_log {
            log_records(file, check, |record| batch(record, &mut latest, check))?;
        } else {
            table(file, &mut latest, check)?;
        }
    }
    let mut live = IndexMap::new();
    for (key, (_, value)) in latest.data {
        check()?;
        if let Some(value) = value {
            live.insert(key, value);
        }
    }
    Ok(live)
}

pub(super) fn read(dir: &Path, check: Check<'_>) -> Result<IndexMap<Vec<u8>, Vec<u8>>> {
    let files = live_files(dir, check)?;
    let metadata = read_pass(&files, check, &metadata_key)?;
    let stores = super::idb::stores(&metadata, check)?;
    if stores.is_empty() {
        return Ok(metadata);
    }
    drop(metadata);
    // Повторное чтение сохраняет взаимный порядок метаданных и записей.
    read_pass(&files, check, &|key| {
        metadata_key(key)
            || super::idb::store_key(key).is_some_and(|store| stores.contains_key(&store))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_cancel() -> Result<()> {
        Ok(())
    }

    fn put_varint(mut value: u64, out: &mut Vec<u8>) {
        while value >= 128 {
            out.push(value as u8 | 128);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn put_field(value: &[u8], out: &mut Vec<u8>) {
        put_varint(value.len() as u64, out);
        out.extend_from_slice(value);
    }

    fn key(id: u8) -> [u8; 5] {
        [0, 1, 1, 1, id]
    }

    fn journal(kind: u8, data: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&masked_crc(&[&[kind], data]).to_le_bytes());
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.push(kind);
        out.extend_from_slice(data);
    }

    fn write_batch(sequence: u64, values: &[(u8, Option<&[u8]>)]) -> Vec<u8> {
        let mut record = sequence.to_le_bytes().to_vec();
        record.extend_from_slice(&(values.len() as u32).to_le_bytes());
        for &(id, value) in values {
            record.push(u8::from(value.is_some()));
            put_field(&key(id), &mut record);
            if let Some(value) = value {
                put_field(value, &mut record);
            }
        }
        record
    }

    fn add_table(out: &mut Vec<u8>, number: u8) {
        out.extend_from_slice(&[7, 0, number, 40, 0, 0]);
    }

    fn block(entries: &[(usize, &[u8], &[u8])]) -> Vec<u8> {
        let mut data = Vec::new();
        for &(shared, suffix, value) in entries {
            put_varint(shared as u64, &mut data);
            put_varint(suffix.len() as u64, &mut data);
            put_varint(value.len() as u64, &mut data);
            data.extend_from_slice(suffix);
            data.extend_from_slice(value);
        }
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data
    }

    fn table_block(data: &[u8], compressed: bool, out: &mut Vec<u8>) -> Vec<u8> {
        let offset = out.len();
        if compressed {
            out.extend(snap::raw::Encoder::new().compress_vec(data).unwrap());
        } else {
            out.extend_from_slice(data);
        }
        let mut handle = Vec::new();
        put_varint(offset as u64, &mut handle);
        put_varint((out.len() - offset) as u64, &mut handle);
        out.push(u8::from(compressed));
        let crc = masked_crc(&[&out[offset..]]);
        out.extend_from_slice(&crc.to_le_bytes());
        handle
    }

    fn sample_table() -> Vec<u8> {
        let mut first = key(1).to_vec();
        first.extend_from_slice(&((5u64 << 8) | 1).to_le_bytes());
        let mut second = vec![2];
        second.extend_from_slice(&((4u64 << 8) | 1).to_le_bytes());
        let mut table = Vec::new();
        let data = table_block(
            &block(&[(0, &first, b"table"), (4, &second, b"delete")]),
            true,
            &mut table,
        );
        let index = table_block(&block(&[(0, &first, &data)]), false, &mut table);
        let mut footer = vec![0, 0];
        footer.extend(index);
        footer.resize(40, 0);
        footer.extend(TABLE_MAGIC);
        table.extend(footer);
        table
    }

    #[test]
    fn imports_live_snappy_tables_previous_log_and_fragmented_batch() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        fs::write(dir.join("CURRENT"), "MANIFEST-000007\n").unwrap();
        let mut manifest = vec![2, 8, 9, 6];
        add_table(&mut manifest, 3);
        add_table(&mut manifest, 4);
        let mut bytes = Vec::new();
        journal(1, &manifest, &mut bytes);
        journal(1, &[6, 0, 3], &mut bytes);
        fs::write(dir.join("MANIFEST-000007"), bytes).unwrap();
        fs::write(dir.join("000003.ldb"), b"obsolete table").unwrap();
        fs::write(dir.join("000004.ldb"), sample_table()).unwrap();
        fs::write(dir.join("000005.log"), b"obsolete log").unwrap();

        let mut previous = Vec::new();
        journal(
            1,
            &write_batch(2, &[(1, Some(b"old")), (3, Some(b"previous"))]),
            &mut previous,
        );
        fs::write(dir.join("000006.log"), previous).unwrap();
        let value = vec![42; LOG_BLOCK * 2];
        let batch = write_batch(8, &[(2, None), (4, Some(&value))]);
        let split = LOG_BLOCK - 7;
        let mut log = Vec::new();
        journal(2, &batch[..split], &mut log);
        journal(3, &batch[split..split * 2], &mut log);
        journal(4, &batch[split * 2..], &mut log);
        log.extend_from_slice(&[0x01, 0x02, 0x03]);
        fs::write(dir.join("000008.log"), log).unwrap();

        let files = live_files(dir, &no_cancel).unwrap();
        let live = read_pass(&files, &no_cancel, &|_| true).unwrap();
        assert_eq!(live.len(), 3);
        assert_eq!(live[&key(1).to_vec()], b"table");
        assert_eq!(live[&key(3).to_vec()], b"previous");
        assert_eq!(live[&key(4).to_vec()], value);
    }

    #[test]
    fn rejects_corruption_and_manifest_path_escape() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        assert!(varint(&mut &[0xff; 10][..]).is_err());
        assert!(block_entries(&[0, 0, 0, 0], &no_cancel, |_, _| Ok(())).is_err());
        let mut data = sample_table();
        data[4] ^= 0x80;
        fs::write(dir.join("000001.sst"), data).unwrap();
        assert_eq!(
            read(dir, &no_cancel).unwrap_err(),
            invalid("missing CURRENT")
        );
        fs::write(dir.join("CURRENT"), "MANIFEST-000007\n").unwrap();
        let mut manifest = Vec::new();
        add_table(&mut manifest, 1);
        let mut journal_bytes = Vec::new();
        journal(1, &manifest, &mut journal_bytes);
        fs::write(dir.join("MANIFEST-000007"), journal_bytes).unwrap();
        assert_eq!(
            read(dir, &no_cancel).unwrap_err(),
            invalid("table block checksum")
        );
        fs::write(dir.join("CURRENT"), "../MANIFEST-000001\n").unwrap();
        assert_eq!(
            read(dir, &no_cancel).unwrap_err(),
            invalid("manifest filename")
        );
        assert_eq!(
            read(dir, &|| Err("cancelled".into())).unwrap_err(),
            "cancelled"
        );
    }

    #[test]
    fn filters_to_metadata_and_preserves_first_insertion_order() {
        assert!(metadata_key(&[0, 0, 0, 0, 201]));
        assert!(metadata_key(&[0, 4, 0, 0, 50]));
        assert!(!metadata_key(&[0, 4, 3, 1, 1]));
        assert!(!metadata_key(&[0, 4, 0, 0, 52]));
        let mut latest = Latest {
            data: IndexMap::new(),
            bytes: 0,
            accept: &|_| true,
        };
        latest.apply(b"z", 1, 1, b"old").unwrap();
        latest.apply(b"a", 2, 1, b"second").unwrap();
        latest.apply(b"z", 3, 0, b"").unwrap();
        latest.apply(b"z", 4, 1, b"new").unwrap();
        assert_eq!(latest.data.get_index(0).unwrap().0.as_slice(), b"z");
        assert_eq!(latest.data.get_index(1).unwrap().0.as_slice(), b"a");
    }

    #[test]
    fn resolves_stores_from_later_metadata_and_skips_other_rows() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        fs::write(dir.join("CURRENT"), "MANIFEST-000007\n").unwrap();
        let mut bytes = Vec::new();
        journal(1, &[2, 8], &mut bytes);
        fs::write(dir.join("MANIFEST-000007"), bytes).unwrap();
        let utf16 = |name: &str| {
            name.encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>()
        };
        let name = "goymusic-tracks";
        let mut db_meta = vec![0, 0, 0, 0, 201, 0, name.len() as u8];
        db_meta.extend(utf16(name));
        let store_meta = vec![0, 1, 0, 0, 50, 1, 0];
        let row = key(1).to_vec();
        let mut batch = 1u64.to_le_bytes().to_vec();
        batch.extend_from_slice(&5u32.to_le_bytes());
        for (key, value) in [
            (row.as_slice(), b"keep".as_slice()),
            (&[0, 1, 2, 1, 1], b"skip store"),
            (&[0, 1, 1, 2, 1], b"skip index"),
            (&db_meta, &[1]),
            (&store_meta, &utf16("tracks")),
        ] {
            batch.push(1);
            put_field(key, &mut batch);
            put_field(value, &mut batch);
        }
        let mut bytes = Vec::new();
        journal(1, &batch, &mut bytes);
        fs::write(dir.join("000008.log"), bytes).unwrap();
        let live = read(dir, &no_cancel).unwrap();
        assert_eq!(
            live.into_keys().collect::<Vec<_>>(),
            [row, db_meta, store_meta]
        );
    }
}
