"""Проверки первого обращения к необязательным зависимостям."""
from pathlib import Path
import subprocess
import sys
import tempfile
import textwrap
import unittest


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

    def test_first_use_reuses_dependencies_and_preserves_comments_reads(self):
        self.run_isolated("""
            assert 'pytubefix' not in sys.modules and 'yt_dlp' not in sys.modules
            with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                deps = list(pool.map(lambda _: api._pytubefix_dependencies(), range(16)))
            assert all(dep is deps[0] for dep in deps)
            from pytubefix.sig_nsig.node_runner import NodeRunner
            assert NodeRunner.close is not deps[0].original_close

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
