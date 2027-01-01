"""Pure-Python zero-dependency reader for Electron GoyMusic data.

Reads a safe temporary copy of the Electron profile's IndexedDB
and returns history plays, liked IDs/tracks, boolean auth flags, and songs_path.
Never modifies Electron live files and never returns or logs secret tokens or cookies.
"""

from __future__ import annotations

import json
import math
import os
import re
import shutil
import struct
import sys
import tempfile
from typing import Any
from urllib.parse import urlsplit, urlunsplit

if __package__:
    from .backend.profile_paths import get_electron_data_dir
else:
    if __name__ == "__main__":
        # Изолированный запуск Python не добавляет каталог скрипта в sys.path.
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    from backend.profile_paths import get_electron_data_dir


# ─── Low-level varint & Snappy ──────────────────────────────────────────────

def decode_varint(buf: bytes | memoryview, pos: int) -> tuple[int, int]:
    """Decode an unsigned LEB128 varint starting at `pos`."""
    result = 0
    shift = 0
    length = len(buf)
    while pos < length:
        b = buf[pos]
        pos += 1
        result |= (b & 0x7F) << shift
        if (b & 0x80) == 0:
            return result, pos
        shift += 7
        if shift > 70:
            raise ValueError("varint overflow")
    raise ValueError("truncated varint")


def decode_zigzag(n: int) -> int:
    return (n >> 1) ^ -(n & 1)


def snappy_decompress(data: bytes) -> bytes:
    """Decompress a raw Snappy block (no framing)."""
    if not data:
        return b""
    expected_len, pos = decode_varint(data, 0)
    out = bytearray()
    n = len(data)
    while pos < n:
        tag = data[pos]
        pos += 1
        kind = tag & 0x03
        if kind == 0:
            # Literal
            lit_len = (tag >> 2) + 1
            if lit_len > 60:
                extra_bytes = lit_len - 60
                if pos + extra_bytes > n:
                    raise ValueError("truncated snappy literal length")
                lit_len = int.from_bytes(data[pos : pos + extra_bytes], "little") + 1
                pos += extra_bytes
            if pos + lit_len > n:
                raise ValueError("truncated snappy literal bytes")
            out.extend(data[pos : pos + lit_len])
            pos += lit_len
        else:
            if kind == 1:
                if pos >= n:
                    raise ValueError("truncated snappy copy-1")
                copy_len = ((tag >> 2) & 0x07) + 4
                offset = ((tag >> 5) << 8) | data[pos]
                pos += 1
            elif kind == 2:
                if pos + 2 > n:
                    raise ValueError("truncated snappy copy-2")
                copy_len = (tag >> 2) + 1
                offset = int.from_bytes(data[pos : pos + 2], "little")
                pos += 2
            else:
                if pos + 4 > n:
                    raise ValueError("truncated snappy copy-4")
                copy_len = (tag >> 2) + 1
                offset = int.from_bytes(data[pos : pos + 4], "little")
                pos += 4

            if offset == 0 or offset > len(out):
                raise ValueError(f"invalid snappy copy offset {offset} at out len {len(out)}")
            if offset >= copy_len:
                start = len(out) - offset
                out.extend(out[start : start + copy_len])
            else:
                for _ in range(copy_len):
                    out.append(out[-offset])
    if len(out) != expected_len:
        raise ValueError(f"snappy length mismatch: got {len(out)}, expected {expected_len}")
    return bytes(out)


# ─── LevelDB (.log / MANIFEST / .ldb) ───────────────────────────────────────

_TABLE_MAGIC = b"\x57\xfb\x80\x8b\x24\x75\x47\xdb"
_LOG_BLOCK_SIZE = 32768
_LOG_HEADER_SIZE = 7
_REC_FULL = 1
_REC_FIRST = 2
_REC_MIDDLE = 3
_REC_LAST = 4


def _iter_log_records(data: bytes):
    """Yield complete logical records from a LevelDB .log or MANIFEST file."""
    n = len(data)
    offset = 0
    buf = bytearray()
    while offset < n:
        block_end = min(offset + _LOG_BLOCK_SIZE, n)
        pos = offset
        while pos + _LOG_HEADER_SIZE <= block_end:
            _crc, rec_len, rec_type = struct.unpack_from("<IHB", data, pos)
            pos += _LOG_HEADER_SIZE
            if rec_type == 0 and rec_len == 0:
                break
            if pos + rec_len > block_end:
                break
            payload = data[pos : pos + rec_len]
            pos += rec_len
            if rec_type == _REC_FULL:
                if buf:
                    buf.clear()
                yield payload
            elif rec_type == _REC_FIRST:
                buf = bytearray(payload)
            elif rec_type == _REC_MIDDLE:
                if buf:
                    buf.extend(payload)
            elif rec_type == _REC_LAST:
                if buf:
                    buf.extend(payload)
                    yield bytes(buf)
                    buf.clear()
        offset = block_end if block_end == n else offset + _LOG_BLOCK_SIZE


def _parse_len_bytes(buf: bytes, pos: int) -> tuple[bytes, int]:
    length, pos = decode_varint(buf, pos)
    end = pos + length
    if end > len(buf):
        raise ValueError("truncated length-prefixed bytes")
    return buf[pos:end], end


