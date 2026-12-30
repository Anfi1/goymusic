"""Cancellation belongs to a callId, not the provider or worker thread."""
import contextlib
import io
import json
import math
import os
import tempfile
from threading import Barrier, Event, Lock, Thread
import time
import unittest
from unittest.mock import AsyncMock, MagicMock, patch
from urllib.parse import parse_qsl, urlparse

import requests

import api
from backend import local_media, lyrics, soundcloud
from backend.context import CommandContext


class TrackInfoContract(unittest.TestCase):
    def test_compact_track_info_keeps_native_fields_and_leaves_full_reply_available(self):
        from backend import catalog

        video_id = 'ABCDEF12345'
        compact_details = {
            'videoId': video_id, 'title': 'Track', 'artists': ['Lead', 'Guest'],
            'artistIds': ['UC1234567890123456789012', None], 'author': 'Uploader',
            'lengthSeconds': '123',
            'thumbnail': {'thumbnails': [{'url': 'https://images.example/large', 'width': 640}]},
        }
        thumbnails = [
            {'url': 'https://images.example/small', 'width': 120},
            {'url': 'https://images.example/large', 'width': 640, 'height': 480},
            {'url': 'http://images.example/unsafe', 'width': 1000},
            {'url': 'https://', 'width': 2000},
        ]
        for flag in ({}, {'compact': False}, {'compact': True}):
            with self.subTest(flag=flag):
                ctx = MagicMock()
                provider = ctx.get_api.return_value
                provider.get_song.return_value = {
                    'playabilityStatus': {'status': 'OK'}, 'streamingData': {'other': 'x' * 8192},
                    'videoDetails': {'videoId': video_id, 'title': 'Track', 'author': 'Uploader',
                                     'channelId': 'UC0000000000000000000000', 'viewCount': '15'},
                }
                provider.get_watch_playlist.return_value = {'tracks': [
                    {'videoId': 'zzzzzzzzzzz', 'title': 'Other track'},
                    {'videoId': video_id, 'videoType': 'MUSIC_VIDEO_TYPE_ATV', 'length': '2:03',
                     'thumbnail': thumbnails, 'artists': [
                         {'name': 'Lead', 'id': compact_details['artistIds'][0]}, {'name': 'Guest'},
                     ]},
                ]}
                with patch.object(catalog.youtube_channel, 'public_video_metadata') as public:
                    catalog.get_track_info({'videoId': video_id, **flag}, ctx)
                public.assert_not_called()
                self.assertEqual([call[0] for call in provider.method_calls], ['get_song', 'get_watch_playlist'])
                reply = ctx.emit.call_args.args[0]
                self.assertEqual(reply['status'], 'ok')
                if flag.get('compact'):
                    self.assertEqual(reply['info'], {'videoDetails': compact_details})
                else:
                    self.assertEqual(reply['info']['streamingData']['other'], 'x' * 8192)
                    self.assertEqual(reply['info']['playabilityStatus'], {'status': 'OK'})
                    details = reply['info']['videoDetails']
                    self.assertEqual(details['viewCount'], '15')
                    self.assertEqual(details['artistIds'], compact_details['artistIds'])
                    self.assertEqual(details['thumbnail'], {'thumbnails': thumbnails})

    def test_compact_track_info_preserves_public_thumbnail_without_width(self):
        from backend import catalog

        ctx = MagicMock()
        provider = ctx.get_api.return_value
        provider.get_song.return_value = {'playabilityStatus': {'status': 'ERROR'}}
        provider.get_watch_playlist.return_value = {'tracks': []}
        video_id = 'ABCDEF12345'
        public = {'title': 'Public title', 'author': 'Artist - Topic', 'channelId': 'UC1234567890123456789012',
                  'thumbnail': {'thumbnails': [{'url': 'https://images.example/public'}]}}
        with patch.object(catalog.youtube_channel, 'public_video_metadata', return_value=public) as lookup:
            catalog.get_track_info({'videoId': video_id, 'compact': True}, ctx)
        lookup.assert_called_once_with(video_id)
        self.assertEqual(ctx.emit.call_args.args[0], {'status': 'ok', 'info': {'videoDetails': {
            'videoId': video_id, 'title': 'Public title', 'artists': ['Artist'],
            'artistIds': [public['channelId']], 'author': 'Artist - Topic',
            'thumbnail': {'thumbnails': [{'url': 'https://images.example/public', 'width': 0}]},
        }}})


class YandexRatingContract(unittest.TestCase):
    def test_liked_tracks_keep_library_order_across_batches(self):
        from backend.yandex import yandex_liked_tracks
        from types import SimpleNamespace
        ctx = MagicMock()
        client = ctx.get_yandex_client.return_value
        client.me.account.uid = 42
        client.users_likes_tracks.return_value.tracks = [SimpleNamespace(id=n, timestamp=n) for n in range(503)]
        client.tracks.side_effect = lambda ids: [SimpleNamespace(id=n, title=n) for n in reversed(ids) if n != '499']
        yandex_liked_tracks({}, ctx)
        self.assertEqual([len(call.args[0]) for call in client.tracks.call_args_list], [500, 3])
        response = ctx.emit.call_args.args[0]
        self.assertIs(response['complete'], False)
        self.assertEqual(response['id'], '42')
        rows = response['results']
        self.assertEqual([(r['yandexId'], r['likedAt']) for r in rows], [(str(i), i) for i in range(503) if i != 499])

    def test_only_confirmed_empty_likes_list_is_complete(self):
        from backend.yandex import yandex_liked_tracks
        from types import SimpleNamespace
        ctx = MagicMock()
        client = ctx.get_yandex_client.return_value
        client.me.account.uid = 42
        client.users_likes_tracks.return_value = None
        yandex_liked_tracks({}, ctx)
        self.assertEqual(ctx.emit.call_args.args[0]['status'], 'error')
        client.users_likes_tracks.return_value = SimpleNamespace(tracks=[])
        yandex_liked_tracks({}, ctx)
        self.assertEqual(ctx.emit.call_args.args[0], {'status': 'ok', 'results': [], 'complete': True, 'id': '42'})

    def test_rating_requires_provider_confirmation(self):
        from backend.yandex import yandex_set_liked
        for liked in (True, False):
            for accepted in (True, False):
                with self.subTest(liked=liked, accepted=accepted):
                    ctx = MagicMock()
                    client = ctx.get_yandex_client.return_value
                    action = client.users_likes_tracks_add if liked else client.users_likes_tracks_remove
                    action.return_value = accepted
                    yandex_set_liked({'yandexId': '123', 'liked': liked}, ctx)
                    action.assert_called_once_with('123')
                    ctx.emit.assert_called_once()
                    reply = ctx.emit.call_args.args[0]
                    self.assertEqual(reply['status'], 'ok' if accepted else 'error')
                    self.assertEqual(reply.get('liked'), liked if accepted else None)


class CancellationContract(unittest.TestCase):
    def test_one_cancelled_search_does_not_suppress_concurrent_or_subsequent_replies(self):
        entered, resume = Event(), Event()

        class Catalog:
            def search(self, query, limit):
                if query == 'slow':
                    entered.set()
                    if not resume.wait(timeout=10):
                        raise TimeoutError('test search was not released')
                return [{'resultType': 'song', 'videoId': query, 'title': query}]

        def search(call_id, query):
            api.handle_request({'command': 'search', 'query': query, 'callId': call_id})

        with patch.object(api, 'get_api', return_value=Catalog()), contextlib.redirect_stdout(io.StringIO()) as out:
            worker = Thread(target=search, args=('cancelled', 'slow'))
            worker.start()
            try:
                self.assertTrue(entered.wait(timeout=10))
                api.handle_request({'command': 'cancel', 'callId': 'cancelled'})
                search('parallel', 'first')
            finally:
                resume.set()
                worker.join(timeout=10)
            self.assertFalse(worker.is_alive())
            search('cancelled', 'second')
        replies = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual([(r['callId'], r['results']['tracks'][0]['id']) for r in replies],
                         [('parallel', 'first'), ('cancelled', 'second')])


class JsonLineContract(unittest.TestCase):
    def test_utf8_surrogates_and_crlf_match_existing_json(self):
        reply = {
            'callId': 'fixture',
            'title': 'Локальная библиотека 🎧\r\ntrack\u0085\u2028\u2029',
            'broken': '\ud83d\udc00/\ud800/\udfff',
        }
        wire = io.BytesIO()
        out = io.TextIOWrapper(wire, encoding='utf-8', newline='\r\n')
        with contextlib.redirect_stdout(out):
            api.safe_print(reply)
        data = wire.getvalue()
        self.assertIn('Локальная библиотека 🎧'.encode(), data)
        self.assertIn(b'\\ud800/\\udfff', data)
        self.assertEqual(data.count(b'\n'), 1)
        self.assertTrue(data.endswith(b'\r\n'))
        self.assertEqual(json.loads(data), json.loads(json.dumps(reply)))
        self.assertEqual(len(data.decode().splitlines()), 1)
        out.detach()

    def test_legacy_codec_and_runtime_encoding_fallback_are_ascii(self):
        reply = {'callId': 'legacy', 'name': 'Café Русский 🎵'}
        wire = io.BytesIO()
        out = io.TextIOWrapper(wire, encoding='cp1251', newline='\n')
        with contextlib.redirect_stdout(out):
            api.safe_print(reply)
        self.assertTrue(wire.getvalue().isascii())
        self.assertEqual(json.loads(wire.getvalue()), reply)
        out.detach()

        class AsciiSink(io.StringIO):
            def write(self, text):
                text.encode('ascii')
                return super().write(text)

        with contextlib.redirect_stdout(AsciiSink()) as fallback:
            api.safe_print(reply)
        self.assertEqual(fallback.getvalue().count('\n'), 1)
        self.assertTrue(fallback.getvalue().isascii())
        self.assertEqual(json.loads(fallback.getvalue()), reply)

    def test_concurrent_replies_keep_one_record_per_line(self):
        workers = [Thread(target=api.safe_print, args=({'callId': i, 'title': 'Трек\n🎧'},))
                   for i in range(1, 17)]
        with contextlib.redirect_stdout(io.StringIO()) as out:
            for worker in workers:
                worker.start()
            for worker in workers:
                worker.join(timeout=5)
        self.assertTrue(all(not worker.is_alive() for worker in workers))
        replies = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual(sorted(reply['callId'] for reply in replies), list(range(1, 17)))
        self.assertTrue(all(reply['title'] == 'Трек\n🎧' for reply in replies))

    def test_playback_reply_can_pass_a_large_catalog_encode(self):
        entered, resume, delivered = Event(), Event(), Event()
        encode = api._jsonl_payload
        def delayed(data, ascii_only):
            if data['callId'] == 'library':
                entered.set()
                resume.wait(4)
            return encode(data, ascii_only)
        def playback():
            api.thread_local.playback_id = 'audio'
            api.safe_print({'callId': 'audio'})
            delivered.set()
        with patch.object(api, '_jsonl_payload', side_effect=delayed), contextlib.redirect_stdout(io.StringIO()) as out:
            library = Thread(target=api.safe_print, args=({'callId': 'library'},))
            audio = Thread(target=playback)
            library.start()
            try:
                self.assertTrue(entered.wait(2))
                audio.start()
                self.assertTrue(delivered.wait(2))
            finally:
                resume.set()
                library.join(4)
                if audio.ident:
                    audio.join(4)
        self.assertEqual([json.loads(line)['callId'] for line in out.getvalue().splitlines()], ['audio', 'library'])

    def test_cancellation_during_encoding_suppresses_the_reply(self):
        event = Event()
        reply = {'callId': 'jsonl-cancelled', 'title': 'Трек'}
        encode = api._jsonl_payload

        def encode_then_cancel(data, ascii_only):
            line = encode(data, ascii_only)
            event.set()
            return line

        with patch.dict(api.active_tasks, {reply['callId']: event}), \
                patch.object(api, '_jsonl_payload', side_effect=encode_then_cancel), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            api.safe_print(reply)
        self.assertEqual(out.getvalue(), '')


class ArtistReleaseContract(unittest.TestCase):
    @staticmethod
    def album(ident, title=None):
        return {"musicTwoRowItemRenderer": {
            "title": {"runs": [{"text": title or ident, "navigationEndpoint": {
                "browseEndpoint": {"browseId": ident},
            }}]},
            "subtitle": {"runs": [{"text": "Single"}, {"text": " • "}, {"text": "2025"}]},
        }}

    @staticmethod
    def initial(renderer):
        return {"contents": {"singleColumnBrowseResultsRenderer": {"tabs": [
            {"tabRenderer": {"content": {"sectionListRenderer": {"contents": [renderer]}}}},
        ]}}}

    @staticmethod
    def marker(token):
        return {"continuationItemRenderer": {"continuationEndpoint": {
            "continuationCommand": {"token": token},
        }}}

    def dispatch(self, pages, **request):
        catalog = MagicMock()
        catalog._send_request.side_effect = pages
        with patch.object(api, "get_api", return_value=catalog), contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request({"command": "get_artist_songs", "browseId": "fixture",
                                "callId": "discography", "allReleases": True, **request})
        return json.loads(out.getvalue()), catalog

    def test_continuation_accepts_legacy_then_modern_without_refetching_a_page(self):
        first = self.initial({"gridRenderer": {
            "items": [self.album("MPREfirst", "First")],
            "continuations": [{"nextContinuationData": {"continuation": "legacy"}}],
        }})
        second = {"onResponseReceivedActions": [{"appendContinuationItemsAction": {
            "continuationItems": [self.album("MPREfirst", "Duplicate"), self.album("MPREsecond"), self.marker("modern")],
        }}]}
        last = {"continuationContents": {"gridContinuation": {"items": [self.album("MPREthird")]}}}
        reply, catalog = self.dispatch([first, second, last], params="singles-only")
        self.assertEqual(reply["status"], "ok")
        self.assertEqual([(item["id"], item["title"]) for item in reply["tracks"]],
                         [("MPREfirst", "First"), ("MPREsecond", "MPREsecond"), ("MPREthird", "MPREthird")])
        self.assertIsNone(reply["continuation"])
        self.assertEqual([call.args for call in catalog._send_request.call_args_list], [
            ("browse", {"browseId": "fixture", "params": "singles-only"}),
            ("browse", {"browseId": "fixture", "params": "singles-only"}, "&ctoken=legacy&continuation=legacy"),
            ("browse", {"continuation": "modern"}),
        ])

    def test_carousel_fallback_and_targeted_modern_page(self):
        first = self.initial({"musicCarouselShelfRenderer": {
            "contents": [self.album("MPREfirst"), self.marker("next")], "targetId": "album-feed",
        }})
        last = {"onResponseReceivedEndpoints": [
            {"appendContinuationItemsAction": {"targetId": "other", "continuationItems": [self.album("MPREunrelated")]}},
            {"reloadContinuationItemsCommand": {"targetId": "album-feed", "continuationItems": [self.album("MPREsecond")]}},
        ]}
        reply, catalog = self.dispatch([first, last], params="albums-only")
        self.assertEqual([item["id"] for item in reply["tracks"]], ["MPREfirst", "MPREsecond"])
        self.assertEqual(catalog._send_request.call_count, 2)

    def test_loop_and_page_failure_return_an_error_and_no_partial_success(self):
        first = self.initial({"gridRenderer": {"items": [self.album("MPREfirst"), self.marker("repeat")]}})
        repeated = {"onResponseReceivedActions": [{"appendContinuationItemsAction": {
            "continuationItems": [self.marker("repeat")],
        }}]}
        for second in (repeated, {"unexpected": True}, requests.RequestException("fixture failure")):
            with self.subTest(second=second):
                reply, catalog = self.dispatch([first, second])
                self.assertEqual(reply["status"], "error")
                self.assertNotIn("tracks", reply)
                self.assertEqual(catalog._send_request.call_count, 2)

    def test_other_artist_calls_keep_the_existing_limited_catalog_method(self):
        catalog = MagicMock()
        catalog.get_artist_albums.return_value = [{"browseId": "MPREfirst", "title": "First"}]
        with patch.object(api, "get_api", return_value=catalog), contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request({"command": "get_artist_songs", "browseId": "fixture",
                                "params": "preview", "callId": "regular"})
        self.assertEqual(json.loads(out.getvalue())["tracks"][0]["id"], "MPREfirst")
        catalog.get_artist_albums.assert_called_once_with("fixture", "preview")
        catalog._send_request.assert_not_called()


