import os
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import api  # noqa: E402


class _DummyCtx:
    def __init__(self, call_id='test-call'):
        self.call_id = call_id
        self.cancelled = False


class TestStreamFallbackAndPoToken(unittest.TestCase):
    def setUp(self):
        self._orig_po = api._yt_po_token
        self._orig_dsid = api._yt_data_sync_id
        self._orig_skips = api._fast_consecutive_skips
        self._orig_last_skip = api._fast_last_skip_at
        self._orig_cooldown = api._fast_cooldown_until
        api._yt_po_token = None
        api._yt_data_sync_id = None
        api._fast_consecutive_skips = 0
        api._fast_last_skip_at = 0.0
        api._fast_cooldown_until = 0.0
        api._ptf_pot_cache.clear()

    def tearDown(self):
        api._yt_po_token = self._orig_po
        api._yt_data_sync_id = self._orig_dsid
        api._fast_consecutive_skips = self._orig_skips
        api._fast_last_skip_at = self._orig_last_skip
        api._fast_cooldown_until = self._orig_cooldown
        api._ptf_pot_cache.clear()

    def test_set_po_token_ignores_short_cold_start_token(self):
        with patch.object(api, 'safe_print') as mocked_print:
            api.set_po_token({'token': 'short16charstoken'[:16], 'dataSyncId': 'ds-1'}, _DummyCtx())
            self.assertIsNone(api._yt_po_token)
            self.assertEqual(api._yt_data_sync_id, 'ds-1')
            self.assertTrue(mocked_print.called)

        valid_token = 'M' * 120
        with patch.object(api, 'safe_print'):
            api.set_po_token({'token': valid_token, 'dataSyncId': 'ds-2'}, _DummyCtx())
            self.assertEqual(api._yt_po_token, valid_token)
            self.assertEqual(api._yt_data_sync_id, 'ds-2')

    def test_rejected_secondary_url_does_not_disable_fast_path(self):
        with patch.object(api, '_race_youtube_stream', return_value=('https://audio.invalid/test', 'web')) as race, \
             patch.object(api, 'get_api', side_effect=RuntimeError('no metadata')), \
             patch.object(api, 'safe_print'):
            api.get_stream_url({'videoId': 'example', 'skipFast': True, 'retryRoute': 'visionos'}, _DummyCtx())
            race.assert_called_once_with('example', retry_route='visionos', max_wait=12.0)
            self.assertEqual(api._fast_consecutive_skips, 0)

    def test_slow_background_resolvers_have_a_deadline(self):
        import concurrent.futures
        futures = [concurrent.futures.Future() for _ in range(4)]
        futures[0].set_result('https://audio.invalid/retry')
        with patch.object(concurrent.futures.ThreadPoolExecutor, 'submit', side_effect=futures):
            self.assertEqual(api._race_youtube_stream('example', retry_route='visionos', max_wait=0.01),
                             ('https://audio.invalid/retry', 'visionos'))

    def test_skip_fast_bypasses_fast_and_activates_cooldown_after_two_retries(self):
        api._ptf_pot_cache['vid1'] = (9999999999.0, 'vd', 'pot')
        emitted = []

        with patch.object(api, '_resolve_fast_full') as mock_fast, \
             patch.object(api, '_race_youtube_stream', return_value=('https://raced.example/audio', 'visionos')) as mock_race, \
             patch.object(api, 'get_api', side_effect=RuntimeError('skip meta')), \
             patch.object(api, 'safe_print', side_effect=lambda payload: emitted.append(payload)):
            # 1-я ошибка плеера -> skipFast=True обходит fast и чистит кэш pot
            api.get_stream_url({'videoId': 'vid1', 'skipFast': True}, _DummyCtx('c1'))
            self.assertEqual(mock_fast.call_count, 0)
            self.assertEqual(mock_race.call_count, 1)
            self.assertNotIn('vid1', api._ptf_pot_cache)
            self.assertEqual(emitted[-1]['url'], 'https://raced.example/audio')

            # 2-я подряд ошибка плеера -> активирует cooldown на fast
            api.get_stream_url({'videoId': 'vid2', 'skipFast': True}, _DummyCtx('c2'))
            self.assertEqual(mock_fast.call_count, 0)
            self.assertEqual(mock_race.call_count, 2)

            # 3-й трек (уже без skipFast) сразу идет в race из-за cooldown
            api.get_stream_url({'videoId': 'vid3'}, _DummyCtx('c3'))
            self.assertEqual(mock_fast.call_count, 0)
            self.assertEqual(mock_race.call_count, 3)


if __name__ == '__main__':
    unittest.main()
