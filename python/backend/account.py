"""Account metadata and account-aware playlist formatting."""
import sys
import threading
import weakref


_account_cache = {}
_account_lock = threading.Lock()


class _AccountEntry:
    def __init__(self, client, forget):
        self.client = weakref.ref(client, forget)
        self.lock = threading.Lock()
        self.info = None


def _account_entry(api):
    identity = id(api)

    def forget(client_ref):
        with _account_lock:
            cached = _account_cache.get(identity)
            if cached is not None and cached.client is client_ref:
                del _account_cache[identity]

    with _account_lock:
        entry = _account_cache.get(identity)
        if entry is not None and entry.client() is api:
            return entry
        try:
            entry = _AccountEntry(api, forget)
        except TypeError:
            return None
        _account_cache[identity] = entry
        return entry


def fetch_account_info(get_api):
    try:
        api = get_api()
        entry = _account_entry(api)
        if entry is None:
            info = api.get_account_info()
            return info if isinstance(info, dict) else {}
        with entry.lock:
            if not entry.info:
                info = api.get_account_info()
                entry.info = info if isinstance(info, dict) else {}
            return entry.info
    except Exception as error:
        print(f"Error fetching account info: {type(error).__name__}", file=sys.stderr)
        return {}


def get_owner_id(get_api):
    return fetch_account_info(get_api).get('channelId')


def playlist_to_dict(get_api, p, skip_owner_check=False):
    try:
        p_id = p.get('playlistId') or p.get('id') or p.get('browseId')
        if not p_id:
            return None

        # Обработка автора
        author_data = p.get('author')
        author = None
        artist_names = []
        artist_ids = []

        if isinstance(author_data, list):
            author = [{'name': a.get('name'), 'id': a.get('id') or a.get('browseId')} for a in author_data]
            artist_names = [a.get('name') for a in author_data]
            artist_ids = [a.get('id') or a.get('browseId') for a in author_data]
        elif isinstance(author_data, dict):
            author = {'name': author_data.get('name'), 'id': author_data.get('id') or author_data.get('browseId')}
            artist_names = [author_data.get('name')]
            artist_ids = [author_data.get('id') or author_data.get('browseId')]
        elif isinstance(author_data, str):
            author = {'name': author_data, 'id': None}
            artist_names = [author_data]

        res_thumb = ''
        thumbs = p.get('thumbnails')
        if thumbs:
            res_thumb = thumbs[-1].get('url')

        # Определение владения и возможности добавления
        is_owned = p.get('owned', False)
        can_add = True

        # Специальные случаи
        if p_id == 'LM':
            is_owned = True
            can_add = False # В "Понравившиеся" добавляем через Like, а не через плейлист
        elif p_id.startswith('LRYR'):
            is_owned = False
            can_add = False # Рекапы нельзя редактировать

        if not skip_owner_check and not is_owned:
            account = fetch_account_info(get_api)
            my_id = account.get('channelId')
            if my_id:
                if isinstance(author, list):
                    is_owned = any(a.get('id') == my_id for a in author)
                elif isinstance(author, dict):
                    is_owned = author.get('id') == my_id
            if not is_owned:
                my_name = account.get('accountName')
                if my_name:
                    if isinstance(author, list):
                        is_owned = any(a.get('name') == my_name for a in author)
                    elif isinstance(author, dict):
                        is_owned = author.get('name') == my_name

        return {
            'id': p_id,
            'title': p.get('title'),
            'author': author,
            'artists': artist_names,
            'artistIds': artist_ids,
            'itemCount': p.get('count') or p.get('itemCount'),
            'thumbUrl': res_thumb,
            'owned': is_owned,
            'can_add': can_add and is_owned, # Можно добавлять только в свои и не-системные
            'menu_tokens': p.get('menu_tokens'),
            'isPinned': p.get('isPinned', False),
            'description': p.get('description')
        }
    except Exception:
        return None
