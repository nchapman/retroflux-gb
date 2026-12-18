"""GB-specific coverage promises in the public plans, independent of private assets."""

import hashlib
import json
from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[1]


class GameplayCoverage(unittest.TestCase):
    def test_reviewed_routes(self):
        for name, count in [('acceptance/dmg', 6), ('acceptance/cgb', 5),
                            ('compatibility/dmg', 19), ('compatibility/cgb', 29),
                            ('diagnostics/rtc', 2)]:
            with self.subTest(plan=name):
                plan = ROOT / 'suites/gameplay' / f'{name}.json'
                data = plan.read_bytes()
                pins = plan.with_suffix('.sha256').read_text().splitlines()
                self.assertIn(f'{hashlib.sha256(data).hexdigest()}  {plan.relative_to(ROOT).as_posix()}', pins)
                cases = json.loads(data)['cases']
                self.assertEqual(len(cases), count)
                self.assertEqual({case['compare'] for case in cases}, {'video,audio,av,system'})
                if name == 'diagnostics/rtc':
                    self.assertEqual({case['id'] for case in cases}, {'pokemon-gold', 'pokemon-crystal'})
                else:
                    self.assertEqual(sum(bool(case.get('fast')) for case in cases), 2)
