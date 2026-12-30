"""Unit tests for pure-Python Electron IndexedDB/LevelDB reader."""

from __future__ import annotations

import json
import os
import shutil
import sqlite3
import struct
import tempfile
import unittest
from unittest.mock import patch

import electron_sync as es


class IsolatedImportTests(unittest.TestCase):
    def test_isolated_import_preserves_call_id_and_local_selection(self):
        with patch.object(es, "read_electron_data", return_value={"history": [{"title": "Тест"}]}) as read:
            reply = es._read_once({"callId": 2, "command": "import_electron_data", "local_track_ids": ["one"]})
        read.assert_called_once_with(local_ids=["one"])
        self.assertEqual(reply, {"status": "ok", "callId": 2, "history": [{"title": "Тест"}]})

    def test_import_response_is_a_single_valid_utf8_line(self):
        line = es._response_line({"callId": 15, "title": "Музыка\u2028\u0085\u2029\ud800\n!"})
        self.assertEqual(len(line.decode().splitlines()), 1)
        self.assertTrue(line.endswith(b"\n"))
        self.assertEqual(json.loads(line)["title"], "Музыка\u2028\u0085\u2029?\n!")
        invalid = json.loads(es._response_line({"callId": 15, "private": float("nan")}))
        self.assertEqual(invalid, {"callId": 15, "status": "error", "message": "Invalid import data"})

    def test_isolated_import_ignores_other_commands_and_omits_error_details(self):
        with patch.object(es, "read_electron_data", side_effect=ValueError("private path")) as read:
            self.assertEqual(es._read_once({"callId": 3, "command": "other"})["status"], "error")
            read.assert_not_called()
            reply = es._read_once({"callId": 4, "command": "import_electron_data"})
            self.assertEqual(reply["callId"], 4)
            self.assertEqual(reply["status"], "error")
            self.assertNotIn("private path", str(reply))


class LocalOverrideImportTests(unittest.TestCase):
    def test_local_track_cards_use_only_bound_or_requested_ids_and_public_artwork(self) -> None:
        rows = [("abcdefghijk", {"id": "abcdefghijk", "title": "Title", "artists": ["Artist"],
                                "thumbUrl": "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg?fixture=1"}),
                ("mnopqrstuvw", {"id": "mnopqrstuvw", "title": "Another",
                                "thumbUrl": "https://i.ytimg.com.invalid/image.jpg"}),
                ("zyxwvutsrqp", {"id": "zyxwvutsrqp", "title": "Unrelated"})]
        dbs = {"goymusic-tracks": {"tracks": rows}, "goymusic-overrides": {"overrides": [
            ("abcdefghijk", {"videoId": "abcdefghijk", "filename": "fixture.opus"}),
        ]}}
        data = es.hydrate_electron_dbs(dbs, ["mnopqrstuvw"])
        self.assertEqual(data["local_track_metadata"], [
            {"id": "abcdefghijk", "title": "Title", "artist": "Artist", "duration": "",
             "artwork": "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg"},
            {"id": "mnopqrstuvw", "title": "Another", "artist": "", "duration": "", "artwork": None},
        ])

    def test_import_projects_only_safe_override_metadata(self) -> None:
        ident = "abcdefghijk"
        mark = {"videoId": ident, "filename": "song.opus", "gainDb": 0.0,
                "gainMeasured": True, "addedAt": 5, "sourceUrl": "fixture-private"}
        old = {**mark, "filename": "old.opus", "addedAt": 4}
        dbs = {"goymusic-overrides": {"overrides": [
            (ident, old), (ident, mark), (ident, {**mark, "filename": "../wrong.opus", "addedAt": 6}),
            ("different-key", mark), ("invalid-id", {**mark, "videoId": "invalid-id"}),
        ]}}
        self.assertEqual(es.hydrate_electron_dbs(dbs)["local_overrides"], [{
            "videoId": ident, "filename": "song.opus", "gainDb": 0.0,
            "gainMeasured": True, "addedAt": 5,
        }])


def _encode_varint(n: int) -> bytes:
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def _snappy_literal(data: bytes) -> bytes:
    length = len(data)
    if length <= 60:
        return bytes([(length - 1) << 2]) + data
    n = length - 1
    byte_count = (n.bit_length() + 7) // 8
    tag = (59 + byte_count) << 2
    return bytes([tag]) + n.to_bytes(byte_count, "little") + data


