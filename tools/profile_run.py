"""Capture native GB frame timings and work from an existing frozen Lab workload."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
LAB = ['sh', 'tools/lab.sh']
MAX_CAPTURE = 32 * 1024 * 1024
MAX_SAFE = (1 << 53) - 1
SETUP_TIMEOUT = 600


def output(cmd, *, timeout=SETUP_TIMEOUT, **kwargs):
    return subprocess.check_output(cmd, cwd=ROOT, timeout=timeout, **kwargs)


def build(counters):
    target = ROOT / 'target/profile-build' / ('work' if counters else 'time')
    cmd = ['cargo', 'build', '--quiet', '--locked', '--release', '--example', 'profile',
           '--target-dir', target]
    if counters:
        cmd += ['--features', 'profile']
    subprocess.run(cmd, cwd=ROOT, check=True, timeout=SETUP_TIMEOUT)
    return target / 'release/examples/profile'


def cases_for(workload, first, frames):
    cases = []
    for route in workload['cases']:
        name = f"{route['suite']}/{route['id']}"
        length = frames if frames is not None else route['frames'] - first + 1
        if length <= 0 or first + length - 1 > route['frames']:
            raise ValueError(f'{name}: window outside recording')
        cases.append(dict(name=name, first=first, content_id=route['content_id'],
                          recording_checksum=route['recording_checksum'], trials=[]))
    if not cases or len(cases) > 256:
        raise ValueError('Select 1–256 frozen cases')
    return cases


def add_pass(cases, routes, rows, frames, counters):
    for case, route, row in zip(cases, routes, rows, strict=True):
        name = case['name']
        keys = ('name', 'first', 'content_id', 'recording_checksum')
        digest = row['digest']
        if any(row[k] != case[k] for k in keys) or digest != case.get('digest', digest):
            raise ValueError(f'{name}: identity, window or full replay digest changed')
        length = frames if frames is not None else route['frames'] - case['first'] + 1
        series = row['counters'] if counters else {'ns': row['ns']}
        minimum = 0 if counters else 1
        if not series or any(len(s) != length or any(type(n) is not int or not minimum <= n <= MAX_SAFE
                                                     for n in s) for s in series.values()):
            raise ValueError(f'{name}: incomplete or invalid frame series')
        case['digest'] = digest
        if counters:
            case['counters'] = series
        else:
            case['trials'].append(series['ns'])


def capture(args):
    select = [*LAB, 'suite', 'workload', '--json']
    for flag, value in [('--suite', args.suite), ('--case', args.case)]:
        if value:
            select += [flag, value]
    workload = output(select)
    data = json.loads(workload)
    routes = data['cases']
    cases = cases_for(data, args.first, args.frames)
    revision = output(['git', 'rev-parse', 'HEAD'], text=True).strip()
    if output(['git', 'status', '--porcelain']):
        revision += '-dirty'
    toolchain = output(['rustc', '-V'], text=True).strip()

    # Build before measuring, and never time the instrumented binary for the report.
    timing, instrument = build(False), build(True)
    for binary, repeats in [(timing, args.trials), (instrument, 1)]:
        for _ in range(repeats):
            rows = output([binary, str(args.first), str(args.frames or 0)],
                          timeout=args.timeout, input=workload)
            add_pass(cases, routes, map(json.loads, rows.splitlines()), args.frames,
                     counters=binary == instrument)
    return dict(schema='retroflux.profile.v1', project=data['project'], revision=revision,
                toolchain=toolchain, cases=cases)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--suite')
    parser.add_argument('--case')
    parser.add_argument('--first', type=int, default=1, help='one-based first frame')
    parser.add_argument('--frames', type=int, help='window length (default: through end)')
    parser.add_argument('--trials', type=int, default=3, help='timing trials (default: 3)')
    parser.add_argument('--timeout', type=int, default=600, help='seconds per replay pass (default: 600)')
    parser.add_argument('--output', required=True, type=Path, help='new private capture JSON file')
    args = parser.parse_args()
    if args.first < 1 or (args.frames is not None and args.frames < 1) or not 1 <= args.trials <= 10:
        parser.error('expected a positive window and 1–10 trials')
    if args.timeout < 1:
        parser.error('timeout must be positive')
    if args.output.exists():
        parser.error('output file already exists')
    os.umask(0o077)
    result = capture(args)
    encoded = json.dumps(result, separators=(',', ':')).encode()
    if len(encoded) > MAX_CAPTURE:
        raise ValueError('Capture exceeds 32 MiB; select fewer cases, frames or trials')
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open('xb') as file:
        file.write(encoded)
    print(f"Captured {len(result['cases'])} route(s) for offline Lab analysis")


if __name__ == '__main__':
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(f'Profile command failed (exit {error.returncode})')
    except subprocess.TimeoutExpired as error:
        sys.exit(f'Profile command timed out after {error.timeout:g} seconds')
    except (ValueError, OSError, KeyError) as error:
        sys.exit(str(error))
