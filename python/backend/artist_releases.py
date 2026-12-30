"""Complete release lists for the desktop discography, independent of previews."""
from dataclasses import dataclass

from requests.exceptions import RequestException
from ytmusicapi.continuations import get_continuation_string, get_continuation_token
from ytmusicapi.exceptions import YTMusicError
from ytmusicapi.navigation import (
    SECTION_LIST, SINGLE_COLUMN_TAB, TAB_CONTENT, TWO_COLUMN_RENDERER, nav,
)
from ytmusicapi.parsers.library import parse_albums

from .formatting import album_to_dict


class ReleasePageError(ValueError):
    """A discography could not be completed."""


@dataclass(frozen=True)
class ReleasePage:
    items: list
    target: str | None = None
    legacy_token: str | None = None

    def continuation(self) -> tuple[str | None, bool]:
        markers = [item for item in self.items if isinstance(item, dict) and "continuationItemRenderer" in item]
        for marker in reversed(markers):
            token = get_continuation_token([marker])
            if isinstance(token, str) and token:
                return token, False
        if markers and not self.legacy_token:
            raise ReleasePageError("Artist discography returned an invalid continuation.")
        return self.legacy_token, True


def _renderer_page(renderer: dict, *item_fields: str) -> ReleasePage:
    for field in item_fields:
        items = renderer.get(field)
        if isinstance(items, list):
            token = nav(renderer, ["continuations", 0, "nextContinuationData", "continuation"], True)
            if renderer.get("continuations") and (not isinstance(token, str) or not token):
                raise ReleasePageError("Artist discography returned an invalid continuation.")
            return ReleasePage(items, renderer.get("targetId"), token)
    raise ReleasePageError("Artist discography page did not contain a release list.")


def _initial_page(response: dict) -> ReleasePage:
    sections = nav(response, SINGLE_COLUMN_TAB + SECTION_LIST, True)
    if sections is None:
        sections = nav(response, TWO_COLUMN_RENDERER + TAB_CONTENT + SECTION_LIST, True)
    if isinstance(sections, list):
        shelves = []
        for section in sections:
            if not isinstance(section, dict):
                continue
            shelves.append(section)
            nested = nav(section, ["itemSectionRenderer", "contents"], True)
            if isinstance(nested, list):
                shelves.extend(item for item in nested if isinstance(item, dict))
        for name, fields in (
            ("gridRenderer", ("items",)),
            ("musicCarouselShelfRenderer", ("contents",)),
            ("musicShelfRenderer", ("contents",)),
        ):
            for section in shelves:
                renderer = section.get(name)
                if isinstance(renderer, dict):
                    return _renderer_page(renderer, *fields)
    raise ReleasePageError("Artist discography response did not contain a release shelf.")


def _continued_page(response: dict, target: str | None) -> ReleasePage:
    grid = nav(response, ["continuationContents", "gridContinuation"], True)
    if isinstance(grid, dict):
        return _renderer_page(grid, "items", "contents")

    pages = []
    for key in ("onResponseReceivedActions", "onResponseReceivedEndpoints", "onResponseReceivedCommands"):
        actions = response.get(key)
        if not isinstance(actions, list):
            continue
        for action in actions:
            if not isinstance(action, dict):
                continue
            for command in ("appendContinuationItemsAction", "reloadContinuationItemsCommand"):
                page = action.get(command)
                if isinstance(page, dict) and isinstance(page.get("continuationItems"), list):
                    pages.append(ReleasePage(page["continuationItems"], page.get("targetId")))
    matching = [page for page in pages if target and page.target == target]
    if matching:
        pages = matching
    elif target:
        pages = [page for page in pages if not page.target]
    if len(pages) == 1:
        return pages[0]
    raise ReleasePageError("Artist discography continuation did not identify a release page.")


def _release_items(page: ReleasePage) -> list[dict]:
    candidates = [item for item in page.items if isinstance(item, dict) and "musicTwoRowItemRenderer" in item]
    if not candidates and any(
        not isinstance(item, dict) or "continuationItemRenderer" not in item
        for item in page.items
    ):
        raise ReleasePageError("Artist discography page has an unsupported release format.")
    try:
        parsed = parse_albums(candidates)
    except (KeyError, TypeError, IndexError, ValueError):
        raise ReleasePageError("Could not parse an artist discography release page.") from None
    albums = [album for raw in parsed if (album := album_to_dict(raw)) and album.get("title")]
    if candidates and not albums:
        raise ReleasePageError("Artist discography page did not contain valid releases.")
    return albums


def complete_artist_releases(api, browse_id: str, params: str | None, is_cancelled) -> list[dict]:
    body = {"browseId": browse_id}
    if params is not None:
        body["params"] = params
    albums = {}
    seen = set()

    def request(payload, query=""):
        if is_cancelled():
            raise ReleasePageError("Artist discography request was cancelled.")
        try:
            result = api._send_request("browse", payload, query) if query else api._send_request("browse", payload)
        except (RequestException, YTMusicError, ValueError):
            raise ReleasePageError("Could not load an artist discography page.") from None
        if not isinstance(result, dict):
            raise ReleasePageError("Artist discography returned an invalid page.")
        return result

    page = _initial_page(request(body))
    target = page.target
    while True:
        for album in _release_items(page):
            albums.setdefault(album["id"], album)
        token, legacy = page.continuation()
        if not token:
            return list(albums.values())
        if token in seen:
            raise ReleasePageError("Artist discography returned a repeated continuation.")
        seen.add(token)
        response = request(body, get_continuation_string(token)) if legacy else request({"continuation": token})
        page = _continued_page(response, target)
        target = target or page.target