def _parse_manifest_live_files(db_dir: str) -> tuple[set[int] | None, int]:
    """Read CURRENT + MANIFEST to determine live SSTable numbers and min log number."""
    current_path = os.path.join(db_dir, "CURRENT")
    if not os.path.isfile(current_path):
        return None, 0
    try:
        with open(current_path, "r", encoding="ascii", errors="ignore") as f:
            manifest_name = f.read().strip()
        manifest_path = os.path.join(db_dir, manifest_name)
        if not os.path.isfile(manifest_path):
            return None, 0
        with open(manifest_path, "rb") as f:
            raw = f.read()
    except OSError:
        return None, 0

    live_files: set[int] = set()
    log_number = 0
    for rec in _iter_log_records(raw):
        pos = 0
        end = len(rec)
        try:
            while pos < end:
                tag, pos = decode_varint(rec, pos)
                if tag == 1:  # kComparator
                    _, pos = _parse_len_bytes(rec, pos)
                elif tag == 2:  # kLogNumber
                    log_number, pos = decode_varint(rec, pos)
                elif tag in (3, 4, 9):  # kNextFileNumber, kLastSequence, kPrevLogNumber
                    _, pos = decode_varint(rec, pos)
                elif tag == 5:  # kCompactPointer
                    _, pos = decode_varint(rec, pos)
                    _, pos = _parse_len_bytes(rec, pos)
                elif tag == 6:  # kDeletedFile
                    _, pos = decode_varint(rec, pos)
                    file_num, pos = decode_varint(rec, pos)
                    live_files.discard(file_num)
                elif tag == 7:  # kNewFile
                    _, pos = decode_varint(rec, pos)
                    file_num, pos = decode_varint(rec, pos)
                    _, pos = decode_varint(rec, pos)
                    _, pos = _parse_len_bytes(rec, pos)
                    _, pos = _parse_len_bytes(rec, pos)
                    live_files.add(file_num)
                else:
                    break
        except ValueError:
            continue
    return live_files, log_number


def _read_sstable_block(raw: bytes, offset: int, size: int) -> bytes:
    if offset + size + 5 > len(raw):
        raise ValueError("SSTable block out of bounds")
    block = raw[offset : offset + size]
    compression = raw[offset + size]
    if compression == 0:
        return block
    if compression == 1:
        return snappy_decompress(block)
    raise ValueError(f"unsupported SSTable block compression: {compression}")


def _iter_block_entries(block: bytes):
    """Yield (key, value) pairs from a decoded LevelDB SSTable block."""
    if len(block) < 4:
        return
    num_restarts = struct.unpack_from("<I", block, len(block) - 4)[0]
    limit = len(block) - 4 * (1 + num_restarts)
    if limit < 0:
        return
    pos = 0
    prev_key = b""
    while pos < limit:
        shared, pos = decode_varint(block, pos)
        non_shared, pos = decode_varint(block, pos)
        val_len, pos = decode_varint(block, pos)
        if pos + non_shared + val_len > limit:
            break
        key = prev_key[:shared] + block[pos : pos + non_shared]
        pos += non_shared
        val = block[pos : pos + val_len]
        pos += val_len
        prev_key = key
        yield key, val


def read_ldb_entries(raw: bytes):
    """Yield (user_key, seq, val_type, value) from a LevelDB .ldb file."""
    if len(raw) < 48 or raw[-8:] != _TABLE_MAGIC:
        return
    footer = raw[-48:]
    pos = 0
    # metaindex_handle
    _, pos = decode_varint(footer, pos)
    _, pos = decode_varint(footer, pos)
    # index_handle
    idx_off, pos = decode_varint(footer, pos)
    idx_size, pos = decode_varint(footer, pos)

    index_block = _read_sstable_block(raw, idx_off, idx_size)
    for _sep_key, handle in _iter_block_entries(index_block):
        hp = 0
        try:
            b_off, hp = decode_varint(handle, hp)
            b_size, hp = decode_varint(handle, hp)
            data_block = _read_sstable_block(raw, b_off, b_size)
        except ValueError:
            continue
        for internal_key, val in _iter_block_entries(data_block):
            if len(internal_key) < 8:
                continue
            trailer = struct.unpack_from("<Q", internal_key, len(internal_key) - 8)[0]
            seq = trailer >> 8
            val_type = trailer & 0xFF
            yield internal_key[:-8], seq, val_type, val


def read_log_entries(raw: bytes):
    """Yield (user_key, seq, val_type, value) from a LevelDB .log file."""
    for rec in _iter_log_records(raw):
        if len(rec) < 12:
            continue
        base_seq, count = struct.unpack_from("<QI", rec, 0)
        pos = 12
        end = len(rec)
        for i in range(count):
            if pos >= end:
                break
            val_type = rec[pos]
            pos += 1
            try:
                user_key, pos = _parse_len_bytes(rec, pos)
                if val_type == 1:
                    val, pos = _parse_len_bytes(rec, pos)
                else:
                    val = b""
                yield user_key, base_seq + i, val_type, val
            except ValueError:
                break