class NodeHelperIdleContract(unittest.TestCase):
    def setUp(self):
        self.now = 0.0
        self.timers = []
        self.stopped = []

    def make_helper(self, stop=None):
        timers = self.timers

        class Timer:
            def __init__(self, delay, callback, args):
                self.delay, self.callback, self.args = delay, callback, args
                self.cancelled = False

            def start(self):
                timers.append(self)

            def cancel(self):
                self.cancelled = True

            def fire(self):
                # Разрешаем доставить уже начавшийся callback даже после cancel().
                self.callback(*self.args)

        return api._IdleNodeHelper(clock=lambda: self.now, timer_factory=Timer,
                                   stop=stop or self.stopped.append)

    def test_only_lazy_player_uses_shorter_helper_lifetime(self):
        for lazy, expected in (("0", 90.0), ("1", 12.0)):
            with patch.dict(os.environ, GOYMUSIC_LAZY_STREAM_HELPERS=lazy):
                helper = api._stream_helper()
                self.assertEqual(helper._idle_seconds, expected)
                helper.shutdown()

    def test_burst_reuses_two_helpers_and_retires_both_after_last_use(self):
        helpers = [self.make_helper(), self.make_helper()]
        processes = [object(), object()]
        for n in range(1000):
            self.now = n * 0.05
            for helper, process in zip(helpers, processes):
                with helper.use():
                    if helper.entry is None:
                        helper.entry = (process,)
                    self.assertIs(helper.entry[0], process)

        self.assertEqual(len(self.timers), 2)
        self.now = 90.0
        for timer in self.timers[:2]:
            timer.fire()
        self.assertEqual(self.stopped, [])
        self.assertEqual(len(self.timers), 4)
        self.assertAlmostEqual(self.timers[2].delay, 49.95)

        self.now = 90.0 + self.timers[2].delay + 0.001
        for timer in self.timers[2:]:
            timer.fire()
        self.assertEqual(self.stopped, processes)
        self.assertTrue(all(helper.entry is None for helper in helpers))

    def test_expiry_waiting_on_an_active_call_uses_its_latest_completion_time(self):
        helper = self.make_helper()
        original = object()
        with helper.use():
            helper.entry = (original,)

        self.now = 90.0
        started = Event()
        callback = self.timers[0].fire

        def expire():
            started.set()
            callback()

        worker = Thread(target=expire)
        with helper.use():
            worker.start()
            self.assertTrue(started.wait(timeout=2))
            self.now = 100.0
            self.assertEqual(self.stopped, [])
        worker.join(timeout=2)
        self.assertFalse(worker.is_alive())
        self.assertEqual(self.stopped, [])
        self.assertIs(helper.entry[0], original)
        self.assertEqual(self.timers[-1].delay, 90.0)

    def test_stale_callback_cannot_terminate_a_replacement(self):
        helper = self.make_helper()
        old, replacement = object(), object()
        with helper.use():
            helper.entry = (old,)
        stale = self.timers[0]
        self.now = 90.0
        with helper.use() as retire:
            retire()
            helper.entry = (replacement,)
        stale.fire()

        self.assertTrue(stale.cancelled)
        self.assertIs(helper.entry[0], replacement)
        self.assertEqual(self.stopped, [old])
        helper.shutdown()
        self.timers[-1].fire()
        self.assertEqual(self.stopped, [old, replacement])
        with self.assertRaises(api._NodeHelperClosed):
            with helper.use():
                self.fail("closed helper accepted a new request")

    def test_reaping_does_not_hold_the_request_lock(self):
        stop_entered, stop_release = Event(), Event()
        old, replacement = object(), object()

        def stop(process):
            if process is old:
                stop_entered.set()
                if not stop_release.wait(timeout=5):
                    raise RuntimeError("test reaper was not released")
            self.stopped.append(process)

        helper = self.make_helper(stop=stop)
        with helper.use():
            helper.entry = (old,)
        self.now = 90.0
        reaper = Thread(target=self.timers[0].fire)
        reaper.start()
        try:
            self.assertTrue(stop_entered.wait(timeout=2))
            with helper.use():
                self.assertIsNone(helper.entry)
                helper.entry = (replacement,)
        finally:
            stop_release.set()
            reaper.join(timeout=2)
        self.assertFalse(reaper.is_alive())
        self.assertEqual(self.stopped, [old])
        self.assertIs(helper.entry[0], replacement)

    def test_shutdown_waits_for_an_already_detached_process(self):
        stop_entered, stop_release, shutdown_done = Event(), Event(), Event()
        process = object()

        def stop(child):
            self.assertIs(child, process)
            stop_entered.set()
            if not stop_release.wait(timeout=5):
                raise RuntimeError("test reaper was not released")
            self.stopped.append(child)

        helper = self.make_helper(stop=stop)
        with helper.use():
            helper.entry = (process,)
        self.now = 90.0
        reaper = Thread(target=self.timers[0].fire)
        reaper.start()

        def shutdown():
            helper.shutdown()
            shutdown_done.set()

        closing = Thread(target=shutdown)
        try:
            self.assertTrue(stop_entered.wait(timeout=2))
            closing.start()
            self.assertFalse(shutdown_done.wait(timeout=0.03))
        finally:
            stop_release.set()
            reaper.join(timeout=2)
            if closing.ident is not None:
                closing.join(timeout=2)
        self.assertTrue(shutdown_done.is_set())
        self.assertEqual(self.stopped, [process])

    def test_real_owned_child_exits_and_can_be_recreated_without_requesting_services(self):
        import subprocess
        import sys

        def launch():
            return subprocess.Popen(
                [sys.executable, "-I", "-B", "-c", "import sys; sys.stdin.buffer.read()"],
                stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )

        helper = self.make_helper(stop=api._stop_owned_node)
        first = launch()
        try:
            with helper.use():
                helper.entry = (first,)
            self.now = 90.0
            self.timers[0].fire()
            self.assertIsNotNone(first.poll())
            self.assertIsNone(helper.entry)

            replacement = launch()
            try:
                with helper.use():
                    helper.entry = (replacement,)
                self.assertIsNone(replacement.poll())
                helper.shutdown()
                self.assertIsNotNone(replacement.poll())
            finally:
                api._stop_owned_node(replacement)
        finally:
            api._stop_owned_node(first)


class ExploreReleaseContract(unittest.TestCase):
    def test_responsive_track_keeps_its_thumbnail_and_uses_its_video_id(self):
        track_thumb = "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg"
        album_thumb = "https://lh3.googleusercontent.com/release-fixture"
        response = ArtistReleaseContract.initial({"gridRenderer": {"items": [
            {"musicResponsiveListItemRenderer": {"flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Fixture track"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                    {"text": "Artist", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCfixture"}}},
                ]}}},
            ], "playlistItemData": {"videoId": "abcdefghijk"},
                "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": track_thumb}]}}}}},
            {"musicResponsiveListItemRenderer": {"flexColumns": []}},
            {"musicTwoRowItemRenderer": {
                "title": {"runs": [{"text": "Fixture album"}]},
                "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREfixture"}},
                "thumbnailRenderer": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": album_thumb}]}}},
            }},
        ]}})
        catalog = MagicMock()
        catalog._send_request.return_value = response
        with patch.object(api, "get_api", return_value=catalog), contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request({"command": "get_explore_releases", "callId": "fixture"})
        result = json.loads(out.getvalue())
        self.assertEqual(result["status"], "ok")
        items = result["sections"][0]["items"]
        self.assertEqual([(item["id"], item["thumbUrl"]) for item in items],
                         [("abcdefghijk", track_thumb), ("MPREfixture", album_thumb)])
        self.assertEqual(items[0]["artistIds"], ["UCfixture"])
        self.assertEqual(items[1]["albumId"], "MPREfixture")


class ScClientIdContract(unittest.TestCase):
    def test_sc_client_id_default_calls_without_force(self):
        with patch.object(api, 'get_sc_client_id', return_value='cid1') as mock_cid, \
                patch.object(api, 'get_sc_app_version', return_value='v1'), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request({'command': 'sc_client_id', 'callId': 'cid-default'})
        mock_cid.assert_called_once_with(force=False)
        replies = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual(replies, [{
            'status': 'ok',
            'clientId': 'cid1',
            'appVersion': 'v1',
            'callId': 'cid-default',
        }])

    def test_sc_client_id_with_force_refreshes_client_id(self):
        with patch.object(api, 'get_sc_client_id', return_value='cid2') as mock_cid, \
                patch.object(api, 'get_sc_app_version', return_value='v2'), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request({'command': 'sc_client_id', 'force': True, 'callId': 'cid-force'})
        mock_cid.assert_called_once_with(force=True)
        replies = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual(replies, [{
            'status': 'ok',
            'clientId': 'cid2',
            'appVersion': 'v2',
            'callId': 'cid-force',
        }])

    def test_sc_client_id_returns_error_when_not_found(self):
        with patch.object(api, 'get_sc_client_id', return_value=None) as mock_cid, \
                patch.object(api, 'get_sc_app_version', return_value='v1'), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request({'command': 'sc_client_id', 'callId': 'cid-missing'})
        mock_cid.assert_called_once_with(force=False)
        replies = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual(replies, [{
            'status': 'error',
            'message': 'client_id not found',
            'callId': 'cid-missing',
        }])


class _FakeResponse:
    def __init__(self, body: bytes = b'', status_code: int = 200, headers: dict | None = None):
        self._body = body
        self.status_code = status_code
        self.headers = headers or {}
        self.ok = 200 <= status_code < 400

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        return False

    def raise_for_status(self):
        if not self.ok:
            err = requests.HTTPError(f'HTTP {self.status_code}')
            err.response = self
            raise err

    def iter_content(self, chunk_size=65536):
        for i in range(0, len(self._body), chunk_size):
            yield self._body[i:i + chunk_size]


