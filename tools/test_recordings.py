"""GB-specific coverage promises in the public plans, independent of private assets."""

import json
from pathlib import Path
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[1]


class GameplayCoverage(unittest.TestCase):
    def test_reviewed_routes(self):
        for name, count in [('acceptance/dmg', 6), ('acceptance/cgb', 5),
                            ('compatibility/dmg', 19), ('compatibility/cgb', 29),
                            ('diagnostics/rtc', 2)]:
            with self.subTest(plan=name):
                plan = ROOT / 'suites/gameplay' / f'{name}.json'
                cases = json.loads(plan.read_bytes())['cases']
                self.assertEqual(len(cases), count)
                self.assertEqual({case['compare'] for case in cases}, {'video,audio,av,system'})
                if name == 'diagnostics/rtc':
                    self.assertEqual({case['id'] for case in cases}, {'pokemon-gold', 'pokemon-crystal'})
                else:
                    self.assertEqual(sum(bool(case.get('fast')) for case in cases), 2)

    def test_shared_recordings_are_full_acceptance_suites(self):
        project = tomllib.loads((ROOT / 'retroflux.toml').read_text())
        for name, mode in [('shared-gb', 'dmg'), ('shared-gbc', 'cgb')]:
            with self.subTest(suite=name):
                suite = project['suites'][name]
                self.assertEqual(suite['group'], 'acceptance')
                self.assertEqual(suite['mode'], mode)
                cases = json.loads((ROOT / suite['plan']).read_bytes())['cases']
                self.assertEqual(len(cases), 100)
                self.assertEqual(len({case['id'] for case in cases}), len(cases))
                self.assertEqual({case['compare'] for case in cases}, {'video,audio,av'})
                self.assertEqual(sum(bool(case.get('fast')) for case in cases), 1)

    def test_candidate_profiles_match_frozen_tas_options(self):
        project = tomllib.loads((ROOT / 'retroflux.toml').read_text())
        for name in ('tas-gb', 'tas-gb-pad', 'tas-gbc', 'tas-gbc-agb'):
            with self.subTest(suite=name):
                suite = project['suites'][name]
                reference = json.loads((ROOT / suite['plan']).read_bytes())['reference_options']
                # Every reference plays with these; ours default to gray and corrected.
                expected = {
                    'retroflux_gb_colorization=Manual',
                    'retroflux_gb_color_correction=Disabled',
                }
                if 'gambatte_up_down_allowed=enabled' in reference:
                    expected.add('retroflux_gb_opposing_directions=Enabled')
                if 'gambatte_gb_hwmode=GBA' in reference:
                    expected.add('retroflux_gb_model=GBA')
                mode = project['modes'][suite['mode']]
                self.assertEqual(set(mode.get('candidate_options', [])), expected)
