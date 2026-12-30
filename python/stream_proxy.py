"""Opt-in authenticated loopback streaming proxy for FFmpeg playback.

Enabled only when GOYMUSIC_STREAM_PROXY=1 so that FFmpeg fetches audio streams
through Python's egress IP (avoiding split-tunnel VPN 403 mismatches) with
domain-appropriate headers and HTTP Range forwarding.
"""
from __future__ import annotations

from collections import OrderedDict
from contextlib import nullcontext
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hmac
from itertools import chain
import os
import re
import secrets
import sys
import threading
import tempfile
from urllib.parse import parse_qsl, urljoin, urlparse

import requests
from requests.adapters import HTTPAdapter
from urllib3.exceptions import HTTPError as TransportError

ENV_VAR = 'GOYMUSIC_STREAM_PROXY'
MAX_SLOTS = 64
CHUNK_SIZE = 65536
AUDIO_CHUNK = 8192
REQUEST_TIMEOUT = (10, 30)
MAX_REDIRECTS = 5
_SC_CDN = ('.sndcdn.com', '.soundcloud.cloud')
_MAX_MANIFEST = 2 * 1024 * 1024
_MAX_SEGMENTS = 8192
_manifests: OrderedDict[str, tuple[str, dict[str, str]]] = OrderedDict()

CHROME_UA = (
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 '
    '(KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36'
)

ALLOWED_HOST_SUFFIXES = (
    'googlevideo.com',
    'youtube.com',
    'music.yandex.net',
    'yandex.net',
    'soundcloud.com',
    'sndcdn.com',
    'soundcloud.cloud',
    'akamaized.net',
)

_TOKEN = secrets.token_urlsafe(24)
_lock = threading.Lock()
_standby_changed = threading.Condition(_lock)
_slots: OrderedDict[str, tuple[str, dict[str, str]]] = OrderedDict()
_server: ThreadingHTTPServer | None = None
_server_port: int | None = None
_thread_local = threading.local()
_session_factory = None
# Для каждого запроса FFmpeg создается поток. Переиспользуем TCP/TLS между
# сегментами одного CDN, оставляя cookies и заголовки внутри отдельной сессии.
_audio_pool = HTTPAdapter(pool_connections=4, pool_maxsize=4)
_MAX_BUFFER = 256 * 1024 * 1024
_buffer = None
_previous_buffer = None
_standby_buffer = None
_pending_activation = None
_activation_revision = 0
_MAX_PREVIOUS = 16 * 1024 * 1024
_MAX_STANDBY_PREFIX = 2 * 1024 * 1024
_buffer_worker = threading.BoundedSemaphore(4)
_prime_slots = threading.BoundedSemaphore(2)
_hls_openers = threading.BoundedSemaphore(3)
_PRIME_WAIT = 0.6


class _PrimeOpening(threading.Event):
    pass


def is_enabled() -> bool:
    return os.environ.get(ENV_VAR) == '1'


def _host_matches(host: str, suffixes: tuple[str, ...]) -> bool:
    return any(host == suffix or host.endswith('.' + suffix) for suffix in suffixes)


def is_allowed_upstream_url(url: str) -> bool:
    """Allow only HTTPS URLs targeting known audio CDN hosts."""
    if not url or not isinstance(url, str):
        return False
    try:
        parsed = urlparse(url.strip())
    except Exception:
        return False
    if parsed.scheme.lower() != 'https':
        return False
    host = (parsed.hostname or '').lower().rstrip('.')
    if not host:
        return False
    return _host_matches(host, ALLOWED_HOST_SUFFIXES)


def build_domain_headers(url: str) -> dict[str, str]:
    """Return upstream request headers tailored to the audio CDN host."""
    try:
        host = (urlparse(url).hostname or '').lower().rstrip('.')
    except Exception:
        host = ''

    headers = {
        'User-Agent': CHROME_UA,
        'Accept': '*/*',
        'Accept-Encoding': 'identity',
    }
    if _host_matches(host, ('googlevideo.com', 'youtube.com')):
        headers['Referer'] = 'https://music.youtube.com/'
        headers['Origin'] = 'https://music.youtube.com'
    elif _host_matches(host, ('soundcloud.com', 'sndcdn.com', 'soundcloud.cloud')):
        headers['Referer'] = 'https://soundcloud.com/'
        headers['Origin'] = 'https://soundcloud.com'
    elif _host_matches(host, ('api.music.yandex.net', 'music.yandex.net', 'yandex.net')):
        # Yandex CDN rejects requests carrying unexpected Origin/Referer headers.
        pass
    return headers


def _get_session() -> requests.Session:
    if _session_factory is not None:
        return _session_factory()
    session = getattr(_thread_local, 'session', None)
    if session is None:
        session = requests.Session()
        session.mount('https://', _audio_pool)
        _thread_local.session = session
    return session