def _build_log_record(entries: list[tuple[int, bytes, bytes]], seq: int) -> bytes:
    """Build a single FULL LevelDB .log physical record."""
    body = bytearray(struct.pack("<QI", seq, len(entries)))
    for val_type, key, val in entries:
        body.append(val_type)
        body.extend(_encode_varint(len(key)))
        body.extend(key)
        if val_type == 1:
            body.extend(_encode_varint(len(val)))
            body.extend(val)
    header = struct.pack("<IHB", 0, len(body), 1)  # crc=0, FULL=1
    return header + bytes(body)


def _build_sstable_block(entries: list[tuple[bytes, bytes]]) -> bytes:
    buf = bytearray()
    for key, val in entries:
        buf.extend(_encode_varint(0))
        buf.extend(_encode_varint(len(key)))
        buf.extend(_encode_varint(len(val)))
        buf.extend(key)
        buf.extend(val)
    buf.extend(struct.pack("<I", 0))  # restart[0] = 0
    buf.extend(struct.pack("<I", 1))  # num_restarts = 1
    return bytes(buf)


def _build_ldb(entries: list[tuple[bytes, int, int, bytes]], snappy: bool = False) -> bytes:
    """Build a minimal valid LevelDB .ldb file with one data block."""
    internal_entries = [
        (key + struct.pack("<Q", (seq << 8) | val_type), val)
        for key, seq, val_type, val in entries
    ]
    data_block = _build_sstable_block(internal_entries)
    if snappy:
        # Wrap uncompressed payload as a single Snappy literal for deterministic test encoding.
        payload = _encode_varint(len(data_block)) + _snappy_literal(data_block)
        compression = 1
    else:
        payload = data_block
        compression = 0
    data_handle = _encode_varint(0) + _encode_varint(len(payload))
    data_section = payload + bytes([compression]) + b"\x00\x00\x00\x00"

    index_block = _build_sstable_block([(b"\xff", data_handle)])
    idx_off = len(data_section)
    idx_section = index_block + b"\x00" + b"\x00\x00\x00\x00"

    meta_off = idx_off + len(idx_section)
    meta_block = _build_sstable_block([])
    meta_section = meta_block + b"\x00" + b"\x00\x00\x00\x00"

    handles = (
        _encode_varint(meta_off)
        + _encode_varint(len(meta_block))
        + _encode_varint(idx_off)
        + _encode_varint(len(index_block))
    )
    footer = handles.ljust(40, b"\x00") + es._TABLE_MAGIC
    return data_section + idx_section + meta_section + footer


class IndexedDbProjectionTests(unittest.TestCase):
    def test_rows_before_metadata_keep_order_and_skip_unwanted_stores(self):
        def encoded_name(name):
            return _encode_varint(len(name)) + name.encode("utf-16-be")

        def object_key(store, key):
            return bytes((0, 1, store, 1, 1)) + encoded_name(key)

        kv = {
            object_key(2, "second"): b"second",
            object_key(3, "ignored"): b"ignored",
            object_key(2, "first"): b"first",
            bytes((0, 0, 0, 0, 201)) + encoded_name("fixture") + encoded_name("goymusic-tracks"): b"\x01",
            bytes((0, 1, 0, 0, 50, 2, 0)): "tracks".encode("utf-16-be"),
            bytes((0, 1, 0, 0, 50, 3, 0)): "unrelated".encode("utf-16-be"),
        }
        with patch.object(es, "decode_idb_value", side_effect=lambda raw: raw.decode()) as decode:
            result = es.extract_idb_databases(kv)
        self.assertEqual(result, {"goymusic-tracks": {"tracks": [("second", "second"), ("first", "first")]}})
        self.assertEqual([call.args[0] for call in decode.call_args_list], [b"second", b"first"])


