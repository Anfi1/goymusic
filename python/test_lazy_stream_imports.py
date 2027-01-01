"""Проверки первого обращения к необязательным зависимостям."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from unittest.mock import patch


class LazyStreamImports(unittest.TestCase):
    def run_isolated(self, body):
        setup = """
            import concurrent.futures
            import io
            import os
            import socket
            import sys
            from unittest.mock import patch

            def no_network(*args, **kwargs):
                raise AssertionError('Network is disabled')

            socket.socket.connect = no_network
            socket.socket.connect_ex = no_network
            socket.getaddrinfo = no_network
            os.environ['GOYMUSIC_USER_DATA'] = sys.argv[2]
            os.environ['GOYMUSIC_LAZY_STREAM_HELPERS'] = '1'
            os.environ['GOYMUSIC_ELECTRON_PROFILE'] = os.path.join(sys.argv[2], 'electron')
            os.environ['APPDATA'] = sys.argv[2]
            os.environ.pop('GOYMUSIC_DIRECT_IFINDEX', None)
            sys.path.insert(0, sys.argv[1])
            import api
        """
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                [sys.executable, "-I", "-B", "-c", textwrap.dedent(setup) + textwrap.dedent(body),
                 str(Path(__file__).resolve().parent), directory],
                capture_output=True, text=True, timeout=30,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_restarted_native_worker_respects_local_logout_until_reconnect(self):
        for native in ("override", ""):
            with self.subTest(native=bool(native)), patch.dict(os.environ, {
                "GOYMUSIC_NATIVE_CLIENT": native,
                "GOYMUSIC_NATIVE_YOUTUBE_SIGNED_OUT": "1",
            }):
                self.run_isolated("""
                    from pathlib import Path
                    root = Path(sys.argv[2])
                    handoff = root / 'electron'
                    handoff.mkdir()
                    shared = handoff / 'browser.json'
                    shared.write_text('{"fixture":true}', encoding='utf-8')
                    if not api.NATIVE_CLIENT:
                        (root / 'browser.json').write_bytes(shared.read_bytes())
                    assert api.try_load_auth() is (not api.NATIVE_CLIENT)
                    assert api.try_load_auth(force=True)
                    assert api.try_load_auth()
                    assert shared.read_text(encoding='utf-8') == '{"fixture":true}'
                """)

    def test_idle_uses_catalog_without_loading_audio_dependencies(self):
        self.run_isolated("""
            class Library:
                def get_library_playlists(self, **args):
                    return [{'playlistId': 'fixture', 'title': 'Fixture'}]

            replies = []
            with patch.object(api, 'get_api', return_value=Library()), patch.object(api, 'safe_print', replies.append):
                api.handle_request({'command': 'get_library', 'callId': 'fixture'})
            assert replies[0]['status'] == 'ok', replies
            with patch.object(sys, 'stdin', io.StringIO()):
                api.main()
            assert 'pytubefix' not in sys.modules
            assert 'yt_dlp' not in sys.modules
            assert 'electron_sync' not in sys.modules
            assert 'stream_proxy' not in sys.modules
            assert api._stream_proxy() is api.stream_proxy
            with patch('electron_sync.import_electron_data') as run:
                api.COMMANDS['import_electron_data']({}, None)
                run.assert_called_once_with({}, None)
        """)

    def test_auth_fallback_checks_electron_path_without_loading_importer(self):
        self.run_isolated("""
            from pathlib import Path
            from backend.profile_paths import get_electron_data_dir

            explicit = Path(os.environ['GOYMUSIC_ELECTRON_PROFILE'])
            explicit.mkdir()
            appdata = Path(os.environ['APPDATA']) / 'GoyMusic'
            appdata.mkdir()
            assert get_electron_data_dir() == str(explicit)
            with patch.dict(os.environ, GOYMUSIC_ELECTRON_PROFILE=''):
                assert get_electron_data_dir() == str(appdata)
            expected = (str(explicit / 'browser.json'), str(explicit / 'oauth.json'))
            with patch.object(api, 'NATIVE_CLIENT', 'override'):
                assert list(api._google_auth_profiles())[-1] == expected
                assert not api.try_load_auth(force=True)
            assert api._legacy_yandex_token(True) == ''
            assert 'electron_sync' not in sys.modules
            assert 'sqlite3' not in sys.modules

            import electron_sync
            assert electron_sync.get_electron_data_dir is get_electron_data_dir
            assert 'sqlite3' not in sys.modules
        """)

    def test_packaged_importer_can_run_as_an_isolated_script(self):
        source = Path(__file__).resolve().parent
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            packaged = root / "resources" / "python"
            (packaged / "backend").mkdir(parents=True)
            for name in ("electron_sync.py", "backend/__init__.py", "backend/profile_paths.py"):
                shutil.copyfile(source / name, packaged / name)
            result = subprocess.run(
                [sys.executable, "-I", "-B", str(packaged / "electron_sync.py")],
                input=json.dumps({"command": "import_electron_data", "callId": 15}),
                env={
                    **os.environ,
                    "APPDATA": str(root),
                    "GOYMUSIC_ELECTRON_PROFILE": str(root / "absent-electron"),
                },
                cwd=root,
                capture_output=True, text=True, timeout=30,
            )
        self.assertEqual(result.returncode, 0, result.stderr)
        reply = json.loads(result.stdout)
        self.assertEqual(reply["callId"], 15)
        self.assertEqual(reply["status"], "ok")
        self.assertEqual(reply["history"], [])

    def test_first_use_reuses_dependencies_and_preserves_comments_reads(self):
        self.run_isolated("""
            assert 'pytubefix' not in sys.modules and 'yt_dlp' not in sys.modules
            from pytubefix.sig_nsig.node_runner import NodeRunner
            original_close = NodeRunner.close
            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                deps = list(pool.map(lambda _: api._pytubefix_dependencies(), range(16)))
            assert all(dep is deps[0] for dep in deps)
            assert NodeRunner.close is original_close

            class FakeClient:
                def __init__(self, client):
                    assert client == 'WEB'
                    self.innertube_context = {}

                def next(self, video_id):
                    assert video_id == 'fixture'
                    return {'attributedDescription': {'content': 'Fixture'}}

            with patch.object(deps[0], '_PtfInnerTube', FakeClient):
                assert api._yt_comments('fixture') == {
                    'description': 'Fixture', 'comments': [], 'continuation': None,
                }
            assert 'yt_dlp' not in sys.modules
            assert api._yt_dlp() is api._yt_dlp() is sys.modules['yt_dlp']
        """)
