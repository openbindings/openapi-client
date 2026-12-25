"""Package the three public crates without compiling them. Each must carry the license, and no page in it
may hold a relative link that leaves the crate."""
from pathlib import Path
import posixpath
import re
import subprocess
import tarfile
import tempfile

root = Path(__file__).resolve().parents[1]
crates = ['client', 'reqwest', 'fetch']
license = (root.parent / 'LICENSE').read_bytes()
missing, broken = [], []
for crate in crates:
    with tempfile.TemporaryDirectory() as target:
        subprocess.run(['cargo', 'package', '--locked', '--no-verify', '--allow-dirty', '--exclude-lockfile',
                        '--target-dir', target, '--manifest-path', root / crate / 'Cargo.toml'], cwd=root, check=True)
        with tarfile.open(next(Path(target, 'package').glob('*.crate'))) as archive:
            files = {name.split('/', 1)[1]: name for name in archive.getnames()}
            if 'LICENSE' not in files or archive.extractfile(files['LICENSE']).read() != license:
                missing.append(crate)
            folders = {posixpath.dirname(name) for name in files}
            for page in (name for name in files if name.endswith('.md')):
                for target in re.findall(r'\]\(([^)\s#]+)', archive.extractfile(files[page]).read().decode()):
                    path = posixpath.normpath(posixpath.join(posixpath.dirname(page), target))
                    if not re.match(r'[a-z][a-z0-9+.-]*:', target) and path not in files and path not in folders:
                        broken.append(f'{crate}/{page}: {target}')
assert not missing, f'Packaged without the license: {missing}'
assert not broken, f'Links that leave their crate: {broken}'
print(f'{len(crates)} packages carry the license, and no link leaves a crate.')
