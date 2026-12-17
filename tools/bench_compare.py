"""Run the same native SDK benchmark against a trusted commit and the worktree."""

import argparse
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import sys
import tempfile
from typing import NamedTuple


class Sample(NamedTuple):
    frames: int
    ns: int
    digest: str
    slowest_ns: int


def parse(output):
    rows = {}
    for line in output.splitlines():
        name, frames, ns, digest, slowest = line.split('\t')
        sample = Sample(int(frames), int(ns), digest, int(slowest))
        if not name or name in rows or sample.frames <= 0 or sample.ns <= 0:
            raise ValueError(f'invalid or duplicate benchmark row: {line}')
        if not re.fullmatch('[0-9a-f]{64}', digest):
            raise ValueError(f'{name}: expected a full BLAKE3 digest')
        rows[name] = sample
    if not rows:
        raise ValueError('no benchmark rows')
    return rows


def validate(expected, actual):
    if list(actual) != list(expected):
        raise ValueError(f'workloads changed: {list(expected)} vs {list(actual)}')
    for name, row in actual.items():
        if row.frames != expected[name].frames:
            raise ValueError(f'{name}: frame count changed')
        if row.digest != expected[name].digest:
            raise ValueError(f'{name}: digest mismatch: {expected[name].digest} vs {row.digest}')


def report(pairs, windows):
    first = pairs[0][0]
    lines = ['Median us/frame; delta = median paired change (negative is faster)',
             f'{"workload":24} {"frames":>7} {"base":>10} {"current":>10} {"delta":>8}']
    if windows:
        lines[-1] += '   slowest 30 frames (us/frame, base -> current)'

    # Sum elapsed time within each trial *before* computing paired changes.
    for name in [*first, None]:
        keys = [name] if name else first.keys()
        frames = sum(first[k].frames for k in keys)
        times = [(sum(a[k].ns for k in keys), sum(b[k].ns for k in keys)) for a, b in pairs]
        base, current = (median(side) / frames / 1000 for side in zip(*times))
        delta = median(b / a - 1 for a, b in times)
        line = f'{name or "weighted total":24} {frames:7} {base:10.2f} {current:10.2f} {delta:+8.2%}'
        if windows and name and frames >= 30:
            slow = [median(run[name].slowest_ns for run in side) / 30000 for side in zip(*pairs)]
            line += f'   {slow[0]:.2f} -> {slow[1]:.2f}'
        lines.append(line)
    lines.append(f'Full digests match across all {len(pairs)} pairs.')
    return '\n'.join(lines)


def gameplay(suite):
    if not suite:
        return []
    if suite not in ('v1', 'cgb-v1'):
        raise ValueError('expected GB_SUITE=v1 or cgb-v1')
    subprocess.run(['shasum', '-a', '256', '-c', f'suites/gameplay/{suite}.sha256'],
                   check=True, stdout=sys.stderr)
    directory = Path('.retroflux/gameplay') / suite
    lock = json.loads((directory / 'lock.json').read_text())
    args = ['--replay']
    for case in lock['plan']['cases']:
        name = case['id']
        args.extend([name, directory / case['content'], directory / case['movie'],
                     lock['expected'][name]['movie_checksum']])
    return args


def build(source, target):
    subprocess.run(['cargo', 'build', '--locked', '--release', '--example', 'bench',
                    '--target-dir', target, '--quiet'], cwd=source, check=True)
    return target / 'release/examples/bench'


def compare(args, tmp):
    commit = subprocess.check_output(['git', 'rev-parse', '--verify', '--end-of-options',
                                      args.ref + '^{commit}'], text=True).strip()
    suite = os.getenv('GB_SUITE')
    flags = ['--trial-windows' if args.windows else '--trial', *gameplay(suite)]
    print(f'Base {commit} vs worktree | {suite or "synthetic"} | release | '
          f'{subprocess.check_output(["rustc", "-V"], text=True).strip()}', flush=True)
    source = tmp / 'base'
    source.mkdir()
    archive = subprocess.check_output(['git', 'archive', '--format=tar', commit])
    subprocess.run(['tar', '-xf', '-', '-C', source], input=archive, check=True)
    harness = Path('examples/bench.rs')
    (source / harness).write_bytes(harness.read_bytes())
    binaries = [build(source, tmp / 'a'), build('.', tmp / 'b')]
    pairs = []
    expected = None
    for i in range(args.pairs):
        order = (0, 1) if i % 2 == 0 else (1, 0)
        print(f'Pair {i + 1}/{args.pairs}: {"AB" if not i % 2 else "BA"}', file=sys.stderr)
        runs = {}
        for side in order:
            rows = parse(subprocess.check_output([binaries[side], *flags], text=True))
            if expected is None:
                expected = rows
            validate(expected, rows)
            runs[side] = rows
        pairs.append((runs[0], runs[1]))
    print(report(pairs, args.windows))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('ref', help='trusted local Git revision')
    parser.add_argument('--pairs', type=int, default=4)
    parser.add_argument('--windows', action='store_true', help='also time blocks of 30 frames')
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error('--pairs must be positive')
    os.chdir(Path(__file__).resolve().parents[1])
    try:
        with tempfile.TemporaryDirectory() as directory:
            compare(args, Path(directory))
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
