#!/usr/bin/env python3
"""Native verifier failure-path tests; no GPU, compiler or game needed."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('native_verifier', Path(__file__).with_name('verify-native.py'))
verifier = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verifier)


class NativeVerifierTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.output = self.root / 'evidence'
        self.output.mkdir()
        self.package = self.root / 'package'
        self.package.mkdir()
        # An empty native executable is enough for metadata checks; actual device
        # execution belongs to check-target-verify, never this unit fixture.
        import hashlib
        (self.package / 'player').write_bytes(b'fixture')
        self.manifest = {'target': 'macos', 'backend': 'native', 'package_kind': 'desktop_player',
                         'application_build': {'build_id': 'current'}, 'app_id': 'org.engine.fixture',
                         'executable': 'player', 'payloads': [{'path': 'player', 'bytes': 7,
                         'sha256': hashlib.sha256(b'fixture').hexdigest()}]}
        self.write_manifest()
        self.report = {'passed': False, 'coverage': {'package_integrity': 'not_completed', 'native_runtime_and_saves': 'not_completed'}}

    def write_manifest(self):
        (self.package / 'export-manifest.json').write_text(json.dumps(self.manifest))

    def cpu_verify(self, command, log, **kwargs):
        log.write_text(json.dumps({'ok': True, 'result': {'verified': True, 'runtime': 'native', 'app_id': self.manifest['app_id']}}))

    def test_integrity_precedes_device_execution_and_failure_retains_it(self):
        with patch.object(verifier.platform, 'system', return_value='Darwin'), patch.object(verifier.desktop, 'run', side_effect=self.cpu_verify), patch.object(verifier.desktop, 'native_save_relaunch', side_effect=RuntimeError('No GPU')):
            with self.assertRaisesRegex(RuntimeError, 'No GPU'):
                verifier.verify(self.package, self.output, self.report)
        self.assertEqual(self.report['coverage']['package_integrity'], 'passed')
        self.assertEqual(self.report['coverage']['native_runtime_and_saves'], 'not_completed')
        self.assertFalse(self.report['passed'])

    def test_corrupt_package_is_rejected_without_opening_devices(self):
        (self.package / 'player').write_bytes(b'corrupt')
        with patch.object(verifier.platform, 'system', return_value='Darwin'), patch.object(verifier.desktop, 'native_save_relaunch') as launch:
            with self.assertRaises(AssertionError):
                verifier.verify(self.package, self.output, self.report)
            launch.assert_not_called()
        self.assertFalse(self.report['passed'])

    def test_wrong_target_and_path_escape_are_rejected(self):
        for key, value in [('target', 'web'), ('backend', 'webgl'), ('executable', '../elsewhere')]:
            original = self.manifest[key]
            self.manifest[key] = value
            self.write_manifest()
            with patch.object(verifier.platform, 'system', return_value='Darwin'), patch.object(verifier.desktop, 'native_save_relaunch') as launch:
                with self.assertRaises(AssertionError):
                    verifier.verify(self.package, self.output, self.report)
                launch.assert_not_called()
            self.manifest[key] = original

    def test_success_retains_build_identity_and_complete_coverage(self):
        with patch.object(verifier.platform, 'system', return_value='Darwin'), patch.object(verifier.desktop, 'run', side_effect=self.cpu_verify), patch.object(verifier.desktop, 'native_save_relaunch', return_value={'exact_complete_restore': True}):
            verifier.verify(self.package, self.output, self.report)
        self.assertTrue(self.report['passed'])
        self.assertEqual(self.report['build_id'], 'current')
        self.assertEqual(set(self.report['coverage'].values()), {'passed'})


if __name__ == '__main__':
    unittest.main()
