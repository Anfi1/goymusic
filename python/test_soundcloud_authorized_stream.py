import unittest
from unittest.mock import Mock, call, patch

from backend.soundcloud import (
    ScAccessError,
    ScStreamUnavailableError,
    ScUnauthorizedError,
    SoundCloudCommands,
)


TOKEN = 'fixture-session'
API = 'https://api-v2.soundcloud.com'
HLS_PATH = '/media/soundcloud:tracks:123/stamp/stream/hls'
FULL_URL = 'https://media.sndcdn.com/fixture/stream.m3u8?Signature=fixture'


def transcoding(path=HLS_PATH, protocol='hls', snipped=False, preset='aac_160k'):
    return {'url': API + path, 'format': {'protocol': protocol}, 'snipped': snipped, 'preset': preset}


def track(*transcodings, **fields):
    return {'id': 123, 'kind': 'track', 'policy': 'ALLOW', 'streamable': True,
            'media': {'transcodings': list(transcodings)}, **fields}


class AuthorizedStreamTest(unittest.TestCase):
    def setUp(self):
        self.get = Mock()
        self.commands = SoundCloudCommands(self.get, Mock(), Mock())
        no_network = patch('backend.soundcloud.requests.get', side_effect=AssertionError('unexpected network request'))
        no_network.start()
        self.addCleanup(no_network.stop)

    def test_numeric_urn_and_full_hls_without_media_request(self):
        self.get.side_effect = [track(transcoding(snipped=True), transcoding(), track_authorization='fixture-grant'),
                                {'url': FULL_URL}]
        self.assertEqual(self.commands.get_authorized_stream('soundcloud:tracks:123', TOKEN),
                         {'url': FULL_URL, 'isHls': True})
        self.assertEqual(self.get.call_args_list, [call('/tracks/123', {}, oauth_token=TOKEN),
                         call(HLS_PATH, {'track_authorization': 'fixture-grant'}, oauth_token=TOKEN)])

    def test_short_link_and_cloud_cdn(self):
        for host in ('on.soundcloud.com', 'snd.sc'):
            self.get.reset_mock(side_effect=True)
            href = f'https://{host}/AB-c123'
            media = FULL_URL.replace('.sndcdn.com', '.soundcloud.cloud')
            self.get.side_effect = [track(transcoding()), {'url': media}]
            self.assertEqual(self.commands.get_authorized_stream(href, TOKEN), {'url': media, 'isHls': True})
            self.assertEqual(self.get.call_args_list[0], call('/resolve', {'url': href}, oauth_token=TOKEN))

    def test_cancelled_rpc_does_not_make_another_request_or_emit_a_stream(self):
        import api

        def cancel_after_metadata(*args, **kwargs):
            api.handle_request({'command': 'cancel', 'callId': 142})
            return track(transcoding())

        self.get.side_effect = cancel_after_metadata
        replies = []
        with patch.object(api, '_soundcloud', self.commands), patch.object(api, 'safe_print', side_effect=replies.append):
            api.handle_request({'command': 'sc_stream', 'playback': True, 'trackId': 'soundcloud:tracks:123',
                                'token': TOKEN, 'callId': 142})
        self.assertEqual(self.get.call_count, 1)
        self.assertEqual(replies, [{'callId': 142, 'status': 'error', 'message': 'Catalog request cancelled'}])

    def test_rpc_maps_denials_without_exposing_credentials_or_raw_error(self):
        import api

        for exc, response in (
            (ScUnauthorizedError(), {'status': 'unauthorized'}),
            (ScAccessError(403), {'status': 'error', 'message': 'HTTP 403'}),
            (ScAccessError(429), {'status': 'error', 'message': 'HTTP 429'}),
            (ValueError('fixture-secret'), {'status': 'error', 'message': 'SoundCloud request failed'}),
        ):
            self.get.side_effect = exc
            replies = []
            with patch.object(api, '_soundcloud', self.commands), patch.object(api, 'safe_print', side_effect=replies.append):
                api.handle_request({'command': 'sc_stream', 'playback': True, 'trackId': 'soundcloud:tracks:123',
                                    'token': TOKEN, 'callId': 143})
            self.assertEqual(replies, [{'callId': 143, **response}])

    def test_permalink_and_full_progressive(self):
        path = HLS_PATH.replace('/hls', '/progressive')
        url = 'https://media.sndcdn.com/fixture/audio.mp3'
        self.get.side_effect = [track(transcoding(path, 'progressive')), {'url': url}]
        self.assertEqual(self.commands.get_authorized_stream('https://soundcloud.com/artist/song?utm_source=fixture', TOKEN),
                         {'url': url, 'isHls': False})
        self.assertEqual(self.get.call_args_list, [call('/resolve', {'url': 'https://soundcloud.com/artist/song'}, oauth_token=TOKEN),
                         call(path, {}, oauth_token=TOKEN)])

    def test_rejects_bad_input_without_contacting_api(self):
        for value in ('http://soundcloud.com/a/b', 'https://soundcloud.com.example.org/a/b',
                      'https://user@soundcloud.com/a/b', 'https://soundcloud.com:443/a/b',
                      'soundcloud:tracks:123/extra'):
            with self.subTest(value=value), self.assertRaises(ScStreamUnavailableError):
                self.commands.get_authorized_stream(value, TOKEN)
        with self.assertRaises(ScUnauthorizedError):
            self.commands.get_authorized_stream('soundcloud:tracks:123', 'fixture\ninvalid')
        self.get.assert_not_called()

    def test_rejects_preview_blocked_and_unverified_transcodings(self):
        for data in (track(transcoding(), policy='SNIP'), track(transcoding(), policy='BLOCK'),
                     track(transcoding(), access='preview'), track(transcoding(), access='blocked'),
                     track(transcoding(), streamable=False), track(transcoding(), id=321),
                     track(transcoding(snipped=True)), track(transcoding(snipped=None)),
                     track(transcoding(preset='mp3_preview')),
                     track({**transcoding(), 'url': 'https://untrusted.example' + HLS_PATH}),
                     track(transcoding(HLS_PATH.replace(':123/', ':321/'))),
                     track(transcoding(HLS_PATH + '?url=https://untrusted.example'))):
            self.get.reset_mock(return_value=True, side_effect=True)
            self.get.return_value = data
            with self.assertRaises(ScStreamUnavailableError):
                self.commands.get_authorized_stream('soundcloud:tracks:123', TOKEN)
            self.get.assert_called_once_with('/tracks/123', {}, oauth_token=TOKEN)

    def test_no_retry_after_denial_and_only_safe_errors_escape(self):
        for error, kind, message in ((ScUnauthorizedError('fixture-secret'), ScUnauthorizedError, 'HTTP 401'),
                                     (ScAccessError(403), ScAccessError, 'HTTP 403'),
                                     (ScAccessError(429), ScAccessError, 'HTTP 429'),
                                     (RuntimeError('fixture-secret'), ScStreamUnavailableError, 'SoundCloud request failed')):
            self.get.reset_mock(side_effect=True)
            self.get.side_effect = [track(transcoding(), transcoding(), transcoding()), error]
            with self.assertRaisesRegex(kind, f'^{message}$'):
                self.commands.get_authorized_stream('soundcloud:tracks:123', TOKEN)
            self.assertEqual(self.get.call_count, 2)

    def test_api_transport_does_not_follow_authorized_redirect(self):
        import api

        commands = SoundCloudCommands(api._sc_api_get, Mock(), Mock())
        redirect = Mock(status_code=302, headers={'Location': 'https://untrusted.example/redirect'})
        with patch.object(api, 'get_sc_client_id', return_value='fixture-client'), \
                patch('backend.soundcloud.requests.get', return_value=redirect) as get:
            with self.assertRaises(ScStreamUnavailableError):
                commands.get_authorized_stream('soundcloud:tracks:123', TOKEN)
        get.assert_called_once()
        self.assertEqual(get.call_args.args[0], API + '/tracks/123')
        self.assertFalse(get.call_args.kwargs['allow_redirects'])

    def test_rejects_untrusted_preview_or_credential_bearing_cdn_url(self):
        for url in ('https://media.soundcloud.cloud.example/stream', 'https://untrusted.example/a.m3u8', 'http://media.sndcdn.com/a.m3u8',
                    'https://preview-media.sndcdn.com/a.m3u8', 'https://media.sndcdn.com/preview/a.m3u8',
                    'https://media.sndcdn.com/a.m3u8?oauth_token=fixture', None):
            self.get.reset_mock(side_effect=True)
            self.get.side_effect = [track(transcoding()), {'url': url}]
            with self.assertRaisesRegex(ScStreamUnavailableError, '^Invalid SoundCloud stream location$'):
                self.commands.get_authorized_stream('soundcloud:tracks:123', TOKEN)
            self.assertEqual(self.get.call_count, 2)


if __name__ == '__main__':
    unittest.main()
