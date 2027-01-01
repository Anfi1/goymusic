use std::cell::Cell;
use std::collections::HashMap;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use super::Rows;

const MAX_WIRE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ROW_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMPORT_BYTES: usize = 256 * 1024 * 1024;
const MAX_VALUES: usize = 65_536;
const MAX_DEPTH: usize = 64;
const ROW_LIMIT: &str = "Electron IndexedDB row exceeds decoding limit";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Database {
    Tracks,
    History,
    Liked,
    Overrides,
}

const STORES: &[(Database, &str)] = &[
    (Database::Tracks, "tracks"),
    (Database::History, "plays"),
    (Database::Liked, "yt_liked"),
    (Database::Liked, "yandex_liked"),
    (Database::Liked, "sc_liked"),
    (Database::Overrides, "overrides"),
];

#[derive(Clone, Copy)]
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(part)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }

    fn little(&mut self, len: usize) -> Option<u64> {
        let mut bytes = [0; 8];
        bytes.get_mut(..len)?.copy_from_slice(self.take(len)?);
        Some(u64::from_le_bytes(bytes))
    }

    fn varint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            if shift == 63 && byte > 1 {
                return None;
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 128 {
                return Some(value);
            }
        }
        None
    }

    fn len(&mut self) -> Option<usize> {
        self.varint()?.try_into().ok()
    }

    fn utf16be(&mut self) -> Option<&'a [u8]> {
        let len = self.len()?.checked_mul(2)?;
        self.take(len)
    }
}

fn prefix(key: &[u8]) -> Option<(u64, u64, u64, Input<'_>)> {
    let mut input = Input(key);
    let header = usize::from(input.byte()?);
    let db = input.little((header >> 5) + 1)?;
    let store = input.little(((header >> 2) & 7) + 1)?;
    let index = input.little((header & 3) + 1)?;
    Some((db, store, index, input))
}

fn utf16be_eq(bytes: &[u8], name: &str) -> bool {
    bytes.len() == name.len() * 2
        && bytes
            .chunks_exact(2)
            .zip(name.bytes())
            .all(|(pair, ch)| pair == [0, ch])
}

fn database_name(mut key: Input<'_>) -> Option<Database> {
    if key.byte()? != 201 {
        return None;
    }
    key.utf16be()?; // Источник базы не нужен для импорта.
    let name = key.utf16be()?;
    [
        (Database::Tracks, "goymusic-tracks"),
        (Database::History, "goymusic-history"),
        (Database::Liked, "goymusic-liked"),
        (Database::Overrides, "goymusic-overrides"),
    ]
    .into_iter()
    .find(|(_, expected)| utf16be_eq(name, expected))
    .map(|(db, _)| db)
}

fn row_key(mut key: Input<'_>) -> Result<Value, String> {
    Ok(match key.byte() {
        Some(1) => {
            let Some(bytes) = key.utf16be() else {
                return Ok(Value::Null);
            };
            if bytes.len() > 16 * 1024 {
                return Err(ROW_LIMIT.into());
            }
            let string = char::decode_utf16(
                bytes
                    .chunks_exact(2)
                    .map(|p| u16::from_be_bytes([p[0], p[1]])),
            )
            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
            Value::String(string)
        }
        Some(2 | 3) => key
            .little(8)
            .map_or(Value::Null, |v| Value::from(f64::from_bits(v))),
        _ => Value::Null,
    })
}

pub(super) fn store_key(key: &[u8]) -> Option<(u64, u64)> {
    let (db, store, index, _) = prefix(key)?;
    (db != 0 && store != 0 && index == 1).then_some((db, store))
}

pub(super) fn stores(
    kv: &IndexMap<Vec<u8>, Vec<u8>>,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<HashMap<(u64, u64), &'static str>, String> {
    let mut databases = HashMap::new();
    for (i, (key, value)) in kv.iter().enumerate() {
        if i % 256 == 0 {
            check()?;
        }
        let Some((0, 0, 0, key)) = prefix(key) else {
            continue;
        };
        if let (Some(db), Some(id)) = (database_name(key), Input(value).varint()) {
            databases.insert(id, db);
        }
    }
    let mut stores = HashMap::new();
    for (i, (key, value)) in kv.iter().enumerate() {
        if i % 256 == 0 {
            check()?;
        }
        let Some((db, 0, 0, mut key)) = prefix(key) else {
            continue;
        };
        let Some(db_type) = databases.get(&db) else {
            continue;
        };
        if db == 0 || key.byte() != Some(50) {
            continue;
        }
        let Some(store) = key.varint() else {
            continue;
        };
        if key.byte() != Some(0) {
            continue;
        }
        if let Some((_, name)) = STORES
            .iter()
            .find(|(kind, name)| kind == db_type && utf16be_eq(value, name))
        {
            stores.insert((db, store), *name);
        }
    }
    check()?;
    Ok(stores)
}

