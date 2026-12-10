#!/usr/bin/env python3
"""Source-owned native gates; KTM's project remains in place through publication."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
TARGETS = ('linux_20', 'linux_arm64')


def dependency_artifacts(catalog):
    catalog = catalog.resolve()
    document = json.loads(catalog.read_bytes())
    if document['schemaVersion'] != 'ktm.pack-dependencies.v1':
        raise ValueError('unsupported dependency catalogue')
    paths, identities = [], set()
    for row in document['packages']:
        path = catalog.parent / row['manifest']
        if path.is_symlink() or not path.resolve().is_relative_to(catalog.parent):
            raise ValueError('dependency manifest outside admitted catalogue')
        raw = path.read_bytes()
        if hashlib.sha256(raw).hexdigest() != row['sha256']:
            raise ValueError('dependency manifest changed after admission')
        metadata = json.loads(raw)['metadata']
        identity = (metadata['namespace'], metadata['name'])
        if identity in identities:
            raise ValueError('ambiguous dependency identity')
        identities.add(identity)
        paths.append(path.resolve())
    if not paths:
        raise ValueError('empty dependency closure')
    return paths


def project_command(ktm, action, project, catalog):
    command = [str(ktm), 'project', action, '--path', str(project)]
    for target in TARGETS:
        command += ['--platform', target]
    if action == 'pack':
        command += ['--offline']
        for artifact in dependency_artifacts(catalog):
            command += ['--dependency-artifact', str(artifact)]
    return command + ['--json']


def run(command, output=None):
    if output is None:
        subprocess.run(list(map(str, command)), cwd=ROOT, check=True)
        return
    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open('wb') as stdout, output.with_suffix('.stderr').open('wb') as stderr:
        subprocess.run(list(map(str, command)), cwd=ROOT, stdout=stdout, stderr=stderr, check=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('gate', choices=['compilation', 'pack', 'strict-validation', 'ecosystem-qualification'])
    args = parser.parse_args()
    build_id = os.environ['TEAMCITY_BUILD_ID']
    if not re.fullmatch(r'[1-9][0-9]*', build_id):
        raise ValueError('positive publishing build identity required')
    ktm = Path(os.environ['KTM_BIN'])
    if not ktm.is_absolute() or ktm.is_symlink() or not ktm.is_file():
        raise ValueError('observed job-local KTM required')
    targets = json.loads((ROOT / 'scripts/targets.json').read_bytes())
    if set(targets) != set(TARGETS):
        raise ValueError('approved camera release requires both Linux targets only')
    work = ROOT / 'work'
    inputs = work / 'inputs'
    project = work / 'pack-input'
    catalog = inputs / 'catalog/dependencies.json'
    if args.gate == 'compilation':
        state = Path(os.environ['KTM_PROJECT_STATE_ROOT'])
        if not state.is_absolute() or state.resolve().is_relative_to(ROOT):
            raise ValueError('compiler state must be outside the source checkout')
        run(['python3', '-B', 'scripts/verify-repository.py'])
        run(['python3', '-B', 'scripts/test-published-dependencies.py'])
        run(['python3', '-B', 'scripts/test-ci-delivery.py'])
        run(['python3', '-B', 'scripts/matrix-inputs.py', '--output', inputs])
        run(['python3', '-B', 'scripts/compile-matrix.py', '--inputs', inputs,
             '--state', state, '--output', work / 'matrix', '--jobs', os.environ.get('MATRIX_JOBS', '2')])
    elif args.gate == 'pack':
        run(['python3', '-B', 'scripts/pack-matrix.py', '--builds', work / 'matrix',
             '--output', project, '--build-id', build_id])
        run(project_command(ktm, 'pack', project, catalog), work / 'diagnostics/pack.json')
    elif args.gate == 'strict-validation':
        run(project_command(ktm, 'check', project, catalog), work / 'diagnostics/check.json')
    else:
        run(['python3', '-B', 'scripts/check-matrix-pack.py'])


if __name__ == '__main__':
    main()