class YouTubeDownloadContract(unittest.TestCase):
    def test_extract_youtube_video_id_supported_urls(self):
        cases = [
            ('https://www.youtube.com/watch?v=dQw4w9WgXcQ', 'dQw4w9WgXcQ'),
            ('https://youtube.com/watch?v=7IzOHlMCkSw&list=PL123', '7IzOHlMCkSw'),
            ('https://music.youtube.com/watch?v=Ar_vJ10NQHg&feature=share', 'Ar_vJ10NQHg'),
            ('https://youtu.be/FDdkK8s87N0?t=42', 'FDdkK8s87N0'),
            ('https://www.youtube.com/shorts/JVilaNmHPLY?feature=share', 'JVilaNmHPLY'),
            ('https://m.youtube.com/watch?v=wsG5WtD7DAE', 'wsG5WtD7DAE'),
        ]
        for url, expected in cases:
            with self.subTest(url=url):
                self.assertEqual(api._extract_youtube_video_id(url), expected)

    def test_extract_youtube_video_id_rejects_non_youtube_and_invalid(self):
        cases = [
            'https://soundcloud.com/artist/track-name',
            'https://rr1---sn-abc.googlevideo.com/videoplayback?id=123',
            'https://notyoutube.com/watch?v=dQw4w9WgXcQ',
            'https://youtube.com/watch?v=short',
            'https://youtube.com/playlist?list=PL1234567890',
            '',
            None,
        ]
        for url in cases:
            with self.subTest(url=url):
                self.assertIsNone(api._extract_youtube_video_id(url))

    def test_set_range_query_preserves_signed_params(self):
        raw = (
            'https://rr1---sn-test.googlevideo.com/videoplayback'
            '?expire=1999999999&mime=audio%2Fwebm&sig=AbC%2B123%3D&n=xyz_1&pot=PoT%2Ftok'
            '&range=0-10&rn=99&rbuf=500'
        )
        updated = api._set_range_query(raw, 524288, 1048575, 2)
        self.assertIn('mime=audio%2Fwebm', updated)
        self.assertIn('sig=AbC%2B123%3D', updated)
        self.assertIn('n=xyz_1', updated)
        self.assertIn('pot=PoT%2Ftok', updated)
        self.assertIn('range=524288-1048575', updated)
        self.assertIn('rn=2', updated)
        self.assertIn('rbuf=0', updated)
        self.assertNotIn('range=0-10', updated)
        self.assertNotIn('rn=99', updated)
        self.assertNotIn('rbuf=500', updated)

    def test_chunked_download_assembles_bytes_from_clen_and_emits_clean_progress(self):
        payload = bytes((i * 37) % 256 for i in range(150000))
        url = f'https://rr1---sn-test.googlevideo.com/videoplayback?clen={len(payload)}&mime=audio%2Fwebm&pot=abc'
        seen_headers = []
        seen_ranges = []
        lock = Lock()

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                params = dict(parse_qsl(urlparse(req_url).query))
                s, e = map(int, params['range'].split('-'))
                with lock:
                    seen_headers.append(dict(headers or {}))
                    seen_ranges.append((s, e, params.get('rn'), params.get('rbuf')))
                return _FakeResponse(payload[s:e + 1], 200, {'Content-Length': str(e - s + 1)})

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'out.webm')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                written = api._download_googlevideo_chunked(
                    url, dest, {}, 'dl-1', lambda: False, chunk_size=32768, max_workers=4
                )
            self.assertEqual(written, len(payload))
            with open(dest, 'rb') as f:
                self.assertEqual(f.read(), payload)

        # Должно быть ровно 5 чанков, без лишнего 0-0 зонда (clen уже в URL)
        self.assertEqual(len(seen_ranges), 5)
        self.assertTrue(all(r[3] == '0' for r in seen_ranges))
        self.assertTrue(all('Chrome/' in h.get('User-Agent', '') for h in seen_headers))
        self.assertTrue(all(h.get('Referer') == 'https://music.youtube.com/' for h in seen_headers))
        self.assertTrue(all(h.get('Origin') == 'https://music.youtube.com' for h in seen_headers))

        events = [json.loads(line) for line in out.getvalue().splitlines()]
        progress_events = [e for e in events if e.get('event') == 'download_progress']
        self.assertGreaterEqual(len(progress_events), 1)
        for ev in progress_events:
            self.assertIn('MB/s)', ev['status'])
            self.assertNotIn('Downloading: ', ev['status'])

    def test_chunked_download_probes_size_when_clen_missing(self):
        payload = bytes((i * 19) % 256 for i in range(90000))
        url = 'https://rr1---sn-test.googlevideo.com/videoplayback?mime=audio%2Fmp4&sig=abc'
        probe_called = []

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                params = dict(parse_qsl(urlparse(req_url).query))
                s, e = map(int, params['range'].split('-'))
                if s == 0 and e == 0 and params.get('rn') == '0':
                    probe_called.append(True)
                    return _FakeResponse(
                        payload[0:1],
                        206,
                        {'Content-Range': f'bytes 0-0/{len(payload)}', 'Content-Length': '1'},
                    )
                return _FakeResponse(payload[s:e + 1], 200, {'Content-Length': str(e - s + 1)})

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'probe.m4a')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    contextlib.redirect_stdout(io.StringIO()):
                written = api._download_googlevideo_chunked(
                    url, dest, {}, 'dl-probe', lambda: False, chunk_size=32768, max_workers=3
                )
            self.assertEqual(written, len(payload))
            self.assertEqual(len(probe_called), 1)
            with open(dest, 'rb') as f:
                self.assertEqual(f.read(), payload)

    def test_chunked_download_retries_transient_chunk_failure(self):
        payload = b'A' * 40000 + b'B' * 40000
        url = f'https://rr1---sn-test.googlevideo.com/videoplayback?clen={len(payload)}'
        attempts = {}
        lock = Lock()

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                params = dict(parse_qsl(urlparse(req_url).query))
                rng = params['range']
                s, e = map(int, rng.split('-'))
                with lock:
                    attempts[rng] = attempts.get(rng, 0) + 1
                    count = attempts[rng]
                if s == 40000 and count == 1:
                    raise requests.ConnectionError('transient reset')
                return _FakeResponse(payload[s:e + 1], 200)

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'retry.webm')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    patch.object(api.time, 'sleep'), \
                    contextlib.redirect_stdout(io.StringIO()):
                written = api._download_googlevideo_chunked(
                    url, dest, {}, 'dl-retry', lambda: False, chunk_size=40000, max_workers=2
                )
            self.assertEqual(written, len(payload))
            self.assertEqual(attempts['40000-79999'], 2)
            with open(dest, 'rb') as f:
                self.assertEqual(f.read(), payload)

    def test_chunked_download_fails_fast_on_403_and_removes_partial_file(self):
        url = 'https://rr1---sn-test.googlevideo.com/videoplayback?clen=80000'
        call_count = 0
        lock = Lock()

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                nonlocal call_count
                with lock:
                    call_count += 1
                return _FakeResponse(b'', 403)

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'expired.webm')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(requests.HTTPError) as ctx:
                    api._download_googlevideo_chunked(
                        url, dest, {}, 'dl-403', lambda: False, chunk_size=40000, max_workers=1
                    )
            self.assertEqual(ctx.exception.response.status_code, 403)
            self.assertEqual(call_count, 1)
            self.assertFalse(os.path.exists(dest))

    def test_chunked_download_cancellation_removes_partial_file(self):
        payload = b'X' * 120000
        url = f'https://rr1---sn-test.googlevideo.com/videoplayback?clen={len(payload)}'
        cancelled = Event()

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                params = dict(parse_qsl(urlparse(req_url).query))
                s, e = map(int, params['range'].split('-'))
                cancelled.set()
                return _FakeResponse(payload[s:e + 1], 200)

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'cancel.webm')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(api._DownloadCancelled):
                    api._download_googlevideo_chunked(
                        url, dest, {}, 'dl-cancel', cancelled.is_set, chunk_size=30000, max_workers=1
                    )
            self.assertTrue(cancelled.is_set())
            self.assertFalse(os.path.exists(dest))

    def test_chunked_download_falls_back_to_streaming_when_size_unknown(self):
        payload = b'stream-fallback-bytes' * 100
        url = 'https://rr1---sn-test.googlevideo.com/videoplayback?mime=audio%2Fmp4'
        get_headers = []

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                return _FakeResponse(b's', 200, {'Content-Length': '1'})

            def close(self):
                pass

        def fake_get(req_url, stream=True, headers=None, timeout=120):
            get_headers.append(dict(headers or {}))
            return _FakeResponse(payload, 200, {'Content-Length': str(len(payload))})

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'fallback.m4a')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    patch.object(api.requests, 'get', side_effect=fake_get), \
                    contextlib.redirect_stdout(io.StringIO()):
                written = api._download_googlevideo_chunked(
                    url, dest, {}, 'dl-stream', lambda: False
                )
            self.assertEqual(written, len(payload))
            with open(dest, 'rb') as f:
                self.assertEqual(f.read(), payload)
        self.assertEqual(len(get_headers), 1)
        self.assertIn('Chrome/', get_headers[0]['User-Agent'])

    def test_download_direct_uses_chunked_and_reresolves_on_403(self):
        expired_url = 'https://rr1---sn-old.googlevideo.com/videoplayback?clen=1024&mime=audio%2Fwebm'
        fresh_url = 'https://rr2---sn-new.googlevideo.com/videoplayback?clen=2048&mime=audio%2Fwebm'
        chunk_calls = []

        def fake_chunked(url, filepath, headers, call_id, is_cancelled, **kwargs):
            chunk_calls.append((url, headers))
            if url == expired_url:
                err = requests.HTTPError('403 Forbidden')
                err.response = _FakeResponse(b'', 403)
                raise err
            with open(filepath, 'wb') as f:
                f.write(b'ok-audio')
            return 8

        with tempfile.TemporaryDirectory() as tmpdir:
            with patch.object(api, '_download_googlevideo_chunked', side_effect=fake_chunked), \
                    patch.object(api, '_resolve_youtube_audio_stream', return_value=(fresh_url, -1.5, {})) as mock_resolve, \
                    patch.object(local_media, '_ffmpeg_loudness', return_value=(-12.0, -1.0)), \
                    patch.object(api.yt_dlp, 'YoutubeDL') as mock_ydl, \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                api.handle_request({
                    'command': 'download_direct',
                    'streamUrl': expired_url,
                    'videoId': 'dQw4w9WgXcQ',
                    'songsPath': tmpdir,
                    'callId': 'dd-403',
                })

            mock_resolve.assert_called_once_with('dQw4w9WgXcQ')
            mock_ydl.assert_not_called()
            self.assertEqual([c[0] for c in chunk_calls], [expired_url, fresh_url])
            self.assertIn('Chrome/', chunk_calls[0][1]['User-Agent'])

            replies = [json.loads(line) for line in out.getvalue().splitlines()]
            final = [r for r in replies if r.get('status') == 'ok'][-1]
            self.assertEqual(final['callId'], 'dd-403')
            self.assertTrue(final['filename'].startswith('dl_direct_dQw4w9WgXcQ_'))
            self.assertTrue(final['filename'].endswith('.webm'))
            self.assertAlmostEqual(final['gainDb'], 2.0)
            self.assertTrue(final['gainMeasured'])

    def test_download_track_routes_youtube_to_fast_chunked_and_soundcloud_to_ytdlp(self):
        yt_stream = 'https://rr1---sn-yt.googlevideo.com/videoplayback?clen=4096&mime=audio%2Fwebm'

        def fake_chunked(url, filepath, headers, call_id, is_cancelled, **kwargs):
            with open(filepath, 'wb') as f:
                f.write(b'yt-fast-audio')
            return 13

        with tempfile.TemporaryDirectory() as tmpdir:
            # 1) YouTube URL -> fast resolve + chunked download, без yt-dlp
            with patch.object(api, '_resolve_youtube_audio_stream', return_value=(yt_stream, -2.0, {})) as mock_resolve, \
                    patch.object(api, '_download_googlevideo_chunked', side_effect=fake_chunked) as mock_chunked, \
                    patch.object(local_media, '_ffmpeg_loudness', return_value=(-15.0, -3.0)), \
                    patch.object(api.yt_dlp, 'YoutubeDL') as mock_ydl, \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                api.handle_request({
                    'command': 'download_track',
                    'url': 'https://music.youtube.com/watch?v=7IzOHlMCkSw',
                    'videoId': '7IzOHlMCkSw',
                    'songsPath': tmpdir,
                    'callId': 'dt-yt',
                })
            mock_resolve.assert_called_once_with('7IzOHlMCkSw')
            mock_chunked.assert_called_once()
            mock_ydl.assert_not_called()
            replies = [json.loads(line) for line in out.getvalue().splitlines()]
            final_yt = [r for r in replies if r.get('status') == 'ok'][-1]
            self.assertTrue(final_yt['filename'].startswith('7IzOHlMCkSw_'))
            self.assertTrue(final_yt['filename'].endswith('.webm'))
            self.assertAlmostEqual(final_yt['gainDb'], -1.0)
            self.assertTrue(final_yt['gainMeasured'])

            # 2) SoundCloud URL -> существующий yt-dlp путь не тронут
            def fake_ydl_factory(opts):
                ydl = MagicMock()
                def extract(u, download=True):
                    out_path = opts['outtmpl'].replace('%%(', '%(').replace('%(ext)s', 'mp3')
                    with open(out_path, 'wb') as f:
                        f.write(b'sc-audio')
                    return {'ext': 'mp3'}
                ydl.__enter__.return_value.extract_info.side_effect = extract
                return ydl

            with patch.object(api, '_resolve_youtube_audio_stream') as mock_resolve_sc, \
                    patch.object(api, '_download_googlevideo_chunked') as mock_chunked_sc, \
                    patch.object(api.yt_dlp, 'YoutubeDL', side_effect=fake_ydl_factory) as mock_ydl_sc, \
                    patch('subprocess.run', side_effect=FileNotFoundError('skip ffmpeg')), \
                    contextlib.redirect_stdout(io.StringIO()) as out_sc:
                api.handle_request({
                    'command': 'download_track',
                    'url': 'https://soundcloud.com/artist/song',
                    'videoId': 'sc-track-1',
                    'songsPath': tmpdir,
                    'callId': 'dt-sc',
                })
            mock_resolve_sc.assert_not_called()
            mock_chunked_sc.assert_not_called()
            mock_ydl_sc.assert_called_once()
            replies_sc = [json.loads(line) for line in out_sc.getvalue().splitlines()]
            final_sc = [r for r in replies_sc if r.get('status') == 'ok'][-1]
            self.assertTrue(final_sc['filename'].startswith('sc-track-1_'))
            self.assertTrue(final_sc['filename'].endswith('.mp3'))

    def test_get_preview_url_uses_fast_resolve_for_youtube_and_ytdlp_for_soundcloud(self):
        yt_details = {
            'title': 'Test Song',
            'author': 'Test Artist',
            'lengthSeconds': '213',
            'thumbnail': {'thumbnails': [{'url': 'https://i.ytimg.com/small.jpg'}, {'url': 'https://i.ytimg.com/hq.jpg'}]},
        }
        with patch.object(
            api,
            '_resolve_youtube_audio_stream',
            return_value=('https://rr1---sn-yt.googlevideo.com/videoplayback?clen=123', -1.2, yt_details),
        ) as mock_resolve, \
                patch.object(api.yt_dlp, 'YoutubeDL') as mock_ydl, \
                contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request({
                'command': 'get_preview_url',
                'url': 'https://youtu.be/dQw4w9WgXcQ',
                'callId': 'prev-yt',
            })
        mock_resolve.assert_called_once_with('dQw4w9WgXcQ')
        mock_ydl.assert_not_called()
        replies = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual(replies, [{
            'status': 'ok',
            'streamUrl': 'https://rr1---sn-yt.googlevideo.com/videoplayback?clen=123',
            'loudness': -1.2,
            'title': 'Test Song',
            'artist': 'Test Artist',
            'duration': 213,
            'thumbUrl': 'https://i.ytimg.com/hq.jpg',
            'callId': 'prev-yt',
        }])

        # SoundCloud URL идет через yt-dlp фолбэк (если прямой api-v2 вернул None) без fast-path YouTube
        sc_ydl = MagicMock()
        sc_ydl.__enter__.return_value.extract_info.return_value = {
            'url': 'https://cf-media.sndcdn.com/audio.mp3',
            'protocol': 'https',
            'ext': 'mp3',
            'title': 'SC Track',
            'uploader': 'SC Artist',
            'duration': 180,
            'thumbnails': [{'url': 'https://i1.sndcdn.com/art.jpg'}],
        }
        with patch.object(api, '_resolve_youtube_audio_stream') as mock_resolve_sc, \
                patch.object(api._soundcloud, 'resolve_stream', return_value=None), \
                patch.object(api, 'get_sc_client_id', return_value='cid123'), \
                patch.object(api.yt_dlp, 'YoutubeDL', return_value=sc_ydl) as mock_ydl_sc, \
                contextlib.redirect_stdout(io.StringIO()) as out_sc:
            api.handle_request({
                'command': 'get_preview_url',
                'url': 'https://soundcloud.com/artist/track',
                'callId': 'prev-sc',
            })
        mock_resolve_sc.assert_not_called()
        mock_ydl_sc.assert_called_once()
        replies_sc = [json.loads(line) for line in out_sc.getvalue().splitlines()]
        self.assertEqual(replies_sc, [{
            'status': 'ok',
            'streamUrl': 'https://cf-media.sndcdn.com/audio.mp3',
            'isHls': False,
            'loudness': None,
            'title': 'SC Track',
            'artist': 'SC Artist',
            'duration': 180,
            'thumbUrl': 'https://i1.sndcdn.com/art.jpg',
            'callId': 'prev-sc',
        }])

    def test_chunked_download_403_with_4_workers_never_misclassified_as_cancel(self):
        # 4 потока одновременно: чанк 0 получает 403, соседние чанки активно стримят
        # и прерываются по stop_event раньше, чем поток 0 успеет выйти из контекста.
        chunk_size = 4096
        total_size = chunk_size * 8
        url = f'https://rr1---sn-test.googlevideo.com/videoplayback?clen={total_size}'
        all_started = Barrier(4, timeout=5)
        sibling_aborted = Event()

        class SlowSiblingResponse(_FakeResponse):
            def iter_content(self, chunk_size=65536):
                yield b'x' * 512
                # Ждем, пока соседний поток выставит stop_event на 403, и продолжаем итерацию
                sibling_aborted.wait(timeout=2)
                yield b'y' * 512

        class Delayed403Response(_FakeResponse):
            def __exit__(self, exc_type, exc, tb):
                # Даем соседним потокам первыми увидеть stop_event и завершиться
                sibling_aborted.set()
                api.time.sleep(0.05)
                return False

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                params = dict(parse_qsl(urlparse(req_url).query))
                s, _ = map(int, params['range'].split('-'))
                try:
                    all_started.wait()
                except Exception:
                    pass
                if s == 0:
                    return Delayed403Response(b'', 403)
                return SlowSiblingResponse(b'z' * chunk_size, 200)

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'race403.webm')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(requests.HTTPError) as ctx:
                    api._download_googlevideo_chunked(
                        url, dest, {}, 'dl-race-403', lambda: False,
                        chunk_size=chunk_size, max_workers=4,
                    )
            self.assertEqual(ctx.exception.response.status_code, 403)
            self.assertFalse(os.path.exists(dest))

    def test_chunked_download_fails_fast_on_oversized_chunk(self):
        expected_len = 8192
        url = f'https://rr1---sn-test.googlevideo.com/videoplayback?clen={expected_len}'
        pieces_yielded = 0

        class OversizedResponse(_FakeResponse):
            def iter_content(self, chunk_size=65536):
                nonlocal pieces_yielded
                for _ in range(20):
                    pieces_yielded += 1
                    yield b'A' * 4096

        class FakeSession:
            def get(self, req_url, headers=None, stream=True, timeout=30):
                return OversizedResponse(b'', 200)

            def close(self):
                pass

        with tempfile.TemporaryDirectory() as tmpdir:
            dest = os.path.join(tmpdir, 'oversized.webm')
            with patch.object(api.requests, 'Session', side_effect=FakeSession), \
                    patch.object(api.time, 'sleep'), \
                    contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(IOError):
                    api._download_googlevideo_chunked(
                        url, dest, {}, 'dl-oversize', lambda: False,
                        chunk_size=expected_len, max_workers=1,
                    )
            # 3 попытки * по 3 куска (4096 + 4096 + 4096 > 8192 -> обрыв), далеко не 3 * 20
            self.assertLessEqual(pieces_yielded, 9)
            self.assertFalse(os.path.exists(dest))

    def test_download_direct_yt_api_cleans_partial_file_and_honors_cancel(self):
        yt_api_url = 'https://www.youtube.com/api/timedtext?foo=1'

        class MidStreamFailResponse(_FakeResponse):
            def iter_content(self, chunk_size=262144):
                yield b'partial-bytes'
                raise requests.ConnectionError('dropped mid-stream')

        # 1) Обычная ошибка сети: частичный файл должен быть удален ДО фолбэка в yt-dlp
        with tempfile.TemporaryDirectory() as tmpdir:
            seen_files_on_fallback = []

            def fake_ydl_factory(opts):
                ydl = MagicMock()
                def extract(u, download=True):
                    seen_files_on_fallback.extend(os.listdir(tmpdir))
                    out_path = opts['outtmpl'].replace('%(ext)s', 'webm')
                    with open(out_path, 'wb') as f:
                        f.write(b'ytdlp-good')
                    return {'ext': 'webm'}
                ydl.__enter__.return_value.extract_info.side_effect = extract
                return ydl

            with patch.object(api.requests, 'get', return_value=MidStreamFailResponse()), \
                    patch.object(api.yt_dlp, 'YoutubeDL', side_effect=fake_ydl_factory), \
                    patch.object(local_media, '_ffmpeg_loudness', return_value=(-14.0, -1.0)), \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                api.handle_request({
                    'command': 'download_direct',
                    'url': yt_api_url,
                    'videoId': 'dQw4w9WgXcQ',
                    'songsPath': tmpdir,
                    'callId': 'ytapi-fail',
                })
            self.assertEqual(seen_files_on_fallback, [])
            replies = [json.loads(line) for line in out.getvalue().splitlines()]
            final = [r for r in replies if r.get('status') == 'ok'][-1]
            self.assertTrue(final['filename'].endswith('.webm'))
            self.assertTrue(final['gainMeasured'])

        # 2) Отмена при ошибке в yt_api: частичный файл удален, yt-dlp не запускается
        with tempfile.TemporaryDirectory() as tmpdir:
            class CancelThenErrorResponse(_FakeResponse):
                def iter_content(self, chunk_size=262144):
                    yield b'partial-before-cancel'
                    api.handle_request({'command': 'cancel', 'callId': 'ytapi-cancel'})
                    raise requests.ConnectionError('socket aborted on cancel')

            with patch.object(api.requests, 'get', return_value=CancelThenErrorResponse()), \
                    patch.object(api.yt_dlp, 'YoutubeDL') as mock_ydl, \
                    contextlib.redirect_stdout(io.StringIO()):
                api.handle_request({
                    'command': 'download_direct',
                    'url': yt_api_url,
                    'videoId': 'dQw4w9WgXcQ',
                    'songsPath': tmpdir,
                    'callId': 'ytapi-cancel',
                })
            mock_ydl.assert_not_called()
            self.assertEqual(os.listdir(tmpdir), [])

    def test_download_direct_googlevideo_fallback_passes_watch_url_to_ytdlp(self):
        dead_gv_url = 'https://rr1---sn-dead.googlevideo.com/videoplayback?clen=4096&mime=audio%2Fwebm'
        captured_urls = []

        def fake_ydl_factory(opts):
            ydl = MagicMock()
            def extract(u, download=True):
                captured_urls.append(u)
                out_path = opts['outtmpl'].replace('%(ext)s', 'webm')
                with open(out_path, 'wb') as f:
                    f.write(b'fallback-audio')
                return {'ext': 'webm'}
            ydl.__enter__.return_value.extract_info.side_effect = extract
            return ydl

        with tempfile.TemporaryDirectory() as tmpdir:
            with patch.object(api, '_download_googlevideo_chunked', side_effect=IOError('chunk failed')), \
                    patch.object(api.yt_dlp, 'YoutubeDL', side_effect=fake_ydl_factory), \
                    patch.object(local_media, '_ffmpeg_loudness', return_value=(-14.0, -1.0)), \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                api.handle_request({
                    'command': 'download_direct',
                    'streamUrl': dead_gv_url,
                    'videoId': 'dQw4w9WgXcQ',
                    'songsPath': tmpdir,
                    'callId': 'gv-fallback',
                })
            self.assertEqual(captured_urls, ['https://www.youtube.com/watch?v=dQw4w9WgXcQ'])
            replies = [json.loads(line) for line in out.getvalue().splitlines()]
            final = [r for r in replies if r.get('status') == 'ok'][-1]
            self.assertTrue(final['filename'].startswith('dl_direct_dQw4w9WgXcQ_'))
            self.assertTrue(final['gainMeasured'])

    def test_download_track_cancelled_during_fast_resolve_skips_ytdlp(self):
        def fake_resolve_and_cancel(vid):
            api.handle_request({'command': 'cancel', 'callId': 'dt-cancel-resolve'})
            return None, None, None

        with tempfile.TemporaryDirectory() as tmpdir:
            with patch.object(api, '_resolve_youtube_audio_stream', side_effect=fake_resolve_and_cancel), \
                    patch.object(api.yt_dlp, 'YoutubeDL') as mock_ydl, \
                    contextlib.redirect_stdout(io.StringIO()):
                api.handle_request({
                    'command': 'download_track',
                    'url': 'https://www.youtube.com/watch?v=dQw4w9WgXcQ',
                    'videoId': 'dQw4w9WgXcQ',
                    'songsPath': tmpdir,
                    'callId': 'dt-cancel-resolve',
                })
            mock_ydl.assert_not_called()


