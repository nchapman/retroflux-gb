"""Check the release dependency graph in addition to cargo-deny's full audit."""

from pathlib import Path
import subprocess
import sys
import tomllib


def main():
    policy = tomllib.loads(Path('deny.toml').read_text())
    # Exceptions are keyed by package, not by dependency edge. Development-only
    # exceptions must not silently migrate into either shipped core.
    exceptions = {entry['crate'].partition('@')[0] for entry in policy['licenses']['exceptions']}
    members = {tomllib.loads(Path(path).read_text())['package']['name']
               for path in ['Cargo.toml', 'libretro/Cargo.toml']}
    tree = subprocess.check_output([
        'cargo', 'tree', '--locked', '--workspace', '--all-features', '--target', 'all',
        '--edges', 'normal,build', '--prefix', 'none', '--format', '{p}',
    ], text=True)
    shipped = {line.split()[0] for line in tree.splitlines() if line.strip()}
    if not members <= shipped:
        sys.exit('Expected both workspace members in the release dependency graph')
    unexpected = (exceptions - members) & shipped
    if unexpected:
        sys.exit('Development-only license exceptions in release graph: ' + ', '.join(sorted(unexpected)))
    print('No development-only license exceptions in the normal/build graph.')


if __name__ == '__main__':
    main()