def read_leveldb_dir(db_dir: str) -> dict[bytes, bytes]:
    """Read a copied LevelDB directory into {user_key: value} for live keys."""
    live_files, min_log = _parse_manifest_live_files(db_dir)
    latest: dict[bytes, tuple[int, int, bytes]] = {}

    def apply(user_key: bytes, seq: int, val_type: int, val: bytes) -> None:
        prev = latest.get(user_key)
        if prev is None or seq >= prev[0]:
            latest[user_key] = (seq, val_type, val)

    try:
        names = sorted(os.listdir(db_dir))
    except OSError:
        return {}

    for name in names:
        lower = name.lower()
        stem = name.split(".", 1)[0]
        full = os.path.join(db_dir, name)
        if not os.path.isfile(full):
            continue
        if lower.endswith(".ldb") or lower.endswith(".sst"):
            if live_files is not None and stem.isdigit() and int(stem) not in live_files:
                continue
            try:
                with open(full, "rb") as f:
                    raw = f.read()
                for entry in read_ldb_entries(raw):
                    apply(*entry)
            except (OSError, ValueError):
                continue
        elif lower.endswith(".log"):
            if stem.isdigit() and int(stem) < min_log:
                continue
            try:
                with open(full, "rb") as f:
                    raw = f.read()
                for entry in read_log_entries(raw):
                    apply(*entry)
            except (OSError, ValueError):
                continue

    return {k: v for k, (_seq, vt, v) in latest.items() if vt == 1}


# ─── Blink IndexedDB key & V8 value decoding ────────────────────────────────

def _decode_idb_prefix(key: bytes) -> tuple[int, int, int, int] | None:
    if not key:
        return None
    header = key[0]
    db_len = ((header >> 5) & 0x07) + 1
    os_len = ((header >> 2) & 0x07) + 1
    idx_len = (header & 0x03) + 1
    end = 1 + db_len + os_len + idx_len
    if end > len(key):
        return None
    p = 1
    db_id = int.from_bytes(key[p : p + db_len], "little")
    p += db_len
    os_id = int.from_bytes(key[p : p + os_len], "little")
    p += os_len
    idx_id = int.from_bytes(key[p : p + idx_len], "little")
    return db_id, os_id, idx_id, end


def _decode_utf16be_prefixed(buf: bytes, pos: int) -> tuple[str, int]:
    char_len, pos = decode_varint(buf, pos)
    byte_len = char_len * 2
    if pos + byte_len > len(buf):
        raise ValueError("truncated utf16be string")
    return buf[pos : pos + byte_len].decode("utf-16-be", errors="replace"), pos + byte_len


def _decode_idb_key(buf: bytes, pos: int = 0) -> Any:
    if pos >= len(buf):
        return None
    ktype = buf[pos]
    pos += 1
    if ktype == 1:  # string
        s, _ = _decode_utf16be_prefixed(buf, pos)
        return s
    if ktype == 3:  # number
        if pos + 8 <= len(buf):
            return struct.unpack_from("<d", buf, pos)[0]
    if ktype == 2:  # date
        if pos + 8 <= len(buf):
            return struct.unpack_from("<d", buf, pos)[0]
    return None