class TestVarintAndSnappy(unittest.TestCase):
    def test_varint_and_zigzag(self):
        for val in (0, 1, 127, 128, 300, 16384, 2**32 + 5):
            enc = _encode_varint(val)
            dec, pos = es.decode_varint(enc, 0)
            self.assertEqual(dec, val)
            self.assertEqual(pos, len(enc))

        self.assertEqual(es.decode_zigzag(0), 0)
        self.assertEqual(es.decode_zigzag(1), -1)
        self.assertEqual(es.decode_zigzag(2), 1)
        self.assertEqual(es.decode_zigzag(3), -2)

        with self.assertRaises(ValueError):
            es.decode_varint(b"\x80\x80", 0)

    def test_snappy_literals_and_copies(self):
        # Empty block.
        self.assertEqual(es.snappy_decompress(b""), b"")

        # Long literal (> 60 bytes).
        long_text = b"abcdefghijklmnopqrstuvwxyz0123456789" * 3
        comp_long = _encode_varint(len(long_text)) + _snappy_literal(long_text)
        self.assertEqual(es.snappy_decompress(comp_long), long_text)

        # Copy-1 overlapping RLE: literal "ab", then copy len=6 offset=2 -> "abababab".
        # copy-1 tag: ((len-4) << 2) | 1 | ((offset >> 8) << 5), next byte offset & 0xff.
        rle = _encode_varint(8) + _snappy_literal(b"ab") + bytes([((6 - 4) << 2) | 1, 2])
        self.assertEqual(es.snappy_decompress(rle), b"abababab")

        # Copy-2: literal "hello ", copy len=5 offset=6 -> "hello hello".
        copy2 = _encode_varint(11) + _snappy_literal(b"hello ") + bytes([((5 - 1) << 2) | 2]) + struct.pack("<H", 6)
        self.assertEqual(es.snappy_decompress(copy2), b"hello hello")

        # Copy-4: literal "xyz!", copy len=4 offset=4 -> "xyz!xyz!".
        copy4 = _encode_varint(8) + _snappy_literal(b"xyz!") + bytes([((4 - 1) << 2) | 3]) + struct.pack("<I", 4)
        self.assertEqual(es.snappy_decompress(copy4), b"xyz!xyz!")

        # Length mismatch raises.
        with self.assertRaises(ValueError):
            es.snappy_decompress(_encode_varint(5) + _snappy_literal(b"abc"))


class TestLevelDB(unittest.TestCase):
    def test_ldb_uncompressed_and_snappy(self):
        entries = [
            (b"a", 1, 1, b"v1"),
            (b"a", 2, 1, b"v2"),
            (b"b", 3, 1, b"vb"),
            (b"b", 4, 0, b""),  # delete
        ]
        for snappy in (False, True):
            raw = _build_ldb(entries, snappy=snappy)
            parsed = list(es.read_ldb_entries(raw))
            self.assertEqual(parsed, entries)

    def test_log_fragmented_records_and_dir_merge(self):
        # Fragment a single large batch across FIRST / MIDDLE / LAST.
        body = bytearray(struct.pack("<QI", 10, 1))
        val = b"Z" * 100
        body.append(1)
        body.extend(_encode_varint(3))
        body.extend(b"big")
        body.extend(_encode_varint(len(val)))
        body.extend(val)
        p1, p2, p3 = bytes(body[:40]), bytes(body[40:80]), bytes(body[80:])
        frag_log = (
            struct.pack("<IHB", 0, len(p1), 2) + p1
            + struct.pack("<IHB", 0, len(p2), 3) + p2
            + struct.pack("<IHB", 0, len(p3), 4) + p3
        )
        self.assertEqual(list(es.read_log_entries(frag_log)), [(b"big", 10, 1, val)])

        tmp = tempfile.mkdtemp(prefix="goymusic_ldb_test_")
        try:
            ldb = _build_ldb([(b"k1", 1, 1, b"old"), (b"k2", 2, 1, b"keep")], snappy=True)
            with open(os.path.join(tmp, "000005.ldb"), "wb") as f:
                f.write(ldb)
            log_raw = _build_log_record([(1, b"k1", b"new"), (0, b"k2", b"")], seq=5)
            with open(os.path.join(tmp, "000006.log"), "wb") as f:
                f.write(log_raw)
            merged = es.read_leveldb_dir(tmp)
            self.assertEqual(merged, {b"k1": b"new"})
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


