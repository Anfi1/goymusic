"""Offline IPC regressions; run with the app's Python environment."""
import unittest
from unittest.mock import Mock, patch

import api
from ytmusicapi.mixins.library import LibraryMixin
from ytmusicapi.mixins.playlists import PlaylistsMixin
from ytmusicapi.parsers.playlists import parse_playlist_items
from ytmusicapi.parsers.songs import parse_song_menu_data


class LikedSongsIPC(unittest.TestCase):
    def test_playlist_ownership_uses_the_client_that_loaded_the_page(self):
        first, second = Mock(), Mock()
        active = [first]
        first.get_account_info.return_value = {'channelId': 'account-a'}
        second.get_account_info.return_value = {'channelId': 'account-b'}

        def load(limit):
            active[0] = second
            return [{'playlistId': 'PL-fixture', 'title': 'Fixture', 'author': {'id': 'account-a'}}]

        first.get_library_playlists.side_effect = load
        with patch.object(api, 'get_api', side_effect=lambda: active[0]), patch.object(api, 'safe_print') as output:
            api.handle_request({'command': 'get_playlists'})
        output.assert_called_once()
        self.assertTrue(output.call_args.args[0]['playlists'][0]['owned'])
        second.get_account_info.assert_not_called()

    def request(self, client, command, **params):
        with patch.object(api, 'get_api', return_value=client), patch.object(api, 'safe_print') as output:
            api.handle_request({'command': command, **params})
        output.assert_called_once()
        return output.call_args.args[0]

    def test_failed_likes_browse_is_not_replaced_by_a_one_song_playback_queue(self):
        client = Mock()
        client.get_liked_songs.side_effect = client.get_playlist.side_effect = ValueError('unavailable')
        client.get_watch_playlist.return_value = {'tracks': [{'videoId': 'one'}]}
        with patch.object(api.traceback, 'print_exc'):
            reply = self.request(client, 'get_playlist_tracks', playlistId='LM', limit=100)
        self.assertEqual(reply['status'], 'error')
        client.get_watch_playlist.assert_not_called()

    def continuation(self, response):
        client = Mock()
        client._send_request.return_value = response
        with patch.object(api.traceback, 'print_exc'):
            return self.request(client, 'get_continuation', token='previous', liked=True)

    @staticmethod
    def append(rows):
        return {'appendContinuationItemsAction': {'continuationItems': rows}}

    def test_explicit_empty_append_after_an_unrelated_action_is_terminal(self):
        reply = self.continuation({'onResponseReceivedActions': [
            {'updateToggleButtonStateCommand': {}}, self.append([]),
        ]})
        self.assertEqual(reply['status'], 'ok')
        self.assertEqual(reply['tracks'], [])
        self.assertEqual(reply['unavailableCount'], 0)
        self.assertIsNone(reply['continuation'])

    def test_unknown_or_broken_pages_cannot_end_a_likes_import(self):
        for response in (
            {}, {'onResponseReceivedActions': []},
            {'onResponseReceivedActions': [self.append(None)]},
            {'onResponseReceivedActions': [self.append({})]},
            {'onResponseReceivedActions': [self.append([{'unexpectedRenderer': {}}])]},
            {'onResponseReceivedActions': [self.append([{'continuationItemRenderer': {}}])]},
            {'onResponseReceivedActions': [self.append([{'musicResponsiveListItemRenderer': {'flexColumns': []}}])]},
        ):
            with self.subTest(response=response):
                self.assertEqual(self.continuation(response)['status'], 'error')

    def test_playlist_shelf_continuations_are_not_mistaken_for_end_of_list(self):
        row_cursor = {'continuationItemRenderer': {'continuationEndpoint': {'continuationCommand': {'token': 'next'}}}}
        shelf_cursor = [{'nextContinuationData': {'continuation': 'next'}}]
        for shelf, token in (
            ({'contents': []}, None),
            ({'contents': [], 'continuations': shelf_cursor}, 'next'),
            ({'contents': [row_cursor]}, 'next'),
            ({'contents': [row_cursor], 'continuations': shelf_cursor}, 'next'),
        ):
            with self.subTest(shelf=shelf):
                reply = self.continuation({'continuationContents': {'musicPlaylistShelfContinuation': shelf}})
                self.assertEqual(reply['status'], 'ok')
                self.assertEqual(reply['continuation'], token)
                self.assertEqual(reply['tracks'], [])
                self.assertEqual(reply['unavailableCount'], 0)

        for shelf in ({}, {'contents': None}, {'contents': [], 'continuations': [{}]},
                      {'contents': [row_cursor], 'continuations': [{'nextContinuationData': {'continuation': 'other'}}]}):
            with self.subTest(shelf=shelf):
                reply = self.continuation({'continuationContents': {'musicPlaylistShelfContinuation': shelf}})
                self.assertEqual(reply['status'], 'error')
        reply = self.continuation({'onResponseReceivedActions': [self.append([])],
                                   'continuationContents': {'musicPlaylistShelfContinuation': {'contents': []}}})
        self.assertEqual(reply['status'], 'error')

    def test_sparse_last_page_retains_title_watch_id_and_counts_only_unavailable_rows(self):
        song = {'musicResponsiveListItemRenderer': {
            'flexColumns': [{'musicResponsiveListItemFlexColumnRenderer': {'text': {'runs': [{
                'text': 'Last song', 'navigationEndpoint': {'watchEndpoint': {'videoId': 'last'}},
            }]}}}],
            'fixedColumns': [{'musicResponsiveListItemFixedColumnRenderer': {'text': {'simpleText': '1:23'}}}],
        }}
        unavailable = {'musicResponsiveListItemRenderer': {
            'musicItemRendererDisplayPolicy': 'MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT',
            'flexColumns': [],
        }}
        cursor = {'continuationItemRenderer': {'continuationEndpoint': {'commandExecutorCommand': {
            'commands': [{'continuationCommand': {'request': 'CONTINUATION_REQUEST_TYPE_BROWSE', 'token': 'next'}}],
        }}}}
        reply = self.continuation({'onResponseReceivedActions': [
            {'updateToggleButtonStateCommand': {}}, self.append([song, unavailable, cursor]),
        ]})
        self.assertEqual(reply['status'], 'ok')
        self.assertEqual([(t['id'], t['duration']) for t in reply['tracks']], [('last', '1:23')])
        self.assertEqual(reply['unavailableCount'], 1)
        self.assertEqual(reply['continuation'], 'next')

    def test_unavailable_row_with_a_playlist_item_id_is_not_lost(self):
        row = {'musicResponsiveListItemRenderer': {
            'musicItemRendererDisplayPolicy': 'MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT',
            'playlistItemData': {'videoId': 'retained'},
            'flexColumns': [{'musicResponsiveListItemFlexColumnRenderer': {'text': {
                'runs': [{'text': 'Unavailable song'}],
            }}}],
        }}
        reply = self.continuation({'onResponseReceivedActions': [self.append([row])]})
        self.assertEqual(reply['status'], 'ok')
        self.assertEqual([(t['id'], t['isAvailable']) for t in reply['tracks']], [('retained', False)])
        self.assertEqual(reply['unavailableCount'], 0)

    def test_finite_likes_fetch_returns_consumed_pages_unavailable_count_and_new_cursor(self):
        def cursor(token):
            return {'continuationItemRenderer': {'continuationEndpoint': {'continuationCommand': {'token': token}}}}

        header = {'musicResponsiveHeaderRenderer': {'subtitle': {'runs': []}}}
        shelf = {'musicPlaylistShelfRenderer': {'contents': [], 'continuations': [
            {'nextContinuationData': {'continuation': 'first'}},
        ]}}
        first = {'contents': {'twoColumnBrowseResultsRenderer': {
            'tabs': [{'tabRenderer': {'content': {'sectionListRenderer': {'contents': [header]}}}}],
            'secondaryContents': {'sectionListRenderer': {'contents': [shelf]}},
        }}}
        unavailable = {'musicResponsiveListItemRenderer': {
            'musicItemRendererDisplayPolicy': 'MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT', 'flexColumns': [],
        }}
        track = {'musicResponsiveListItemRenderer': {'flexColumns': [
            {'musicResponsiveListItemFlexColumnRenderer': {'text': {'runs': [{
                'text': 'Song', 'navigationEndpoint': {'watchEndpoint': {'videoId': 'track'}},
            }]}}},
        ]}}
        client = Mock()
        client._send_request.side_effect = [first, {'onResponseReceivedActions': [
            self.append([unavailable, track, cursor('second')]),
        ]}]
        result = PlaylistsMixin.get_playlist(client, 'LM', limit=1)
        self.assertEqual([t['videoId'] for t in result['tracks']], ['track'])
        self.assertEqual(result['unavailableCount'], 1)
        self.assertEqual(result['continuation'], 'second')

    def test_album_bookmarks_are_not_track_likes_and_artistless_songs_survive(self):
        client = Mock()
        client.get_album.return_value = {'title': 'Fixture album', 'tracks': [
            {'videoId': 'saved', 'inLibrary': True},
            {'videoId': 'rated', 'inLibrary': False, 'likeStatus': 'LIKE', 'artists': None},
        ]}
        reply = self.request(client, 'get_album', albumId='fixture')
        self.assertEqual([(t['id'], t['likeStatus']) for t in reply['tracks']],
                         [('saved', None), ('rated', 'LIKE')])

    def test_library_confirmed_likes_require_usable_rows_and_explicit_ratings(self):
        client = Mock()
        client.get_library_songs.return_value = [
            {'videoId': 'display', 'title': 'First', 'likeStatus': 'LIKE', 'likeTargetId': ' rated_a '},
            {'videoId': 'other', 'title': 'Same rating target', 'likeStatus': 'LIKE', 'likeTargetId': 'rated_a'},
            {'videoId': 'display', 'title': 'Second', 'likeStatus': 'LIKE', 'likeTargetId': 'rated_b'},
            {'videoId': 'saved', 'title': 'Saved only', 'inLibrary': True},
            {'videoId': 'counterpart', 'title': 'Counterpart only', 'counterpart': {'likeStatus': 'LIKE'}},
            {'videoId': 'disliked', 'title': 'Disliked', 'likeStatus': 'DISLIKE'},
            {'videoId': ' ', 'title': 'Missing ID', 'likeStatus': 'LIKE'},
            {'videoId': 'missing_title', 'title': ' ', 'likeStatus': 'LIKE'},
            {'videoId': 'unavailable', 'title': 'Unavailable', 'likeStatus': 'LIKE', 'isAvailable': False},
            {'videoId': 'known_display', 'title': 'Known display', 'likeStatus': 'LIKE', 'likeTargetId': 'new_target'},
            {'videoId': 'new_display', 'title': 'Known target', 'likeStatus': 'LIKE', 'likeTargetId': 'known_target'},
            {'videoId': 'plain', 'title': 'Third', 'likeStatus': 'LIKE'},
        ]
        reply = self.request(client, 'get_library_confirmed_likes', knownIds=['known_display', 'known_target'])
        self.assertEqual(reply['status'], 'ok')
        self.assertEqual(
            [(t['id'], t['title'], t.get('likeTargetId'), t['likeStatus']) for t in reply['tracks']],
            [('display', 'First', 'rated_a', 'LIKE'), ('display', 'Second', 'rated_b', 'LIKE'),
             ('plain', 'Third', None, 'LIKE')],
        )
        client.get_library_songs.assert_called_once_with(
            limit=None, order='recently_added', follow_item_continuations=True,
        )
        client.get_liked_songs.assert_not_called()

    def test_library_confirmed_likes_failed_request_reports_an_error(self):
        client = Mock()
        client.get_library_songs.side_effect = ValueError('Provider returned an error')
        reply = self.request(client, 'get_library_confirmed_likes')
        self.assertEqual(reply['status'], 'error')
        self.assertNotIn('tracks', reply)

    def _confirmed_likes_client(self, shelf, *continuations):
        first = {'contents': {'singleColumnBrowseResultsRenderer': {'tabs': [{
            'tabRenderer': {'content': {'sectionListRenderer': {'contents': [{
                'musicShelfRenderer': shelf,
            }]}}},
        }]}}}
        client = Mock(spec=LibraryMixin)
        client.get_library_songs.side_effect = lambda **kwargs: LibraryMixin.get_library_songs(client, **kwargs)
        client._send_request.side_effect = [first, *continuations]
        return client

    def test_library_confirmed_likes_follow_inline_cursors_past_empty_parsed_pages(self):
        def cursor(token):
            return {'continuationItemRenderer': {
                'continuationEndpoint': {'continuationCommand': {'token': token}},
            }}

        client = self._confirmed_likes_client(
            {'contents': [cursor('one')]},
            {'onResponseReceivedActions': [{'updateToggleButtonStateCommand': {}}, self.append([cursor('two')])]},
            {'onResponseReceivedActions': [self.append([self._lm_row('liked', menu=self._like_menu('liked'))])]},
        )

        reply = self.request(client, 'get_library_confirmed_likes')

        self.assertEqual(reply['status'], 'ok')
        self.assertEqual([track['id'] for track in reply['tracks']], ['liked'])
        self.assertEqual(
            [call.args[:2] for call in client._send_request.call_args_list[1:]],
            [('browse', {'continuation': 'one'}), ('browse', {'continuation': 'two'})],
        )

    def test_library_confirmed_likes_follow_legacy_cursor_past_empty_shelf(self):
        def shelf(token):
            return {'contents': [], 'continuations': [{'nextContinuationData': {'continuation': token}}]}

        client = self._confirmed_likes_client(
            shelf('one'),
            {'continuationContents': {'musicShelfContinuation': shelf('two')}},
            {'continuationContents': {'musicShelfContinuation': {
                'contents': [self._lm_row('liked', menu=self._like_menu('liked'))],
            }}},
        )

        reply = self.request(client, 'get_library_confirmed_likes')

        self.assertEqual(reply['status'], 'ok')
        self.assertEqual([track['id'] for track in reply['tracks']], ['liked'])
        self.assertEqual(
            [call.args[2] for call in client._send_request.call_args_list[1:]],
            ['&ctoken=one&continuation=one', '&ctoken=two&continuation=two'],
        )

    def test_library_confirmed_likes_reject_repeated_cursor(self):
        shelf = {'contents': [], 'continuations': [{'nextContinuationData': {'continuation': 'same'}}]}
        client = self._confirmed_likes_client(
            shelf, {'continuationContents': {'musicShelfContinuation': shelf}},
        )

        reply = self.request(client, 'get_library_confirmed_likes')

        self.assertEqual(reply['status'], 'error')
        self.assertNotIn('tracks', reply)
        self.assertEqual(client._send_request.call_count, 2)

    @staticmethod
    def _lm_row(video_id, *, title='Song', menu=None, available=True):
        run = {'text': title}
        if available:
            run['navigationEndpoint'] = {'watchEndpoint': {'videoId': video_id}}
        renderer = {
            'playlistItemData': {'videoId': video_id},
            'flexColumns': [{'musicResponsiveListItemFlexColumnRenderer': {'text': {'runs': [run]}}}],
        }
        if available:
            renderer['overlay'] = {
                'musicItemThumbnailOverlayRenderer': {
                    'content': {
                        'musicPlayButtonRenderer': {
                            'playNavigationEndpoint': {'watchEndpoint': {'videoId': video_id}},
                        }
                    }
                }
            }
        else:
            renderer['musicItemRendererDisplayPolicy'] = 'MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT'
        if menu is not None:
            renderer['menu'] = menu
        return {'musicResponsiveListItemRenderer': renderer}

    @staticmethod
    def _like_menu(target_video_id, *, like_status='LIKE'):
        return {
            'menuRenderer': {
                'items': [],
                'topLevelButtons': [{
                    'likeButtonRenderer': {
                        'likeStatus': like_status,
                        'target': {'videoId': target_video_id},
                    }
                }],
            }
        }

    def _lm_playlist_tracks(self, rows, command='get_playlist_tracks'):
        header = {'musicResponsiveHeaderRenderer': {
            'subtitle': {'runs': []}, 'secondSubtitle': {'runs': [{'text': '1,234 songs'}]},
        }}
        shelf = {'musicPlaylistShelfRenderer': {'contents': rows}}
        response = {'contents': {'twoColumnBrowseResultsRenderer': {
            'tabs': [{'tabRenderer': {'content': {'sectionListRenderer': {'contents': [header]}}}}],
            'secondaryContents': {'sectionListRenderer': {'contents': [shelf]}},
        }}}
        client = Mock()
        client._send_request.return_value = response
        client.get_playlist.side_effect = (
            lambda pid, limit=100: PlaylistsMixin.get_playlist(client, pid, limit=limit)
        )
        client.get_liked_songs.side_effect = (
            lambda limit=100: PlaylistsMixin.get_liked_songs(client, limit=limit)
        )
        if command == 'get_liked_songs':
            return self.request(client, command)
        return self.request(client, command, playlistId='LM')

    def test_liked_pages_keep_distinct_rating_targets_for_same_display_id(self):
        first_row = self._lm_row('display', menu=self._like_menu('rated_a'))
        cursor = {'continuationItemRenderer': {'continuationEndpoint': {'continuationCommand': {'token': 'next'}}}}
        first_page = [first_row, cursor]
        electron = self._lm_playlist_tracks(first_page)
        native = self._lm_playlist_tracks(first_page, 'get_liked_songs')
        for key in ('tracks', 'trackCount', 'continuation', 'unavailableCount'):
            self.assertEqual(electron[key], native[key])
        self.assertEqual(native['trackCount'], 1234)
        self.assertEqual(native['continuation'], 'next')

        second_row = self._lm_row('display', menu=self._like_menu('rated_b'))
        last_page = self.continuation({'onResponseReceivedActions': [self.append([second_row])]})
        self.assertEqual(last_page['status'], 'ok')
        self.assertEqual(last_page['unavailableCount'], 0)
        self.assertIsNone(last_page['continuation'])
        self.assertEqual(
            [(track['id'], track['likeTargetId']) for track in native['tracks'] + last_page['tracks']],
            [('display', 'rated_a'), ('display', 'rated_b')],
        )

    def test_liked_pages_keep_title_when_playlist_item_data_is_the_only_id_source(self):
        row = self._lm_row('known', title='Song title')
        renderer = row['musicResponsiveListItemRenderer']
        del renderer['overlay']
        del renderer['flexColumns'][0]['musicResponsiveListItemFlexColumnRenderer']['text']['runs'][0]['navigationEndpoint']

        for reply in (
            self._lm_playlist_tracks([row]),
            self._lm_playlist_tracks([row], 'get_liked_songs'),
            self.continuation({'onResponseReceivedActions': [self.append([row])]}),
        ):
            self.assertEqual(reply['status'], 'ok')
            self.assertEqual([(track['id'], track['title']) for track in reply['tracks']], [('known', 'Song title')])
        self.assertIsNone(parse_playlist_items([row])[0]['title'])

    def test_lm_row_exposes_like_target_id_when_different_from_display_id(self):
        rows = [
            self._lm_row('display_av', menu=self._like_menu('  orig_av  ')),
            self._lm_row('display_unav', menu=self._like_menu('orig_unav'), available=False),
        ]

        initial = self._lm_playlist_tracks(rows)
        self.assertEqual(initial['status'], 'ok')
        self.assertEqual(
            [(t['id'], t.get('likeTargetId'), t['likeStatus'], t['isAvailable']) for t in initial['tracks']],
            [
                ('display_av', 'orig_av', 'LIKE', True),
                ('display_unav', 'orig_unav', 'LIKE', False),
            ],
        )

        cont = self.continuation({'onResponseReceivedActions': [self.append(rows)]})
        self.assertEqual(cont['status'], 'ok')
        self.assertEqual(
            [(t['id'], t.get('likeTargetId'), t['likeStatus'], t['isAvailable']) for t in cont['tracks']],
            [
                ('display_av', 'orig_av', 'LIKE', True),
                ('display_unav', 'orig_unav', 'LIKE', False),
            ],
        )

    def test_lm_row_omits_like_target_id_when_equal_to_display_id(self):
        rows = [
            self._lm_row('same_id', menu=self._like_menu('same_id')),
            self._lm_row('trimmed_id', menu=self._like_menu(' trimmed_id ')),
        ]

        for source, reply in (
            ('get_playlist_tracks', self._lm_playlist_tracks(rows)),
            ('get_continuation', self.continuation({'onResponseReceivedActions': [self.append(rows)]})),
        ):
            with self.subTest(source=source):
                self.assertEqual(reply['status'], 'ok')
                self.assertEqual([t['id'] for t in reply['tracks']], ['same_id', 'trimmed_id'])
                for track in reply['tracks']:
                    self.assertNotIn('likeTargetId', track)
                    self.assertEqual(track['likeStatus'], 'LIKE')

    def test_lm_row_omits_like_target_id_when_absent_empty_or_non_string(self):
        menus = [
            None,
            {'menuRenderer': {'items': []}},
            {'menuRenderer': {'items': [], 'topLevelButtons': []}},
            {'menuRenderer': {'items': [], 'topLevelButtons': [{}]}},
            {'menuRenderer': {'items': [], 'topLevelButtons': [{'likeButtonRenderer': {'likeStatus': 'LIKE'}}]}},
            {'menuRenderer': {'items': [], 'topLevelButtons': [{'likeButtonRenderer': {'likeStatus': 'LIKE', 'target': None}}]}},
            {'menuRenderer': {'items': [], 'topLevelButtons': [{'likeButtonRenderer': {'likeStatus': 'LIKE', 'target': {}}}]}},
            self._like_menu(''),
            self._like_menu('   '),
            self._like_menu(None),
            self._like_menu(12345),
            self._like_menu(['orig']),
        ]
        rows = [self._lm_row(f'vid_{i}', menu=menu) for i, menu in enumerate(menus)]

        for source, reply in (
            ('get_playlist_tracks', self._lm_playlist_tracks(rows)),
            ('get_continuation', self.continuation({'onResponseReceivedActions': [self.append(rows)]})),
        ):
            with self.subTest(source=source):
                self.assertEqual(reply['status'], 'ok')
                self.assertEqual(len(reply['tracks']), len(menus))
                for track in reply['tracks']:
                    self.assertNotIn('likeTargetId', track)

    def test_parse_song_menu_data_finds_like_button_at_any_index_and_guards_malformed_nodes(self):
        idx1_menu = {
            'menuRenderer': {
                'items': [],
                'topLevelButtons': [
                    {'buttonRenderer': {'text': 'Share'}},
                    {'likeButtonRenderer': {'likeStatus': 'LIKE', 'target': {'videoId': ' orig_idx1 '}}},
                ],
            }
        }
        row_idx1 = self._lm_row('disp_idx1', menu=idx1_menu)
        for source, reply in (
            ('get_playlist_tracks', self._lm_playlist_tracks([row_idx1])),
            ('get_continuation', self.continuation({'onResponseReceivedActions': [self.append([row_idx1])]})),
        ):
            with self.subTest(source=source):
                self.assertEqual(reply['status'], 'ok')
                self.assertEqual(
                    [(t['id'], t.get('likeTargetId'), t['likeStatus']) for t in reply['tracks']],
                    [('disp_idx1', 'orig_idx1', 'LIKE')],
                )

        # Пропускает None / не-dict элементы перед валидным likeButtonRenderer
        mixed_menu = {
            'menuRenderer': {
                'items': [],
                'topLevelButtons': [
                    None,
                    'invalid',
                    {'likeButtonRenderer': None},
                    {'likeButtonRenderer': {'likeStatus': 'LIKE', 'target': {'videoId': 'orig_mixed'}}},
                ],
            }
        }
        self.assertEqual(
            parse_song_menu_data({'menu': mixed_menu}),
            {'likeStatus': 'LIKE', 'likeTargetId': 'orig_mixed'},
        )
        unav_mixed = self._lm_row('disp_unav_mixed', menu=mixed_menu, available=False)
        cont = self.continuation({'onResponseReceivedActions': [self.append([unav_mixed])]})
        self.assertEqual(cont['status'], 'ok')
        self.assertEqual(
            [(t['id'], t.get('likeTargetId'), t['likeStatus']) for t in cont['tracks']],
            [('disp_unav_mixed', 'orig_mixed', 'LIKE')],
        )

        malformed_inputs = [
            {'menu': None},
            {'menu': 'bad'},
            {'menu': {'menuRenderer': None}},
            {'menu': {'menuRenderer': 'bad'}},
            {'menu': {'menuRenderer': {'items': None, 'topLevelButtons': None}}},
            {'menu': {'menuRenderer': {'items': [None, 'bad'], 'topLevelButtons': 'bad'}}},
            {'menu': {'menuRenderer': {'items': [], 'topLevelButtons': [None, 123]}}},
            {'menu': {'menuRenderer': {'items': [], 'topLevelButtons': [{'likeButtonRenderer': None}]}}},
            {'menu': {'menuRenderer': {'items': [], 'topLevelButtons': [{'likeButtonRenderer': {'target': None}}]}}},
            {'menu': {'menuRenderer': {'items': [], 'topLevelButtons': [{'likeButtonRenderer': {'target': 'bad'}}]}}},
        ]
        for payload in malformed_inputs:
            with self.subTest(payload=payload):
                parsed = parse_song_menu_data(payload)
                self.assertIsInstance(parsed, dict)
                self.assertNotIn('likeTargetId', parsed)

    def test_get_library_songs_forwards_like_target_id_only_when_different(self):
        client = Mock()
        client.get_library_songs.return_value = [
            {'videoId': 'lib_diff', 'title': 'Diff', 'likeStatus': 'LIKE', 'likeTargetId': ' orig_lib '},
            {'videoId': 'lib_same', 'title': 'Same', 'likeStatus': 'LIKE', 'likeTargetId': 'lib_same'},
            {'videoId': 'lib_trim', 'title': 'Trim', 'likeStatus': 'LIKE', 'likeTargetId': ' lib_trim '},
            {'videoId': 'lib_empty', 'title': 'Empty', 'likeStatus': 'LIKE', 'likeTargetId': '   '},
            {'videoId': 'lib_non_str', 'title': 'NonStr', 'likeStatus': 'LIKE', 'likeTargetId': 42},
            {'videoId': 'lib_absent', 'title': 'Absent', 'likeStatus': 'LIKE'},
        ]
        reply = self.request(client, 'get_library', tab='songs')
        self.assertEqual(reply['status'], 'ok')
        by_id = {item['id']: item for item in reply['items']}
        self.assertEqual(by_id['lib_diff'].get('likeTargetId'), 'orig_lib')
        for vid in ('lib_same', 'lib_trim', 'lib_empty', 'lib_non_str', 'lib_absent'):
            self.assertNotIn('likeTargetId', by_id[vid])


    def test_parse_header_menu_data_ignores_toggle_button_without_like_endpoint(self):
        from ytmusicapi.parsers.playlists import parse_header_menu_data
        from ytmusicapi.parsers.songs import parse_like_status

        header = {
            'buttons': [
                {
                    'toggleButtonRenderer': {
                        'defaultIcon': {'iconType': 'OFFLINE_DOWNLOAD'},
                        'defaultServiceEndpoint': {'modalEndpoint': {'modal': {}}},
                    }
                },
                {
                    'toggleButtonRenderer': {
                        'defaultIcon': {'iconType': 'LIBRARY_ADD'},
                        'defaultServiceEndpoint': {'likeEndpoint': {'status': 'INDIFFERENT'}},
                    }
                },
            ]
        }
        parsed = parse_header_menu_data(header)
        self.assertEqual(parsed['likeStatus'], 'LIKE')

        no_like_header = {
            'buttons': [
                {
                    'toggleButtonRenderer': {
                        'defaultIcon': {'iconType': 'OFFLINE_DOWNLOAD'},
                        'defaultServiceEndpoint': {'feedbackEndpoint': {'feedbackToken': 'abc'}},
                    }
                }
            ]
        }
        self.assertEqual(parse_header_menu_data(no_like_header)['likeStatus'], 'INDIFFERENT')
        self.assertEqual(parse_like_status({'feedbackEndpoint': {}}), 'INDIFFERENT')


if __name__ == '__main__':
    unittest.main()