class _V8Decoder:
    """Subset of Blink/V8 ValueSerializer structured clone wire format."""

    def __init__(self, data: bytes) -> None:
        self.data = data
        self.pos = 0
        self.refs: list[Any] = []
        self._hole = object()

    def _u8(self) -> int:
        if self.pos >= len(self.data):
            raise EOFError("unexpected end of V8 stream")
        b = self.data[self.pos]
        self.pos += 1
        return b

    def _read_bytes(self, n: int) -> bytes:
        end = self.pos + n
        if end > len(self.data):
            raise EOFError("unexpected end of V8 bytes")
        out = self.data[self.pos : end]
        self.pos = end
        return out

    def _varint(self) -> int:
        val, self.pos = decode_varint(self.data, self.pos)
        return val

    def _skip_padding(self) -> int:
        while True:
            tag = self._u8()
            if tag != 0x00:
                return tag

    def decode(self) -> Any:
        # Handle Blink/V8 version envelopes:
        # Blink wrapper: 0xff <ver> [0xfe <8-byte offset> <4-byte size>] [0x10 <comp_tag>]
        # V8 payload:    0xff <v8_ver> <value>
        for _ in range(3):
            if self.pos < len(self.data) and self.data[self.pos] == 0xFF:
                self.pos += 1
                _ver = self._varint()
                while self.pos < len(self.data):
                    next_b = self.data[self.pos]
                    if next_b == 0xFE:
                        # Blink kTrailerOffsetTag: 8-byte uint64 offset + 4-byte uint32 size.
                        self.pos += 1
                        self._read_bytes(12)
                        continue
                    if next_b == 0x10:
                        self.pos += 1
                        comp_tag = self._u8()
                        if comp_tag == 1:  # Snappy compressed payload
                            uncompressed = snappy_decompress(self.data[self.pos :])
                            self.data = uncompressed
                            self.pos = 0
                            break
                        continue
                    break
                continue
            break
        return self._read_value()

    def _read_value(self) -> Any:
        tag = self._skip_padding()

        if tag == 0x5F:  # '_' undefined
            return None
        if tag == 0x30:  # '0' null
            return None
        if tag == 0x54:  # 'T' true
            return True
        if tag == 0x46:  # 'F' false
            return False
        if tag == 0x48:  # 'H' hole
            return self._hole
        if tag == 0x49:  # 'I' int32 (zigzag)
            return decode_zigzag(self._varint())
        if tag == 0x55:  # 'U' uint32
            return self._varint()
        if tag == 0x4E:  # 'N' double
            return struct.unpack("<d", self._read_bytes(8))[0]
        if tag == 0x44:  # 'D' date (double ms)
            val = struct.unpack("<d", self._read_bytes(8))[0]
            self.refs.append(val)
            return val
        if tag == 0x22:  # '"' one-byte latin1 string
            length = self._varint()
            return self._read_bytes(length).decode("latin-1")
        if tag == 0x63:  # 'c' two-byte utf-16-le string
            byte_len = self._varint()
            return self._read_bytes(byte_len).decode("utf-16-le", errors="replace")
        if tag == 0x53:  # 'S' utf-8 string
            byte_len = self._varint()
            return self._read_bytes(byte_len).decode("utf-8", errors="replace")
        if tag == 0x5E:  # '^' object reference
            ref_id = self._varint()
            if 0 <= ref_id < len(self.refs):
                return self.refs[ref_id]
            return None
        if tag == 0x6F:  # 'o' begin JS object
            obj: dict[str, Any] = {}
            self.refs.append(obj)
            while True:
                if self.pos >= len(self.data):
                    break
                next_tag = self.data[self.pos]
                if next_tag == 0x7B:  # '{' end JS object
                    self.pos += 1
                    _prop_count = self._varint()
                    break
                key = self._read_value()
                val = self._read_value()
                if key is not self._hole and val is not self._hole:
                    obj[str(key)] = val
            return obj
        if tag == 0x41:  # 'A' begin dense JS array
            length = self._varint()
            arr: list[Any] = []
            self.refs.append(arr)
            for _ in range(length):
                item = self._read_value()
                if item is self._hole:
                    arr.append(None)
                else:
                    arr.append(item)
            while True:
                if self.pos >= len(self.data):
                    break
                if self.data[self.pos] == 0x24:  # '$' end dense JS array
                    self.pos += 1
                    _prop_count = self._varint()
                    _arr_len = self._varint()
                    break
                _k = self._read_value()
                _v = self._read_value()
            return arr
        if tag == 0x61:  # 'a' begin sparse JS array
            length = self._varint()
            arr_map: dict[int, Any] = {}
            self.refs.append(arr_map)
            while True:
                if self.pos >= len(self.data):
                    break
                if self.data[self.pos] == 0x40:  # '@' end sparse JS array
                    self.pos += 1
                    _prop_count = self._varint()
                    _arr_len = self._varint()
                    break
                k = self._read_value()
                v = self._read_value()
                if isinstance(k, int) and v is not self._hole:
                    arr_map[k] = v
            return [arr_map.get(i) for i in range(length)] if length <= 10000 else list(arr_map.values())
        if tag == 0x5A:  # 'Z' BigInt
            bitfield = self._varint()
            byte_len = bitfield >> 1
            raw = self._read_bytes(byte_len)
            val = int.from_bytes(raw, "little")
            return -val if (bitfield & 1) else val
        if tag == 0x79:  # 'y' TrueObject
            self.refs.append(True)
            return True
        if tag == 0x78:  # 'x' FalseObject
            self.refs.append(False)
            return False
        if tag == 0x6E:  # 'n' NumberObject
            val = struct.unpack("<d", self._read_bytes(8))[0]
            self.refs.append(val)
            return val
        if tag == 0x73:  # 's' StringObject
            val = self._read_value()
            self.refs.append(val)
            return val
        raise ValueError(f"unsupported V8 tag 0x{tag:02x} at pos {self.pos - 1}")


def decode_idb_value(raw: bytes) -> Any:
    """Decode an IndexedDB object store value (version varint + SerializedScriptValue)."""
    if not raw:
        return None
    try:
        _ver, pos = decode_varint(raw, 0)
        payload = raw[pos:]
        if not payload:
            return None
        return _V8Decoder(payload).decode()
    except (ValueError, EOFError):
        return None