def _fetch_upstream(
    url: str,
    base_headers: dict[str, str],
    range_header: str | None,
    soundcloud: bool = False,
) -> tuple[requests.Response | None, int, str]:
    """Open streaming upstream response, validating every redirect hop against allowlist."""
    current_url = url
    session = _get_session()

    for _ in range(MAX_REDIRECTS + 1):
        if not is_allowed_upstream_url(current_url) or (soundcloud and not _sc_media_url(current_url)):
            return None, 403, 'Forbidden upstream host'

        headers = dict(base_headers)
        if _host_matches(
            (urlparse(current_url).hostname or '').lower().rstrip('.'),
            ('googlevideo.com', 'youtube.com', 'music.yandex.net', 'yandex.net', 'soundcloud.com', 'sndcdn.com', 'soundcloud.cloud'),
        ):
            headers = build_domain_headers(current_url)
        if range_header:
            headers['Range'] = range_header

        resp = session.get(
            current_url,
            headers=headers,
            stream=True,
            timeout=REQUEST_TIMEOUT,
            allow_redirects=False,
        )
        if resp.status_code in (301, 302, 303, 307, 308):
            location = resp.headers.get('Location')
            resp.close()
            if not location:
                return None, 502, 'Redirect missing Location header'
            current_url = urljoin(current_url, location)
            continue
        return resp, resp.status_code, ''

    return None, 502, 'Too many redirects'


def _parse_request_path(path: str) -> tuple[str, str] | None:
    # Expected format: /s/<token>/<slot_id>
    clean = path.split('?', 1)[0]
    parts = clean.split('/')
    if len(parts) != 4 or parts[0] != '' or parts[1] != 's':
        return None
    token, slot_id = parts[2], parts[3]
    if not token or not slot_id:
        return None
    return token, slot_id


def _lookup_slot(slot_id: str) -> tuple[str, dict[str, str]] | None:
    with _lock:
        entry = _slots.get(slot_id)
        if entry is None:
            return None
        _slots.move_to_end(slot_id)
        return entry


def _store_slot(url: str, headers: dict[str, str], suffix: str = '') -> str:
    slot_id = secrets.token_urlsafe(16) + suffix
    with _lock:
        _slots[slot_id] = (url, headers)
        _slots.move_to_end(slot_id)
        while len(_slots) > MAX_SLOTS:
            _slots.popitem(last=False)
    return slot_id


def _sc_media_url(url: str) -> bool:
    if not is_allowed_upstream_url(url) or len(url) > 16384 or '\\' in url or any(
        c.isspace() or ord(c) < 32 or ord(c) == 127 for c in url
    ):
        return False
    parsed = urlparse(url)
    return (parsed.netloc.lower() == parsed.hostname and parsed.hostname.endswith(_SC_CDN)
            and not parsed.fragment and not any(
                key.lower() in ('access_token', 'oauth_token', 'track_authorization')
                for key, _ in parse_qsl(parsed.query)))


def register_soundcloud(url: str, is_hls: bool) -> str:
    if not _sc_media_url(url):
        raise ValueError('Invalid SoundCloud stream location')
    if not is_enabled():
        return url
    port, token = ensure_started()
    suffix = '.sc.m3u8' if is_hls else '.sc.audio'
    slot_id = _store_slot(url, build_domain_headers(url), suffix)
    return f'http://127.0.0.1:{port}/s/{token}/{slot_id}'


