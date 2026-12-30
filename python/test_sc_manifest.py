import os
import re
import unittest
import threading
from unittest.mock import patch
from urllib.parse import urljoin, urlsplit

import requests

import stream_proxy


MANIFEST = 'https://vod.soundcloud.cloud/aac/playlist.m3u8'
PROGRESSIVE = 'https://media.sndcdn.com/fake/audio.mp3'
FOREIGN = 'https://example.test/foreign.m4s'


class FakeResponse:
    def __init__(self, body=b'', status=200, headers=None):
        self.content = body
        self.text = body.decode('utf-8', errors='replace')
        self.status_code = status
        self.headers = requests.structures.CaseInsensitiveDict({'Content-Length': str(len(body))})
        self.headers.update(headers or {})

    def iter_content(self, chunk_size=65536):
        for offset in range(0, len(self.content), chunk_size):
            yield self.content[offset:offset + chunk_size]

    def close(self):
        pass


def vod_manifest(count=72, extra_tag=None, first_segment=None):
    lines = [
        '#EXTM3U', '#EXT-X-VERSION:7', '#EXT-X-TARGETDURATION:4',
        '#EXT-X-PLAYLIST-TYPE:VOD', '#EXT-X-MAP:URI="init.mp4"',
    ]
    if extra_tag:
        lines.append(extra_tag)
    for index in range(count):
        lines.extend(('#EXTINF:4.000,', first_segment if index == 0 and first_segment else f'chunk{index:03d}.m4s'))
    return ('\n'.join(lines + ['#EXT-X-ENDLIST']) + '\n').encode()