pub(super) fn extract(
    kv: IndexMap<Vec<u8>, Vec<u8>>,
    check: &dyn Fn() -> Result<(), String>,
) -> Result<Rows, String> {
    let stores = stores(&kv, check)?;
    let mut rows = Rows::new();
    let mut remaining = MAX_IMPORT_BYTES;
    for (i, (key, raw)) in kv.into_iter().enumerate() {
        if i % 256 == 0 {
            check()?;
        }
        let Some(store) = store_key(&key) else {
            continue;
        };
        let Some(&name) = stores.get(&store) else {
            continue;
        };
        check()?;
        if let Some((value, bytes)) = decode(&raw)? {
            let key = if matches!(name, "overrides" | "sc_liked") {
                prefix(&key)
                    .map(|(_, _, _, key)| row_key(key))
                    .transpose()?
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            };
            let bytes = bytes + key.as_str().map_or(0, str::len);
            remaining = remaining
                .checked_sub(bytes)
                .ok_or("Electron IndexedDB import exceeds size limit")?;
            rows.entry(name.into()).or_default().push((key, value));
        }
    }
    check()?;
    Ok(rows)
}

// Ссылки храним отдельно от JSON, чтобы проверить циклы и размер до копирования.
enum Atom {
    Primitive(Value),
    Reference(usize),
    Hole,
}

enum Node {
    Pending,
    Scalar(Atom),
    Object(Vec<(String, Atom)>),
    Array(Vec<Atom>),
}

struct Decoder<'a> {
    input: Input<'a>,
    nodes: Vec<Node>,
    remaining: usize,
    exceeded: &'a Cell<bool>,
}

fn budget(remaining: usize, cost: usize, exceeded: &Cell<bool>) -> Option<usize> {
    remaining.checked_sub(cost).or_else(|| {
        exceeded.set(true);
        None
    })
}