class LocalLoudnessContract(unittest.TestCase):
    def test_measure_loudness_full_guards_non_finite_and_clamps_tp_safely(self):
        with patch.object(local_media, '_ffmpeg_loudness', return_value=(-70.0, float('-inf'))):
            self.assertEqual(local_media.measure_loudness_full('a.mp3'), (None, None))
        with patch.object(local_media, '_ffmpeg_loudness', return_value=(float('-inf'), float('-inf'))):
            self.assertEqual(local_media.measure_loudness_full('a.mp3'), (None, None))
        with patch.object(local_media, '_ffmpeg_loudness', return_value=(float('nan'), -1.0)):
            self.assertEqual(local_media.measure_loudness_full('a.mp3'), (None, None))
        with patch.object(local_media, '_ffmpeg_loudness', return_value=(-20.0, -0.5)):
            loud, tp = local_media.measure_loudness_full('a.mp3')
            self.assertAlmostEqual(loud, 0.5)
            self.assertAlmostEqual(tp, -0.5)
        with patch.object(local_media, '_ffmpeg_loudness', return_value=(-20.0, float('-inf'))):
            loud, tp = local_media.measure_loudness_full('a.mp3')
            self.assertAlmostEqual(loud, -6.0)
            self.assertTrue(tp is None or math.isfinite(tp))

    def test_measure_local_gain_db_uses_full_ebur128_and_skips_volumedetect_on_success(self):
        with tempfile.TemporaryDirectory() as tmpdir:
            path = os.path.join(tmpdir, 'short.mp3')
            with open(path, 'wb') as f:
                f.write(b'fake-audio')
            with patch.object(local_media, '_ffmpeg_loudness', return_value=(-20.0, -0.5)) as mock_ebur, \
                    patch('subprocess.run') as mock_run:
                gain, measured = local_media.measure_local_gain_db(path)
            mock_ebur.assert_called_once_with(path, timeout=300)
            mock_run.assert_not_called()
            self.assertTrue(measured)
            self.assertAlmostEqual(gain, 0.5)

    def test_measure_local_gain_db_volumedetect_fallback_has_no_ss30_and_clamps_peak(self):
        with tempfile.TemporaryDirectory() as tmpdir:
            path = os.path.join(tmpdir, 'short.mp3')
            with open(path, 'wb') as f:
                f.write(b'fake-audio')

            seen_cmds = []

            def fake_run(cmd, **kwargs):
                seen_cmds.append(cmd)
                res = MagicMock()
                res.stderr = (
                    '[Parsed_volumedetect_0 @ 000] mean_volume: -20.0 dB\n'
                    '[Parsed_volumedetect_0 @ 000] max_volume: -0.5 dB\n'
                )
                return res

            with patch.object(local_media, 'measure_loudness_full', return_value=(None, None)), \
                    patch('subprocess.run', side_effect=fake_run):
                gain, measured = local_media.measure_local_gain_db(path)

            self.assertTrue(measured)
            self.assertAlmostEqual(gain, 0.5)
            self.assertEqual(len(seen_cmds), 1)
            self.assertNotIn('-ss', seen_cmds[0])
            self.assertNotIn('-t', seen_cmds[0])
            self.assertIn('volumedetect', seen_cmds[0])

            # Тишина (<= -70 dB) отбрасывается и возвращает fallback + measured=False
            def fake_silent(cmd, **kwargs):
                res = MagicMock()
                res.stderr = '[Parsed_volumedetect_0 @ 000] mean_volume: -91.0 dB\n'
                return res

            with patch.object(local_media, 'measure_loudness_full', side_effect=RuntimeError('boom')), \
                    patch('subprocess.run', side_effect=fake_silent):
                gain_s, measured_s = local_media.measure_local_gain_db(path, fallback_gain_db=0.0)
            self.assertFalse(measured_s)
            self.assertAlmostEqual(gain_s, 0.0)

        # Отсутствующий файл -> fallback + measured=False без запуска ffmpeg
        gain_m, measured_m = local_media.measure_local_gain_db('/nonexistent/file.mp3', fallback_gain_db=-1.25)
        self.assertFalse(measured_m)
        self.assertAlmostEqual(gain_m, -1.25)

    def test_analyze_file_emits_measured_flag_and_uses_unified_helper(self):
        with tempfile.TemporaryDirectory() as tmpdir:
            path = os.path.join(tmpdir, 'song.mp3')
            with open(path, 'wb') as f:
                f.write(b'fake-audio')
            with patch.object(local_media, 'measure_local_gain_db', return_value=(1.75, True)) as mock_m, \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                api.handle_request({
                    'command': 'analyze_file',
                    'filename': 'song.mp3',
                    'songsPath': tmpdir,
                    'callId': 'an-1',
                })
            mock_m.assert_called_once_with(path, fallback_gain_db=0.0, wait_stable=True)
            replies = [json.loads(line) for line in out.getvalue().splitlines()]
            self.assertEqual(replies, [{
                'status': 'ok',
                'gainDb': 1.75,
                'measured': True,
                'callId': 'an-1',
            }])

    def test_api_measure_local_gain_and_soundcloud_download_use_unified_ebur128(self):
        # _measure_local_gain: при провале локального замера конечный fallback считается измеренным
        with patch.object(api, 'measure_local_gain_db', return_value=(None, False)):
            self.assertEqual(api._measure_local_gain('x.mp3', fallback_gain_db=-2.5), (-2.5, True))
            self.assertEqual(api._measure_local_gain('x.mp3', fallback_gain_db=None), (0.0, False))
            self.assertEqual(api._measure_local_gain('x.mp3', fallback_gain_db=float('nan')), (0.0, False))

        with tempfile.TemporaryDirectory() as tmpdir:
            def fake_ydl_factory(opts):
                ydl = MagicMock()
                def extract(u, download=True):
                    out_path = opts['outtmpl'].replace('%%(', '%(').replace('%(ext)s', 'mp3')
                    with open(out_path, 'wb') as f:
                        f.write(b'sc-short-audio')
                    return {'ext': 'mp3'}
                ydl.__enter__.return_value.extract_info.side_effect = extract
                return ydl

            with patch.object(api.yt_dlp, 'YoutubeDL', side_effect=fake_ydl_factory), \
                    patch.object(local_media, 'measure_loudness_full', return_value=(-1.25, -2.0)) as mock_full, \
                    patch('subprocess.run') as mock_subproc, \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                api.handle_request({
                    'command': 'download_track',
                    'url': 'https://soundcloud.com/artist/short-track',
                    'videoId': 'sc-short',
                    'songsPath': tmpdir,
                    'callId': 'dt-sc-unified',
                })
            mock_full.assert_called_once()
            mock_subproc.assert_not_called()
            def last_success(output):
                replies = map(json.loads, output.getvalue().splitlines())
                return [reply for reply in replies if reply.get('status') == 'ok'][-1]

            final = last_success(out)
            self.assertAlmostEqual(final['gainDb'], -1.25)
            self.assertTrue(final['gainMeasured'])

            # При провале замера download_track YouTube с fast_loudness=None -> gainMeasured=False
            yt_stream = 'https://rr1---sn-yt.googlevideo.com/videoplayback?clen=1024&mime=audio%2Fwebm'
            def fake_chunked(url, filepath, headers, call_id, is_cancelled, **kwargs):
                with open(filepath, 'wb') as f:
                    f.write(b'yt-audio')
                return 8

            with patch.object(api, '_resolve_youtube_audio_stream', return_value=(yt_stream, None, {})), \
                    patch.object(api, '_download_googlevideo_chunked', side_effect=fake_chunked), \
                    patch.object(api, 'measure_local_gain_db', return_value=(None, False)), \
                    contextlib.redirect_stdout(io.StringIO()) as out_yt:
                api.handle_request({
                    'command': 'download_track',
                    'url': 'https://music.youtube.com/watch?v=dQw4w9WgXcQ',
                    'videoId': 'dQw4w9WgXcQ',
                    'songsPath': tmpdir,
                    'callId': 'dt-yt-unmeasured',
                })
            final_yt = last_success(out_yt)
            self.assertEqual(final_yt['gainDb'], 0.0)
            self.assertFalse(final_yt['gainMeasured'])

            # download_direct yt_api success path тоже отдает gainMeasured
            with patch.object(api.requests, 'get', return_value=_FakeResponse(b'yt-api-audio', 200, {'Content-Length': '12'})), \
                    patch.object(local_media, 'measure_loudness_full', return_value=(1.25, -1.0)), \
                    contextlib.redirect_stdout(io.StringIO()) as out_ytapi:
                api.handle_request({
                    'command': 'download_direct',
                    'url': 'https://www.youtube.com/api/timedtext?foo=1',
                    'videoId': 'dQw4w9WgXcQ',
                    'songsPath': tmpdir,
                    'callId': 'dd-ytapi-ok',
                })
            final_ytapi = last_success(out_ytapi)
            self.assertAlmostEqual(final_ytapi['gainDb'], 1.25)
            self.assertTrue(final_ytapi['gainMeasured'])


