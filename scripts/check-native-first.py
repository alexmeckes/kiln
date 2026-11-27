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
    def failed_case(self, result, *, error=None, checkpoint=None):
        row = {'id': '0', 'outcome': 'failed', 'result': result}
        if error is not None:
            row['error'] = error
        group = [{'id': '0', 'scenario': {'checkpoint_at': checkpoint}}]
        value = {'scope': 'native_feedback_batch', 'acceptance': False, 'passed': False,
                 'case_count': 1, 'cases': [row]}
        with self.assertRaises(gate.InvalidFeedback) as caught:
            gate.check_result(value, group, {'0': 'tests/reward.json'})
        return caught.exception

    def assertion(self, **changes):
        return {'path': '/resources/wallet/coins', 'op': 'eq', 'expected': 1,
                'actual': 0, 'actual_exists': True, 'passed': False, **changes}

    def test_assertions_keep_exact_values_operators_and_missing_members(self):
        assertions = [self.assertion(), self.assertion(path='', actual=None),
                      self.assertion(path='/a~1b', op='exists', expected=True,
                                     actual=None, actual_exists=False),
                      self.assertion(op='gte', expected='1.5e300', actual='1e300', numeric='big')]
        error = self.failed_case({'passed': False, 'assertions': assertions})
        self.assertEqual(len(error.diagnostics), 4)
        self.assertFalse(error.diagnostics_truncated)
        first, root, missing, big = error.diagnostics
        self.assertEqual(first['assertion_index'], 0)
        self.assertEqual(first['path'], '/resources/wallet/coins')
        self.assertEqual(first['expected']['value'], 1)
        self.assertEqual(first['actual']['value'], 0)
        self.assertEqual(root['path'], '')
        self.assertEqual(root['actual']['type'], 'null')
        self.assertEqual(missing['op'], 'exists')
        self.assertEqual(missing['actual'], {'exists': False})
        self.assertEqual(big['numeric'], 'big')
        self.assertEqual(big['expected']['value'], '1.5e300')
        self.assertIn('tests/reward.json', first['message'])

    def test_fault_does_not_report_faulted_assertions_as_independent_failures(self):
        error = self.failed_case({'passed': False, 'fault': 'system failed',
                                 'assertions': [self.assertion()]})
        self.assertEqual(len(error.diagnostics), 1)
        self.assertEqual(error.diagnostics[0]['code'], 'scenario_runtime_fault')
        self.assertIn('system failed', error.diagnostics[0]['message'])
        error = self.failed_case(None, error={'code': 'timeout', 'message': 'worker timeout'})
        self.assertEqual(error.diagnostics[0]['code'], 'scenario_execution_failed')

    def test_continuation_failure_and_missing_evidence_remain_failures(self):
        for continuation in [{'passed': False}, None]:
            result = {'passed': False, 'assertions': []}
            if continuation is not None:
                result['continuation'] = continuation
            error = self.failed_case(result, checkpoint=0)
            self.assertEqual(error.diagnostics[0]['code'], 'scenario_continuation_failed')

    def test_failure_details_are_bounded_without_copying_saves(self):
        assertions = [self.assertion(path='/' + 'x' * 3000, expected='x' * 10000,
                                     actual={'large': 'x' * 300000}) for _ in range(10)]
        error = self.failed_case({'passed': False, 'assertions': assertions,
                                 'continuation': {'passed': True, 'save': 'x' * 300000}})
        self.assertEqual(len(error.diagnostics), 8)
        self.assertTrue(error.diagnostics_truncated)
        cause = error.diagnostics[0]
        self.assertEqual(len(cause['path']), 1024)
        self.assertTrue(cause['path_truncated'])
        self.assertEqual(len(cause['expected']['value']), 256)
        self.assertTrue(cause['expected']['truncated'])
        self.assertEqual(cause['actual'], {'exists': True, 'type': 'object', 'size': 1, 'truncated': True})
        self.assertLess(len(json.dumps(error.diagnostics)), 40000)
        self.assertLess(len(str(error)), 2000)

    def test_diagnostic_limit_is_shared_across_cases(self):
        rows = [{'id': str(i), 'outcome': 'failed',
                 'result': {'passed': False, 'assertions': [self.assertion()]}} for i in range(10)]
        causes, truncated = gate.scenario_failure_causes(rows, {}, set())
        self.assertEqual([c['scenario'] for c in causes], [str(i) for i in range(8)])
        self.assertTrue(truncated)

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
            self.assertEqual(cases[0]['scenario'], {**original, 'response': {'mode': 'full'}})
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
