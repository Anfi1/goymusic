"""Offline tests for account metadata scoped to a single API instance."""
from concurrent.futures import ThreadPoolExecutor
import gc
import io
from contextlib import redirect_stderr
from threading import Event
import unittest
import weakref

from backend.account import fetch_account_info, get_owner_id, playlist_to_dict


class FixtureClient:
    def __init__(self, response):
        self.response = response
        self.calls = 0

    def get_account_info(self):
        self.calls += 1
        return self.response()


class EqualClient(FixtureClient):
    def __eq__(self, other):
        return isinstance(other, EqualClient)


def playlist(author):
    return {'playlistId': 'PL-fixture', 'title': 'Fixture playlist', 'author': author}


class AccountCacheTests(unittest.TestCase):
    def test_account_and_playlist_ownership_follow_client_replacement(self):
        first = EqualClient(lambda: {'channelId': 'fixture-a', 'accountName': 'First'})
        second = EqualClient(lambda: {'channelId': 'fixture-b', 'accountName': 'Second'})
        active = first
        get_api = lambda: active

        self.assertEqual(fetch_account_info(get_api)['accountName'], 'First')
        self.assertTrue(playlist_to_dict(get_api, playlist({'id': 'fixture-a'}))['owned'])
        active = second
        self.assertEqual(get_owner_id(get_api), 'fixture-b')
        self.assertFalse(playlist_to_dict(get_api, playlist({'id': 'fixture-a', 'name': 'First'}))['owned'])
        self.assertTrue(playlist_to_dict(get_api, playlist({'id': 'fixture-b'}))['owned'])
        self.assertTrue(playlist_to_dict(get_api, playlist('Second'))['owned'])
        self.assertEqual((first.calls, second.calls), (1, 1))

    def test_in_flight_response_from_old_client_does_not_replace_new_account(self):
        entered = Event()
        release = Event()

        def delayed():
            entered.set()
            if not release.wait(5):
                raise TimeoutError
            return {'channelId': 'fixture-a'}

        first = FixtureClient(delayed)
        second = FixtureClient(lambda: {'channelId': 'fixture-b'})
        with ThreadPoolExecutor(max_workers=2) as pool:
            old = pool.submit(fetch_account_info, lambda: first)
            try:
                self.assertTrue(entered.wait(5))
                new = pool.submit(get_owner_id, lambda: second)
                self.assertEqual(new.result(timeout=3), 'fixture-b')
            finally:
                release.set()
            self.assertEqual(old.result(timeout=5)['channelId'], 'fixture-a')
        self.assertEqual(get_owner_id(lambda: second), 'fixture-b')
        self.assertEqual(second.calls, 1)

    def test_simultaneous_consumers_share_one_account_fetch(self):
        entered = Event()
        release = Event()
        second_entered = Event()

        def delayed():
            entered.set()
            if not release.wait(5):
                raise TimeoutError
            return {'channelId': 'fixture'}

        client = FixtureClient(delayed)

        def second_getter():
            second_entered.set()
            return client

        with ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(get_owner_id, lambda: client)
            try:
                self.assertTrue(entered.wait(5))
                second = pool.submit(get_owner_id, second_getter)
                self.assertTrue(second_entered.wait(5))
            finally:
                release.set()
            self.assertEqual(first.result(timeout=5), 'fixture')
            self.assertEqual(second.result(timeout=5), 'fixture')
        self.assertEqual(client.calls, 1)

    def test_cache_does_not_keep_client_alive(self):
        client = FixtureClient(lambda: {'channelId': 'fixture'})
        client_ref = weakref.ref(client)
        self.assertEqual(get_owner_id(lambda: client), 'fixture')
        del client
        gc.collect()
        self.assertIsNone(client_ref())

    def test_failed_or_empty_responses_do_not_block_retry(self):
        replies = iter([OSError('synthetic diagnostic detail'), None, {}, {'channelId': 'fixture'}])

        def result():
            reply = next(replies)
            if isinstance(reply, Exception):
                raise reply
            return reply

        client = FixtureClient(result)
        warning = io.StringIO()
        with redirect_stderr(warning):
            self.assertEqual(fetch_account_info(lambda: client), {})
        self.assertNotIn('synthetic diagnostic detail', warning.getvalue())
        self.assertIsNone(get_owner_id(lambda: client))
        self.assertIsNone(get_owner_id(lambda: client))
        self.assertEqual(get_owner_id(lambda: client), 'fixture')

    def test_skipped_ownership_does_not_access_api(self):
        def get_api():
            self.fail('API was requested for an explicitly skipped ownership check')

        item = playlist_to_dict(get_api, playlist('First'), skip_owner_check=True)
        self.assertFalse(item['owned'])


if __name__ == '__main__':
    unittest.main()