class SoundCloudThumbFallbackContract(unittest.TestCase):
    def test_sc_pick_track_thumb_fallback_order_and_default_avatar_filter(self):
        pick = soundcloud._sc_pick_track_thumb
        self.assertEqual(
            pick({
                'artwork_url': 'https://i1.sndcdn.com/artworks-1-large.jpg',
                'user': {'avatar_url': 'https://i1.sndcdn.com/avatars-1-large.jpg'},
            }),
            'https://i1.sndcdn.com/artworks-1-t500x500.jpg',
        )
        self.assertEqual(
            pick({
                'artwork_url': None,
                'user': {'avatar_url': 'https://i1.sndcdn.com/avatars-1-large.jpg'},
            }),
            'https://i1.sndcdn.com/avatars-1-t500x500.jpg',
        )
        self.assertEqual(
            pick({'artwork_url': ''}, fallback_user={'avatar_url': 'https://i1.sndcdn.com/avatars-2-large.jpg'}),
            'https://i1.sndcdn.com/avatars-2-t500x500.jpg',
        )
        self.assertEqual(
            pick({
                'artwork_url': None,
                'user': {'avatar_url': 'https://a1.sndcdn.com/images/default_avatar_large.png'},
            }),
            '',
        )
        self.assertEqual(
            pick({'artwork_url': None}, fallback_user={'avatar_url': 'https://a1.sndcdn.com/images/default_avatar_large.png'}),
            '',
        )

    def test_sc_pick_track_thumb_guards_non_dict_users_and_non_string_urls(self):
        pick = soundcloud._sc_pick_track_thumb
        av_large = 'https://i1.sndcdn.com/avatars-safe-large.jpg'
        av_500 = 'https://i1.sndcdn.com/avatars-safe-t500x500.jpg'

        # Не-строковый truthy artwork_url игнорируется и откатывается к аватару автора
        self.assertEqual(
            pick({'artwork_url': 12345, 'user': {'avatar_url': av_large}}),
            av_500,
        )
        self.assertEqual(
            pick({'artwork_url': {'nested': True}, 'user': {'avatar_url': 999}}, fallback_user={'avatar_url': av_large}),
            av_500,
        )
        # Не-dict truthy user / fallback_user не падают с AttributeError
        self.assertEqual(
            pick({'artwork_url': None, 'user': 'invalid-user'}, fallback_user={'avatar_url': av_large}),
            av_500,
        )
        self.assertEqual(
            pick({'artwork_url': None, 'user': ['bad']}, fallback_user=42),
            '',
        )
        self.assertEqual(
            pick({'artwork_url': 777, 'user': None}, fallback_user='not-a-dict'),
            '',
        )
        self.assertEqual(pick('not-a-dict', fallback_user={'avatar_url': av_large}), '')

    def test_artist_pagination_obeys_cursor_and_does_not_repeat_pages(self):
        def run(cancel):
            calls, emitted = [], []
            def get(path, params):
                if path == '/resolve':
                    return {'id': 42, 'username': 'Artist'}
                if not path.startswith('/users/42/tracks?'):
                    return {}
                calls.append(path)
                return {
                    'next_href': 'https://api-v2.soundcloud.com/users/42/tracks?cursor=next',
                    'collection': [{'id': len(calls), 'title': 'Track',
                                    'permalink_url': f'https://soundcloud.com/artist/{len(calls)}'}]
                }
            ctx = CommandContext('artist', emitted.append, lambda: None, lambda: None, cancel)
            sc = soundcloud.SoundCloudCommands(get, lambda _: {}, lambda: None)
            sc.get_soundcloud_artist({'url': 'https://soundcloud.com/artist'}, ctx)
            self.assertEqual(len(emitted[-1]['results']), len(calls))
            return calls
        self.assertEqual(run(lambda: False), ['/users/42/tracks?limit=200', '/users/42/tracks?cursor=next'])
        self.assertEqual(run(lambda: True), [])

    def test_soundcloud_builders_apply_avatar_fallback(self):
        avatar_large = 'https://i1.sndcdn.com/avatars-artist-large.jpg'
        avatar_500 = 'https://i1.sndcdn.com/avatars-artist-t500x500.jpg'
        default_av = 'https://a1.sndcdn.com/images/default_avatar_large.png'

        def fake_get(path, params, oauth_token=None):
            if path == '/resolve' and params.get('url') == 'https://soundcloud.com/artist':
                return {'id': 1, 'username': 'Art', 'permalink_url': 'https://soundcloud.com/artist', 'avatar_url': avatar_large}
            if path.startswith('/users/1/tracks'):
                return {'collection': [
                    {'id': 10, 'permalink_url': 'https://soundcloud.com/artist/t1', 'title': 'T1', 'duration': 60000, 'artwork_url': None, 'user': {'username': 'Art'}},
                    {'id': 11, 'permalink_url': 'https://soundcloud.com/artist/t2', 'title': 'T2', 'duration': 60000, 'artwork_url': None, 'user': {'username': 'Art', 'avatar_url': default_av}},
                ]}
            if path == '/users/1/albums':
                return {'collection': [{'permalink_url': 'https://soundcloud.com/artist/sets/a1', 'title': 'A1', 'artwork_url': None, 'track_count': 2, 'created_at': '2025-01-01'}]}
            if path == '/users/1/playlists':
                return {'collection': [{'permalink_url': 'https://soundcloud.com/artist/sets/p1', 'title': 'P1', 'artwork_url': None, 'track_count': 3}]}
            if path == '/users/1/followings':
                return {'collection': []}
            if path == '/search/users':
                return {'collection': []}
            if path == '/search/albums':
                return {'collection': [{'permalink_url': 'https://soundcloud.com/artist/sets/sa', 'title': 'SA', 'artwork_url': None, 'user': {'username': 'Art', 'avatar_url': avatar_large}}]}
            if path == '/me':
                return {'id': 42}
            if path == '/playlists/99':
                return {'title': 'PL', 'artwork_url': None, 'user': {'avatar_url': avatar_large}, 'tracks': [
                    {'id': 20, 'permalink_url': 'https://soundcloud.com/artist/pt', 'title': 'PT', 'duration': 30000, 'artwork_url': None, 'user': {'username': 'Art', 'avatar_url': avatar_large}},
                ]}
            if path == '/tracks' and params.get('ids') == '20':
                return [{'id': 20, 'permalink_url': 'https://soundcloud.com/artist/pt', 'title': 'PT', 'duration': 30000, 'artwork_url': None, 'user': {'username': 'Art', 'avatar_url': avatar_large}}]
            if path == '/tracks/10/related':
                return {'collection': [{'id': 30, 'permalink_url': 'https://soundcloud.com/artist/rel', 'title': 'Rel', 'duration': 45000, 'artwork_url': None, 'user': {'username': 'Art', 'avatar_url': avatar_large}}]}
            if path == '/resolve' and params.get('url') == 'https://soundcloud.com/artist/sets/pl':
                return {'id': 99, 'user': {'avatar_url': avatar_large}}
            if path == '/resolve' and params.get('url') == 'https://soundcloud.com/artist/t1':
                return {'kind': 'track', 'id': 10, 'title': 'T1', 'duration': 60000, 'artwork_url': None, 'user': {'username': 'Art', 'avatar_url': avatar_large, 'permalink_url': 'https://soundcloud.com/artist'}}
            return None

        sc = soundcloud.SoundCloudCommands(fake_get, lambda tok=None: {}, lambda: 'cid')

        def run_cmd(fn, req):
            emitted = []
            ctx = CommandContext('c1', emitted.append, lambda: None, lambda: None, lambda: False)
            fn(req, ctx)
            return emitted[-1]

        art = run_cmd(sc.get_soundcloud_artist, {'url': 'https://soundcloud.com/artist'})
        by_id = {t['scId']: t for t in art['results']}
        self.assertEqual(by_id['10']['thumbUrl'], avatar_500)
        self.assertEqual(by_id['11']['thumbUrl'], '')
        self.assertEqual(art['albums'][0]['thumbUrl'], avatar_500)
        self.assertEqual(art['playlists'][0]['thumbUrl'], avatar_500)

        extra = run_cmd(sc.search_soundcloud_extra, {'query': 'art'})
        self.assertEqual(extra['albums'][0]['thumbUrl'], avatar_500)
        native_extra = run_cmd(sc.search_soundcloud_extra, {'query': 'art', 'nativeEnvelope': True})
        self.assertNotIn('artists', native_extra)
        self.assertNotIn('albums', native_extra)
        self.assertEqual(native_extra['soundcloudExtra'], {'artists': extra['artists'], 'albums': extra['albums']})

        st = run_cmd(sc.sc_station_tracks, {'id': '99'})
        self.assertEqual(st['results'][0]['thumbUrl'], avatar_500)

        rec = run_cmd(sc.sc_recommendations, {'scId': '10'})
        self.assertEqual(rec['results'][0]['thumbUrl'], avatar_500)

        pl = run_cmd(sc.get_soundcloud_playlist, {'url': 'https://soundcloud.com/artist/sets/pl'})
        self.assertEqual(pl['thumbUrl'], avatar_500)
        self.assertEqual(pl['tracks'][0]['thumbUrl'], avatar_500)

        res = run_cmd(sc.resolve_sc_track, {'url': 'https://soundcloud.com/artist/t1'})
        self.assertEqual(res['thumbUrl'], avatar_500)

        fake_likes_resp = MagicMock(status_code=200, ok=True)
        fake_likes_resp.json.return_value = {
            'collection': [{
                'created_at': '2026-01-01T00:00:00Z',
                'track': {
                    'id': 50,
                    'permalink_url': 'https://soundcloud.com/artist/liked',
                    'title': 'Liked',
                    'duration': 50000,
                    'artwork_url': None,
                    'user': {'username': 'Art', 'avatar_url': avatar_large, 'permalink_url': 'https://soundcloud.com/artist'},
                },
            }],
            'next_href': None,
        }
        with patch.object(soundcloud.requests, 'get', return_value=fake_likes_resp):
            liked = run_cmd(sc.sc_liked_tracks, {'token': 'tok'})
        self.assertEqual(liked['results'][0]['thumbUrl'], avatar_500)