def _local_manifest(response, base: str, nested: bool = False):
    data = bytearray()
    for chunk in response.iter_content(chunk_size=CHUNK_SIZE):
        if len(data) + len(chunk) > _MAX_MANIFEST:
            raise ValueError('Manifest too large')
        data.extend(chunk)
    lines = data.decode('utf-8-sig').splitlines()
    if not lines or lines[0].strip() != '#EXTM3U':
        raise ValueError('Invalid playlist')
    base = getattr(response, 'url', None) or base
    if any(line.startswith('#EXT-X-STREAM-INF:') for line in lines):
        if nested or any(line.startswith(('#EXT-X-KEY:', '#EXT-X-SESSION-KEY:')) for line in lines):
            raise ValueError('Unsupported variant playlist')
        audio = next((match[1] for line in lines if line.startswith('#EXT-X-MEDIA:') and 'TYPE=AUDIO' in line
                      if (match := re.search(r'(?:^|,)URI="([^"]+)"', line))), None)
        child = audio or next((line.strip() for line in lines if line.strip() and not line.startswith('#')), None)
        if not child:
            raise ValueError('Missing audio variant')
        child_url = urljoin(base, child)
        variant, _, _ = _fetch_upstream(child_url, {}, None, True)
        if variant is None:
            raise ValueError('Invalid audio variant')
        try:
            if variant.status_code != 200:
                raise ValueError('Audio variant unavailable')
            return _local_manifest(variant, child_url, nested=True)
        finally:
            variant.close()

    # Новая версия плейлиста не должна менять адреса уже выданных сегментов.
    slot = secrets.token_urlsafe(16) + '.sc.m3u8'
    media = {}
    mapped = False
    init = None
    opening = []
    total = 0

    def resource(raw, default):
        nonlocal total
        url = urljoin(base, raw)
        total += len(url)
        if not _sc_media_url(url) or len(media) >= _MAX_SEGMENTS or total > _MAX_MANIFEST * 2:
            raise ValueError('Invalid segment')
        tail = urlparse(url).path.rsplit('.', 1)[-1].lower()
        ext = tail if tail in ('mp4', 'm4s', 'm4a', 'aac', 'ts', 'mp3', 'ogg') else default
        name = f'{slot}.{len(media)}.{ext}'
        media[name] = url
        return name

    # В FFmpeg уходят только относительные адреса локального сервера.
    # Не вытесняем 64 обычных потока их сегментами.
    for i, raw in enumerate(lines):
        line = raw.strip()
        if not line:
            continue
        if not line.startswith('#'):
            lines[i] = resource(line, 'm4s' if mapped else 'ts')
            if len(opening) < 2:
                opening.append(media[lines[i]])
        elif line.startswith('#EXT-X-MAP:'):
            prefix, attrs = line.split(':', 1)
            if attrs.startswith('BYTERANGE=') and ',URI=' in attrs:
                byte_range, uri = attrs.split(',', 1)
                attrs = f'{uri},{byte_range}'
            match = re.fullmatch(r'URI="([^"]+)"(,BYTERANGE="[0-9]+(?:@[0-9]+)?")?', attrs)
            if not match:
                raise ValueError('Invalid initialization segment')
            lines[i] = f'{prefix}:URI="{resource(match[1], "mp4")}"{match[2] or ""}'
            if not opening:
                init = next(reversed(media.values()))
            elif len(opening) < 2:
                opening.append(None)
            mapped = True
        elif ('URI=' in line.upper() or line.upper().startswith((
                '#EXT-X-KEY:', '#EXT-X-SESSION-KEY:', '#EXT-X-STREAM-INF:', '#EXT-X-DEFINE:'))):
            raise ValueError('Unsupported playlist')
    if not media:
        raise ValueError('Empty playlist')
    body = ('\n'.join(lines) + '\n').encode()
    warm = () if b'BYTERANGE' in body else tuple(dict.fromkeys(url for url in (init, *opening) if url))
    return slot, media, body, warm


def _publish_manifest(parsed, owner, buf, marker=None, prefetch=False):
    slot, media, body, warm = parsed
    vod = b'#EXT-X-ENDLIST' in body.splitlines()
    # Просроченный запрос не должен вытеснить живой список из кеша.
    with _lock, buf.ready if buf is not None else nullcontext():
        if buf is not None:
            if buf.retired or buf.parked or (marker is not None and buf.opening.get((owner, 0)) is not marker):
                return None
            buf.manifest_slot = slot
            if vod:
                buf.manifest = body
        if not vod and marker is not None:
            return None
        _manifests[slot] = owner, media
        # Для запоздалого GET без буфера допускаем третий список, только
        # если оба других еще нужны декодерам текущего и следующего треков.
        pinned = {b.manifest_slot for b in (_buffer, _standby_buffer) if b is not None}
        pinned.add(slot)
        while len(_manifests) > max(2, len(pinned - {None})):
            expired = next(key for key in _manifests if key not in pinned)
            del _manifests[expired]
            if _previous_buffer is not None and _previous_buffer.manifest_slot == expired:
                _previous_buffer.manifest = None
                _previous_buffer.manifest_slot = None
    if vod and buf is not None and prefetch:
        for url in warm:
            _warm_segment(buf, url)
    return body


def _warm_segment(buf, url):
    # FFmpeg последовательно открывает init и фрагменты для определения формата.
    # Параллельные запросы делят с ним билеты и тот же временный файл.
    if not _hls_openers.acquire(blocking=False):
        return
    ticket = (url, 0)
    with buf.ready:
        if buf.retired or buf.parked or url in buf.media or ticket in buf.opening:
            _hls_openers.release()
            return
        marker = buf.opening[ticket] = _PrimeOpening()

    def finish():
        with buf.ready:
            if buf.opening.get(ticket) is marker:
                del buf.opening[ticket]
            marker.set()
        _hls_openers.release()

    def run():
        response = None
        try:
            response, _, _ = _fetch_upstream(url, {}, 'bytes=0-', True)
            if response is None:
                return
            extent = _media_range(response, (0, None))
            if not extent or extent[2] > 1024 * 1024:
                return
            if buf.start_prime(ticket, marker, extent, response):
                response = None
        except (ValueError, OSError, requests.RequestException):
            pass
        finally:
            finish()
            if response is not None:
                response.close()
    try:
        threading.Thread(target=run, daemon=True, name='hls-open').start()
    except RuntimeError:
        finish()


