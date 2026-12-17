"""Compare neutral SM83 bus traces for two CGB speed switches, without a game."""

from pathlib import Path
import struct
import subprocess
import tempfile


# Neutral v1 format in ../retroflux/docs/traces.md (no movie frame prefix).
HEADER = struct.Struct('<7sBBI32s')
EVENT = struct.Struct('<QHBBx')
COUNT = 130
REGISTERS = (0xFF4D, 0xFF04, 0xFF05, 0xFF44, 0xFF41, 0xFF0F)


def cartridge(ie, flags):
    rom = bytearray(32768)
    rom[0x100:0x103] = bytes.fromhex('c3 50 01')  # JP $0150
    rom[0x143] = 0x80
    rom[0x14D] = (-sum(rom[0x134:0x14D]) - 25) & 0xFF
    # IME stays clear so the guest samples the wake without entering an ISR.
    program = bytearray([0xF3])  # DI
    for _ in range(2):
        program.extend(bytes.fromhex('af e0 07 e0 04'))  # stop timer; reset DIV
        program.extend(bytes.fromhex('3e fe e0 05 3e 04 e0 07'))  # TIMA=$fe; TAC=4
        program.extend([0x3E, ie, 0xEA, 0xFF, 0xFF, 0x3E, flags, 0xE0, 0x0F])
        program.extend(bytes.fromhex('3e 01 e0 4d 10 00'))  # KEY1=1; STOP 00
        for register in REGISTERS:
            program.extend([0xF0, register & 0xFF])  # LDH A,(n)
    program.extend([0x18, 0xFE])  # JR forever
    rom[0x150:0x150 + len(program)] = program
    return rom


def observations(trace):
    data = trace.read_bytes()
    if len(data) < HEADER.size or HEADER.unpack_from(data)[:4] != (b'RFXSBUS', 1, 1, COUNT):
        raise ValueError(f'expected a neutral v1 CGB bus trace with {COUNT} events: {trace}')
    expected = HEADER.size + COUNT * EVENT.size
    if len(data) != expected:
        raise ValueError(f'invalid trace length (expected {expected} bytes, got {len(data)}): {trace}')
    events = list(EVENT.iter_unpack(data[HEADER.size:]))
    stops = [i for i, (_, _, value, kind) in enumerate(events) if kind == 0 and value == 0x10]
    if len(stops) != 2:
        raise ValueError(f'incomplete speed-switch probe: {trace}')
    for start, end in zip(stops, [stops[1], COUNT]):
        window = events[start + 1:end]
        wake = next((t for t, _, _, kind in window if kind == 0), None)
        if wake is None:
            raise ValueError(f'missing wake fetch after STOP at event {start}: {trace}')
        reads = [(addr, value) for _, addr, value, kind in window if kind == 1 and addr >= 0xFF00]
        if tuple(addr for addr, _ in reads) != REGISTERS:
            raise ValueError(f'unexpected register reads: {trace}')
        yield wake - events[start][0], ' '.join(f'{value:02X}' for _, value in reads)


def main():
    writers = {
        'oracle': ['../retroflux/target/release/retroflux-lab', 'trace', '--adapter',
                   '../retroflux/target/gambatte-trace'],
        'port': ['target/release/examples/rft'],
    }
    print('case     core    direction   ticks  KEY1 DIV TIMA LY STAT IF (hex)')
    with tempfile.TemporaryDirectory() as tmp:
        game = Path(tmp) / 'probe.gbc'
        for case, ie, flags in [('masked', 0, 0), ('armed', 4, 0), ('pending', 4, 4),
                                ('vblank', 1, 0)]:
            game.write_bytes(cartridge(ie, flags))
            for core, writer in writers.items():
                trace = Path(tmp) / f'{case}-{core}.rft'
                subprocess.run([*writer, '--output', trace, '--model', 'cgb',
                                '--bus-events', str(COUNT), game],
                               check=True, stdout=subprocess.DEVNULL)
                for direction, (ticks, values) in zip(('1x->2x', '2x->1x'), observations(trace)):
                    print(f'{case:8} {core:7} {direction:9} {ticks:7}  {values}')


if __name__ == '__main__':
    main()
