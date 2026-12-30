import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import api
import electron_sync


class NativeProfilesTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(TemporaryDirectory()))
        self.native = root / 'native'
        self.installed = root / 'roaming' / 'GoyMusic'
        self.handoff = root / 'electron'
        for directory in (self.native, self.installed, self.handoff):
            directory.mkdir(parents=True)

        self.native_yandex_file = self.native / 'yandex_token.txt'
        self.enterContext(patch.dict(os.environ, {
            'APPDATA': str(self.installed.parent),
            'GOYMUSIC_ELECTRON_PROFILE': '',
            'GOYMUSIC_NATIVE_YANDEX_FILE': str(self.native_yandex_file),
        }))
        self.enterContext(patch.multiple(
            api,
            USER_DATA_DIR=str(self.native),
            BROWSER_FILE=str(self.native / 'browser.json'),
            OAUTH_FILE=str(self.native / 'oauth.json'),
            YANDEX_FILE=str(self.native / 'yandex.json'),
            NATIVE_CLIENT='1',
            _auth_data=None,
            _auth_type=None,
            _auth_profile=None,
            _native_signed_out=False,
            _yandex_client=None,
        ))

    @staticmethod
    def write_json(directory, name, data):
        path = directory / name
        path.write_text(json.dumps(data), encoding='utf-8')
        return path

    def test_oauth_only_uses_installed_profile_and_existing_scope(self):
        oauth = self.write_json(self.installed, 'oauth.json', {'example': 'oauth'})
        self.assertTrue(api.try_load_auth())
        self.assertEqual(api._auth_type, 'oauth')
        self.assertEqual(api._auth_profile[1], str(oauth))
        stat = oauth.stat()
        scope = [os.environ.get('GOYMUSIC_DIRECT_IFINDEX', ''), None,
                 (stat.st_ino, stat.st_mtime_ns, stat.st_size)]
        self.assertEqual(api._native_stream_scope(), repr(scope))

    def test_explicit_handoff_controls_google_and_electron_import(self):
        self.write_json(self.installed, 'browser.json', {'example': 'installed'})
        self.write_json(self.handoff, 'oauth.json', {'example': 'provided'})
        os.environ['GOYMUSIC_ELECTRON_PROFILE'] = str(self.handoff)
        self.assertTrue(api.try_load_auth())
        self.assertEqual(api._auth_data, {'example': 'provided'})
        self.assertTrue(electron_sync.read_electron_data()['auth']['youtube'])
        self.write_json(self.handoff, 'browser.json', {'example': 'browser'})
        self.assertTrue(api.try_load_auth(force=True))
        self.assertEqual(api._auth_type, 'browser')

    def test_empty_handoff_does_not_fall_back_to_installed_account(self):
        self.write_json(self.installed, 'browser.json', {'example': 'installed'})
        self.write_json(self.installed, 'yandex.json', {'token': 'installed-fixture'})
        for source in (self.handoff, self.handoff / 'missing'):
            with self.subTest(source=source):
                os.environ['GOYMUSIC_ELECTRON_PROFILE'] = str(source)
                self.assertFalse(api.try_load_auth(force=True))
                self.assertFalse(electron_sync.read_electron_data()['auth']['youtube'])
                with patch.object(api, '_new_yandex_client') as create_yandex:
                    self.assertIsNone(api.get_yandex_client(force=True))
                    create_yandex.assert_not_called()

    def test_native_google_profile_has_priority_and_override_stays_isolated(self):
        self.write_json(self.installed, 'browser.json', {'example': 'installed'})
        api.NATIVE_CLIENT = 'override'
        self.assertFalse(api.try_load_auth())
        self.write_json(self.native, 'oauth.json', {'example': 'native'})
        os.environ['GOYMUSIC_ELECTRON_PROFILE'] = str(self.installed)
        self.assertTrue(api.try_load_auth())
        self.assertEqual(api._auth_data, {'example': 'native'})

    def test_google_sign_out_does_not_modify_electron_profile(self):
        oauth = self.write_json(self.installed, 'oauth.json', {'example': 'oauth'})
        before = oauth.read_bytes()
        self.assertTrue(api.try_load_auth())
        with patch.object(api, 'safe_print'):
            api.native_logout({}, SimpleNamespace(call_id=1))
        self.assertFalse(api.try_load_auth())
        self.assertEqual(oauth.read_bytes(), before)
        self.assertTrue(api.try_load_auth(force=True))

    def test_native_logout_refuses_electron_process(self):
        profile = self.write_json(self.installed, 'browser.json', {'example': 'fixture'})
        with patch.object(api, 'NATIVE_CLIENT', None), patch.object(api, 'logout') as logout:
            ctx = Mock()
            api.native_logout({}, ctx)
            logout.assert_not_called()
            self.assertEqual(ctx.emit.call_args.args[0]['status'], 'error')
            self.assertTrue(profile.exists())

    def test_yandex_handoff_does_not_require_google_and_clear_stays_local(self):
        self.write_json(self.installed, 'yandex.json', {'token': 'installed-fixture'})
        legacy = self.write_json(self.handoff, 'yandex.json', {'token': 'handoff-fixture'})
        before = legacy.read_bytes()
        os.environ['GOYMUSIC_ELECTRON_PROFILE'] = str(self.handoff)
        client = SimpleNamespace(me=SimpleNamespace(account=SimpleNamespace(uid=123)))
        with patch.object(api, '_new_yandex_client', return_value=client) as create_yandex:
            self.assertFalse(api.try_load_auth())
            self.assertIs(api.get_yandex_client(force=True), client)
            create_yandex.assert_called_once_with('handoff-fixture')
            self.assertEqual(self.native_yandex_file.read_text(encoding='utf-8'), 'handoff-fixture')
            ctx = Mock()
            api.yandex_logout({}, ctx)
            ctx.emit.assert_called_once_with({'status': 'ok', 'connected': False})
            self.assertIsNone(api.get_yandex_client(force=True))
            self.assertEqual(self.native_yandex_file.read_text(encoding='utf-8'), '')
            self.assertEqual(legacy.read_bytes(), before)
