#!/usr/bin/env python3
"""Use real linked camera bytes; never start an application or camera."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
spec = importlib.util.spec_from_file_location('caps', Path(__file__).with_name('runtime-capabilities.py'))
caps = importlib.util.module_from_spec(spec)
spec.loader.exec_module(caps)

class NativeCameraCapabilities(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = Path(os.environ['KT_TEST_CAMERA_BINARY'])
        cls.library = Path(os.environ['KT_TEST_LIBKT'])
        cls.arch = {'x86_64': 'x64', 'aarch64': 'arm64'}[caps.platform.machine()]

    def test_observed_library_bits_bind_exact_application_bytes(self):
        descriptor, observation = caps.observe(self.binary, self.library, 'linux', self.arch)
        self.assertEqual(descriptor['executable']['sha256'], hashlib.sha256(self.binary.read_bytes()).hexdigest())
        self.assertEqual(observation['librarySha256'], hashlib.sha256(self.library.read_bytes()).hexdigest())
        self.assertIn('kt_shm', descriptor['transports'])
        self.assertEqual(descriptor['target'], {'os':'linux','arch':self.arch})
        self.assertEqual(descriptor['codecs'], [])  # Passthrough is not a codec claim.

    def test_other_program_cannot_borrow_runtime_capabilities(self):
        with self.assertRaisesRegex(ValueError, 'not linked'):
            caps.observe(Path('/bin/true'), self.library, 'linux', self.arch)

    def test_changed_target_and_symlink_do_not_become_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory)/self.binary.name
            raw = bytearray(self.binary.read_bytes()); raw[18:20] = (0).to_bytes(2,'little')
            binary.write_bytes(raw); binary.chmod(0o755)
            with self.assertRaisesRegex(ValueError, 'target'):
                caps.observe(binary, self.library, 'linux', self.arch)
            binary.unlink(); binary.symlink_to(self.binary)
            with self.assertRaisesRegex(ValueError, 'regular'):
                caps.observe(binary, self.library, 'linux', self.arch)

    def test_cross_target_does_not_claim_host_runtime(self):
        self.assertIsNone(caps.observe(self.binary, self.library, 'linux', 'arm64' if self.arch=='x64' else 'x64'))

    def test_non_runtime_library_is_rejected(self):
        with self.assertRaises((ValueError, OSError, AttributeError)):
            caps.observe(self.binary, self.binary, 'linux', self.arch)

if __name__ == '__main__':
    unittest.main()