def extract_idb_databases(kv: dict[bytes, bytes]) -> dict[str, dict[str, list[tuple[Any, Any]]]]:
    """Return {db_name: {store_name: [(key, value), ...]}} from a decoded LevelDB map."""
    db_ids: dict[int, str] = {}
    store_names: dict[tuple[int, int], str] = {}

    for key, val in kv.items():
        prefix = _decode_idb_prefix(key)
        if prefix is None:
            continue
        db_id, os_id, idx_id, pos = prefix
        if db_id == 0 and os_id == 0 and idx_id == 0:
            if pos >= len(key):
                continue
            meta_type = key[pos]
            if meta_type == 201:  # kDatabaseNameKey
                try:
                    _origin, p2 = _decode_utf16be_prefixed(key, pos + 1)
                    db_name, _ = _decode_utf16be_prefixed(key, p2)
                    assigned_id, _ = decode_varint(val, 0)
                    db_ids[assigned_id] = db_name
                except ValueError:
                    continue
        elif db_id > 0 and os_id == 0 and idx_id == 0:
            if pos >= len(key):
                continue
            meta_type = key[pos]
            if meta_type == 50:  # kObjectStoreMetaDataKey
                try:
                    store_id, p2 = decode_varint(key, pos + 1)
                    if p2 < len(key) and key[p2] == 0:  # kName
                        store_name = val.decode("utf-16-be", errors="replace")
                        store_names[(db_id, store_id)] = store_name
                except ValueError:
                    continue
    supported_stores = {
        ("goymusic-tracks", "tracks"), ("goymusic-history", "plays"),
        ("goymusic-liked", "yt_liked"), ("goymusic-liked", "yandex_liked"),
        ("goymusic-liked", "sc_liked"), ("goymusic-overrides", "overrides"),
    }
    # Метаданные могут идти после записей. Второй проход сохраняет порядок без списка копий ключей.
    result: dict[str, dict[str, list[tuple[Any, Any]]]] = {}
    for key, raw_val in kv.items():
        prefix = _decode_idb_prefix(key)
        if prefix is None:
            continue
        db_id, store_id, index_id, pos = prefix
        if not (db_id > 0 and store_id > 0 and index_id == 1):
            continue
        db_name = db_ids.get(db_id)
        store_name = store_names.get((db_id, store_id))
        if (db_name, store_name) not in supported_stores:
            continue
        decoded_val = decode_idb_value(raw_val)
        if decoded_val is None:
            continue
        decoded_key = _decode_idb_key(key, pos)
        result.setdefault(db_name, {}).setdefault(store_name, []).append((decoded_key, decoded_val))
    return result


# ─── GoyMusic hydration & auth flags ────────────────────────────────────────

def _pick_artwork(track: dict[str, Any]) -> str | None:
    for field in ("thumbUrl", "thumbnailUrl", "coverUrl", "thumbnail", "artwork", "cover"):
        val = track.get(field)
        if isinstance(val, str) and val.strip():
            return val.strip()
    thumbs = track.get("thumbnails")
    if isinstance(thumbs, list) and thumbs:
        best_url = None
        best_w = -1
        for item in thumbs:
            if isinstance(item, dict):
                url = item.get("url")
                if isinstance(url, str) and url.strip():
                    w = item.get("width")
                    width = int(w) if type(w) in (int, float) and 0 <= w <= 100_000 else 0
                    if width >= best_w:
                        best_w = width
                        best_url = url.strip()
        if best_url:
            return best_url
    return None


def _pick_artist(track: dict[str, Any]) -> str:
    artists = track.get("artists")
    if isinstance(artists, list) and artists:
        names = []
        for a in artists:
            if isinstance(a, dict):
                name = a.get("name")
                if isinstance(name, str) and name.strip():
                    names.append(name.strip())
            elif isinstance(a, str) and a.strip():
                names.append(a.strip())
        if names:
            return ", ".join(names)
    for field in ("artist", "author"):
        val = track.get(field)
        if isinstance(val, str) and val.strip():
            return val.strip()
    return ""


def _pick_duration(track: dict[str, Any]) -> str | None:
    dur = track.get("duration")
    if isinstance(dur, str) and dur.strip():
        return dur.strip()
    secs = track.get("duration_seconds")
    if type(secs) in (int, float) and 0 <= secs < 10**9:
        total = int(secs)
        mins, rem = divmod(total, 60)
        return f"{mins}:{rem:02d}"
    return None


def _pick_album(track: dict[str, Any]) -> str | None:
    album = track.get("album")
    if isinstance(album, dict):
        name = album.get("name")
        if isinstance(name, str) and name.strip():
            return name.strip()
    if isinstance(album, str) and album.strip():
        return album.strip()
    return None


def _track_credits(track: dict[str, Any]) -> dict[str, Any]:
    artists = track.get("artists")
    artist_ids = track.get("artistIds")
    names = []
    ids = []
    if isinstance(artists, list):
        for index, item in enumerate(artists):
            name = item.get("name") if isinstance(item, dict) else item
            if not isinstance(name, str) or not name.strip():
                continue
            identifier = item.get("id") if isinstance(item, dict) else None
            if not identifier and isinstance(artist_ids, list) and index < len(artist_ids):
                identifier = artist_ids[index]
            names.append(name.strip())
            ids.append(identifier.strip() if isinstance(identifier, str) and identifier.strip() else None)
    album = track.get("album")
    album_id = track.get("albumId") or (album.get("id") if isinstance(album, dict) else None)
    return {
        "artists": names,
        "artist_ids": ids,
        "album_id": album_id.strip() if isinstance(album_id, str) and album_id.strip() else None,
    }


def _hydrate_track(track_id: str, track: dict[str, Any]) -> dict[str, Any]:
    title = track.get("title")
    source = track.get("source")
    return {
        "id": track_id,
        "title": str(title).strip() if title is not None else track_id,
        "artist": _pick_artist(track),
        "artwork": _pick_artwork(track),
        "duration": _pick_duration(track),
        "source": str(source).strip() if isinstance(source, str) and source.strip() else None,
        "album": _pick_album(track),
        **_track_credits(track),
    }


def _soundcloud_id(value: Any, entity: str) -> str | None:
    if type(value) is int:
        value = str(value)
    if not isinstance(value, str):
        return None
    value = value.strip()
    prefix = f"soundcloud:{entity}:"
    if value.startswith(prefix):
        value = value[len(prefix):]
    elif entity == "tracks" and value.startswith("sc:"):
        value = value[3:]
    return prefix + value if re.fullmatch(r"[1-9][0-9]{0,19}", value) else None


