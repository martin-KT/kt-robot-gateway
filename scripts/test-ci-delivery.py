#!/usr/bin/env python3
"""Offline admission and command-boundary regressions; no registry or camera."""
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import subprocess

spec = importlib.util.spec_from_file_location('delivery', Path(__file__).with_name('ci-delivery.py'))
delivery = importlib.util.module_from_spec(spec)
spec.loader.exec_module(delivery)


class ExactInputs(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.release = self.root / 'package.ktm.json'
        self.raw = json.dumps({'metadata': {'namespace': 'kinematic-trees', 'name': 'libkt'}}).encode()
        self.release.write_bytes(self.raw)
        self.row = {'manifest': self.release.name, 'sha256': hashlib.sha256(self.raw).hexdigest()}
        self.catalog = self.root / 'dependencies.json'
        self.write([self.row])

    def write(self, rows):
        self.catalog.write_text(json.dumps({'schemaVersion': 'ktm.pack-dependencies.v1', 'packages': rows}))

    def test_original_bytes_enter_offline_pack_for_both_targets(self):
        command = delivery.project_command('/ktm', 'pack', self.root / 'project', self.catalog)
        self.assertEqual(command[command.index('--dependency-artifact') + 1], str(self.release))
        self.assertEqual([command[i+1] for i, x in enumerate(command) if x == '--platform'], ['linux_20', 'linux_arm64'])
        self.assertIn('--offline', command)
        self.assertNotIn('--dependency-catalog', command)
        self.assertEqual(self.release.read_bytes(), self.raw)

    def test_changed_dependency_rejected_before_invoking_ktm(self):
        self.release.write_bytes(b'{}')
        with self.assertRaisesRegex(ValueError, 'changed'):
            delivery.project_command('/ktm', 'pack', self.root, self.catalog)

    def test_missing_and_ambiguous_closure_rejected(self):
        for rows in ([], [self.row, self.row]):
            self.write(rows)
            with self.assertRaises(ValueError): delivery.dependency_artifacts(self.catalog)

    def test_external_and_symlink_manifest_rejected(self):
        link = self.root / 'link.json'
        link.symlink_to(self.release)
        for name in ('../outside.json', link.name):
            self.write([{**self.row, 'manifest': name}])
            with self.assertRaises(ValueError): delivery.dependency_artifacts(self.catalog)

    def test_check_uses_same_project_and_has_no_install_or_registry_fallback(self):
        self.catalog.unlink()
        command = delivery.project_command('/ktm', 'check', self.root / 'project', self.catalog)
        self.assertEqual(command[:5], ['/ktm', 'project', 'check', '--path', str(self.root / 'project')])
        self.assertNotIn('--dependency-artifact', command)

    def test_gate_failure_preserves_diagnostics_and_prevents_continuation(self):
        out = self.root / 'diagnostics/pack.json'
        def fail(command, **kwargs):
            kwargs['stdout'].write(b'{"ok":false}')
            kwargs['stderr'].write(b'fixture rejection')
            raise subprocess.CalledProcessError(19, command)
        with patch.object(delivery.subprocess, 'run', side_effect=fail):
            with self.assertRaises(subprocess.CalledProcessError) as error:
                delivery.run(['/ktm', 'project', 'pack'], out)
        self.assertEqual(error.exception.returncode, 19)
        self.assertEqual(out.read_bytes(), b'{"ok":false}')
        self.assertEqual(out.with_suffix('.stderr').read_bytes(), b'fixture rejection')


if __name__ == '__main__':
    unittest.main()
