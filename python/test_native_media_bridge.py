import os
import time
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

import api


UPSTREAM = "https://audio.invalid/fixture"
LOCAL = "http://127.0.0.1:8123/fixture"


class NativeMediaBridge(unittest.TestCase):
    def setUp(self):
        self.proxy = Mock()
        self.proxy.register.return_value = LOCAL
        self.proxy.is_allowed_upstream_url.return_value = True
        self.enterContext(patch.object(api, "_stream_proxy", return_value=self.proxy))
        self.enterContext(patch.dict(os.environ, GOYMUSIC_NATIVE_PROGRESSIVE="1"))

    def test_native_opt_in_preserves_local_fallback(self):
        self.assertEqual(api._playback_addresses(UPSTREAM, True, False), {
            "url": LOCAL,
            "nativeMedia": UPSTREAM,
        })
        self.proxy.register.assert_called_once_with(UPSTREAM)

    def test_non_native_disabled_and_retry_use_only_the_local_route(self):
        self.assertEqual(api._playback_addresses(UPSTREAM, False, False), {"url": LOCAL})
        self.assertEqual(api._playback_addresses(UPSTREAM, True, True), {"url": LOCAL})
        with patch.dict(os.environ, GOYMUSIC_NATIVE_PROGRESSIVE="0"):
            self.assertEqual(api._playback_addresses(UPSTREAM, True, False), {"url": LOCAL})

    def test_no_extra_address_for_insecure_or_unproxied_input(self):
        self.assertEqual(
            api._playback_addresses("http://audio.invalid/fixture", True, False), {"url": LOCAL},
        )
        self.proxy.register.return_value = UPSTREAM
        self.assertEqual(api._playback_addresses(UPSTREAM, True, False), {"url": UPSTREAM})

    def test_native_cache_hit_keeps_local_route_without_resolving_again(self):
        video_id = "fixture0001"
        expiry = int(time.time()) + 3600
        store = Mock()
        store.get.return_value = (UPSTREAM, -3.0, expiry)
        context = SimpleNamespace(call_id="fixture", is_cancelled=lambda: False)
        with (
            patch.dict(os.environ, GOYMUSIC_LAZY_STREAM_HELPERS="1"),
            patch.object(api, "_native_stream_store", return_value=store),
            patch.object(api, "_native_stream_scope", return_value="fixture"),
            patch.object(api, "_submit_playback", side_effect=AssertionError("unexpected resolve")),
            patch.object(api, "_youtube_watch") as watch,
            patch.object(api, "safe_print") as emit,
        ):
            request = {"videoId": video_id, "playback": True}
            api.get_stream_url(request, context)
            emit.assert_called_once_with({
                "status": "ok", "url": LOCAL, "nativeMedia": UPSTREAM,
                "loudness": -3.0, "videoId": video_id, "streamExpires": expiry, "callId": "fixture",
            })
            emit.reset_mock()
            with patch.dict(os.environ, GOYMUSIC_NATIVE_PROGRESSIVE="0"):
                api.get_stream_url(request, context)
            self.assertEqual(emit.call_args.args[0]["url"], LOCAL)
            self.assertNotIn("nativeMedia", emit.call_args.args[0])
        store.get.assert_called_with("fixture", video_id)
        store.invalidate.assert_not_called()
        watch.retry_after.assert_not_called()