def _manifest_segment(name: str) -> tuple[str, str] | None:
    slot, sep, _ = name.partition('.sc.m3u8.')
    if not sep:
        return None
    with _lock:
        key = slot + '.sc.m3u8'
        owner, media = _manifests.get(key, (None, {}))
        segment = media.get(name)
        if segment:
            _manifests.move_to_end(key)
            return owner, segment
        return None


def _parse_range(value):
    if value is None:
        return (0, None)
    match = re.fullmatch(r'bytes=(\d{1,18})-(\d{0,18})', value)
    if not match:
        return None
    start = int(match[1])
    end = int(match[2]) + 1 if match[2] else None
    return (start, end) if end is None or end > start else None


def _media_range(response, requested):
    headers = response.headers
    mime = headers.get('Content-Type', 'application/octet-stream')
    if (headers.get('Content-Encoding', 'identity').lower() != 'identity'
            or not mime.lower().startswith(('audio/', 'video/', 'application/octet-stream', 'binary/octet-stream'))
            or not re.fullmatch(r'[0-9]{1,12}', headers.get('Content-Length', ''))):
        return None
    size = int(headers['Content-Length'])
    if size <= 0 or size > _MAX_BUFFER:
        return None
    if response.status_code == 200 and 'Content-Range' not in headers:
        return 0, size, size, mime
    if response.status_code != 206:
        return None
    match = re.fullmatch(r'bytes (\d{1,12})-(\d{1,12})/(\d{1,12})', headers.get('Content-Range', ''))
    if not match:
        return None
    start, last, total = map(int, match.groups())
    if (not last < total <= _MAX_BUFFER or start != requested[0] or last + 1 - start != size
            or last >= (requested[1] or total)):
        return None
    return start, last + 1, total, mime


def _audio_chunks(response):
    # Для обычного диапазона сразу отдаем доступные байты, не ждем заполнения 8 КиБ.
    raw = getattr(response, 'raw', None)
    if (not callable(getattr(raw, 'read1', None)) or response.headers.get('Transfer-Encoding')
            or response.headers.get('Content-Encoding', 'identity').lower() != 'identity'):
        yield from response.iter_content(chunk_size=AUDIO_CHUNK)
        return
    try:
        while data := raw.read1(AUDIO_CHUNK):
            yield data
    except TransportError as error:
        raise requests.ConnectionError('Audio transport failed') from error


def _validator(response):
    return response.headers.get('ETag') or response.headers.get('Last-Modified')


class _Media:
    def __init__(self, base, size, mime, validator):
        self.validator = validator
        self.base = base
        self.size = size
        self.mime = mime
        self.spans = []
        self.pending = {}

    def boundary(self, pos):
        for start, end in self.spans:
            if pos < start:
                return False, start
            if pos < end:
                return True, end
        return False, self.size

    def add(self, start, end):
        # При перемотке загрузчики могут встретиться посередине файла.
        i = 0
        while i < len(self.spans) and self.spans[i][1] < start:
            i += 1
        j = i
        while j < len(self.spans) and self.spans[j][0] <= end:
            start = min(start, self.spans[j][0])
            end = max(end, self.spans[j][1])
            j += 1
        self.spans[i:j] = [(start, end)]


