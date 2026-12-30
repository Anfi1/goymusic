import os
import sys
import threading
import unittest
from unittest.mock import patch

import requests

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import api  # noqa: E402
from backend.context import CommandContext  # noqa: E402
import stream_proxy  # noqa: E402


class _FakeUpstreamResponse:
    def __init__(self, status_code=200, headers=None, chunks=None):
        self.status_code = status_code
        self.headers = headers or {}
        self._chunks = list(chunks or [])
        self.closed = False
        self.closed_event = threading.Event()

    def iter_content(self, chunk_size=65536):
        yield from self._chunks

    def close(self):
        self.closed = True
        self.closed_event.set()


class _FakeSession:
    def __init__(self, handler):
        self._handler = handler
        self.calls = []

    def get(self, url, headers=None, stream=True, timeout=None, allow_redirects=False):
        self.calls.append({
            'url': url,
            'headers': dict(headers or {}),
            'stream': stream,
            'timeout': timeout,
            'allow_redirects': allow_redirects,
        })
        return self._handler(url, headers or {})


class TestStreamProxy(unittest.TestCase):
    def setUp(self):
        self._orig_env = os.environ.get(stream_proxy.ENV_VAR)
        self._orig_factory = stream_proxy._session_factory
        os.environ.pop(stream_proxy.ENV_VAR, None)
        stream_proxy._session_factory = None
        stream_proxy.stop_for_tests()

    def tearDown(self):
        if self._orig_env is None:
            os.environ.pop(stream_proxy.ENV_VAR, None)
        else:
            os.environ[stream_proxy.ENV_VAR] = self._orig_env
        stream_proxy._session_factory = self._orig_factory
        stream_proxy.stop_for_tests()

    def test_passthrough_when_env_unset_or_disabled(self):
        url = 'https://rr1---sn.googlevideo.com/videoplayback?id=1'
        self.assertEqual(stream_proxy.register(url), url)
        self.assertIsNone(stream_proxy._server)

        os.environ[stream_proxy.ENV_VAR] = '0'
        self.assertEqual(stream_proxy.register(url), url)
        self.assertIsNone(stream_proxy._server)

    def test_allowlist_and_domain_headers(self):
        self.assertTrue(stream_proxy.is_allowed_upstream_url('https://rr1---sn.googlevideo.com/audio'))
        self.assertTrue(stream_proxy.is_allowed_upstream_url('https://music.youtube.com/audio'))
        self.assertTrue(stream_proxy.is_allowed_upstream_url('https://api.music.yandex.net/get-mp3/a'))
        self.assertTrue(stream_proxy.is_allowed_upstream_url('https://mds.storage.yandex.net/get-mp3/b'))
        self.assertTrue(stream_proxy.is_allowed_upstream_url('https://cf-media.sndcdn.com/track.mp3'))
        self.assertTrue(stream_proxy.is_allowed_upstream_url('https://soundcloud.com/track'))
        self.assertTrue(stream_proxy.is_allowed_upstream_url('https://sc.akamaized.net/track.m4a'))

        # Reject non-HTTPS and spoofed or arbitrary hosts.
        for bad in (
            'http://rr1---sn.googlevideo.com/audio',
            'file:///C:/Windows/win.ini',
            'https://example.com/audio.mp3',
            'https://127.0.0.1:8080/secret',
            'https://evilgooglevideo.com/audio',
            'https://googlevideo.com.evil.com/audio',
            'https://yandex.net.attacker.org/get-mp3/1',
        ):
            self.assertFalse(stream_proxy.is_allowed_upstream_url(bad), bad)

        yt = stream_proxy.build_domain_headers('https://rr1---sn.googlevideo.com/audio')
        self.assertIn('Chrome/', yt['User-Agent'])
        self.assertEqual(yt['Referer'], 'https://music.youtube.com/')
        self.assertEqual(yt['Origin'], 'https://music.youtube.com')

        sc = stream_proxy.build_domain_headers('https://cf-media.sndcdn.com/track.mp3')
        self.assertIn('Chrome/', sc['User-Agent'])
        self.assertEqual(sc['Referer'], 'https://soundcloud.com/')
        self.assertEqual(sc['Origin'], 'https://soundcloud.com')

        ym = stream_proxy.build_domain_headers('https://api.music.yandex.net/get-mp3/1')
        self.assertIn('Chrome/', ym['User-Agent'])
        self.assertNotIn('Origin', ym)
        self.assertNotIn('Referer', ym)

    def test_auth_403_unknown_slot_404_and_ssrf_rejection(self):
        os.environ[stream_proxy.ENV_VAR] = '1'
        good_url = 'https://rr1---sn.googlevideo.com/videoplayback?id=abc'
        proxy_url = stream_proxy.register(good_url)
        self.assertTrue(proxy_url.startswith('http://127.0.0.1:'))

        parts = proxy_url.split('/')
        base = '/'.join(parts[:3])
        token, slot_id = parts[4], parts[5]

        # Wrong token -> 403
        r_bad_tok = requests.get(f'{base}/s/wrong-token/{slot_id}', timeout=5)
        self.assertEqual(r_bad_tok.status_code, 403)

        # Unknown slot -> 404
        r_missing = requests.get(f'{base}/s/{token}/nonexistent-slot', timeout=5)
        self.assertEqual(r_missing.status_code, 404)

        # Malformed path -> 404
        r_malformed = requests.get(f'{base}/other/path', timeout=5)
        self.assertEqual(r_malformed.status_code, 404)

        # Disallowed URL is not wrapped by register()
        evil_url = 'https://evil.example/internal'
        self.assertEqual(stream_proxy.register(evil_url), evil_url)

        # Disallowed URL injected directly into slot map is rejected with 403 on fetch
        evil_slot = stream_proxy._store_slot(evil_url, {'User-Agent': stream_proxy.CHROME_UA})
        r_ssrf = requests.get(f'{base}/s/{token}/{evil_slot}', timeout=5)
        self.assertEqual(r_ssrf.status_code, 403)

        # Redirect to disallowed host is also rejected with 403
        redirect_resp = _FakeUpstreamResponse(
            status_code=302,
            headers={'Location': 'http://127.0.0.1:9/internal'},
        )
        fake = _FakeSession(lambda u, h: redirect_resp)
        stream_proxy._session_factory = lambda: fake
        r_redir = requests.get(proxy_url, timeout=5)
        self.assertEqual(r_redir.status_code, 403)
        self.assertTrue(redirect_resp.closed)

    def test_lru_eviction_limit_64(self):
        os.environ[stream_proxy.ENV_VAR] = '1'
        created = []
        for i in range(stream_proxy.MAX_SLOTS):
            created.append(stream_proxy.register(f'https://rr1---sn.googlevideo.com/audio?i={i}'))

        # Touch slot 0 so slot 1 becomes the least recently used entry.
        slot0 = created[0].rsplit('/', 1)[1]
        slot1 = created[1].rsplit('/', 1)[1]
        self.assertIsNotNone(stream_proxy._lookup_slot(slot0))

        # Adding entry 65 must evict slot 1 while keeping slot 0 alive.
        stream_proxy.register('https://rr1---sn.googlevideo.com/audio?i=64')
        self.assertEqual(len(stream_proxy._slots), stream_proxy.MAX_SLOTS)
        self.assertIsNotNone(stream_proxy._lookup_slot(slot0))
        self.assertIsNone(stream_proxy._lookup_slot(slot1))

        # Confirm HTTP 404 for evicted slot.
        r = requests.get(created[1], timeout=5)
        self.assertEqual(r.status_code, 404)

    def test_range_forwarding_and_headers_and_close(self):
        os.environ[stream_proxy.ENV_VAR] = '1'
        payload = b'0123456789abcdef'
        created_responses = []

        def _handler(url, headers):
            if headers.get('Range') == 'bytes=4-9':
                body = payload[4:10]
                resp = _FakeUpstreamResponse(
                    status_code=206,
                    headers={
                        'Content-Type': 'audio/webm',
                        'Content-Length': str(len(body)),
                        'Content-Range': 'bytes 4-9/16',
                    },
                    chunks=[body[:3], body[3:]],
                )
            else:
                resp = _FakeUpstreamResponse(
                    status_code=200,
                    headers={
                        'Content-Type': 'audio/mpeg',
                        'Content-Length': str(len(payload)),
                    },
                    chunks=[payload],
                )
            created_responses.append(resp)
            return resp

        fake = _FakeSession(_handler)
        stream_proxy._session_factory = lambda: fake

        yt_proxy = stream_proxy.register('https://rr2---sn.googlevideo.com/videoplayback?id=1')
        r = requests.get(yt_proxy, headers={'Range': 'bytes=4-9'}, timeout=5)
        self.assertEqual(r.status_code, 206)
        self.assertEqual(r.content, b'456789')
        self.assertEqual(r.headers.get('Content-Type'), 'audio/webm')
        self.assertEqual(r.headers.get('Content-Length'), '6')
        self.assertEqual(r.headers.get('Content-Range'), 'bytes 4-9/16')
        self.assertEqual(r.headers.get('Accept-Ranges'), 'bytes')
        self.assertTrue(created_responses[-1].closed_event.wait(2))
        self.assertEqual(fake.calls[-1]['headers'].get('Range'), 'bytes=4-9')
        self.assertEqual(fake.calls[-1]['headers'].get('Origin'), 'https://music.youtube.com')
        self.assertEqual(fake.calls[-1]['headers'].get('Referer'), 'https://music.youtube.com/')
        self.assertEqual(fake.calls[-1]['timeout'], (10, 30))

        ym_proxy = stream_proxy.register('https://api.music.yandex.net/get-mp3/sig/ts/track')
        r_ym = requests.get(ym_proxy, timeout=5)
        self.assertEqual(r_ym.status_code, 200)
        self.assertEqual(r_ym.content, payload)
        self.assertNotIn('Origin', fake.calls[-1]['headers'])
        self.assertNotIn('Referer', fake.calls[-1]['headers'])
        self.assertTrue(created_responses[-1].closed_event.wait(2))

    def _audio(self, payload, slow=None):
        os.environ[stream_proxy.ENV_VAR] = '1'

        def handle(url, headers):
            start, end = stream_proxy._parse_range(headers.get('Range'))
            end = min(len(payload), end or len(payload))
            h = {'Content-Type': 'audio/webm', 'Content-Length': str(end - start)}
            if 'Range' in headers:
                h['Content-Range'] = f'bytes {start}-{end - 1}/{len(payload)}'
            response = _FakeUpstreamResponse(206 if 'Range' in headers else 200, h, [payload[start:end]])
            if slow:
                slow(response, start, end)
            return response

        session = _FakeSession(handle)
        stream_proxy._session_factory = lambda: session
        return session

    def test_seek_across_holes_reuses_only_confirmed_bytes(self):
        data = bytes(range(251)) * 500
        fake = self._audio(data)
        proxy = stream_proxy.register('https://music.yandex.net/test')
        for start, end in [(0, 120), (71001, len(data)), (4, 90), (71001, 72001), (0, len(data))]:
            r = requests.get(proxy, headers={'Range': f'bytes={start}-{end - 1}'}, timeout=3)
            self.assertEqual(r.status_code, 206)
            self.assertEqual(r.headers['Content-Range'], f'bytes {start}-{end - 1}/{len(data)}')
            self.assertEqual(r.content, data[start:end])
        self.assertEqual(requests.get(proxy, timeout=3).content, data)
        self.assertEqual([x['headers']['Range'] for x in fake.calls],
                         ['bytes=0-119', 'bytes=71001-125499', 'bytes=120-71000'])
        self.assertEqual(next(iter(stream_proxy._buffer.media.values())).spans, [(0, len(data))])

    def test_busy_workers_do_not_disable_caching_on_new_track(self):
        data = bytes(range(251)) * 300
        fake = self._audio(data)
        proxy = stream_proxy.register_soundcloud('https://media.sndcdn.com/test.mp3', False)
        with patch.object(stream_proxy, '_buffer_worker', threading.Semaphore(0)):
            self.assertEqual(requests.get(proxy, timeout=3).content, data)
            self.assertEqual(requests.get(proxy, headers={'Range': 'bytes=1000-'}, timeout=3).content, data[1000:])
        self.assertEqual(len(fake.calls), 1)

    def test_seek_ahead_then_back_before_initial_load_finishes(self):
        data = bytes(range(251)) * 2000
        resume = threading.Event()

        def slow(reply, start, end):
            def chunks(chunk_size):
                yield data[:65536]
                resume.wait(5)
                yield data[65536:]
            if not start:
                reply.iter_content = chunks

        fake = self._audio(data, slow)
        proxy = stream_proxy.register_soundcloud('https://media.sndcdn.com/test.mp3', False)
        try:
            with requests.get(proxy, headers={'Range': 'bytes=0-'}, stream=True, timeout=3) as first:
                self.assertEqual(first.raw.read(800), data[:800])
            for start, end in [(400000, None), (12000, 22100), (400000, None), (410000, 42100 + 400000)]:
                header = f'bytes={start}-' + (str(end - 1) if end else '')
                r = requests.get(proxy, headers={'Range': header}, timeout=2)
                self.assertEqual(r.content, data[start:end])
            self.assertEqual(len(fake.calls), 2)
        finally:
            resume.set()
        self.assertEqual(requests.get(proxy, timeout=3).content, data)
        self.assertEqual(len(fake.calls), 2)

    def test_switch_while_old_reader_is_still_downloading(self):
        from concurrent.futures import ThreadPoolExecutor
        resume = threading.Event()
        entered = threading.Event()
        data = b'abcdefgh'

        def slow(reply, start, end):
            def chunks(chunk_size):
                yield data[:4]
                entered.set()
                resume.wait(5)
                yield data[4:]
            if not entered.is_set():
                reply.iter_content = chunks

        fake = self._audio(data, slow)
        old = stream_proxy.register('https://music.yandex.net/old')
        new = stream_proxy.register('https://music.yandex.net/new')
        with ThreadPoolExecutor(max_workers=1) as pool:
            future = pool.submit(requests.get, old, timeout=4)
            try:
                self.assertTrue(entered.wait(2))
                old_buf = stream_proxy._buffer
                self.assertEqual(requests.get(new, timeout=2).content, data)
                self.assertEqual(requests.get(new, headers={'Range': 'bytes=3-'}, timeout=2).content, data[3:])
                self.assertEqual(len(fake.calls), 2)
            finally:
                resume.set()
            self.assertEqual(future.result().content, data)
        self.assertTrue(old_buf.file.closed)

    def test_back_and_forward_reuse_one_previous_file(self):
        data = bytes(range(251)) * 100
        fake = self._audio(data)
        a, b, c = [stream_proxy.register('https://music.yandex.net/' + name) for name in 'abc']
        for url in (a, b, a, b):
            self.assertEqual(requests.get(url, timeout=2).content, data)
        self.assertEqual(len(fake.calls), 2)
        first = stream_proxy._previous_buffer
        self.assertEqual(requests.get(c, timeout=2).content, data)
        self.assertTrue(first.file.closed)
        self.assertEqual(requests.get(a, timeout=2).content, data)
        self.assertEqual(len(fake.calls), 4)

    def test_failed_switch_does_not_discard_partially_filled_previous(self):
        first = stream_proxy._active_buffer('first', False)
        item = first.media['first'] = stream_proxy._Media(0, 100000000, 'audio/mp4', None)
        item.pending[object()] = (5, item.size)
        first._write(item, 0, b'hello')
        stream_proxy._active_buffer('failed', False)
        self.assertTrue(first.parked)
        stream_proxy._active_buffer('retry', False)
        self.assertIs(stream_proxy._active_buffer('first', False), first)
        self.assertFalse(first.parked)
        self.assertEqual(item.boundary(0), (True, 5))

    def test_large_busy_track_keeps_only_its_prefix_and_resumes_at_first_missing_byte(self):
        data = bytes(range(251)) * 3000
        fake = self._audio(data)
        proxy = stream_proxy.register('https://music.yandex.net/long')
        self.assertEqual(requests.get(proxy, timeout=3).content, data)
        first = stream_proxy._buffer
        with first.ready:
            first.readers += 1
        try:
            stream_proxy._active_buffer('new', False)
            self.assertFalse(first.file.closed)
            self.assertIsNot(first, stream_proxy._previous_buffer)
            self.assertEqual(requests.get(proxy, timeout=3).content, data)
            self.assertEqual(fake.calls[-1]['headers']['Range'], f'bytes=524288-{len(data)-1}')
        finally:
            first.readers -= 1
            first.retire()

    def test_standby_does_not_evict_playing_track_or_leak_internal_headers(self):
        data = bytes(range(251)) * 3000
        fake = self._audio(data)
        a, b = [stream_proxy.register('https://music.yandex.net/' + name) for name in 'ab']
        self.assertEqual(requests.get(a, timeout=3).content, data)
        active = stream_proxy._buffer
        self.assertEqual(requests.get(b, headers={'X-GoyMusic-Preload': '1'}, timeout=3).content, data)
        self.assertIs(stream_proxy._buffer, active)
        prepared = stream_proxy._standby_buffer
        self.assertEqual(requests.get(a, headers={'Range': 'bytes=173-'}, timeout=3).content, data[173:])
        self.assertEqual(requests.post(b, timeout=3).status_code, 204)
        self.assertIs(stream_proxy._buffer, prepared)
        self.assertEqual(requests.get(b, headers={'Range': 'bytes=127-'}, timeout=3).content, data[127:])
        self.assertIs(stream_proxy._buffer, prepared)
        self.assertIsNone(stream_proxy._standby_buffer)
        self.assertEqual(len(fake.calls), 2)
        self.assertNotIn('X-GoyMusic-Preload', fake.calls[1]['headers'])

    def test_partial_audio_packet_reaches_decoder_before_next_packet(self):
        from http.server import BaseHTTPRequestHandler, HTTPServer
        gate = threading.Event()
        data = bytes(range(256)) * 64
        class Origin(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                self.send_response(200)
                self.send_header('Content-Type', 'audio/mp4')
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data[:1024])
                gate.wait(4)
                self.wfile.write(data[1024:])

        os.environ[stream_proxy.ENV_VAR] = '1'
        with HTTPServer(('127.0.0.1', 0), Origin) as server:
            worker = threading.Thread(target=server.handle_request, daemon=True)
            server.timeout = 4
            worker.start()
            origin = f'http://127.0.0.1:{server.server_port}/test'
            stream_proxy._session_factory = lambda: _FakeSession(
                lambda url, headers: requests.get(origin, stream=True, timeout=5))
            proxy = stream_proxy.register('https://music.yandex.net/test')
            try:
                with requests.get(proxy, stream=True, timeout=2) as reply:
                    self.assertEqual(reply.raw.read(1024), data[:1024])
                    gate.set()
                    self.assertEqual(reply.raw.read(), data[1024:])
            finally:
                gate.set()
                worker.join(5)

    def test_prime_and_real_get_share_origin_and_keep_seek_bytes(self):
        data = bytes(range(251)) * 3000
        started = threading.Event()
        def mark(*args):
            started.set()
        fake = self._audio(data, mark)
        proxy = stream_proxy.register('https://music.yandex.net/test')
        prime = {'X-GoyMusic-Prime': '1', 'X-GoyMusic-Revision': '1'}
        self.assertEqual(requests.post(proxy, headers=prime, timeout=3).status_code, 204)
        self.assertTrue(started.wait(2))
        self.assertEqual(requests.get(proxy, headers={'X-GoyMusic-Revision': '2'}, timeout=3).content, data)
        self.assertEqual(requests.post(proxy, headers=prime, timeout=3).status_code, 204)
        self.assertEqual(requests.get(proxy, headers={'Range': 'bytes=77-'}, timeout=3).content, data[77:])
        self.assertEqual(len(fake.calls), 1)
        self.assertFalse(any(k.startswith('X-GoyMusic-') for k in fake.calls[0]['headers']))
        self.assertFalse(stream_proxy._buffer.awaiting_reader)

    def test_standby_starts_bounded_and_is_reused_on_quick_skip(self):
        data = bytes(range(251)) * 3000
        reached = threading.Event()
        def mark(response, start, end):
            def blocks(chunk_size):
                for pos in range(start, end, chunk_size):
                    if pos >= 65536:
                        reached.set()
                    yield data[pos:min(end, pos + chunk_size)]
            response.iter_content = blocks
        fake = self._audio(data, mark)
        a, b = [stream_proxy.register('https://music.yandex.net/' + name) for name in 'ab']
        self.assertEqual(requests.get(a, headers={'X-GoyMusic-Revision': '1'}, timeout=3).content, data)
        active = stream_proxy._buffer
        reached.clear()
        prime = {'X-GoyMusic-Prime': '1', 'X-GoyMusic-Revision': '2', 'X-GoyMusic-Preload': '1'}
        self.assertEqual(requests.post(b, headers=prime, timeout=3).status_code, 204)
        self.assertTrue(reached.wait(2))
        standby = stream_proxy._standby_buffer
        self.assertIsNotNone(standby)
        self.assertIs(active, stream_proxy._buffer)
        with standby.ready:
            self.assertEqual(standby.media[standby.slot].spans, [(0, 65536)])
        self.assertEqual(requests.get(b, headers={'X-GoyMusic-Revision': '3'}, timeout=3).content, data)
        self.assertIs(standby, stream_proxy._buffer)
        self.assertFalse(standby.awaiting_reader)
        self.assertEqual(len(fake.calls), 2)
        self.assertIsNone(stream_proxy._active_buffer('stale', False, preload=True, revision='2'))
        self.assertIsNone(stream_proxy._standby_buffer)

    def test_detached_prepared_decoder_retains_bounded_disk_prefix(self):
        for size in (192 * 1024, stream_proxy._MAX_STANDBY_PREFIX * 2):
            data = b'a' * size
            response = _FakeUpstreamResponse(chunks=[data[i:i+8192] for i in range(0, size, 8192)])
            buf = stream_proxy._PlaybackBuffer('preview')
            try:
                buf.standby = True
                with buf.ready:
                    item = buf.start(buf.slot, (0, size, size, 'audio/mp4'), response)
                    buf.readers -= 1
                self.assertTrue(response.closed_event.wait(3))
                self.assertEqual(item.spans, [(0, min(size, stream_proxy._MAX_STANDBY_PREFIX))])
            finally:
                buf.retire()

    def test_next_prime_cannot_replace_standby_before_pcm_handoff(self):
        data = bytes(range(251)) * 300
        fake = self._audio(data)
        a, b, c = [stream_proxy.register('https://music.yandex.net/' + name) for name in 'abc']
        self.assertEqual(requests.get(a, headers={'X-GoyMusic-Revision': '1'}, timeout=3).content, data)
        self.assertEqual(requests.get(b, headers={'X-GoyMusic-Preload': '1'}, timeout=3).content, data)
        standby = stream_proxy._standby_buffer
        entered = threading.Event()
        wait = stream_proxy._standby_changed.wait
        def observe(timeout):
            entered.set()
            return wait(timeout)
        slot = c.rsplit('/', 1)[-1]
        prime = threading.Thread(target=stream_proxy._ProxyHandler._prime, args=(slot, '3', True))
        with patch.object(stream_proxy._standby_changed, 'wait', side_effect=observe):
            prime.start()
            self.assertTrue(entered.wait(2))
            self.assertEqual(requests.get(b, headers={'X-GoyMusic-Revision': '2'}, timeout=3).content, data)
            prime.join(2)
        self.assertFalse(prime.is_alive())
        self.assertIs(stream_proxy._buffer, standby)
        self.assertEqual(requests.get(c, headers={'X-GoyMusic-Revision': '4'}, timeout=3).content, data)
        self.assertEqual(len(fake.calls), 3)

    def test_stalled_prime_does_not_block_decoder_or_overwrite_winner(self):
        self._check_stalled_prime(before_headers=True)

    def test_stalled_body_after_prime_headers_does_not_hold_decoder(self):
        self._check_stalled_prime(before_headers=False)

    def _check_stalled_prime(self, before_headers):
        data = bytes(range(251)) * 1000
        started, release = threading.Event(), threading.Event()
        stale = []
        def block_first(response, *args):
            if not started.is_set():
                stale.append(response)
                def slow_body(chunk_size):
                    started.set()
                    release.wait(5)
                    yield b'x' * len(data)
                response.iter_content = slow_body
                if before_headers:
                    started.set()
                    release.wait(5)
        fake = self._audio(data, block_first)
        proxy = stream_proxy.register('https://music.yandex.net/test')
        prime = {'X-GoyMusic-Prime': '1', 'X-GoyMusic-Revision': '1'}
        try:
            self.assertEqual(requests.post(proxy, headers=prime, timeout=3).status_code, 204)
            self.assertTrue(started.wait(2))
            with patch.object(stream_proxy, '_PRIME_WAIT', 0.02):
                self.assertEqual(requests.get(proxy, timeout=2).content, data)
        finally:
            release.set()
        self.assertTrue(stale[0].closed_event.wait(2))
        self.assertEqual(requests.get(proxy, timeout=2).content, data)
        self.assertEqual(len(fake.calls), 2)

    def test_late_post_cannot_steal_next_activation(self):
        data = bytes(range(251)) * 100
        self._audio(data)
        a, b, c = [stream_proxy.register('https://music.yandex.net/' + name) for name in 'abc']
        def revision(n):
            return {'X-GoyMusic-Revision': str(n)}
        preload = {'X-GoyMusic-Preload': '1'}
        self.assertEqual(requests.get(a, headers=revision(1), timeout=3).content, data)
        self.assertEqual(requests.get(b, headers=preload, timeout=3).content, data)
        active = stream_proxy._buffer
        self.assertEqual(requests.post(c, headers=revision(3), timeout=3).status_code, 204)
        pending = stream_proxy._pending_activation
        self.assertIsNotNone(pending)
        self.assertEqual(requests.post(b, headers=revision(2), timeout=3).status_code, 204)
        self.assertIs(stream_proxy._buffer, active)
        self.assertEqual(stream_proxy._pending_activation, pending)
        self.assertEqual(requests.get(c, headers=preload, timeout=3).content, data)
        self.assertEqual(stream_proxy._buffer.slot, pending)
        self.assertEqual(requests.get(a, headers=revision(1), timeout=3).content, data)
        self.assertEqual(stream_proxy._buffer.slot, pending)

    def test_audio_does_not_wait_for_a_full_disk_block(self):
        data = bytes(range(251)) * 1000
        sizes = []
        def check_reads(response, start, end):
            def chunks(chunk_size):
                sizes.append(chunk_size)
                for pos in range(start, end, chunk_size):
                    yield data[pos:min(end, pos + chunk_size)]
            response.iter_content = chunks
        self._audio(data, check_reads)
        url = stream_proxy.register('https://music.yandex.net/test')
        self.assertEqual(requests.get(url, timeout=3).content, data)
        self.assertLessEqual(max(sizes), 8192)

    def test_early_activation_survives_first_preload_request(self):
        data = bytes(range(251)) * 3000
        self._audio(data)
        a, b, c = [stream_proxy.register('https://music.yandex.net/' + name) for name in 'abc']
        self.assertEqual(requests.get(a, timeout=3).content, data)
        self.assertEqual(requests.post(b, timeout=3).status_code, 204)
        self.assertEqual(requests.get(a, timeout=3).content, data)
        headers = {'X-GoyMusic-Preload': '1'}
        self.assertEqual(requests.get(b, headers=headers, timeout=3).content, data)
        playing = stream_proxy._buffer
        self.assertIsNone(stream_proxy._standby_buffer)
        self.assertIsNone(stream_proxy._pending_activation)
        self.assertEqual(requests.get(c, headers=headers, timeout=3).content, data)
        self.assertIs(stream_proxy._buffer, playing)
        self.assertIsNotNone(stream_proxy._standby_buffer)

    def test_replacing_preload_cannot_promote_an_abandoned_manifest(self):
        active = stream_proxy._active_buffer('one', False)
        first = stream_proxy._active_buffer('two', False, True)
        first.manifest = b'playlist'
        stream_proxy._active_buffer('three', False, True)
        self.assertIs(stream_proxy._buffer, active)
        self.assertTrue(first.file.closed)
        self.assertFalse(active.file.closed)

    def test_large_previous_buffer_is_closed(self):
        first = stream_proxy._active_buffer('first', False)
        first.reserved = stream_proxy._MAX_PREVIOUS + 1
        first.media['first'] = stream_proxy._Media(0, first.reserved, 'audio/mp4', None)
        first.media['first'].add(0, first.reserved)
        stream_proxy._active_buffer('second', False)
        self.assertTrue(first.file.closed)
        self.assertIsNone(stream_proxy._previous_buffer)

    def test_two_decoders_share_open_and_media(self):
        from concurrent.futures import ThreadPoolExecutor
        data = bytes(range(256)) * 520
        gate = threading.Event()
        waiting = threading.Event()

        def wait(reply, start, end):
            waiting.set()
            gate.wait(3)

        fake = self._audio(data, wait)
        proxy = stream_proxy.register_soundcloud('https://media.sndcdn.com/test.mp3', False)
        with ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(requests.get, proxy, headers={'Range': 'bytes=0-'}, timeout=4)
            self.assertTrue(waiting.wait(2))
            second = pool.submit(requests.get, proxy, timeout=4)
            gate.set()
            for future in (first, second):
                self.assertEqual(future.result().content, data)
        self.assertEqual(len(fake.calls), 1)

    def test_an_open_reader_survives_retirement_before_delivery(self):
        import io
        from unittest.mock import Mock
        buf = stream_proxy._PlaybackBuffer('a')
        self.addCleanup(buf.retire)
        reply = _FakeUpstreamResponse(206, chunks=[b'12345'])
        item = buf.start('a', (0, 5, 5, 'audio/mpeg'), reply)
        buf.retire()
        self.assertFalse(buf.file.closed)
        handler = Mock(wfile=io.BytesIO())
        self.assertTrue(buf.serve(handler, 'a', (0, 5), True, None, lambda: None, item))
        self.assertEqual(handler.wfile.getvalue(), b'12345')
        self.assertTrue(buf.file.closed)

    def test_gap_not_filled_by_a_changed_response(self):
        buf = stream_proxy._PlaybackBuffer('unit')
        self.addCleanup(buf.retire)
        media = stream_proxy._Media(0, 6, 'audio/mpeg', 'v1')
        buf._write(media, 0, b'123')
        reply = _FakeUpstreamResponse(206, {
            'Content-Length': '3', 'Content-Range': 'bytes 3-5/6', 'ETag': 'v2',
        }, [b'456'])
        self.assertEqual(list(buf._chunk(media, 3, 6, lambda _: reply)), [])
        self.assertEqual(media.spans, [(0, 3)])
        self.assertFalse(media.pending)
        self.assertTrue(reply.closed)

    def test_range_validation_and_long_recording(self):
        headers = {'Content-Type': 'audio/webm', 'Content-Length': '8', 'Content-Range': 'bytes 0-7/33554432'}
        for extra in ({'Content-Range': 'bytes 0-7/6'}, {'Content-Encoding': 'gzip'},
                      {'Content-Type': 'text/html'}, {'Content-Range': 'bytes 0-8/33554432'},
                      {'Content-Range': 'bytes 0-7/999999999'}):
            reply = _FakeUpstreamResponse(206, {**headers, **extra}, [b'abcdefgh'])
            self.assertIsNone(stream_proxy._media_range(reply, (0, None)))
        reply = _FakeUpstreamResponse(206, headers, [b'abcdefgh'])
        self.assertEqual(stream_proxy._media_range(reply, (0, None)), (0, 8, 33554432, 'audio/webm'))

    def test_api_hooks_respect_env_flag(self):
        yt_url = 'https://rr1---sn.googlevideo.com/videoplayback?id=hook'
        ym_url = 'https://mds.storage.yandex.net/get-mp3/hook'
        hls_url = 'https://cf-hls-media.sndcdn.com/playlist.m3u8'
        emitted = []
        ctx = CommandContext(
            call_id='c1',
            write=lambda msg: emitted.append(msg),
            get_api=lambda: None,
            get_yandex_client=lambda: None,
            is_cancelled=lambda: False,
        )

        # Disabled: raw URLs pass through unchanged.
        with patch.object(api, '_resolve_fast_full', return_value=(yt_url, -14.0, 'vid', None, {})), \
             patch.object(api, '_extract_player_meta', return_value=(-14.0, None, None)), \
             patch.object(api, 'safe_print', side_effect=lambda p: emitted.append(p)):
            api.get_stream_url({'videoId': 'vid'}, ctx)
        self.assertEqual(emitted[-1]['url'], yt_url)

        def _fake_yandex(req, yctx):
            yctx.emit({'status': 'ok', 'url': ym_url, 'expires': 123})

        with patch.object(api.yandex, 'yandex_stream_url', side_effect=_fake_yandex):
            api.COMMANDS['yandex_stream_url']({'yandexId': '1'}, ctx)
        self.assertEqual(emitted[-1]['url'], ym_url)

        # Enabled: non-HLS URLs are proxied, HLS URL stays untouched.
        os.environ[stream_proxy.ENV_VAR] = '1'
        with patch.object(api, '_resolve_fast_full', return_value=(yt_url, -14.0, 'vid', None, {})), \
             patch.object(api, '_extract_player_meta', return_value=(-14.0, None, None)), \
             patch.object(api, 'safe_print', side_effect=lambda p: emitted.append(p)):
            api.get_stream_url({'videoId': 'vid'}, ctx)
        self.assertTrue(emitted[-1]['url'].startswith('http://127.0.0.1:'))

        with patch.object(api.yandex, 'yandex_stream_url', side_effect=_fake_yandex):
            api.COMMANDS['yandex_stream_url']({'yandexId': '1'}, ctx)
        self.assertTrue(emitted[-1]['url'].startswith('http://127.0.0.1:'))

        # SoundCloud progressive -> proxied, HLS -> unchanged.
        with patch.object(api._soundcloud, 'resolve_stream', return_value={
            'streamUrl': 'https://cf-media.sndcdn.com/prog.mp3',
            'isHls': False,
            'title': 't',
            'artist': 'a',
        }), patch.object(api, 'safe_print', side_effect=lambda p: emitted.append(p)):
            api.get_preview_url({'url': 'https://soundcloud.com/a/b'}, ctx)
        self.assertTrue(emitted[-1]['streamUrl'].startswith('http://127.0.0.1:'))

        with patch.object(api._soundcloud, 'resolve_stream', return_value={
            'streamUrl': hls_url,
            'isHls': True,
            'title': 't',
            'artist': 'a',
        }), patch.object(api, 'safe_print', side_effect=lambda p: emitted.append(p)):
            api.get_preview_url({'url': 'https://soundcloud.com/a/b'}, ctx)
        self.assertEqual(emitted[-1]['streamUrl'], hls_url)


if __name__ == '__main__':
    unittest.main()