def _soundcloud_url(value: Any, *, artwork: bool = False) -> str | None:
    if not isinstance(value, str) or not value or len(value) > 2048:
        return None
    if any(ord(char) < 33 or ord(char) == 127 for char in value) or "\\" in value:
        return None
    try:
        url = urlsplit(value)
        if url.scheme != "https" or url.username is not None or url.port is not None:
            return None
        host = url.hostname or ""
    except ValueError:
        return None
    if artwork:
        if host != "sndcdn.com" and not host.endswith(".sndcdn.com"):
            return None
        path = url.path
    else:
        parts = url.path.strip("/").split("/")
        if not all(re.fullmatch(r"[-a-zA-Z0-9_]+", part) for part in parts):
            return None
        if host in {"soundcloud.com", "www.soundcloud.com", "m.soundcloud.com"}:
            if (len(parts) != 2 or parts[0] in {"discover", "search", "you", "stations", "charts", "pages", "tracks"}
                    or parts[1] in {"tracks", "albums", "sets", "reposts", "likes"}):
                return None
        elif host not in {"on.soundcloud.com", "snd.sc"} or len(parts) != 1:
            return None
        path = "/" + "/".join(parts)
    return urlunsplit(("https", host, path, "", ""))


def _soundcloud_likes(rows: list[tuple[Any, Any]], tracks: dict[str, dict[str, Any]]) -> list[dict[str, Any]]:
    entries: dict[tuple[str | None, str], dict[str, Any]] = {}
    for key, row in rows:
        if not isinstance(row, dict):
            continue
        track_id = row.get("trackId")
        urn = _soundcloud_id(row.get("scId"), "tracks") or _soundcloud_id(key, "tracks")
        track = tracks.get(track_id, {}) if isinstance(track_id, str) else {}
        track_urn = _soundcloud_id(track.get("scId"), "tracks")
        if urn and track_urn and urn != track_urn:
            track = {}
            track_urn = None
        urn = urn or track_urn or _soundcloud_id(track_id, "tracks")
        url = (_soundcloud_url(track_id)
               or _soundcloud_url(track.get("scUrl"))
               or _soundcloud_url(row.get("scUrl")))
        if not urn and not url:
            continue
        account = _soundcloud_id(row.get("accountId") or row.get("account_id"), "users")
        title = track.get("title") or row.get("title")
        liked_at = row.get("likedAt")
        liked_at_ms = int(liked_at) if (
            type(liked_at) in (int, float) and 0 < liked_at < 10**15
        ) else None
        item = {
            "source": "soundcloud",
            "urn": urn,
            "url": url,
            "account_id": account,
            "title": title.strip()[:512] if isinstance(title, str) else "",
            "artist": (_pick_artist(track) or _pick_artist(row))[:512],
            "artwork": _soundcloud_url(_pick_artwork(track) or _pick_artwork(row), artwork=True),
            "duration": _pick_duration(track) or _pick_duration(row),
            "liked_at_ms": liked_at_ms,
            "local_only": row.get("localOnly") is True,
        }
        identity = (account, urn or url)
        old = entries.get(identity)
        if old is None or (liked_at_ms or 0) > (old["liked_at_ms"] or 0):
            entries[identity] = item
    return sorted(entries.values(), key=lambda entry: entry["liked_at_ms"] or 0, reverse=True)


def _local_track_id(value: Any) -> bool:
    return isinstance(value, str) and len(value) <= 512 and re.fullmatch(
        r"[A-Za-z0-9_-]{11}|yandex:[0-9]+|soundcloud:tracks:[0-9]+|(?:sc/|https://soundcloud\.com/)[A-Za-z0-9_-]+/[A-Za-z0-9_-]+",
        value,
    ) is not None


def _local_overrides(rows: list[tuple[Any, Any]]) -> list[dict[str, Any]]:
    entries: dict[str, dict[str, Any]] = {}
    for key, raw in rows:
        if not isinstance(raw, dict):
            continue
        ident, filename = raw.get("videoId"), raw.get("filename")
        if ident != key or not _local_track_id(ident):
            continue
        if not isinstance(filename, str) or not re.fullmatch(r'[^<>:"/\\|?*\x00-\x1f]{1,255}', filename):
            continue
        if filename in (".", "..") or filename.endswith((".", " ")):
            continue
        gain, measured, added_at = raw.get("gainDb"), raw.get("gainMeasured"), raw.get("addedAt")
        valid_gain = type(gain) in (float, int) and -1000.0 <= gain <= 1000.0 and math.isfinite(gain)
        entry = {
            "videoId": ident,
            "filename": filename,
            "gainDb": gain if valid_gain else 0.0,
            "gainMeasured": measured if valid_gain and type(measured) is bool else None,
            "addedAt": int(added_at) if type(added_at) in (float, int) and 0 <= added_at <= 2**53 - 1 else 0,
        }
        if ident not in entries or entry["addedAt"] > entries[ident]["addedAt"]:
            entries[ident] = entry
    return list(entries.values())