class _PlaybackBuffer:
    """Один временный файл для диапазонов активного трека или его сегментов HLS."""

    def __init__(self, slot):
        self.slot = slot
        self.file = tempfile.TemporaryFile(buffering=0)
        self.ready = threading.Condition()
        self.opening = {}
        self.media = {}
        self.reserved = 0
        self.manifest = None
        self.manifest_slot = None
        self.readers = 0
        self.retired = False
        self.parked = False
        self.standby = False
        self.awaiting_reader = False

    def park(self):
        with self.ready:
            if self.readers or self.opening or not self.media:
                return False
            # При длинной записи учитываем реальную границу записанных данных.
            extent = max((item.base + item.spans[-1][1] for item in self.media.values() if item.spans), default=0)
            if not 0 < extent <= _MAX_PREVIOUS:
                return False
            self.parked = True
            return True

    def keep_prefix(self):
        # Для длинной записи старый декодер может еще читать файл. Отделяем
        # небольшой готовый фрагмент, чтобы новое открытие не ждало сеть.
        prefix = None
        try:
            with self.ready:
                item = self.media.get(self.slot)
                if not item or not item.spans or item.spans[0][0] != 0:
                    return None
                length = min(item.spans[0][1], 512 * 1024)
                if length < 64 * 1024:
                    return None
                prefix = _PlaybackBuffer(self.slot)
                prefix.reserved = item.size
                copy = prefix.media[self.slot] = _Media(0, item.size, item.mime, item.validator)
                self.file.seek(item.base)
                pos = 0
                while pos < length:
                    data = self.file.read(min(length - pos, CHUNK_SIZE))
                    if not data:
                        raise OSError('Incomplete cache read')
                    prefix._write(copy, pos, data)
                    pos += len(data)
                prefix.parked = True
                return prefix
        except OSError:
            if prefix is not None:
                prefix.retire()
            return None

    def retire(self):
        with self.ready:
            self.retired = True
            if not self.readers:
                self.file.close()
            self.ready.notify_all()

    def _write(self, item, pos, data):
        self.file.seek(item.base + pos)
        if self.file.write(data) != len(data):
            raise OSError('Incomplete cache write')
        item.add(pos, pos + len(data))

    def _fill(self, item, request, response, chunks):
        try:
            with self.ready:
                pos, end = item.pending[request]
            for data in chunks:
                if not data:
                    continue
                with self.ready:
                    # Если старт отменили до первого GET, не загружаем остаток трека.
                    if self.awaiting_reader and pos >= 64 * 1024:
                        if not self.ready.wait_for(lambda: not self.awaiting_reader or self.retired or self.parked, 1.0):
                            break
                    if self.file.closed or self.parked or pos + len(data) > end:
                        break
                    # После сохранения PCM декодер закрывается. Не обрываем открытый
                    # ответ посреди короткого трека, оставляем его начало на диске.
                    if (self.standby and not self.readers and not self.awaiting_reader
                            and item.base + pos + len(data) > _MAX_STANDBY_PREFIX):
                        break
                    self._write(item, pos, data)
                    pos += len(data)
                    item.pending[request] = (pos, end)
                    self.ready.notify_all()
                    if pos == end or item.boundary(pos)[0]:
                        break
        except (OSError, requests.RequestException):
            pass
        finally:
            with self.ready:
                del item.pending[request]
                self.ready.notify_all()
            _buffer_worker.release()
            response.close()

    def start_prime(self, ticket, marker, extent, response):
        # До первых байтов GET еще может перехватить зависший прогрев.
        with self.ready:
            if self.opening.get(ticket) is not marker or self.retired or self.parked:
                return False
        chunks = _audio_chunks(response)
        first = next(chunks, None)
        if not first:
            return False
        with self.ready:
            if self.opening.get(ticket) is not marker:
                return False
            return self.start(ticket[0], extent, response, reader=False, chunks=chain((first,), chunks))

    def start(self, key, extent, response, *, reader=True, chunks=None):
        start, end, size, mime = extent
        with self.ready:
            if self.retired or self.parked:
                return None
            item = self.media.get(key)
            if item is None:
                if self.reserved + size > _MAX_BUFFER:
                    return None
                item = self.media[key] = _Media(self.reserved, size, mime, _validator(response))
                self.reserved += size
            elif size != item.size or mime != item.mime or _validator(response) != item.validator:
                # Ответ после смены версии нельзя склеивать с полученными байтами.
                del self.media[key]
                return None
            if not _buffer_worker.acquire(blocking=False):
                return None
            request = object()
            item.pending[request] = (start, end)
            try:
                if chunks is None:
                    chunks = _audio_chunks(response)
                threading.Thread(target=self._fill, args=(item, request, response, chunks),
                                 daemon=True, name='playback-buffer').start()
            except RuntimeError:
                del item.pending[request]
                _buffer_worker.release()
                return None
            # Защищаем файл от закрытия при смене трека до входа в serve.
            self.awaiting_reader = not reader and key == self.slot
            if reader:
                self.readers += 1
            return item

    def relay(self, key, extent, response):
        # Во время серии быстрых переключений все фоновые загрузчики могут
        # ждать сеть. Тогда сохраняем получаемые байты прямо в потоке запроса.
        pos, end, size, mime = extent
        with self.ready:
            item = self.media.get(key)
            if item is None or item.size != size or item.mime != mime or item.validator != _validator(response):
                item = None
        for data in _audio_chunks(response):
            if data and item is not None and pos + len(data) <= end:
                with self.ready:
                    if self.retired or self.parked:
                        item = None
                    else:
                        try:
                            self._write(item, pos, data)
                            self.ready.notify_all()
                        except OSError:
                            item = None
            pos += len(data)
            yield data

    def _chunk(self, item, pos, end, fetch):
        # Если FFmpeg закрыл предыдущий запрос, недостающие байты запрашиваем
        # только до ближайшего сохраненного фрагмента.
        with self.ready:
            if not self.ready.wait_for(lambda: item.boundary(pos)[0] or not any(
                    a == pos and pos < b for a, b in item.pending.values()), timeout=REQUEST_TIMEOUT[1]):
                return
            found, limit = item.boundary(pos)
            limit = min(limit, end)
            if found:
                self.file.seek(item.base + pos)
                data = self.file.read(min(CHUNK_SIZE, limit - pos))
            else:
                request = object()
                item.pending[request] = (pos, limit)
        if found:
            if data:
                yield data
            return
        response = None
        try:
            response = fetch(f'bytes={pos}-{limit - 1}')
            if response is None or _validator(response) != item.validator:
                return
            extent = _media_range(response, (pos, limit))
            if not extent or extent[0] != pos or extent[2] != item.size or extent[1] > limit:
                return
            for data in _audio_chunks(response):
                if not data:
                    continue
                if pos + len(data) > extent[1]:
                    return
                with self.ready:
                    try:
                        self._write(item, pos, data)
                    except OSError:
                        pass
                    pos += len(data)
                    item.pending[request] = (pos, limit)
                    self.ready.notify_all()
                yield data
        finally:
            with self.ready:
                del item.pending[request]
                self.ready.notify_all()
            if response is not None:
                response.close()

    def serve(self, handler, key, requested, partial, fetch, release, item=None):
        pos, end = requested
        if item is None:
            with self.ready:
                item = self.media.get(key)
                if self.retired or self.parked or item is None or pos >= item.size:
                    return False
                if not item.boundary(pos)[0] and not any(
                        a == pos and pos < b for a, b in item.pending.values()):
                    return False
                self.readers += 1
                if self.awaiting_reader:
                    self.awaiting_reader = False
                    self.ready.notify_all()
        end = min(item.size, end or item.size)
        try:
            release()
            handler.send_response(206 if partial else 200)
            handler.send_header('Content-Type', item.mime)
            handler.send_header('Content-Length', str(end - pos))
            if partial:
                handler.send_header('Content-Range', f'bytes {pos}-{end - 1}/{item.size}')
            handler.send_header('Accept-Ranges', 'bytes')
            handler.send_header('Cache-Control', 'no-store')
            handler.send_header('Connection', 'close')
            handler.end_headers()
            while pos < end:
                before = pos
                for chunk in self._chunk(item, pos, end, fetch):
                    handler.wfile.write(chunk)
                    pos += len(chunk)
                if pos == before:
                    break
            return True
        finally:
            with self.ready:
                self.readers -= 1
                if self.retired and not self.readers:
                    self.file.close()