impl Decoder<'_> {
    fn tag(&mut self) -> Option<u8> {
        loop {
            let tag = self.input.byte()?;
            if tag != 0 {
                return Some(tag);
            }
        }
    }

    fn peek_tag(&self) -> Option<u8> {
        self.input.0.iter().copied().find(|tag| *tag != 0)
    }

    fn reference(&mut self) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node::Pending);
        id
    }

    fn float(&mut self) -> Option<Value> {
        Some(Value::from(f64::from_bits(self.input.little(8)?)))
    }

    fn string(&mut self, tag: u8) -> Option<Value> {
        let len = self.input.len()?;
        let bytes = self.input.take(len)?;
        let string = match tag {
            b'"' => bytes.iter().map(|b| char::from(*b)).collect(),
            b'S' => String::from_utf8_lossy(bytes).into_owned(),
            b'c' if len % 2 == 0 => char::decode_utf16(
                bytes
                    .chunks_exact(2)
                    .map(|p| u16::from_le_bytes([p[0], p[1]])),
            )
            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
            _ => return None,
        };
        Some(Value::String(string))
    }

    fn properties(&mut self, end: u8, depth: usize) -> Option<Vec<(Atom, Atom)>> {
        let mut properties = Vec::new();
        while self.peek_tag()? != end {
            let key = self.value(depth + 1)?;
            let value = self.value(depth + 1)?;
            properties.push((key, value));
        }
        self.tag()?;
        (self.input.len()? == properties.len()).then_some(properties)
    }

    fn object(&mut self, depth: usize) -> Option<Atom> {
        let id = self.reference();
        let mut object = Vec::new();
        for (key, value) in self.properties(b'{', depth)? {
            if matches!(value, Atom::Hole) {
                continue;
            }
            let Atom::Primitive(key) = key else {
                continue;
            };
            let key = match key {
                Value::String(key) => key,
                Value::Number(number) => number.to_string(),
                _ => continue,
            };
            object.push((key, value));
        }
        self.nodes[id] = Node::Object(object);
        Some(Atom::Reference(id))
    }

    fn array(&mut self, sparse: bool, depth: usize) -> Option<Atom> {
        let id = self.reference();
        let len = self.input.len()?;
        let items = if sparse {
            let properties = self.properties(b'@', depth)?;
            let indexed = properties.into_iter().filter_map(|(key, val)| {
                let Atom::Primitive(key) = key else {
                    return None;
                };
                let index = usize::try_from(key.as_u64()?).ok()?;
                (index < len && !matches!(val, Atom::Hole)).then_some((index, val))
            });
            if len <= 10_000 {
                self.remaining = budget(self.remaining, len, self.exceeded)?;
                let mut items: Vec<_> = std::iter::repeat_with(|| Atom::Hole).take(len).collect();
                for (index, value) in indexed {
                    items[index] = value;
                }
                items
            } else {
                indexed.map(|(_, value)| value).collect()
            }
        } else {
            budget(self.remaining, len, self.exceeded)?;
            if len > self.input.0.len() {
                return None;
            }
            let mut items = Vec::new();
            for _ in 0..len {
                items.push(self.value(depth + 1)?);
            }
            self.properties(b'$', depth)?;
            items
        };
        if self.input.len()? != len {
            return None;
        }
        self.nodes[id] = Node::Array(items);
        Some(Atom::Reference(id))
    }

    fn bigint(&mut self) -> Option<Value> {
        let bits = self.input.len()?;
        let len = bits >> 1;
        if len > 8 {
            self.input.take(len)?;
            return Some(Value::Null);
        }
        let magnitude = self.input.little(len)?;
        if bits & 1 == 0 {
            return Some(Value::from(magnitude));
        }
        Some(
            i64::try_from(-i128::from(magnitude))
                .ok()
                .map_or(Value::Null, Value::from),
        )
    }

    fn value(&mut self, depth: usize) -> Option<Atom> {
        budget(MAX_DEPTH - 1, depth, self.exceeded)?;
        self.remaining = budget(self.remaining, 1, self.exceeded)?;
        let tag = self.tag()?;
        let primitive = match tag {
            b'_' | b'0' => Value::Null,
            b'T' => Value::Bool(true),
            b'F' => Value::Bool(false),
            b'H' => return Some(Atom::Hole),
            b'I' => {
                let bits = u32::try_from(self.input.varint()?).ok()?;
                Value::from(((bits >> 1) as i32) ^ -((bits & 1) as i32))
            }
            b'U' => Value::from(u32::try_from(self.input.varint()?).ok()?),
            b'N' => self.float()?,
            b'"' | b'S' | b'c' => self.string(tag)?,
            b'^' => {
                let id = self.input.len()?;
                if id >= self.nodes.len() {
                    return None;
                }
                return Some(Atom::Reference(id));
            }
            b'o' => return self.object(depth),
            b'A' | b'a' => return self.array(tag == b'a', depth),
            b'Z' => self.bigint()?,
            b'D' | b'y' | b'x' | b'n' | b's' => {
                let id = self.reference();
                let value = match tag {
                    b'y' => Value::Bool(true),
                    b'x' => Value::Bool(false),
                    b's' => {
                        let tag = self.tag()?;
                        self.string(tag)?
                    }
                    _ => self.float()?,
                };
                self.nodes[id] = Node::Scalar(Atom::Primitive(value));
                return Some(Atom::Reference(id));
            }
            _ => return None,
        };
        Some(Atom::Primitive(primitive))
    }
}

fn payload(mut input: Input<'_>) -> Option<(Input<'_>, bool)> {
    for _ in 0..3 {
        if input.peek() != Some(0xff) {
            break;
        }
        input.byte()?;
        input.varint()?;
        if input.peek() == Some(0xfe) {
            input.take(13)?;
        }
        if input.peek() == Some(0x10) {
            input.byte()?;
            if input.byte()? != 1 {
                return None;
            }
            return Some((input, true));
        }
    }
    Some((input, false))
}

struct Output<'a> {
    nodes: &'a [Node],
    active: Vec<bool>,
    bytes: usize,
    values: usize,
    exceeded: &'a Cell<bool>,
}

