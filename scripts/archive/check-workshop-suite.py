#!/usr/bin/env python3
"""CPU-only negative controls for growing Workshop verification suites."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('native_authoring', ROOT / 'scripts/check-native-authoring.py')
native = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native)


class WorkshopSuiteTests(unittest.TestCase):
    def test_required_cases_cannot_disappear_or_repeat(self):
        paths = sorted(native.WORKSHOP_CASES)
        native.require_workshop_suite(paths)
        for missing in paths:
            with self.subTest(missing=missing), self.assertRaises(AssertionError):
                native.require_workshop_suite([path for path in paths if path != missing])
        with self.assertRaises(AssertionError):
            native.require_workshop_suite(paths + [paths[0]])

    def test_added_case_requires_complete_native_and_wasm_evidence(self):
        paths = sorted(native.WORKSHOP_CASES) + ['tests/next-interaction.scenario.json']
        summary = dict(passed=True, mode='iteration', target='web', full_acceptance=False,
                       coverage={key: 'passed' for key in (
                           'development_build', 'project_diagnostics', 'declared_tests',
                           'authored_ui', 'simulation_parity_and_saves', 'final_freshness')})
        detail = dict(summary, scenario_count=len(paths), suite_id='suite', development_build_id='build',
                      tests=dict(rust_tests='passed', scenarios=[dict(path=path, passed=True) for path in paths]))
        simulation = dict(passed=True, case_count=len(paths), suite_id='suite', build_id='build', cases=[
            dict(path=path, passed=True, exact_native_wasm=True, native_save_continuation=True,
                 wasm_save_continuation=True, native_save_loaded_in_wasm=True) for path in paths])
        with tempfile.TemporaryDirectory(prefix='workshop-suite-') as temporary:
            output = Path(temporary)
            directory = output / 'iteration'
            (directory / 'simulation').mkdir(parents=True)
            summary['report'] = str(directory / 'report.json')
            (directory / 'discovery.json').write_text(json.dumps({'result': {'manifest': {'tests': paths}}}))
            (directory / 'report.json').write_text(json.dumps(detail))
            report = directory / 'simulation/report.json'
            report.write_text(json.dumps(simulation))
            native.validate_iteration(output, summary)
            simulation['cases'].pop()
            report.write_text(json.dumps(simulation))
            with self.assertRaises(AssertionError):
                native.validate_iteration(output, summary)
            simulation['cases'].append(dict(path=paths[-1], passed=True, exact_native_wasm=True,
                                           native_save_continuation=True, wasm_save_continuation=True,
                                           native_save_loaded_in_wasm=False))
            report.write_text(json.dumps(simulation))
            with self.assertRaises(AssertionError):
                native.validate_iteration(output, summary)


if __name__ == '__main__':
    unittest.main()