def _local_artwork(track: dict[str, Any]) -> str | None:
    raw = _pick_artwork(track)
    if not raw or len(raw) > 1024 or any(ch.isspace() or ord(ch) < 32 for ch in raw) or "\\" in raw:
        return None
    try:
        url = urlsplit(raw)
    except ValueError:
        return None
    host = url.netloc.lower()
    if url.scheme != "https" or not url.path.startswith("/") or not (
        host in ("i.ytimg.com", "lh3.googleusercontent.com", "yt3.googleusercontent.com", "yt3.ggpht.com", "avatars.yandex.net")
        or re.fullmatch(r"[a-z0-9-]+\.sndcdn\.com", host)
    ):
        return None
    return urlunsplit(("https", host, url.path, "", ""))


def _local_track_metadata(
    tracks: dict[str, dict[str, Any]], overrides: list[dict[str, Any]], requested: Any,
) -> list[dict[str, Any]]:
    ids = {override["videoId"]: None for override in overrides[:1024]}
    if isinstance(requested, list):
        ids.update({value: None for value in requested[:1024] if _local_track_id(value)})
    result = []
    for ident in list(ids)[:1024]:
        track = tracks.get(ident)
        if track is None:
            continue
        title = track.get("title")
        result.append({
            "id": ident,
            "title": title.strip()[:512] if isinstance(title, str) else "",
            "artist": _pick_artist(track)[:512],
            "duration": (_pick_duration(track) or "")[:64],
            "artwork": _local_artwork(track),
        })
    return result


def hydrate_electron_dbs(dbs: dict[str, dict[str, list[tuple[Any, Any]]]], local_ids: Any = None) -> dict[str, Any]:
    tracks_map: dict[str, dict[str, Any]] = {}
    for _k, val in dbs.get("goymusic-tracks", {}).get("tracks", []):
        if isinstance(val, dict):
            tid = val.get("id")
            if isinstance(tid, str) and tid:
                tracks_map[tid] = val

    history_out: list[dict[str, Any]] = []
    for _k, val in dbs.get("goymusic-history", {}).get("plays", []):
        if not isinstance(val, dict):
            continue
        tid = val.get("trackId") or val.get("videoId")
        ts = val.get("timestamp")
        if not isinstance(tid, str) or not tid or not isinstance(ts, (int, float)):
            continue
        played_at_secs = int(ts / 1000) if ts > 10_000_000_000 else int(ts)
        seconds = val.get("listenedSeconds")
        history_out.append({
            **_hydrate_track(tid, tracks_map.get(tid, {})),
            "played_at_secs": played_at_secs,
            "listened_seconds": int(seconds) if type(seconds) in (float, int) and 0 < seconds < 2**53 else 0,
        })

    history_out.sort(key=lambda item: item["played_at_secs"], reverse=True)

    liked_set: set[str] = set()
    yt_indices: dict[str, int | None] = {}
    yt_dates: dict[str, int] = {}
    liked_db = dbs.get("goymusic-liked", {})
    for store_name, id_fields in (
        ("yt_liked", ("trackId", "videoId")),
        ("yandex_liked", ("trackId", "yandexId")),
    ):
        for _k, val in liked_db.get(store_name, []):
            if not isinstance(val, dict):
                continue
            for field in id_fields:
                tid = val.get(field)
                if isinstance(tid, str) and tid:
                    liked_set.add(tid)
                    if store_name == "yt_liked":
                        index = val.get("originalIndex")
                        yt_indices[tid] = index if type(index) is int else None
                        date = val.get("likedAt")
                        if type(date) in (int, float) and 1 <= date < 2**53:
                            yt_dates[tid] = int(date)
                    break

    liked_ids = sorted(liked_set)
    liked_tracks = []
    for tid in sorted(liked_ids, key=lambda key: (yt_indices.get(key) is None, yt_indices.get(key))):
        if tid not in tracks_map:
            continue
        row = {**_hydrate_track(tid, tracks_map[tid]), "youtube_liked": tid in yt_indices}
        if tid in yt_dates:
            row["liked_at_ms"] = yt_dates[tid]
        liked_tracks.append(row)

    local_overrides = _local_overrides(dbs.get("goymusic-overrides", {}).get("overrides", []))
    return {
        "history": history_out,
        "liked_ids": liked_ids,
        "liked_tracks": liked_tracks,
        "soundcloud_likes": _soundcloud_likes(liked_db.get("sc_liked", []), tracks_map),
        "local_overrides": local_overrides,
        "local_track_metadata": _local_track_metadata(tracks_map, local_overrides, local_ids),
    }


def _copy_leveldb_to_temp(src_dir: str, dst_dir: str) -> bool:
    if not os.path.isdir(src_dir):
        return False
    copied_any = False
    for name in os.listdir(src_dir):
        if name.upper() == "LOCK":
            continue
        src = os.path.join(src_dir, name)
        if not os.path.isfile(src):
            continue
        dst = os.path.join(dst_dir, name)
        try:
            shutil.copy2(src, dst)
            copied_any = True
        except OSError:
            continue
    return copied_any


def _read_songs_path(electron_dir: str) -> str | None:
    cfg = os.path.join(electron_dir, "window-config.json")
    if not os.path.isfile(cfg):
        return None
    try:
        with open(cfg, "r", encoding="utf-8") as f:
            data = json.load(f)
        val = data.get("songsPath") if isinstance(data, dict) else None
        if isinstance(val, str) and val.strip():
            return val.strip()
    except (OSError, ValueError):
        pass
    return None