def _activate(buf):
    global _buffer, _previous_buffer
    if _buffer is not None:
        previous = _buffer if _buffer.park() else _buffer.keep_prefix()
        if previous is not _buffer:
            _buffer.retire()
        if previous is not None:
            if _previous_buffer is not None:
                _previous_buffer.retire()
            _previous_buffer = previous
    with buf.ready:
        buf.parked = False
        buf.standby = False
    _buffer = buf
    _standby_changed.notify_all()


def _current_activation(revision, *, preload=False):
    # POST от старого декодера может прийти уже после GET нового трека.
    global _activation_revision
    if revision is None:
        return True
    if not revision.isascii() or not revision.isdecimal() or len(revision) > 20:
        return False
    value = int(revision)
    if value < _activation_revision:
        return False
    if not preload:
        _activation_revision = value
    return True


def _active_buffer(slot, segment, preload=False, revision=None):
    global _previous_buffer, _standby_buffer, _pending_activation
    with _standby_changed:
        # Из кеша PCM звук идет раньше первого GET. Не отдаем его буфер
        # следующему фоновому POST, пока декодер забирает текущий трек.
        if preload and revision is not None and not _standby_changed.wait_for(
                lambda: _standby_buffer is None or _standby_buffer.slot == slot, 0.25):
            return None
        if not _current_activation(revision, preload=preload):
            return _buffer if not preload and _buffer is not None and _buffer.slot == slot else None
        if slot == _pending_activation:
            preload = False
        if _buffer is not None and _buffer.slot == slot:
            return _buffer
        if _standby_buffer is not None and _standby_buffer.slot == slot:
            if preload or (segment and slot != _pending_activation):
                return _standby_buffer
            _pending_activation = None
            _activate(_standby_buffer)
            _standby_buffer = None
            return _buffer
        if segment:
            return None
        if _previous_buffer is not None and _previous_buffer.slot == slot:
            buf = _previous_buffer
            _previous_buffer = None
            with buf.ready:
                buf.parked = False
        else:
            try:
                buf = _PlaybackBuffer(slot)
            except OSError:
                return None
        if preload:
            # Новый декодер не должен вытеснять диапазоны еще играющего трека.
            # При передаче подготовленного декодера его заголовок остается тем же.
            if _standby_buffer is not None:
                _standby_buffer.retire()
            buf.standby = True
            _standby_buffer = buf
        else:
            if _standby_buffer is not None:
                _standby_buffer.retire()
                _standby_buffer = None
            _pending_activation = None
            _activate(buf)
        return buf