class LyricsCancellationContract(unittest.TestCase):
    def test_get_lyrics_returns_cancelled_immediately_when_already_cancelled(self):
        emitted = []
        ctx = CommandContext('lyr-pre', emitted.append, MagicMock(), MagicMock(), lambda: True)
        with patch.object(lyrics.requests, 'get') as mock_get, \
                patch.object(lyrics, 'fetch_genius_lyrics') as mock_genius, \
                patch.object(lyrics, 'fetch_lyrics_ovh') as mock_ovh:
            lyrics.get_lyrics({'artist': 'Radiohead', 'title': 'Creep', 'videoId': 'vid1', 'yandexId': '123'}, ctx)
        mock_get.assert_not_called()
        mock_genius.assert_not_called()
        mock_ovh.assert_not_called()
        ctx.get_yandex_client.assert_not_called()
        self.assertEqual(emitted, [{'status': 'error', 'message': 'Cancelled by client', 'callId': 'lyr-pre'}])

    def test_get_lyrics_cancels_parallel_race_without_blocking_on_slow_providers(self):
        entered = Event()
        release = Event()
        cancelled = Event()
        emitted = []

        def slow_get(*args, **kwargs):
            entered.set()
            release.wait(timeout=5)
            return MagicMock(status_code=404)

        class SlowYT:
            def get_watch_playlist(self, **kwargs):
                entered.set()
                release.wait(timeout=5)
                return None

        ctx = CommandContext('lyr-race', emitted.append, lambda: SlowYT(), lambda: None, cancelled.is_set)
        fake_sl = MagicMock()
        fake_sl.search.side_effect = lambda *a, **kw: (entered.set(), release.wait(timeout=5), None)[-1]

        t0 = time.monotonic()
        try:
            with patch.object(lyrics.requests, 'get', side_effect=slow_get), \
                    patch.dict('sys.modules', {'syncedlyrics': fake_sl}), \
                    patch.object(lyrics, 'fetch_genius_lyrics') as mock_genius, \
                    patch.object(lyrics, 'fetch_lyrics_ovh') as mock_ovh:
                worker = Thread(
                    target=lyrics.get_lyrics,
                    args=({'artist': 'Artist', 'title': 'Song', 'videoId': 'vid1'}, ctx),
                )
                worker.start()
                self.assertTrue(entered.wait(timeout=2))
                cancelled.set()
                worker.join(timeout=1.5)
                elapsed = time.monotonic() - t0
                self.assertFalse(worker.is_alive(), 'get_lyrics hung waiting for slow providers after cancel')
                self.assertLess(elapsed, 1.5)
                mock_genius.assert_not_called()
                mock_ovh.assert_not_called()
        finally:
            release.set()

        self.assertEqual(emitted, [{'status': 'error', 'message': 'Cancelled by client', 'callId': 'lyr-race'}])

    def test_get_lyrics_returns_synced_hit_without_waiting_for_slow_providers(self):
        release = Event()
        emitted = []

        def fast_exact_slow_search(url, *args, **kwargs):
            if '/api/get' in url:
                resp = MagicMock(status_code=200)
                resp.json.return_value = {'plainLyrics': 'hello', 'syncedLyrics': '[00:01.00]hello'}
                return resp
            release.wait(timeout=5)
            return MagicMock(status_code=404)

        class SlowYT:
            def get_watch_playlist(self, **kwargs):
                release.wait(timeout=5)
                return None

        ctx = CommandContext('lyr-fast', emitted.append, lambda: SlowYT(), lambda: None, lambda: False)
        fake_sl = MagicMock()
        fake_sl.search.side_effect = lambda *a, **kw: (release.wait(timeout=5), None)[-1]

        t0 = time.monotonic()
        try:
            with patch.object(lyrics.requests, 'get', side_effect=fast_exact_slow_search), \
                    patch.dict('sys.modules', {'syncedlyrics': fake_sl}):
                lyrics.get_lyrics({'artist': 'Artist', 'title': 'Song', 'videoId': 'vid1'}, ctx)
            elapsed = time.monotonic() - t0
        finally:
            release.set()

        self.assertLess(elapsed, 1.5)
        self.assertEqual(len(emitted), 1)
        self.assertEqual(emitted[0]['status'], 'ok')
        self.assertEqual(emitted[0]['syncedLyrics'], '[00:01.00]hello')

    def test_fetch_genius_lyrics_stops_between_queries_when_cancelled(self):
        calls = []
        cancelled = Event()

        def fake_get(url, *args, **kwargs):
            calls.append((url, kwargs.get('params')))
            cancelled.set()
            resp = MagicMock(status_code=200)
            resp.json.return_value = {'response': {'sections': []}}
            return resp

        with patch.object(lyrics.requests, 'get', side_effect=fake_get):
            res = lyrics.fetch_genius_lyrics('Artist', 'Title (Alt)', is_cancelled=cancelled.is_set)
        self.assertIsNone(res)
        self.assertEqual(len(calls), 1)

    def test_api_cancel_command_propagates_to_get_lyrics_via_handle_request(self):
        entered = Event()
        release = Event()

        def slow_get(*args, **kwargs):
            entered.set()
            release.wait(timeout=5)
            return MagicMock(status_code=404)

        fake_sl = MagicMock()
        fake_sl.search.side_effect = lambda *a, **kw: (entered.set(), release.wait(timeout=5), None)[-1]

        try:
            with patch.object(lyrics.requests, 'get', side_effect=slow_get), \
                    patch.dict('sys.modules', {'syncedlyrics': fake_sl}), \
                    patch.object(lyrics, 'fetch_genius_lyrics') as mock_genius, \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                worker = Thread(
                    target=api.handle_request,
                    args=({'command': 'get_lyrics', 'artist': 'A', 'title': 'T', 'callId': 'lyr-api-cancel'},),
                )
                worker.start()
                self.assertTrue(entered.wait(timeout=2))
                api.handle_request({'command': 'cancel', 'callId': 'lyr-api-cancel'})
                worker.join(timeout=1.5)
                self.assertFalse(worker.is_alive())
                mock_genius.assert_not_called()
            # Отмененный вызов не должен ничего писать в stdout
            self.assertEqual(out.getvalue().strip(), '')
        finally:
            release.set()

    def test_get_lyrics_cancels_after_yandex_and_before_ovh_fallback(self):
        # 1) Отмена во время Yandex lookup не идет дальше в параллельные провайдеры
        cancelled = Event()
        emitted = []

        class FakeYandexClient:
            def tracks_lyrics(self, track_id, format_='LRC'):
                cancelled.set()
                return MagicMock(download_url='https://yandex.example/lrc')

        ctx = CommandContext('lyr-ya', emitted.append, MagicMock(), lambda: FakeYandexClient(), cancelled.is_set)
        with patch.object(lyrics.requests, 'get') as mock_get, \
                patch.object(lyrics, 'fetch_genius_lyrics') as mock_genius:
            lyrics.get_lyrics({'artist': 'A', 'title': 'T', 'yandexId': '777'}, ctx)
        mock_get.assert_not_called()
        mock_genius.assert_not_called()
        self.assertEqual(emitted, [{'status': 'error', 'message': 'Cancelled by client', 'callId': 'lyr-ya'}])

        # 2) Отмена во время Genius не запускает lyrics.ovh
        cancelled2 = Event()
        emitted2 = []
        ctx2 = CommandContext('lyr-ovh', emitted2.append, lambda: None, lambda: None, cancelled2.is_set)

        def fake_genius(artist, title, is_cancelled=None):
            cancelled2.set()
            return None

        fake_sl = MagicMock()
        fake_sl.search.return_value = None
        with patch.object(lyrics.requests, 'get', return_value=MagicMock(status_code=404)), \
                patch.dict('sys.modules', {'syncedlyrics': fake_sl}), \
                patch.object(lyrics, 'fetch_genius_lyrics', side_effect=fake_genius), \
                patch.object(lyrics, 'fetch_lyrics_ovh') as mock_ovh:
            lyrics.get_lyrics({'artist': 'A', 'title': 'T'}, ctx2)
        mock_ovh.assert_not_called()
        self.assertEqual(emitted2, [{'status': 'error', 'message': 'Cancelled by client', 'callId': 'lyr-ovh'}])


