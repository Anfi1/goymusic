import contextlib
import importlib.util
import io
import os
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch


COMMAND = 'sc_catalog_bootstrap'


def load_api(native):
    name = f'bootstrap_fixture_{native}'
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name('api.py'))
    api = importlib.util.module_from_spec(spec)
    with tempfile.TemporaryDirectory() as root:
        with (
            patch.dict(os.environ, GOYMUSIC_USER_DATA=root, GOYMUSIC_LAZY_STREAM_HELPERS='1'),
            patch.dict(sys.modules, {name: api}),
            patch.object(sys, 'stdin', io.TextIOWrapper(io.BytesIO())),
            patch.object(sys, 'stdout', io.TextIOWrapper(io.BytesIO())),
        ):
            os.environ.pop('GOYMUSIC_ELECTRON_PROFILE', None)
            os.environ.pop('GOYMUSIC_DIRECT_IFINDEX', None)
            if native:
                os.environ['GOYMUSIC_NATIVE_CLIENT'] = native
            else:
                os.environ.pop('GOYMUSIC_NATIVE_CLIENT', None)
            spec.loader.exec_module(api)
    return api


class SoundCloudCatalogBootstrap(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.api = load_api('override')

    def test_command_is_exposed_only_to_native_clients(self):
        self.assertIn(COMMAND, self.api.COMMANDS)
        electron = load_api(None)
        self.assertNotIn(COMMAND, electron.COMMANDS)
        with patch.object(electron, 'safe_print') as reply:
            electron.handle_request({'command': COMMAND, 'callId': 'electron'})
        reply.assert_called_once_with({
            'status': 'error', 'message': f'Unknown command: {COMMAND}', 'callId': 'electron',
        })

    def test_force_accepts_only_json_true_and_returns_public_id(self):
        for fields, expected in (({}, False), ({'force': 1}, False), ({'force': 'true'}, False), ({'force': True}, True)):
            with (
                self.subTest(fields=fields),
                patch.object(self.api, 'get_sc_client_id', return_value='fixture_public_id') as resolve,
                patch.object(self.api, 'safe_print') as reply,
            ):
                self.api.handle_request({'command': COMMAND, 'callId': 'native', **fields})
                resolve.assert_called_once_with(force=expected)
                reply.assert_called_once_with({
                    'status': 'ok', 'scClientId': 'fixture_public_id', 'callId': 'native',
                })

    def test_empty_and_raised_errors_are_generic(self):
        for options in ({'return_value': ''}, {'side_effect': RuntimeError('private fixture detail')}):
            stderr = io.StringIO()
            with (
                patch.object(self.api, 'get_sc_client_id', **options),
                patch.object(self.api, 'safe_print') as reply,
                contextlib.redirect_stderr(stderr),
            ):
                self.api.handle_request({'command': COMMAND, 'callId': 'native'})
            reply.assert_called_once_with({
                'status': 'error', 'message': 'SoundCloud client ID unavailable', 'callId': 'native',
            })
            self.assertEqual(stderr.getvalue(), '')

    def test_playback_reuses_ready_native_setting_once_without_a_second_lookup(self):
        hint = 'a' * 32
        for api, value, cached, expected in (
            (self.api, hint, None, hint), (self.api, hint, 'previous', 'previous'),
            (self.api, None, 'previous', 'previous'), (self.api, 'x' * 129, None, None),
            (self.api, [hint], None, None), (self.api, '/' * 32, None, None),
            (load_api(None), hint, None, None),
        ):
            replies, observed = [], []
            ctx = api.CommandContext('fixture', replies.append, None, None, lambda: False)

            def lookup(*args):
                observed.append(api.get_sc_client_id() if expected else getattr(api.thread_local, 'sc_catalog_hint', None))
                raise api.ScUnauthorizedError('HTTP 401')

            with (
                self.subTest(expected=expected == hint),
                patch.object(api, '_sc_client_id', cached),
                patch.object(api, '_sc_rejected_catalog_hint', None),
                patch.object(api.requests, 'get', side_effect=AssertionError('unexpected network call')) as http,
                patch.object(api._soundcloud, 'get_authorized_stream', side_effect=lookup),
            ):
                api.sc_stream({'catalogClientId': value}, ctx)
                self.assertEqual(observed, [expected])
                self.assertEqual(replies, [{'status': 'unauthorized', 'callId': 'fixture'}])
                self.assertEqual(api._sc_client_id, cached)
                self.assertIsNone(getattr(api.thread_local, 'sc_catalog_hint', None))
                self.assertEqual(api._sc_rejected_catalog_hint, hint if expected == hint else None)
                http.assert_not_called()

    def test_rejected_hint_is_not_replayed_on_the_next_request(self):
        hint = 'b' * 32
        api = self.api
        ctx = api.CommandContext('fixture', lambda _: None, None, None, lambda: False)
        seen = []

        def lookup(*args):
            seen.append(api.get_sc_client_id())
            raise api.ScUnauthorizedError('HTTP 401')

        with (
            patch.object(api, '_sc_client_id', None),
            patch.object(api, '_sc_rejected_catalog_hint', None),
            patch.object(api.requests, 'get', side_effect=RuntimeError('offline')) as http,
            patch.object(api._soundcloud, 'get_authorized_stream', side_effect=lookup),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            api.sc_stream({'catalogClientId': hint}, ctx)
            http.assert_not_called()
            api.sc_stream({'catalogClientId': hint}, ctx)
            http.assert_called_once()
            self.assertEqual(seen, [hint, None])

    def test_existing_resolver_does_not_log_bootstrap_errors(self):
        stderr = io.StringIO()
        with (
            patch.object(self.api, '_sc_client_id', None),
            patch.object(self.api.requests, 'get', side_effect=RuntimeError('private fixture detail')) as get,
            patch.object(self.api, 'safe_print') as reply,
            contextlib.redirect_stderr(stderr),
        ):
            self.api.handle_request({'command': COMMAND, 'callId': 'native'})
        get.assert_called_once()
        self.assertEqual(reply.call_args.args[0]['status'], 'error')
        self.assertEqual(stderr.getvalue(), '')

    def test_cancellation_prevents_lookup_or_suppresses_result(self):
        for starts_cancelled in (False, True):
            cancelled = threading.Event()
            if starts_cancelled:
                cancelled.set()

            def resolve(**kwargs):
                cancelled.set()
                return 'fixture_public_id'

            replies = []
            ctx = self.api.CommandContext('native', replies.append, None, None, cancelled.is_set)
            with patch.object(self.api, 'get_sc_client_id', side_effect=resolve) as lookup:
                self.api.sc_catalog_bootstrap({}, ctx)
            self.assertEqual(lookup.call_count, int(not starts_cancelled))
            self.assertEqual(replies, [])


if __name__ == '__main__':
    unittest.main()