class _ProxyHandler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def do_POST(self):
        global _standby_buffer, _pending_activation
        parsed = _parse_request_path(self.path)
        if not parsed or not hmac.compare_digest(parsed[0], _TOKEN):
            self._send_error_plain(403, 'Forbidden')
            return
        revision = self.headers.get('X-GoyMusic-Revision')
        if self.headers.get('X-GoyMusic-Prime') == '1' and revision is not None:
            self.send_response(204)
            self.send_header('Connection', 'close')
            self.end_headers()
            if _prime_slots.acquire(blocking=False):
                try:
                    self._prime(parsed[1], revision, self.headers.get('X-GoyMusic-Preload') == '1')
                finally:
                    _prime_slots.release()
            return
        with _lock:
            if _current_activation(revision):
                _pending_activation = None
                if _standby_buffer is not None and _standby_buffer.slot == parsed[1]:
                    _activate(_standby_buffer)
                    _standby_buffer = None
                elif parsed[1] in _slots and (_buffer is None or _buffer.slot != parsed[1]):
                    # При быстром переходе команда активации может опередить первый GET декодера.
                    _pending_activation = parsed[1]
        self.send_response(204)
        self.send_header('Connection', 'close')
        self.end_headers()

    @staticmethod
    def _prime(slot_id, revision, preload):
        entry = _lookup_slot(slot_id)
        if entry is None or not is_allowed_upstream_url(entry[0]):
            return
        buf = _active_buffer(slot_id, False, preload=preload, revision=revision)
        if buf is None:
            return
        # Один и тот же билет с GET. Если декодер уже начал загрузку, уступаем ему.
        ticket = (slot_id, 0)
        with buf.ready:
            if (buf.retired or buf.parked or buf.manifest is not None
                    or slot_id in buf.media or ticket in buf.opening):
                return
            marker = buf.opening[ticket] = _PrimeOpening()
        response = None
        try:
            manifest = slot_id.endswith('.sc.m3u8')
            response, _, _ = _fetch_upstream(entry[0], entry[1], None if manifest else 'bytes=0-',
                                              manifest or slot_id.endswith('.sc.audio'))
            if response is None or response.status_code not in (200, 206):
                return
            with buf.ready:
                if buf.opening.get(ticket) is not marker or buf.retired or buf.parked:
                    return
            if manifest:
                _publish_manifest(_local_manifest(response, entry[0]), slot_id, buf, marker, prefetch=True)
                return
            extent = _media_range(response, (0, None))
            if extent and buf.start_prime(ticket, marker, extent, response):
                response = None
        except (ValueError, OSError, requests.RequestException):
            # Обычный GET сможет повторить запрос.
            pass
        finally:
            with buf.ready:
                if buf.opening.get(ticket) is marker:
                    del buf.opening[ticket]
                marker.set()
            if response is not None:
                response.close()

    def log_message(self, format, *args):  # noqa: A002
        # Keep stdout/stderr clean for the JSON-RPC pipe.
        return

    def end_headers(self):
        self._committed = True
        super().end_headers()

    def _send_error_plain(self, code: int, message: str):
        if getattr(self, '_committed', False):
            self.close_connection = True
            return
        body = message.encode('utf-8', errors='replace')
        try:
            self.send_response(code)
            self.send_header('Content-Type', 'text/plain; charset=utf-8')
            self.send_header('Content-Length', str(len(body)))
            self.send_header('Connection', 'close')
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
            pass

    def _send_manifest(self, body):
        self.send_response(200)
        self.send_header('Content-Type', 'application/vnd.apple.mpegurl')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        self._committed = False
        parsed = _parse_request_path(self.path)
        if parsed is None:
            self._send_error_plain(404, 'Not found')
            return

        token, slot_id = parsed
        if not hmac.compare_digest(token, _TOKEN):
            self._send_error_plain(403, 'Forbidden')
            return

        owner, segment = _manifest_segment(slot_id) or (slot_id, None)
        manifest = slot_id.endswith('.sc.m3u8')
        soundcloud = manifest or segment is not None or slot_id.endswith('.sc.audio')
        entry = (segment, build_domain_headers(segment)) if segment else _lookup_slot(slot_id)
        if entry is None:
            self._send_error_plain(404, 'Unknown slot')
            return

        upstream_url, domain_headers = entry
        if not is_allowed_upstream_url(upstream_url):
            self._send_error_plain(403, 'Forbidden upstream host')
            return

        range_header = self.headers.get('Range')
        requested = _parse_range(range_header)
        buf = _active_buffer(owner, bool(segment), self.headers.get('X-GoyMusic-Preload') == '1',
                             self.headers.get('X-GoyMusic-Revision')) if requested else None
        key = segment or slot_id
        upstream_resp = None
        ticket = None
        extent = None

        def fetch(header):
            return _fetch_upstream(upstream_url, domain_headers, header, soundcloud)[0]

        def release():
            nonlocal ticket
            if ticket is not None:
                with buf.ready:
                    buf.opening.pop(ticket).set()
                ticket = None

        try:
            if buf is not None:
                # Один запрос за заголовками на одинаковую позицию, даже если
                # декодер и измеритель громкости открыли поток одновременно.
                while True:
                    with buf.ready:
                        waiting = buf.opening.get((key, requested[0]))
                        if waiting is None:
                            ticket = (key, requested[0])
                            buf.opening[ticket] = threading.Event()
                            break
                    if isinstance(waiting, _PrimeOpening):
                        if not waiting.wait(_PRIME_WAIT):
                            with buf.ready:
                                if buf.opening.get((key, requested[0])) is waiting:
                                    del buf.opening[(key, requested[0])]
                                    waiting.set()
                    elif not waiting.wait(REQUEST_TIMEOUT[1]):
                        break
                if manifest:
                    body = buf.manifest
                    if body is not None:
                        self._send_manifest(body)
                        return
                elif buf.serve(self, key, requested, range_header is not None, fetch, release):
                    return
            upstream_resp, err_status, err_msg = _fetch_upstream(
                upstream_url, domain_headers, None if manifest else range_header, soundcloud
            )
            if upstream_resp is None:
                self._send_error_plain(err_status, err_msg)
                return

            status = upstream_resp.status_code
            if manifest and status in (200, 206):
                try:
                    body = _publish_manifest(_local_manifest(upstream_resp, upstream_url), owner, buf,
                                             prefetch='X-GoyMusic-Revision' in self.headers
                                             or 'X-GoyMusic-Preload' in self.headers)
                except (ValueError, requests.RequestException):
                    self._send_error_plain(502, 'Invalid media playlist')
                    return
                if body is None:
                    self._send_error_plain(410, 'Playback changed')
                    return
                self._send_manifest(body)
                return
            if buf is not None and not manifest:
                extent = _media_range(upstream_resp, requested)
                if extent and (item := buf.start(key, extent, upstream_resp)):
                    upstream_resp = None
                    buf.serve(self, key, extent[:2], status == 206, fetch, release, item)
                    return
            if status not in (200, 206):
                self._send_error_plain(status if 400 <= status < 600 else 502, 'Upstream unavailable')
                return
            self.send_response(status)

            content_type = upstream_resp.headers.get('Content-Type')
            if content_type:
                self.send_header('Content-Type', content_type)
            content_length = upstream_resp.headers.get('Content-Length')
            if content_length:
                self.send_header('Content-Length', content_length)
            content_range = upstream_resp.headers.get('Content-Range')
            if content_range:
                self.send_header('Content-Range', content_range)
            self.send_header('Accept-Ranges', 'bytes')
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Connection', 'close')
            self.end_headers()

            if status in (200, 206):
                chunks = (buf.relay(key, extent, upstream_resp) if extent else
                          _audio_chunks(upstream_resp))
                for chunk in chunks:
                    if not chunk:
                        continue
                    self.wfile.write(chunk)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            # Expected when FFmpeg seeks or stops mid-stream.
            pass
        except requests.RequestException as exc:
            print(f'[stream_proxy] upstream error: {type(exc).__name__}', file=sys.stderr)
            if upstream_resp is None:
                self._send_error_plain(502, 'Bad gateway')
        except Exception as exc:
            print(f'[stream_proxy] unexpected error: {type(exc).__name__}', file=sys.stderr)
            if upstream_resp is None:
                self._send_error_plain(502, 'Bad gateway')
        finally:
            release()
            if upstream_resp is not None:
                try:
                    upstream_resp.close()
                except Exception:
                    pass


