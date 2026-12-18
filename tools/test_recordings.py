"""Check the portable recording plans without a ROM, lock or oracle."""

import hashlib
import json
from pathlib import Path
import unittest


ROOT = Path(__file__).resolve().parents[1]


class RecordingPlans(unittest.TestCase):
    def test_reviewed_plans(self):
        titles = set()
        for name, count in [('v2', 19), ('cgb-v2', 29), ('cgb-rtc', 2)]:
            with self.subTest(suite=name):
                path = Path('suites/gameplay') / f'{name}.json'
                data = (ROOT / path).read_bytes()
                pins = (ROOT / path.with_suffix('.sha256')).read_text().splitlines()
                self.assertIn(f'{hashlib.sha256(data).hexdigest()}  {path}', pins)
                cases = json.loads(data)['cases']
                self.assertEqual(len(cases), count)
                if name == 'cgb-rtc':
                    self.assertEqual({c['id'] for c in cases}, {'pokemon-gold', 'pokemon-crystal'})
                else:
                    self.assertTrue(any(case['fast'] for case in cases))
                for case in cases:
                    title = case['id']
                    self.assertNotIn(title, titles)
                    titles.add(title)
                    self.assertEqual(case['recording'], f'recordings/{title}.rfr')
                    folder = 'dmg-roms' if title == 'pokemon-yellow' else 'roms'
                    self.assertEqual(Path(case['content']).parent, Path(folder))
                    self.assertEqual(case['compare'], 'video,audio,av,system')
                    self.assertTrue(case['milestones'], title)
