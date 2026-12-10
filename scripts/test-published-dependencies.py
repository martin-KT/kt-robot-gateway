#!/usr/bin/env python3
"""Offline source-only regressions using genuine sealed artifact transports."""
import base64
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

import published_dependencies as subject

helper = Path(os.environ['KT_CI_ARTIFACT_HELPER'])
sys.path.insert(0, str(helper.parent))
import ci_package_artifacts as transport
import release_candidate as rc


def archive_bytes(files):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode='w:gz') as stream:
        for name, raw in files.items():
            row = tarfile.TarInfo(name); row.size = len(raw); row.mode = 0o644
            stream.addfile(row, io.BytesIO(raw))
    return out.getvalue()


class Inputs(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(); self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.inputs = self.root / 'inputs'; self.inputs.mkdir()
        previous = os.environ.get('KT_CI_PACKAGE_INPUTS')
        os.environ['KT_CI_PACKAGE_INPUTS'] = str(self.inputs)
        self.addCleanup(lambda: os.environ.pop('KT_CI_PACKAGE_INPUTS', None) if previous is None else os.environ.__setitem__('KT_CI_PACKAGE_INPUTS', previous))
        source_root = Path(__file__).resolve().parents[1]
        self.source = self.root / 'package.ktm.json'; self.source.write_bytes((source_root / 'package.ktm.json').read_bytes())
        self.targets = source_root / 'scripts/targets.json'
        self.native = sorted(json.loads(self.targets.read_text()))
        self.output = self.root / 'output'

    def bundle(self, name, version, targets, *, dependencies=(), crate=None, broken_inventory=False):
        build = self.root / name; payload = build / 'payload'; payload.mkdir(parents=True)
        environments = [{'name': t, 'type': 'portable' if t == 'portable' else 'native',
                         'runtimeExports': {'libraryPaths': ['lib']} if crate is None else {}}
                        for t in targets]
        doc = {'schemaVersion': '4', 'metadata': {'namespace': 'kinematic-trees', 'name': name, 'version': version, 'packageType': 'library'},
               'runEnvironments': environments, 'dependencies': {'packages': list(dependencies)}}
        descriptors = []
        crate_bytes = archive_bytes({crate + '-1.0.0/Cargo.toml': ('[package]\nname="' + crate + '"\nversion="1.0.0"\n').encode(), crate + '-1.0.0/src/lib.rs': b'// fixture'}) if crate else None
        for target in targets:
            files = {'package.ktm.json': transport.encoded(doc), 'lib/library.so': b'fixture, not a real library', 'lib/private.a': b'not needed at link', 'unrelated.txt': b'inert'}
            if crate:
                files = {'package.ktm.json': transport.encoded(doc), 'crates/' + crate + '-1.0.0.crate': crate_bytes}
            archive = payload / (target + '.tar.gz'); archive.write_bytes(archive_bytes(files))
            rows = [{'path': n, 'type': 'file', 'size': len(raw), 'sha256': 'sha256:' + subject.sha(raw)} for n, raw in files.items()]
            if broken_inventory: rows[0]['sha256'] = 'sha256:' + '0' * 64
            inventory = payload / (target + '.inventory.json'); inventory.write_bytes(transport.encoded({'files': rows}))
            descriptors.append({'environment': target, 'component': 'common', 'url': archive.name, 'size': archive.stat().st_size,
                                'integrity': 'sha512-' + base64.b64encode(bytes.fromhex(transport.digest(archive, 'sha512'))).decode(),
                                'inventory': {'path': inventory.name, 'sha256': transport.digest(inventory)}})
        doc['distribution'] = {'urlStrategy': 'local-relative', 'packages': descriptors}
        (payload / 'package.ktm.json').write_bytes(transport.encoded(doc))
        gates = []
        for gate in rc.REQUIRED_QUALIFICATION_GATES:
            path = build / (gate + '.json')
            rc.write_qualification_gate_receipt(gate=gate, output=path, build_type_id='Fixture', build_id='9')
            gates.append((gate, str(path)))
        candidate = build / 'candidate'
        rc.write_candidate(payload_dir=payload, package_manifest='package.ktm.json', evidence=[], output_dir=candidate,
                                    build_type_id='Fixture', build_id='9', vcs_revisions=[('Fixture', 'a' * 40)], qualification_gates=gates)
        destination = self.inputs / name
        transport.export(candidate, self.inputs, destination)

    def fixtures(self, mutation='none'):
        self.bundle('zlib', '1.2.13+build.1', self.native)
        self.bundle('libkt', '0.1.4+build.2', self.native[:-1] if mutation == 'target' else self.native + (['extra_upstream_target'] if mutation == 'broader' else []),
                    dependencies=[{'owner': 'kinematic-trees', 'name': 'zlib', 'version': '1.2.13', 'environments': {t: t for t in self.native}}],
                    broken_inventory=mutation == 'inventory')
        self.bundle('kt-rust-sdk', '0.1.0+build.3', self.native[:-1] if mutation == 'sdk-target' else self.native, crate='fixture-sdk')
        if mutation != 'missing': self.bundle('kt-messages', '0.1.0+build.4', ['portable'], crate='fixture-messages')
        if mutation == 'corrupt':
            index = json.loads((self.inputs / 'libkt/index.json').read_text())
            part = index['packages'][-1]['artifacts'][0]['archive']['parts'][0]['path']
            (self.inputs / 'libkt' / part).write_bytes(b'corrupt')
        elif mutation == 'version':
            source = json.loads(self.source.read_text()); source['dependencies']['packages'][0]['version'] = '999.0.0'
            self.source.write_text(json.dumps(source))
        elif mutation == 'extra': self.bundle('unused', '1.0.0+build.5', ['portable'])

    def test_exact_closure_and_original_catalogue(self):
        self.fixtures()
        before = {str(p.relative_to(self.inputs)): subject.sha(p.read_bytes()) for p in self.inputs.rglob('*') if p.is_file()}
        subject.stage(self.source, self.targets, self.output)
        self.assertEqual(before, {str(p.relative_to(self.inputs)): subject.sha(p.read_bytes()) for p in self.inputs.rglob('*') if p.is_file()})
        selection = json.loads((self.output / 'selection.json').read_text())
        self.assertEqual(set(selection), {'libkt', 'zlib', 'kt-rust-sdk', 'kt-messages'})
        self.assertEqual(selection['libkt']['version'], '0.1.4+build.2')
        self.assertEqual(selection['libkt']['targets'], self.native)
        self.assertFalse(list(self.inputs.rglob('admitted.json')))
        for name, receipt in selection.items():
            self.assertEqual(receipt['transport'], {'indexSha256': transport.digest(self.inputs / name / 'index.json')})
        self.assertEqual(json.loads((self.output / 'patches.json').read_text()), {'fixture-sdk': 'fixture-sdk-1.0.0', 'fixture-messages': 'fixture-messages-1.0.0'})
        for target in self.native:
            directory = self.output / 'packages/libkt' / target
            self.assertTrue((directory / 'lib/library.so').is_file())
            self.assertFalse((directory / 'lib/private.a').exists())
            self.assertFalse((directory / 'unrelated.txt').exists())
        catalogue = json.loads((self.output / 'catalog/dependencies.json').read_text())
        self.assertEqual(len(catalogue['packages']), 4)
        for row in catalogue['packages']:
            self.assertEqual(subject.sha((self.output / 'catalog' / row['manifest']).read_bytes()), row['sha256'])
        with self.assertRaises(ValueError): subject.stage(self.source, self.targets, self.output)

    def test_rejects_bad_closure_or_bytes(self):
        for mutation in ('target', 'sdk-target', 'inventory', 'missing', 'corrupt', 'version', 'extra'):
            with self.subTest(mutation=mutation):
                # A new independent transport per mutation.
                old = self.root, self.inputs, self.output
                self.root = self.root / mutation; self.root.mkdir()
                self.inputs = self.root / 'inputs'; self.inputs.mkdir(); self.output = self.root / 'output'
                os.environ['KT_CI_PACKAGE_INPUTS'] = str(self.inputs)
                original = self.source.read_bytes()
                self.fixtures(mutation)
                with self.assertRaises((ValueError, KeyError)): subject.stage(self.source, self.targets, self.output)
                self.assertFalse((self.output / 'selection.json').exists())
                self.source.write_bytes(original)
                self.root, self.inputs, self.output = old

    def test_approved_linux_release_scope(self):
        self.assertEqual(set(self.native), {'linux_20', 'linux_arm64'})
        doc = json.loads(self.source.read_text())
        self.assertEqual({e['name'] for e in doc['runEnvironments']}, set(self.native))
        for dependency in doc['dependencies']['packages']:
            if 'environments' in dependency:
                self.assertEqual(set(dependency['environments']), set(self.native))

    def test_broader_upstream_does_not_expand_release(self):
        self.fixtures('broader')
        subject.stage(self.source, self.targets, self.output)
        selection = json.loads((self.output / 'selection.json').read_text())
        self.assertEqual(selection['libkt']['targets'], self.native)
        self.assertFalse((self.output / 'packages/libkt/extra_upstream_target').exists())

    def test_rejects_changed_crates_with_same_identity(self):
        packages=self.root/'crate-conflict';packages.mkdir()
        for target, contents in [('linux_16',b'first'),('linux_20',b'changed')]:
            directory=packages/target;directory.mkdir()
            raw=archive_bytes({'fixture-1.0.0/Cargo.toml':b'[package]\nname="fixture"\nversion="1.0.0"\n','fixture-1.0.0/src/lib.rs':contents})
            (directory/'fixture-1.0.0.crate').write_bytes(raw)
        with self.assertRaisesRegex(ValueError, 'conflicting crate bytes'):
            subject.extract_crates(packages, self.root/'crate-output')

    def test_unsafe_or_duplicate_crates(self):
        for files in ({'../escape': b'unsafe'}, {'crate-1.0.0/link': b'bad root'}):
            with self.subTest(files=files):
                packages = self.root / ('p' + str(len(list(self.root.iterdir())))); packages.mkdir()
                (packages / 'crate-1.0.0.crate').write_bytes(archive_bytes(files))
                with self.assertRaises((ValueError, FileNotFoundError)): subject.extract_crates(packages, packages / 'result')


if __name__ == '__main__': unittest.main()
