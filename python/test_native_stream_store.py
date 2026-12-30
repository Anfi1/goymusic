from contextlib import closing
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
import time
import unittest
from unittest.mock import patch

import native_stream_store
from native_stream_store import StreamStore


class StreamStoreUnavailableTests(unittest.TestCase):
    def test_protection_failure_creates_no_database(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "streams.sqlite3"
            store = StreamStore(path)
            with patch.object(native_stream_store, "_dpapi_functions", side_effect=OSError):
                store.put("profile-a", "track-a", "https://example.invalid/a", None, int(time.time()) + 3600)
            self.assertIsNone(store.get("profile-a", "track-a"))
            store.invalidate("profile-a", "track-a")
            store.clear()
            self.assertFalse(path.exists())


@unittest.skipUnless(sys.platform == "win32", "DPAPI")
class StreamStoreTests(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "streams.sqlite3"
        self.store = StreamStore(self.path)
        self.now = int(time.time())
        self.expires = self.now + 3600
        self.url = "https://example.invalid/media?sample=local-test"

    def test_reopens_encrypted_data_and_isolates_scopes(self):
        self.store.put("profile-private", "track-private", self.url, -4.25, self.expires)
        reopened = StreamStore(self.path)
        self.assertEqual(reopened.get("profile-private", "track-private"), (self.url, -4.25, self.expires))
        self.assertIsNone(reopened.get("profile-other", "track-private"))
        self.assertIsNone(reopened.get("profile-private", "track-other"))
        for path in self.path.parent.iterdir():
            raw = path.read_bytes()
            for value in (self.url, "profile-private", "track-private"):
                self.assertNotIn(value.encode(), raw)

    def test_replaces_existing_entry_and_uses_absolute_expiry(self):
        self.store.put("profile-a", "track-a", self.url, None, self.expires)
        self.store.put("profile-a", "track-a", self.url + "2", 0, self.expires + 1)
        self.assertEqual(self.store.get("profile-a", "track-a"), (self.url + "2", 0, self.expires + 1))
        with patch.object(native_stream_store.time, "time", return_value=self.expires + 1):
            self.assertIsNone(self.store.get("profile-a", "track-a"))
            self.store.put("profile-a", "track-b", self.url, None, self.expires + 2)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("SELECT expires FROM streams").fetchall(), [(self.expires + 2,)])

    def test_invalidate_and_clear(self):
        for scope in ("profile-a", "profile-b"):
            self.store.put(scope, "track-a", self.url, None, self.expires)
        self.store.invalidate("profile-a", "track-a")
        self.assertIsNone(self.store.get("profile-a", "track-a"))
        self.assertEqual(self.store.get("profile-b", "track-a"), (self.url, None, self.expires))
        self.store.clear()
        self.assertIsNone(StreamStore(self.path).get("profile-b", "track-a"))

    def test_bounds_total_entries_and_keeps_recent_writes(self):
        self.store.put("profile-a", "oldest", self.url, None, self.expires)
        self.store.put("profile-a", "updated", self.url, None, self.expires)
        for index in range(127):
            self.store.put("profile-b", str(index), self.url, None, self.expires)
        self.assertIsNone(self.store.get("profile-a", "oldest"))
        self.store.put("profile-a", "updated", self.url, 1, self.expires)
        self.store.put("profile-c", "latest", self.url, None, self.expires)
        self.assertIsNone(self.store.get("profile-b", "0"))
        self.assertEqual(self.store.get("profile-a", "updated"), (self.url, 1, self.expires))
        self.assertEqual(self.store.get("profile-c", "latest"), (self.url, None, self.expires))
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM streams").fetchone(), (128,))

    def test_skips_locked_database_and_can_retry(self):
        self.store.put("profile-a", "track-a", self.url, None, self.expires)
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("BEGIN EXCLUSIVE")
            self.store.put("profile-a", "track-b", self.url, None, self.expires)
            self.assertIsNone(self.store.get("profile-a", "track-a"))
        self.assertIsNone(self.store.get("profile-a", "track-b"))
        self.store.put("profile-a", "track-b", self.url, None, self.expires)
        self.assertEqual(self.store.get("profile-a", "track-b"), (self.url, None, self.expires))

    def test_rejects_modified_metadata_and_payload(self):
        self.store.put("profile-a", "track-a", self.url, None, self.expires)
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("UPDATE streams SET expires = ?", (self.expires + 1,))
        self.assertIsNone(self.store.get("profile-a", "track-a"))
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("UPDATE streams SET protected = ?", (b"invalid",))
        self.assertIsNone(self.store.get("profile-a", "track-a"))


if __name__ == "__main__":
    unittest.main()
