"""Exercise the project command boundary without installing Lab or loading cores."""

import os
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[1]


class LabLauncher(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.root = root
        self.env = dict(os.environ, PATH=f'{root}:{os.environ["PATH"]}',
                        RETROFLUX_LAB=str(root / 'trusted lab'))
        for tool in ('mise', 'trusted lab'):
            path = root / tool
            path.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
            path.chmod(0o700)

    def launch(self, *args):
        return subprocess.check_output(['sh', 'tools/project-lab.sh', *args], cwd=ROOT,
                                       env=self.env, stderr=subprocess.STDOUT,
                                       text=True).splitlines()

    def test_pinned_install_is_lazy_and_matches_the_workspace(self):
        del self.env['RETROFLUX_LAB']
        cache = self.root / 'private cache'
        self.env['XDG_CACHE_HOME'] = str(cache)
        cargo = self.root / 'cargo'
        cargo.write_text("""#!/bin/sh
set -eu
printf '%s\\n' "$@" >> "$XDG_CACHE_HOME.log"
mkdir -p "$4/bin"
cp "$LAB_FIXTURE" "$4/bin/retroflux-lab"
""")
        cargo.chmod(0o700)
        self.env['LAB_FIXTURE'] = str(self.root / 'trusted lab')
        manifest = tomllib.loads((ROOT / 'Cargo.toml').read_text())
        sdk = manifest['workspace']['dependencies']['retroflux-sdk']
        install = cache / 'retroflux' / 'lab' / sdk['rev']
        executable = install / 'bin' / 'retroflux-lab'
        log = self.root / 'private cache.log'
        self.assertEqual(self.launch('--cached-path'), [str(executable)])
        self.assertFalse(log.exists())
        self.assertEqual(self.launch('doctor', '--public'), ['doctor', '--public'])
        self.assertEqual(self.launch('--path'), [str(executable)])
        self.assertEqual(self.launch('suite', 'list'), ['suite', 'list'])
        self.assertEqual(log.read_text().splitlines(), [
            'install', '--locked', '--root', str(install), '--git', sdk['git'],
            '--rev', sdk['rev'], 'retroflux-lab',
        ])

    def test_relative_cache_is_rejected(self):
        del self.env['RETROFLUX_LAB']
        self.env['XDG_CACHE_HOME'] = 'relative'
        with self.assertRaises(subprocess.CalledProcessError) as error:
            self.launch('--cached-path')
        self.assertEqual(error.exception.returncode, 2)
        self.assertIn('absolute', error.exception.output)

    def test_public_commands_do_not_build_or_select_native_paths(self):
        for args in (['doctor', '--public'], ['doctor', '--json', '--public'],
                     ['suite', 'list'], ['suite', 'workload', '--json'], ['verify', '--help']):
            with self.subTest(args=args):
                self.assertEqual(self.launch(*args), args)

    def test_private_commands_build_and_select_only_the_trusted_paths(self):
        for args in (['doctor', '--group', 'acceptance'], ['verify'], ['suite', 'transitions'],
                     ['suite', 'saves'], ['suite', 'run', '--suite', 'tas-gb-pad']):
            with self.subTest(args=args):
                self.assertEqual(self.launch(*args), ['run', 'build:export', '--local',
                                                      'suites/gameplay/macos-arm64.toml', *args])