class SoundCloudAuthContract(unittest.TestCase):
    def test_sc_login_error_codes_are_distinct_and_sanitized(self):
        for result, code, message in [
            ((None, None), 'cancelled', 'SoundCloud login closed'),
            (TimeoutError('sensitive browser diagnostic'), 'timeout', 'SoundCloud sign-in timed out'),
            (RuntimeError('sensitive browser diagnostic'), 'browser_unavailable', 'SoundCloud browser unavailable'),
        ]:
            with self.subTest(code=code), \
                    patch.object(api, '_sc_nodriver_login', side_effect=[result]), \
                    contextlib.redirect_stderr(io.StringIO()) as err, \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                api.handle_request({'command': 'sc_setup_profile', 'callId': 'login-test'})
                self.assertEqual(json.loads(out.getvalue()), {
                    'status': 'error', 'code': code, 'message': message, 'callId': 'login-test',
                })
                self.assertNotIn('sensitive browser diagnostic', err.getvalue())

    def test_sc_login_does_not_replace_an_invalid_explicit_browser(self):
        with patch.object(api.os.path, 'isfile', return_value=False), \
                patch.object(api, '_sc_default_browser_path', return_value='fallback.exe') as fallback:
            with self.assertRaisesRegex(RuntimeError, '^SoundCloud browser unavailable$'):
                api._resolve_sc_browser_path('selected.exe', strict_override=True)
            fallback.assert_not_called()
            self.assertEqual(api._resolve_sc_browser_path(strict_override=True), 'fallback.exe')

    def test_sc_login_distinguishes_closed_browser_from_deadline(self):
        browser = MagicMock(stopped=True)
        browser.get = AsyncMock()
        driver = MagicMock()
        driver.start = AsyncMock(return_value=browser)

        async def elapsed(coro, timeout):
            coro.close()
            self.assertEqual(timeout, 600)
            raise TimeoutError

        with patch.dict('sys.modules', {'nodriver': driver}), \
                patch.object(api, '_resolve_sc_browser_path', return_value='fixture.exe'):
            self.assertEqual(api._sc_nodriver_login('unused'), (None, None))
            browser.stop.assert_called_once_with()
            with patch('asyncio.wait_for', side_effect=elapsed):
                with self.assertRaises(TimeoutError):
                    api._sc_nodriver_login('unused')

    def test_sc_login_window_uses_validated_monitor_bounds_and_mute(self):
        self.assertEqual(api._sc_login_args([-1450, 536, 980, 760]), [
            '--mute-audio', '--window-position=-1450,536', '--window-size=980,760'])
        for bounds in (None, {}, [1, 2, 0, 90], [1, 2, True, 4], ['--flag', 1, 2, 3]):
            self.assertEqual(api._sc_login_args(bounds), ['--mute-audio'])

    def test_sc_me_distinguishes_denial_and_rate_limit_from_invalid_login(self):
        for status in (403, 429):
            fake_resp = MagicMock(status_code=status, ok=False)
            with patch.object(api, 'get_sc_client_id', return_value='cid-1'), \
                    patch.object(api.requests, 'get', return_value=fake_resp):
                emitted = []
                ctx = CommandContext('sc-status', emitted.append, lambda: None, lambda: None, lambda: False)
                sc = soundcloud.SoundCloudCommands(api._sc_api_get, lambda: None, lambda _: {})
                sc.sc_me({'token': 'fixture'}, ctx)
                self.assertEqual(emitted[-1]['status'], 'error')
                self.assertEqual(emitted[-1]['message'], 'HTTP ' + str(status))

    def test_sc_api_get_raises_unauthorized_when_token_gets_401(self):
        fake_resp = MagicMock(status_code=401, ok=False)
        with patch.object(api, 'get_sc_client_id', return_value='cid-1') as mock_cid, \
                patch.object(api.requests, 'get', return_value=fake_resp):
            with self.assertRaises(soundcloud.ScUnauthorizedError):
                api._sc_api_get('/me', {}, oauth_token='expired-jwt')
        # Не скрапим client_id повторно на 401 с токеном - этим управляет refresh-цепочка.
        mock_cid.assert_called_once_with()

    def test_soundcloud_commands_emit_unauthorized_and_never_wipe_meta_on_error(self):
        def run_cmd(sc, fn, req):
            emitted = []
            ctx = CommandContext('sc-auth', emitted.append, lambda: None, lambda: None, lambda: False)
            fn(req, ctx)
            return emitted[-1]

        def raising_get(*_args, **_kwargs):
            raise soundcloud.ScUnauthorizedError('HTTP 401')

        sc_401 = soundcloud.SoundCloudCommands(raising_get, lambda tok=None: {}, lambda: 'cid')
        self.assertEqual(run_cmd(sc_401, sc_401.sc_me, {'token': 'bad'})['status'], 'unauthorized')
        self.assertEqual(run_cmd(sc_401, sc_401.sc_liked_ids, {'token': 'bad'})['status'], 'unauthorized')
        self.assertEqual(run_cmd(sc_401, sc_401.sc_liked_tracks, {'token': 'bad'})['status'], 'unauthorized')
        self.assertEqual(run_cmd(sc_401, sc_401.sc_liked_meta, {'token': 'bad'})['status'], 'unauthorized')
        self.assertEqual(run_cmd(sc_401, sc_401.sc_wave_stations, {'token': 'bad'})['status'], 'unauthorized')
        self.assertEqual(run_cmd(sc_401, sc_401.sc_station_tracks, {'id': '1', 'token': 'bad'})['status'], 'unauthorized')
        self.assertEqual(run_cmd(sc_401, sc_401.sc_recommendations, {'scId': '1', 'token': 'bad'})['status'], 'unauthorized')

        # При 401 на странице track_likes (даже если /me еще прошел) тоже отдаем unauthorized
        sc_page_401 = soundcloud.SoundCloudCommands(lambda p, *a, **kw: {'id': 42} if p == '/me' else None, lambda tok=None: {}, lambda: 'cid')
        with patch.object(soundcloud.requests, 'get', return_value=MagicMock(status_code=401, ok=False)):
            self.assertEqual(run_cmd(sc_page_401, sc_page_401.sc_liked_ids, {'token': 'tok'})['status'], 'unauthorized')
            self.assertEqual(run_cmd(sc_page_401, sc_page_401.sc_liked_tracks, {'token': 'tok'})['status'], 'unauthorized')

        # При сетевом сбое /me (None) sc_liked_meta и sc_liked_tracks возвращают error, а не пустой ok
        sc_net_err = soundcloud.SoundCloudCommands(lambda *_a, **_kw: None, lambda tok=None: {}, lambda: 'cid')
        self.assertEqual(run_cmd(sc_net_err, sc_net_err.sc_liked_meta, {'token': 'tok'})['status'], 'error')
        self.assertEqual(run_cmd(sc_net_err, sc_net_err.sc_me, {'token': 'tok'})['status'], 'error')
        self.assertEqual(run_cmd(sc_net_err, sc_net_err.sc_liked_tracks, {'token': 'tok'})['status'], 'error')

    def test_soundcloud_short_link_classifies_native_entity_in_one_resolve(self):
        short_url = 'https://on.soundcloud.com/fixture'
        for kind, attrs, entity_kind, url in (
            ('user', {}, 'artist', 'https://soundcloud.com/fixture'),
            ('playlist', {'is_album': True}, 'album', 'https://soundcloud.com/fixture/sets/album'),
            ('playlist', {'set_type': 'album'}, 'album', 'https://soundcloud.com/fixture/sets/album-2'),
            ('playlist', {}, 'playlist', 'https://soundcloud.com/fixture/sets/playlist'),
        ):
            with self.subTest(kind=kind, url=url):
                get = MagicMock(return_value={'kind': kind, 'permalink_url': url, **attrs})
                sc = soundcloud.SoundCloudCommands(get, lambda _tok=None: {}, lambda: 'cid')
                results = []
                ctx = CommandContext('sc-short-link', results.append, lambda: None, lambda: None, lambda: False)
                sc.resolve_sc_track({'url': short_url, 'includeEntity': True}, ctx)
                get.assert_called_once_with('/resolve', {'url': short_url})
                self.assertEqual(results[-1]['resolvedSoundcloudKind'], entity_kind)
                self.assertEqual(results[-1]['resolvedSoundcloudUrl'], url)
                sc.resolve_sc_track({'url': short_url}, ctx)
                self.assertEqual(results[-1]['status'], 'error')

    def test_soundcloud_playlist_hydrates_stubs_without_reordering(self):
        def track(id, **fields):
            return {
                'id': id, 'title': f'Track {id}',
                'permalink_url': f'https://soundcloud.com/artist/track-{id}',
                'user': {'username': 'Track author'}, **fields,
            }

        def get(path, params, **_kwargs):
            if path == '/resolve':
                return {'id': 42, 'user': {'username': 'Playlist owner'}, 'track_count': 7}
            if path == '/playlists/42':
                return {
                    'title': 'Fixture',
                    'tracks': [track(1), {'id': 2}, track(3), {'id': 4}, track(5), track(6), track(7)],
                }
            if path == '/tracks' and params.get('ids') == '2,4':
                return [track(4), track(2)]
            self.fail(f'Unexpected metadata request: {path}')

        sc = soundcloud.SoundCloudCommands(get, lambda _tok=None: {}, lambda: 'cid')
        results = []
        ctx = CommandContext('sc-playlist', results.append, lambda: None, lambda: None, lambda: False)
        sc.get_soundcloud_playlist({'url': 'https://soundcloud.com/owner/sets/fixture', 'includeUnavailable': True}, ctx)
        page = results[-1]
        self.assertEqual(page['status'], 'ok')
        self.assertEqual([row['scId'] for row in page['tracks']], list('1234567'))
        self.assertEqual(page['artist'], 'Playlist owner')
        self.assertEqual(page['trackCount'], 7)
        self.assertEqual(page['unavailableCount'], 0)

    def test_soundcloud_playlist_keeps_unavailable_positions_and_legacy_rows_playable(self):
        get = MagicMock(side_effect=[
            {'id': 42},
            {'title': 'Fixture', 'track_count': 5, 'tracks': [
                {'id': 10, 'title': 'First', 'permalink_url': 'https://soundcloud.com/artist/first'},
                {'urn': 'soundcloud:tracks:11'},
                {'id': 12, 'title': 'Blocked', 'permalink_url': 'https://soundcloud.com/artist/blocked', 'access': 'blocked'},
                None,
            ]},
            {'collection': []},
        ] * 2)
        sc = soundcloud.SoundCloudCommands(get, lambda _tok=None: {}, lambda: 'cid')
        results = []
        ctx = CommandContext('sc-playlist-partial', results.append, lambda: None, lambda: None, lambda: False)
        url = 'https://soundcloud.com/owner/sets/fixture'
        sc.get_soundcloud_playlist({'url': url, 'includeUnavailable': True}, ctx)
        page = results[-1]
        self.assertEqual(page['status'], 'ok')
        self.assertEqual(page['trackCount'], 5)
        self.assertEqual(page['unavailableCount'], 4)
        self.assertEqual([row['scId'] for row in page['tracks']], ['10', '11', '12', ''])
        self.assertEqual([row['isAvailable'] for row in page['tracks']], [True, False, False, False])
        self.assertEqual(get.call_args_list[2].args, ('/tracks', {'ids': '11'}))

        sc.get_soundcloud_playlist({'url': url}, ctx)
        self.assertEqual([row['scId'] for row in results[-1]['tracks']], ['10'])
        self.assertEqual(results[-1]['unavailableCount'], 4)

    def test_sc_login_cookies_allow_only_soundcloud_domains(self):
        real = MagicMock(domain='.soundcloud.com', value='mock-token')
        real.name = 'oauth_token'
        refresh = MagicMock(domain='soundcloud.com', value='mock-refresh')
        refresh.name = 'oauth_refresh_token'
        for domain in ('soundcloud.com.example.invalid', 'notsoundcloud.com', '.example.invalid'):
            with self.subTest(domain=domain):
                other = MagicMock(domain=domain, value='unrelated-cookie')
                other.name = 'oauth_token'
                self.assertEqual(api._sc_login_cookies([other]), (None, None))
                self.assertEqual(api._sc_login_cookies([other, real, refresh]), ('mock-token', 'mock-refresh'))

    def test_sc_authenticated_api_does_not_follow_redirects(self):
        response = MagicMock(status_code=302, ok=True)
        with patch.object(api, 'get_sc_client_id', return_value='mock-client'), \
                patch.object(api.requests, 'get', return_value=response) as get:
            self.assertIsNone(api._sc_api_get('/me', {}, oauth_token='mock-token'))
        get.assert_called_once()
        self.assertIs(get.call_args.kwargs['allow_redirects'], False)
        response.json.assert_not_called()

    def test_sc_likes_does_not_send_credentials_to_untrusted_pagination(self):
        sc = soundcloud.SoundCloudCommands(lambda *_a, **_kw: {'id': 42}, lambda _tok=None: {}, lambda: 'cid')
        for command in (sc.sc_liked_tracks, sc.sc_liked_ids):
            for target in (
                'https://api-v2.soundcloud.com.example.invalid/next',
                'https://api-v2.soundcloud.com@example.invalid/next',
                'https://api-v2.soundcloud.com:443/next',
                'http://api-v2.soundcloud.com/next',
            ):
                with self.subTest(command=command.__name__, target=target):
                    emitted = []
                    ctx = CommandContext('sc-likes', emitted.append, lambda: None, lambda: None, lambda: False)
                    first = MagicMock(status_code=200, ok=True)
                    first.json.return_value = {'collection': [], 'next_href': target}
                    with patch.object(soundcloud.requests, 'get', return_value=first) as get:
                        command({'token': 'mock'}, ctx)
                    get.assert_called_once()
                    self.assertIs(get.call_args.kwargs['allow_redirects'], False)
                    self.assertEqual(emitted[-1]['status'], 'error')

    def test_sc_likes_refuses_redirects_on_valid_api_origin(self):
        sc = soundcloud.SoundCloudCommands(lambda *_a, **_kw: {'id': 42}, lambda _tok=None: {}, lambda: 'cid')
        for command in (sc.sc_liked_tracks, sc.sc_liked_ids):
            emitted = []
            ctx = CommandContext('sc-likes', emitted.append, lambda: None, lambda: None, lambda: False)
            page = MagicMock(status_code=302, ok=True)
            with patch.object(soundcloud.requests, 'get', return_value=page) as get:
                command({'token': 'mock'}, ctx)
            get.assert_called_once()
            self.assertIs(get.call_args.kwargs['allow_redirects'], False)
            self.assertEqual(emitted[-1]['status'], 'error')
            page.json.assert_not_called()

    def test_sc_liked_tracks_reports_partial_snapshot(self):
        sc = soundcloud.SoundCloudCommands(lambda *_a, **_kw: {'id': 42}, lambda _tok=None: {}, lambda: 'cid')
        track = {'track': {'urn': 'soundcloud:tracks:123', 'permalink_url': 'https://soundcloud.com/artist/track'}}
        for collection, next_href, complete in (
            ([track], None, True),
            ([track, None], None, False),
            ([track], 'https://api-v2.soundcloud.com/users/42/track_likes?cursor=more', False),
        ):
            emitted = []
            ctx = CommandContext('sc-likes', emitted.append, lambda: None, lambda: None, lambda: False)
            page = MagicMock(status_code=200, ok=True)
            page.json.return_value = {'collection': collection, 'next_href': next_href}
            with patch.object(soundcloud.requests, 'get', return_value=page):
                sc.sc_liked_tracks({'token': 'mock'}, ctx)
            self.assertEqual(emitted[-1]['status'], 'ok')
            self.assertEqual(emitted[-1]['complete'], complete)
            self.assertEqual(emitted[-1]['results'][0]['scId'], 'soundcloud:tracks:123')

    def test_sc_wave_stations_supports_system_playlists_and_fallback(self):
        def run_cmd(sc, fn, req):
            emitted = []
            ctx = CommandContext('sc-wave', emitted.append, lambda: None, lambda: None, lambda: False)
            fn(req, ctx)
            return emitted[-1]

        mixed_payload = {
            'collection': [
                {
                    'urn': 'soundcloud:selections:buzzing',
                    'items': {'collection': [
                        {'id': 999, 'title': 'Buzzing Mix', 'track_count': 50, 'artwork_url': 'https://i1.sndcdn.com/art-large.jpg'},
                    ]},
                },
                {
                    'urn': 'soundcloud:selections:trending-by-genre-playlists',
                    'items': {'collection': [
                        {
                            'id': 'soundcloud:system-playlists:trending-by-genre:trap',
                            'urn': 'soundcloud:system-playlists:trending-by-genre:trap',
                            'kind': 'system-playlist',
                            'title': 'Trap',
                            'artwork_url': None,
                            'calculated_artwork_url': 'https://i1.sndcdn.com/artworks-trap-large.jpg',
                            'tracks': [{'id': 101}, {'id': 102}],
                        },
                        {
                            'id': 'soundcloud:system-playlists:trending-by-genre:empty',
                            'kind': 'system-playlist',
                            'title': 'No Cover',
                            'artwork_url': None,
                            'calculated_artwork_url': None,
                            'tracks': [],
                        },
                    ]},
                },
            ]
        }
        sc = soundcloud.SoundCloudCommands(lambda p, *a, **kw: mixed_payload if p == '/mixed-selections' else None, lambda tok=None: {}, lambda: 'cid')
        res = run_cmd(sc, sc.sc_wave_stations, {})
        self.assertEqual(res['status'], 'ok')
        self.assertEqual(len(res['stations']), 1)
        self.assertEqual(res['stations'][0]['id'], 'soundcloud:system-playlists:trending-by-genre:trap')
        self.assertEqual(res['stations'][0]['title'], 'Trap')
        self.assertIn('-t500x500.', res['stations'][0]['thumbUrl'])

        # Если trending-by-genre пуст, подхватываем остальные подборки из mixed-selections
        fallback_payload = {
            'collection': [
                {
                    'urn': 'soundcloud:selections:buzzing',
                    'items': {'collection': [
                        {'id': 777, 'title': 'Buzzing Electronic', 'track_count': 50, 'artwork_url': 'https://i1.sndcdn.com/buzz-large.jpg'},
                    ]},
                },
            ]
        }
        sc_fb = soundcloud.SoundCloudCommands(lambda p, *a, **kw: fallback_payload, lambda tok=None: {}, lambda: 'cid')
        res_fb = run_cmd(sc_fb, sc_fb.sc_wave_stations, {})
        self.assertEqual(res_fb['status'], 'ok')
        self.assertEqual([s['id'] for s in res_fb['stations']], ['777'])

    def test_sc_station_tracks_routes_system_playlist_urn(self):
        seen_paths = []

        def fake_get(path, params=None, oauth_token=None):
            seen_paths.append(path)
            if path == '/system-playlists/soundcloud:system-playlists:trending-by-genre:trap':
                return {'tracks': [{'id': 20}, {'id': 10}]}
            if path == '/tracks':
                return [
                    {'id': 10, 'title': 'Second', 'permalink_url': 'https://soundcloud.com/a/second', 'duration': 180000, 'user': {'username': 'ArtistA'}},
                    {'id': 20, 'title': 'First', 'permalink_url': 'https://soundcloud.com/b/first', 'duration': 120000, 'user': {'username': 'ArtistB'}},
                ]
            return None

        sc = soundcloud.SoundCloudCommands(fake_get, lambda tok=None: {}, lambda: 'cid')
        emitted = []
        ctx = CommandContext('sc-st', emitted.append, lambda: None, lambda: None, lambda: False)
        sc.sc_station_tracks({'id': 'soundcloud:system-playlists:trending-by-genre:trap'}, ctx)
        res = emitted[-1]
        self.assertEqual(res['status'], 'ok')
        self.assertEqual(seen_paths[0], '/system-playlists/soundcloud:system-playlists:trending-by-genre:trap')
        self.assertEqual([t['title'] for t in res['results']], ['First', 'Second'])

    def test_sc_transcoding_priority_and_resolve_stream_hls(self):
        picked = soundcloud._pick_sc_transcodings([
            {'url': 'https://api/abr', 'preset': 'abr_sq', 'snipped': False, 'format': {'protocol': 'hls', 'mime_type': 'audio/mpegurl'}},
            {'url': 'https://api/aac96', 'preset': 'aac_96k', 'snipped': False, 'format': {'protocol': 'hls', 'mime_type': 'audio/mp4; codecs="mp4a.40.2"'}},
            {'url': 'https://api/snipped-mp3', 'preset': 'mp3_0_1', 'snipped': True, 'format': {'protocol': 'progressive', 'mime_type': 'audio/mpeg'}},
            {'url': 'https://api/aac160', 'preset': 'aac_160k', 'snipped': False, 'format': {'protocol': 'hls', 'mime_type': 'audio/mp4; codecs="mp4a.40.2"'}},
        ])
        self.assertEqual([t['preset'] for t in picked], ['aac_160k', 'aac_96k', 'abr_sq', 'mp3_0_1'])

        # resolve_stream: при 401 с протухшим токеном повторяет анонимно и отдает isHls=True
        calls = []

        def fake_get(path, params=None, oauth_token=None):
            calls.append((path, oauth_token))
            if oauth_token:
                raise soundcloud.ScUnauthorizedError('HTTP 401')
            return {
                'title': 'Pozornik',
                'duration': 155000,
                'user': {'username': 'polmateri'},
                'track_authorization': 'ta123',
                'media': {
                    'transcodings': [
                        {'url': 'https://api/tc-160', 'preset': 'aac_160k', 'snipped': False, 'format': {'protocol': 'hls', 'mime_type': 'audio/mp4'}},
                    ]
                },
            }

        sc = soundcloud.SoundCloudCommands(fake_get, lambda tok=None: {}, lambda: 'cid')
        fake_resp = MagicMock(ok=True, status_code=200)
        fake_resp.json.return_value = {'url': 'https://playback.media-streaming.soundcloud.cloud/x/playlist.m3u8?expires=1796382405'}
        with patch.object(soundcloud.requests, 'get', return_value=fake_resp):
            resolved = sc.resolve_stream('https://soundcloud.com/polmateri-sc/pozornik', oauth_token='expired-tok')

        self.assertIsNotNone(resolved)
        self.assertTrue(resolved['isHls'])
        self.assertEqual(resolved['preset'], 'aac_160k')
        self.assertEqual(resolved['artist'], 'polmateri')
        self.assertEqual(calls, [('/resolve', 'expired-tok'), ('/resolve', None)])


