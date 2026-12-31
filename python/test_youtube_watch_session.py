from datetime import datetime, timedelta, timezone
from email.utils import format_datetime
from types import SimpleNamespace
import unittest
import tempfile
import json
import hashlib
from pathlib import Path
from unittest.mock import patch

import requests

import api
from backend.youtube_watch import WatchSession, WatchUnavailable, scoped_profile


def response(status=200, **headers):
    reply = requests.Response()
    reply.status_code = status
    reply._content = b'<html>sample</html>'
    reply.headers.update(headers)
    return reply


class YouTubeWatchTests(unittest.TestCase):
    def setUp(self):
        self.session = WatchSession()
        self.video = 'testaudioA0'
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.browser = self.root / 'browser.json'
        auth = patch.object(api, '_auth_profile', (str(self.browser), 'unused'))
        auth.start()
        self.addCleanup(auth.stop)
        self.scope = self.root / 'youtube-watch-scope.json'
        self.scope.write_text(json.dumps({hashlib.sha256(b'session=example').hexdigest(): 0,
                                         hashlib.sha256(b'old=expired').hexdigest(): 1}))
        get = patch('backend.youtube_watch.requests.get', return_value=response())
        self.get = get.start()
        self.addCleanup(get.stop)

    def test_account_request_stays_on_first_party_host(self):
        profile = {'Cookie': 'session=example; __Host-ignored=placeholder', 'User-Agent': 'test',
                   'Authorization': 'omitted', 'X-Other': 'unused'}
        with patch.object(api, '_youtube_watch', self.session), patch.object(api, 'try_load_auth'), \
                patch.object(api, '_auth_type', 'browser'), patch.object(api, '_auth_data', profile):
            page = api._pytubefix_dependencies().YouTube('https://www.youtube.com/watch?v=' + self.video,
                                                        client='WEB_MUSIC')
            self.assertEqual(page.watch_html, '<html>sample</html>')
            self.assertEqual(page.watch_html, '<html>sample</html>')
        self.get.assert_called_once_with('https://www.youtube.com/watch', params={'v': self.video},
                                         headers={'cookie': 'session=example', 'user-agent': 'test'},
                                         allow_redirects=False, timeout=(3, 5))

    def test_scope_is_required_and_only_exact_unexpired_pairs_are_accepted(self):
        profile = {'Cookie': 'other=sample; old=expired; session=example'}
        self.assertEqual(scoped_profile(profile, self.browser), {'cookie': 'session=example'})
        self.assertIsNone(scoped_profile({'Cookie': 'session=changed'}, self.browser))
        self.scope.unlink()
        self.assertIsNone(scoped_profile(profile, self.browser))

    def test_user_change_before_stream_reply(self):
        def changed(*args):
            api._auth_data = {'fixture': 'different'}
            return 'synthetic', None, self.video, {}, {}
        with patch.object(api, '_auth_data', {'fixture': 'first'}), patch.object(api, 'safe_print') as emit, \
                patch.object(api, '_resolve_fast_full', side_effect=changed), patch.object(api, '_fast_cooldown_until', 0):
            api.get_stream_url(dict(videoId=self.video), SimpleNamespace(call_id='sample'))
            self.assertEqual(emit.call_args.args[0]['status'], 'error')
            self.assertNotIn('url', emit.call_args.args[0])

    def test_anonymous_and_invalid_id(self):
        with self.assertRaises(ValueError):
            self.session.load('https://invalid.test/', None)
        self.get.assert_not_called()
        self.session.load(self.video, None)
        self.assertEqual(self.get.call_args.kwargs['headers'], {})

    def test_rejects_redirect_without_forwarding_session(self):
        self.get.return_value = response(302, Location='https://other.invalid/')
        with self.assertRaises(WatchUnavailable):
            self.session.load(self.video, {'Cookie': 'session=example'})
        self.assertFalse(self.get.call_args.kwargs['allow_redirects'])
        self.get.assert_called_once()
        self.assertEqual(self.session.retry_after(), 0)

    def test_retry_after_honored_without_anon_fallback(self):
        self.get.side_effect = [response(429, **{'Retry-After': '75'}), response()]
        with patch('backend.youtube_watch.time.monotonic', return_value=100) as clock:
            with self.assertRaises(WatchUnavailable):
                self.session.load(self.video, {'cookie': 'session=example'})
            self.assertEqual(self.session.retry_after(), 75)
            clock.return_value = 174
            with self.assertRaises(WatchUnavailable):
                self.session.load(self.video, None)
            self.get.assert_called_once()
            clock.return_value = 175
            self.session.load(self.video, None)
            self.assertEqual(self.get.call_count, 2)

    def test_retry_after_date_and_redirect(self):
        eta = format_datetime(datetime.now(timezone.utc) + timedelta(seconds=130))
        self.get.return_value = response(302, Location='https://www.google.com/sorry/index',
                                         **{'Retry-After': eta})
        with self.assertRaises(WatchUnavailable):
            self.session.load(self.video, None)
        self.assertGreater(self.session.retry_after(), 125)

    def test_discards_result_after_logout(self):
        def logged_out(*args, **kwargs):
            api._auth_data = None
            return response()
        self.get.side_effect = logged_out
        with patch.object(api, 'try_load_auth'), patch.object(api, '_auth_type', 'browser'), \
                patch.object(api, '_auth_data', {'Cookie': 'session=example'}):
            with self.assertRaises(WatchUnavailable):
                api._load_watch_page(self.video)

    def test_limit_cancels_the_other_paths_and_next_request(self):
        self.get.return_value = response(429)
        def lookup(*args):
            with self.assertRaises(WatchUnavailable):
                self.session.load(self.video, None)
            return None
        with patch.object(api, '_youtube_watch', self.session), patch.object(api, 'safe_print') as emit, \
                patch.object(api, '_resolve_fast_full', side_effect=lookup) as fast, \
                patch.object(api, '_race_youtube_stream') as backup, patch.object(api, '_fast_cooldown_until', 0):
            for retry in (False, True):
                api.get_stream_url(dict(videoId=self.video, skipFast=retry), SimpleNamespace(call_id='sample'))
                self.assertEqual(emit.call_args.args[0]['code'], 'rate_limited')
            self.assertEqual(emit.call_count, 2)
            fast.assert_called_once()
            backup.assert_not_called()


if __name__ == '__main__':
    unittest.main()
