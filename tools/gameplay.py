"""Dispatch reviewed gameplay without changing the private corpus or Cargo pin."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


PUBLIC = Path('suites/gameplay')
PRIVATE = Path('.retroflux/gameplay')
LAB = '../retroflux/target/debug/retroflux-lab'
REFERENCE = Path('../retroflux/target/compatibility/gambatte/gambatte_libretro.dylib')
ORACLE_SHA256 = '89cb74e747d7e6a13aaa4fe5e08af46227a3543348282358449b1e58de0bd1b7'
TARGET = 'aarch64-apple-darwin'
PORT = Path('target') / TARGET / 'release/libretroflux_gb_libretro.dylib'

# Private directory names are part of the existing locks. Public paths describe
# what a match means, not which generation of input format was used.
ACCEPTANCE = {'v1': 'acceptance/dmg', 'cgb-v1': 'acceptance/cgb'}
COMPATIBILITY = {'v2': 'compatibility/dmg', 'cgb-v2': 'compatibility/cgb'}
FROZEN = {**ACCEPTANCE, **COMPATIBILITY}
BATTERIES = {'v1': 1, 'cgb-v1': 5}
GROUPS = {'acceptance': list(ACCEPTANCE), 'compatibility': list(COMPATIBILITY),
          'rtc': ['rtc'], 'all': [*FROZEN, 'rtc']}


def manifest(name):
    return (PUBLIC / FROZEN[name]).with_suffix('.sha256')


def recording_lab():
    return os.getenv('RETROFLUX_RECORDING_LAB') or LAB


def lab(name):
    if name in COMPATIBILITY or name == 'rtc':
        return recording_lab()
    return os.getenv('RETROFLUX_LAB') or LAB


def check_pins(path):
    subprocess.run(['shasum', '-a', '256', '-c', path], stdout=sys.stderr, check=True)


def cases(name):
    data = json.loads(manifest(name).with_suffix('.json').read_bytes())
    routes = data.get('cases') if isinstance(data, dict) else None
    if not isinstance(routes, list) or not routes or not all(
            isinstance(route, dict) and isinstance(route.get('id'), str) for route in routes):
        raise ValueError(f'{name}: invalid gameplay cases')
    return routes


def select(action, suite, case):
    if action in GROUPS:
        return GROUPS[action]
    if suite:
        if not re.fullmatch('[a-z0-9_-]+', suite) or suite == 'rtc':
            raise ValueError('Use a lowercase ASCII suite name; use suite:rtc for live probes')
        return [suite]
    if action == 'fast':
        return list(ACCEPTANCE)
    if case and action in ('case', 'transitions'):
        for name in FROZEN:  # Prefer release evidence for overlapping titles.
            if any(route['id'] == case for route in cases(name)):
                return [name]
        raise ValueError(f'Unknown frozen case: {case}; set GB_SUITE for a local lock')
    return ['v1']


def replay_args(name, args):
    flags = []
    if args.action == 'saves':
        if name not in BATTERIES:
            raise ValueError('Save coverage targets require v1 or cgb-v1')
        flags.extend(['--host-owned-saves', '--discover-save-change', '--replay-memory', 'system,vram,save'])
        for probe in ('save-ownership', 'battery', 'full-context'):
            flags.extend(['--min-exercised', f'{probe}={BATTERIES[name]}'])
    elif args.action == 'transitions':
        flags.extend(['--host-owned-saves', '--replay-memory', 'system,vram'])
        if not args.fast and not args.case and name in FROZEN:
            count = len(cases(name))
            flags.extend(['--min-exercised', f'reset={count}', '--min-exercised', f'full-context={count}'])
    if args.fast or args.action == 'fast':
        flags.append('--fast')
    if args.case:
        flags.append(f'--case={args.case}')
    if args.json:
        flags.append('--json')
    return flags


def replay(name, args):
    lock = PRIVATE / name / 'lock.json'
    if name in FROZEN:
        check_pins(manifest(name))
    if not lock.is_file():
        raise ValueError(f'Missing {lock}; see suites/gameplay/README.md')
    command = 'transitions' if args.action in ('saves', 'transitions') else 'run'
    return subprocess.run([lab(name), 'suite', command, lock, '--reference', REFERENCE,
                           '--candidate', PORT, *replay_args(name, args)]).returncode


def rtc():
    plan = PUBLIC / 'diagnostics/rtc.json'
    check_pins(plan.with_suffix('.sha256'))
    data = json.loads(plan.read_bytes())
    directory = PRIVATE / 'cgb-v2'
    options = [arg for option in data['reference_options'] for arg in ('--reference-option', option)]
    status = 0
    for route in data['cases']:
        print(f"{route['id']}: uncontrolled RTC; deterministic verification blocked", file=sys.stderr)
        result = subprocess.run([recording_lab(), 'diff', '--reference', REFERENCE, '--candidate', PORT,
                                 '--compare', route['compare'], *options, '--replay-input',
                                 directory / route['recording'], directory / route['content']])
        status = max(status, verdict(result.returncode))
    return status


def verdict(code):
    return code if code in (0, 1) else 2


def parse(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=[*GROUPS, 'fast', 'full', 'case', 'transitions', 'saves',
                                           'generate', 'inspect', 'freeze'])
    parser.add_argument('case', nargs='?')
    parser.add_argument('--fast', action='store_true')
    parser.add_argument('--json', action='store_true')
    args = parser.parse_args(argv)
    if args.case and args.action not in ('generate', 'transitions', 'case'):
        parser.error('Unexpected case ID')
    if args.action == 'case' and not args.case:
        parser.error('Expected a case ID')
    if args.fast and (args.action != 'transitions' or args.case):
        parser.error('--fast selects a transition subset, not a single case')
    return args


def link_roms(path, collection):
    if path.is_dir():
        return
    root = Path(os.getenv('RETROFLUX_GB_ROMS') or Path.home() / 'Desktop')
    path.symlink_to((root / collection).resolve(strict=True))


def prepare(name, args):
    directory = PRIVATE / name
    plan = directory / 'plan.json'
    review = directory / 'review.json'
    lock = directory / 'lock.json'
    color = name.startswith('cgb-')
    command = [lab(name), 'suite', args.action, plan, '--reference', REFERENCE]
    if args.action == 'generate':
        if name in FROZEN or lock.exists():
            raise ValueError('Use a new suite name; reviewed and frozen inputs cannot be regenerated')
        player = os.getenv('GB_PLAYER') or 'novelty'
        if color and player != 'model':
            raise ValueError('CGB recordings require GB_PLAYER=model')
        command.extend(['--player', player])
        if args.case:
            command.extend(['--case', args.case])
        if player == 'model':
            endpoint = os.getenv('DECISION_URL')
            if not endpoint:
                raise ValueError('Set the trusted decision endpoint in DECISION_URL')
            command.extend(['--endpoint', endpoint])
        source = PUBLIC / 'presets' / ('cgb.json' if color else 'dmg.json')
    elif args.action == 'freeze' and (lock.exists() or not review.is_file()):
        raise ValueError('Freeze requires a review and no existing lock')
    elif name in FROZEN:
        source = manifest(name).with_suffix('.json')
    else:
        source = plan

    data = source.read_bytes()
    (directory / ('recordings' if name in COMPATIBILITY else 'movies')).mkdir(parents=True, exist_ok=True)
    link_roms(directory / 'roms', 'Nintendo - Game Boy Color' if color else 'Nintendo - Game Boy')
    if name == 'cgb-v2':  # Yellow is a dual-mode cartridge in the DMG collection.
        link_roms(directory / 'dmg-roms', 'Nintendo - Game Boy')
    if not plan.exists():
        with plan.open('xb') as output:
            output.write(data)
    if name in FROZEN and plan.read_bytes() != data:
        raise ValueError(f'{name} plan differs from the reviewed version')
    if args.action == 'inspect':
        result = subprocess.run([*command, '--json'], stdout=subprocess.PIPE)
        if result.returncode:
            sys.stderr.buffer.write(result.stdout)
            return 2
        with tempfile.TemporaryDirectory(dir=directory) as tmp:
            temporary = Path(tmp) / 'review.json'
            temporary.write_bytes(result.stdout)
            temporary.replace(review)
        print(f'Review {review} and the inputs before freezing', file=sys.stderr)
        sys.stdout.buffer.write(result.stdout)
    elif args.action == 'freeze':
        subprocess.run([*command, '--review', review, '--output', lock], check=True)
        if name in FROZEN:
            check_pins(manifest(name))
    else:
        return verdict(subprocess.run(command).returncode)
    return 0


def main(argv):
    args = parse(argv)
    names = select(args.action, os.getenv('GB_SUITE'), args.case)
    if args.json and (len(names) != 1 or args.action not in ('fast', 'full', 'case', 'transitions', 'saves')):
        raise ValueError('For JSON select one frozen suite with GB_SUITE and full, fast, case, transitions or saves')
    if hashlib.sha256(REFERENCE.read_bytes()).hexdigest() != ORACLE_SHA256:
        raise ValueError('Reference mismatch; run mise run gambatte:fetch in ../retroflux')
    if args.action in ('generate', 'inspect', 'freeze'):
        return prepare(names[0], args)
    subprocess.run(['cargo', 'build', '--locked', '--release', '--target-dir', 'target',
                    '--target', TARGET, '-p', 'retroflux-gb-libretro'], check=True)
    results = {}
    for name in names:
        print(f'Gameplay: {FROZEN.get(name, name)} ({name})', file=sys.stderr)
        try:
            results[name] = verdict(rtc() if name == 'rtc' else replay(name, args))
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            print(error, file=sys.stderr)
            results[name] = 2
    for name, code in results.items():
        label = 'live RTC only' if name == 'rtc' else FROZEN.get(name, name)
        print(f"{label}: {('matched', 'difference', 'blocked or invalid')[code]}", file=sys.stderr)
    return max(results.values())


if __name__ == '__main__':
    os.chdir(Path(__file__).resolve().parents[1])
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        sys.exit(2)