class StreamFastPathContract(unittest.TestCase):
    def test_ensure_node_header_limit_appends_without_duplicating(self):
        with patch.dict(os.environ, {}, clear=False):
            os.environ.pop('NODE_OPTIONS', None)
            api._ensure_node_header_limit()
            self.assertEqual(os.environ['NODE_OPTIONS'], api._NODE_HEADER_FLAG)

            os.environ['NODE_OPTIONS'] = '--no-warnings'
            api._ensure_node_header_limit()
            self.assertEqual(os.environ['NODE_OPTIONS'], f'--no-warnings {api._NODE_HEADER_FLAG}')

            os.environ['NODE_OPTIONS'] = '--max-http-header-size=65536'
            api._ensure_node_header_limit()
            self.assertEqual(os.environ['NODE_OPTIONS'], '--max-http-header-size=65536')

    def test_fast_player_response_skips_anon_pot_retry_after_botguard_error(self):
        fake_ytm = MagicMock()
        fake_ytm._send_request.return_value = {'streamingData': {'adaptiveFormats': []}}
        with patch.object(api, 'try_load_auth', return_value=True), \
                patch.object(api, 'get_api', return_value=fake_ytm), \
                patch.object(api, '_bot_check_until', {'auth': 0.0, 'anon': 0.0}), \
                patch.object(api, '_pytubefix_pot', side_effect=api._BotGuardError('boom')) as mock_pot, \
                patch.object(api, '_PtfInnerTube') as mock_it:
            resp, pot = api._fast_player_response('ktT8F-Kbr3I', 'vd', {'playbackContext': {}})
        self.assertIsNone(resp)
        self.assertIsNone(pot)
        # При ошибке botGuard не повторяем минтинг в anon-ветке и не дергаем WEB_MUSIC.
        mock_pot.assert_called_once_with('ktT8F-Kbr3I')
        mock_it.assert_not_called()

    def test_resolve_fast_preserves_state_on_botguard_error_and_invalidates_on_decipher_error(self):
        with patch.object(api, '_fast_paths_on_cooldown', return_value=False), \
                patch.object(api, '_pytubefix_state', return_value=('vd', 'js', 'https://yt/base.js', {})), \
                patch.object(api, '_fast_player_response', side_effect=api._BotGuardError('headers overflow')), \
                patch.object(api, '_invalidate_pytubefix_state') as mock_inv:
            url, loudness, eff, det = api._resolve_fast_with_details('ktT8F-Kbr3I')
        self.assertIsNone(url)
        self.assertEqual(eff, 'ktT8F-Kbr3I')
        mock_inv.assert_not_called()

        fake_resp = {
            'streamingData': {'adaptiveFormats': [{'mimeType': 'audio/webm', 'bitrate': 256000, 'url': 'https://gv'}]},
            'videoDetails': {'title': 'PDD', 'lengthSeconds': '162'},
        }
        with patch.object(api, '_fast_paths_on_cooldown', return_value=False), \
                patch.object(api, '_pytubefix_state', return_value=('vd', 'js', 'https://yt/base.js', {})), \
                patch.object(api, '_fast_player_response', return_value=(fake_resp, 'pot123')), \
                patch.object(api.ptf_extract, 'apply_descrambler', return_value=[{'mimeType': 'audio/webm', 'bitrate': 256000}]), \
                patch.object(api.ptf_extract, 'apply_po_token'), \
                patch.object(api.ptf_extract, 'apply_signature', side_effect=RuntimeError('cipher broken')), \
                patch.object(api, '_invalidate_pytubefix_state') as mock_inv2:
            url2, _, _, _ = api._resolve_fast_with_details('ktT8F-Kbr3I')
        self.assertIsNone(url2)
        mock_inv2.assert_called_once_with()

    def test_player_loudness_accepts_finite_json_numbers_only(self):
        for raw, expected in ((0, 7.0), (0.0, 7.0), (-7.0, 0.0), (-9, -2.0), (0.1, 7.1)):
            with self.subTest(raw=raw):
                response = {'playerConfig': {'audioConfig': {'loudnessDb': raw}}}
                loudness, _, _ = api._extract_player_meta(response)
                self.assertEqual(loudness, expected)

        for raw in (None, '0', True, False, [], {}, float('nan'), float('inf'), float('-inf'), 10**400, -(10**400)):
            with self.subTest(raw=raw):
                response = {'playerConfig': {'audioConfig': {'loudnessDb': raw}}}
                loudness, _, _ = api._extract_player_meta(response)
                self.assertIsNone(loudness)

    def test_get_stream_url_reuses_fast_path_meta_without_duplicate_player_request(self):
        raw_resp = {
            'playerConfig': {'audioConfig': {'loudnessDb': 0.1}},
            'playbackTracking': {
                'videostatsWatchtimeUrl': {'baseUrl': 'https://music.youtube.com/api/stats/watchtime?v=1'},
                'videostatsPlaybackUrl': {'baseUrl': 'https://music.youtube.com/api/stats/playback?v=1'},
            },
            'responseContext': {'mainAppWebResponseContext': {'datasyncId': 'dsid-test'}},
        }
        emitted = []
        ctx = CommandContext('stream-1', emitted.append, MagicMock(), lambda: None, lambda: False)
        with patch.object(api, '_resolve_fast_full', return_value=('https://rr1.googlevideo.com/videoplayback?itag=774', 7.1, 'ktT8F-Kbr3I', {}, raw_resp)), \
                patch.object(api, 'get_api') as mock_get_api, \
                patch.object(api, 'safe_print', side_effect=emitted.append):
            api.get_stream_url({'videoId': 'ktT8F-Kbr3I'}, ctx)
        mock_get_api.assert_not_called()
        self.assertEqual(len(emitted), 1)
        reply = emitted[0]
        self.assertEqual(reply['status'], 'ok')
        self.assertEqual(reply['url'], 'https://rr1.googlevideo.com/videoplayback?itag=774')
        self.assertEqual(reply['loudness'], 7.1)
        self.assertEqual(reply['watchtimeUrl'], 'https://music.youtube.com/api/stats/watchtime?v=1')
        self.assertEqual(reply['playbackUrl'], 'https://music.youtube.com/api/stats/playback?v=1')

    def test_get_preview_url_returns_best_aac_hls_on_hls_only_soundcloud_track(self):
        hls_info = {
            'url': 'https://cf-hls-media.sndcdn.com/playlist/track.m3u8',
            'protocol': 'm3u8_native',
            'ext': 'mp3',
            'title': 'Претендент На Убийство',
            'uploader': 'VILLIAN',
            'formats': [
                {'url': 'https://cf-hls-media.sndcdn.com/playlist/mp3.m3u8', 'protocol': 'm3u8_native', 'ext': 'mp3', 'abr': 128},
                {'url': 'https://cf-hls-media.sndcdn.com/playlist/aac96.m3u8', 'protocol': 'm3u8_native', 'ext': 'm4a', 'format_id': 'hls_aac_96k', 'abr': 96},
                {'url': 'https://cf-hls-media.sndcdn.com/playlist/aac160.m3u8', 'protocol': 'm3u8_native', 'ext': 'm4a', 'format_id': 'hls_aac_160k', 'abr': 160},
            ],
        }
        fake_ydl = MagicMock()
        fake_ydl.__enter__.return_value = fake_ydl
        fake_ydl.extract_info.return_value = hls_info

        emitted = []
        ctx = CommandContext('sc-hls-1', emitted.append, MagicMock(), lambda: None, lambda: False)
        with patch.object(api._soundcloud, 'resolve_stream', return_value=None), \
                patch.object(api, 'get_sc_client_id', return_value='cid'), \
                patch.object(api.yt_dlp, 'YoutubeDL', return_value=fake_ydl), \
                patch.object(api, 'safe_print', side_effect=emitted.append):
            api.get_preview_url({'url': 'https://soundcloud.com/villian/pretendent'}, ctx)

        self.assertEqual(len(emitted), 1)
        self.assertEqual(emitted[0]['status'], 'ok')
        self.assertTrue(emitted[0]['isHls'])
        self.assertEqual(emitted[0]['streamUrl'], 'https://cf-hls-media.sndcdn.com/playlist/aac160.m3u8')

    def test_get_preview_url_picks_progressive_http_over_hls_primary(self):
        mixed_info = {
            'url': 'https://cf-hls-media.sndcdn.com/playlist/track.m3u8',
            'protocol': 'm3u8_native',
            'ext': 'mp3',
            'title': 'Sample',
            'uploader': 'Artist',
            'formats': [
                {'url': 'https://cf-media.sndcdn.com/audio.mp3', 'protocol': 'https', 'ext': 'mp3'},
                {'url': 'https://cf-hls-media.sndcdn.com/playlist/aac.m3u8', 'protocol': 'm3u8_native', 'ext': 'm4a'},
            ],
        }
        fake_ydl = MagicMock()
        fake_ydl.__enter__.return_value = fake_ydl
        fake_ydl.extract_info.return_value = mixed_info

        emitted = []
        ctx = CommandContext('sc-http-1', emitted.append, MagicMock(), lambda: None, lambda: False)
        with patch.object(api._soundcloud, 'resolve_stream', return_value=None), \
                patch.object(api, 'get_sc_client_id', return_value='cid'), \
                patch.object(api.yt_dlp, 'YoutubeDL', return_value=fake_ydl), \
                patch.object(api, 'safe_print', side_effect=emitted.append):
            api.get_preview_url({'url': 'https://soundcloud.com/artist/sample'}, ctx)

        self.assertEqual(len(emitted), 1)
        self.assertEqual(emitted[0]['status'], 'ok')
        self.assertFalse(emitted[0]['isHls'])
        self.assertEqual(emitted[0]['streamUrl'], 'https://cf-media.sndcdn.com/audio.mp3')

    def test_find_atv_twin_matches_translit_artist_and_rejects_foreign_artist(self):
        api._atv_twin_cache.clear()
        fake_api = MagicMock()
        fake_api.search.return_value = [
            {
                'videoId': 'atv-eybog',
                'title': 'Everlasting Summer',
                'duration_seconds': 157,
                'artists': [{'name': 'Сергей Ейбог'}],
            },
        ]
        with patch.object(api, 'get_api', return_value=fake_api):
            twin = api._find_atv_twin('omv-eybog', {'title': 'Everlasting Summer', 'author': 'Sergey Eybog'}, 157)
        self.assertEqual(twin, 'atv-eybog')

        api._atv_twin_cache.clear()
        fake_api.search.return_value = [
            {
                'videoId': 'iwG9sBvXBRQ',
                'title': 'Претендент на убийство',
                'duration_seconds': 117,
                'artists': [{'name': 'Orion Frost'}],
            },
        ]
        with patch.object(api, 'get_api', return_value=fake_api):
            rejected = api._find_atv_twin('J15j6ghgEHg', {'title': 'Претендент на убийство', 'author': 'Aarne'}, 117)
        self.assertIsNone(rejected)

    def test_track_to_dict_propagates_watch_counterpart_like_target_and_status(self):
        from backend.formatting import track_to_dict

        converted = track_to_dict({
            'videoId': 'omv_lanterns',
            'title': 'Lanterns',
            'artists': [{'name': 'Artist'}],
            'likeStatus': 'INDIFFERENT',
            'counterpart': {
                'videoId': 'atv_lanterns',
                'likeStatus': 'LIKE',
            },
        })
        self.assertIsNotNone(converted)
        self.assertEqual(converted['id'], 'omv_lanterns')
        self.assertEqual(converted['likeTargetId'], 'atv_lanterns')
        self.assertEqual(converted['likeStatus'], 'LIKE')

        # Если primary уже с явным likeTargetId, не перетираем его counterpart
        preserved = track_to_dict({
            'videoId': 'omv_1',
            'title': 'Track',
            'likeTargetId': 'explicit_target',
            'likeStatus': None,
            'counterpart': {'videoId': 'cp_2', 'likeStatus': 'INDIFFERENT'},
        })
        self.assertEqual(preserved['likeTargetId'], 'explicit_target')
        self.assertIsNone(preserved['likeStatus'])


if __name__ == '__main__':
    unittest.main()
