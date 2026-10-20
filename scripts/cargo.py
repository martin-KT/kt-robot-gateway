#!/usr/bin/env python3
"""Build a raw Rust library consumer from KTM's selected, verified crate artifacts.

This process owns no generated channels and invokes no SDK adapter. Cargo and
Python 3.11+ are developer host prerequisites. KTM installs and validates SDK code before calling the recipe. Cargo may
refresh crates.io metadata on a cold cache; Cargo.lock fixes that resolution.
"""
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import shlex
import subprocess
import sys
import tarfile
import tomllib


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def contained_file(root, relative):
    path = PurePosixPath(relative)
    if path.is_absolute() or not path.parts or any(p in ('..', '.') for p in path.parts):
        raise ValueError(f'unsafe artifact path: {relative}')
    result = root.joinpath(*path.parts)
    if result.resolve() != result.absolute() or not result.is_file():
        raise ValueError(f'non-regular or symlinked artifact: {relative}')
    return result


def selected_package(package_name):
    lock = json.loads(Path(os.environ['KTM_DEPENDENCY_LOCK']).read_text())
    resolution = lock.get('resolution', lock)
    nodes = [n['selectedV4'] for n in resolution['nodes']
             if n['identity']['owner'] == 'kinematic-trees' and n['identity']['name'] == package_name]
    if len(nodes) != 1:
        raise ValueError('expected one selected kt-rust-sdk dependency')
    node = nodes[0]
    identity = node['identity']
    # KTM deliberately exposes no unverified package-root override. Infer the
    # store from its composed native library exports, then bind the exact SDK
    # record to the selected dependency lock (never select "latest" locally).
    stores = set()
    for value in os.pathsep.join(os.environ.get(k, '') for k in ('LD_LIBRARY_PATH', 'DYLD_LIBRARY_PATH', 'PATH')).split(os.pathsep):
        parts = Path(value).parts
        for index in range(len(parts) - 1):
            if parts[index:index + 2] == ('v4', 'packages'):
                stores.add(Path(*parts[:index]))
    matches = []
    for store in stores:
        directory = store / 'v4/packages'
        for key in ('owner', 'name', 'version', 'environment'):
            part = identity[key]
            if '/' in part or part in ('', '.', '..'):
                raise ValueError('invalid selected identity')
            directory /= part
        for record in directory.glob('*/.ktrees-state.json'):
            state = json.loads(record.read_text())
            keys = ('identity', 'consumerManifestDigest', 'selectedArtifacts', 'selectedComponents', 'runtimeExports')
            if state.get('schemaVersion') == 'ktm.installed-package.v2' and all(state.get(k) == node.get(k) for k in keys):
                matches.append((store, record.parent))
    if len(matches) != 1:
        raise ValueError('selected Rust SDK installation not uniquely available in composed store')
    store, root = matches[0]
    manifest = contained_file(root, 'package.ktm.json').read_bytes()
    if sha(manifest) != node['consumerManifestDigest']:
        raise ValueError('Rust SDK manifest digest mismatch')
    entries = {}
    for artifact in node['selectedArtifacts']:
        digest = artifact['inventory']['sha256']
        if len(digest) != 64 or any(c not in '0123456789abcdef' for c in digest):
            raise ValueError('invalid inventory digest')
        raw = (store / 'v4/inventories' / (digest + '.json')).read_bytes()
        if sha(raw) != digest:
            raise ValueError('Rust SDK inventory digest mismatch')
        for entry in json.loads(raw)['files']:
            if entry['type'] == 'file':
                entries[entry['path']] = entry
    crates = []
    for export in node['runtimeExports']['runtimePackages']:
        if export['ecosystem'] != 'cargo':
            continue
        artifact = export['artifact']
        path = contained_file(root, artifact['path'])
        entry = entries[artifact['path']]
        raw = path.read_bytes()
        if artifact['format'] != 'crate' or len(raw) != entry['size'] or 'sha256:' + sha(raw) != entry['sha256']:
            raise ValueError('Rust crate integrity mismatch: ' + artifact['path'])
        crates.append((export['cargo']['crateName'], export['version'], path))
    if not any(name == package_name for name, _, _ in crates):
        raise ValueError('SDK crate missing from selected exports')
    return crates


