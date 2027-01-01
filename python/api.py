import sys
import os
import io

# Force using local fork - MUST BE AT THE VERY TOP
BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(BASE_DIR, 'python'))
sys.path.insert(0, os.path.join(BASE_DIR, 'python', 'fork'))

if os.environ.get("GOYMUSIC_DIRECT_IFINDEX"):
    from backend.direct_network import enable_direct_network
    enable_direct_network(os.environ["GOYMUSIC_DIRECT_IFINDEX"])

import copy
import gc
import json
import logging
import math
import threading
import concurrent.futures
from contextlib import contextmanager, nullcontext
import time
import random
import traceback
import importlib
import importlib.util
import requests
import re
from functools import partial
from urllib.parse import parse_qsl, urlparse, urlunparse

from ytmusicapi import YTMusic, OAuthCredentials
from ytmusicapi.navigation import nav
from ytmusicapi.mixins._utils import get_datestamp
from backend import catalog, discovery, history, imports, library, local_media, lyrics, yandex
from backend.context import CommandContext
from backend.youtube_watch import WatchSession, WatchUnavailable, scoped_profile
from backend.local_media import _ffmpeg_loudness_i, get_ffmpeg_exe, measure_local_gain_db, measure_loudness_full
from backend.soundcloud import (
    ScAccessError, ScUnauthorizedError, ScStreamUnavailableError, SoundCloudCommands, _sc_api_url_is_trusted, _sc_extract_track_id,
)

# Force UTF-8 for communication to handle Russian text on Windows
sys.stdin = io.TextIOWrapper(sys.stdin.buffer, encoding='utf-8')
sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding='utf-8')

# YouTube отдает заголовки >16KB (connection-allowlist-report-only), из-за чего
# undici в Node.js падает с UND_ERR_HEADERS_OVERFLOW при запуске botGuard.js.
_NODE_HEADER_FLAG = '--max-http-header-size=131072'


def _ensure_node_header_limit():
    opts = os.environ.get('NODE_OPTIONS', '')
    if '--max-http-header-size' not in opts:
        os.environ['NODE_OPTIONS'] = f'{opts} {_NODE_HEADER_FLAG}'.strip()


_ensure_node_header_limit()

# Paths
BASE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
USER_DATA_DIR = os.environ.get('GOYMUSIC_USER_DATA', BASE_DIR)
NATIVE_CLIENT = os.environ.get('GOYMUSIC_NATIVE_CLIENT')
OAUTH_FILE = os.path.join(USER_DATA_DIR, 'oauth.json')
BROWSER_FILE = os.path.join(USER_DATA_DIR, 'browser.json')
YANDEX_FILE = os.path.join(USER_DATA_DIR, 'yandex.json')

# Credentials (not used if using browser.json)
CLIENT_ID = None
CLIENT_SECRET = None

# Region Settings for Relevance
HL = 'ru'
GL = 'BY'

# Global state
_auth_data = None
_auth_type = None # 'browser' or 'oauth'
_auth_profile = None
_native_signed_out = bool(NATIVE_CLIENT) and os.environ.get('GOYMUSIC_NATIVE_YOUTUBE_SIGNED_OUT') == '1'
ytm_lock = threading.Lock()
stdout_lock = threading.Lock()
_catalog_reply_lock = threading.Lock()

# Яндекс.Музыка: клиент кэшируется как get_api() для YTMusic -- токен читается
# один раз из yandex.json, пересоздаётся только на login/logout.
_yandex_client = None
_yandex_lock = threading.Lock()

# dataSyncId аккаунта для GVS PO Token (см. _fetch_stream_meta) — стабилен на весь сеанс,
# достаём один раз из первого успешного player-ответа и переиспользуем.
_yt_data_sync_id = None

# PO Token, добытый Electron'ом из настоящего скрытого браузерного окна (см.
# команду 'set_po_token') — открывает web_music-клиенту адаптивные (opus/aac)
# форматы вместо legacy itag18. Не вечен, Electron периодически перевыпускает.
_yt_po_token = None

# Task management
active_tasks = {} # callId -> threading.Event
tasks_lock = threading.Lock()
thread_local = threading.local()

def _google_auth_profiles():
    yield BROWSER_FILE, OAUTH_FILE
    if not NATIVE_CLIENT:
        return
    if NATIVE_CLIENT == 'override' and not os.environ.get('GOYMUSIC_ELECTRON_PROFILE'):
        return
    from backend.profile_paths import get_electron_data_dir
    source = get_electron_data_dir()
    if source and os.path.normcase(os.path.abspath(source)) != os.path.normcase(os.path.abspath(USER_DATA_DIR)):
        yield os.path.join(source, 'browser.json'), os.path.join(source, 'oauth.json')


def try_load_auth(force=False):
    global _auth_data, _auth_type, _auth_profile, _native_signed_out
    with ytm_lock:
        if _native_signed_out:
            if not force:
                return False
            _native_signed_out = False
        if _auth_data and not force: return True
        
        for browser_file, oauth_file in _google_auth_profiles():
            for kind, path in (('browser', browser_file), ('oauth', oauth_file)):
                try:
                    with open(path, encoding='utf-8') as file:
                        data = json.load(file)
                except FileNotFoundError:
                    continue
                except (OSError, ValueError) as error:
                    print(f"Failed to load {kind}.json: {type(error).__name__}", file=sys.stderr)
                    continue
                if isinstance(data, dict) and data:
                    _auth_data = data
                    _auth_type = kind
                    _auth_profile = (browser_file, oauth_file)
                    print(f"Auth loaded: {kind}.json", file=sys.stderr)
                    return True
        
        _auth_data = None
        _auth_type = None
        _auth_profile = None
        return False

_api_cache = None  # (auth_data, auth_type, YTMusic)

def _build_api():
    if not _auth_data:
        return YTMusic(language=HL, location=GL)

    if _auth_type == 'browser':
        return YTMusic(auth=_auth_data, language=HL, location=GL)
    else:
        token_dict = {k: v for k, v in _auth_data.items() if k not in ['client_id', 'client_secret']}
        if CLIENT_ID:
            creds = OAuthCredentials(client_id=CLIENT_ID, client_secret=CLIENT_SECRET)
            return YTMusic(auth=token_dict, oauth_credentials=creds, language=HL, location=GL)
        return YTMusic(auth=token_dict, language=HL, location=GL)

def get_api():
    """YTMusic для текущей задачи. Инстанс кэшируется: его конструктор ходит в сеть
    за context (~0.7с), а раньше это платилось на КАЖДУЮ команду. Сам объект после
    __init__ иммутабелен и делит thread-safe requests.Session, шарить между потоками
    можно. Сверка `is _auth_data` сбрасывает кэш на любой перезагрузке авторизации."""
    global _api_cache
    if not _auth_data:
        try_load_auth()

    cached = _api_cache
    if cached and cached[0] is _auth_data and cached[1] == _auth_type:
        return cached[2]

    api = _build_api()
    _api_cache = (_auth_data, _auth_type, api)
    return api

_JSONL_SPECIAL = re.compile(r"[\u0085\u2028\u2029\ud800-\udfff]")
_JSONL_SEPARATORS = (',', ':')


def _jsonl_payload(data, ascii_only):
    line = json.dumps(data, ensure_ascii=ascii_only, separators=_JSONL_SEPARATORS)
    if not ascii_only:
        # Держим непарные суррогаты и дополнительные разделители строк в экранированном виде.
        line = _JSONL_SPECIAL.sub(lambda match: f"\\u{ord(match[0]):04x}", line)
    return line


def _reply_cancelled(call_id):
    if not call_id:
        return False
    with tasks_lock:
        cancelled = active_tasks.get(call_id)
        return cancelled is not None and cancelled.is_set()


def safe_print(data):
    call_id = data.get('callId')
    if _reply_cancelled(call_id):
        print(f"Discarding result for cancelled task {call_id}", file=sys.stderr)
        return

    stdout = sys.stdout
    encoding = getattr(stdout, 'encoding', None)
    ascii_only = bool(encoding) and encoding.lower().replace('_', '-') not in ('utf-8', 'utf8', 'cp65001')
    # Сериализуем большие ответы по одному, но оставляем канал свободным для адреса потока.
    playback = call_id is not None and call_id == getattr(thread_local, 'playback_id', None)
    with nullcontext() if playback else _catalog_reply_lock:
        if _reply_cancelled(call_id):
            return
        line = _jsonl_payload(data, ascii_only)
        with stdout_lock:
            if _reply_cancelled(call_id):
                return
            try:
                stdout.write(line)
            except UnicodeEncodeError:
                if ascii_only:
                    raise
                stdout.write(_jsonl_payload(data, True))
            stdout.write('\n')
            stdout.flush()
            if playback:
                thread_local.playback_replied = True


def is_cancelled():
    call_id = getattr(thread_local, 'call_id', None)
    if not call_id: return False
    with tasks_lock:
        cancelled = call_id in active_tasks and active_tasks[call_id].is_set()
        if cancelled:
            print(f"Cancellation detected for task {call_id}", file=sys.stderr)
        return cancelled

# --- SoundCloud internal api-v2 client_id (для поиска артистов/альбомов) ---
_SC_UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36'
# app_version шлёт веб-клиент SoundCloud вместе с write-запросами (лайк). Может устаревать.
_SC_APP_VERSION = '1782399945'  # fallback; реальная версия тянется живьём из versions.json
_sc_client_id = None
_sc_rejected_catalog_hint = None
_sc_app_version = None

def get_sc_client_id(force=False):
    """Достаёт client_id из публичных JS-ассетов soundcloud.com (как делает их веб-плеер). Кэшируется."""
    global _sc_client_id
    if not force:
        if _sc_client_id:
            return _sc_client_id
        hint = getattr(thread_local, 'sc_catalog_hint', None)
        if hint and hint != _sc_rejected_catalog_hint:
            return hint
    try:
        r = requests.get('https://soundcloud.com/', timeout=10, headers={'User-Agent': _SC_UA})
        scripts = re.findall(r'<script[^>]+src="(https://a-v2\.sndcdn\.com/assets/[^"]+\.js)"', r.text)
        for src in reversed(scripts):
            try:
                js = requests.get(src, timeout=10, headers={'User-Agent': _SC_UA}).text
                m = re.search(r'client_id\s*[:=]\s*"([a-zA-Z0-9]{20,})"', js)
                if m:
                    _sc_client_id = m.group(1)
                    if not getattr(thread_local, 'quiet_sc_client_id', False):
                        print(f"[soundcloud] resolved client_id", file=sys.stderr)
                    return _sc_client_id
            except Exception:
                continue
    except Exception as e:
        if not getattr(thread_local, 'quiet_sc_client_id', False):
            print(f"[soundcloud] client_id resolve failed: {e}", file=sys.stderr)
    return _sc_client_id

def get_sc_app_version():
    """Живая версия веб-приложения SoundCloud (как делает их плеер). Кэшируется, есть фолбэк."""
    global _sc_app_version
    if _sc_app_version:
        return _sc_app_version
    try:
        j = requests.get('https://soundcloud.com/versions.json', timeout=8).json()
        v = str((j or {}).get('app') or '')
        if v:
            _sc_app_version = v
            print(f"[soundcloud] app_version {v}", file=sys.stderr)
    except Exception as e:
        print(f"[soundcloud] app_version fetch failed: {e}", file=sys.stderr)
    return _sc_app_version or _SC_APP_VERSION

def _sc_headers(oauth_token=None):
    h = {'User-Agent': _SC_UA}
    if oauth_token:
        h['Authorization'] = f'OAuth {oauth_token}'
    return h

def _sc_api_get(path, params, oauth_token=None, retry_on_401=True):
    """GET к api-v2.soundcloud.com; oauth_token -> авторизованный запрос."""
    cid = get_sc_client_id()
    if not cid:
        return None
    p = dict(params or {})
    p['client_id'] = cid
    url = f'https://api-v2.soundcloud.com{path}'
    if not _sc_api_url_is_trusted(url):
        return None
    r = requests.get(url, params=p, timeout=12, headers=_sc_headers(oauth_token),
                     allow_redirects=not oauth_token)
    if 300 <= r.status_code < 400:
        return None
    if r.status_code == 401:
        # client_id протух - обновляем только для публичных запросов; для авторизованных сигнализируем 401 наверх.
        if retry_on_401 and not oauth_token:
            get_sc_client_id(force=True)
            return _sc_api_get(path, params, retry_on_401=False)
        if oauth_token:
            raise ScUnauthorizedError('HTTP 401')
    if oauth_token and r.status_code in (403, 429):
        raise ScAccessError(r.status_code)
    if r.ok:
        return r.json()
    return None

# Monkey-patch YTMusic._send_request to support cancellation
_original_send_request = YTMusic._send_request
def _patched_send_request(self, endpoint, body, additionalParams=""):
    if is_cancelled():
        raise Exception("Cancelled by client")
    return _original_send_request(self, endpoint, body, additionalParams)

YTMusic._send_request = _patched_send_request

def sanitize(s):
    result = "".join(['-' if c in r'<>:"/\|?* ' else c for c in str(s)]).strip('-')
    while '..' in result:
        result = result.replace('..', '-')
    return result or 'Unknown'

def _deep_find(obj, key):
    """Первое значение key в произвольно вложенном ответе плеера."""
    if isinstance(obj, str):
        try: obj = json.loads(obj)
        except Exception: return None

    if isinstance(obj, dict):
        if key in obj:
            return obj[key]
        for v in obj.values():
            res = _deep_find(v, key)
            if res is not None: return res
    elif isinstance(obj, list):
        for item in obj:
            res = _deep_find(item, key)
            if res is not None: return res
    return None


# Шкала loudnessDb у YouTube целится в -7 LUFS, а не в -14. Замер на 6 треках
# (python/test_loudness.py): после гейна 10^(-loudnessDb/20) все шесть приезжают в
# -7.03..-7.09, разброс 0.02 дБ. Наш SoundCloud-путь целится в -14, отсюда и было
# расхождение источников на 7 дБ, и клиппинг на громких мастерингах (пики до +5.98 dBTP).
# Поле perceptualLoudnessDb (= loudnessDb - 7) для этого НЕ подходит: оно смещает в
# другую сторону, к ~0 LUFS.
_YT_TARGET_OFFSET = 7.0

def extract_loudness(obj):
    """Поправка громкости до -14 LUFS в шкале плеера (gain = 10^(-loudness/20))."""
    value = _deep_find(obj, 'loudnessDb')
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    try:
        normalized = value + _YT_TARGET_OFFSET
    except OverflowError:
        return None
    return normalized if math.isfinite(normalized) else None

def _new_yandex_client(token):
    from yandex_music import Client as _YClient
    from yandex_music.utils.request import Request as _YRequest
    return _YClient(token, request=_YRequest(timeout=15)).init()


def _read_yandex_token(path):
    with open(path, encoding='utf-8') as file:
        return file.read().strip()


def _legacy_yandex_token(native):
    paths = [YANDEX_FILE]
    if native:
        from backend.profile_paths import get_electron_data_dir
        source = get_electron_data_dir()
        if source:
            paths.append(os.path.join(source, 'yandex.json'))
    for path in paths:
        try:
            with open(path, encoding='utf-8') as file:
                token = json.load(file).get('token')
                return token.strip() if isinstance(token, str) else ''
        except FileNotFoundError:
            continue
    return ''


def _save_native_yandex_token(path, token, *, replace):
    import tempfile

    directory = os.path.dirname(os.path.abspath(path))
    os.makedirs(directory, exist_ok=True)
    temp = None
    try:
        with tempfile.NamedTemporaryFile(mode='w', dir=directory, encoding='utf-8', delete=False) as file:
            temp = file.name
            file.write(token)
        if replace:
            os.replace(temp, path)
        elif os.name == 'nt':
            os.rename(temp, path)
        else:
            os.link(temp, path)
    finally:
        if temp is not None:
            try:
                os.unlink(temp)
            except FileNotFoundError:
                pass


def _migrate_yandex_session(native):
    token = _legacy_yandex_token(native)
    if not token:
        return None
    client = _new_yandex_client(token)
    if not getattr(getattr(client, 'me', None), 'account', None):
        return None
    try:
        _save_native_yandex_token(native, token, replace=False)
    except FileExistsError:
        # Настройка или выход из другой копии Rust важнее импорта.
        chosen = _read_yandex_token(native)
        return _new_yandex_client(chosen) if chosen else None
    return client


def get_yandex_client(force=False):
    global _yandex_client
    with _yandex_lock:
        native = os.environ.get('GOYMUSIC_NATIVE_YANDEX_FILE')
        if not native and _yandex_client is not None and not force:
            return _yandex_client
        try:
            if native:
                # Rust может сменить аккаунт или выйти, пока обработчик аудио продолжает работать.
                try:
                    token = _read_yandex_token(native)
                except FileNotFoundError:
                    _yandex_client = _migrate_yandex_session(native)
                    return _yandex_client
                if token and not force and getattr(_yandex_client, 'token', None) == token:
                    return _yandex_client
            else:
                token = _legacy_yandex_token(None)
            _yandex_client = _new_yandex_client(token) if token else None
        except Exception as e:
            _yandex_client = None
            print(f"[yandex] client unavailable: {type(e).__name__}", file=sys.stderr)
        return _yandex_client


def yandex_native_reload(request, ctx):
    global _yandex_client
    path = os.environ.get('GOYMUSIC_NATIVE_YANDEX_FILE')
    token = request.get('token')
    if not path or not isinstance(token, str):
        ctx.emit({'status': 'error', 'message': 'Native profile unavailable'})
        return
    try:
        with _yandex_lock:
            token = token.strip()
            client = _new_yandex_client(token) if token else None
            account = getattr(getattr(client, 'me', None), 'account', None)
            if token and not account:
                raise ValueError('Missing account')
            _save_native_yandex_token(path, token, replace=True)
            _yandex_client = client
        uid = getattr(account, 'uid', None)
        response = {'status': 'ok', 'connected': client is not None}
        if uid is not None:
            response['id'] = str(uid)
        ctx.emit(response)
    except Exception:
        ctx.emit({'status': 'error', 'message': 'Yandex account update failed'})


def _sc_default_browser_path() -> str | None:
    """Путь к браузеру по умолчанию из реестра Windows, если он Chromium-based. Не требует прав администратора (ключи в HKCU/HKCR)."""
    if sys.platform != 'win32':
        return None
    try:
        import winreg
        with winreg.OpenKey(
            winreg.HKEY_CURRENT_USER,
            r'Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice'
        ) as key:
            prog_id = winreg.QueryValueEx(key, 'ProgId')[0]
        with winreg.OpenKey(winreg.HKEY_CLASSES_ROOT, f'{prog_id}\\shell\\open\\command') as key:
            command = winreg.QueryValueEx(key, '')[0]
        # command обычно вида: "C:\Path\To\browser.exe" -- %1
        exe_path = command.split('" ')[0].strip('"').strip()
        if os.path.basename(exe_path).lower() in _CHROMIUM_EXE_NAMES and os.path.exists(exe_path):
            return exe_path
    except Exception:
        pass
    return None

def _common_chromium_paths() -> list[str]:
    candidates = []
    for env_var in ('PROGRAMFILES', 'PROGRAMFILES(X86)', 'LOCALAPPDATA', 'PROGRAMW6432'):
        base = os.environ.get(env_var)
        if not base:
            continue
        candidates += [
            os.path.join(base, 'Microsoft', 'Edge', 'Application', 'msedge.exe'),
            os.path.join(base, 'BraveSoftware', 'Brave-Browser', 'Application', 'brave.exe'),
        ]
    return candidates

def _resolve_sc_browser_path(override: str | None = None, *, strict_override: bool = False) -> str:
    """Определяет путь к Chromium-браузеру для nodriver: юзер-override -> дефолтный браузер системы -> Chrome (nodriver) -> Edge/Brave по типовым путям."""
    if override and strict_override:
        if os.path.isfile(override) and os.access(override, os.X_OK):
            return override
        raise RuntimeError('SoundCloud browser unavailable')
    if override and os.path.exists(override) and os.access(override, os.X_OK):
        return override

    default_path = _sc_default_browser_path()
    if default_path:
        return default_path

    try:
        from nodriver.core.config import find_chrome_executable
        return find_chrome_executable()
    except Exception:
        pass

    for candidate in _common_chromium_paths():
        if os.path.exists(candidate) and os.access(candidate, os.X_OK):
            return candidate

    raise RuntimeError(
        'Не найден Chrome, Edge или Brave. Укажите путь к браузеру в Настройках → SoundCloud.'
    )

