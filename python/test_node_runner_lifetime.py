from concurrent.futures import ThreadPoolExecutor
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import api


class FakeTimer:
    def __init__(self, delay, callback, args):
        self.callback = callback
        self.args = args

    def start(self):
        pass

    def cancel(self):
        pass

    def fire(self):
        self.callback(*self.args)


class RunnerLifetime(unittest.TestCase):
    def setUp(self):
        self.now = 0.0
        self.runners = []

        def make_cipher(**kwargs):
            sig, nsig = Mock(), Mock()
            self.runners.append((sig, nsig))
            return SimpleNamespace(
                runner_sig=sig, runner_nsig=nsig,
                get_sig=Mock(return_value="fixture"), get_nsig=Mock(return_value="fixture"),
            )

        self.make_cipher = Mock(side_effect=make_cipher)
        self.helper = api._IdleNodeHelper(
            idle_seconds=12.0, clock=lambda: self.now, timer_factory=FakeTimer,
            stop=api._close_ptf_runners,
        )
        self.enterContext(patch.object(api, "_ptf_helper", self.helper))
        self.enterContext(patch.object(api, "_ejs_failed_js_url", "fixture"))
        self.enterContext(patch.object(
            api, "_pytubefix_dependencies", return_value=SimpleNamespace(_PtfCipher=self.make_cipher),
        ))
        self.addCleanup(self.helper.shutdown)

    def test_hot_calls_reuse_pair_and_idle_closes_both(self):
        with ThreadPoolExecutor(max_workers=8) as pool:
            results = list(pool.map(
                lambda _: api._LazyCipher("fixture", "fixture").get_sig("fixture"), range(24),
            ))
        self.assertEqual(results, ["fixture"] * 24)
        self.make_cipher.assert_called_once()
        self.now = 11
        cold_timer = self.helper._timer[1]
        self.now = 12
        api._LazyCipher("fixture", "fixture").get_nsig("fixture")
        cold_timer.fire()
        self.assertIsNotNone(self.helper.entry)
        self.now = 24
        self.helper._timer[1].fire()
        self.assertIsNone(self.helper.entry)
        for runner in self.runners[0]:
            runner.close.assert_called_once()
        api._LazyCipher("fixture", "fixture").get_sig("fixture")
        self.assertEqual(self.make_cipher.call_count, 2)

    def test_shutdown_closes_pair_and_rejects_late_requests(self):
        cipher = api._LazyCipher("fixture", "fixture")
        cipher.get_sig("fixture")
        stale_timer = self.helper._timer[1]
        self.helper.shutdown()
        stale_timer.fire()
        for runner in self.runners[0]:
            runner.close.assert_called_once()
        with self.assertRaises(api._NodeHelperClosed):
            cipher.get_sig("fixture")
        self.make_cipher.assert_called_once()
