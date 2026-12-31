"""Загрузка страницы трека в текущей сессии YouTube."""
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
import hashlib
import json
import math
from pathlib import Path
import threading
import time
from urllib.parse import urlsplit

import requests

from .youtube_channel import VIDEO_ID


class WatchUnavailable(Exception):
    pass


def _retry_seconds(value):
    if value:
        try:
            if value.strip().isascii() and value.strip().isdigit():
                return max(1, min(int(value), 2**31 - 1))
            eta = parsedate_to_datetime(value)
            return max(1, math.ceil((eta - datetime.now(timezone.utc)).total_seconds()))
        except (ValueError, TypeError, OverflowError):
            pass
    return 60


def scoped_profile(profile, browser_file):
    if not profile or not browser_file:
        return None
    try:
        scope = json.loads(Path(browser_file).with_name('youtube-watch-scope.json').read_text('utf8'))
    except (OSError, ValueError):
        return None
    if not isinstance(scope, dict):
        return None
    headers = {k.lower(): v for k, v in profile.items() if isinstance(v, str)}
    pairs = []
    for part in headers.get('cookie', '').split(';'):
        part = part.strip()
        if '=' not in part or part.startswith('__Host-'):
            continue
        expiry = scope.get(hashlib.sha256(part.encode()).hexdigest())
        if type(expiry) in (float, int) and (expiry == 0 or expiry > time.time()):
            pairs.append(part)
    if not pairs:
        return None
    selected = {k: headers[k] for k in ('user-agent', 'accept-language') if headers.get(k)}
    selected['cookie'] = '; '.join(pairs)
    return selected


class WatchSession:
    def __init__(self):
        self._lock = threading.Lock()
        self._admission = threading.Lock()
        self._until = 0.0

    def retry_after(self):
        with self._lock:
            return max(0, math.ceil(self._until - time.monotonic()))

    def load(self, video_id, profile):
        with self._admission:
            return self._request(video_id, profile)

    def _request(self, video_id, profile):
        if not isinstance(video_id, str) or not VIDEO_ID.fullmatch(video_id):
            raise ValueError('Invalid YouTube video ID')
        if self.retry_after():
            raise WatchUnavailable('YouTube watch rate limited')
        try:
            res = requests.get('https://www.youtube.com/watch', params={'v': video_id},
                               headers=profile or {}, allow_redirects=False, timeout=(3, 5))
        except requests.RequestException:
            raise WatchUnavailable('YouTube watch request failed') from None
        if res.status_code == 429 or (res.is_redirect and
                urlsplit(res.headers.get('Location', '')).path.startswith('/sorry')):
            delay = _retry_seconds(res.headers.get('Retry-After'))
            with self._lock:
                self._until = max(self._until, time.monotonic() + delay)
            raise WatchUnavailable('YouTube watch rate limited')
        if res.status_code != 200 or not res.content:
            raise WatchUnavailable(f'YouTube watch HTTP {res.status_code}')
        return res.text
