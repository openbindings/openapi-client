"""Package the three public crates without compiling them; each must carry the license."""
from pathlib import Path
import subprocess
import tarfile
import tempfile

root = Path(__file__).resolve().parents[1]
crates = ['client', 'reqwest', 'fetch']
license = (root.parent / 'LICENSE').read_bytes()
missing = []
for crate in crates:
    with tempfile.TemporaryDirectory() as target:
        subprocess.run(['cargo', 'package', '--locked', '--no-verify', '--allow-dirty', '--exclude-lockfile',
                        '--target-dir', target, '--manifest-path', root / crate / 'Cargo.toml'], cwd=root, check=True)
        with tarfile.open(next(Path(target, 'package').glob('*.crate'))) as archive:
            files = {name.split('/', 1)[1]: name for name in archive.getnames()}
            if 'LICENSE' not in files or archive.extractfile(files['LICENSE']).read() != license:
                missing.append(crate)
assert not missing, f'Packaged without the license: {missing}'
print(f'{len(crates)} packages carry the license.')