def extract_crate(archive, destination, name, version):
    with tarfile.open(archive, 'r:gz') as bundle:
        members = bundle.getmembers()
        prefix = f'{name}-{version}'
        for member in members:
            path = PurePosixPath(member.name)
            if path.is_absolute() or '..' in path.parts or not path.parts or path.parts[0] != prefix or not (member.isfile() or member.isdir()):
                raise ValueError('unsafe crate member: ' + member.name)
        bundle.extractall(destination, members=members)
    return destination / prefix


def run(action):
    if action not in ('test', 'build'):
        raise ValueError('usage: scripts/cargo.py test|build (via KTM)')
    # Validate inputs before creating build state.
    crates = []
    seen = {}
    for package_name in ('kt-rust-sdk', 'kt-messages'):
        for name, version, archive in selected_package(package_name):
            key = (name, version)
            digest = sha(archive.read_bytes())
            if key in seen and seen[key] != digest:
                raise ValueError('conflicting exported crate: ' + name)
            if key not in seen:
                crates.append((name, version, archive))
                seen[key] = digest
    project = Path(os.environ['KTM_PROJECT_DIR']).resolve()
    staging = Path(os.environ['KTM_BUILD_STAGING']).resolve()
    if staging == project or staging.is_relative_to(project):
        raise ValueError('compiler staging must be outside project')
    workspace = staging / 'rust-process'
    workspace.mkdir(exist_ok=False)
    shutil.copytree(project / 'src', workspace / 'src')
    manifest = (project / 'Cargo.toml').read_text()
    parsed = tomllib.loads(manifest)
    patches = []
    vendor = workspace / 'crates'
    vendor.mkdir()
    for name, version, archive in crates:
        path = extract_crate(archive, vendor, name, version)
        actual = tomllib.loads((path / 'Cargo.toml').read_text())['package']
        if actual['name'] != name or actual['version'] != version:
            raise ValueError('crate metadata differs from selected export')
        patches.append(f'{json.dumps(name)} = {{ path = {json.dumps(str(path))} }}')
    (workspace / 'Cargo.toml').write_text(manifest + '\n[patch.crates-io]\n' + '\n'.join(patches) + '\n')
    env = dict(os.environ)
    env['CARGO_TARGET_DIR'] = str(staging / 'cargo-target')
    # The SDK loads libkt dynamically; the process also declares the C ABI
    # as a native DT_NEEDED dependency so Pack can audit the exact closure.
    flags = shlex.split(env.get('RUSTFLAGS', ''))
    for library_dir in os.pathsep.join(env.get(k, '') for k in ('LD_LIBRARY_PATH', 'DYLD_LIBRARY_PATH', 'PATH' if sys.platform == 'win32' else 'LIBRARY_PATH')).split(os.pathsep):
        if library_dir:
            flags += ['-L', 'native=' + library_dir]
    if sys.platform == 'darwin':
        flags += ['-C', 'link-arg=-Wl,-needed-lkt']
    elif sys.platform == 'win32':
        flags += ['-C', 'link-arg=-lkt']
    else:
        flags += ['-C', 'link-arg=-Wl,--no-as-needed', '-C', 'link-arg=-lkt',
                  '-C', 'link-arg=-Wl,--as-needed']
    env['CARGO_ENCODED_RUSTFLAGS'] = '\x1f'.join(flags)
    shutil.copy2(project / 'Cargo.lock', workspace / 'Cargo.lock')
    subprocess.run(['cargo', action, '--locked', '--manifest-path', str(workspace / 'Cargo.toml')], env=env, check=True)
    if action == 'build':
        output = Path(os.environ['KTM_BUILD_OUTPUT'])
        shutil.copy2(workspace / 'Cargo.lock', output / 'Cargo.lock')
        (output / 'bin').mkdir(parents=True, exist_ok=True)
        binary = parsed['package']['name'] + ('.exe' if sys.platform == 'win32' else '')
        shutil.copy2(staging / 'cargo-target/debug' / binary, output / 'bin' / binary)
        for relative in ('scripts/run.sh', 'runtime.json', 'README.md', 'MIGRATION.md', 'package.ktm.json'):
            target = output / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(project / relative, target)


if __name__ == '__main__':
    try:
        run(sys.argv[1] if len(sys.argv) == 2 else '')
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        print(f'Rust SDK process build failed: {error}', file=sys.stderr)
        sys.exit(1)