def ensure_started() -> tuple[int, str]:
    """Start the loopback server lazily on a daemon thread and return (port, token)."""
    global _server, _server_port
    with _lock:
        if _server is not None and _server_port is not None:
            return _server_port, _TOKEN

        srv = ThreadingHTTPServer(('127.0.0.1', 0), _ProxyHandler)
        srv.daemon_threads = True
        port = int(srv.server_address[1])
        thread = threading.Thread(target=srv.serve_forever, name='goymusic-stream-proxy', daemon=True)
        thread.start()
        _server = srv
        _server_port = port
        print(f'[stream_proxy] listening on 127.0.0.1:{port}', file=sys.stderr)
        return port, _TOKEN


def register(url: str) -> str:
    """Register an upstream audio URL and return a local proxy URL when enabled.

    Returns url unchanged when GOYMUSIC_STREAM_PROXY is not '1' or when url is
    not an allowed HTTPS audio CDN URL.
    """
    if not is_enabled() or not url or not isinstance(url, str):
        return url
    if not is_allowed_upstream_url(url):
        return url
    port, token = ensure_started()
    slot_id = _store_slot(url, build_domain_headers(url))
    return f'http://127.0.0.1:{port}/s/{token}/{slot_id}'


def stop_for_tests() -> None:
    """Shut down the loopback server and clear slots (used by unit tests)."""
    global _server, _server_port, _buffer, _previous_buffer, _standby_buffer, _pending_activation, _activation_revision
    with _lock:
        _activation_revision = 0
        _pending_activation = None
        if _standby_buffer is not None:
            _standby_buffer.retire()
            _standby_buffer = None
        if _previous_buffer is not None:
            _previous_buffer.retire()
            _previous_buffer = None
        if _buffer is not None:
            _buffer.retire()
            _buffer = None
        srv = _server
        _server = None
        _server_port = None
        _slots.clear()
        _manifests.clear()
    _audio_pool.close()
    if srv is not None:
        srv.shutdown()
        srv.server_close()
