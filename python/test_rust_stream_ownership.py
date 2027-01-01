from concurrent.futures import Future
import os
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import api


TRACK = "fixture0001"
OTHER_TRACK = "fixture0002"
NOW = 1_800_000_000
EXPIRY = NOW + 73
UPSTREAM = f"https://audio.invalid/fixture?expire={EXPIRY}"
LOCAL = "http://127.0.0.1:8123/fixture"


class RustStreamOwnership(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.dict(
            os.environ,
            GOYMUSIC_RUST_STREAM_STORE="1",
            GOYMUSIC_NATIVE_PROGRESSIVE="1",
            GOYMUSIC_NATIVE_STREAM_CACHE="1",
            GOYMUSIC_STREAM_PROXY="1",
            GOYMUSIC_LAZY_STREAM_HELPERS="1",
        ))
        self.context = SimpleNamespace(call_id="fixture", is_cancelled=lambda: False)
        self.scope = self.enterContext(patch.object(api, "_native_stream_scope", return_value="stamp-a"))
        self.emit = self.enterContext(patch.object(api, "safe_print"))
        self.enterContext(patch.object(api, "_auth_data", {"fixture": True}))
        self.enterContext(patch.object(api, "_auth_type", "browser"))
        self.enterContext(patch.object(api, "_fast_cooldown_until", 0))
        self.enterContext(patch.object(api, "_fast_last_skip_at", 0))
        self.enterContext(patch.object(api, "_fast_consecutive_skips", 0))
        self.enterContext(patch.object(api, "_ptf_pot_cache", {}))
        self.enterContext(patch.object(api, "_last_native_route", (None, None)))
        self.enterContext(patch.object(api, "_last_playback_resolver", None))
        self.enterContext(patch.object(api.time, "time", return_value=NOW))
        self.enterContext(patch.object(api._youtube_watch, "retry_after", return_value=0))
        proxy = self.proxy = Mock()
        proxy.register.return_value = LOCAL
        self.enterContext(patch.dict(os.environ, GOYMUSIC_RUST_CACHE_RETRY="0"))
        self.enterContext(patch.object(api, "_stream_proxy", return_value=proxy))
        self.resolve = self.enterContext(patch.object(
            api, "_resolve_fast_full", return_value=(UPSTREAM, -3.0, TRACK, None, None),
        ))
        self.enterContext(patch.object(api, "_extract_player_meta", return_value=(None, None, None)))
        self.enterContext(patch.object(api, "_submit_playback", side_effect=self.fake_submit))
        self.enterContext(patch.object(api, "_wait_playback", side_effect=lambda ctx, pending: (pending, set())))
        self.fallback = self.enterContext(patch.object(api, "_race_youtube_stream", return_value=(UPSTREAM, "fixture")))

    @staticmethod
    def fake_submit(ctx, work, *args, metadata=False, **kwargs):
        if metadata:
            return None
        future = Future()
        future.set_result(work())
        return future

    def response(self, **args):
        with patch.object(api, "_native_stream_store", side_effect=AssertionError("Python store accessed")):
            api.get_stream_url({"videoId": TRACK, "playback": True, **args}, self.context)
        self.emit.assert_called_once()
        return self.emit.call_args.args[0]

    def test_auth_scope_is_only_sent_with_both_flags(self):
        with patch.object(api, "try_load_auth", return_value=True) as load:
            api.load_auth({}, self.context)
            load.assert_called_once_with(force=True)
            self.assertEqual(self.emit.call_args.args[0]["nativeStreamScope"], "stamp-a")
            for flag in ("GOYMUSIC_RUST_STREAM_STORE", "GOYMUSIC_NATIVE_PROGRESSIVE"):
                with self.subTest(flag=flag), patch.dict(os.environ, {flag: "0"}):
                    api.load_auth({}, self.context)
                    self.assertNotIn("nativeStreamScope", self.emit.call_args.args[0])

    def test_ownership_disables_python_database_even_on_clear(self):
        store_factory = Mock(side_effect=AssertionError("Python database created"))
        with patch.dict(sys.modules, {"native_stream_store": SimpleNamespace(StreamStore=store_factory)}):
            self.assertIsNone(api._native_stream_store())
            context = SimpleNamespace(emit=Mock())
            with patch.object(api, "_stream_cache_epoch", 0):
                api._clear_native_streams({}, context)
                self.assertEqual(api._stream_cache_epoch, 1)
            context.emit.assert_called_once_with({"status": "ok"})
            store_factory.assert_not_called()

    def test_fresh_resolution_sends_scope_and_ttl_with_both_routes(self):
        result = self.response()
        self.assertEqual(result["nativeStreamScope"], "stamp-a")
        self.assertEqual(result["streamExpires"], EXPIRY)
        self.assertEqual(result["nativeMedia"], UPSTREAM)
        self.assertEqual(result["url"], LOCAL)
        self.assertEqual(result["loudness"], -3.0)
        self.fallback.assert_not_called()

    def test_skip_fast_returns_only_the_fallback_address_without_scope(self):
        result = self.response(skipFast=True)
        self.assertEqual(result["url"], LOCAL)
        self.assertEqual(result["streamExpires"], EXPIRY)
        self.assertNotIn("nativeMedia", result)
        self.assertNotIn("nativeStreamScope", result)
        self.resolve.assert_not_called()
        self.scope.assert_not_called()

    @patch.dict(os.environ, GOYMUSIC_RUST_CACHE_RETRY="1")
    def test_retry_for_rust_keeps_active_proxy_and_exposes_only_cache_candidate(self):
        self.proxy.is_allowed_upstream_url.return_value = True
        result = self.response(skipFast=True)
        self.assertEqual(result["url"], LOCAL)
        self.assertEqual(result["nativeCacheMedia"], UPSTREAM)
        self.assertEqual(result["nativeStreamScope"], "stamp-a")
        self.assertEqual(result["streamExpires"], EXPIRY)
        self.assertNotIn("nativeMedia", result)

    @patch.dict(os.environ, GOYMUSIC_RUST_CACHE_RETRY="1")
    def test_retry_after_profile_change_cannot_fill_rust_cache(self):
        self.scope.side_effect = ("stamp-a", "stamp-b")
        result = self.response(skipFast=True)
        self.assertEqual(result["url"], LOCAL)
        self.assertNotIn("nativeStreamScope", result)
        self.assertNotIn("nativeCacheMedia", result)

    @patch.dict(os.environ, GOYMUSIC_RUST_CACHE_RETRY="1")
    def test_retry_without_eligible_upstream_keeps_only_live_route(self):
        for url, allowed in ((UPSTREAM, False), (LOCAL, True),
                             (UPSTREAM.replace(str(EXPIRY), str(NOW + 5)), True)):
            with self.subTest(allowed=allowed):
                self.emit.reset_mock()
                self.proxy.is_allowed_upstream_url.return_value = allowed
                self.fallback.return_value = (url, "fixture")
                result = self.response(skipFast=True)
                self.assertEqual(result["url"], LOCAL)
                self.assertNotIn("nativeCacheMedia", result)
                self.assertNotIn("nativeMedia", result)

    def test_alternate_track_has_no_cache_scope(self):
        self.resolve.return_value = (UPSTREAM, None, OTHER_TRACK, None, None)
        result = self.response()
        self.assertEqual(result["videoId"], OTHER_TRACK)
        self.assertEqual(result["url"], LOCAL)
        self.assertNotIn("nativeStreamScope", result)

    def test_scope_change_while_resolving_prevents_cache_write(self):
        self.scope.side_effect = ("stamp-a", "stamp-b")
        result = self.response()
        self.assertEqual(result["status"], "ok")
        self.assertEqual(result["streamExpires"], EXPIRY)
        self.assertEqual(result["url"], LOCAL)
        self.assertNotIn("nativeStreamScope", result)