class TestV8AndHydration(unittest.TestCase):
    def test_decode_blink_v8_object(self):
        # Build Blink envelope + V8 15 JSObject { id: "abc", title: "Привет", n: 42 }
        title_utf16 = "Привет".encode("utf-16-le")
        v8 = bytearray()
        v8.extend(b"\xff\x15\xfe" + b"\x00" * 12)  # Blink header + trailer offset
        v8.extend(b"\xff\x0f")  # V8 version 15
        v8.append(ord("o"))
        v8.extend(b'"\x02id"\x03abc')
        v8.extend(b'"\x05titlec' + _encode_varint(len(title_utf16)) + title_utf16)
        v8.extend(b'"\x01nI' + _encode_varint(84))  # zigzag(42) = 84
        v8.extend(b'"\x02okT')
        v8.extend(b"{\x04")
        raw = _encode_varint(1) + bytes(v8)
        decoded = es.decode_idb_value(raw)
        self.assertEqual(decoded, {"id": "abc", "title": "Привет", "n": 42, "ok": True})

    def test_hydrate_history_and_liked_union(self):
        dbs = {
            "goymusic-tracks": {
                "tracks": [
                    (
                        "yt1",
                        {
                            "id": "yt1",
                            "title": "Song One",
                            "artists": [{"name": "Artist A"}, {"name": "Artist B"}],
                            "album": "Album 1",
                            "albumId": "album1",
                            "artistIds": ["artistA", None],
                            "duration": "3:15",
                            "thumbUrl": "https://img.example/yt1.jpg",
                            "source": "youtube",
                        },
                    ),
                    (
                        "ym1",
                        {
                            "id": "ym1",
                            "title": "Song Two",
                            "artists": ["Yandex Artist"],
                            "duration": "2:40",
                            "thumbUrl": "https://img.example/ym1.jpg",
                            "source": "yandex",
                        },
                    ),
                ]
            },
            "goymusic-history": {
                "plays": [
                    (1700000100000, {"timestamp": 1700000100000, "trackId": "yt1", "listenedSeconds": 43.8}),
                    (1700000200000, {"timestamp": 1700000200000, "trackId": "ym1"}),
                ]
            },
            "goymusic-liked": {
                "yt_liked": [("yt1", {"trackId": "yt1"})],
                "sc_liked": [("sc1", {"trackId": "sc1", "scId": "sc1"})],
                "yandex_liked": [("ym1", {"trackId": "ym1", "yandexId": "ym1"}), ("yt1", {"trackId": "yt1"})],
            },
        }
        out = es.hydrate_electron_dbs(dbs)
        self.assertEqual(len(out["history"]), 2)
        self.assertEqual(out["history"][0]["id"], "ym1")
        self.assertEqual(out["history"][0]["played_at_secs"], 1700000200)
        self.assertEqual(out["history"][0]["artwork"], "https://img.example/ym1.jpg")
        self.assertEqual(out["history"][1]["artist"], "Artist A, Artist B")
        self.assertEqual(out["history"][1]["artist_ids"], ["artistA", None])
        self.assertEqual(out["history"][1]["artists"], ["Artist A", "Artist B"])
        self.assertEqual(out["history"][1]["album_id"], "album1")
        self.assertEqual(out["history"][1]["listened_seconds"], 43)
        self.assertEqual(out["history"][0]["listened_seconds"], 0)
        self.assertEqual(out["liked_ids"], ["ym1", "yt1"])
        self.assertEqual([t["id"] for t in out["liked_tracks"]], ["ym1", "yt1"])
        self.assertEqual(out["soundcloud_likes"], [])

    def test_local_track_artwork_accepts_youtube_cdn_and_strips_the_query(self):
        track = {"thumbUrl": "https://yt3.googleusercontent.com/fixture?w=120"}
        self.assertEqual(es._local_artwork(track), "https://yt3.googleusercontent.com/fixture")
        self.assertIsNone(es._local_artwork({"thumbUrl": "https://yt3.googleusercontent.com.example.com/x"}))

    def test_like_order_comes_from_electron_index_and_not_the_track_key(self):
        dbs = {
            "goymusic-tracks": {"tracks": [(k, {"id": k, "title": k}) for k in ("a", "m", "z")]},
            "goymusic-liked": {
                "yt_liked": [("a", {"trackId": "a", "originalIndex": 3, "likedAt": True}),
                             ("z", {"trackId": "z", "originalIndex": -1, "likedAt": 1_700_000_000_000})],
                "yandex_liked": [("m", {"trackId": "m", "likedAt": 1_700_000_000_000})],
            },
        }
        tracks = es.hydrate_electron_dbs(dbs)["liked_tracks"]
        self.assertEqual([(t["id"], t["youtube_liked"]) for t in tracks], [("z", True), ("a", True), ("m", False)])
        self.assertEqual([t.get("liked_at_ms") for t in tracks], [1_700_000_000_000, None, None])

    def test_soundcloud_likes_export_only_metadata_with_explicit_account_scope(self):
        track_url = "https://soundcloud.com/fixture/track"
        tracks = {
            "goymusic-tracks": {"tracks": [(track_url, {
                "id": track_url, "scId": "123", "title": "Fixture", "artists": ["Fixture Artist"],
                "thumbUrl": "https://i1.sndcdn.com/artworks-fixture.jpg?irrelevant=value",
                "duration": "3:45",
            })]},
            "goymusic-liked": {"sc_liked": [
                ("123", {"scId": "123", "trackId": track_url, "likedAt": 1700000100000, "localOnly": True}),
                ("123", {"scId": "123", "trackId": track_url, "likedAt": 1700000200000, "accountId": "soundcloud:users:100"}),
                ("123", {"scId": "123", "trackId": track_url, "likedAt": 1700000300000, "accountId": "101"}),
                ("234", {"scId": 234, "trackId": "https://soundcloud.com/fixture/another?irrelevant=value#mark"}),
                ("bogus", {"trackId": "https://soundcloud.com/fixture/private/extra"}),
            ]},
        }
        out = es.hydrate_electron_dbs(tracks)
        self.assertEqual(out["liked_ids"], [])
        self.assertEqual(out["liked_tracks"], [])
        likes = out["soundcloud_likes"]
        self.assertEqual([like["account_id"] for like in likes], [
            "soundcloud:users:101", "soundcloud:users:100", None, None,
        ])
        self.assertEqual(likes[2], {
            "source": "soundcloud",
            "urn": "soundcloud:tracks:123",
            "url": track_url,
            "account_id": None,
            "title": "Fixture",
            "artist": "Fixture Artist",
            "artwork": "https://i1.sndcdn.com/artworks-fixture.jpg",
            "duration": "3:45",
            "liked_at_ms": 1700000100000,
            "local_only": True,
        })
        self.assertEqual(likes[3]["url"], "https://soundcloud.com/fixture/another")
        self.assertIsNone(likes[3]["liked_at_ms"])
        self.assertNotIn("irrelevant", json.dumps(likes))

    def test_soundcloud_likes_do_not_accept_cross_service_urls_or_mismatched_metadata(self):
        dbs = {
            "goymusic-tracks": {"tracks": [("mismatched", {
                "id": "mismatched", "scId": "456", "title": "Another track",
                "scUrl": "https://soundcloud.com/fixture/not-matching",
            })]},
            "goymusic-liked": {"sc_liked": [
                ("123", {"scId": "123", "trackId": "mismatched", "accountId": "fixture/invalid", "likedAt": float("nan")}),
                ("garbage", {"trackId": "https://soundcloud.com.example.test/fixture/other"}),
                ("garbage2", {"trackId": "https://fixture@soundcloud.com/fixture/other"}),
            ]},
        }
        likes = es.hydrate_electron_dbs(dbs)["soundcloud_likes"]
        self.assertEqual(len(likes), 1)
        self.assertEqual(likes[0]["urn"], "soundcloud:tracks:123")
        self.assertIsNone(likes[0]["url"])
        self.assertIsNone(likes[0]["account_id"])
        self.assertIsNone(likes[0]["liked_at_ms"])
        self.assertEqual(likes[0]["title"], "")

    def test_read_electron_data_auth_flags_only_no_secrets(self):
        tmp = tempfile.mkdtemp(prefix="goymusic_sync_mock_")
        try:
            with open(os.path.join(tmp, "browser.json"), "w", encoding="utf-8") as f:
                json.dump({"cookie": "SECRET_YT"}, f)
            with open(os.path.join(tmp, "yandex.json"), "w", encoding="utf-8") as f:
                json.dump({"token": "SECRET_YM"}, f)
            with open(os.path.join(tmp, "window-config.json"), "w", encoding="utf-8") as f:
                json.dump({"songsPath": r"H:\Programs\GoyMusicSongs", "x": 10}, f)

            ck_dir = os.path.join(tmp, "Partitions", "soundcloud", "Network")
            os.makedirs(ck_dir, exist_ok=True)
            conn = sqlite3.connect(os.path.join(ck_dir, "Cookies"))
            conn.execute("CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT)")
            conn.execute("INSERT INTO cookies VALUES ('.soundcloud.com', 'oauth_token', 'SECRET_SC')")
            conn.commit()
            conn.close()

            data = es.read_electron_data(tmp)
            serialized = json.dumps(data)
            self.assertNotIn("SECRET_", serialized)
            self.assertEqual(data["auth"], {"youtube": True, "soundcloud": True, "yandex": True})
            self.assertEqual(data["songs_path"], r"H:\Programs\GoyMusicSongs")
            self.assertEqual(data["history"], [])
            self.assertEqual(data["liked_ids"], [])
            self.assertEqual(data["liked_tracks"], [])
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
