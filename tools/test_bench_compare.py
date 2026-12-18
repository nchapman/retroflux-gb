"""Run with python3 -B tools/test_bench_compare.py."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from bench_compare import parse, report, validate
from bench_gameplay import replay_args


DIGEST = 'a' * 64


def trial(short, long):
    return parse(f'short\t30\t{short}\t{DIGEST}\t{short}\n'
                 f'long\t90\t{long}\t{DIGEST}\t60000\n')


class ReplayTests(unittest.TestCase):
    @patch.dict(os.environ, RETROFLUX_LAB='other', RETROFLUX_RECORDING_LAB='my lab')
    @patch('subprocess.run')
    def test_locked_replay_inputs(self, run):
        with tempfile.TemporaryDirectory() as directory:
            for suite in ['v1', 'cgb-v1', 'v2', 'cgb-v2']:
                with self.subTest(suite=suite):
                    self.check_suite(suite, Path(directory), run)

    def check_suite(self, suite, tmp, run):
        root = Path('.retroflux/gameplay') / suite
        key = 'recording' if suite.endswith('v2') else 'movie'
        source = 'recordings/game.rfr' if key == 'recording' else 'movies/game.rfm'
        case = {'id': 'game', 'content': 'roms/A Game.zip', key: source}
        expected = {key + '_checksum': DIGEST, 'content': 'b' * 64, 'frames': 3}
        lock = {'plan': {'cases': [case]}, 'expected': {'game': expected}}
        info = {'verified': True, 'checksum': DIGEST, 'content_id': 'b' * 64, 'frames': 3}
        changes = [{'frame': 1, 'player': 1, 'buttons': ['A'], 'left': [0, 0], 'right': [0, 0]},
                   {'frame': 3, 'player': 2, 'buttons': ['B'], 'left': [-1, 2], 'right': [0, 0]}]
        run.side_effect = [None, subprocess.CompletedProcess([], 0, json.dumps(info)),
                           subprocess.CompletedProcess([], 0, json.dumps({'changes': changes}))]
        with patch.object(Path, 'read_text', return_value=json.dumps(lock)):
            args = replay_args(suite, tmp)
        movie = tmp / 'game.rfm' if key == 'recording' else root / source
        self.assertEqual(args, ['--replay', 'game', root / 'roms/A Game.zip', movie, DIGEST])
        if key == 'recording':
            self.assertEqual(run.call_args.args[0], ['my lab', 'recording', 'inspect', root / source, '--json'])
            p1 = bytes([0, 1]) + bytes(8)
            p2 = bytes([1, 0, 255, 255, 2, 0]) + bytes(4)
            self.assertEqual(movie.read_bytes(), b'RFXINPT' + bytes([1]) + bytes.fromhex(info['content_id'])
                             + (p1 + bytes(30)) * 2 + p1 + p2 + bytes(20) + bytes.fromhex(DIGEST))

    @patch('subprocess.run')
    def test_malformed_lab_response_identifies_suite(self, run):
        lock = {'plan': {'cases': [{'id': 'game', 'recording': 'game.rfr'}]}, 'expected': {'game': {}}}
        run.return_value.stdout = '{}'
        with patch.object(Path, 'read_text', return_value=json.dumps(lock)):
            with self.assertRaisesRegex(ValueError, 'v2'):
                replay_args('v2', Path('tmp'))

    @patch('subprocess.run', side_effect=subprocess.CalledProcessError(1, 'shasum'))
    def test_failed_pin_stops_before_conversion(self, run):
        with self.assertRaises(subprocess.CalledProcessError):
            replay_args('v2', Path('tmp'))
        run.assert_called_once()

    @patch('subprocess.run')
    def test_unreviewed_suite_is_rejected_before_reading_files(self, run):
        with self.assertRaisesRegex(ValueError, 'GB_SUITE'):
            replay_args('rtc', Path('tmp'))
        run.assert_not_called()

    @patch('subprocess.run', side_effect=[None, subprocess.CalledProcessError(2, 'lab')])
    def test_failed_conversion_reports_required_lab(self, run):
        lock = {'plan': {'cases': [{'id': 'game', 'recording': 'game.rfr'}]}, 'expected': {'game': {}}}
        with patch.object(Path, 'read_text', return_value=json.dumps(lock)):
            with self.assertRaisesRegex(ValueError, 'RETROFLUX_RECORDING_LAB'):
                replay_args('v2', Path('tmp'))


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
