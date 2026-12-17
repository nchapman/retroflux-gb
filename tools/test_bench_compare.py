"""Run with python3 -B tools/test_bench_compare.py."""

import unittest

from bench_compare import parse, report, validate


DIGEST = 'a' * 64


def trial(short, long):
    return parse(f'short\t30\t{short}\t{DIGEST}\t{short}\n'
                 f'long\t90\t{long}\t{DIGEST}\t60000\n')


class ComparisonTests(unittest.TestCase):
    def test_game_times_weighted_by_frames_and_slowest_window(self):
        rows = report([(trial(30000, 180000), trial(60000, 90000))], True)
        self.assertRegex(rows, r'short +30 +1.00 +2.00 +\+100.00% +1.00 -> 2.00')
        self.assertRegex(rows, r'long +90 +2.00 +1.00 +-50.00%')
        self.assertRegex(rows, r'weighted total +120 +1.75 +1.25 +-28.57%')

    def test_delta_is_paired_not_ratio_of_medians(self):
        pairs = [(trial(a, 180000), trial(b, 180000)) for a, b in
                 [(30000, 60000), (60000, 30000), (90000, 180000)]]
        self.assertRegex(report(pairs, False), r'short +30 +2.00 +2.00 +\+100.00%')

    def test_even_the_last_digest_nibble_must_match(self):
        expected = trial(30000, 180000)
        other = expected.copy()
        other['long'] = expected['long']._replace(digest='a' * 63 + 'b')
        with self.assertRaisesRegex(ValueError, 'long: digest mismatch'):
            validate(expected, other)
        with self.assertRaisesRegex(ValueError, 'full BLAKE3'):
            parse(f'game\t1\t1\t{DIGEST[:16]}\t0')

    def test_missing_or_changed_workload(self):
        rows = trial(30000, 180000)
        with self.assertRaisesRegex(ValueError, 'workloads changed'):
            validate(rows, {'long': rows['long']})
        with self.assertRaisesRegex(ValueError, 'frame count'):
            validate(rows, dict(rows, short=rows['short']._replace(frames=31)))


if __name__ == '__main__':
    unittest.main()
