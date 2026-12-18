"""Prepare reviewed gameplay inputs for the native SDK benchmark."""

import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from gameplay import FROZEN, PRIVATE, check_pins, manifest, recording_lab


BUTTONS = 'B Y Select Start Up Down Left Right A X L R L2 R2 L3 R3'.split()


def recording(command, path):
    try:
        result = subprocess.run([recording_lab(), 'recording', command, path, '--json'],
                                check=True, stdout=subprocess.PIPE)
    except (OSError, subprocess.CalledProcessError) as error:
        raise ValueError(f'{error}\nCheck RETROFLUX_RECORDING_LAB (requires recording support)') from error
    return json.loads(result.stdout)


def raw_movie(source, movie, expected):
    # Lab 2c936b8 can inspect but not export raw input. Preserve all four pads
    # and axes: the pinned SDK verifies the logical checksum before timing.
    info = recording('verify', source)
    if not info['verified'] or (info['content_id'], info['checksum'], info['frames']) != (
            expected['content'], expected['recording_checksum'], expected['frames']):
        raise ValueError(f'{source}: recording does not match the frozen lock')
    frame = bytearray(40)
    current = 1
    with movie.open('wb') as out:
        out.write(b'RFXINPT\x01' + bytes.fromhex(info['content_id']))
        for change in recording('inspect', source)['changes']:
            step, player = change['frame'], change['player']
            if not current <= step <= info['frames'] or not 1 <= player <= 4:
                raise ValueError(f'{source}: invalid recording change')
            out.write(frame * (step - current))
            current = step
            mask = sum(1 << BUTTONS.index(button) for button in change['buttons'])
            struct.pack_into('<H4h', frame, (player - 1) * 10, mask, *change['left'], *change['right'])
        out.write(frame * (info['frames'] - current + 1))
        out.write(bytes.fromhex(info['checksum']))


def replay_args(suite, tmp):
    if suite not in FROZEN:
        raise ValueError(f'Expected GB_SUITE to be one of: {", ".join(FROZEN)}')
    check_pins(manifest(suite))
    directory = PRIVATE / suite
    try:
        lock = json.loads((directory / 'lock.json').read_text())
        return build_args(directory, lock, tmp)
    except (KeyError, TypeError, struct.error, ValueError) as error:
        raise ValueError(f'{suite}: invalid lock or recording: {error}') from error


def build_args(directory, lock, tmp):
    args = ['--replay']
    for case in lock['plan']['cases']:
        name = case['id']
        expected = lock['expected'][name]
        if 'recording' in case:
            # The pinned SDK reads raw movies. Conversion preserves the logical checksum.
            movie = tmp / f'{name}.rfm'
            raw_movie(directory / case['recording'], movie, expected)
            checksum = expected['recording_checksum']
        else:
            movie = directory / case['movie']
            checksum = expected['movie_checksum']
        args.extend([name, directory / case['content'], movie, checksum])
    return args


if __name__ == '__main__':
    os.chdir(Path(__file__).resolve().parents[1])
    try:
        with tempfile.TemporaryDirectory() as tmp:
            args = replay_args(os.getenv('GB_SUITE') or 'v1', Path(tmp))
            subprocess.run(['cargo', 'run', '--locked', '--release', '--example', 'bench', '--',
                            *args], check=True)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
