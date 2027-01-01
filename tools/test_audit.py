"""Guard the release graph against development-only license exceptions."""

import unittest
from unittest.mock import patch

import audit


class ReleaseGraph(unittest.TestCase):
    def test_versioned_exception_cannot_ship(self):
        tree = ('retroflux-gb v0.4.0\nretroflux-gb-libretro v0.4.0\n'
                'lzma-rust2 v0.27.0\n')
        with patch('subprocess.check_output', return_value=tree):
            with self.assertRaisesRegex(SystemExit, 'Development-only.*lzma-rust2'):
                audit.main()
