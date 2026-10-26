#!/usr/bin/env python3
"""Check warm-loop measurement admission; no compiler or devices."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('measurement', Path(__file__).with_name('check-verification-loop.py'))
measurement = importlib.util.module_from_spec(spec)
spec.loader.exec_module(measurement)


class MeasurementTests(unittest.TestCase):
    def run_measurement(self, root, name, fault=None, baseline=None):
        output = root / name

        def run(command, _timeout, **_options):
            directory = Path(command[command.index('--output') + 1])
            directory.mkdir()
            coverage = dict.fromkeys(['development_build', 'project_diagnostics', 'declared_tests',
                                      'authored_ui', 'simulation_parity_and_saves', 'final_freshness'], 'passed')
            if fault == 'missing_coverage':
                coverage['simulation_parity_and_saves'] = 'skipped'
            evidence = {'passed': fault != 'failed', 'mode': 'iteration', 'full_acceptance': False,
                        'target': 'macos' if fault == 'wrong_target' else 'web',
                        'coverage': coverage, 'build_work': {'build_reused': fault != 'rebuild'},
                        'tests': {'cargo': {'messages': {'compiled_artifacts': int(fault == 'compile_tests')}},
                                  'timings_seconds': {'rust': 0.1, 'scenarios': 0.1}},
                        'suite_id': 'suite', 'development_build_id': 'build',
                        'stages': [{'stage': 'test', 'seconds': 0.2}]}
            sources = {'scene.json': 'before'}
            if fault == 'baseline_source' or (fault == 'source_change' and directory.name == 'run-2'):
                sources['scene.json'] = 'after'
            (directory / 'report.json').write_text(json.dumps(evidence))
            (directory / 'source-guard.json').write_text(json.dumps(sources))
            return subprocess.CompletedProcess(command, int(fault == 'nonzero'))

        arguments = ['measure', '--project', str(root / 'project'), '--output', str(output)]
        if baseline:
            arguments.extend(['--baseline', str(baseline)])
        with patch.object(sys, 'argv', arguments), patch.object(measurement.owned, 'run_owned', run), contextlib.redirect_stdout(io.StringIO()):
            code = measurement.main()
        return code, json.loads((output / 'report.json').read_text())

    def test_samples_require_passing_complete_warm_evidence(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'project').mkdir()
            code, report = self.run_measurement(root, 'baseline')
            self.assertEqual(code, 0)
            self.assertTrue(report['passed'])
            self.assertEqual(len(report['samples']), 3)
            self.assertEqual(report['stage_medians_seconds']['test'], 0.2)
            for fault in ['failed', 'missing_coverage', 'wrong_target', 'rebuild', 'compile_tests', 'source_change', 'nonzero']:
                with self.subTest(fault=fault):
                    code, report = self.run_measurement(root, fault, fault)
                    self.assertEqual(code, 1)
                    self.assertFalse(report['passed'])
                    self.assertNotIn('comparison', report)

    def test_comparison_requires_the_same_authored_fixture(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'project').mkdir()
            self.run_measurement(root, 'baseline')
            baseline = root / 'baseline/report.json'
            code, report = self.run_measurement(root, 'same', baseline=baseline)
            self.assertEqual(code, 0)
            self.assertIn('performance_improved', report['comparison'])
            code, report = self.run_measurement(root, 'different', 'baseline_source', baseline)
            self.assertEqual(code, 1)
            self.assertIn('Baseline sources differs', report['error'])


if __name__ == '__main__':
    unittest.main()