class SoundCloudManifestTest(unittest.TestCase):
    def setUp(self):
        stream_proxy.stop_for_tests()
        self.enterContext(patch.dict(os.environ, {'GOYMUSIC_STREAM_PROXY': '1'}))
        self.enterContext(patch.object(stream_proxy, '_session_factory', return_value=self))
        self.client = self.enterContext(requests.Session())
        self.addCleanup(stream_proxy.stop_for_tests)
        self.client.trust_env = False
        self.calls = []
        self.assets = {}

    def get(self, url, headers=None, **options):
        headers = requests.structures.CaseInsensitiveDict(headers or {})
        self.calls.append((url, headers, options.get('allow_redirects')))
        body, content_type = self.assets[url]
        if content_type == 'redirect':
            return FakeResponse(status=302, headers={'Location': body})
        response_headers = {'Content-Type': content_type}
        if 'Range' not in headers:
            return FakeResponse(body, headers=response_headers)
        first, last = re.fullmatch(r'bytes=(\d+)-(\d*)', headers['Range']).groups()
        start, end = int(first), int(last) if last else len(body) - 1
        response_headers['Content-Range'] = f'bytes {start}-{end}/{len(body)}'
        return FakeResponse(body[start:end + 1], status=206, headers=response_headers)

    def local_get(self, url, **kwargs):
        parsed = urlsplit(url)
        self.assertEqual((parsed.scheme, parsed.hostname), ('http', '127.0.0.1'))
        return self.client.get(url, timeout=5, allow_redirects=False, **kwargs)

    def assert_soundcloud_headers(self):
        self.assertTrue(self.calls)
        for _, headers, redirects in self.calls:
            self.assertEqual(headers.get('Referer'), 'https://soundcloud.com/')
            self.assertEqual(headers.get('Origin'), 'https://soundcloud.com')
            self.assertIn('Chrome/', headers.get('User-Agent', ''))
            self.assertFalse(redirects)

    def test_startup_opens_init_and_two_fragments_concurrently_and_reuses_all(self):
        self.assets[MANIFEST] = (vod_manifest(count=3), 'application/vnd.apple.mpegurl')
        urls = [urljoin(MANIFEST, name) for name in ('init.mp4', 'chunk000.m4s', 'chunk001.m4s')]
        for url in urls:
            self.assets[url] = (bytes(range(250)) * 400, 'audio/mp4')
        entered = {url: threading.Event() for url in urls}
        release = threading.Event()
        get = self.get
        def delayed(url, *args, **kwargs):
            if url != MANIFEST:
                entered[url].set()
                release.wait(3)
            return get(url, *args, **kwargs)
        proxy = stream_proxy.register_soundcloud(MANIFEST, True)
        with patch.object(self, 'get', side_effect=delayed):
            try:
                reply = self.local_get(proxy, headers={'X-GoyMusic-Revision': '1'})
                self.assertEqual(reply.status_code, 200)
                self.assertTrue(all(event.wait(1) for event in entered.values()))
            finally:
                release.set()
            names = [re.search(r'URI="([^"]+)"', reply.text)[1]]
            names.extend(line for line in reply.text.splitlines() if not line.startswith('#'))
            for name in names[:3]:
                local = urljoin(proxy, name)
                self.assertEqual(self.local_get(local).content, bytes(range(250)) * 400)
                self.assertEqual(self.local_get(local, headers={'Range': 'bytes=33-47'}).content, bytes(range(33, 48)))
        self.assertCountEqual([c[0] for c in self.calls], [MANIFEST, *urls])
        self.assert_soundcloud_headers()

    def test_no_speculative_ranges_for_live_or_byterange_manifest(self):
        proxy = stream_proxy.register_soundcloud(MANIFEST, True)
        with patch.object(stream_proxy, '_warm_segment') as warm:
            for body in [vod_manifest(2).replace(b'#EXT-X-ENDLIST', b''),
                         vod_manifest(2, extra_tag='#EXT-X-BYTERANGE:123@456')]:
                self.assets[MANIFEST] = (body, 'application/vnd.apple.mpegurl')
                result = self.local_get(proxy, headers={'X-GoyMusic-Revision': '1'})
                self.assertEqual(result.status_code, 200)
            warm.assert_not_called()

    def test_abandoned_manifest_cannot_replace_newer_mapping(self):
        buf = stream_proxy._active_buffer('one', False)
        marker = stream_proxy._PrimeOpening()
        buf.opening[('one', 0)] = threading.Event()
        parsed = stream_proxy._local_manifest(FakeResponse(vod_manifest(1)), MANIFEST)
        self.assertIsNone(stream_proxy._publish_manifest(parsed, 'one', buf, marker, prefetch=True))
        self.assertFalse(stream_proxy._manifests)
        self.assertIsNone(buf.manifest)

    def test_stale_get_and_replaced_standby_keep_both_playable_manifests(self):
        def publish(owner, buf):
            parsed = stream_proxy._local_manifest(FakeResponse(vod_manifest(1)), MANIFEST)
            stream_proxy._publish_manifest(parsed, owner, buf)
            return next(iter(parsed[1]))
        current = stream_proxy._active_buffer('one', False)
        first = publish('one', current)
        second = publish('two', stream_proxy._active_buffer('two', False, preload=True))
        publish('one', None)
        publish('stale', None)
        self.assertEqual(len(stream_proxy._manifests), 3)
        self.assertEqual(stream_proxy._manifest_segment(first)[0], 'one')
        self.assertEqual(stream_proxy._manifest_segment(second)[0], 'two')
        self.assertIs(stream_proxy._active_buffer('two', True), stream_proxy._standby_buffer)
        self.assertIs(stream_proxy._buffer, current)
        third = publish('three', stream_proxy._active_buffer('three', False, preload=True))
        self.assertIsNone(stream_proxy._manifest_segment(second))
        self.assertEqual(len(stream_proxy._manifests), 2)
        self.assertEqual(stream_proxy._manifest_segment(first)[0], 'one')
        self.assertEqual(stream_proxy._manifest_segment(third)[0], 'three')

    def test_delayed_first_byte_does_not_hold_decoder_or_overwrite_winner(self):
        media = urljoin(MANIFEST, 'slow.ts')
        self.assets[MANIFEST] = (b'#EXTM3U\n#EXTINF:4,\nslow.ts\n#EXT-X-ENDLIST\n', 'application/vnd.apple.mpegurl')
        self.assets[media] = (b'winner', 'audio/mp2t')
        entered, release, closed = (threading.Event() for _ in range(3))
        get = self.get
        def delayed(*args, **kwargs):
            entered.set()
            release.wait(4)
            yield b'loser!'
        def stalled(url, *args, **kwargs):
            response = get(url, *args, **kwargs)
            if url == media and not entered.is_set():
                response.iter_content = delayed
                response.close = closed.set
            return response
        proxy = stream_proxy.register_soundcloud(MANIFEST, True)
        with patch.object(self, 'get', side_effect=stalled), patch.object(stream_proxy, '_PRIME_WAIT', 0.05):
            try:
                reply = self.local_get(proxy, headers={'X-GoyMusic-Revision': '1'})
                local = urljoin(proxy, reply.text.splitlines()[2])
                self.assertTrue(entered.wait(1))
                self.assertEqual(self.local_get(local).content, b'winner')
            finally:
                release.set()
            self.assertTrue(closed.wait(1))
            self.assertEqual(self.local_get(local).content, b'winner')
        self.assertEqual(sum(call[0] == media for call in self.calls), 2)

    def test_mapless_vod_deduplicates_repeated_initial_resource(self):
        data = b'#EXTM3U\n#EXTINF:4,\na.ts\n#EXTINF:4,\na.ts\n#EXTINF:4,\nb.ts\n#EXT-X-ENDLIST\n'
        parsed = stream_proxy._local_manifest(FakeResponse(data), MANIFEST)
        self.assertEqual(parsed[-1], (urljoin(MANIFEST, 'a.ts'),))

    def test_long_aac_vod_keeps_init_and_all_segments_available_for_repeat_and_seek(self):
        self.assets[MANIFEST] = (vod_manifest(), 'application/vnd.apple.mpegurl')
        self.assets[urljoin(MANIFEST, 'init.mp4')] = (b'fake initialization segment', 'audio/mp4')
        for index in range(72):
            self.assets[urljoin(MANIFEST, f'chunk{index:03d}.m4s')] = (f'fake segment {index:03d}'.encode(), 'audio/mp4')

        proxy = stream_proxy.register_soundcloud(MANIFEST, True)
        self.assertTrue(urlsplit(proxy).path.endswith('.m3u8'))
        response = self.local_get(proxy)
        self.assertEqual(response.status_code, 200)
        self.assertTrue(response.text.startswith('#EXTM3U'))
        lines = response.text.splitlines()
        self.assertIn('#EXT-X-ENDLIST', lines)
        init_match = re.search(r'^#EXT-X-MAP:URI="([^"]+)"', response.text, re.MULTILINE)
        self.assertIsNotNone(init_match)
        init_url = urljoin(proxy, init_match.group(1))
        self.assertEqual(self.local_get(init_url).content, b'fake initialization segment')

        segment_urls = [urljoin(proxy, line) for line in lines if line and not line.startswith('#')]
        self.assertEqual(len(segment_urls), 72)
        for index, local_url in enumerate(segment_urls):
            result = self.local_get(local_url)
            self.assertEqual(result.status_code, 200)
            self.assertEqual(result.content, f'fake segment {index:03d}'.encode())

        before = len(self.calls)
        self.assertEqual(self.local_get(proxy).content, response.content)
        for index in (70, 0, 70):
            seek = self.local_get(segment_urls[index], headers={'Range': 'bytes=5-11'})
            self.assertEqual(seek.status_code, 206)
            self.assertEqual(seek.content, b'segment')
            self.assertEqual(seek.headers.get('Content-Range'), 'bytes 5-11/16')
            self.assertEqual(len(self.calls), before)
        self.assertEqual(self.local_get(init_url).content, b'fake initialization segment')
        self.assert_soundcloud_headers()

    def test_audio_variant_with_range_map_and_changed_segment_order(self):
        mime = 'application/vnd.apple.mpegurl'
        self.assets[MANIFEST] = (b'#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,URI="track/audio.m3u8"\n'
                                 b'#EXT-X-STREAM-INF:BANDWIDTH=160000\nmain.m3u8\n', mime)
        child = urljoin(MANIFEST, 'track/audio.m3u8')
        self.assets[urljoin(child, 'a.m4s')] = (b'old', 'audio/mp4')
        self.assets[urljoin(child, 'b.m4s')] = (b'new', 'audio/mp4')
        proxy = stream_proxy.register_soundcloud(MANIFEST, True)
        addresses = []
        for source in ('a.m4s', 'b.m4s'):
            data = vod_manifest(1, first_segment=source).replace(b'URI="init.mp4"', b'BYTERANGE="32@0",URI="init.mp4"')
            self.assets[child] = (data.replace(b'#EXT-X-ENDLIST', b'').replace(b'#EXT-X-PLAYLIST-TYPE:VOD', b''), mime)
            response = self.local_get(proxy)
            self.assertEqual(response.status_code, 200)
            self.assertIn('BYTERANGE="32@0"', response.text)
            addresses.append(urljoin(proxy, response.text.splitlines()[-2]))
        self.assertEqual([self.local_get(address).content for address in addresses], [b'old', b'new'])

    def test_progressive_audio_is_local_and_supports_range(self):
        self.assets[PROGRESSIVE] = (b'0123456789', 'audio/mpeg')
        proxy = stream_proxy.register_soundcloud(PROGRESSIVE, False)
        result = self.local_get(proxy, headers={'Range': 'bytes=2-5'})
        self.assertEqual(result.status_code, 206)
        self.assertEqual(result.content, b'2345')
        self.assertEqual(result.headers.get('Content-Range'), 'bytes 2-5/10')
        self.assertEqual(result.headers.get('Content-Type'), 'audio/mpeg')
        self.assertEqual(self.calls[0][0], PROGRESSIVE)
        self.assert_soundcloud_headers()

    def test_unsafe_manifests_fail_without_contacting_foreign_upstream(self):
        cases = (
            (vod_manifest(count=1, first_segment=FOREIGN), 'application/vnd.apple.mpegurl'),
            (vod_manifest(count=1, extra_tag='#EXT-X-KEY:METHOD=AES-128,URI="key.bin"'), 'application/vnd.apple.mpegurl'),
            (FOREIGN, 'redirect'),
        )
        for index, asset in enumerate(cases):
            with self.subTest(case=index):
                upstream = f'{MANIFEST}?case={index}'
                self.assets[upstream] = asset
                before = len(self.calls)
                response = self.local_get(stream_proxy.register_soundcloud(upstream, True))
                self.assertIn(response.status_code // 100, (4, 5))
                self.assertEqual([url for url, _, _ in self.calls[before:]], [upstream])

    def test_registration_rejects_non_soundcloud_and_insecure_sources(self):
        for url in (
            FOREIGN,
            'https://media.sndcdn.com.example.test/audio.mp3',
            'http://media.sndcdn.com/audio.mp3',
        ):
            with self.subTest(url=url):
                with self.assertRaises(ValueError):
                    stream_proxy.register_soundcloud(url, False)
        self.assertEqual(self.calls, [])


if __name__ == '__main__':
    unittest.main()
