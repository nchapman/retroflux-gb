"""Run with python3 -B tools/test_bench_compare.py."""

from contextlib import chdir
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import bench_compare
from bench_compare import measure, parse_results

DIGEST = 'a' * 64


def trial(short, long):
    def row(name, frames, ns, block):
        return dict(name=name, frames=frames, elapsed_ns=ns, digest=DIGEST, block_ns=block,
                    p50_ns=1, p95_ns=2, p99_ns=3, slowest_start=1, slowest_ns=ns)
    return [row('short', 30, short, short), row('long', 90, long, 60000)]


def output(rows):
    return '\n'.join(map(json.dumps, rows))


def compare(*trials):
    with patch('bench_compare.subprocess.check_output', side_effect=map(output, trials)) as run:
        result = measure(['a', 'b'], len(trials) // 2, b'workload', 10, True)
        assert run.call_args_list[0].args[0] == ['a', '--windows', '--workload']
        return result


class ComparisonTests(unittest.TestCase):
    def test_comparison_uses_script_checkout_from_another_directory(self):
        root = Path(__file__).resolve().parents[1]
        args = SimpleNamespace(base='HEAD', workload='input.json', pairs=1,
                               timeout=10, windows=False, json=True)
        rows = output(trial(30000, 180000))
        with (TemporaryDirectory() as tmp, chdir(tmp),
              patch('subprocess.check_output', side_effect=['commit', 'rustc', rows, rows]) as read,
              patch('subprocess.run') as run, patch('builtins.print')):
            Path('input.json').write_bytes(b'workload')
            bench_compare.compare(args, Path.cwd())
            self.assertEqual(read.call_args_list[0].kwargs['cwd'], root)  # git rev-parse
            self.assertEqual(run.call_args_list[0].kwargs['cwd'], root)  # git archive
            self.assertEqual(run.call_args_list[-1].kwargs['cwd'], root)  # worktree build
            for harness in ('examples/bench.rs', 'examples/support/workload.rs'):
                self.assertEqual((Path('base') / harness).read_bytes(), (root / harness).read_bytes())

    def test_game_times_weighted_by_frames_and_slowest_window(self):
        rows, total = compare(trial(30000, 180000), trial(60000, 90000))
        self.assertEqual([r['paired_change_percent'] for r in rows], [100, -50])
        self.assertEqual(rows[0]['base']['block_ns'], 30000)
        self.assertEqual(rows[0]['worktree']['block_ns'], 60000)
        self.assertEqual(rows[1]['base']['block_ns'], 60000)
        self.assertEqual(total['frames'], 120)
        self.assertEqual(total['base_ns_per_frame'], 1750)
        self.assertEqual(total['worktree_ns_per_frame'], 1250)
        self.assertAlmostEqual(total['paired_change_percent'], -100 * 2 / 7)

    def test_delta_is_paired_not_ratio_of_medians(self):
        # Process order AB BA AB.
        rows, _ = compare(*(trial(ns, 180000) for ns in (30000, 60000, 30000, 60000, 90000, 180000)))
        self.assertEqual(rows[0]['paired_change_percent'], 100)
        self.assertEqual(rows[0]['base']['ns_per_frame'], 2000)
        self.assertEqual(rows[0]['worktree']['ns_per_frame'], 2000)

    def test_even_the_last_digest_nibble_must_match(self):
        other = trial(30000, 180000)
        other[1]['digest'] = 'a' * 63 + 'b'
        with self.assertRaisesRegex(ValueError, 'long frame count or digest changed'):
            compare(trial(30000, 180000), other)
        other[1]['digest'] = DIGEST[:16]
        with self.assertRaisesRegex(ValueError, 'Invalid digest'):
            parse_results(output(other))

    def test_missing_or_changed_workload(self):
        rows = trial(30000, 180000)
        for other in (rows[1:], rows[::-1]):
            with self.assertRaisesRegex(ValueError, 'names or order changed'):
                compare(rows, other)
        with self.assertRaisesRegex(ValueError, 'frame count'):
            compare(rows, [dict(rows[0], frames=31), rows[1]])


if __name__ == '__main__':
    unittest.main()
