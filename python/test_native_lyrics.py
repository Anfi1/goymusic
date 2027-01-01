"""Synthetic tests for the provider boundary between the native client and Python."""

import concurrent.futures
import contextlib
import io
import os
import sys
import types
import unittest
from unittest.mock import Mock, patch

from backend import lyrics
from backend.context import CommandContext


class InlineExecutor:
    def __init__(self, *, max_workers):
        self.max_workers = max_workers

    def submit(self, provider):
        future = concurrent.futures.Future()
        try:
            future.set_result(provider())
        except Exception as error:
            future.set_exception(error)
        return future

    def shutdown(self, **_kwargs):
        pass


class NativeLyricsSourcesTests(unittest.TestCase):
    def setUp(self):
        stack = contextlib.ExitStack()
        self.addCleanup(stack.close)
        self.netease = Mock(return_value=None)
        self.youtube = Mock()
        self.youtube.get_watch_playlist.return_value = {"lyrics": "fixture-browse"}
        self.youtube.get_lyrics.return_value = None
        self.yandex = Mock(return_value=None)
        self.cancelled = Mock(return_value=False)
        self.genius = stack.enter_context(patch.object(lyrics, "fetch_genius_lyrics", return_value=None))
        self.overflow = stack.enter_context(patch.object(lyrics, "fetch_lyrics_ovh", return_value=None))
        self.get = stack.enter_context(patch.object(
            lyrics.requests, "get", side_effect=AssertionError("unexpected HTTP call"),
        ))
        stack.enter_context(patch.dict(sys.modules, {"syncedlyrics": types.SimpleNamespace(search=self.netease)}))
        stack.enter_context(patch.object(lyrics.concurrent.futures, "ThreadPoolExecutor", InlineExecutor))
        stack.enter_context(patch.dict(os.environ, {"GOYMUSIC_NATIVE_CLIENT": "override"}))

    def lookup(self, **overrides):
        replies = []
        ctx = CommandContext(
            42, replies.append, lambda: self.youtube, self.yandex, self.cancelled,
        )
        lyrics.get_lyrics({
            "artist": "Fixture Artist", "title": "Fixture Track", "videoId": "fixture-video",
            **overrides,
        }, ctx)
        self.assertEqual(len(replies), 1)
        self.assertEqual(replies[0]["callId"], 42)
        return replies[0]

    def test_native_fallback_uses_timed_youtube_before_genius_and_skips_native_sources(self):
        self.netease.return_value = "[00:01.00]fixture plain"
        self.youtube.get_lyrics.return_value = {
            "hasTimestamps": True,
            "lyrics": [types.SimpleNamespace(text="fixture synced", start_time=1234)],
        }
        reply = self.lookup(nativeLyricsSources=True, nativeHasPlain=True)
        self.assertEqual(reply["source"], "ytmusic")
        self.assertEqual(reply["syncedLyrics"], "[00:01.23]fixture synced")
        self.netease.assert_called_once_with("Fixture Artist Fixture Track", providers=["NetEase"], synced_only=False)
        self.get.assert_not_called()
        self.genius.assert_not_called()
        self.overflow.assert_not_called()

    def test_native_fallback_uses_netease_and_genius(self):
        self.netease.return_value = "[00:00.01]a\n[00:00.02]b\n[00:00.03]c"
        self.assertEqual(self.lookup(nativeLyricsSources=True)["source"], "netease")
        self.netease.return_value = None
        self.genius.return_value = {"plainLyrics": "fixture genius"}
        self.assertEqual(self.lookup(nativeLyricsSources=True)["source"], "genius")
        self.get.assert_not_called()
        self.overflow.assert_not_called()

    def test_native_plain_text_skips_genius_only_for_native_routing(self):
        self.genius.return_value = {"plainLyrics": "fixture genius"}
        self.assertEqual(
            self.lookup(nativeLyricsSources=True, nativeHasPlain=True)["message"],
            "Lyrics not found",
        )
        self.genius.assert_not_called()
        self.assertEqual(self.lookup(nativeLyricsSources=True, nativeHasPlain=1)["source"], "genius")
        self.assertEqual(self.lookup(nativeHasPlain=True)["source"], "genius")

    def test_native_fallback_preserves_instrumental_and_not_found(self):
        self.youtube.get_lyrics.return_value = {
            "hasTimestamps": True,
            "lyrics": [types.SimpleNamespace(text="♪", start_time=0)],
        }
        reply = self.lookup(nativeLyricsSources=True)
        self.assertEqual(reply, {
            "status": "ok", "source": "ytmusic", "plainLyrics": None,
            "syncedLyrics": None, "instrumental": True, "callId": 42,
        })
        self.youtube.get_lyrics.return_value = None
        self.assertEqual(self.lookup(nativeLyricsSources=True)["message"], "Lyrics not found")
        self.get.assert_not_called()
        self.overflow.assert_not_called()

    def test_native_yandex_remains_first_and_its_error_does_not_log_the_link(self):
        client = self.yandex.return_value = Mock()
        link = "https://fixture.invalid/opaque-resource"
        client.tracks_lyrics.return_value = types.SimpleNamespace(download_url=link)
        self.get.side_effect = None
        self.get.return_value = types.SimpleNamespace(text="[00:01.20]fixture yandex")
        reply = self.lookup(nativeLyricsSources=True, nativeHasPlain=True, yandexId=123)
        self.assertEqual(reply["source"], "yandex")
        self.assertEqual(reply["plainLyrics"], "fixture yandex")
        client.tracks_lyrics.assert_called_once_with("123", format_="LRC")
        self.netease.assert_not_called()

        self.get.side_effect = RuntimeError(link)
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            self.assertEqual(self.lookup(nativeLyricsSources=True, yandexId=123)["message"], "Lyrics not found")
        self.assertIn("yandex source failed", stderr.getvalue())
        self.assertNotIn(link, stderr.getvalue())

    def test_native_yandex_only_returns_the_yandex_result_or_a_miss(self):
        client = self.yandex.return_value = Mock()
        flags = {"nativeLyricsSources": True, "nativeYandexOnly": True}
        self.netease.return_value = "[00:00.01]a\n[00:00.02]b\n[00:00.03]c"
        self.genius.return_value = {"plainLyrics": "fixture genius"}

        client.tracks_lyrics.return_value = None
        self.assertEqual(self.lookup(yandexId=123, **flags)["message"], "Lyrics not found")
        self.assertEqual(self.lookup(**flags)["message"], "Lyrics not found")
        self.get.assert_not_called()
        link = "https://fixture.invalid/yandex-lrc"
        client.tracks_lyrics.return_value = types.SimpleNamespace(download_url=link)
        self.get.side_effect = None
        self.get.return_value = types.SimpleNamespace(text="[00:01.20]fixture yandex")
        reply = self.lookup(yandexId=123, **flags)
        self.assertEqual(reply["source"], "yandex")
        self.assertEqual(reply["plainLyrics"], "fixture yandex")
        self.get.assert_called_once_with(link, timeout=8)
        self.netease.assert_not_called()
        self.youtube.get_watch_playlist.assert_not_called()
        self.genius.assert_not_called()
        self.overflow.assert_not_called()

    def test_yandex_only_flag_requires_native_routing_and_a_json_boolean(self):
        self.netease.return_value = "[00:00.01]a\n[00:00.02]b\n[00:00.03]c"
        self.assertEqual(self.lookup(nativeYandexOnly=True)["source"], "netease")
        self.assertEqual(self.lookup(nativeLyricsSources=True, nativeYandexOnly=1)["source"], "netease")
        with patch.dict(os.environ, {"GOYMUSIC_NATIVE_CLIENT": ""}):
            self.assertEqual(self.lookup(nativeLyricsSources=True, nativeYandexOnly=True)["source"], "netease")

    def test_legacy_or_non_native_commands_keep_all_previous_sources(self):
        for native_flag, request in [
            ("1", {}), ("override", {"nativeLyricsSources": 1}),
            ("", {"nativeLyricsSources": True}),
        ]:
            with self.subTest(native_flag=native_flag, request=request), patch.dict(
                os.environ, {"GOYMUSIC_NATIVE_CLIENT": native_flag},
            ):
                self.get.reset_mock()
                self.overflow.reset_mock()
                self.get.side_effect = None
                self.get.return_value = types.SimpleNamespace(status_code=404)
                self.overflow.return_value = {"plainLyrics": "fixture ovh"}
                self.assertEqual(self.lookup(**request)["source"], "lyrics.ovh")
                self.assertEqual(self.get.call_count, 2)
                self.assertEqual(self.get.call_args_list[0].args[0], "https://lrclib.net/api/get")
                self.assertEqual(self.get.call_args_list[1].args[0], "https://lrclib.net/api/search")
                self.overflow.assert_called_once_with("Fixture Artist", "Fixture Track")

    def test_cancelled_lookup_does_not_start_a_provider(self):
        self.cancelled.return_value = True
        self.assertEqual(self.lookup(nativeLyricsSources=True)["message"], "Cancelled by client")
        self.get.assert_not_called()
        self.genius.assert_not_called()
        self.overflow.assert_not_called()
        self.netease.assert_not_called()
