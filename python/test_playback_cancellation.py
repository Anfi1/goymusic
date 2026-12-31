"""Offline tests for the playback cancellation acknowledgement."""
import concurrent.futures
import threading
import unittest
from types import SimpleNamespace
from unittest.mock import patch

import api


class PlaybackCancellation(unittest.TestCase):
    def request(self, call_id='fixture', *, skip_fast=False):
        return {'command': 'get_stream_url', 'playback': True, 'callId': call_id,
                'videoId': 'fixture', 'skipFast': skip_fast}

    def cancel(self, call_id='fixture'):
        api._dispatch_request({'command': 'cancel', 'callId': call_id})

    def test_registration_precedes_worker_and_cancel_is_inline(self):
        request = self.request()
        scheduled = []

        class DeferredThread:
            def __init__(self, *, target, args, daemon):
                self.target, self.args = target, args

            def start(self):
                scheduled.append((self.target, self.args))

        def reply(data):
            self.assertNotIn(data['callId'], api.active_tasks)
            replies.append(data)

        replies = []
        with patch.object(api.threading, 'Thread', DeferredThread), \
             patch.object(api, 'safe_print', side_effect=reply), \
             patch.dict(api.COMMANDS, {'get_stream_url': lambda *_: self.fail('unexpected playback')}):
            api._dispatch_request(request)
            self.assertIn('fixture', api.active_tasks)
            self.cancel()
            self.assertEqual(len(scheduled), 1)
            self.assertEqual(replies, [])
            target, args = scheduled.pop()
            target(*args)
        self.assertEqual(replies, [{'callId': 'fixture', 'status': 'error', 'message': 'Catalog request cancelled'}])

    def test_cancel_after_success_does_not_send_a_second_terminal_response(self):
        import contextlib
        import io
        import json

        def respond(_request, ctx):
            api.safe_print({'callId': ctx.call_id, 'status': 'ok'})
            self.cancel()

        with patch.dict(api.COMMANDS, {'get_stream_url': respond}), contextlib.redirect_stdout(io.StringIO()) as out:
            api.handle_request(self.request())
        self.assertEqual(json.loads(out.getvalue()), {'callId': 'fixture', 'status': 'ok'})

    def test_marked_fast_path_releases_the_waiter_before_the_nested_job_finishes(self):
        entered, release = threading.Event(), threading.Event()
        replies = []

        def fast(*_):
            entered.set()
            if not release.wait(5):
                raise TimeoutError('fixture did not release')
            return 'synthetic', None, 'fixture', None, {}

        with patch.object(api, '_resolve_fast_full', side_effect=fast), \
             patch.object(api, '_fast_cooldown_until', 0), \
             patch.object(api.stream_proxy, 'register') as register, \
             patch.object(api, 'safe_print', side_effect=replies.append):
            worker = threading.Thread(target=api.handle_request, args=(self.request(),))
            worker.start()
            try:
                self.assertTrue(entered.wait(5))
                self.cancel()
                worker.join(2)
                self.assertFalse(worker.is_alive())
                self.assertFalse(release.is_set())
            finally:
                release.set()
                worker.join(5)
            self.assertFalse(worker.is_alive())
            register.assert_not_called()
        self.assertEqual([row['message'] for row in replies], ['Catalog request cancelled'])
        self.assertNotIn('fixture', api.active_tasks)

    def test_failed_resolve_does_not_wait_for_pending_metadata(self):
        nested = concurrent.futures.Future()
        nested.set_running_or_notify_cancel()
        with patch.object(api, '_submit_playback', return_value=nested) as submit, \
             patch.object(api, '_wait_playback') as wait, \
             patch.object(api, '_race_youtube_stream', return_value=(None, None)), \
             patch.object(api, '_fast_cooldown_until', float('inf')), \
             patch.object(api.stream_proxy, 'register') as register, \
             patch.object(api, 'safe_print') as reply:
            api.handle_request(self.request())
            wait.assert_not_called()
            self.assertFalse(nested.done())
            self.assertTrue(submit.call_args.args[2].is_set())
            register.assert_not_called()
            self.assertEqual(reply.call_args.args[0]['status'], 'error')
        nested.set_result((None, None, None))

    def test_rust_returns_ready_url_without_waiting_for_running_metadata(self):
        nested = concurrent.futures.Future()
        nested.set_running_or_notify_cancel()
        with patch.object(api, '_submit_playback', return_value=nested) as submit, \
             patch.object(api, '_wait_playback', side_effect=AssertionError('unexpected metadata wait')), \
             patch.object(api, '_race_youtube_stream', return_value=('synthetic', 'mock')), \
             patch.object(api, '_fast_cooldown_until', float('inf')), \
             patch.object(api.stream_proxy, 'register', return_value='local-url'), \
             patch.object(api, 'safe_print') as reply:
            api.handle_request(self.request())
        try:
            self.assertFalse(nested.done())
            self.assertTrue(submit.call_args.args[2].is_set())
            self.assertEqual(reply.call_args.args[0]['url'], 'local-url')
            self.assertIsNone(reply.call_args.args[0]['loudness'])
        finally:
            nested.set_result((None, None, None))

    def test_electron_bounds_wait_for_fallback_metadata(self):
        ctx = SimpleNamespace(call_id='fixture', is_cancelled=lambda: False)
        request = {'videoId': 'abcdefghijk', 'prefetch': True}
        with patch.object(api, '_fast_cooldown_until', float('inf')), \
             patch.object(api.concurrent.futures, 'ThreadPoolExecutor') as pool, \
             patch.object(api, '_race_youtube_stream', return_value=('synthetic', 'mock')) as race, \
             patch.object(api.stream_proxy, 'register', return_value='local-url'), \
             patch.object(api, 'safe_print') as reply:
            meta = pool.return_value.submit.return_value
            meta.result.return_value = (-12.0, 'watchtime-fixture', 'playback-fixture')
            api.get_stream_url(request, ctx)
        race.assert_called_once_with('abcdefghijk', retry_route=None, max_wait=6.0)
        meta.result.assert_called_once_with(timeout=0.25)
        self.assertEqual(reply.call_args.args[0]['watchtimeUrl'], 'watchtime-fixture')
        self.assertEqual(reply.call_args.args[0]['loudness'], -12.0)
        pool.return_value.shutdown.assert_called_once_with(wait=False)

    def test_prefetch_reuses_only_the_previous_resolver_on_fast_miss(self):
        request = {**self.request(), 'videoId': 'abcdefghijk', 'prefetch': True}
        with patch.object(api, '_fast_cooldown_until', 0), \
             patch.object(api, '_last_playback_resolver', 'previous'), \
             patch.object(api, '_resolve_fast_full', return_value=None), \
             patch.object(api, '_race_youtube_stream', return_value=('synthetic', 'previous')) as warm, \
             patch.object(api.stream_proxy, 'register', return_value='local-url'), \
             patch.object(api, 'safe_print') as reply:
            api.handle_request(request)
            warm.assert_called_once_with('abcdefghijk', preferred_only='previous')
            self.assertEqual(reply.call_args.args[0]['url'], 'local-url')

    def test_prefetch_only_uses_the_fast_path_and_returns_a_miss(self):
        request = {**self.request(), 'videoId': 'abcdefghijk', 'prefetch': True}
        with patch.object(api, '_fast_cooldown_until', 0), \
             patch.object(api, '_last_playback_resolver', None), \
             patch.object(api, '_resolve_fast_full', return_value=(None, None, 'abcdefghijk', None, None)) as fast, \
             patch.object(api, '_race_youtube_stream', side_effect=AssertionError('unexpected fallback')), \
             patch.object(api, 'get_api', side_effect=AssertionError('unexpected metadata fetch')), \
             patch.object(api.stream_proxy, 'register', side_effect=AssertionError('unexpected proxy slot')), \
             patch.object(api, 'safe_print') as reply:
            api.handle_request(request)
        fast.assert_called_once_with('abcdefghijk', None)
        self.assertEqual(reply.call_args.args[0]['code'], 'prefetch_miss')

    def test_prefetch_returns_fast_url_for_normal_playback_cache(self):
        request = {**self.request(), 'videoId': 'abcdefghijk', 'prefetch': True}
        with patch.object(api, '_fast_cooldown_until', 0), \
             patch.object(api, '_resolve_fast_full', return_value=('synthetic', -12.0, 'abcdefghijk', None, {})), \
             patch.object(api, '_race_youtube_stream', side_effect=AssertionError('unexpected fallback')), \
             patch.object(api.stream_proxy, 'register', return_value='local-url') as register, \
             patch.object(api, 'safe_print') as reply:
            api.handle_request(request)
        register.assert_called_once_with('synthetic')
        self.assertEqual(reply.call_args.args[0]['url'], 'local-url')
        self.assertEqual(reply.call_args.args[0]['loudness'], -12.0)

    def test_prefetch_misses_without_work_on_cooldown_or_unsupported_request(self):
        request = {**self.request(), 'videoId': 'abcdefghijk', 'prefetch': True}
        for overrides, cooldown in (({}, float('inf')), ({'skipFast': True}, 0), ({'videoId': 'invalid'}, 0)):
            with self.subTest(overrides=overrides, cooldown=cooldown), \
                 patch.object(api, '_fast_cooldown_until', cooldown), \
                 patch.object(api, '_submit_playback', side_effect=AssertionError('unexpected worker')), \
                 patch.object(api, '_race_youtube_stream', side_effect=AssertionError('unexpected fallback')), \
                 patch.object(api, 'safe_print') as reply:
                api.handle_request({**request, **overrides})
                self.assertEqual(reply.call_args.args[0]['code'], 'prefetch_miss')
                self.assertEqual(api._fast_cooldown_until, cooldown)

    def test_cancelled_prefetch_holds_its_admission_until_the_worker_finishes(self):
        entered, release, completed = threading.Event(), threading.Event(), threading.Event()
        request = {**self.request(), 'videoId': 'abcdefghijk', 'prefetch': True}
        slot = threading.BoundedSemaphore(1)

        def fast(*_):
            entered.set()
            if not release.wait(5):
                raise TimeoutError('fixture did not release')
            return 'synthetic', None, 'abcdefghijk', None, {}

        def submit(job):
            def observed():
                try:
                    return job()
                finally:
                    completed.set()
            return executor.submit(observed)

        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor, \
             patch.object(api, '_playback_executor', SimpleNamespace(submit=submit)), \
             patch.object(api, '_prefetch_admission', slot), \
             patch.object(api, '_fast_cooldown_until', 0), \
             patch.object(api, '_resolve_fast_full', side_effect=fast), \
             patch.object(api.stream_proxy, 'register') as register, \
             patch.object(api, 'safe_print') as reply:
            worker = threading.Thread(target=api.handle_request, args=(request,))
            worker.start()
            try:
                self.assertTrue(entered.wait(5))
                self.cancel()
                worker.join(2)
                self.assertFalse(worker.is_alive())
                api.handle_request({**request, 'callId': 'next-prefetch'})
                self.assertEqual(reply.call_args_list[0].args[0]['message'], 'Catalog request cancelled')
                self.assertEqual(reply.call_args_list[1].args[0]['code'], 'prefetch_miss')
                self.assertFalse(completed.is_set())
                register.assert_not_called()
            finally:
                release.set()
                worker.join(5)
            self.assertTrue(completed.wait(5))
            self.assertTrue(slot.acquire(blocking=False))
            slot.release()

    def test_race_wait_drops_interest_without_waiting_for_running_jobs(self):
        waiting = threading.Event()
        replies, jobs, race_finished = [], [], []
        wait = api._wait_playback

        def submit(_ctx, _fn, finished=None):
            job = concurrent.futures.Future()
            job.set_running_or_notify_cancel()
            jobs.append(job)
            if finished is not None:
                race_finished.append(finished)
            return job

        def wait_with_signal(*args, **kwargs):
            waiting.set()
            return wait(*args, **kwargs)

        with patch.object(api, '_wait_playback', side_effect=wait_with_signal), \
             patch.object(api, '_submit_playback', side_effect=submit), \
             patch.object(api, '_fast_cooldown_until', float('inf')), \
             patch.object(api.stream_proxy, 'register') as register, \
             patch.object(api, 'safe_print', side_effect=replies.append):
            worker = threading.Thread(target=api.handle_request, args=(self.request(),))
            worker.start()
            try:
                self.assertTrue(waiting.wait(5))
                self.cancel()
                worker.join(5)
                self.assertFalse(worker.is_alive())
                self.assertTrue(race_finished and all(flag.is_set() for flag in race_finished))
                self.assertTrue(all(not job.done() for job in jobs))
            finally:
                for job in jobs:
                    job.set_result(None)
                worker.join(5)
            register.assert_not_called()
        self.assertEqual([row['message'] for row in replies], ['Catalog request cancelled'])

    def test_nested_admission_stays_bounded_until_queued_jobs_are_drained(self):
        class DeferredExecutor:
            def __init__(self):
                self.jobs = []

            def submit(self, job):
                self.jobs.append(job)
                return concurrent.futures.Future()

        executor = DeferredExecutor()
        admission = threading.BoundedSemaphore(2)
        cancelled = threading.Event()
        ctx = SimpleNamespace(is_cancelled=cancelled.is_set)
        entered = threading.Event()
        third_result = []

        def third():
            entered.set()
            try:
                api._submit_playback(ctx, lambda: self.fail('unexpected nested job'))
            except api._PlaybackCancelled:
                third_result.append('cancelled')

        with patch.object(api, '_playback_executor', executor), \
             patch.object(api, '_playback_admission', admission):
            for _ in range(2):
                api._submit_playback(ctx, lambda: self.fail('unexpected nested job'))
            worker = threading.Thread(target=third)
            worker.start()
            try:
                self.assertTrue(entered.wait(5))
                cancelled.set()
                worker.join(5)
                self.assertFalse(worker.is_alive())
                self.assertEqual(third_result, ['cancelled'])
                self.assertEqual(len(executor.jobs), 2)
                for job in executor.jobs:
                    with self.assertRaises(api._PlaybackCancelled):
                        job()
            finally:
                cancelled.set()
                worker.join(5)
        self.assertTrue(admission.acquire(blocking=False))
        self.assertTrue(admission.acquire(blocking=False))


if __name__ == '__main__':
    unittest.main()
