"""Portable plans and dispatch contracts; no ROMs, locks or oracle required."""

import hashlib
import io
import subprocess
import json
from pathlib import Path
import os
import tomllib
import unittest
from unittest.mock import patch

import gameplay as gb


ROOT = Path(__file__).resolve().parents[1]


def project():
    return tomllib.loads((ROOT / 'retroflux.toml').read_text())


class RecordingPlans(unittest.TestCase):
    def test_reviewed_plans(self):
        suites = project()['suites']
        counts = {'v1': 6, 'cgb-v1': 5, 'v2': 19, 'cgb-v2': 29, 'rtc': 2}
        self.assertEqual(suites.keys(), counts.keys())
        plans = {Path(suites[name]['pins']): count for name, count in counts.items()}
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

    def test_project_separates_release_targets_from_diagnostics(self):
        data = project()
        self.assertEqual(data['transitions'], {'host_owned_saves': True, 'replay_length': 60,
                                               'replay_memory': ['system', 'vram']})
        self.assertEqual(data['modes']['cgb']['player'], 'model')
        for name, suite in data['suites'].items():
            with self.subTest(name=name):
                minimum = {'v1': 1, 'cgb-v1': 5}.get(name)
                live = name == 'rtc'
                group = 'diagnostics' if live else 'acceptance' if minimum else 'compatibility'
                mode = 'cgb' if live or name.startswith('cgb-') else 'dmg'
                self.assertEqual(suite['mode'], mode)
                self.assertEqual(suite['group'], group)
                self.assertEqual(suite.get('kind', 'frozen'), 'live' if live else 'frozen')
                self.assertEqual(suite.get('saves', {}).get('minimum_routes'), minimum)
                self.assertEqual(suite['workspace'], 'gameplay/cgb-v2' if live else f'gameplay/{name}')
                stem = f"suites/gameplay/{group}/{'rtc' if live else mode}"
                self.assertEqual(suite['pins'], stem + '.sha256')
                self.assertEqual(suite['plan'], stem + '.json')


class ProjectShortcuts(unittest.TestCase):
    def command(self, *argv, suite=None):
        args, extra = gb.parse(argv)
        return gb.command(args, suite, project()['suites']) + extra

    @patch.dict(os.environ, {'GB_SUITE': 'v2'}, clear=True)
    def test_single_lock_json_preserves_verdict_and_authorized_paths(self):
        def invoke(cmd, **kwargs):
            if cmd[0] == 'cargo':
                return subprocess.CompletedProcess(cmd, 0)
            paths = tomllib.loads(Path(cmd[2]).read_text())['paths']
            self.assertEqual(paths['reference'], gb.REFERENCE)
            self.assertEqual(paths['candidate'], gb.PORT)
            self.assertEqual(cmd[3:], ['suite', 'run', '--suite', 'v2', '--json'])
            return subprocess.CompletedProcess(cmd, 1, b'{"suites":[{"report":{"failed":1}}]}')

        with patch('subprocess.run', side_effect=invoke), patch('sys.stdout', new_callable=io.StringIO) as out:
            self.assertEqual(gb.main(['full', '--json']), 1)
            self.assertEqual(json.loads(out.getvalue()), {'failed': 1})

    def test_invalid_project_report_is_blocked_not_a_gameplay_difference(self):
        for payload in (b'{}', b'{"suites":null}', b'{"suites":[]}', b'{"suites":[{}]}', b''):
            result = subprocess.CompletedProcess([], 0, payload)
            with self.subTest(payload=payload), patch('subprocess.run', return_value=result):
                with self.assertRaisesRegex(ValueError, 'Lab project report'):
                    gb.main(['full', '--json'])

    def test_group_tasks_ignore_shell_default(self):
        self.assertEqual(self.command('acceptance', suite='v2'), ['verify'])
        self.assertEqual(self.command('all', suite='trial'), ['suite', 'run', '--all'])
        self.assertEqual(self.command('rtc', suite='v1'), ['suite', 'run', '--group', 'diagnostics'])

    def test_case_selection_is_delegated_to_lab(self):
        self.assertEqual(self.command('case', 'mario-golf'), ['suite', 'run', '--case', 'mario-golf'])
        self.assertEqual(self.command('case', 'mario-golf', suite='cgb-v2'),
                         ['suite', 'run', '--suite', 'cgb-v2', '--case', 'mario-golf'])
        self.assertEqual(self.command('investigate', 'tetris', '--history', '5'),
                         ['investigate', '--case', 'tetris', '--history', '5'])

    def test_lock_defaults_and_subsets(self):
        self.assertEqual(self.command('fast'), ['suite', 'run', '--fast'])
        self.assertEqual(self.command('fast', suite='v2'), ['suite', 'run', '--suite', 'v2', '--fast'])
        self.assertEqual(self.command('saves'), ['suite', 'saves', '--suite', 'v1'])
        self.assertEqual(self.command('transitions', '--fast', suite='cgb-v1'),
                         ['suite', 'transitions', '--suite', 'cgb-v1', '--fast'])

    @patch.dict(os.environ, {}, clear=True)
    def test_trials_are_distinct_from_lock_restoration(self):
        for name in project()['suites']:
            with self.assertRaises(ValueError):
                self.command('generate', suite=name)
        self.assertEqual(self.command('inspect', suite='v2'), ['suite', 'inspect', '--suite', 'v2'])
        self.assertEqual(self.command('freeze', suite='pilot'), ['suite', 'freeze', '--trial', 'pilot'])
        self.assertEqual(self.command('generate', 'tetris', suite='pilot'),
                         ['suite', 'generate', '--trial', 'pilot', '--mode', 'dmg',
                          '--player', 'novelty', '--case', 'tetris'])
        os.environ['GB_PLAYER'] = 'model'
        with self.assertRaisesRegex(ValueError, 'DECISION_URL'):
            self.command('generate', suite='cgb-pilot')
