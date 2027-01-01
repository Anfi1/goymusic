import os
import tempfile
import threading
import unittest
from concurrent.futures import Future, ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import api
from backend.yandex import yandex_track_dict, yandex_recommendations


class NativePlayback(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(patch.dict(os.environ, GOYMUSIC_LAZY_STREAM_HELPERS='1'))
        self.ctx = SimpleNamespace(call_id='fixture', is_cancelled=lambda: False)
        self.req = dict(videoId='testaudioA0', playback=True)
        for key in ('_fast_cooldown_until', '_fast_consecutive_skips', '_fast_last_skip_at'):
            stack.enter_context(patch.object(api, key, 0))
        stack.enter_context(patch.object(api, '_auth_type', None))
        stack.enter_context(patch.object(api, '_auth_data', None))
        stack.enter_context(patch.object(api, '_last_playback_resolver', None))
        stack.enter_context(patch.object(api, '_last_native_route', (None, None)))
        self.emit = stack.enter_context(patch.object(api, 'safe_print'))
        self.proxy = stack.enter_context(patch.object(api, '_stream_proxy')).return_value
        self.fast = stack.enter_context(patch.object(api, '_resolve_fast_full', return_value=None))
        self.resolve = stack.enter_context(patch.object(api, '_race_youtube_stream'))
        self.meta = stack.enter_context(patch.object(api, 'get_api'))
        self.meta.return_value._send_request.return_value = {}

    def test_signed_lifetime_is_read_before_registering_proxy(self):
        import base64
        import json
        with patch.object(api.time, 'time', return_value=1000):
            self.assertEqual(api._stream_expiry('https://example.test/a?expire=1050&exp=1120', 210), 1050)
            self.assertEqual(api._stream_expiry('https://example.test/a', 21600), 1600)
            policy = {'Statement': [{'Condition': {'DateLessThan': {'AWS:EpochTime': 1080}}}]}
            encoded = base64.b64encode(json.dumps(policy).encode()).decode().translate(str.maketrans('+=/', '-_~'))
            self.assertEqual(api._stream_expiry('https://example.test/a?Policy=' + encoded, 210), 1080)
            self.assertEqual(api._stream_expiry('https://example.test/a?Policy=bogus', 210), 0)

    @unittest.skipUnless(os.name == 'nt', 'DPAPI')
    def test_native_disk_cache_reissues_proxy_and_retries_only_with_new_url(self):
        import time
        url = 'https://r1.googlevideo.com/fake?expire=' + str(int(time.time()) + 2700)
        self.resolve.return_value = (url, 'visionos')
        self.proxy.is_allowed_upstream_url.return_value = True
        self.proxy.register.side_effect = ['first', 'second', 'third', 'fourth']
        with tempfile.TemporaryDirectory() as root, patch.object(api, 'USER_DATA_DIR', root), \
                patch.dict(os.environ, GOYMUSIC_NATIVE_STREAM_CACHE='1', GOYMUSIC_STREAM_PROXY='1'):
            api.get_stream_url(self.req, self.ctx)
            self.assertEqual(self.emit.call_args.args[0]['url'], 'first')
            self.resolve.reset_mock()
            api.get_stream_url(self.req, self.ctx)
            self.resolve.assert_not_called()
            self.assertEqual(self.emit.call_args.args[0]['url'], 'second')
            self.assertTrue(all(call.args == (url,) for call in self.proxy.register.call_args_list))
            self.resolve.return_value = ('https://r1.googlevideo.com/another', 'other')
            api.get_stream_url(dict(self.req, skipFast=True), self.ctx)
            self.assertTrue(self.resolve.called)
            self.assertIsNone(api._native_stream_store().get(api._native_stream_scope(), self.req['videoId']))
            api.get_stream_url(self.req, self.ctx)
            api._clear_native_streams({}, Mock())
            self.assertIsNone(api._native_stream_store().get(api._native_stream_scope(), self.req['videoId']))

    def test_active_session_starts_with_account_for_play_and_prefetch(self):
        self.fast.return_value = ('ready', None, 'testaudioA0', {}, {})
        with patch.object(api, '_auth_type', 'browser'), patch.object(api, '_auth_data', {'fixture': True}):
            for prefetch in (False, True):
                api.get_stream_url(dict(self.req, prefetch=prefetch), self.ctx)
        self.assertEqual(self.fast.call_count, 2)
        self.resolve.assert_not_called()

    def test_primary_hit_does_not_start_helpers(self):
        self.resolve.return_value = ('fixture', 'visionos')
        api.get_stream_url(self.req, self.ctx)
        self.proxy.register.assert_called_once_with('fixture')
        self.fast.assert_not_called()
        self.assertEqual(self.emit.call_args.args[0]['status'], 'ok')

    def test_saturated_resolvers_do_not_hold_a_ready_url(self):
        admission = threading.BoundedSemaphore(1)
        busy = threading.Event()
        self.resolve.return_value = ('ready', 'visionos')
        self.meta.return_value._send_request.return_value = {
            'audioConfig': {'loudnessDb': -5.5},
            'playbackTracking': {
                'videostatsWatchtimeUrl': {'baseUrl': 'watchtime-fixture'},
                'videostatsPlaybackUrl': {'baseUrl': 'playback-fixture'},
            },
        }

        def finish(job):
            future = Future()
            future.set_result(job())
            return future

        def submit_and_fill_resolver_queue(job):
            future = finish(job)
            self.assertTrue(admission.acquire(blocking=False))
            busy.set()
            return future

        with patch.object(api, '_playback_admission', admission), \
             patch.object(api, '_playback_executor', SimpleNamespace(submit=submit_and_fill_resolver_queue)), \
             patch.object(api, '_playback_metadata_admission', threading.BoundedSemaphore(1)), \
             patch.object(api, '_playback_metadata_executor', SimpleNamespace(submit=finish)), \
             ThreadPoolExecutor(max_workers=1) as request_pool:
            response = request_pool.submit(api.get_stream_url, self.req, self.ctx)
            try:
                self.assertTrue(busy.wait(2))
                response.result(timeout=1)
            finally:
                if busy.is_set():
                    admission.release()

        reply = self.emit.call_args.args[0]
        self.proxy.register.assert_called_once_with('ready')
        self.assertEqual(reply['loudness'], 1.5)
        self.assertEqual(reply['watchtimeUrl'], 'watchtime-fixture')
        self.assertEqual(reply['playbackUrl'], 'playback-fixture')
        self.fast.assert_not_called()

    def test_primary_can_finish_when_metadata_queue_is_full(self):
        admission = threading.BoundedSemaphore(1)
        admission.acquire()
        self.resolve.return_value = ('ready', 'visionos')
        with patch.object(api, '_playback_metadata_admission', admission), \
             patch.object(api, '_playback_metadata_executor') as metadata:
            api.get_stream_url(self.req, self.ctx)
        self.proxy.register.assert_called_once_with('ready')
        self.assertIsNone(self.emit.call_args.args[0]['loudness'])
        self.meta.assert_not_called()
        metadata.submit.assert_not_called()

    def test_foreground_miss_reuses_first_attempt(self):
        self.resolve.side_effect = [(None, 'visionos'), ('fallback', 'web')]
        api.get_stream_url(self.req, self.ctx)
        self.fast.assert_called_once()
        self.assertTrue(self.resolve.call_args.kwargs['primary'].done())
        self.proxy.register.assert_called_once_with('fallback')

    def test_retry_avoids_the_failed_route_even_after_prefetch(self):
        self.resolve.return_value = ('fixture', 'visionos')
        api.get_stream_url(self.req, self.ctx)
        api.get_stream_url(dict(self.req, videoId='testaudioA1', prefetch=True), self.ctx)
        api.get_stream_url(dict(self.req, skipFast=True), self.ctx)
        self.assertEqual(self.resolve.call_args.kwargs['retry_route'], 'visionos')

    def test_prefetch_miss_never_launches_fallback(self):
        self.resolve.return_value = (None, 'visionos')
        api.get_stream_url(dict(self.req, prefetch=True), self.ctx)
        self.fast.assert_not_called()
        self.meta.assert_not_called()
        self.assertEqual(self.emit.call_args.args[0]['code'], 'prefetch_miss')

    def test_late_primary_does_not_wait_for_slow_alternative(self):
        primary, meta, fast = Future(), Future(), Future()
        primary.set_result(('late', 'visionos'))
        meta.set_result((1.5, None, None))
        with patch.object(api, '_submit_playback', side_effect=[primary, meta, fast]), \
             patch.object(api, '_wait_playback', side_effect=[TimeoutError(), ({primary}, {fast})]) as wait:
            api.get_stream_url(self.req, self.ctx)
        self.assertEqual(wait.call_args.args[1], {primary, fast})
        self.assertFalse(fast.done())
        self.proxy.register.assert_called_once_with('late')
        self.assertEqual(self.emit.call_args.args[0]['loudness'], 1.5)


class ChartPortrait(unittest.TestCase):
    def test_only_header_is_needed_for_a_chart(self):
        youtube = Mock()
        ctx = SimpleNamespace(emit=Mock(), get_api=lambda: youtube)
        thumbnails = [{'url': 'small'}, {'url': 'large'}]
        for header in ['musicImmersiveHeaderRenderer', 'musicVisualHeaderRenderer']:
            youtube._send_request.return_value = {'header': {header: {
                'thumbnail': {'musicThumbnailRenderer': {'thumbnail': {'thumbnails': thumbnails}}}
            }}}
            api.catalog.get_artist({'artistId': 'UC' + 'a' * 22, 'portraitOnly': True}, ctx)
            self.assertEqual(ctx.emit.call_args.args[0]['thumbUrl'], 'large')
        self.assertEqual(youtube._send_request.call_count, 2)
        youtube.get_artist.assert_not_called()


class NativeYandex(unittest.TestCase):
    def test_stream_limit_and_disconnected_account_do_not_try_a_second_route(self):
        import requests
        client = Mock()
        ctx = SimpleNamespace(emit=Mock(), get_yandex_client=lambda: client)
        for status in (429, 401):
            response = requests.Response()
            response.status_code = status
            with patch.object(api.yandex.requests, 'get', return_value=response):
                api.yandex.yandex_stream_url({'yandexId': '42'}, ctx)
            reply = ctx.emit.call_args.args[0]
            if status == 429:
                self.assertEqual(reply['code'], 'rate_limited')
            else:
                self.assertEqual(reply['message'], 'not authenticated')
        client.tracks_download_info.assert_not_called()

    def test_live_worker_observes_native_account_change_and_logout(self):
        with tempfile.TemporaryDirectory() as root:
            profile = Path(root) / 'yandex_token.txt'
            first = SimpleNamespace(token='fixture-a')
            second = SimpleNamespace(token='fixture-b')
            with patch.dict(os.environ, GOYMUSIC_NATIVE_YANDEX_FILE=str(profile)), \
                 patch.object(api, '_yandex_client', first), \
                 patch.object(api, '_new_yandex_client', return_value=second) as new:
                profile.write_text(first.token, encoding='utf-8')
                self.assertIs(api.get_yandex_client(), first)
                profile.write_text(second.token, encoding='utf-8')
                self.assertIs(api.get_yandex_client(), second)
                profile.write_text('', encoding='utf-8')
                self.assertIsNone(api.get_yandex_client())
                new.assert_called_once_with(second.token)

    def test_imports_yandex_only_electron_profile_and_respects_local_logout(self):
        account = SimpleNamespace(me=SimpleNamespace(account=object()))
        with tempfile.TemporaryDirectory() as root:
            base = Path(root)
            shared = base / 'roaming' / 'goymusic' / 'yandex.json'
            profile = base / 'native' / 'yandex_token.txt'
            shared.parent.mkdir(parents=True)
            shared.write_text('{"token":"fixture"}', encoding='utf-8')
            original = shared.read_bytes()
            with patch.dict(os.environ, APPDATA=str(base / 'roaming'), GOYMUSIC_NATIVE_YANDEX_FILE=str(profile)), \
                 patch.object(api, 'YANDEX_FILE', str(base / 'native' / 'yandex.json')), \
                 patch.object(api, '_yandex_client', None), \
                 patch.object(api, '_new_yandex_client', return_value=account) as new:
                self.assertIs(api.get_yandex_client(), account)
                self.assertEqual(profile.read_text(encoding='utf-8'), 'fixture')
                new.assert_called_once_with('fixture')

                api.yandex_logout({}, SimpleNamespace(emit=Mock()))
                self.assertIsNone(api.get_yandex_client(force=True))
                self.assertEqual(profile.read_text(encoding='utf-8'), '')
                self.assertEqual(shared.read_bytes(), original)
                new.assert_called_once_with('fixture')

    def test_import_does_not_replace_a_concurrently_saved_native_choice(self):
        account = SimpleNamespace(me=SimpleNamespace(account=object()))
        with tempfile.TemporaryDirectory() as root:
            base = Path(root)
            shared = base / 'roaming' / 'goymusic' / 'yandex.json'
            profile = base / 'native' / 'yandex_token.txt'
            shared.parent.mkdir(parents=True)
            profile.parent.mkdir()
            shared.write_text('{"token":"fixture"}', encoding='utf-8')

            def validate(token):
                if token == 'fixture':
                    profile.write_text('picked', encoding='utf-8')
                return account

            with patch.dict(os.environ, APPDATA=str(base / 'roaming'), GOYMUSIC_NATIVE_YANDEX_FILE=str(profile)), \
                 patch.object(api, 'YANDEX_FILE', str(base / 'native' / 'yandex.json')), \
                 patch.object(api, '_yandex_client', None), \
                 patch.object(api, '_new_yandex_client', side_effect=validate) as new:
                self.assertIs(api.get_yandex_client(), account)
                self.assertEqual(profile.read_text(encoding='utf-8'), 'picked')
                self.assertEqual([call.args for call in new.call_args_list], [('fixture',), ('picked',)])

    def test_account_update_failure_and_sign_out_are_local(self):
        emit = Mock()
        ctx = SimpleNamespace(emit=emit)
        account = SimpleNamespace(me=SimpleNamespace(account=object()))
        with tempfile.TemporaryDirectory() as root:
            profile = Path(root) / 'deck' / 'account'
            shared = Path(root) / 'shared'
            shared.write_text('{"token":"fixture"}')
            original = shared.read_bytes()
            with patch.dict(os.environ, GOYMUSIC_NATIVE_YANDEX_FILE=str(profile)), \
                 patch.object(api, 'YANDEX_FILE', str(shared)), \
                 patch.object(api, '_yandex_client', None), \
                 patch.object(api, '_new_yandex_client', return_value=account) as new:
                self.assertIs(api.get_yandex_client(), account)
                updated = SimpleNamespace(token='new', me=account.me)
                new.return_value = updated
                api.yandex_native_reload(dict(token='new'), ctx)
                emit.assert_called_with(dict(status='ok', connected=True))
                new.side_effect = ValueError()
                api.yandex_native_reload(dict(token='bad'), ctx)
                self.assertEqual(emit.call_args.args[0]['status'], 'error')
                self.assertIs(api.get_yandex_client(), updated)
                self.assertEqual(profile.read_text(), 'new')
                api.yandex_native_reload(dict(token=''), ctx)
                emit.assert_called_with(dict(status='ok', connected=False))
                self.assertIsNone(api.get_yandex_client(force=True))
                self.assertEqual(shared.read_bytes(), original)

    def test_empty_similar_list_falls_back_to_radio_without_seed_or_duplicates(self):
        client = Mock()
        client.tracks_similar.return_value = None
        client.rotor_station_tracks.return_value = SimpleNamespace(sequence=[
            SimpleNamespace(track=SimpleNamespace(id=n, title='Fixture')) for n in [1, 7, 7, 9]
        ])
        ctx = SimpleNamespace(get_yandex_client=lambda: client, emit=Mock(), is_cancelled=lambda: False)
        yandex_recommendations(dict(yandexId='1'), ctx)
        client.rotor_station_tracks.assert_called_once_with('track:1')
        self.assertEqual([row['yandexId'] for row in ctx.emit.call_args.args[0]['results']], ['7', '9'])
        client.tracks_similar.return_value = SimpleNamespace(similar_tracks=[SimpleNamespace(id=8, title='Ready')])
        yandex_recommendations(dict(yandexId='1'), ctx)
        client.rotor_station_tracks.assert_called_once()
        self.assertEqual(ctx.emit.call_args.args[0]['results'][0]['yandexId'], '8')

    def test_disabled_tracks_stay_disabled(self):
        for state in (True, False, None):
            track = SimpleNamespace(id=1, title='Fixture', available=state)
            self.assertIs(yandex_track_dict(track)['isAvailable'], state)
