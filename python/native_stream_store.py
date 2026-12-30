import ctypes
from contextlib import closing, contextmanager
from ctypes import wintypes
from functools import lru_cache
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import time


_MAX_ENTRIES = 128
_CRYPTPROTECT_UI_FORBIDDEN = 1
_CACHE_ERRORS = (OSError, sqlite3.Error, ValueError, TypeError, OverflowError)


class _DataBlob(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("data", ctypes.c_void_p)]


@lru_cache(maxsize=1)
def _dpapi_functions():
    if sys.platform != "win32":
        raise OSError("DPAPI unavailable")

    crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
    protect = crypt32.CryptProtectData
    unprotect = crypt32.CryptUnprotectData
    blob = ctypes.POINTER(_DataBlob)
    for function in (protect, unprotect):
        function.argtypes = [blob, ctypes.c_void_p, blob, ctypes.c_void_p,
                             ctypes.c_void_p, wintypes.DWORD, blob]
        function.restype = wintypes.BOOL

    local_free = ctypes.WinDLL("kernel32").LocalFree
    local_free.argtypes = [ctypes.c_void_p]
    local_free.restype = ctypes.c_void_p
    return protect, unprotect, local_free


def _protect(data: bytes, key: bytes, *, decrypt: bool = False) -> bytes:
    protect, unprotect, local_free = _dpapi_functions()
    function = unprotect if decrypt else protect
    data_buffer = ctypes.create_string_buffer(data)
    key_buffer = ctypes.create_string_buffer(key)
    source = _DataBlob(len(data), ctypes.addressof(data_buffer))
    # Дополнительные параметры DPAPI привязывают запись к паре аккаунта и трека.
    entropy = _DataBlob(len(key), ctypes.addressof(key_buffer))
    result = _DataBlob()
    if not function(ctypes.byref(source), None, ctypes.byref(entropy), None, None,
                    _CRYPTPROTECT_UI_FORBIDDEN, ctypes.byref(result)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        return ctypes.string_at(result.data, result.size)
    finally:
        local_free(result.data)


def _key(scope: str, track: str) -> bytes:
    return hashlib.sha256(json.dumps([scope, track]).encode("ascii")).digest()


class StreamStore:
    def __init__(self, path):
        self._path = Path(path)

    @contextmanager
    def _connect(self):
        with closing(sqlite3.connect(self._path, timeout=0.05)) as db, db:
            yield db

    def put(self, scope: str, track: str, url: str, loudness: float | None, expires: int) -> None:
        now = int(time.time())
        if type(expires) is not int or expires <= now or not url:
            return
        try:
            key = _key(scope, track)
            payload = json.dumps([url, loudness, expires], allow_nan=False).encode("ascii")
            protected = _protect(payload, key)
            with self._connect() as db:
                db.execute("""
                    CREATE TABLE IF NOT EXISTS streams (
                        cache_key BLOB PRIMARY KEY NOT NULL,
                        protected BLOB NOT NULL,
                        expires INTEGER NOT NULL
                    )
                """)
                db.execute("DELETE FROM streams WHERE expires <= ?", (now,))
                db.execute(
                    "INSERT OR REPLACE INTO streams (cache_key, protected, expires) VALUES (?, ?, ?)",
                    (key, protected, expires),
                )
                db.execute("""
                    DELETE FROM streams WHERE rowid IN (
                        SELECT rowid FROM streams ORDER BY rowid DESC LIMIT -1 OFFSET ?
                    )
                """, (_MAX_ENTRIES,))
        except _CACHE_ERRORS:
            return

    def get(self, scope: str, track: str) -> tuple[str, float | None, int] | None:
        try:
            if not self._path.is_file():
                return None
            key = _key(scope, track)
            with self._connect() as db:
                row = db.execute(
                    "SELECT protected, expires FROM streams WHERE cache_key = ? AND expires > ?",
                    (key, int(time.time())),
                ).fetchone()
            if row is None:
                return None
            url, loudness, expires = json.loads(_protect(row[0], key, decrypt=True))
            if expires != row[1] or expires <= int(time.time()):
                return None
            return url, loudness, expires
        except _CACHE_ERRORS:
            return None

    def invalidate(self, scope: str, track: str) -> None:
        self._delete("DELETE FROM streams WHERE cache_key = ?", (_key(scope, track),))

    def clear(self) -> None:
        self._delete("DELETE FROM streams")

    def _delete(self, query, parameters=()):
        try:
            if self._path.is_file():
                with self._connect() as db:
                    db.execute(query, parameters)
        except _CACHE_ERRORS:
            return
