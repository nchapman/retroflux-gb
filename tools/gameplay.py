"""Build the GB export and translate mise shortcuts to Retroflux Lab project commands."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib


TARGET = 'aarch64-apple-darwin'
PORT = f'target/{TARGET}/release/libretroflux_gb_libretro.dylib'
REFERENCE = '../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib'
PREPARE = ('generate', 'inspect', 'freeze')
GROUPS = {'acceptance': ['verify'], 'compatibility': ['suite', 'run', '--group', 'compatibility'],
          'rtc': ['suite', 'run', '--group', 'diagnostics'], 'all': ['suite', 'run', '--all']}


def parse(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=[*PREPARE, *GROUPS, 'list', 'doctor', 'investigate',
                                           'fast', 'full', 'case', 'transitions', 'saves', 'bench'])
    parser.add_argument('case', nargs='?')
    parser.add_argument('--fast', action='store_true')
    parser.add_argument('--json', action='store_true')
    args, extra = parser.parse_known_args(argv)
    if args.case and args.action not in ('case', 'investigate', 'bench', 'generate', 'transitions'):
        parser.error('Unexpected case ID')
    if args.action in ('case', 'investigate') and not args.case:
        parser.error('Expected a case ID')
    if args.fast and (args.action not in ('transitions', 'bench') or args.case):
        parser.error('--fast selects a subset, not a single case')
    # Forward only diagnostic controls, not paths to alternative cores or projects.
    allowed = {'bench': ('--trials', '--frames', '--from-frame'),
               'investigate': ('--events', '--lookback', '--history', '--address',
                               '--system-offset', '--output-dir')}
    if len(extra) % 2 or any(key not in allowed.get(args.action, ()) for key in extra[::2]):
        parser.error(f'Unexpected arguments: {extra}')
    return args, extra


def command(args, suite, suites):
    action = args.action
    if action in GROUPS:
        return GROUPS[action].copy()
    if action in ('doctor', 'list'):
        return ['doctor'] if action == 'doctor' else ['suite', 'list']
    if action in PREPARE:
        if not suite:
            raise ValueError('Set GB_SUITE to a trial or suite name')
        cmd = ['suite', action, '--suite' if suite in suites else '--trial', suite]
        if action == 'generate':
            if suite in suites:
                raise ValueError('Use a fresh trial name, not a reviewed suite')
            mode = 'cgb' if suite.startswith('cgb-') else 'dmg'
            player = os.getenv('GB_PLAYER') or 'novelty'
            cmd.extend(['--mode', mode, '--player', player])
            if player == 'model':
                if not os.getenv('DECISION_URL'):
                    raise ValueError('Set the trusted decision endpoint in DECISION_URL')
                cmd.extend(['--endpoint', os.environ['DECISION_URL']])
    else:
        if action == 'investigate':
            cmd = ['investigate']
        else:
            cmd = ['suite', action if action in ('transitions', 'saves', 'bench') else 'run']
        if not suite and action != 'fast' and (not args.case or action == 'bench'):
            suite = 'v1'
        if suite:
            cmd.extend(['--suite', suite])
        if args.fast or action == 'fast':
            cmd.append('--fast')
    if args.case:
        cmd.extend(['--case', args.case])
    return cmd


def main(argv):
    args, extra = parse(argv)
    with open('retroflux.toml', 'rb') as file:
        cmd = command(args, os.getenv('GB_SUITE'), tomllib.load(file)['suites'])
    if args.json:
        cmd.append('--json')
    lab = os.getenv('RETROFLUX_LAB') or '../retroflux/target/debug/retroflux-lab'
    if args.action == 'list':
        return subprocess.run([lab, *cmd]).returncode
    if args.action not in PREPARE:
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target-dir', 'target',
                        '--target', TARGET, '-p', 'retroflux-gb-libretro'], check=True)
    # Authorize only the same binaries as the build and oracle tasks. Never
    # load a local file or capture adapters implicitly from a checkout.
    with tempfile.TemporaryDirectory() as tmp:
        local = Path(tmp) / 'paths.toml'
        root = os.getenv('RETROFLUX_GB_ROMS') or str(Path.home() / 'Desktop')
        local.write_text(f'[paths]\nreference = "{REFERENCE}"\ncandidate = "{PORT}"\n'
                         f'content = {json.dumps(root, ensure_ascii=False)}\n')
        invocation = [lab, '--local', local, *cmd, *extra]
        # Preserve the existing single-lock JSON API. Group tasks expose Lab's batch report.
        if args.json and args.action in ('fast', 'full', 'case', 'transitions', 'saves'):
            result = subprocess.run(invocation, stdout=subprocess.PIPE)
            if not result.stdout and result.returncode == 2:
                return 2  # Configuration errors can precede the batch.
            try:
                report = json.loads(result.stdout)
                rows = report['suites']
                if not isinstance(rows, list) or not rows:
                    raise ValueError('expected at least one suite')
                reports = [row['report'] for row in rows]
            except (KeyError, TypeError, ValueError) as error:
                raise ValueError(f'Invalid Lab project report: {error}') from error
            print(json.dumps(reports[0] if len(rows) == 1 else report))
            return result.returncode
        return subprocess.run(invocation).returncode


if __name__ == '__main__':
    os.chdir(Path(__file__).resolve().parents[1])
    try:
        result = main(sys.argv[1:])
        sys.exit(result if result in (0, 1) else 2)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        sys.exit(2)
