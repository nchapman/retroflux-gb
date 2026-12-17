"""Regression tests for the speed-switch probe's neutral trace reader."""

from pathlib import Path
import runpy
import tempfile
import unittest


probe = runpy.run_path(str(Path(__file__).with_name('speed-switch.py')))
HEADER = probe['HEADER']
EVENT = probe['EVENT']
COUNT = probe['COUNT']


class SpeedSwitchTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.trace = Path(tmp.name) / 'probe.rft'
        self.header = HEADER.pack(b'RFXSBUS', 1, 1, COUNT, bytes(32))
        self.events = []
        for start, delay, key1 in [(100, 12, 0xFE), (200, 24, 0x7E)]:
            self.events.append(EVENT.pack(start, 0x150, 0x10, 0))
            self.events.append(EVENT.pack(start + delay, 0x152, 0xF0, 0))
            values = (key1, 0, 0xAB, 3, 4, 5)
            for i, (addr, value) in enumerate(zip(probe['REGISTERS'], values)):
                self.events.append(EVENT.pack(start + delay + i + 1, addr, value, 1))
        self.events.extend([EVENT.pack(300, 0x150, 0, 1)] * (COUNT - len(self.events)))

    def observations(self, data):
        self.trace.write_bytes(data)
        return list(probe['observations'](self.trace))

    def test_both_switches(self):
        self.assertEqual(self.observations(self.header + b''.join(self.events)), [
            (12, 'FE 00 AB 03 04 05'), (24, '7E 00 AB 03 04 05'),
        ])

    def test_missing_wake_in_either_window(self):
        for index in (1, 9):
            with self.subTest(index=index):
                events = self.events.copy()
                events[index] = events[-1]
                with self.assertRaisesRegex(ValueError, r'wake.*probe\.rft'):
                    self.observations(self.header + b''.join(events))

    def test_invalid_header(self):
        data = self.header + b''.join(self.events)
        for bad in (b'', self.header[:-1], b'!' + data[1:]):
            with self.subTest(size=len(bad)):
                with self.assertRaisesRegex(ValueError, r'neutral v1 CGB.*probe\.rft'):
                    self.observations(bad)

    def test_invalid_payload_length(self):
        data = self.header + b''.join(self.events)
        for bad in (data[:-1], data + b'!', data[:-EVENT.size], data + self.events[-1]):
            with self.subTest(size=len(bad)):
                with self.assertRaisesRegex(ValueError, r'length.*probe\.rft'):
                    self.observations(bad)


if __name__ == '__main__':
    unittest.main()
