"""Prepare reviewed gameplay inputs for the native SDK benchmark."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tomllib


FROZEN = ('v1', 'cgb-v1', 'v2', 'cgb-v2')


def verify_recording(source, expected):
    lab = os.getenv('RETROFLUX_LAB') or '../retroflux/target/debug/retroflux-lab'
    try:
        result = subprocess.run([lab, 'recording', 'verify', source, '--json'],
                                check=True, stdout=subprocess.PIPE)
    except (OSError, subprocess.CalledProcessError) as error:
        raise ValueError(f'{error}\nCheck RETROFLUX_LAB (requires recording support)') from error
    info = json.loads(result.stdout)
    if info['verified'] is not True or (info['content_id'], info['checksum'], info['frames']) != (
            expected['content'], expected['recording_checksum'], expected['frames']):
        raise ValueError(f'{source}: recording does not match the frozen lock')


def replay_args(suite):
    if suite not in FROZEN:
        raise ValueError(f'Expected GB_SUITE to be one of: {", ".join(FROZEN)}')
    try:
        with Path('retroflux.toml').open('rb') as manifest:
            project = tomllib.load(manifest)
        config = project['suites'][suite]
        directory = Path(project['project']['workspace']) / config['workspace']
        subprocess.run(['shasum', '-a', '256', '-c', Path(config['pins'])], stdout=sys.stderr, check=True)
        lock = json.loads((directory / 'lock.json').read_text())
        return build_args(directory, lock)
    except (KeyError, TypeError, ValueError) as error:
        raise ValueError(f'{suite}: invalid project, lock or recording: {error}') from error


def build_args(directory, lock):
    args = ['--replay']
    for case in lock['plan']['cases']:
        name = case['id']
        expected = lock['expected'][name]
        if 'recording' in case:
            source = directory / case['recording']
            verify_recording(source, expected)
            checksum = expected['recording_checksum']
        else:
            source = directory / case['movie']
            checksum = expected['movie_checksum']
        args.extend([name, directory / case['content'], source, checksum])
    return args


if __name__ == '__main__':
    os.chdir(Path(__file__).resolve().parents[1])
    try:
        args = replay_args(os.getenv('GB_SUITE') or 'v1')
        subprocess.run(['cargo', 'run', '--locked', '--release', '--example', 'bench', '--',
                        *args], check=True)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