def _sc_nodriver_like(profile_dir: str, url: str, oauth_token: str | None = None, liked: bool = True, app_bounds: dict | None = None, browser_path: str | None = None) -> str:
    """Возвращает 'liked' | 'unliked' | 'error'. Всегда закрывает браузер."""
    import asyncio
    import random as _rnd
    import nodriver as uc

    browser_executable_path = _resolve_sc_browser_path(browser_path)

    async def _do():
        browser = await uc.start(
            user_data_dir=profile_dir,
            headless=False,
            browser_executable_path=browser_executable_path,
            browser_args=['--window-size=700,900', '--mute-audio', '--window-position=-1000,-1000'],
        )
        try:
            print(f"[nodriver] opening: {url}", file=sys.stderr)
            tab = await browser.get(url)
            await asyncio.sleep(_rnd.uniform(0.5, 2.0))

            if oauth_token:
                await tab.evaluate(
                    f'document.cookie = "oauth_token={oauth_token}; '
                    f'domain=.soundcloud.com; path=/; max-age=31536000; secure;"'
                )
                await asyncio.sleep(0.5)

            # Wait for document.readyState == complete
            for _ in range(15):
                try:
                    ready = await tab.evaluate("document.readyState === 'complete'")
                    if ready:
                        break
                except Exception:
                    pass
                await asyncio.sleep(1)

            JS_FIND_LIKE_BTN = '''
            const findLikeBtn = () => {
                const trackHeaders = document.querySelectorAll('section[aria-label="Track header"], [aria-label="Track header"], .fullHero, .listenEngagement');
                for (const trackHeader of trackHeaders) {
                    const btns = Array.from(trackHeader.querySelectorAll('button, [role="button"]'));
                    for (const btn of btns) {
                        const r = btn.getBoundingClientRect();
                        if (r.width === 0 || r.height === 0) continue;
                        const pTitle = (btn.parentElement ? btn.parentElement.getAttribute('title') : '') || '';
                        const pLabel = (btn.parentElement ? btn.parentElement.getAttribute('aria-label') : '') || '';
                        const label = (btn.getAttribute('aria-label') || btn.getAttribute('title') || pTitle || pLabel || '').trim().toLowerCase();
                        if (label === 'like' || label === 'unlike' || label.startsWith('like') || label.startsWith('unlike')) {
                            return btn;
                        }
                    }
                }

                const allBtns = Array.from(document.querySelectorAll('button, [role="button"]'));
                for (const btn of allBtns) {
                    if (btn.closest('ul') || btn.closest('li') || btn.closest('[aria-label="Comments"]') || btn.closest('.playControls') || btn.closest('footer') || btn.closest('form')) continue;
                    const r = btn.getBoundingClientRect();
                    if (r.width === 0 || r.height === 0) continue;
                    const pTitle = (btn.parentElement ? btn.parentElement.getAttribute('title') : '') || '';
                    const pLabel = (btn.parentElement ? btn.parentElement.getAttribute('aria-label') : '') || '';
                    const label = (btn.getAttribute('aria-label') || btn.getAttribute('title') || pTitle || pLabel || '').trim().toLowerCase();
                    if (label === 'like' || label === 'unlike' || label.startsWith('like') || label.startsWith('unlike')) {
                        return btn;
                    }
                    const svgPath = btn.querySelector('svg path');
                    if (svgPath) {
                        const d = svgPath.getAttribute('d') || '';
                        if (d.startsWith('M21.25') || d.includes('9.9375')) {
                            return btn;
                        }
                    }
                }

                const fallbackBtns = Array.from(document.querySelectorAll('.listenEngagement button.sc-button-like, button.sc-button-like'));
                for (const btn of fallbackBtns) {
                    const r = btn.getBoundingClientRect();
                    if (r.width > 0 && r.height > 0 && !btn.closest('ul') && !btn.closest('li')) return btn;
                }
                return null;
            };
            '''

            JS_FIND_PLAY_BTN = '''
            const findPlayBtn = () => {
                const trackHeaders = document.querySelectorAll('section[aria-label="Track header"], [aria-label="Track header"], .fullHero, .listenEngagement');
                for (const trackHeader of trackHeaders) {
                    const btns = Array.from(trackHeader.querySelectorAll('button, [role="button"]'));
                    for (const btn of btns) {
                        const r = btn.getBoundingClientRect();
                        if (r.width === 0 || r.height === 0) continue;
                        const pLabel = (btn.parentElement ? btn.parentElement.getAttribute('aria-label') : '') || '';
                        const pTitle = (btn.parentElement ? btn.parentElement.getAttribute('title') : '') || '';
                        const label = (btn.getAttribute('aria-label') || btn.getAttribute('title') || pLabel || pTitle || '').trim().toLowerCase();
                        if (label === 'play' || label === 'play track' || label.startsWith('play')) {
                            return btn;
                        }
                    }
                }
                const allBtns = Array.from(document.querySelectorAll('button, [role="button"]'));
                for (const btn of allBtns) {
                    if (btn.closest('ul') || btn.closest('li') || btn.closest('[aria-label="Comments"]') || btn.closest('.playControls') || btn.closest('footer') || btn.closest('form')) continue;
                    const r = btn.getBoundingClientRect();
                    if (r.width === 0 || r.height === 0) continue;
                    const pLabel = (btn.parentElement ? btn.parentElement.getAttribute('aria-label') : '') || '';
                    const pTitle = (btn.parentElement ? btn.parentElement.getAttribute('title') : '') || '';
                    const label = (btn.getAttribute('aria-label') || btn.getAttribute('title') || pLabel || pTitle || '').trim().toLowerCase();
                    if (label === 'play' || label === 'play track' || label.startsWith('play')) {
                        return btn;
                    }
                }
                const fallbackBtns = Array.from(document.querySelectorAll('.playButton.sc-button-play, .sc-button-play'));
                for (const btn of fallbackBtns) {
                    const r = btn.getBoundingClientRect();
                    if (r.width > 0 && r.height > 0) return btn;
                }
                return null;
            };
            '''

            def _check():
                return tab.evaluate('''(() => {''' + JS_FIND_LIKE_BTN + '''
                    const b = findLikeBtn();
                    if (!b) return 'no_button';
                    const pTitle = (b.parentElement ? b.parentElement.getAttribute('title') : '') || '';
                    const pLabel = (b.parentElement ? b.parentElement.getAttribute('aria-label') : '') || '';
                    const label = (b.getAttribute('aria-label') || b.getAttribute('title') || pTitle || pLabel || '').trim().toLowerCase();
                    
                    if (label === 'unlike' || label.startsWith('unlike') || label.includes('remove from likes') || label.includes('dislike')) {
                        return 'liked';
                    }
                    if (label === 'like' || label.startsWith('like')) {
                        return 'unliked';
                    }

                    const svgPath = b.querySelector('svg path');
                    if (svgPath) {
                        const fill = (svgPath.getAttribute('fill') || '').toLowerCase();
                        if (fill === 'none') return 'unliked';
                        if (fill && fill !== 'none') return 'liked';
                    }

                    const pressed = b.getAttribute('aria-pressed') === 'true' || b.getAttribute('aria-checked') === 'true';
                    if (pressed) return 'liked';

                    const span = b.querySelector('span');
                    const txt = (span ? span.textContent.trim().toLowerCase() : b.textContent.trim().toLowerCase());
                    if (txt === 'liked') return 'liked';
                    if (txt === 'like') return 'unliked';

                    const className = (b.className || '').toString();
                    if (className.includes('sc-button-selected') || className.includes('Mui-selected')) return 'liked';

                    return 'unknown';
                })()''')

            cur = 'no_button'
            for retry in range(15):
                cur = await _check()
                if cur in ('liked', 'unliked'):
                    break
                await asyncio.sleep(0.5)

            want = 'liked' if liked else 'unliked'
            print(f"[nodriver] cur={cur} want={want}", file=sys.stderr)

            if cur == want:
                return want
            if cur not in ('liked', 'unliked'):
                return 'error'

            async def _cdp_click_like():
                coords_raw = await tab.evaluate('''(() => {''' + JS_FIND_LIKE_BTN + '''
                    const b = findLikeBtn();
                    if (!b) return null;
                    b.scrollIntoView({behavior: 'instant', block: 'center'});
                    try { b.click(); } catch(e){}
                    const r = b.getBoundingClientRect();
                    return {x: r.x + r.width/2, y: r.y + r.height/2};
                })()''')
                x = y = None
                if isinstance(coords_raw, dict):
                    x = coords_raw.get('x')
                    y = coords_raw.get('y')
                elif isinstance(coords_raw, list):
                    for v in coords_raw:
                        if isinstance(v, (list, tuple)) and len(v) >= 2:
                            key, val = v[0], v[1]
                            if key == 'x': x = val.get('value') if isinstance(val, dict) else val
                            elif key == 'y': y = val.get('value') if isinstance(val, dict) else val
                if x is None or y is None:
                    return False
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mousePressed', x=x, y=y,
                    button=uc.cdp.input_.MouseButton('left'), click_count=1))
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mouseReleased', x=x, y=y,
                    button=uc.cdp.input_.MouseButton('left'), click_count=1))
                print(f"[nodriver] CDP click like button at ({x:.0f}, {y:.0f})", file=sys.stderr)
                return True

            async def _cdp_click_play():
                coords_raw = await tab.evaluate('''(() => {''' + JS_FIND_PLAY_BTN + '''
                    const b = findPlayBtn();
                    if (!b) return null;
                    b.scrollIntoView({behavior: 'instant', block: 'center'});
                    try { b.click(); } catch(e){}
                    const r = b.getBoundingClientRect();
                    return {x: r.x + r.width/2, y: r.y + r.height/2};
                })()''')
                x = y = None
                if isinstance(coords_raw, dict):
                    x = coords_raw.get('x')
                    y = coords_raw.get('y')
                elif isinstance(coords_raw, list):
                    for v in coords_raw:
                        if isinstance(v, (list, tuple)) and len(v) >= 2:
                            key, val = v[0], v[1]
                            if key == 'x': x = val.get('value') if isinstance(val, dict) else val
                            elif key == 'y': y = val.get('value') if isinstance(val, dict) else val
                if x is None or y is None:
                    return False
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mousePressed', x=x, y=y,
                    button=uc.cdp.input_.MouseButton('left'), click_count=1))
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mouseReleased', x=x, y=y,
                    button=uc.cdp.input_.MouseButton('left'), click_count=1))
                print(f"[nodriver] CDP click play button at ({x:.0f}, {y:.0f})", file=sys.stderr)
                return True

            async def _cdp_click(selector):
                coords_raw = await tab.evaluate('''(() => {
                    const b = document.querySelector('%s');
                    if (!b) return null;
                    b.scrollIntoView({behavior: 'instant', block: 'center'});
                    const r = b.getBoundingClientRect();
                    return {x: r.x + r.width/2, y: r.y + r.height/2};
                })()''' % selector)
                x = y = None
                if isinstance(coords_raw, dict):
                    x = coords_raw.get('x')
                    y = coords_raw.get('y')
                elif isinstance(coords_raw, list):
                    for v in coords_raw:
                        if isinstance(v, (list, tuple)) and len(v) >= 2:
                            key, val = v[0], v[1]
                            if key == 'x': x = val.get('value') if isinstance(val, dict) else val
                            elif key == 'y': y = val.get('value') if isinstance(val, dict) else val
                if x is None or y is None:
                    return False
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mousePressed', x=x, y=y,
                    button=uc.cdp.input_.MouseButton('left'), click_count=1))
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mouseReleased', x=x, y=y,
                    button=uc.cdp.input_.MouseButton('left'), click_count=1))
                print(f"[nodriver] CDP click at ({x:.0f}, {y:.0f}) — {selector}", file=sys.stderr)
                return True

            async def _cdp_move(x, y):
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mouseMoved', x=x, y=y,
                    button=uc.cdp.input_.MouseButton('none')))

            async def _get_element_center(selector):
                coords = await tab.evaluate('''(() => {
                    const b = document.querySelector('%s');
                    if (!b) return null;
                    const r = b.getBoundingClientRect();
                    return {x: r.x + r.width/2, y: r.y + r.height/2};
                })()''' % selector)
                if isinstance(coords, dict):
                    return coords.get('x'), coords.get('y')
                return None, None

            # ─── капча ──────────────────────────────────────────────

            async def _check_captcha():
                return await tab.evaluate('''(() => {
                    const html = document.documentElement.innerHTML;
                    const ddMatch = html.match(/var dd\\s*=\\s*\\{[\\s\\S]*?\\}/);
                    if (ddMatch && (ddMatch[0].includes("'rt': 'c'") || ddMatch[0].includes('"rt": "c"')))
                        return true;
                    if (document.querySelector('iframe[src*="captcha-delivery.com"]'))
                        return true;
                    if (document.querySelector('#captcha, .captcha-container, #dd-captcha'))
                        return true;
                    return false;
                })()''')

            async def _show_browser():
                try:
                    window_id, _ = await tab.send(uc.cdp.browser.get_window_for_target())
                    if app_bounds:
                        bx = app_bounds.get('x', 100)
                        by = app_bounds.get('y', 100)
                        bw = app_bounds.get('width', 700)
                        left = max(0, bx + bw // 2 - 350)
                        top = max(0, by - 50)
                    else:
                        left, top = 100, 100
                    bounds = uc.cdp.browser.Bounds(left=left, top=top, width=700, height=900,
                                                   window_state=uc.cdp.browser.WindowState.NORMAL)
                    await tab.send(uc.cdp.browser.set_window_bounds(window_id, bounds))
                except Exception as e:
                    print(f"[nodriver] failed to show window: {e}", file=sys.stderr)

            async def _hide_browser():
                try:
                    window_id, _ = await tab.send(uc.cdp.browser.get_window_for_target())
                    bounds = uc.cdp.browser.Bounds(left=-1000, top=-1000)
                    await tab.send(uc.cdp.browser.set_window_bounds(window_id, bounds))
                except Exception:
                    pass

            async def _wait_captcha(timeout=120):
                await _show_browser()
                print("[nodriver] CAPTCHA — solve it in the browser window", file=sys.stderr)
                for _ in range(timeout):
                    await asyncio.sleep(1)
                    if not await _check_captcha():
                        print("[nodriver] captcha solved", file=sys.stderr)
                        await asyncio.sleep(2)
                        return True
                print("[nodriver] captcha timeout", file=sys.stderr)
                await _hide_browser()
                return False

            # ─── пул минидействий ──────────────────────────────────

            async def _scroll():
                dy = _rnd.randint(180, 350)
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mouseWheel', x=350, y=400, delta_x=0, delta_y=dy))
                await asyncio.sleep(_rnd.uniform(0.6, 1.2))
                await tab.send(uc.cdp.input_.dispatch_mouse_event(
                    type_='mouseWheel', x=350, y=400, delta_x=0, delta_y=-int(dy * _rnd.uniform(0.6, 0.9))))

            async def _mouse_move():
                rx, ry = _rnd.randint(80, 650), _rnd.randint(80, 650)
                await _cdp_move(rx, ry)

            async def _hover_like():
                coords_raw = await tab.evaluate('''(() => {''' + JS_FIND_LIKE_BTN + '''
                    const b = findLikeBtn();
                    if (!b) return null;
                    const r = b.getBoundingClientRect();
                    return {x: r.x + r.width/2, y: r.y + r.height/2};
                })()''')
                if isinstance(coords_raw, dict):
                    cx, cy = coords_raw.get('x'), coords_raw.get('y')
                    if cx is not None and cy is not None:
                        await _cdp_move(cx + _rnd.randint(-20, 20), cy + _rnd.randint(-20, 20))

            async def _hover_play():
                coords_raw = await tab.evaluate('''(() => {''' + JS_FIND_PLAY_BTN + '''
                    const b = findPlayBtn();
                    if (!b) return null;
                    const r = b.getBoundingClientRect();
                    return {x: r.x + r.width/2, y: r.y + r.height/2};
                })()''')
                if isinstance(coords_raw, dict):
                    cx, cy = coords_raw.get('x'), coords_raw.get('y')
                    if cx is not None and cy is not None:
                        await _cdp_move(cx + _rnd.randint(-15, 15), cy + _rnd.randint(-15, 15))

            async def _seek_forward():
                coords_raw = await tab.evaluate('''(() => {
                    const bar = document.querySelector('.playbackTimeline__progressWrapper, [role="progressbar"], .playbackTimeline');
                    if (bar) {
                        const r = bar.getBoundingClientRect();
                        if (r.width > 0) {
                            const ratio = Math.random() * 0.4 + 0.3;
                            const cx = r.x + r.width * ratio;
                            const cy = r.y + r.height / 2;
                            try {
                                const evt = new MouseEvent('click', {
                                    bubbles: true, cancelable: true,
                                    clientX: cx, clientY: cy
                                });
                                bar.dispatchEvent(evt);
                            } catch(e){}
                            return {x: cx, y: cy};
                        }
                    }
                    const audio = document.querySelector('audio');
                    if (audio && audio.duration && !isNaN(audio.duration)) {
                        const jump = Math.floor(Math.random() * 25) + 15;
                        audio.currentTime = Math.min(audio.duration - 5, audio.currentTime + jump);
                    }
                    return null;
                })()''')
                if isinstance(coords_raw, dict):
                    cx, cy = coords_raw.get('x'), coords_raw.get('y')
                    if cx is not None and cy is not None:
                        await _cdp_move(cx, cy)
                        await tab.send(uc.cdp.input_.dispatch_mouse_event(
                            type_='mousePressed', x=cx, y=cy,
                            button=uc.cdp.input_.MouseButton('left'), click_count=1))
                        await tab.send(uc.cdp.input_.dispatch_mouse_event(
                            type_='mouseReleased', x=cx, y=cy,
                            button=uc.cdp.input_.MouseButton('left'), click_count=1))
                        print(f"[nodriver] CDP click progress bar at ({cx:.0f}, {cy:.0f})", file=sys.stderr)

            async def _pause_wait():
                await asyncio.sleep(_rnd.uniform(0.5, 2.0))

            async def _overshoot():
                tx, ty = _rnd.randint(200, 500), _rnd.randint(200, 500)
                await _cdp_move(tx + _rnd.randint(30, 80), ty + _rnd.randint(-40, 40))
                await asyncio.sleep(_rnd.uniform(0.1, 0.3))
                await _cdp_move(tx, ty)

            # ─── логика: play + actions или только actions ──────────

            pre_play_pool = [_scroll, _mouse_move,
                             _hover_like, _pause_wait, _overshoot]
            post_play_pool = [_scroll, _mouse_move,
                              _hover_like, _seek_forward, _pause_wait, _overshoot]

            if _rnd.random() < 0.9:
                play_ok = await _cdp_click_play()
                if play_ok:
                    await asyncio.sleep(_rnd.uniform(2.0, 4.0))
                chosen = _rnd.sample(post_play_pool, 3)
            else:
                chosen = _rnd.sample(pre_play_pool, 3)

            for action in chosen:
                print(f"[nodriver] action: {action.__name__}", file=sys.stderr)
                await action()
                await asyncio.sleep(_rnd.uniform(0.5, 1.5))

            # лайк/анлайк — с проверкой координат
            like_ok = await _cdp_click_like()
            if not like_ok:
                print("[nodriver] like button not found, retrying after scroll", file=sys.stderr)
                await tab.evaluate('window.scrollTo(0, document.body.scrollHeight / 3)')
                await asyncio.sleep(1)
                like_ok = await _cdp_click_like()

            await asyncio.sleep(_rnd.uniform(1.5, 2.5))

            # Проверяем переключился ли статус, если нет — резервный прямой b.click()
            after_check = await _check()
            print(f"[nodriver] check status: {after_check}", file=sys.stderr)
            if after_check != want:
                print("[nodriver] status not changed, trigger fallback direct b.click()", file=sys.stderr)
                await tab.evaluate('''(() => {''' + JS_FIND_LIKE_BTN + '''
                    const b = findLikeBtn();
                    if (b) { try { b.click(); } catch(e){} }
                })()''')
                await asyncio.sleep(2.0)

            # проверяем капчу после лайка
            if await _check_captcha():
                if await _wait_captcha():
                    # повторяем лайк — капча могла сбросить действие
                    await _cdp_click_like()
                    await asyncio.sleep(_rnd.uniform(2.0, 3.0))
                else:
                    return 'error'

            after = await _check()
            print(f"[nodriver] final status: {after}", file=sys.stderr)
            await _hide_browser()
            return after if after in ('liked', 'unliked') else 'error'
        finally:
            try:
                browser.stop()
                pass
            except Exception:
                pass
    return asyncio.run(_do())


def _sc_login_cookies(cookies):
    found = {}
    for cookie in cookies or ():
        domain = (getattr(cookie, 'domain', '') or '').lower()
        if domain.removeprefix('.') not in ('soundcloud.com', 'www.soundcloud.com', 'm.soundcloud.com'):
            continue
        name = getattr(cookie, 'name', '')
        value = getattr(cookie, 'value', '')
        if name in ('oauth_token', 'oauth_refresh_token') and value:
            if domain == 'soundcloud.com' or name not in found:
                found[name] = value
    return found.get('oauth_token'), found.get('oauth_refresh_token')


def _sc_login_args(bounds):
    args = ['--mute-audio']
    if (isinstance(bounds, list) and len(bounds) == 4
            and all(type(value) is int and abs(value) <= 1_000_000 for value in bounds)
            and 0 < bounds[2] <= 32768 and 0 < bounds[3] <= 32768):
        x, y, width, height = bounds
        args.extend([f'--window-position={x},{y}', f'--window-size={width},{height}'])
    return args


def _sc_nodriver_login(profile_dir: str, browser_path: str | None = None, window_bounds=None) -> tuple[str | None, str | None]:
    import asyncio
    import nodriver as uc

    browser_executable_path = _resolve_sc_browser_path(browser_path, strict_override=True)

    async def _do():
        browser = await uc.start(
            user_data_dir=profile_dir,
            headless=False,
            browser_executable_path=browser_executable_path,
            browser_args=_sc_login_args(window_bounds),
        )
        try:
            await browser.get('https://soundcloud.com/signin')
            # Браузер может применить обновляемую сессию чуть позже первого ответа.
            first_access_at = None
            while True:
                if browser.stopped:
                    break
                try:
                    token, refresh_token = _sc_login_cookies(await browser.cookies.get_all())
                    if token:
                        first_access_at = first_access_at or time.monotonic()
                        if refresh_token or time.monotonic() - first_access_at >= 3:
                            return token, refresh_token
                    else:
                        first_access_at = None
                except Exception:
                    if browser.stopped:
                        break
                await asyncio.sleep(1)
            return None, None
        except Exception:
            if browser.stopped:
                return None, None
            raise
        finally:
            try: browser.stop()
            except: pass
    async def _with_deadline():
        return await asyncio.wait_for(_do(), timeout=600)

    return asyncio.run(_with_deadline())


def _yt_dlp_js_runtime_opts() -> dict:
    """yt-dlp никогда не определяет JS-рантайм сам -- его нужно явно включить через
    'js_runtimes', иначе решение nsig/JS-challenge для YouTube не запускается вообще,
    даже если Node реально установлен. Предпочитаем забандленный Node (не зависит от
    того, стоит ли у юзера Node.js), иначе -- 'node' из системного PATH."""
    try:
        import nodejs_wheel.executable as _njs
        node_path = os.path.join(_njs.ROOT_DIR, 'node.exe' if os.name == 'nt' else 'node')
        if os.path.exists(node_path):
            return {'js_runtimes': {'node': {'path': node_path}}}
    except Exception:
        pass
    return {'js_runtimes': {'node': {}}}


_yt_cookiefile_path = None
_yt_cookiefile_cookie = None


def _youtube_cookiefile(cookie_header: str):
    """Конвертирует Cookie-заголовок из browser.json в Netscape cookie-файл для yt-dlp.
    yt-dlp считает передачу cookies HTTP-заголовком небезопасной (могут утечь на сторонние
    домены при редиректах) и требует --cookies file вместо этого."""
    global _yt_cookiefile_path, _yt_cookiefile_cookie
    if not cookie_header:
        return None
    if _yt_cookiefile_path and _yt_cookiefile_cookie == cookie_header and os.path.exists(_yt_cookiefile_path):
        return _yt_cookiefile_path
    expiry = int(time.time()) + 365 * 24 * 3600
    lines = ["# Netscape HTTP Cookie File"]
    for part in cookie_header.split(';'):
        name, sep, value = part.strip().partition('=')
        name = name.strip()
        if not sep or not name:
            continue
        lines.append(f".youtube.com\tTRUE\t/\tTRUE\t{expiry}\t{name}\t{value.strip()}")
    path = os.path.join(USER_DATA_DIR, 'yt_cookies.txt')
    try:
        with open(path, 'w', encoding='utf-8') as f:
            f.write('\n'.join(lines) + '\n')
    except Exception as e:
        print(f"[warn] failed to write yt cookiefile: {e}", file=sys.stderr)
        return None
    _yt_cookiefile_path = path
    _yt_cookiefile_cookie = cookie_header
    return path


_ptf_state = None  # (visitor_data, js, js_url, signature_timestamp, warmed_at)
_ptf_pot_cache = {}  # video_id -> (po_token, minted_at)
_ptf_pot_lock = threading.Lock()
_ptf_state_lock = threading.Lock()
_ptf_dependencies = None
_ptf_dependencies_lock = threading.Lock()


class _NoopRunner:
    def close(self):
        pass


class _LazyCipher:
    """Обход холодного старта _PtfCipher (2 node-процесса + парсинг base.js):
    основной решатель yt-dlp-ejs работает без него, _PtfCipher создаем только
    при фактическом отказе ejs на текущем js_url."""

    def __init__(self, js, js_url):
        self._js = js
        self._js_url = js_url
        self.runner_sig = _NoopRunner()
        self.runner_nsig = _NoopRunner()

    def _solve(self, kind, challenge):
        global _ejs_failed_js_url
        if _ejs_failed_js_url != self._js_url:
            try:
                return _ejs_solve(self._js, self._js_url, kind, challenge)
            except Exception as e:
                _ejs_failed_js_url = self._js_url
                print(f"[warn] ejs {kind}: {e}, fallback to pytubefix for this player", file=sys.stderr)
        with _ptf_helper.use() as retire:
            if _ptf_helper.entry is not None and _ptf_helper.entry[1] != self._js_url:
                retire()
            if _ptf_helper.entry is None:
                ptf = _pytubefix_dependencies()._PtfCipher(js=self._js, js_url=self._js_url)
                _ptf_helper.entry = (ptf, self._js_url)
            ptf, _ = _ptf_helper.entry
            return ptf.get_nsig(challenge) if kind == 'n' else ptf.get_sig(ciphered_signature=challenge)

    def get_nsig(self, challenge=None, ciphered_signature=None):
        return self._solve('n', challenge or ciphered_signature)

    def get_sig(self, challenge=None, ciphered_signature=None):
        return self._solve('sig', challenge or ciphered_signature)

_youtube_watch = WatchSession()


def _load_watch_page(video_id):
    try_load_auth()
    profile = _auth_data if _auth_type == 'browser' else None
    headers = scoped_profile(profile, _auth_profile[0] if _auth_profile else None)
    page = _youtube_watch.load(video_id, headers)
    if profile is not (_auth_data if _auth_type == 'browser' else None):
        raise WatchUnavailable('YouTube session changed')
    return page


def _pytubefix_dependencies():
    global _ptf_dependencies
    if _ptf_dependencies is not None:
        return _ptf_dependencies
    with _ptf_dependencies_lock:
        if _ptf_dependencies is not None:
            return _ptf_dependencies

        from pytubefix import YouTube, extract as ptf_extract
        from pytubefix.botGuard import bot_guard as _ptf_bot_guard
        from pytubefix.cipher import Cipher as _PtfCipher
        from pytubefix.innertube import InnerTube as _PtfInnerTube

        from types import SimpleNamespace
        logging.getLogger('pytubefix').setLevel(logging.ERROR)
        ptf_extract.Cipher = _LazyCipher

        # На плеере b485e332 YouTube перенес условие if(...) на новую строку (if((a+7&55)>=\na...)),
        # из-за чего pytubefix падает с SyntaxError в eval(expr) внутри _extract_xor_branch_nsig_params.
        if hasattr(_PtfCipher, '_extract_xor_branch_nsig_params'):
            _ptf_extract_xor_branch = _PtfCipher._extract_xor_branch_nsig_params

            def _extract_xor_branch_no_newlines(js, n_func, varname, global_obj, body, xor_var, arg_var, w8_xor_b=None):
                clean_body = body.replace('\r', ' ').replace('\n', ' ') if isinstance(body, str) else body
                return _ptf_extract_xor_branch(
                    js, n_func, varname, global_obj, clean_body, xor_var, arg_var, w8_xor_b=w8_xor_b
                )

            _PtfCipher._extract_xor_branch_nsig_params = staticmethod(_extract_xor_branch_no_newlines)

        class SessionYouTube(YouTube):
            @property
            def watch_html(self):
                if not self._watch_html:
                    self._watch_html = _load_watch_page(self.video_id)
                return self._watch_html

        _ptf_dependencies = SimpleNamespace(
            YouTube=SessionYouTube,
            ptf_extract=ptf_extract,
            _ptf_bot_guard=_ptf_bot_guard,
            _PtfCipher=_PtfCipher,
            _PtfInnerTube=_PtfInnerTube,
        )
        return _ptf_dependencies


def _yt_dlp():
    return importlib.import_module('yt_dlp')


def _stream_proxy():
    import stream_proxy
    return stream_proxy


def __getattr__(name):
    if name == 'stream_proxy':
        return _stream_proxy()
    if name == 'yt_dlp':
        return _yt_dlp()
    if name in ('YouTube', 'ptf_extract', '_PtfInnerTube'):
        return getattr(_pytubefix_dependencies(), name)
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


def _pytubefix_state(video_id):
    """Сессионное состояние: visitor_data, base.js, signatureTimestamp. От трека не зависит,
    стоит ~1.5с и платится один раз на процесс. Предпочитаем вариант player_embed.vflset:
    watch-страница A/B-тестом отдает player_ias_tcl/player_es6, где падают и ejs, и pytubefix."""
    global _ptf_state
    with _ptf_state_lock:
        if _ptf_state and time.time() - _ptf_state[4] < 3 * 3600:
            return _ptf_state[:4]
        yt = _pytubefix_dependencies().YouTube(f'https://www.youtube.com/watch?v={video_id}', client='WEB_MUSIC')
        js_url = yt.js_url
        embed_url = re.sub(r'/player_[^/]+\.vflset/', '/player_embed.vflset/', js_url) if js_url else js_url
        if embed_url and embed_url != js_url:
            try:
                r = requests.get(embed_url, timeout=10)
                if r.ok and len(r.text) > 100_000:
                    yt._js_url = embed_url
                    yt._js = r.text
            except Exception:
                pass
        _ptf_state = (yt.visitor_data, yt.js, yt.js_url, yt.signature_timestamp, time.time())
        return _ptf_state[:4]


_NODE_IDLE_SECONDS = 90.0
_NODE_STOP_TIMEOUT = 5


def _stop_owned_node(process):
    from subprocess import TimeoutExpired

    try:
        if process.poll() is None:
            process.kill()
        process.wait(timeout=_NODE_STOP_TIMEOUT)
    except (OSError, TimeoutExpired):
        logging.warning("Could not reap a Node helper")
    finally:
        try:
            if process.stdin is not None:
                process.stdin.close()
        except (OSError, ValueError):
            pass


class _NodeHelperClosed(RuntimeError):
    pass


class _IdleNodeHelper:
    """Owns one process and expires it only after it has left the request lock."""

    def __init__(self, *, idle_seconds=_NODE_IDLE_SECONDS, clock=time.monotonic,
                 timer_factory=threading.Timer, stop=_stop_owned_node):
        self.entry = None
        self._idle_seconds = idle_seconds
        self._clock = clock
        self._timer_factory = timer_factory
        self._stop = stop
        self._lock = threading.Lock()
        self._reap_done = threading.Condition(self._lock)
        self._retiring = 0
        self._timer = None
        self._last_use = 0.0
        self._closed = False

    def _detach(self):
        if self._timer is not None:
            _, timer = self._timer
            self._timer = None
            timer.cancel()
        entry, self.entry = self.entry, None
        if entry is None:
            return None
        self._retiring += 1
        return entry[0]

    def _dispose(self, process):
        try:
            self._stop(process)
        finally:
            with self._reap_done:
                self._retiring -= 1
                self._reap_done.notify_all()

    def _arm(self, delay):
        ticket = object()
        timer = self._timer_factory(delay, self._expire, args=(ticket,))
        timer.daemon = True
        # _expire достанет ticket только под тем же lock, после назначения.
        timer.start()
        self._timer = (ticket, timer)

    def _expire(self, ticket):
        with self._lock:
            if not self._timer or self._timer[0] is not ticket:
                return
            self._timer = None
            remaining = self._idle_seconds - (self._clock() - self._last_use)
            if remaining > 0:
                try:
                    self._arm(remaining)
                    return
                except RuntimeError:
                    # При исчерпании потоков следующий вызов сам поднимет процесс.
                    logging.warning("Could not reschedule a Node helper idle timer")
            process = self._detach()
        if process is not None:
            self._dispose(process)

    @contextmanager
    def use(self):
        retired = []

        def retire():
            process = self._detach()
            if process is not None:
                retired.append(process)

        try:
            with self._lock:
                if self._closed:
                    raise _NodeHelperClosed("Node helper is shutting down")
                try:
                    yield retire
                    if self.entry is not None and self._idle_seconds is not None:
                        self._last_use = self._clock()
                        if self._timer is None:
                            self._arm(self._idle_seconds)
                except BaseException:
                    retire()
                    raise
        finally:
            # Новый запрос может запустить новый процесс, пока старый завершает работу.
            for process in retired:
                self._dispose(process)

    def shutdown(self):
        with self._lock:
            self._closed = True
            process = self._detach()
        if process is not None:
            self._dispose(process)
        with self._reap_done:
            self._reap_done.wait_for(lambda: self._retiring == 0, timeout=_NODE_STOP_TIMEOUT)


def _stream_helper():
    # Нативный плеер не держит оба процесса Node до конца трека. Серия переключений использует их повторно.
    idle = 12.0 if os.environ.get('GOYMUSIC_LAZY_STREAM_HELPERS') == '1' else _NODE_IDLE_SECONDS
    return _IdleNodeHelper(idle_seconds=idle)


def _close_ptf_runners(cipher):
    for runner in (cipher.runner_sig, cipher.runner_nsig):
        try:
            runner.close()
        except Exception:
            logging.warning("Could not close a pytubefix Node runner")


_ptf_helper = _IdleNodeHelper(
    idle_seconds=12.0 if os.environ.get('GOYMUSIC_LAZY_STREAM_HELPERS') == '1' else None,
    stop=_close_ptf_runners,
)


_bg_helper = _stream_helper()
_BG_SERVER_JS = os.path.join(USER_DATA_DIR, 'botguard_server.js')
# Хвост botGuard.js из pytubefix: минт одного токена по argv и выход
_BG_TAIL = 'A=t,C=await x.mintAsWebsafeString(A);var D,O;console.info(C)}'
_BG_LOOP = ('A=t;var D,O;console.info("POT:");for await(const l of require("readline")'
            '.createInterface({input:process.stdin})){try{console.info("POT:"+await '
            'x.mintAsWebsafeString(l.trim()))}catch(e){console.info("POT:")}}}')


def _bg_read(lines, prefix='POT:'):
    while True:
        line = lines.get(timeout=20)
        if line is None:
            raise RuntimeError('node exited')
        if line.startswith(prefix):
            return line[len(prefix):].strip()


def _bg_pump(proc, lines):
    try:
        with proc.stdout as output:
            for line in output:
                lines.put(line)
    finally:
        lines.put(None)


_ejs_helper = _stream_helper()
_ejs_failed_js_url = None  # js_url, на котором yt-dlp-ejs уже упал
_EJS_SERVER_JS = os.path.join(USER_DATA_DIR, 'ejs_server.js')
# Решатель yt-dlp-ejs в цикле по stdin: плеер разбирается один раз, дальше n за ~0.03с
_EJS_LOOP = '''
Object.assign(globalThis, lib);
%s
(async () => {
  let pre = null;
  for await (const l of require("readline").createInterface({input: process.stdin})) {
    let out;
    try {
      const q = JSON.parse(l);
      const reqs = [{type: q.type, challenges: [q.c]}];
      out = q.player ? jsc({type: "player", player: q.player, requests: reqs, output_preprocessed: true})
                     : jsc({type: "preprocessed", preprocessed_player: pre, requests: reqs});
      if (out.preprocessed_player) { pre = out.preprocessed_player; delete out.preprocessed_player; }
    } catch (e) { out = {type: "error", error: String(e)}; }
    console.log("JSC:" + JSON.stringify(out));
  }
})();
'''


def _ejs_solve(js, js_url, kind, challenge):
    """Параметр n (kind='n') или подпись (kind='sig') ссылки googlevideo решателем yt-dlp-ejs.
    Подпись у pytubefix сломалась на плеере 67288f35 (2026-10-20): треки с signatureCipher
    получали 403, а с готовой ссылкой играли. n у pytubefix до этого сломался на плеере c271e571.
    В обоих случаях googlevideo отвечает 403 с нулевого байта: Format error в <audio> и уход
    в SoundCloud. Решатель yt-dlp чинят быстрее, поэтому он основной.
    Холодный node на каждый вызов, как делает сам yt-dlp, стоит ~0.75с на трек, поэтому
    держим один процесс: первый вызов на новом base.js ~0.9с, дальше ~0.03с."""
    import subprocess, queue
    from yt_dlp_ejs.yt import solver
    with _ejs_helper.use() as retire:
        if _ejs_helper.entry is None or _ejs_helper.entry[0].poll() is not None:
            retire()
            with open(_EJS_SERVER_JS, 'w', encoding='utf-8') as f:
                f.write(solver.lib() + '\n' + _EJS_LOOP % solver.core())
            proc = subprocess.Popen([_pytubefix_dependencies()._ptf_bot_guard.NODE_PATH, _EJS_SERVER_JS], stdin=subprocess.PIPE,
                                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                    text=True, encoding='utf-8', errors='ignore')
            lines = queue.Queue()
            _ejs_helper.entry = [proc, lines, None]
            threading.Thread(target=_bg_pump, args=(proc, lines), daemon=True).start()
        proc, lines, loaded = _ejs_helper.entry
        msg = {'type': kind, 'c': challenge}
        if loaded != js_url:
            msg['player'] = js
        proc.stdin.write(json.dumps(msg) + '\n')
        proc.stdin.flush()
        out = json.loads(_bg_read(lines, 'JSC:'))
        if out.get('type') == 'error':
            raise RuntimeError(out.get('error'))
        _ejs_helper.entry[2] = js_url
        res = out['responses'][0]
        if res.get('type') == 'error':
            raise RuntimeError(res.get('error'))
        return res['data'][challenge]


class _BotGuardError(RuntimeError):
    """Сбой минтинга PO-токена (сеть/Node/botGuard): base.js при этом валиден."""


def _bg_mint(video_id):
    """botGuard.js pytubefix на каждый токен заново стартует node, качает youtube.com и гоняет
    VM: 3.7с на трек (замер 2026-09-27). Но дорогой здесь только integrity token, а минт под
    video_id из него мгновенный. Поэтому держим один процесс с патченным хвостом: он читает
    video_id из stdin и отвечает токеном за ~1мс. Хвост не нашелся (обновили pytubefix) или
    процесс умер: старый путь."""
    import subprocess, queue
    _ensure_node_header_limit()
    try:
        with _bg_helper.use() as retire:
            # ponytail: перезапуск раз в час вместо слежения за estimatedTtlSecs integrity token
            if not (_bg_helper.entry and _bg_helper.entry[0].poll() is None
                    and time.monotonic() - _bg_helper.entry[2] < 3600):
                retire()
                src = open(_pytubefix_dependencies()._ptf_bot_guard.VM_PATH, encoding='utf-8').read()
                if _BG_TAIL not in src:
                    raise RuntimeError('botGuard.js tail changed')
                with open(_BG_SERVER_JS, 'w', encoding='utf-8') as f:
                    f.write(src.replace(_BG_TAIL, _BG_LOOP))
                proc = subprocess.Popen(
                    [_pytubefix_dependencies()._ptf_bot_guard.NODE_PATH, _NODE_HEADER_FLAG, _BG_SERVER_JS],
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL,
                    text=True, encoding='utf-8', errors='ignore',
                )
                lines = queue.Queue()
                _bg_helper.entry = (proc, lines, time.monotonic())
                threading.Thread(target=_bg_pump, args=(proc, lines), daemon=True).start()
                _bg_read(lines)
            proc, lines, _ = _bg_helper.entry
            proc.stdin.write(video_id + '\n')
            proc.stdin.flush()
            pot = _bg_read(lines)
            if pot:
                return pot
            raise RuntimeError('empty token')
    except _NodeHelperClosed:
        raise
    except Exception as e:
        print(f"[warn] botGuard server: {e}, fallback to one-shot mint", file=sys.stderr)
    try:
        return _pytubefix_dependencies()._ptf_bot_guard.generate_po_token(video_id=video_id)
    except Exception as e:
        raise _BotGuardError(str(e)) from e


def _pytubefix_pot(video_id):
    """PO-токен минтится НА КАЖДЫЙ video_id -- переиспользовать его между треками нельзя.

    Проверено в самом приложении (не в тестах -- они этого не ловят):
      * identifier=video_id  -> играет ровно тот ролик, для которого намолот, остальные
        падают в MEDIA_ELEMENT_ERROR Format error;
      * identifier=visitor_data -> не играет ни один.
    То есть googlevideo сверяет pot с video_id. Цена -- ~1мс на трек через прогретый
    node, см. _bg_mint. Кэш по video_id нужен для повторного резолва того же трека
    (prefetch, перезаход, сброс кэша ссылок в renderer)."""
    visitor_data = _pytubefix_state(video_id)[0]
    with _ptf_pot_lock:
        hit = _ptf_pot_cache.get(video_id)
        if hit and time.time() - hit[1] < 3 * 3600:
            return visitor_data, hit[0]
    po_token = _bg_mint(video_id)
    with _ptf_pot_lock:
        if len(_ptf_pot_cache) > 256:
            # ponytail: примитивная эвикция вместо LRU -- список на 256 треков живёт минуты,
            # завести OrderedDict, если попаданий станет заметно меньше
            _ptf_pot_cache.clear()
        _ptf_pot_cache[video_id] = (po_token, time.time())
    return visitor_data, po_token


def _invalidate_pytubefix_state():
    """base.js ротируется примерно раз в сутки, PO-токен живёт часами -- после этого
    прогретое состояние врёт. Сбрасываем, следующий трек прогреется заново."""
    global _ptf_state
    with _ptf_state_lock:
        _ptf_state = None
    with _ptf_pot_lock:
        _ptf_pot_cache.clear()


_atv_twin_cache = {}   # video_id клипа -> video_id альбомной версии (или None, если нет)
_atv_twin_lock = threading.Lock()


def _norm_title(s):
    """Для сверки названий: регистр, пунктуация и служебные хвосты вида
    (Официальный клип) / (Премьера 2021) / [Official Video] только мешают."""
    s = re.sub(r'[\(\[].*?[\)\]]', ' ', str(s or '').lower())
    return re.sub(r'[^a-zа-яё0-9]+', '', s)


def _cand_seconds(cand):
    """У песен из поиска длительность приходит либо числом, либо строкой 'м:сс'."""
    sec = cand.get('duration_seconds')
    if isinstance(sec, int) and sec > 0:
        return sec
    parts = str(cand.get('duration') or '').split(':')
    try:
        if len(parts) == 2:
            return int(parts[0]) * 60 + int(parts[1])
        if len(parts) == 3:
            return int(parts[0]) * 3600 + int(parts[1]) * 60 + int(parts[2])
    except ValueError:
        pass
    return None


_RU_TRANSLIT = {
    'а': 'a', 'б': 'b', 'в': 'v', 'г': 'g', 'д': 'd', 'е': 'e', '\u0451': 'e',
    'ж': 'zh', 'з': 'z', 'и': 'i', 'й': 'y', 'к': 'k', 'л': 'l', 'м': 'm',
    'н': 'n', 'о': 'o', 'п': 'p', 'р': 'r', 'с': 's', 'т': 't', 'у': 'u',
    'ф': 'f', 'х': 'h', 'ц': 'ts', 'ч': 'ch', 'ш': 'sh', 'щ': 'shch',
    'ъ': '', 'ы': 'y', 'ь': '', 'э': 'e', 'ю': 'yu', 'я': 'ya',
}
_ARTIST_STOPWORDS = frozenset({
    'topic', 'official', 'vevo', 'music', 'records', 'feat', 'ft', 'and', 'the', 'и', 'x',
})


def _translit_ru(s):
    out = []
    for ch in str(s or '').lower():
        out.append(_RU_TRANSLIT.get(ch, ch))
    return ''.join(out)


def _artist_tokens(s):
    """Токены имени артиста в латинице для сверки с учетом кириллицы/транслита
    (например, 'Сергей Ейбог' <-> 'Sergey Eybog', 'Aarne - Topic' <-> 'Aarne')."""
    cleaned = re.sub(r'[\(\[].*?[\)\]]', ' ', str(s or '').lower())
    raw_tokens = re.findall(r'[a-zа-я\u04510-9]+', cleaned)
    tokens = set()
    for tok in raw_tokens:
        if tok in _ARTIST_STOPWORDS:
            continue
        lat = _translit_ru(tok)
        if lat and lat not in _ARTIST_STOPWORDS:
            tokens.add(lat)
    return tokens


def _artists_match(author, cand_names):
    """Проверяет, есть ли пересечение артистов между автором клипа и кандидатом ATV."""
    author_tokens = _artist_tokens(author)
    if not author_tokens:
        return True
    cand_tokens = set()
    for name in cand_names:
        cand_tokens.update(_artist_tokens(name))
    if not cand_tokens:
        return False
    if author_tokens & cand_tokens:
        return True
    # Фолбэк на склеенную транслитерацию (например 'Aarne' внутри 'AarneOfficial')
    author_flat = ''.join(sorted(author_tokens))
    cand_flat = ''.join(sorted(cand_tokens))
    if len(author_flat) >= 4 and len(cand_flat) >= 4:
        return author_flat in cand_flat or cand_flat in author_flat
    return False


def _find_atv_twin(video_id, details, expected_sec):
    """Ищем ту запись, чья длительность совпадает с ОЖИДАЕМОЙ -- той, что показана в
    альбоме/списке, откуда трек запустили.

    Длительность здесь главный признак, и это выучено дорого. Первая версия сверяла
    только название и исполнителя и брала первого подошедшего -- на 'Everlasting Summer'
    (Sergey Eybog) она подменила альбомные 2:37 на другую запись того же автора на 6:25.
    Ровно то, что фикс должен был предотвращать.

    Исполнитель сверяется через токены с транслитерацией кириллицы: 'Сергей Ейбог'
    совпадает с 'Sergey Eybog', но клип одного артиста не может подмениться ATV другого
    артиста с тем же названием (например, Aarne vs Orion Frost). Точное совпадение имени
    при этом имеет приоритет выше транслитерации.

    Стоит один поиск и только для клипов с расхождением длительности. Результат
    кэшируется, в том числе отрицательный -- у части клипов альбомной версии нет."""
    key = (video_id, expected_sec)
    with _atv_twin_lock:
        if key in _atv_twin_cache:
            return _atv_twin_cache[key]

    title = details.get('title') or ''
    author = details.get('author') or ''
    twin = None
    try:
        api = get_api()
        # filter='songs' отдает только ATV -- ровно то, что нужно. До фикса локали
        # в форке он возвращал ноль на любой запрос (см. mixins/search.py).
        matches = []
        for cand in api.search(f"{author} {title}".strip(), filter='songs', limit=20):
            cid = cand.get('videoId')
            if not cid or cid == video_id:
                continue
            if _norm_title(cand.get('title')) != _norm_title(title):
                continue
            sec = _cand_seconds(cand)
            if sec is None or abs(sec - expected_sec) > 2:
                continue
            names = [a.get('name', '') for a in (cand.get('artists') or [])]
            if not _artists_match(author, names):
                continue
            same_artist = any(_norm_title(n) == _norm_title(author) for n in names)
            matches.append((0 if same_artist else 1, abs(sec - expected_sec), cid))
        if matches:
            twin = min(matches)[2]
    except Exception as e:
        print(f"[atv] twin lookup failed for {video_id}: {e}", file=sys.stderr)

    with _atv_twin_lock:
        if len(_atv_twin_cache) > 512:
            _atv_twin_cache.clear()  # ponytail: сброс целиком вместо LRU, записей мало
        _atv_twin_cache[key] = twin
    if twin:
        print(f"[atv] {video_id} (клип) -> {twin} (совпал по длительности {expected_sec}с)",
              file=sys.stderr)
    else:
        print(f"[atv] {video_id}: записи на {expected_sec}с не нашлось, играем как есть",
              file=sys.stderr)
    return twin


# Бот-чек (LOGIN_REQUIRED "Sign in to confirm you're not a bot") -- это репутация IP (VPN)
# или протухшие куки, а не устаревший base.js. Сбрасывать из-за него прогретое состояние
# бессмысленно, а повторять тот же запрос на каждом треке стоило 4-7с до старта гонки
# (лог 2026-09-25). Путь, словивший бот-чек, пропускаем на время.
_BOT_CHECK_COOLDOWN = 15 * 60
_bot_check_until = {'auth': 0.0, 'anon': 0.0}


def _fast_paths_on_cooldown():
    now = time.time()
    return all(now < t for t in _bot_check_until.values())


def _player_or_bot_check(path, video_id, request):
    """player-ответ со streamingData или None. Бот-чек ставит путь path на паузу."""
    resp = request()
    if 'streamingData' in resp:
        return resp
    if (resp.get('playabilityStatus') or {}).get('status') == 'LOGIN_REQUIRED':
        _bot_check_until[path] = time.time() + _BOT_CHECK_COOLDOWN
        print(f"[warn] fast-path ({path}): бот-чек на {video_id} (VPN или протухшие куки?), "
              f"путь пропускается {_BOT_CHECK_COOLDOWN // 60} мин", file=sys.stderr)
    return None


def _fast_player_response(video_id, visitor_data, sig_ts):
    """(player-ответ со streamingData, PO-токен к нему или None), либо (None, None).

    Первым идет авторизованный WEB_REMIX самого ytmusicapi: ~0.2с, opus 251/774. С 2026-09-27
    googlevideo без PO-токена отдает по его ссылке только первые ~800 КБ, дальше 403 (и кусками
    не обойти: лимит по смещению), поэтому токен botGuard под video_id нужен и ему. Минтим его
    параллельно с player-запросом. Анонимный WEB_MUSIC запасной: кук нет или они протухли."""
    now = time.time()
    po_token = None
    if try_load_auth() and now >= _bot_check_until['auth']:
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            pot = pool.submit(_pytubefix_pot, video_id)
            try:
                resp = _player_or_bot_check('auth', video_id, lambda: get_api()._send_request(
                    'player', {**sig_ts, 'video_id': video_id}))
                if resp:
                    return resp, pot.result()[1]
            except _BotGuardError as e:
                print(f"[debug] fast-path (auth) pot failed for {video_id}: {e}", file=sys.stderr)
                return None, None
            except Exception as e:
                print(f"[debug] fast-path (auth) failed for {video_id}: {e}", file=sys.stderr)
            if now < _bot_check_until['anon']:
                return None, None
            try:
                po_token = pot.result()[1]
            except _BotGuardError as e:
                print(f"[debug] fast-path pot failed for {video_id}: {e}", file=sys.stderr)
                return None, None

    if now < _bot_check_until['anon']:
        return None, None
    if not po_token:
        _, po_token = _pytubefix_pot(video_id)
    it = _pytubefix_dependencies()._PtfInnerTube('WEB_MUSIC')
    # innertube_context у pytubefix -- ОБЩИЙ изменяемый словарь из _default_clients,
    # а не копия. Гонка потом мутирует его из нескольких потоков, поэтому работаем со своей.
    it.innertube_context = copy.deepcopy(it.innertube_context)
    # без signatureTimestamp часть треков приходит с playabilityStatus=UNPLAYABLE
    it.innertube_context.update(sig_ts)
    it.insert_po_token(visitor_data=visitor_data, po_token=po_token)
    resp = _player_or_bot_check('anon', video_id, lambda: it.player(video_id))
    return (resp, po_token) if resp else (None, None)


def _extract_player_meta(song):
    """Извлекает loudness, watchtimeUrl, playbackUrl и кэширует datasyncId из player-ответа."""
    if not isinstance(song, dict):
        return None, None, None
    wt = nav(song, ['playbackTracking', 'videostatsWatchtimeUrl', 'baseUrl'], True)
    pb = nav(song, ['playbackTracking', 'videostatsPlaybackUrl', 'baseUrl'], True)
    dsid = nav(song, ['responseContext', 'mainAppWebResponseContext', 'datasyncId'], True)
    if dsid:
        global _yt_data_sync_id
        _yt_data_sync_id = dsid
    return extract_loudness(song), wt, pb


def _resolve_fast_full(video_id, expected_sec=None, _swapped=False):
    """Внутренний fast-path: возвращает (url, loudness, effective_id, details, raw_resp)."""
    if not _swapped and expected_sec:
        with _atv_twin_lock:
            known = _atv_twin_cache.get((video_id, expected_sec))
        if known:
            url, loudness, eff, det, raw = _resolve_fast_full(known, _swapped=True)
            if url:
                return url, loudness, eff, det, raw

    if _fast_paths_on_cooldown():
        return None, None, video_id, None, None
    try:
        visitor_data, js, js_url, sig_ts = _pytubefix_state(video_id)
        resp, po_token = _fast_player_response(video_id, visitor_data, sig_ts)
    except Exception as e:
        # Сбой сети или botGuard не означает протухание base.js -- кэш не сбрасываем.
        print(f"[debug] fast-path fetch failed for {video_id}: {e}", file=sys.stderr)
        return None, None, video_id, None, None

    if resp is None:
        return None, None, video_id, None, None

    details = resp.get('videoDetails') or {}
    if not _swapped and expected_sec and details.get('musicVideoType') == 'MUSIC_VIDEO_TYPE_OMV':
        actual = int(details.get('lengthSeconds') or 0)
        if actual and abs(actual - expected_sec) > 3:
            twin = _find_atv_twin(video_id, details, expected_sec)
            if twin:
                url, loudness, eff, det, raw = _resolve_fast_full(twin, _swapped=True)
                if url:
                    return url, loudness, eff, det, raw

    try:
        ptf_extract = _pytubefix_dependencies().ptf_extract
        manifest = ptf_extract.apply_descrambler(resp['streamingData'])
        if po_token:
            ptf_extract.apply_po_token(manifest, resp, po_token)
        audio = [f for f in manifest if str(f.get('mimeType', '')).startswith('audio/')]
        if not audio:
            return None, None, video_id, None, None
        best = [max(audio, key=lambda f: f.get('bitrate', 0))]
        ptf_extract.apply_signature(best, resp, js, js_url)
        return best[0].get('url'), extract_loudness(resp), video_id, details, resp
    except Exception as e:
        _invalidate_pytubefix_state()
        print(f"[debug] fast-path decipher failed for {video_id}: {e}", file=sys.stderr)
        return None, None, video_id, None, None


def _resolve_fast_with_details(video_id, expected_sec=None, _swapped=False):
    """Как _resolve_fast, но также возвращает videoDetails из того же player-ответа."""
    url, loudness, eff, details, _ = _resolve_fast_full(
        video_id, expected_sec=expected_sec, _swapped=_swapped
    )
    return url, loudness, eff, details


def _resolve_fast(video_id, expected_sec=None, _swapped=False):
    """Самый быстрый путь: один innertube player-запрос + локальная расшифровка на
    прогретом node. Возвращает (url, loudness, video_id)."""
    url, loudness, eff, _ = _resolve_fast_with_details(
        video_id, expected_sec=expected_sec, _swapped=_swapped
    )
    return url, loudness, eff


def _find_key(o, key):
    if isinstance(o, dict):
        for k, v in o.items():
            if k == key:
                yield v
            yield from _find_key(v, key)
    elif isinstance(o, list):
        for v in o:
            yield from _find_key(v, key)


def _yt_comments(video_id, continuation=None):
    """Описание и страница топ-комментариев ролика через next-запросы WEB-клиента, ~1с.
    WEB_REMIX комментариев не отдаёт, поэтому обычный YouTube. Без continuation это первая
    страница вместе с описанием, с ним следующая."""
    it = _pytubefix_dependencies()._PtfInnerTube('WEB')
    # next(continuation=...) пишет токен в innertube_context, а это общий словарь клиента на
    # весь процесс: без копии все следующие ролики уходили со старым токеном и без комментариев
    it.innertube_context = copy.deepcopy(it.innertube_context)
    description = ''
    if not continuation:
        r = it.next(video_id)
        description = next((d.get('content') for d in _find_key(r, 'attributedDescription')), '')
        continuation = next((next(_find_key(sec, 'token'), None) for sec in _find_key(r, 'itemSectionRenderer')
                             if sec.get('sectionIdentifier') == 'comment-item-section'), None)
    if not continuation:
        return {'description': description, 'comments': [], 'continuation': None}
    page = it.next(continuation=continuation)
    comments = []
    for m in page.get('frameworkUpdates', {}).get('entityBatchUpdate', {}).get('mutations', []):
        c = m.get('payload', {}).get('commentEntityPayload')
        if not c:
            continue
        props = c.get('properties', {})
        comments.append({
            'author': c.get('author', {}).get('displayName', ''),
            'text': props.get('content', {}).get('content', ''),
            'likes': c.get('toolbar', {}).get('likeCountNotliked', ''),
            'published': props.get('publishedTime', ''),
        })
    # Следующая страница: continuationItemRenderer в конце списка. Такие же токены есть
    # у веток ответов внутри тредов, поэтому смотрим только на последний элемент.
    items = next(_find_key((page.get('onResponseReceivedEndpoints') or [{}])[-1], 'continuationItems'), [])
    last = items[-1] if items else {}
    token = next(_find_key(last, 'token'), None) if 'continuationItemRenderer' in last else None
    return {'description': description, 'comments': comments, 'continuation': token}


def _sc_comments(sc_url, continuation=None):
    """У SoundCloud комментарий привязан к моменту трека: timestamp в мс.
    continuation это next_href предыдущей страницы."""
    description = ''
    if continuation:
        data = _sc_api_get(continuation.replace('https://api-v2.soundcloud.com', ''), {}) or {}
    else:
        track = _sc_api_get('/resolve', {'url': sc_url}) or {}
        if not track.get('id'):
            return None
        description = track.get('description') or ''
        data = _sc_api_get(f"/tracks/{track['id']}/comments", {'threaded': 0, 'limit': 50}) or {}
    comments = [{
        'author': (c.get('user') or {}).get('username', ''),
        'text': c.get('body', ''),
        'likes': '',
        'published': (c.get('created_at') or '')[:10],
        'timestamp': c['timestamp'] / 1000 if c.get('timestamp') is not None else None,
    } for c in data.get('collection', [])]
    return {'description': description, 'comments': comments, 'continuation': data.get('next_href')}


def _yt_stats(url, params):
    """GET на videostats-URL из playbackTracking от имени аккаунта (куки и SAPISIDHASH
    ytmusicapi), как делает сам веб-плеер. Версия клиента та же, что в player-запросе."""
    # URL приходит от renderer: куки аккаунта уходят только на videostats YouTube
    u = urlparse(url)
    if u.scheme != 'https' or not (u.hostname or '').endswith('.youtube.com') or not u.path.startswith('/api/stats/'):
        raise ValueError(f'not a YouTube stats url: {u.scheme}://{u.hostname}{u.path}')
    api = get_api()
    cver = nav(api.context, ['context', 'client', 'clientVersion'], True)
    params = {'ver': 2, 'c': 'WEB_REMIX', 'cver': cver, **{k: v for k, v in params.items() if v is not None}}
    return api._send_get_request(url, params).status_code


def ping(request, ctx):
    ctx.emit({'status': 'ok', 'data': 'pong'})


def check_auth(request, ctx):
    call_id = ctx.call_id
    try_load_auth()
    safe_print({'status': 'ok', 'authenticated': _auth_data is not None, 'callId': call_id})


def load_auth(request, ctx):
    call_id = ctx.call_id
    previous = _auth_data
    success = try_load_auth(force=True)
    if previous != _auth_data:
        _invalidate_pytubefix_state()
    cache = {'nativeStreamScope': _native_stream_scope()} if _rust_stream_store() else {}
    safe_print({'status': 'ok', 'authenticated': success, 'callId': call_id, **cache})


def get_comments(request, ctx):
    call_id = ctx.call_id
    sc_url = request.get('scUrl')
    cont = request.get('continuation')
    res = _sc_comments(sc_url, cont) if sc_url else _yt_comments(request.get('videoId'), cont)
    if res is None:
        safe_print({'status': 'error', 'message': 'Track not found', 'callId': call_id})
    else:
        safe_print({'status': 'ok', **res, 'callId': call_id})


def native_logout(request, ctx):
    if not NATIVE_CLIENT:
        ctx.emit({'status': 'error', 'message': 'Not a native session'})
        return
    logout(request, ctx)


def logout(request, ctx):
    global _auth_data, _auth_type, _auth_profile, _native_signed_out, _api_cache
    call_id = ctx.call_id
    with ytm_lock:
        if NATIVE_CLIENT:
            _native_signed_out = True
        else:
            if os.path.exists(OAUTH_FILE): os.remove(OAUTH_FILE)
            if os.path.exists(BROWSER_FILE): os.remove(BROWSER_FILE)
        _auth_data = None
        _auth_type = None
        _auth_profile = None
        _api_cache = None
    _invalidate_pytubefix_state()
    safe_print({'status': 'ok', 'message': 'Logged out', 'callId': call_id})


MIN_PO_TOKEN_LEN = 50
_fast_consecutive_skips = 0
_fast_last_skip_at = 0.0
_fast_cooldown_until = 0.0


def set_po_token(request, ctx):
    call_id = ctx.call_id
    global _yt_po_token, _yt_data_sync_id
    token = request.get('token')
    dsid = request.get('dataSyncId')
    if token:
        if len(token) >= MIN_PO_TOKEN_LEN:
            _yt_po_token = token
            print(f"[po_token] cached new token ({len(token)} chars)", file=sys.stderr)
        else:
            print(f"[po_token] ignored short cold-start token ({len(token)} chars)", file=sys.stderr)
    if dsid:
        _yt_data_sync_id = dsid
        print(f"[po_token] cached dataSyncId from real browser session", file=sys.stderr)
    else:
        print(f"[po_token] WARNING: no dataSyncId from mint - web_music formats may 403 on real fetch", file=sys.stderr)
    safe_print({'status': 'ok', 'callId': call_id})


_PLAYBACK_POLL = 0.05
_PLAYBACK_NESTED_WORKERS = 5
_playback_executor = concurrent.futures.ThreadPoolExecutor(
    max_workers=_PLAYBACK_NESTED_WORKERS, thread_name_prefix='playback-nested',
)
_playback_admission = threading.BoundedSemaphore(_PLAYBACK_NESTED_WORKERS * 2)
_prefetch_admission = threading.BoundedSemaphore(1)
_playback_metadata_executor = concurrent.futures.ThreadPoolExecutor(
    max_workers=1, thread_name_prefix='playback-metadata',
)
_playback_metadata_admission = threading.BoundedSemaphore(2)
_last_playback_resolver = None
_last_native_route = (None, None)


class _PlaybackCancelled(Exception):
    pass


def _check_playback(ctx):
    if ctx.is_cancelled():
        raise _PlaybackCancelled()


def _submit_playback(ctx, fn, finished=None, *, prefetch=False, metadata=False):
    admission = _playback_metadata_admission if metadata else _playback_admission
    executor = _playback_metadata_executor if metadata else _playback_executor
    prefetch_slot = _prefetch_admission if prefetch and not metadata else None
    if metadata:
        # Готовый адрес не должен ждать освобождения очереди метаданных.
        _check_playback(ctx)
        if not admission.acquire(blocking=False):
            return None
    elif prefetch_slot is None:
        while True:
            _check_playback(ctx)
            if admission.acquire(timeout=_PLAYBACK_POLL):
                break
    else:
        _check_playback(ctx)
        if not prefetch_slot.acquire(blocking=False):
            return None
        if not admission.acquire(blocking=False):
            prefetch_slot.release()
            return None

    def release():
        admission.release()
        if prefetch_slot is not None:
            prefetch_slot.release()

    def run():
        try:
            _check_playback(ctx)
            if finished is None or not finished.is_set():
                return fn()
        finally:
            # Освобождаем место после извлечения задачи из очереди, даже если она устарела.
            release()

    try:
        _check_playback(ctx)
        return executor.submit(run)
    except BaseException:
        release()
        raise


def _wait_playback(ctx, futures, *, deadline=None):
    while True:
        _check_playback(ctx)
        timeout = _PLAYBACK_POLL
        if deadline is not None:
            timeout = min(timeout, max(0.0, deadline - time.monotonic()))
        done, pending = concurrent.futures.wait(
            futures, timeout=timeout, return_when=concurrent.futures.FIRST_COMPLETED,
        )
        _check_playback(ctx)
        if done:
            return done, pending
        if deadline is not None and time.monotonic() >= deadline:
            raise TimeoutError()


def _race_youtube_stream(video_id, playback_ctx=None, *, preferred_only=None, primary=None, retry_route=None, max_wait=None):
    """Приоритетная гонка запасных резолверов (visionos > pytubefix > web > tv+cookies).
    Возвращает (stream_url, method) или (None, None)."""
    url = f"https://www.youtube.com/watch?v={video_id}"

    def _try_pytubefix():
        try:
            pot = _pytubefix_pot(video_id)
            tube = _pytubefix_dependencies().YouTube(url, client='WEB_MUSIC', use_po_token=True,
                           po_token_verifier=lambda: pot)
            stream = tube.streams.get_audio_only()
            return stream.url if stream else None
        except Exception as e:
            print(f"[debug] pytubefix failed for {video_id}: {e}", file=sys.stderr)
            return None

    def _try_yt_dlp_web():
        try:
            visitor_data, po_token = _pytubefix_pot(video_id)

            class MyLogger:
                def debug(self, msg): pass
                def warning(self, msg): pass
                def error(self, msg): pass

            ydl_opts = {
                'format': 'bestaudio[ext=m4a]/bestaudio[ext=webm]/bestaudio/best',
                'quiet': True, 'no_warnings': True, 'nocheckcertificate': True,
                'logger': MyLogger(),
                'youtube_include_dash_manifest': False, 'cachedir': False,
                'extractor_args': {'youtube': {
                    'player_client': ['web'], 'skip': ['hls', 'dash'],
                    'visitor_data': [visitor_data],
                    'po_token': ['web.gvs+' + po_token],
                }},
                'extractor_timeout': 15, 'socket_timeout': 15,
                **_yt_dlp_js_runtime_opts(),
            }
            with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
                info = ydl.extract_info(url, download=False)
                return info['url']
        except Exception as e:
            print(f"[debug] yt-dlp(web) failed for {video_id}: {e}", file=sys.stderr)
            return None

    def _try_yt_dlp_cookies():
        if not (_auth_type == 'browser' and _auth_data):
            return None
        cookie = _auth_data.get('Cookie')
        if not cookie:
            return None
        cookiefile = _youtube_cookiefile(cookie)
        if not cookiefile:
            return None
        try:
            class MyLogger:
                def debug(self, msg): pass
                def warning(self, msg): pass
                def error(self, msg): pass

            yt_args = {
                'player_client': ['tv', 'web', 'mweb'],
                'skip': ['dash'],
            }
            if _yt_data_sync_id:
                yt_args['data_sync_id'] = [_yt_data_sync_id]
            if _yt_po_token:
                yt_args['po_token'] = ['web.gvs+' + _yt_po_token]

            ydl_opts = {
                'format': 'bestaudio/best',
                'quiet': True, 'no_warnings': True, 'nocheckcertificate': True,
                'logger': MyLogger(),
                'youtube_include_dash_manifest': False, 'cachedir': False,
                'cookiefile': cookiefile,
                'extractor_args': {'youtube': yt_args},
                'extractor_timeout': 20, 'socket_timeout': 20,
                **_yt_dlp_js_runtime_opts(),
            }
            ua = _auth_data.get('User-Agent')
            if ua:
                ydl_opts['user_agent'] = ua

            with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
                info = ydl.extract_info(url, download=False)
                return info['url']
        except Exception as e:
            print(f"[debug] yt-dlp(cookies/age-gate) failed for {video_id}: {e}", file=sys.stderr)
            return None

    def _try_yt_dlp_visionos():
        try:
            class MyLogger:
                def debug(self, msg): pass
                def warning(self, msg): pass
                def error(self, msg): pass

            ydl_opts = {
                'format': 'bestaudio[ext=webm]/bestaudio/best',
                'quiet': True, 'no_warnings': True, 'nocheckcertificate': True,
                'logger': MyLogger(),
                'youtube_include_dash_manifest': False, 'cachedir': False,
                'extractor_args': {'youtube': {
                    'player_client': ['visionos', 'android_sdkless'], 'skip': ['hls', 'dash'],
                }},
                'extractor_timeout': 15, 'socket_timeout': 15,
                **_yt_dlp_js_runtime_opts(),
            }
            with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
                info = ydl.extract_info(url, download=False)
                return info['url']
        except Exception as e:
            print(f"[debug] yt-dlp(visionos) failed for {video_id}: {e}", file=sys.stderr)
            return None

    PRIORITY = ['visionos', 'pytubefix', 'web', 'tv+cookies']
    racer_fns = {
        'visionos': _try_yt_dlp_visionos,
        'pytubefix': _try_pytubefix,
        'web': _try_yt_dlp_web,
        'tv+cookies': _try_yt_dlp_cookies,
    }

    stream_url = None
    method = None
    if preferred_only is not None:
        resolve = racer_fns.get(preferred_only)
        return (resolve(), preferred_only) if resolve else (None, None)
    stream_pool = None
    finished = None
    try:
        if playback_ctx is None:
            stream_pool = concurrent.futures.ThreadPoolExecutor(max_workers=len(racer_fns))
            racers = {stream_pool.submit(fn): name for name, fn in racer_fns.items()}
        else:
            finished = threading.Event()
            racers = {_submit_playback(playback_ctx, fn, finished): name for name, fn in racer_fns.items()
                      if primary is None or name != 'visionos'}
            if primary is not None:
                racers[primary] = 'visionos'
        pending = set(racers)
        results = {}
        retry_deadline = time.monotonic() + max_wait if max_wait is not None else None
        if retry_route in PRIORITY:
            PRIORITY.remove(retry_route)
            PRIORITY.append(retry_route)
        while pending:
            if playback_ctx is None:
                timeout = max(0.0, retry_deadline - time.monotonic()) if retry_deadline else None
                done, pending = concurrent.futures.wait(
                    pending, timeout=timeout, return_when=concurrent.futures.FIRST_COMPLETED,
                )
                if not done:
                    break
            else:
                try:
                    done, pending = _wait_playback(playback_ctx, pending, deadline=retry_deadline)
                except TimeoutError:
                    break
            for fut in done:
                try:
                    results[racers[fut]] = fut.result()[0] if fut is primary else fut.result()
                except _PlaybackCancelled:
                    raise
                except Exception:
                    results[racers[fut]] = None
            if retry_route is not None:
                # После отказа CDN даем шанс другому источнику. Если доступен
                # лишь прежний, используем его новый адрес без долгого ожидания.
                if any(value for name, value in results.items() if name != retry_route):
                    break
                if results.get(retry_route):
                    grace = time.monotonic() + 1.0
                    retry_deadline = min(retry_deadline, grace) if retry_deadline is not None else grace
                continue
            best_name = PRIORITY[0]
            if results.get(best_name):
                break
            if (primary is not None or best_name in results) and any(results.get(n) for n in PRIORITY):
                break

        for name in PRIORITY:
            if results.get(name):
                stream_url = results[name]
                method = name
                break
    finally:
        if finished is not None:
            finished.set()
        if stream_pool is not None:
            stream_pool.shutdown(wait=False)
    return stream_url, method


def _resolve_youtube_audio_stream(video_id):
    """Единая точка резолва прямого аудио-потока YouTube: сначала _resolve_fast_with_details,
    при осечке - приоритетная гонка. Возвращает (stream_url, loudness, details)."""
    stream_url, loudness, _, details = _resolve_fast_with_details(video_id)
    if stream_url:
        return stream_url, loudness, details
    raced_url, _ = _race_youtube_stream(video_id)
    if raced_url:
        return raced_url, None, None
    return None, None, None


_stream_cache_epoch = 0
_stream_cache_lock = threading.Lock()


def _rust_stream_store():
    return (os.environ.get('GOYMUSIC_RUST_STREAM_STORE') == '1'
            and os.environ.get('GOYMUSIC_NATIVE_PROGRESSIVE') == '1')


def _native_stream_store():
    if _rust_stream_store():
        return None
    if os.environ.get('GOYMUSIC_NATIVE_STREAM_CACHE') == '1' and os.environ.get('GOYMUSIC_STREAM_PROXY') == '1':
        from native_stream_store import StreamStore
        return StreamStore(os.path.join(USER_DATA_DIR, 'native-streams.sqlite3'))


def _native_stream_scope():
    # Смена файла авторизации или сетевого интерфейса отменяет старые подписанные ссылки.
    stamp = [os.environ.get('GOYMUSIC_DIRECT_IFINDEX', '')]
    for path in _auth_profile or (BROWSER_FILE, OAUTH_FILE):
        try:
            stat = os.stat(path) if not _native_signed_out else None
        except OSError:
            stat = None
        stamp.append((stat.st_ino, stat.st_mtime_ns, stat.st_size) if stat else None)
    return repr(stamp)


def _clear_native_streams(request, ctx):
    global _stream_cache_epoch
    with _stream_cache_lock:
        _stream_cache_epoch += 1
        store = _native_stream_store()
        if store is not None:
            store.clear()
    ctx.emit({'status': 'ok'})


def _stream_expiry(url, fallback):
    import base64
    now = int(time.time())
    deadlines = []
    try:
        for name, value in parse_qsl(urlparse(url).query, max_num_fields=256):
            if name.lower() in ('expire', 'expires', 'exp') and value.isdecimal() and len(value) <= 12:
                deadlines.append(int(value))
            elif name.lower() == 'policy' and len(value) <= 8192:
                cf = value.translate(str.maketrans('-_~', '+=/'))
                decoded = json.loads(base64.b64decode(cf + '==='))
                for statement in decoded['Statement']:
                    deadlines.append(int(statement['Condition']['DateLessThan']['AWS:EpochTime']))
    except (TypeError, ValueError, KeyError, OverflowError, RecursionError):
        return 0
    return max(0, min(deadlines + [now + fallback])) if deadlines else now + min(600, fallback)


def _playback_addresses(url, native, skip_fast):
    proxy = _stream_proxy()
    result = {'url': proxy.register(url)}
    # Старый локальный маршрут остается резервом для нестандартных ответов CDN.
    if (native and not skip_fast and os.environ.get('GOYMUSIC_NATIVE_PROGRESSIVE') == '1'
            and result['url'] != url and url.startswith('https://')):
        result['nativeMedia'] = url
    return result


def get_stream_url(request, ctx):
    global _last_playback_resolver, _last_native_route
    global _fast_consecutive_skips, _fast_last_skip_at, _fast_cooldown_until
    call_id = ctx.call_id
    start_time = time.time()
    video_id = request.get('videoId')
    skip_fast = bool(request.get('skipFast'))
    playback = request.get('playback') is True
    prefetch = playback and request.get('prefetch') is True
    if playback:
        _check_playback(ctx)

    account = _auth_data
    retry_route = 'visionos' if not playback and skip_fast and request.get('retryRoute') == 'visionos' else None
    if not prefetch and skip_fast and not retry_route and not _youtube_watch.retry_after():
        # Renderer получил ошибку воспроизведения (например 403 Format error на WEB_REMIX):
        # сбрасываем кэш pot для этого видео и переводим fast-путь в cooldown после 2 подряд осечек.
        _ptf_pot_cache.pop(video_id, None)
        if start_time - _fast_last_skip_at > 60:
            _fast_consecutive_skips = 0
        _fast_consecutive_skips += 1
        _fast_last_skip_at = start_time
        if _fast_consecutive_skips >= 2:
            _fast_cooldown_until = start_time + 600
            print(f"[stream] fast path in 10m cooldown after {_fast_consecutive_skips} renderer retries", file=sys.stderr)
    elif not prefetch and start_time - _fast_last_skip_at > 60:
        _fast_consecutive_skips = 0

    use_fast = (not skip_fast) and (start_time >= _fast_cooldown_until) and (
        not prefetch or _is_youtube_video_id(video_id)
    )

    stream_url = None
    loudness = None
    watchtime_url = None
    playback_url = None
    method = "None"
    effective_id = video_id
    try:
        expected_sec = int(request.get('expectedDuration') or 0) or None
    except (TypeError, ValueError):
        expected_sec = None

    def _fetch_meta():
        try:
            api = get_api()
            params = {
                'playbackContext': {'contentPlaybackContext': {'signatureTimestamp': get_datestamp() - 1}},
                'video_id': video_id,
            }
            song = api._send_request('player', params)
            return _extract_player_meta(song)
        except Exception as e:
            print(f"[warn] player metadata request failed: {type(e).__name__}", file=sys.stderr)
            return None, None, None

    # В Deck сначала пробуем основной источник без запуска вспомогательных
    # процессов. Медленный ответ не должен задерживать запасной путь.
    primary = None
    native = playback and os.environ.get('GOYMUSIC_LAZY_STREAM_HELPERS') == '1' and _is_youtube_video_id(video_id)
    rust_cache = native and _rust_stream_store()
    cache_retry = rust_cache and skip_fast and os.environ.get('GOYMUSIC_RUST_CACHE_RETRY') == '1'
    rust_scope = _native_stream_scope() if rust_cache and (not skip_fast or cache_retry) else None
    store = _native_stream_store() if native and not rust_cache else None
    if store is not None:
        scope = _native_stream_scope()
        epoch = _stream_cache_epoch
        if skip_fast:
            store.invalidate(scope, video_id)
        else:
            cached = store.get(scope, video_id)
            if cached:
                url, gain, expires = cached
                proxy = _stream_proxy()
                if (expires > int(time.time()) + (600 if prefetch else 10)
                        and proxy.is_allowed_upstream_url(url) and epoch == _stream_cache_epoch):
                    _check_playback(ctx)
                    safe_print({'status': 'ok', **_playback_addresses(url, native, skip_fast), 'loudness': gain,
                                'videoId': video_id, 'streamExpires': expires, 'callId': call_id})
                    return

    def watch_limited():
        delay = _youtube_watch.retry_after()
        if not delay:
            return False
        safe_print({'status': 'error', 'code': 'rate_limited', 'retryAfter': delay,
                    'message': 'YouTube rate limit reached. Try again later.', 'callId': call_id})
        return True

    if watch_limited():
        return
    # Если аккаунт уже подключен, не начинаем каждый запрос с гостевого клиента.
    native_first = native and use_fast and not (_auth_type == 'browser' and _auth_data)
    meta_future = None
    meta_finished = threading.Event() if playback and not prefetch else None
    primary_pending = False
    if native_first:
        primary = _submit_playback(ctx, lambda: _race_youtube_stream(
            video_id, preferred_only='visionos'), prefetch=prefetch)
        if primary is not None:
            deadline = None if prefetch else time.monotonic() + 1.5
            if not prefetch:
                meta_future = _submit_playback(ctx, _fetch_meta, meta_finished, metadata=True)
            try:
                _wait_playback(ctx, {primary}, deadline=deadline)
                stream_url, method = primary.result()
            except TimeoutError:
                primary_pending = True
            except _PlaybackCancelled:
                raise
            except Exception:
                stream_url = None
            _check_playback(ctx)

    result = None
    if use_fast and not stream_url and not (prefetch and native_first):
        if playback:
            fast = _submit_playback(ctx, lambda: _resolve_fast_full(video_id, expected_sec), prefetch=prefetch)
            if fast is not None:
                pending = {fast, primary} if primary_pending else {fast}
                while pending:
                    done, pending = _wait_playback(ctx, pending)
                    if primary in done:
                        try:
                            stream_url, method = primary.result()
                        except _PlaybackCancelled:
                            raise
                        except Exception:
                            stream_url = None
                        if stream_url:
                            break
                    if fast in done:
                        try:
                            result = fast.result()
                        except _PlaybackCancelled:
                            raise
                        except Exception:
                            if not prefetch and primary is None:
                                raise
                        break
                _check_playback(ctx)
        else:
            result = _resolve_fast_full(video_id, expected_sec)
    if stream_url and not prefetch:
        _last_playback_resolver = method
        if meta_future is not None and meta_future.done():
            loudness, watchtime_url, playback_url = meta_future.result()
    if result is not None:
        stream_url, fast_loudness, effective_id, _, fast_resp = result
        if stream_url:
            method = 'fast'
            if fast_loudness is not None:
                loudness = fast_loudness
            ld, watchtime_url, playback_url = _extract_player_meta(fast_resp)
            if loudness is None and ld is not None:
                loudness = ld

    if not stream_url and watch_limited():
        if meta_finished is not None:
            meta_finished.set()
        return

    if prefetch and not native_first and not stream_url and use_fast and _last_playback_resolver:
        # Используем только уже прогретый резолвер. Полную гонку оставляем явному Play.
        preferred = _last_playback_resolver
        warm = _submit_playback(ctx, lambda: _race_youtube_stream(
            video_id, preferred_only=preferred), prefetch=True)
        if warm is not None:
            _wait_playback(ctx, {warm})
            try:
                stream_url, method = warm.result()
            except _PlaybackCancelled:
                raise
            except Exception:
                stream_url = None
            _check_playback(ctx)

    if prefetch and not stream_url:
        _check_playback(ctx)
        safe_print({'status': 'error', 'code': 'prefetch_miss',
                    'message': 'Stream prefetch unavailable', 'callId': call_id})
        return

    if not stream_url:
        meta_pool = None
        try:
            if playback:
                if meta_future is None:
                    if native:
                        meta_future = _submit_playback(ctx, _fetch_meta, meta_finished, metadata=True)
                    else:
                        meta_future = _submit_playback(ctx, _fetch_meta, meta_finished)
                previous_id, previous_route = _last_native_route
                if native and skip_fast and previous_id == video_id:
                    raced_url, raced_method = _race_youtube_stream(video_id, playback_ctx=ctx, retry_route=previous_route)
                elif primary is None:
                    raced_url, raced_method = _race_youtube_stream(video_id, playback_ctx=ctx)
                else:
                    raced_url, raced_method = _race_youtube_stream(video_id, playback_ctx=ctx, primary=primary)
            else:
                meta_pool = concurrent.futures.ThreadPoolExecutor(max_workers=1)
                meta_future = meta_pool.submit(_fetch_meta)
                # Не ждем самый медленный ответ десятки секунд перед повтором в Electron.
                raced_url, raced_method = _race_youtube_stream(
                    video_id, retry_route=retry_route, max_wait=12.0 if skip_fast else 6.0,
                )
            if raced_url:
                stream_url = raced_url
                method = raced_method
                if playback:
                    _last_playback_resolver = raced_method
            if meta_future is not None and (not playback or meta_future.done()):
                ld, watchtime_url, playback_url = meta_future.result(timeout=0.25 if stream_url else 0)
                if loudness is None and ld is not None:
                    loudness = ld
        except _PlaybackCancelled:
            raise
        except Exception as e:
            print(f"[warn] player metadata unavailable: {type(e).__name__}", file=sys.stderr)
        finally:
            if meta_finished is not None:
                meta_finished.set()
            if meta_pool is not None:
                meta_pool.shutdown(wait=False)
    elif meta_finished is not None:
        meta_finished.set()
    total_time = time.time() - start_time
    print(f"[perf] get_stream_url ({method}) for {video_id}: {total_time:.3f}s (loudness: {loudness})", file=sys.stderr)

    if playback:
        _check_playback(ctx)
    if account is not None and account is not _auth_data:
        safe_print({'status': 'error', 'message': 'YouTube session changed', 'callId': call_id})
        return
    if stream_url:
        if native and not prefetch:
            _last_native_route = (video_id, method)
        expiry = _stream_expiry(stream_url, 21600) if store is not None or rust_cache else None
        if (store is not None and not skip_fast and video_id == effective_id
                and expiry > int(time.time()) + 10 and _stream_proxy().is_allowed_upstream_url(stream_url)):
            with _stream_cache_lock:
                if epoch == _stream_cache_epoch and scope == _native_stream_scope() and not ctx.is_cancelled():
                    store.put(scope, video_id, stream_url, loudness, expiry)
        addresses = _playback_addresses(stream_url, native, skip_fast)
        if rust_scope is not None and video_id == effective_id and rust_scope == _native_stream_scope():
            addresses['nativeStreamScope'] = rust_scope
            # При повторе текущий поток остается на прокси. Rust получает адрес только для следующего запуска.
            if (cache_retry and expiry > int(time.time()) + 10 and addresses['url'] != stream_url
                    and stream_url.startswith('https://') and _stream_proxy().is_allowed_upstream_url(stream_url)):
                addresses['nativeCacheMedia'] = stream_url
        safe_print({'status': 'ok', **addresses, 'loudness': loudness,
                    **({'streamExpires': expiry} if expiry is not None else {}),
                    'watchtimeUrl': watchtime_url, 'playbackUrl': playback_url, 'videoId': effective_id,
                    'callId': call_id})
    elif not watch_limited():
        safe_print({'status': 'error', 'message': 'Failed to obtain stream URL', 'callId': call_id})


def search_alternatives(request, ctx):
    call_id = ctx.call_id
    query = request.get('query', '')
    limit = max(1, min(int(request.get('limit', 5) or 5), 40))
    try:
        ydl_opts = {
            'quiet': True,
            'no_warnings': True,
            'extract_flat': True,
            'default_search': f'scsearch{limit}:{query}',
        }
        with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
            info = ydl.extract_info(f'scsearch{limit}:{query}', download=False)
        results = []
        for entry in (info.get('entries') or []):
            if not entry:
                continue
            thumbs = entry.get('thumbnails') or []
            thumb_url = thumbs[-1].get('url', '') if thumbs else ''
            raw_url = entry.get('url') or entry.get('webpage_url', '')
            # yt-dlp иногда отдаёт api.soundcloud.com/tracks/... — ре‐золвим в permalink_url
            sc_id = str(entry.get('id') or '')
            if 'soundcloud.com/tracks/' in raw_url and not raw_url.startswith('https://soundcloud.com/'):
                tid = _sc_extract_track_id(raw_url) or _sc_extract_track_id(sc_id)
                if tid:
                    resolved = _sc_api_get(f'/tracks/{tid}', {}, {})
                    if resolved and resolved.get('permalink_url'):
                        raw_url = resolved['permalink_url']
                        sc_id = str(resolved.get('id') or tid)
            results.append({
                'url': raw_url,
                'title': entry.get('title', ''),
                'artist': entry.get('uploader') or entry.get('artist', ''),
                'duration': entry.get('duration'),
                'thumbUrl': thumb_url,
                'source': 'soundcloud',
                'scId': sc_id,
                'uploaderUrl': entry.get('uploader_url') or entry.get('channel_url') or '',
            })
        safe_print({'status': 'ok', 'results': results, 'callId': call_id})
    except Exception as e:
        print(f"[error] search_alternatives: {e}", file=sys.stderr)
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def get_soundcloud_album(request, ctx):
    call_id = ctx.call_id
    # Треки SC-альбома/плейлиста по URL (yt-dlp понимает permalink альбома).
    url = request.get('url', '')
    try:
        ydl_opts = {
            'quiet': True,
            'no_warnings': True,
            'playlistend': 50,
        }
        with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
            info = ydl.extract_info(url, download=False)
        results = []
        for entry in (info.get('entries') or []):
            if not entry:
                continue
            thumbs = entry.get('thumbnails') or []
            thumb_url = thumbs[-1].get('url', '') if thumbs else (entry.get('thumbnail') or '')
            results.append({
                'url': entry.get('webpage_url') or entry.get('url', ''),
                'title': entry.get('title', ''),
                'artist': entry.get('uploader') or info.get('uploader') or '',
                'duration': entry.get('duration'),
                'thumbUrl': thumb_url,
                'source': 'soundcloud',
                'scId': str(entry.get('id') or ''),
                'uploaderUrl': entry.get('uploader_url') or info.get('uploader_url') or '',
            })
        info_thumbs = info.get('thumbnails') or []
        album_thumb = info_thumbs[-1].get('url', '') if info_thumbs else (results[0]['thumbUrl'] if results else '')
        safe_print({
            'status': 'ok',
            'title': info.get('title', ''),
            'artist': info.get('uploader', ''),
            'uploaderUrl': info.get('uploader_url', ''),
            'thumbUrl': album_thumb,
            'results': results,
            'callId': call_id,
        })
    except Exception as e:
        print(f"[error] get_soundcloud_album: {e}", file=sys.stderr)
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def sc_client_id(request, ctx):
    call_id = ctx.call_id
    force = bool(request.get('force'))
    try:
        client_id = get_sc_client_id(force=force)
        if not client_id:
            safe_print({'status': 'error', 'message': 'client_id not found', 'callId': call_id})
            return
        safe_print({'status': 'ok', 'clientId': client_id, 'appVersion': get_sc_app_version(), 'callId': call_id})
    except Exception as e:
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def sc_like_nodriver(request, ctx):
    call_id = ctx.call_id
    sc_id = request.get('scId', '')
    url = request.get('url', '')
    tid = _sc_extract_track_id(sc_id) or _sc_extract_track_id(url)
    if tid and (not url or not url.startswith('https://soundcloud.com/')):
        resolved = (_sc_api_get(f'/tracks/{tid}', {}, {}) or {}).get('permalink_url') if tid else ''
        if resolved: url = resolved
    if not url:
        safe_print({'status': 'error', 'message': 'Could not resolve track URL', 'callId': call_id})
    else:
        liked = request.get('liked', True)
        profile_dir = request.get('profileDir', '')
        oauth_token = request.get('oauthToken') or None
        app_bounds = request.get('appBounds') or None
        browser_path = request.get('browserPath') or None
        try:
            result = _sc_nodriver_like(profile_dir, url, oauth_token, liked, app_bounds, browser_path)
            safe_print({'status': 'ok' if result != 'error' else 'error',
                        'liked': result, 'callId': call_id})
        except Exception as e:
            print(f"[error] sc_like_nodriver: {e}", file=sys.stderr)
            safe_print({'status': 'error', 'message': str(e),
                        'callId': call_id})


def sc_setup_profile(request, ctx):
    call_id = ctx.call_id
    profile_dir = request.get('profileDir', '')
    browser_path = request.get('browserPath') or None
    try:
        token, refresh_token = _sc_nodriver_login(profile_dir, browser_path, request.get('windowBounds'))
    except TimeoutError:
        code, message = 'timeout', 'SoundCloud sign-in timed out'
    except Exception:
        code, message = 'browser_unavailable', 'SoundCloud browser unavailable'
    else:
        if token:
            payload = {'status': 'ok', 'token': token, 'callId': call_id}
            if refresh_token:
                payload['refreshToken'] = refresh_token
            safe_print(payload)
            return
        code, message = 'cancelled', 'SoundCloud login closed'
    safe_print({'status': 'error', 'code': code, 'message': message, 'callId': call_id})


_CHROME_UA = (
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 '
    '(KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36'
)
_YT_VIDEO_ID_RE = re.compile(r'^[A-Za-z0-9_-]{11}$')


class _DownloadCancelled(Exception):
    pass


class _PeerAborted(Exception):
    pass


def _is_youtube_video_id(value) -> bool:
    return isinstance(value, str) and bool(_YT_VIDEO_ID_RE.match(value))


def _extract_youtube_video_id(url: str) -> str | None:
    """Извлекает 11-символьный videoId из ссылок YouTube/YouTube Music, иначе None."""
    if not url or not isinstance(url, str):
        return None
    try:
        parsed = urlparse(url.strip())
    except Exception:
        return None
    if parsed.scheme not in ('http', 'https'):
        return None
    host = (parsed.hostname or '').lower()
    path_parts = [p for p in (parsed.path or '').split('/') if p]

    vid = None
    if host in ('youtu.be', 'www.youtu.be'):
        if path_parts:
            vid = path_parts[0]
    elif host in (
        'youtube.com', 'www.youtube.com', 'm.youtube.com',
        'music.youtube.com', 'youtube-nocookie.com', 'www.youtube-nocookie.com',
    ):
        if path_parts and path_parts[0] == 'watch':
            params = dict(parse_qsl(parsed.query, keep_blank_values=True))
            vid = params.get('v')
        elif len(path_parts) >= 2 and path_parts[0] in ('shorts', 'embed', 'live', 'v'):
            vid = path_parts[1]
    else:
        return None
    return vid if _is_youtube_video_id(vid) else None


def _set_range_query(url: str, start: int, end: int, rn: int) -> str:
    """Устанавливает range/rn/rbuf в query без перекодирования остальных параметров (sig/n/pot)."""
    parsed = urlparse(url)
    kept = []
    if parsed.query:
        for part in parsed.query.split('&'):
            if not part:
                continue
            key = part.split('=', 1)[0]
            if key in ('range', 'rn', 'rbuf'):
                continue
            kept.append(part)
    kept.append(f'range={int(start)}-{int(end)}')
    kept.append(f'rn={int(rn)}')
    kept.append('rbuf=0')
    return urlunparse((
        parsed.scheme,
        parsed.netloc,
        parsed.path,
        parsed.params,
        '&'.join(kept),
        parsed.fragment,
    ))


def _yt_download_headers(headers=None) -> dict:
    ua = (_auth_data or {}).get('User-Agent') if isinstance(_auth_data, dict) else None
    default_ua = ua if (isinstance(ua, str) and 'Chrome/' in ua) else _CHROME_UA
    merged = {
        'User-Agent': default_ua,
        'Referer': 'https://music.youtube.com/',
        'Origin': 'https://music.youtube.com',
        'Accept': '*/*',
    }
    if headers:
        merged.update(headers)
    if not merged.get('User-Agent') or 'python-requests' in str(merged.get('User-Agent', '')).lower():
        merged['User-Agent'] = default_ua
    return merged


def _infer_audio_ext(url: str, content_type: str = '') -> str:
    query = dict(parse_qsl(urlparse(url or '').query, keep_blank_values=True))
    mime = (query.get('mime') or content_type or '').lower()
    if 'webm' in mime or 'opus' in mime:
        return 'webm'
    if 'mp4' in mime or 'm4a' in mime:
        return 'm4a'
    if 'mpeg' in mime or 'mp3' in mime:
        return 'mp3'
    if 'ogg' in mime:
        return 'ogg'
    low_url = (url or '').lower()
    if '.m4a' in low_url or 'mp4' in low_url:
        return 'm4a'
    if '.opus' in low_url or 'webm' in low_url:
        return 'webm'
    if '.mp3' in low_url:
        return 'mp3'
    if '.ogg' in low_url:
        return 'ogg'
    return 'm4a'


def _http_status_code(exc: Exception):
    resp = getattr(exc, 'response', None)
    return getattr(resp, 'status_code', None)


def _is_task_cancelled(call_id, check_fn=None) -> bool:
    if check_fn is not None and check_fn():
        return True
    if call_id:
        with tasks_lock:
            ev = active_tasks.get(call_id)
            if ev is not None and ev.is_set():
                return True
    return False


def _parse_content_range_total(content_range: str) -> int:
    if not content_range:
        return 0
    m = re.search(r'/(\d+)\s*$', str(content_range))
    return int(m.group(1)) if m else 0


def _download_googlevideo_chunked(
    url,
    filepath,
    headers,
    call_id,
    is_cancelled,
    chunk_size=512 * 1024,
    max_workers=4,
) -> int:
    """Параллельная загрузка googlevideo по query range=start-end.

    Обходит 2x realtime pacing (~30 KB/s) на открытых GET для адаптивных потоков
    c=WEB_REMIX (gir=yes). На 403/410 падает сразу без повторов, чтобы вызывающий
    код мог перерезолвить протухшую ссылку."""
    req_headers = _yt_download_headers(headers)
    cancel_check = lambda: _is_task_cancelled(call_id, is_cancelled)

    if cancel_check():
        raise _DownloadCancelled('Cancelled by client')

    start_mono = time.monotonic()
    progress_lock = threading.Lock()
    downloaded = 0
    last_emit = start_mono

    def _emit_progress(done_bytes: int, total_bytes: int, force: bool = False):
        nonlocal last_emit
        now = time.monotonic()
        if not force and (now - last_emit) < 0.15:
            return
        last_emit = now
        mb_done = done_bytes / (1024 * 1024)
        elapsed = max(now - start_mono, 0.001)
        speed_mb = mb_done / elapsed
        if total_bytes > 0:
            mb_total = total_bytes / (1024 * 1024)
            pct = max(0.0, min(100.0, (done_bytes / total_bytes) * 100.0))
            status = f'{mb_done:.1f} / {mb_total:.1f} MB ({speed_mb:.1f} MB/s)'
            progress_str = f'{pct:.1f}%'
        else:
            status = f'{mb_done:.1f} MB ({speed_mb:.1f} MB/s)'
            progress_str = None
        safe_print({
            'event': 'download_progress',
            'callId': call_id,
            'status': status,
            'downloadedBytes': done_bytes,
            'totalBytes': total_bytes,
            'progress': progress_str,
        })

    def _add_progress(delta: int, total_bytes: int, force: bool = False):
        nonlocal downloaded
        with progress_lock:
            downloaded = max(0, downloaded + delta)
            _emit_progress(downloaded, total_bytes, force=force)

    # Размер берем сначала из clen в query (0 лишних запросов), иначе 1-byte зонд
    total_size = 0
    query_params = dict(parse_qsl(urlparse(url).query, keep_blank_values=True))
    clen_raw = query_params.get('clen', '')
    if clen_raw.isdigit() and int(clen_raw) > 0:
        total_size = int(clen_raw)
    else:
        probe_session = requests.Session()
        try:
            probe_url = _set_range_query(url, 0, 0, 0)
            with probe_session.get(probe_url, headers=req_headers, stream=True, timeout=20) as r:
                if r.status_code in (403, 410):
                    r.raise_for_status()
                if r.ok:
                    total_size = _parse_content_range_total(r.headers.get('Content-Range', ''))
        finally:
            try:
                probe_session.close()
            except Exception:
                pass

    if cancel_check():
        raise _DownloadCancelled('Cancelled by client')

    if total_size <= 0:
        try:
            with requests.get(url, stream=True, headers=req_headers, timeout=120) as r:
                r.raise_for_status()
                cl = r.headers.get('Content-Length')
                stream_total = int(cl) if cl and str(cl).isdigit() else 0
                with open(filepath, 'wb') as f:
                    for chunk in r.iter_content(chunk_size=262144):
                        if cancel_check():
                            raise _DownloadCancelled('Cancelled by client')
                        if not chunk:
                            continue
                        f.write(chunk)
                        _add_progress(len(chunk), stream_total)
                _add_progress(0, stream_total, force=True)
            return downloaded
        except Exception:
            try:
                if os.path.exists(filepath):
                    os.remove(filepath)
            except OSError:
                pass
            raise

    ranges = []
    rn = 1
    offset = 0
    while offset < total_size:
        end = min(offset + chunk_size - 1, total_size - 1)
        ranges.append((offset, end, rn))
        offset = end + 1
        rn += 1

    stop_event = threading.Event()
    file_lock = threading.Lock()
    error_lock = threading.Lock()
    sessions_lock = threading.Lock()
    worker_local = threading.local()
    sessions = []
    written_bytes = 0
    first_error: Exception | None = None

    def _record_error(exc: Exception):
        nonlocal first_error
        if isinstance(exc, (_DownloadCancelled, _PeerAborted, concurrent.futures.CancelledError)):
            return
        with error_lock:
            # Приоритет у 403/410, чтобы вызывающий код гарантированно перерезолвил протухшую ссылку
            if first_error is None:
                first_error = exc
            elif _http_status_code(exc) in (403, 410) and _http_status_code(first_error) not in (403, 410):
                first_error = exc

    def _check_stop():
        if cancel_check():
            stop_event.set()
            raise _DownloadCancelled('Cancelled by client')
        if stop_event.is_set():
            raise _PeerAborted()

    def _get_worker_session():
        sess = getattr(worker_local, 'session', None)
        if sess is None:
            sess = requests.Session()
            worker_local.session = sess
            with sessions_lock:
                sessions.append(sess)
        return sess

    def _fetch_chunk(start: int, end: int, req_num: int, out_file):
        nonlocal written_bytes
        expected_len = end - start + 1
        chunk_url = _set_range_query(url, start, end, req_num)
        backoffs = (0.2, 0.5)
        last_err = None

        for attempt in range(3):
            _check_stop()

            if attempt > 0:
                delay = backoffs[min(attempt - 1, len(backoffs) - 1)]
                stop_event.wait(delay)
                _check_stop()

            attempt_bytes = 0
            buf = bytearray()
            try:
                sess = _get_worker_session()
                with sess.get(chunk_url, headers=req_headers, stream=True, timeout=30) as r:
                    if r.status_code in (403, 410):
                        try:
                            r.raise_for_status()
                        except Exception as http_err:
                            _record_error(http_err)
                            stop_event.set()
                            raise
                    r.raise_for_status()
                    for piece in r.iter_content(chunk_size=65536):
                        _check_stop()
                        if not piece:
                            continue
                        if len(buf) + len(piece) > expected_len:
                            raise IOError(f'Oversized chunk {start}-{end}: exceeded {expected_len} bytes')
                        buf.extend(piece)
                        attempt_bytes += len(piece)
                        _add_progress(len(piece), total_size)
                if len(buf) != expected_len:
                    raise IOError(f'Incomplete chunk {start}-{end}: got {len(buf)}/{expected_len} bytes')
                with file_lock:
                    out_file.seek(start)
                    out_file.write(buf)
                    written_bytes += len(buf)
                return expected_len
            except (_DownloadCancelled, _PeerAborted):
                if attempt_bytes:
                    _add_progress(-attempt_bytes, total_size)
                raise
            except Exception as e:
                if attempt_bytes:
                    _add_progress(-attempt_bytes, total_size)
                if _http_status_code(e) in (403, 410):
                    _record_error(e)
                    stop_event.set()
                    raise
                last_err = e

        final_err = last_err if last_err is not None else IOError(f'Chunk {start}-{end} failed')
        _record_error(final_err)
        stop_event.set()
        raise final_err

    out_file = open(filepath, 'wb')
    try:
        out_file.truncate(total_size)
        worker_count = max(1, min(int(max_workers or 4), len(ranges)))
        pool_err: Exception | None = None
        with concurrent.futures.ThreadPoolExecutor(max_workers=worker_count) as pool:
            futures = [pool.submit(_fetch_chunk, s, e, n, out_file) for (s, e, n) in ranges]
            for fut in concurrent.futures.as_completed(futures):
                try:
                    fut.result()
                except (_PeerAborted, concurrent.futures.CancelledError):
                    stop_event.set()
                    for f in futures:
                        f.cancel()
                except _DownloadCancelled as exc:
                    stop_event.set()
                    for f in futures:
                        f.cancel()
                    if pool_err is None:
                        pool_err = exc
                except Exception as exc:
                    _record_error(exc)
                    stop_event.set()
                    for f in futures:
                        f.cancel()
                    if pool_err is None:
                        pool_err = exc
        # Все воркеры завершены; выбираем истинную причину отказа без гонки с прерванными потоками
        if cancel_check():
            raise _DownloadCancelled('Cancelled by client')
        with error_lock:
            recorded = first_error
        if recorded is not None:
            raise recorded
        if pool_err is not None:
            raise pool_err
        out_file.flush()
        out_file.close()
        out_file = None

        if written_bytes != total_size or os.path.getsize(filepath) != total_size:
            raise IOError(f'Size mismatch: wrote {written_bytes}/{total_size} bytes')

        _add_progress(0, total_size, force=True)
        return total_size
    except Exception:
        stop_event.set()
        if out_file is not None:
            try:
                out_file.close()
            except Exception:
                pass
        try:
            if os.path.exists(filepath):
                os.remove(filepath)
        except OSError:
            pass
        raise
    finally:
        if out_file is not None:
            try:
                out_file.close()
            except Exception:
                pass
        with sessions_lock:
            for s in sessions:
                try:
                    s.close()
                except Exception:
                    pass


def _measure_local_gain(
    filepath: str,
    fallback_gain_db: float | None = None,
    wait_stable: bool = False,
) -> tuple[float, bool]:
    gain_db, measured = measure_local_gain_db(filepath, fallback_gain_db=None, wait_stable=wait_stable)
    if measured and gain_db is not None and math.isfinite(gain_db):
        return float(gain_db), True
    if fallback_gain_db is not None:
        try:
            fb = float(fallback_gain_db)
            if math.isfinite(fb):
                return fb, True
        except (TypeError, ValueError):
            pass
    return 0.0, False


def _measure_local_gain_db(filepath: str, fallback_gain_db: float = 0.0) -> float:
    return _measure_local_gain(filepath, fallback_gain_db=fallback_gain_db)[0]


def sc_stream(request, ctx):
    global _sc_rejected_catalog_hint
    _check_playback(ctx)
    # Используем уже найденную публичную настройку только в рамках текущего запроса.
    previous = getattr(thread_local, 'sc_catalog_hint', None)
    hint = request.get('catalogClientId') if NATIVE_CLIENT else None
    if _sc_client_id or not isinstance(hint, str) or not re.fullmatch(r'[A-Za-z0-9]{20,128}', hint):
        hint = None
    thread_local.sc_catalog_hint = hint
    try:
        stream = _soundcloud.get_authorized_stream(request.get('trackId'), request.get('token'), ctx.is_cancelled)
        if not ctx.is_cancelled():
            if os.environ.get('GOYMUSIC_NATIVE_STREAM_CACHE') == '1':
                stream['streamExpires'] = _stream_expiry(stream['url'], 210)
            stream['url'] = _stream_proxy().register_soundcloud(stream['url'], stream['isHls'])
    except ScUnauthorizedError:
        if hint:
            _sc_rejected_catalog_hint = hint
        reply = {'status': 'unauthorized'}
    except ScAccessError as error:
        if hint and error.status == 403:
            _sc_rejected_catalog_hint = hint
        reply = {'status': 'error', 'message': f'HTTP {error.status}'}
    except ScStreamUnavailableError as error:
        reply = {'status': 'error', 'message': str(error)}
    except Exception:
        reply = {'status': 'error', 'message': 'SoundCloud request failed'}
    else:
        reply = {'status': 'ok', **stream}
    finally:
        thread_local.sc_catalog_hint = previous
    _check_playback(ctx)
    ctx.emit(reply)


def get_preview_url(request, ctx):
    call_id = ctx.call_id
    url = request.get('url', '')
    try:
        yt_vid = _extract_youtube_video_id(url)
        if yt_vid:
            try:
                stream_url, loudness, details = _resolve_youtube_audio_stream(yt_vid)
                if stream_url:
                    det = details if isinstance(details, dict) else {}
                    if not det:
                        try:
                            song = get_api().get_song(yt_vid) or {}
                            det = song.get('videoDetails') or {}
                            if loudness is None:
                                loudness = extract_loudness(song)
                        except Exception:
                            det = {}
                    thumbs = ((det.get('thumbnail') or {}).get('thumbnails') or [])
                    thumb_url = thumbs[-1].get('url', '') if thumbs else ''
                    try:
                        duration = int(det['lengthSeconds']) if det.get('lengthSeconds') else None
                    except (TypeError, ValueError):
                        duration = None
                    safe_print({
                        'status': 'ok',
                        'streamUrl': _stream_proxy().register(stream_url),
                        'loudness': loudness,
                        'title': det.get('title', ''),
                        'artist': det.get('author', ''),
                        'duration': duration,
                        'thumbUrl': thumb_url,
                        'callId': call_id,
                    })
                    return
            except Exception as e:
                print(f"[warn] get_preview_url fast path failed for {yt_vid}: {e}", file=sys.stderr)

        # SoundCloud и прочие домены (а также фолбэк при отказе быстрого пути YouTube)
        is_sc = bool(url and 'soundcloud.com' in url)
        sc_token = (request.get('token') or '').strip() if is_sc else ''

        if is_sc:
            direct = _soundcloud.resolve_stream(url, oauth_token=sc_token or None)
            if direct and direct.get('streamUrl'):
                print(
                    f"[debug] get_preview_url (sc api-v2): url={url[:60]} proto={direct.get('protocol')} "
                    f"preset={direct.get('preset')} hls={direct.get('isHls')} stream={direct['streamUrl'][:120]}",
                    file=sys.stderr,
                )
                sc_is_hls = bool(direct.get('isHls'))
                sc_url = direct['streamUrl'] if sc_is_hls else _stream_proxy().register(direct['streamUrl'])
                safe_print({
                    'status': 'ok',
                    'streamUrl': sc_url,
                    'isHls': sc_is_hls,
                    'loudness': None,
                    'title': direct.get('title', ''),
                    'artist': direct.get('artist', ''),
                    'duration': direct.get('duration'),
                    'thumbUrl': direct.get('thumbUrl', ''),
                    'callId': call_id,
                })
                return

        ydl_opts = {
            'format': (
                'bestaudio[protocol=https][ext!=m3u8]'
                '/bestaudio[protocol=http][ext!=m3u8]'
                '/bestaudio[ext=m4a]'
                '/bestaudio[protocol^=http]'
                '/bestaudio'
            ),
            'quiet': True,
            'no_warnings': True,
            'user_agent': _CHROME_UA,
            **_yt_dlp_js_runtime_opts(),
        }
        if is_sc:
            cid = get_sc_client_id() or ''
            ydl_opts['http_headers'] = {
                'Referer': 'https://soundcloud.com/',
                'Origin': 'https://soundcloud.com',
                'Accept': '*/*',
                'client_id': cid,
            }

        with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
            info = ydl.extract_info(url, download=False)

        stream_url = info.get('url', '')
        protocol = info.get('protocol', '')
        ext = info.get('ext', '')
        is_hls = False

        if not stream_url or 'm3u8' in stream_url or protocol in ('m3u8', 'm3u8_native'):
            # Сначала ищем progressive HTTP-формат; если трек HLS-only (SoundCloud 2026+),
            # отдаем лучший HLS m3u8 (предпочитая m4a/aac) для воспроизведения через hls.js.
            formats = info.get('formats') or []
            prog_url = ''
            prog_proto = ''
            prog_ext = ''
            for fmt in reversed(formats):
                p = fmt.get('protocol', '')
                u = fmt.get('url', '')
                if u and p in ('https', 'http') and 'm3u8' not in u:
                    prog_url = u
                    prog_proto = p
                    prog_ext = fmt.get('ext', '')
                    break
            if prog_url:
                stream_url = prog_url
                protocol = prog_proto
                ext = prog_ext
                is_hls = False
            else:
                hls_candidates = []
                for idx, fmt in enumerate(formats):
                    u = fmt.get('url', '')
                    p = fmt.get('protocol', '')
                    if not u:
                        continue
                    if p in ('m3u8', 'm3u8_native') or 'm3u8' in u:
                        fext = (fmt.get('ext') or '').lower()
                        fid = (fmt.get('format_id') or '').lower()
                        abr = float(fmt.get('abr') or fmt.get('tbr') or 0)
                        # fMP4 AAC (m4a) надежнее всего играет в Chromium MSE через hls.js
                        codec_rank = 0 if (fext in ('m4a', 'mp4') or 'aac' in fid) else (1 if fext == 'mp3' else 2)
                        hls_candidates.append(((codec_rank, -abr, -idx), u, p, fext))
                if hls_candidates:
                    hls_candidates.sort(key=lambda item: item[0])
                    _, stream_url, protocol, ext = hls_candidates[0]
                    is_hls = True
                elif stream_url:
                    is_hls = True

        if stream_url and 'Policy=' in stream_url and '?' not in stream_url:
            parsed = urlparse(stream_url)
            path = parsed.path
            idx = path.find('Policy=')
            if idx >= 0:
                new_path = path[:idx]
                new_query = path[idx:]
                stream_url = urlunparse((parsed.scheme, parsed.netloc, new_path, parsed.params, new_query, parsed.fragment))

        print(f"[debug] get_preview_url: url={url[:60]} proto={protocol} ext={ext} hls={is_hls} stream={stream_url[:120] if stream_url else 'NONE'}", file=sys.stderr)

        if not stream_url:
            safe_print({'status': 'error', 'message': 'No playable stream found', 'callId': call_id})
            return

        thumbs = info.get('thumbnails') or []
        thumb_url = thumbs[-1].get('url', '') if thumbs else ''

        safe_print({
            'status': 'ok',
            'streamUrl': stream_url if is_hls else _stream_proxy().register(stream_url),
            'isHls': is_hls,
            'loudness': None,
            'title': info.get('title', ''),
            'artist': info.get('uploader') or info.get('artist', ''),
            'duration': info.get('duration'),
            'thumbUrl': thumb_url,
            'callId': call_id,
        })
    except Exception as e:
        print(f"[error] get_preview_url: {e}", file=sys.stderr)
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def download_track(request, ctx):
    call_id = ctx.call_id
    url = request.get('url', '')
    video_id = request.get('videoId', '')
    songs_path = request.get('songsPath', '')
    os.makedirs(songs_path, exist_ok=True)

    def progress_hook(d):
        if d['status'] == 'downloading':
            p = d.get('_percent_str', '0%').replace('\x1b[0;32m', '').replace('\x1b[0m', '').strip()
            speed = d.get('_speed_str', 'unknown speed')
            eta = d.get('_eta_str', 'unknown ETA')
            safe_print({
                'event': 'download_progress',
                'callId': call_id,
                'status': f"Downloading: {p} ({speed}, ETA: {eta})",
                'progress': p
            })
        elif d['status'] == 'finished':
            safe_print({
                'event': 'download_progress',
                'callId': call_id,
                'status': "Download complete, analyzing loudness...",
                'progress': '100%'
            })

    try:
        suffix = str(int(time.time() * 1000))
        yt_vid = _extract_youtube_video_id(url)
        safe_id = sanitize(video_id or yt_vid or '')

        # Для YouTube-ссылок резолвим аудио через рабочий fast-path и качаем чанками
        if yt_vid:
            try:
                stream_url, fast_loudness, _ = _resolve_youtube_audio_stream(yt_vid)
                if _is_task_cancelled(call_id, ctx.is_cancelled):
                    raise _DownloadCancelled('Cancelled by client')
                if stream_url:
                    headers = _yt_download_headers()
                    ext = _infer_audio_ext(stream_url)
                    filename = f'{safe_id}_{suffix}.{ext}'
                    filepath = os.path.join(songs_path, filename)
                    try:
                        _download_googlevideo_chunked(
                            stream_url, filepath, headers, call_id, ctx.is_cancelled
                        )
                    except _DownloadCancelled:
                        raise
                    except Exception as dl_err:
                        if _http_status_code(dl_err) in (403, 410):
                            with _ptf_pot_lock:
                                _ptf_pot_cache.pop(yt_vid, None)
                            fresh_url, fresh_loudness, _ = _resolve_youtube_audio_stream(yt_vid)
                            if not fresh_url:
                                raise
                            if fresh_loudness is not None:
                                fast_loudness = fresh_loudness
                            ext = _infer_audio_ext(fresh_url)
                            filename = f'{safe_id}_{suffix}.{ext}'
                            filepath = os.path.join(songs_path, filename)
                            _download_googlevideo_chunked(
                                fresh_url, filepath, headers, call_id, ctx.is_cancelled
                            )
                        else:
                            raise

                    safe_print({
                        'event': 'download_progress',
                        'callId': call_id,
                        'status': "Download complete, analyzing loudness...",
                        'progress': '100%',
                    })
                    gain_db, gain_measured = _measure_local_gain(filepath, fallback_gain_db=fast_loudness)
                    safe_print({
                        'status': 'ok',
                        'filename': filename,
                        'gainDb': gain_db,
                        'gainMeasured': gain_measured,
                        'callId': call_id,
                    })
                    return
            except _DownloadCancelled as e:
                safe_print({'status': 'error', 'message': str(e), 'callId': call_id})
                return
            except Exception as e:
                if _is_task_cancelled(call_id, ctx.is_cancelled):
                    safe_print({'status': 'error', 'message': 'Cancelled by client', 'callId': call_id})
                    return
                print(f"[warn] download_track fast path failed for {yt_vid}, falling back to yt-dlp: {e}", file=sys.stderr)

        is_sc = url and 'soundcloud.com' in url
        sc_token = (request.get('token') or '').strip()
        output_template = os.path.join(songs_path, f"{safe_id.replace('%', '%%')}_{suffix}.%(ext)s")

        ydl_opts = {
            'format': 'bestaudio/best',
            'quiet': True,
            'no_warnings': True,
            'noprogress': True,
            'outtmpl': output_template,
            'noplaylist': True,
            'progress_hooks': [progress_hook],
            'ffmpeg_location': get_ffmpeg_exe(),
            **_yt_dlp_js_runtime_opts(),
        }
        if is_sc:
            sc_headers = {
                'Referer': 'https://soundcloud.com/',
                'Origin': 'https://soundcloud.com',
            }
            if sc_token:
                sc_headers['Authorization'] = f'OAuth {sc_token}'
            ydl_opts['http_headers'] = sc_headers

        with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
            info = ydl.extract_info(url, download=True)
            ext = info.get('ext') or 'webm'

        filename = f'{safe_id}_{suffix}.{ext}'
        filepath = os.path.join(songs_path, filename)

        if not os.path.exists(filepath):
            for f in os.listdir(songs_path):
                if f.startswith(safe_id + '_' + suffix + '.'):
                    filename = f
                    filepath = os.path.join(songs_path, f)
                    break

        gain_db, gain_measured = _measure_local_gain(filepath, wait_stable=True)
        safe_print({
            'status': 'ok',
            'filename': filename,
            'gainDb': gain_db,
            'gainMeasured': gain_measured,
            'callId': call_id,
        })
    except Exception as e:
        print(f"[error] download_track: {e}", file=sys.stderr)
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def download_direct(request, ctx):
    call_id = ctx.call_id
    stream_url = request.get('streamUrl', '')
    raw_video_id = request.get('videoId', '')
    songs_path = request.get('songsPath', '')
    os.makedirs(songs_path, exist_ok=True)

    video_id_sanitized = sanitize(raw_video_id)
    suffix = str(int(time.time() * 1000))
    output_template = os.path.join(songs_path, f"dl_direct_{video_id_sanitized.replace('%', '%%')}_{suffix}.%(ext)s")

    download_url = (
        request.get('url', '')
        or (raw_video_id if any(x in raw_video_id for x in ['soundcloud.com', 'youtube.com', 'youtu.be']) else None)
        or stream_url
    )
    sc_token = (request.get('token') or '').strip()
    is_sc = bool(download_url and 'soundcloud.com' in download_url)
    is_googlevideo = bool(download_url and 'googlevideo.com' in download_url)
    is_yt_api = bool(download_url and 'youtube.com/api' in download_url)
    is_yandex_direct = bool(download_url and ('yandex.net' in download_url or 'storage.yandex' in download_url))
    yt_vid = (
        raw_video_id
        if _is_youtube_video_id(raw_video_id)
        else _extract_youtube_video_id(request.get('url', ''))
    )

    # Для googlevideo.com качаем параллельными range-чанками с Chrome UA
    if is_googlevideo:
        try:
            headers = _yt_download_headers()
            ext = _infer_audio_ext(download_url)
            filepath = os.path.join(songs_path, f'dl_direct_{video_id_sanitized}_{suffix}.{ext}')

            try:
                _download_googlevideo_chunked(
                    download_url, filepath, headers, call_id, ctx.is_cancelled
                )
            except _DownloadCancelled:
                raise
            except Exception as dl_err:
                if _http_status_code(dl_err) in (403, 410) and yt_vid:
                    print(f"[warn] download_direct 403/410 for {yt_vid}, re-resolving stream URL", file=sys.stderr)
                    with _ptf_pot_lock:
                        _ptf_pot_cache.pop(yt_vid, None)
                    fresh_url, _, _ = _resolve_youtube_audio_stream(yt_vid)
                    if not fresh_url:
                        raise
                    ext = _infer_audio_ext(fresh_url)
                    filepath = os.path.join(songs_path, f'dl_direct_{video_id_sanitized}_{suffix}.{ext}')
                    _download_googlevideo_chunked(
                        fresh_url, filepath, headers, call_id, ctx.is_cancelled
                    )
                else:
                    raise

            safe_print({
                'event': 'download_progress',
                'callId': call_id,
                'status': "Download complete, analyzing loudness...",
                'progress': '100%',
            })
            gain_db, gain_measured = _measure_local_gain(filepath)
            safe_print({
                'status': 'ok',
                'filename': os.path.basename(filepath),
                'gainDb': gain_db,
                'gainMeasured': gain_measured,
                'callId': call_id,
            })
            return
        except _DownloadCancelled as e:
            safe_print({'status': 'error', 'message': str(e), 'callId': call_id})
            return
        except Exception as e:
            if _is_task_cancelled(call_id, ctx.is_cancelled):
                safe_print({'status': 'error', 'message': 'Cancelled by client', 'callId': call_id})
                return
            print(f"[error] download_direct chunked failed for {video_id_sanitized}: {e}", file=sys.stderr)

    elif is_yt_api or is_yandex_direct:
        filepath = ''
        try:
            headers = {'User-Agent': _CHROME_UA} if is_yandex_direct else _yt_download_headers()
            ext = 'mp3' if is_yandex_direct else _infer_audio_ext(download_url)
            filepath = os.path.join(songs_path, f'dl_direct_{video_id_sanitized}_{suffix}.{ext}')
            downloaded = 0
            start_mono = time.monotonic()
            last_emit = start_mono

            with requests.get(download_url, stream=True, headers=headers, timeout=120) as r:
                r.raise_for_status()
                total = r.headers.get('Content-Length')
                total_size = int(total) if total and str(total).isdigit() else 0

                with open(filepath, 'wb') as f:
                    for chunk in r.iter_content(chunk_size=262144):
                        if _is_task_cancelled(call_id, ctx.is_cancelled):
                            raise _DownloadCancelled("Cancelled by client")
                        if not chunk:
                            continue
                        f.write(chunk)
                        downloaded += len(chunk)
                        now = time.monotonic()
                        if now - last_emit >= 0.15:
                            last_emit = now
                            mb_done = downloaded / (1024 * 1024)
                            speed_mb = mb_done / max(now - start_mono, 0.001)
                            if total_size > 0:
                                mb_total = total_size / (1024 * 1024)
                                pct = max(0.0, min(100.0, (downloaded / total_size) * 100.0))
                                status = f'{mb_done:.1f} / {mb_total:.1f} MB ({speed_mb:.1f} MB/s)'
                                progress_str = f'{pct:.1f}%'
                            else:
                                status = f'{mb_done:.1f} MB ({speed_mb:.1f} MB/s)'
                                progress_str = None
                            safe_print({
                                'event': 'download_progress',
                                'callId': call_id,
                                'status': status,
                                'downloadedBytes': downloaded,
                                'totalBytes': total_size,
                                'progress': progress_str,
                            })

            safe_print({'event': 'download_progress', 'callId': call_id, 'status': "Download complete, analyzing loudness...", 'progress': '100%'})
            gain_db, gain_measured = _measure_local_gain(filepath)
            safe_print({
                'status': 'ok',
                'filename': os.path.basename(filepath),
                'gainDb': gain_db,
                'gainMeasured': gain_measured,
                'callId': call_id,
            })
            return
        except _DownloadCancelled as e:
            try:
                if filepath and os.path.exists(filepath):
                    os.remove(filepath)
            except OSError:
                pass
            safe_print({'status': 'error', 'message': str(e), 'callId': call_id})
            return
        except Exception as e:
            try:
                if filepath and os.path.exists(filepath):
                    os.remove(filepath)
            except OSError:
                pass
            if _is_task_cancelled(call_id, ctx.is_cancelled):
                safe_print({'status': 'error', 'message': 'Cancelled by client', 'callId': call_id})
                return
            print(f"[error] download_direct requests failed for {video_id_sanitized}: {e}", file=sys.stderr)

    ydl_opts = {
        'format': 'bestaudio/best', 'quiet': True, 'no_warnings': True, 'noprogress': True,
        'outtmpl': output_template, 'noplaylist': True,
        'ffmpeg_location': get_ffmpeg_exe(),
        **_yt_dlp_js_runtime_opts(),
    }
    if is_sc:
        sc_headers = {'Referer': 'https://soundcloud.com/', 'Origin': 'https://soundcloud.com', 'User-Agent': _CHROME_UA}
        if sc_token:
            sc_headers['Authorization'] = f'OAuth {sc_token}'
        ydl_opts['http_headers'] = sc_headers

    def progress_hook(d):
        if d['status'] == 'downloading':
            p = d.get('_percent_str', '0%').replace('\x1b[0;32m', '').replace('\x1b[0m', '').strip()
            safe_print({'event': 'download_progress', 'callId': call_id, 'status': f"Downloading: {p}", 'progress': p})
        elif d['status'] == 'finished':
            safe_print({'event': 'download_progress', 'callId': call_id, 'status': "Download complete, analyzing loudness...", 'progress': '100%'})

    ydl_opts['progress_hooks'] = [progress_hook]

    try:
        ytdlp_target = f'https://www.youtube.com/watch?v={yt_vid}' if (is_googlevideo and yt_vid) else (download_url if download_url else stream_url)
        with _yt_dlp().YoutubeDL(ydl_opts) as ydl:
            ydl.extract_info(ytdlp_target, download=True)

        filename = ""
        filepath = ""
        for f in os.listdir(songs_path):
            if f.startswith(f'dl_direct_{video_id_sanitized}_{suffix}.'):
                filename = f
                filepath = os.path.join(songs_path, f)
                break

        if not filename or not os.path.exists(filepath):
            raise FileNotFoundError('Downloaded audio file not found')

        gain_db, gain_measured = _measure_local_gain(filepath)
        safe_print({
            'status': 'ok',
            'filename': filename,
            'gainDb': gain_db,
            'gainMeasured': gain_measured,
            'callId': call_id,
        })
    except Exception as e:
        print(f"[error] download_direct: {e}", file=sys.stderr)
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def yandex_auth_start(request, ctx):
    call_id = ctx.call_id
    # OAuth Device Flow, шаг 1: код устройства + ссылка для подтверждения.
    # Прямой HTTP вместо yandex_music (request_device_code отсутствует в 2.2.0).
    try:
        import string as _string
        device_id = ''.join(random.choice(_string.ascii_letters + _string.digits) for _ in range(10))
        resp = requests.post(
            'https://oauth.yandex.ru/device/code',
            data={
                'client_id': '23cabbbdc6cd418abb4b39c32c41195d',
                'device_id': device_id,
                'device_name': 'GoyMusic',
            },
            timeout=15,
        )
        data = resp.json()
        safe_print({
            'status': 'ok',
            'deviceCode': data.get('device_code'),
            'userCode': data.get('user_code'),
            'verificationUrl': data.get('verification_url'),
            'expiresIn': data.get('expires_in'),
            'interval': data.get('interval'),
            'callId': call_id,
        })
    except Exception as e:
        print(f"[error] yandex_auth_start: {e}", file=sys.stderr)
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def yandex_auth_poll(request, ctx):
    call_id = ctx.call_id
    # Шаг 2: однократный опрос -- фронт вызывает по таймеру раз в code.interval.
    # Прямой HTTP вместо yandex_music (poll_device_token отсутствует в 2.2.0).
    device_code = request.get('deviceCode', '')
    try:
        resp = requests.post(
            'https://oauth.yandex.ru/token',
            data={
                'grant_type': 'device_code',
                'code': device_code,
                'client_id': '23cabbbdc6cd418abb4b39c32c41195d',
                'client_secret': '53bc75238f0c4d08a118e51fe9203300',
            },
            timeout=15,
        )
        data = resp.json()
        token = data.get('access_token')
        if token:
            with _yandex_lock:
                with open(YANDEX_FILE, 'w', encoding='utf-8') as f:
                    json.dump({'token': token}, f)
            client = get_yandex_client(force=True)
            login = ''
            if client and client.me and client.me.account:
                login = client.me.account.display_name or client.me.account.login or ''
            safe_print({'status': 'ok', 'login': login, 'callId': call_id})
        elif data.get('error') in ('authorization_pending', 'slow_down'):
            safe_print({'status': 'pending', 'callId': call_id})
        else:
            safe_print({
                'status': 'error',
                'message': data.get('error_description') or data.get('error') or 'unknown error',
                'callId': call_id,
            })
    except Exception as e:
        print(f"[error] yandex_auth_poll: {e}", file=sys.stderr)
        safe_print({'status': 'error', 'message': str(e), 'callId': call_id})


def yandex_auth_status(request, ctx):
    call_id = ctx.call_id
    try:
        client = get_yandex_client()
        if not client:
            safe_print({'status': 'ok', 'connected': False, 'callId': call_id})
        else:
            login = ''
            account = getattr(getattr(client, 'me', None), 'account', None)
            if account:
                login = account.display_name or account.login or ''
            uid = getattr(account, 'uid', None)
            response = {'status': 'ok', 'connected': True, 'login': login, 'callId': call_id}
            if uid is not None:
                response['id'] = str(uid)
            safe_print(response)
    except Exception as e:
        print(f"[error] yandex_auth_status: {e}", file=sys.stderr)
        safe_print({'status': 'ok', 'connected': False, 'callId': call_id})


def yandex_logout(request, ctx):
    global _yandex_client
    if NATIVE_CLIENT or os.environ.get('GOYMUSIC_NATIVE_YANDEX_FILE'):
        return yandex_native_reload({'token': ''}, ctx)
    call_id = ctx.call_id
    if os.path.exists(YANDEX_FILE):
        os.remove(YANDEX_FILE)
    _yandex_client = None
    safe_print({'status': 'ok', 'callId': call_id})


def _yandex_stream_url_cmd(request, ctx):
    if not _stream_proxy().is_enabled():
        yandex.yandex_stream_url(request, ctx)
        return

    def _wrap_write(message):
        if isinstance(message, dict) and message.get('status') == 'ok' and message.get('url'):
            message = dict(message)
            message['url'] = _stream_proxy().register(message['url'])
        ctx.write(message)

    wrapped = CommandContext(
        ctx.call_id, _wrap_write, ctx.get_api, ctx.get_yandex_client, ctx.is_cancelled
    )
    yandex.yandex_stream_url(request, wrapped)


_soundcloud = SoundCloudCommands(_sc_api_get, _sc_headers, get_sc_client_id)

def _import_electron_data(request, ctx):
    # Нативный клиент выполняет импорт в отдельном процессе. Не держим SQLite в основном API.
    from electron_sync import import_electron_data
    return import_electron_data(request, ctx)


# The wire protocol is explicit: only these names are callable from the renderer.
COMMANDS = {
    'ping': ping,
    'check_auth': check_auth,
    'load_auth': load_auth,
    'logout': logout,
    'native_logout': native_logout,
    'set_po_token': set_po_token,
    'get_stream_url': get_stream_url,
    'clear_native_streams': _clear_native_streams,
    'get_comments': get_comments,
    'search_alternatives': search_alternatives,
    'get_soundcloud_album': get_soundcloud_album,
    'sc_client_id': sc_client_id,
    'sc_like_nodriver': sc_like_nodriver,
    'sc_setup_profile': sc_setup_profile,
    'get_preview_url': get_preview_url,
    'download_track': download_track,
    'download_direct': download_direct,
    'yandex_auth_start': yandex_auth_start,
    'yandex_auth_poll': yandex_auth_poll,
    'yandex_auth_status': yandex_auth_status,
    'yandex_native_reload': yandex_native_reload,
    'yandex_logout': yandex_logout,
    'get_search_suggestions': catalog.get_search_suggestions,
    'search': catalog.search,
    'search_more': catalog.search_more,
    'get_artist': catalog.get_artist,
    'get_artist_songs': catalog.get_artist_songs,
    'get_track_info': catalog.get_track_info,
    'get_album': catalog.get_album,
    'get_home': discovery.get_home,
    'get_home_sections': discovery.get_home_sections,
    'get_explore_releases': discovery.get_explore_releases,
    'get_mixed_for_you': discovery.get_mixed_for_you,
    'get_queue_recommendations': discovery.get_queue_recommendations,
    'get_song_related': discovery.get_song_related,
    'get_playlists': library.get_playlists,
    'get_liked_songs': library.get_liked_songs,
    'get_library_confirmed_likes': library.get_library_confirmed_likes,
    'get_continuation': library.get_continuation,
    'get_playlist_tracks': library.get_playlist_tracks,
    'get_library': library.get_library,
    'shuffle_library_songs': library.shuffle_library_songs,
    'subscribe_artist': library.subscribe_artist,
    'unsubscribe_artist': library.unsubscribe_artist,
    'get_user_info': library.get_user_info,
    'rate_song': library.rate_song,
    'rate_playlist': library.rate_playlist,
    'create_playlist': library.create_playlist,
    'delete_playlist': library.delete_playlist,
    'edit_playlist': library.edit_playlist,
    'add_playlist_items': library.add_playlist_items,
    'remove_playlist_items': library.remove_playlist_items,
    'send_feedback': library.send_feedback,
    'add_history_item': history.add_history_item,
    'send_playback': partial(history.send_playback, stats=_yt_stats),
    'send_watchtime': partial(history.send_watchtime, stats=_yt_stats),
    'get_lyrics': lyrics.get_lyrics,
    'measure_loudness': local_media.measure_loudness,
    'analyze_file': local_media.analyze_file,
    'yandex_import_streaming': imports.yandex_import_streaming,
    'spotify_import_streaming': imports.spotify_import_streaming,
    'get_soundcloud_artist': _soundcloud.get_soundcloud_artist,
    'search_soundcloud_extra': _soundcloud.search_soundcloud_extra,
    'sc_me': _soundcloud.sc_me,
    'sc_stream': sc_stream,
    'sc_liked_ids': _soundcloud.sc_liked_ids,
    'sc_liked_tracks': _soundcloud.sc_liked_tracks,
    'sc_liked_meta': _soundcloud.sc_liked_meta,
    'sc_wave_stations': _soundcloud.sc_wave_stations,
    'sc_station_tracks': _soundcloud.sc_station_tracks,
    'sc_recommendations': _soundcloud.sc_recommendations,
    'get_soundcloud_playlist': _soundcloud.get_soundcloud_playlist,
    'resolve_sc_track': _soundcloud.resolve_sc_track,
    'yandex_liked_tracks': yandex.yandex_liked_tracks,
    'yandex_set_liked': yandex.yandex_set_liked,
    'yandex_liked_albums': yandex.yandex_liked_albums,
    'yandex_liked_artists': yandex.yandex_liked_artists,
    'yandex_wave_stations': yandex.yandex_wave_stations,
    'yandex_wave_tracks': yandex.yandex_wave_tracks,
    'yandex_recommendations': yandex.yandex_recommendations,
    'yandex_new_releases': yandex.yandex_new_releases,
    'yandex_home_genres': yandex.yandex_home_genres,
    'yandex_genre_stations': yandex.yandex_genre_stations,
    'yandex_new_playlists': yandex.yandex_new_playlists,
    'yandex_album_tracks': yandex.yandex_album_tracks,
    'yandex_album_like': yandex.yandex_album_like,
    'yandex_play_audio': yandex.yandex_play_audio,
    'yandex_rotor_feedback': yandex.yandex_rotor_feedback,
    'yandex_stream_url': _yandex_stream_url_cmd,
    'yandex_artist': yandex.yandex_artist,
    'yandex_playlists': yandex.yandex_playlists,
    'yandex_playlist_tracks': yandex.yandex_playlist_tracks,
    'yandex_search': yandex.yandex_search,
    'import_electron_data': _import_electron_data,
}


def sc_catalog_bootstrap(request, ctx):
    if ctx.is_cancelled():
        return
    quiet = getattr(thread_local, 'quiet_sc_client_id', False)
    thread_local.quiet_sc_client_id = True
    try:
        client_id = get_sc_client_id(force=request.get('force') is True)
    except Exception:
        client_id = None
    finally:
        thread_local.quiet_sc_client_id = quiet

    if ctx.is_cancelled():
        return
    if not client_id:
        ctx.emit({'status': 'error', 'message': 'SoundCloud client ID unavailable'})
    else:
        ctx.emit({'status': 'ok', 'scClientId': client_id})


if NATIVE_CLIENT:
    COMMANDS['sc_catalog_bootstrap'] = sc_catalog_bootstrap


_LARGE_PAYLOAD_COMMANDS = frozenset({
    'get_liked_songs',
    'get_library_confirmed_likes',
    'get_home',
    'get_home_sections',
    'get_library',
})


def _register_call(call_id):
    if not call_id:
        return None
    event = threading.Event()
    with tasks_lock:
        active_tasks[call_id] = event
    return event


def _unregister_call(call_id, event):
    with tasks_lock:
        if active_tasks.get(call_id) is event:
            del active_tasks[call_id]
        return event is not None and event.is_set()


def _dispatch_request(request):
    if request.get('command') == 'cancel':
        handle_request(request)
        return
    call_id = request.get('callId')
    event = _register_call(call_id)
    try:
        threading.Thread(target=handle_request, args=(request, event), daemon=True).start()
    except BaseException:
        if event is not None:
            _unregister_call(call_id, event)
        raise


def handle_request(request, cancel_event=None):
    command = request.get('command')
    call_id = request.get('callId')
    if command == 'cancel':
        with tasks_lock:
            if call_id in active_tasks:
                print(f"Setting cancel flag for task {call_id}", file=sys.stderr)
                active_tasks[call_id].set()
        return

    playback = command in ('get_stream_url', 'sc_stream', 'yandex_stream_url') and request.get('playback') is True
    if playback:
        thread_local.playback_id = call_id
        thread_local.playback_replied = False
    if call_id:
        thread_local.call_id = call_id
        if cancel_event is None:
            cancel_event = _register_call(call_id)

    def _call_is_cancelled():
        if cancel_event is not None and cancel_event.is_set():
            return True
        return is_cancelled()

    try:
        handler = COMMANDS.get(command) if isinstance(command, str) else None
        if playback and _call_is_cancelled():
            return
        if handler is None:
            safe_print({'status': 'error', 'message': f'Unknown command: {command}', 'callId': call_id})
        else:
            context = CommandContext(call_id, safe_print, get_api, get_yandex_client, _call_is_cancelled)
            handler(request, context)
    except _PlaybackCancelled:
        pass
    except Exception as e:
        if not _call_is_cancelled():
            traceback.print_exc()
            safe_print({'status': 'error', 'message': str(e), 'callId': call_id})
    finally:
        if cancel_event is not None:
            cancelled = _unregister_call(call_id, cancel_event)
            if playback and cancelled and not thread_local.playback_replied:
                safe_print({'callId': call_id, 'status': 'error', 'message': 'Catalog request cancelled'})
        if playback:
            thread_local.playback_id = None
        if command in _LARGE_PAYLOAD_COMMANDS:
            gc.collect()

_WARMUP_VIDEO_ID = 'dQw4w9WgXcQ'


def _shutdown_node_helpers():
    _ptf_helper.shutdown()
    _bg_helper.shutdown()
    _ejs_helper.shutdown()


def _start_stream_warmup():
    """Фоновый прогрев base.js и botGuard-сервера при старте (аналог warmPoToken на мобилке),
    чтобы первый трек после запуска не ждал ~4с холодного старта. Оба потока daemon, чтобы
    не задерживать завершение процесса."""
    def _warm_state():
        t0 = time.time()
        try:
            _, js, js_url, _ = _pytubefix_state(_WARMUP_VIDEO_ID)
            try:
                _ejs_solve(js, js_url, 'n', '0')
            except Exception as e:
                print(f"[warn] stream warmup (ejs) failed: {e}", file=sys.stderr)
            print(f"[perf] warmup state+ejs ready in {time.time() - t0:.2f}s", file=sys.stderr)
        except Exception as e:
            print(f"[warn] stream warmup (state) failed: {e}", file=sys.stderr)

    def _warm_bg():
        t0 = time.time()
        try:
            _bg_mint(_WARMUP_VIDEO_ID)
            print(f"[perf] warmup botGuard ready in {time.time() - t0:.2f}s", file=sys.stderr)
        except Exception as e:
            print(f"[warn] stream warmup (botGuard) failed: {e}", file=sys.stderr)

    threading.Thread(target=_warm_state, daemon=True).start()
    threading.Thread(target=_warm_bg, daemon=True).start()


def main():
    print(f"Python API starting... PID: {os.getpid()}", file=sys.stderr)
    print(f"Python Version: {sys.version}", file=sys.stderr)
    print(f"Base Dir: {BASE_DIR}", file=sys.stderr)

    # Verify critical dependencies
    deps = ['ytmusicapi', 'yt_dlp', 'requests']
    missing = []
    for dep in deps:
        if importlib.util.find_spec(dep) is None:
            missing.append(dep)
    
    if missing:
        error_msg = f"Missing critical dependencies: {', '.join(missing)}"
        print(error_msg, file=sys.stderr)
        # We don't exit here to let the main loop report errors via JSON if possible
    
    try_load_auth()
    # Skip eager Node.js helper spawning (yt-dlp-ejs + botGuard, ~366 MB RSS) when
    # GOYMUSIC_LAZY_STREAM_HELPERS=1; both helpers spawn lazily on first playback.
    if os.environ.get('GOYMUSIC_LAZY_STREAM_HELPERS') != '1':
        _start_stream_warmup()
    try:
        for line in sys.stdin:
            try:
                if not line.strip(): continue
                request = json.loads(line)
                _dispatch_request(request)
            except: traceback.print_exc()
    finally:
        _shutdown_node_helpers()

if __name__ == "__main__":
    main()
