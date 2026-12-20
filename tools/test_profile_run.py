import unittest

from profile_run import add_pass, cases_for


class ProfileTest(unittest.TestCase):
    def setUp(self):
        self.routes = [dict(suite='v1', id='probe', frames=5, content_id='a' * 64,
                            recording_checksum='b' * 64)]
        self.cases = cases_for(dict(cases=self.routes), first=3, frames=None)
        self.row = dict(self.cases[0], digest='c' * 64, ns=[1, 2, 3])

    def test_combines_passes_without_dropping_zero_buckets(self):
        add_pass(self.cases, self.routes, [self.row], None, counters=False)
        series = {'dist.bus.early_barrier.lcd_poll': [0, 0, 0], 'dist.bus.early_barrier.other': [1, 2, 3]}
        add_pass(self.cases, self.routes, [dict(self.row, counters=series)], None, counters=True)
        self.assertEqual(self.cases[0]['trials'], [[1, 2, 3]])
        self.assertEqual(self.cases[0]['counters'], series)

    def test_refuses_misaligned_passes(self):
        with self.assertRaisesRegex(ValueError, 'outside recording'):
            cases_for(dict(cases=self.routes), first=5, frames=2)
        add_pass(self.cases, self.routes, [self.row], None, counters=False)
        for change, problem in [({'digest': 'd' * 64}, 'digest changed'),
                                ({'first': 2}, 'window'), ({'ns': [2, 3]}, 'invalid frame series'),
                                ({'ns': [0, 2, 3]}, 'invalid frame series')]:
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, problem):
                add_pass(self.cases, self.routes, [dict(self.row, **change)], None, counters=False)
        with self.assertRaises(ValueError):
            add_pass(self.cases, self.routes, [], None, counters=False)
