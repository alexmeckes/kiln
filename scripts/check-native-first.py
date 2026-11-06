#!/usr/bin/env python3
"""Bounds, pinning and failed-save checks for the native-first verification gate."""
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('native_gate', Path(__file__).with_name('verify-native-feedback.py'))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


class NativeGateTests(unittest.TestCase):
    def test_batches_preserve_order_and_both_existing_bounds(self):
        cases = [{'id': str(i), 'scenario': {'ticks': 0}} for i in range(128)]
        groups = list(gate.batches(cases))
        self.assertEqual([len(g) for g in groups], [50, 50, 28])
        cases = [{'id': str(i), 'scenario': {'ticks': n}} for i, n in enumerate([60000, 40000, 1, 100000])]
        self.assertEqual([[c['id'] for c in g] for g in gate.batches(cases)], [['0', '1'], ['2'], ['3']])

    def test_preparation_preserves_assertions_saves_and_checks_original_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            project = Path(temporary).resolve()
            path = project / 'case.json'
            original = {'path': 'scene.json', 'ticks': 5, 'checkpoint_at': 2,
                        'assertions': [{'path': '/tick', 'op': 'eq', 'value': 5}]}
            raw = json.dumps(original).encode()
            path.write_bytes(raw)
            suite = {'case_count': 1, 'cases': [{'path': 'case.json', 'revision': hashlib.sha256(raw).hexdigest()}]}
            cases, pins = gate.prepare(project, suite)
            self.assertEqual(cases[0]['scenario'], {**original, 'response': {'mode': 'compact'}})
            gate.recheck(project, pins)
            path.write_bytes(raw + b' ')
            with self.assertRaises(gate.InvalidFeedback):
                gate.prepare(project, suite)
            with self.assertRaises(gate.InvalidFeedback):
                gate.recheck(project, pins)

    def test_missing_and_out_of_tree_sources_fail_before_execution(self):
        with tempfile.TemporaryDirectory() as temporary:
            project = Path(temporary).resolve()
            for path in ['missing.json', '../outside.json', '/outside.json']:
                with self.subTest(path=path), self.assertRaises(gate.InvalidFeedback):
                    gate.prepare(project, {'case_count': 1, 'cases': [{'path': path, 'revision': 'x'}]})

    def test_all_cases_and_save_continuations_are_required(self):
        group = [{'id': '0', 'scenario': {'checkpoint_at': 1}}]
        value = {'scope': 'native_feedback_batch', 'acceptance': False, 'passed': True, 'case_count': 1,
                 'cases': [{'id': '0', 'outcome': 'passed', 'result': {'passed': True, 'continuation': {'passed': True}}}]}
        gate.check_result(value, group)
        for change in [dict(cases=[]), dict(acceptance=True), dict(passed=False),
                       dict(cases=[{'id': '0', 'outcome': 'passed', 'result': {'passed': True}}]),
                       dict(cases=[{'id': 'other', 'outcome': 'passed', 'result': {'passed': True}}])]:
            with self.subTest(change=change), self.assertRaises(gate.InvalidFeedback):
                gate.check_result({**value, **change}, group)

    def test_large_save_evidence_does_not_hide_the_failed_scenario(self):
        row = {'id': '0', 'outcome': 'failed', 'result': {'passed': False,
               'assertions': [{'path': '/tick', 'passed': False}],
               'continuation': {'passed': True, 'save': 'x' * 300000}}}
        summary = gate.summarize_case(row, 'tests/launch.json', 'batch-0.json')
        self.assertLess(len(json.dumps(summary)), 1000)
        self.assertFalse(summary['result']['passed'])
        self.assertTrue(summary['result']['continuation']['passed'])
        self.assertEqual(summary['evidence'], 'batch-0.json')
        value = {'scope': 'native_feedback_batch', 'acceptance': False, 'case_count': 1, 'cases': [row]}
        with self.assertRaisesRegex(gate.InvalidFeedback, 'tests/launch.json'):
            gate.check_result(value, [{'id': '0', 'scenario': {}}], {'0': 'tests/launch.json'})


if __name__ == '__main__':
    unittest.main()
