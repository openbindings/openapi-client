"""Keep library requirements open and archive consumers on the qualified lock.

Library manifests state caret ranges at their oldest supported release; the
committed Cargo.lock records the qualified versions. The native companion's
reqwest, hyper and hyper-util requirements are the only exact ones, because its
no-replay contract is a source audit of those releases (connection-reuse.md).

Run directly, this checks the library manifests against that policy. The
archive consumer drivers import seed() and check(): a standalone consumer starts
from the qualified lock instead of the newest compatible releases, and may add
only packages that lock does not already qualify.
"""
import json
from pathlib import Path
import tomllib

root = Path(__file__).resolve().parents[1]
lock = (root / 'Cargo.lock').read_bytes()
libraries = ['client', 'reqwest', 'fetch']
audited_backend = {'reqwest', 'hyper', 'hyper-util'}


def registry_packages(text):
    return [package for package in tomllib.loads(text)['package'] if 'source' in package]


def compatibility_line(version):
    """The semver-compatible line Cargo allows one version of per graph."""
    major, minor, patch = version.split('+')[0].split('-')[0].split('.')
    if major != '0':
        return major
    return '0.' + minor if minor != '0' else '0.0.' + patch


def seed(consumer):
    (consumer / 'Cargo.lock').write_bytes(lock)


def check(consumer):
    """Fail if the consumer moved a qualified package; return its additions."""
    qualified = {(p['name'], p['version'], p.get('checksum'))
                 for p in registry_packages(lock.decode())}
    lines = {(name, compatibility_line(version)) for name, version, _ in qualified}
    selected = registry_packages((consumer / 'Cargo.lock').read_text())
    moved = sorted((p['name'], p['version']) for p in selected
                   if (p['name'], compatibility_line(p['version'])) in lines
                   and (p['name'], p['version'], p.get('checksum')) not in qualified)
    assert not moved, 'consumer left the qualified lock: ' + repr(moved)
    return sorted([p['name'], p['version']] for p in selected
                  if (p['name'], compatibility_line(p['version'])) not in lines)


def requirements(manifest, workspace):
    """Yield (table, name, requirement) for each registry dependency."""
    tables = [(kind, manifest.get(kind, {})) for kind in ('dependencies', 'dev-dependencies')]
    for platform, entry in manifest.get('target', {}).items():
        tables += [('target.' + platform + '.' + kind, entry.get(kind, {}))
                   for kind in ('dependencies', 'dev-dependencies')]
    for table, dependencies in tables:
        for name, spec in dependencies.items():
            if isinstance(spec, dict) and spec.get('workspace'):
                spec = workspace[name]
            spec = {'version': spec} if isinstance(spec, str) else spec
            if 'path' not in spec:
                yield table, name, spec['version']


if __name__ == '__main__':
    workspace = tomllib.loads((root / 'Cargo.toml').read_text())['workspace']['dependencies']
    locked = {}
    for package in registry_packages(lock.decode()):
        locked.setdefault(package['name'], []).append(package['version'])
    expected = {}
    for name in audited_backend:
        assert len(locked[name]) == 1, (name, locked[name])
        expected['reqwest/dependencies/' + name] = '=' + locked[name][0]
    exact = {}
    for library in libraries:
        manifest = tomllib.loads((root / library / 'Cargo.toml').read_text())
        for table, name, requirement in requirements(manifest, workspace):
            if requirement.startswith('='):
                exact[library + '/' + table + '/' + name] = requirement
    print(json.dumps({'exact': exact, 'expected': expected}, indent=2, sort_keys=True))
    if exact != expected:
        raise SystemExit('library manifests may pin exactly only the audited backend, '
                         'at its locked versions')