def _check_json_auth(path: str, required_key: str | None = None) -> bool:
    if not os.path.isfile(path):
        return False
    try:
        if os.path.getsize(path) <= 2:
            return False
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
        if not isinstance(data, dict) or not data:
            return False
        if required_key is not None:
            val = data.get(required_key)
            return isinstance(val, str) and bool(val.strip())
        return True
    except (OSError, ValueError):
        return False


def _check_sc_auth(electron_dir: str) -> bool:
    cookies_path = os.path.join(electron_dir, "Partitions", "soundcloud", "Network", "Cookies")
    if not os.path.isfile(cookies_path):
        return False
    try:
        if os.path.getsize(cookies_path) == 0:
            return False
    except OSError:
        return False
    import sqlite3

    # Check cookie presence via COUNT(*) on a temp copy; never read cookie values.
    tmp_dir = tempfile.mkdtemp(prefix="goymusic_sc_ck_")
    try:
        dst = os.path.join(tmp_dir, "Cookies")
        shutil.copy2(cookies_path, dst)
        conn = sqlite3.connect(dst)
        try:
            row = conn.execute(
                "SELECT COUNT(*) FROM cookies "
                "WHERE host_key LIKE '%soundcloud%' AND name = 'oauth_token'"
            ).fetchone()
            return bool(row and row[0] > 0)
        finally:
            conn.close()
    except (OSError, sqlite3.Error):
        return False
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


def read_electron_data(electron_dir: str | None = None, *, local_ids: Any = None) -> dict[str, Any]:
    """Read Electron history, liked IDs/tracks, auth flags, and songs_path safely."""
    base = electron_dir or get_electron_data_dir()
    empty_auth = {"youtube": False, "soundcloud": False, "yandex": False}
    if not base or not os.path.isdir(base):
        return {
            "history": [],
            "liked_ids": [],
            "liked_tracks": [],
            "soundcloud_likes": [],
            "local_overrides": [],
            "auth": empty_auth,
            "songs_path": None,
        }

    auth = {
        "youtube": (
            _check_json_auth(os.path.join(base, "browser.json"))
            or _check_json_auth(os.path.join(base, "oauth.json"))
        ),
        "soundcloud": _check_sc_auth(base),
        "yandex": _check_json_auth(os.path.join(base, "yandex.json"), required_key="token"),
    }
    songs_path = _read_songs_path(base)
    if songs_path is None:
        default_songs_path = os.path.join(base, "songs")
        if os.path.isdir(default_songs_path):
            songs_path = default_songs_path

    idb_src = os.path.join(base, "IndexedDB", "file__0.indexeddb.leveldb")
    hydrated: dict[str, Any] = {"history": [], "liked_ids": [], "liked_tracks": [], "soundcloud_likes": [], "local_overrides": []}
    if os.path.isdir(idb_src):
        tmp_dir = tempfile.mkdtemp(prefix="goymusic_idb_sync_")
        try:
            if _copy_leveldb_to_temp(idb_src, tmp_dir):
                hydrated = hydrate_electron_dbs(
                    extract_idb_databases(read_leveldb_dir(tmp_dir)), local_ids
                )
        finally:
            shutil.rmtree(tmp_dir, ignore_errors=True)

    return {
        "history": hydrated["history"],
        "liked_ids": hydrated["liked_ids"],
        "liked_tracks": hydrated["liked_tracks"],
        "soundcloud_likes": hydrated["soundcloud_likes"],
        "local_overrides": hydrated["local_overrides"],
        "local_track_metadata": hydrated.get("local_track_metadata", []),
        "auth": auth,
        "songs_path": songs_path,
    }


def import_electron_data(request: dict[str, Any], ctx: Any) -> None:
    """JSON-RPC handler for `import_electron_data`."""
    ctx.write(_import_reply(ctx.call_id, request.get("local_track_ids")))


def _read_once(request: dict[str, Any]) -> dict[str, Any]:
    call_id = request.get("callId")
    if request.get("command") != "import_electron_data" or type(call_id) is not int:
        return {"status": "error", "message": "Invalid import request", "callId": call_id}
    return _import_reply(call_id, request.get("local_track_ids"))


def _import_reply(call_id: Any, local_ids: Any) -> dict[str, Any]:
    try:
        data = read_electron_data(local_ids=local_ids)
        return {"status": "ok", "callId": call_id, **data}
    except Exception:
        return {"status": "error", "message": "Electron import failed", "callId": call_id}


def _response_line(response: dict[str, Any]) -> bytes:
    try:
        text = json.dumps(response, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
    except (TypeError, ValueError):
        text = json.dumps({"status": "error", "message": "Invalid import data", "callId": response.get("callId")})
    text = text.replace("\u0085", "\\u0085").replace("\u2028", "\\u2028").replace("\u2029", "\\u2029")
    return text.encode("utf-8", errors="replace") + b"\n"


if __name__ == "__main__":
    request = json.loads(sys.stdin.buffer.readline())
    sys.stdout.buffer.write(_response_line(_read_once(request)))
