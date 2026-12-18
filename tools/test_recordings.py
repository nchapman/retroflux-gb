"""Portable plans and dispatch contracts; no ROMs, locks or oracle required."""

import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import gameplay as gb


ROOT = Path(__file__).resolve().parents[1]


class RecordingPlans(unittest.TestCase):
    def test_reviewed_plans(self):
        plans = {gb.manifest(name): count for name, count in
                 [('v1', 6), ('cgb-v1', 5), ('v2', 19), ('cgb-v2', 29)]}
        plans[gb.PUBLIC / 'diagnostics/rtc.sha256'] = 2
        titles = set()
        for manifest, count in plans.items():
            with self.subTest(suite=manifest):
                path = manifest.with_suffix('.json')
                data = (ROOT / path).read_bytes()
                pins = (ROOT / manifest).read_text().splitlines()
                self.assertIn(f'{hashlib.sha256(data).hexdigest()}  {path.as_posix()}', pins)
                cases = json.loads(data)['cases']
                self.assertEqual(len(cases), count)
                if manifest.stem == 'rtc':
                    self.assertEqual({c['id'] for c in cases}, {'pokemon-gold', 'pokemon-crystal'})
                else:
                    self.assertEqual(sum(bool(c.get('fast')) for c in cases), 2)
                for case in cases:
                    title = case['id']
                    self.assertEqual(case['compare'], 'video,audio,av,system')
                    if manifest.parent.name == 'acceptance':
                        self.assertEqual(case['movie'], f'movies/{title}.rfm')
                        continue
                    self.assertNotIn(title, titles)
                    titles.add(title)
                    self.assertEqual(case['recording'], f'recordings/{title}.rfr')
                    folder = 'dmg-roms' if title == 'pokemon-yellow' else 'roms'
                    self.assertEqual(Path(case['content']).parent, Path(folder))
                    self.assertTrue(case['milestones'], title)

    def test_groups_are_independent_of_shell_default(self):
        self.assertEqual(gb.select('acceptance', 'v2', None), ['v1', 'cgb-v1'])
        self.assertEqual(gb.select('compatibility', None, None), ['v2', 'cgb-v2'])
        self.assertEqual(gb.select('all', 'trial', None), ['v1', 'cgb-v1', 'v2', 'cgb-v2', 'rtc'])
        self.assertEqual(gb.select('fast', None, None), ['v1', 'cgb-v1'])
        self.assertEqual(gb.select('fast', 'v2', None), ['v2'])

    def test_case_prefers_acceptance_but_honors_explicit_lock(self):
        self.assertEqual(gb.select('case', None, 'mario-golf'), ['cgb-v1'])
        self.assertEqual(gb.select('case', 'cgb-v2', 'mario-golf'), ['cgb-v2'])
        self.assertEqual(gb.select('case', None, 'pokemon-yellow'), ['cgb-v2'])
        with self.assertRaises(ValueError):
            gb.select('case', None, 'pokemon-gold')

    def test_inspection_can_retry_after_interruption(self):
        with tempfile.TemporaryDirectory() as root, patch.object(gb, 'PRIVATE', Path(root)):
            directory = Path(root) / 'trial'
            (directory / 'roms').mkdir(parents=True)
            (directory / 'plan.json').write_text('{}')
            (directory / 'review.json.tmp').write_text('partial')
            result = subprocess.CompletedProcess([], 0, b'{"reviewed":true}')
            with patch('subprocess.run', return_value=result), patch('sys.stdout'), patch('sys.stderr'):
                gb.prepare('trial', gb.parse(['inspect']))
            self.assertEqual((directory / 'review.json').read_bytes(), result.stdout)

    def test_no_pin_bypass_or_regeneration(self):
        for name in ['V1', '../v1', 'cgb-v2/', 'rtc']:
            with self.assertRaises(ValueError):
                gb.select('generate', name, None)
        for name in gb.FROZEN:
            with self.assertRaisesRegex(ValueError, 'cannot be regenerated'):
                gb.prepare(name, gb.parse(['generate']))

    def test_full_transition_minima_do_not_apply_to_subsets(self):
        for name, count in [('v1', 6), ('cgb-v1', 5), ('v2', 19), ('cgb-v2', 29)]:
            flags = gb.replay_args(name, gb.parse(['transitions']))
            self.assertIn(f'reset={count}', flags)
            self.assertIn(f'full-context={count}', flags)
            for selector in ['--fast', 'tetris']:
                flags = gb.replay_args(name, gb.parse(['transitions', selector, '--json']))
                self.assertNotIn('--min-exercised', flags)
                self.assertIn('--host-owned-saves', flags)
                self.assertIn('system,vram', flags)

    def test_save_coverage_only_for_reviewed_battery_targets(self):
        args = gb.parse(['saves'])
        for name, count in [('v1', 1), ('cgb-v1', 5)]:
            flags = gb.replay_args(name, args)
            self.assertIn('--discover-save-change', flags)
            self.assertIn('system,vram,save', flags)
            for probe in ['save-ownership', 'battery', 'full-context']:
                self.assertIn(f'{probe}={count}', flags)
        with self.assertRaises(ValueError):
            gb.replay_args('cgb-v2', args)
