"""Home roles come from shelf actions, not display strings or the order of renderers."""
import sys
import unittest
import weakref
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parent / 'fork'))

from backend.discovery import _build_formatted_section, get_home_sections
from backend.library import send_feedback


class HomeFeedbackTest(unittest.TestCase):
    def test_feedback_requires_provider_acknowledgement(self):
        for result, success in [
            ({'feedbackResponses': [{'isProcessed': True}]}, True),
            ({'feedbackResponses': [{'isProcessed': False}]}, False),
            ({'feedbackResponses': [{'isProcessed': 'false'}]}, False),
            ({'feedbackResponses': []}, False),
            (None, False),
            (ValueError('fixture-secret'), False),
        ]:
            with self.subTest(result=type(result)):
                client = Mock()
                client._send_request.side_effect = [result]
                emit = Mock()
                send_feedback({'token': 'fixture-secret'}, SimpleNamespace(get_api=lambda: client, emit=emit))
                emit.assert_called_once()
                reply = emit.call_args.args[0]
                self.assertEqual(reply['success'], success)
                self.assertEqual(reply['status'], 'ok' if success else 'error')
                self.assertNotIn('fixture-secret', repr(reply))


# Reduced anonymous WEB_REMIX Quick picks response: the original first two
# video IDs and their Play all seed fields, with the other 18 seeds removed.
SEEDS = ('g-HR0e4gLzQ', 'ZSRzCbpIxZo')
PLAY_ALL = {'watchEndpoint': {
    'videoId': SEEDS[0], 'params': 'KgtnLUhSMGU0Z0x6USoLWlNSekNicEl4Wm_yAQJ4AQ%3D%3D'}}
LISTEN_AGAIN = {'browseEndpoint': {'browseId': 'FEmusic_listen_again'}}


def song(video_id, playlist_id):
    watch = {'watchEndpoint': {'videoId': video_id, 'playlistId': playlist_id}}
    return {'musicResponsiveListItemRenderer': {
        'overlay': {'musicItemThumbnailOverlayRenderer': {'content': {
            'musicPlayButtonRenderer': {'playNavigationEndpoint': watch}}}},
        'flexColumns': [{'musicResponsiveListItemFlexColumnRenderer': {'text': {'runs': [{'text': t}]}}}
                        for t in ('Song', 'Artist')],
    }}


def shelf(title, *, more=None, link=None, songs=None):
    run = {'text': title}
    if link:
        run['navigationEndpoint'] = link
    header = {'title': {'runs': [run]}}
    if more:
        header['moreContentButton'] = {'buttonRenderer': {'navigationEndpoint': more}}
    return {'musicCarouselShelfRenderer': {
        'header': {'musicCarouselShelfBasicHeaderRenderer': header},
        'contents': songs if songs is not None else [song(i, 'RDAMVM' + i) for i in SEEDS],
    }}


class HomeSections(unittest.TestCase):
    def test_raw_home_graph_is_released_before_emitting_the_same_projection(self):
        class SectionList(dict):
            pass

        raw = None

        def send(*args):
            nonlocal raw
            section_list = SectionList(contents=[shelf('First'), shelf('Second')])
            raw = weakref.ref(section_list)
            return {'continuationContents': {'sectionListContinuation': section_list}}

        replies = []

        def emit(result):
            self.assertIsNotNone(raw)
            self.assertIsNone(raw())
            replies.append(result)

        api = SimpleNamespace(_send_request=send)
        ctx = SimpleNamespace(get_api=lambda: api, emit=emit)
        get_home_sections({'continuation': 'fixture'}, ctx)
        self.assertEqual([section['title'] for section in replies[0]['sections']], ['First', 'Second'])

    def test_home_cover_uses_largest_usable_square_from_unsorted_thumbnails(self):
        thumbnails = [
            {'url': 'https://example.test/cover-wide', 'width': 640, 'height': 120},
            {'url': 'https://example.test/cover-large', 'width': 360, 'height': 360},
            {'url': 'https://example.test/cover-small', 'width': 80, 'height': 80},
        ]
        result = _build_formatted_section({'contents': [
            {'browseId': 'MPREb_fixture', 'title': 'Album', 'thumbnails': thumbnails},
            {'browseId': 'UC_fixture', 'title': 'Artist', 'thumbnails': [None, {'url': 'https://example.test/artist'}]},
        ]})
        self.assertEqual([item['thumbUrl'] for item in result['contents']],
                         ['https://example.test/cover-large', 'https://example.test/artist'])

    def test_raw_actions_survive_initial_and_continuation_formatting(self):
        first = {'contents': [shelf('未知', more=PLAY_ALL), {'musicTastebuilderShelfRenderer': {}},
                              shelf('特集')],
                 'continuations': [{'nextContinuationData': {'continuation': 'next'}}]}
        second = {'contents': [shelf('Encore', more=LISTEN_AGAIN), shelf('Wieder', link=LISTEN_AGAIN)]}
        api = Mock()
        api._send_request.side_effect = [
            {'contents': {'singleColumnBrowseResultsRenderer': {'tabs': [
                {'tabRenderer': {'content': {'sectionListRenderer': first}}}]}}},
            {'continuationContents': {'sectionListContinuation': second}},
        ]
        replies = []
        ctx = SimpleNamespace(get_api=lambda: api, emit=replies.append)
        get_home_sections({}, ctx)
        get_home_sections({'continuation': replies[0]['continuation']}, ctx)
        self.assertEqual(replies[0]['continuation'], 'next')
        self.assertIsNone(replies[1]['continuation'])
        self.assertEqual([[(s['title'], s.get('homeRole')) for s in page['sections']] for page in replies],
                         [[('未知', 'quick-picks'), ('特集', None)], [('Encore', 'listen-again'), ('Wieder', 'listen-again')]])
        self.assertNotIn('homeRole', replies[0]['sections'][1])
        self.assertEqual([s['id'] for s in replies[0]['sections'][0]['contents']], list(SEEDS))

    def test_similar_play_all_or_radio_rows_do_not_identify_a_shelf(self):
        changed_radio = [song(SEEDS[0], 'RDAMVM' + SEEDS[0]), song(SEEDS[1], 'PLother')]
        unrelated_seed = [song(i, 'RDAMVM' + i) for i in (SEEDS[0], 'otherVideo1')]
        rows = [
            shelf('Quick picks'),  # radio rows but no shelf-level action
            shelf('Play all', more=PLAY_ALL, songs=changed_radio),
            shelf('Play all', more=PLAY_ALL, songs=unrelated_seed),
            shelf('Listen again', more={'browseEndpoint': {'browseId': 'FEmusic_history'}}),
            shelf('Another shelf', more={'watchEndpoint': {'videoId': SEEDS[0], 'params': 'not-base64!'}}),
        ]
        api = Mock()
        api._send_request.return_value = {'continuationContents': {'sectionListContinuation': {'contents': rows}}}
        replies = []
        get_home_sections({'continuation': 'next'}, SimpleNamespace(get_api=lambda: api, emit=replies.append))
        result = replies[0]['sections']
        self.assertEqual(len(result), len(rows))
        self.assertTrue(all('homeRole' not in s for s in result))


if __name__ == '__main__':
    unittest.main()
