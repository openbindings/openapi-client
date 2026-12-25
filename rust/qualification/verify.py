"""Replay the Rust foundation and a consumer of its packaged public crate."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

import dependency_policy

root = Path(__file__).resolve().parents[1]
output = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else root / 'target/qualification'
output.mkdir(parents=True, exist_ok=True)
env = os.environ.copy()
env.setdefault('CARGO_TARGET_DIR', str(root / 'target'))
target = Path(env['CARGO_TARGET_DIR']).resolve()
results = []


def run(name, command, cwd=root):
    print('+ ' + ' '.join(map(str, command)), flush=True)
    log = output / (name + '.log')
    with log.open('w') as stream:
        result = subprocess.run(list(map(str, command)), cwd=cwd, env=env,
                                stdout=stream, stderr=subprocess.STDOUT)
    results.append({'name': name, 'command': list(map(str, command)),
                    'exitCode': result.returncode, 'log': log.name})
    (output / 'commands.json').write_text(json.dumps(results, indent=2) + '\n')
    if result.returncode:
        print(log.read_text()[-5000:], file=sys.stderr)
        raise SystemExit(result.returncode)


run('docs', [sys.executable, root / 'qualification/docs.py'])
run('dependencies', [sys.executable, root / 'qualification/dependency_policy.py'])
run('format', ['cargo', 'fmt', '--all', '--check'])
run('lint', [sys.executable, root / 'qualification/lint.py'])
run('examples', ['cargo', 'build', '--locked', '--workspace', '--examples'])
for example in ['load', 'inspect', 'correction', 'forms']:
    run(example + '-example', ['cargo', 'run', '--locked', '-p', 'dynamic-openapi-client',
                              '--example', example])
run('native-api', [sys.executable, root / 'qualification/companion_api.py', 'native',
                   root / 'client', root / 'reqwest', output / 'native-api'])
run('tests', ['cargo', 'test', '--locked', '--workspace'])
for inventory in ['cases', 'additions']:
    run('corpus-' + inventory, ['cargo', 'run', '--locked', '-p', 'oac-qualification',
                              '--bin', 'oac-qualify', '--',
                              root / 'qualification/fixtures' / (inventory + '.json')])
run('dynamic-example', ['cargo', 'run', '--locked', '-p', 'dynamic-openapi-client',
                        '--example', 'dynamic'])
run('package-licenses', [sys.executable, root / 'qualification/packages.py'])
run('package', ['cargo', 'package', '--locked', '--no-verify', '-p', 'dynamic-openapi-client'])
archive = target / 'package/dynamic-openapi-client-0.0.0.crate'
with tempfile.TemporaryDirectory(prefix='openapi-consumer-', dir=output) as temporary:
    work = Path(temporary)
    with tarfile.open(archive) as packed:
        packed.extractall(work, filter='data')
    crate = work / 'dynamic-openapi-client-0.0.0'
    consumer = work / 'consumer'
    (consumer / 'src').mkdir(parents=True)
    dependencies = tomllib.loads((crate / 'Cargo.toml').read_text())['dependencies']
    (consumer / 'Cargo.toml').write_text(
        '[package]\nname = "openapi-external-consumer"\nversion = "0.0.0"\n'
        'edition = "2024"\n[workspace]\n'
        '[features]\narbitrary_precision = ["serde_json/arbitrary_precision"]\n'
        'preserve_order = ["serde_json/preserve_order"]\n'
        '[dependencies]\n'
        'dynamic-openapi-client = { path = ' + json.dumps(str(crate)) + ' }\n'
        '[dev-dependencies]\nserde = { version = '
        + json.dumps(dependencies['serde']['version']) + ', features = ["derive"] }\n'
        'serde_json = { version = ' + json.dumps(dependencies['serde_json']['version'])
        + ', features = ["raw_value"] }\n')
    shutil.copy2(crate / 'examples/dynamic.rs', consumer / 'src/main.rs')
    # Caret requirements admit newer releases; replay the qualified ones.
    dependency_policy.seed(consumer)
    run('external-consumer', ['cargo', 'run', '--manifest-path', consumer / 'Cargo.toml'], consumer)
    (output / 'external-graph.json').write_text(json.dumps({
        'additions': dependency_policy.check(consumer)}, indent=2) + '\n')
    run('external-feature-graph', ['cargo', 'metadata', '--locked', '--format-version', '1',
                                   '--manifest-path', consumer / 'Cargo.toml'], consumer)
    metadata = json.loads((output / 'external-feature-graph.log').read_text())
    client_id = next(package['id'] for package in metadata['packages']
                     if package['name'] == 'dynamic-openapi-client')
    client_features = next(node['features'] for node in metadata['resolve']['nodes']
                          if node['id'] == client_id)
    assert 'qualification' not in client_features, client_features
    # The owner static, Store::drop accounting and creation update are all
    # cfg(feature = "qualification"); this graph compiles them out of the archive consumer.
    (output / 'external-instrumentation.json').write_text(json.dumps({
        'client_features': client_features, 'owner_accounting_compiled': False,
    }, indent=2) + '\n')
    (consumer / 'tests').mkdir()
    shutil.copytree(crate / 'tests/support', consumer / 'tests/support')
    shutil.copy2(root / 'qualification/serializable_consumer.rs',
                 consumer / 'tests/serializable.rs')
    shutil.copy2(root / 'client/tests/response_projection.rs',
                 consumer / 'tests/response_projection.rs')
    shutil.copy2(root / 'client/tests/advanced_prepare.rs',
                 consumer / 'tests/advanced_prepare.rs')
    # Features belong to this external consumer and unify with the actual archive.
    # Read version constraints from the packaged manifest; do not add product features
    # or maintain a second dependency-version list here.
    for label, features in [('default', None),
                            ('arbitrary-precision', 'arbitrary_precision'),
                            ('preserve-order', 'preserve_order'),
                            ('combined', 'arbitrary_precision,preserve_order')]:
        command = ['cargo', 'test', '--locked', '--manifest-path', consumer / 'Cargo.toml',
                   '--test', 'serializable', '--test', 'response_projection',
                   '--test', 'advanced_prepare']
        if features:
            command += ['--features', features]
        run('external-serde-' + label, command, consumer)
run('native-package-consumer', [sys.executable, root / 'qualification/native_consumer.py',
                                output / 'native-consumer'])
print(json.dumps({'passed': True, 'commands': len(results), 'output': str(output)}))