impl Output<'_> {
    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.bytes = budget(self.bytes, bytes, self.exceeded)?;
        Some(())
    }

    fn value(&mut self, atom: &Atom, depth: usize) -> Option<Value> {
        budget(MAX_DEPTH - 1, depth, self.exceeded)?;
        self.values = budget(self.values, 1, self.exceeded)?;
        self.charge(96)?;
        match atom {
            Atom::Primitive(value) => {
                if let Value::String(string) = value {
                    self.charge(string.len())?;
                }
                Some(value.clone())
            }
            Atom::Hole => Some(Value::Null),
            Atom::Reference(id) => {
                if self.active[*id] {
                    return Some(Value::Null);
                }
                self.active[*id] = true;
                let value = match &self.nodes[*id] {
                    Node::Pending => return None,
                    Node::Scalar(value) => self.value(value, depth + 1)?,
                    Node::Object(properties) => {
                        let mut object = Map::new();
                        for (key, value) in properties {
                            self.charge(key.len())?;
                            object.insert(key.clone(), self.value(value, depth + 1)?);
                        }
                        Value::Object(object)
                    }
                    Node::Array(items) => Value::Array(
                        items
                            .iter()
                            .map(|value| self.value(value, depth + 1))
                            .collect::<Option<_>>()?,
                    ),
                };
                self.active[*id] = false;
                Some(value)
            }
        }
    }
}

fn decode(raw: &[u8]) -> Result<Option<(Value, usize)>, String> {
    let exceeded = Cell::new(false);
    let decoded = decode_row(raw, &exceeded);
    if exceeded.get() {
        Err(ROW_LIMIT.into())
    } else {
        Ok(decoded)
    }
}

