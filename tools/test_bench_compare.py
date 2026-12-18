"""Run with python3 -B tools/test_bench_compare.py."""

import json
import os
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

from bench_compare import parse, report, validate
from bench_gameplay import replay_args


DIGEST = 'a' * 64


def trial(short, long):
    return parse(f'short\t30\t{short}\t{DIGEST}\t{short}\n'
                 f'long\t90\t{long}\t{DIGEST}\t60000\n')


class ReplayTests(unittest.TestCase):
    info = {'verified': True, 'checksum': DIGEST, 'content_id': 'b' * 64, 'frames': 3}

    def replay(self, suite):
        key = 'recording' if suite.endswith('v2') else 'movie'
        source = 'recordings/game.rfr' if key == 'recording' else 'movies/game.rfm'
        case = {'id': 'game', 'content': 'roms/A Game.zip', key: source}
        expected = {key + '_checksum': DIGEST, 'content': 'b' * 64, 'frames': 3}
        lock = {'plan': {'cases': [case]}, 'expected': {'game': expected}}
        with patch.object(Path, 'read_text', autospec=True, return_value=json.dumps(lock)) as read:
            args = replay_args(suite)
        read.assert_called_once_with(Path('.retroflux/gameplay') / suite / 'lock.json')
        return args

    @patch.dict(os.environ, RETROFLUX_LAB='my lab')
    @patch('subprocess.run')
    def test_locked_replay_inputs(self, run):
        run.return_value.stdout = json.dumps(self.info)
        for suite in ['v1', 'cgb-v1', 'v2', 'cgb-v2']:
            with self.subTest(suite=suite):
                run.reset_mock()
                root = Path('.retroflux/gameplay') / suite
                mode = 'cgb' if suite.startswith('cgb-') else 'dmg'
                if suite.endswith('v2'):
                    group = 'compatibility'
                    source = root / 'recordings/game.rfr'
                else:
                    group = 'acceptance'
                    source = root / 'movies/game.rfm'
                self.assertEqual(self.replay(suite),
                                 ['--replay', 'game', root / 'roms/A Game.zip', source, DIGEST])
                pins = Path('suites/gameplay') / group / f'{mode}.sha256'
                self.assertEqual(run.call_args_list[0].args[0], ['shasum', '-a', '256', '-c', pins])
                if group == 'compatibility':
                    self.assertEqual(run.call_count, 2)
                    run.assert_called_with(['my lab', 'recording', 'verify', source, '--json'],
                                           check=True, stdout=subprocess.PIPE)
                else:
                    run.assert_called_once()

    @patch('subprocess.run')
    def test_recording_must_match_every_locked_field(self, run):
        for field, value in [('verified', False), ('frames', 4), ('content_id', DIGEST),
                             ('checksum', 'a' * 63 + 'b')]:
            with self.subTest(field=field):
                run.return_value.stdout = json.dumps({**self.info, field: value})
                with self.assertRaisesRegex(ValueError, 'game.rfr.*frozen lock'):
                    self.replay('v2')

    @patch('subprocess.run')
    def test_malformed_lab_response_identifies_suite(self, run):
        run.return_value.stdout = '{}'
        with self.assertRaisesRegex(ValueError, 'v2'):
            self.replay('v2')

    @patch('subprocess.run', side_effect=subprocess.CalledProcessError(1, 'shasum'))
    def test_failed_pin_stops_before_verification(self, run):
        with self.assertRaises(subprocess.CalledProcessError):
            replay_args('v2')
        run.assert_called_once()

    @patch('subprocess.run')
    def test_unreviewed_suite_is_rejected_before_reading_files(self, run):
        with self.assertRaisesRegex(ValueError, 'GB_SUITE'):
            replay_args('rtc')
        run.assert_not_called()

    @patch.dict(os.environ, RETROFLUX_LAB='')
    @patch('subprocess.run', side_effect=[None, subprocess.CalledProcessError(2, 'lab')])
    def test_failed_verification_reports_required_lab(self, run):
        with self.assertRaisesRegex(ValueError, 'RETROFLUX_LAB'):
            self.replay('v2')
        self.assertEqual(run.call_args.args[0][0], '../retroflux/target/debug/retroflux-lab')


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