fn decode_row(raw: &[u8], exceeded: &Cell<bool>) -> Option<(Value, usize)> {
    budget(MAX_WIRE_BYTES, raw.len(), exceeded)?;
    let mut input = Input(raw);
    input.varint()?; // Версия значения IndexedDB.
    let (input, compressed) = payload(input)?;
    let unpacked;
    let input = if compressed {
        budget(
            MAX_WIRE_BYTES,
            snap::raw::decompress_len(input.0).ok()?,
            exceeded,
        )?;
        unpacked = super::snappy(input.0, MAX_WIRE_BYTES)?;
        let (payload, compressed) = payload(Input(&unpacked))?;
        if compressed {
            return None;
        }
        payload
    } else {
        input
    };
    let mut decoder = Decoder {
        input,
        nodes: Vec::new(),
        remaining: MAX_VALUES,
        exceeded,
    };
    let atom = decoder.value(0)?;
    let Atom::Reference(root) = atom else {
        return None;
    };
    if !matches!(decoder.nodes[root], Node::Object(_)) {
        return None;
    }
    let mut output = Output {
        nodes: &decoder.nodes,
        active: vec![false; decoder.nodes.len()],
        bytes: MAX_ROW_BYTES,
        values: MAX_VALUES,
        exceeded,
    };
    let value = output.value(&atom, 0)?;
    Some((value, MAX_ROW_BYTES - output.bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utf16(name: &str) -> Vec<u8> {
        name.encode_utf16().flat_map(u16::to_be_bytes).collect()
    }

    fn metadata(id: u8, name: &str) -> (Vec<u8>, Vec<u8>) {
        let mut key = vec![0, 0, 0, 0, 201, 0, name.len() as u8];
        key.extend(utf16(name));
        (key, vec![id])
    }

    #[test]
    fn extracts_only_supported_object_stores_and_keeps_keys_where_used() {
        let row = b"\x01\xff\x0f\x6f\x22\x02id\x22\x03abc\x7b\x01".to_vec();
        let mut sc_key = vec![0, 2, 1, 1, 1, 3];
        sc_key.extend(utf16("abc"));
        let kv = IndexMap::from([
            metadata(1, "goymusic-tracks"),
            metadata(2, "goymusic-liked"),
            metadata(3, "unrelated"),
            (vec![0, 1, 0, 0, 50, 1, 0], utf16("tracks")),
            (vec![0, 2, 0, 0, 50, 1, 0], utf16("sc_liked")),
            (vec![0, 3, 0, 0, 50, 1, 0], utf16("tracks")),
            (vec![0, 1, 1, 1, 9], row.clone()),
            (
                vec![0, 1, 1, 1, 0],
                b"\x01o\x22\x02id\x22\x03def{\x01".to_vec(),
            ),
            (vec![0, 1, 1, 2, 0], row.clone()),
            (vec![0, 3, 1, 1, 0], row.clone()),
            (sc_key, row),
        ]);
        let rows = extract(kv, &|| Ok(())).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows["tracks"],
            [
                (Value::Null, json!({"id": "abc"})),
                (Value::Null, json!({"id": "def"}))
            ]
        );
        assert_eq!(rows["sc_liked"], [(json!("abc"), json!({"id": "abc"}))]);
    }

    #[test]
    fn decodes_blink_envelopes_utf16_and_compressed_payload() {
        let mut wire = b"\x01\xff\x15\xfe".to_vec();
        wire.extend([0; 12]);
        let mut v8 = b"\xff\x0f\x6f\x22\x01n\x63\x04".to_vec();
        v8.extend("Жя".encode_utf16().flat_map(u16::to_le_bytes));
        v8.extend(b"\x7b\x01");
        wire.extend(&v8);
        assert_eq!(decode(&wire).unwrap().unwrap().0, json!({"n": "Жя"}));
        let mut compressed = b"\x01\xff\x15\x10\x01".to_vec();
        compressed.extend(snap::raw::Encoder::new().compress_vec(&v8).unwrap());
        assert_eq!(decode(&compressed).unwrap().unwrap().0, json!({"n": "Жя"}));
    }

    #[test]
    fn expands_repeated_references_and_breaks_cycles() {
        let wire = b"\x01o\x22\x01ao\x22\x01nI\x03{\x01\x22\x01b^\x01\x22\x01c^\x00{\x03";
        assert_eq!(
            decode(wire).unwrap().unwrap().0,
            json!({"a": {"n": -2}, "b": {"n": -2}, "c": null})
        );

        let mut expanded = b"\x01o\x22\x01aA\x01T$\x00\x01".to_vec();
        for id in 1..=16 {
            expanded.extend([b'"', 1, b'a' + id, b'A', 2, b'^', id, b'^', id, b'$', 0, 2]);
        }
        expanded.extend([b'{', 17]);
        assert_eq!(decode(&expanded).unwrap_err(), ROW_LIMIT);
    }

    #[test]
    fn bounds_malformed_and_truncated_data() {
        assert!(decode(b"\x01o\x22\x01a\x63\x04abc").unwrap().is_none());
        assert!(decode(b"\x01o\x22\x01a^\x01{\x01").unwrap().is_none());
        assert!(decode(b"\x01o{\x01").unwrap().is_none());
        assert!(Input(&[0xff; 10]).varint().is_none());
        assert!(prefix(&[0xff, 1]).is_none());
    }

    #[test]
    fn refuses_over_budget_needed_rows_but_skips_unsupported_tags() {
        let mut kv = IndexMap::from([
            metadata(1, "goymusic-tracks"),
            (vec![0, 1, 0, 0, 50, 1, 0], utf16("tracks")),
            (vec![0, 1, 1, 1, 0], b"\x01o\x22\x01a!{\x01".to_vec()),
            (vec![0, 1, 2, 1, 0], vec![0; MAX_WIRE_BYTES + 1]),
        ]);
        assert!(extract(kv.clone(), &|| Ok(())).unwrap().is_empty());
        kv.insert(
            vec![0, 1, 1, 1, 1],
            b"\x01o\x22\x01aA\xff\xff\xff\xff\x7f".to_vec(),
        );
        assert_eq!(extract(kv, &|| Ok(())).unwrap_err(), ROW_LIMIT);

        let too_deep = [
            b"\x01".as_slice(),
            b"o\x22\x01a".repeat(MAX_DEPTH).as_slice(),
        ]
        .concat();
        assert_eq!(decode(&too_deep).unwrap_err(), ROW_LIMIT);

        let mut compressed = b"\x01\xff\x15\x10\x01".to_vec();
        compressed.extend(
            snap::raw::Encoder::new()
                .compress_vec(&vec![0; MAX_WIRE_BYTES + 1])
                .unwrap(),
        );
        assert_eq!(decode(&compressed).unwrap_err(), ROW_LIMIT);
    }

    #[test]
    fn checks_cancellation_between_passes() {
        let kv = IndexMap::from([metadata(1, "goymusic-tracks")]);
        let calls = Cell::new(0);
        let result = extract(kv, &|| {
            calls.set(calls.get() + 1);
            if calls.get() > 1 {
                Err("cancelled".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err(), "cancelled");
    }
}
