#!/usr/bin/env python3
"""Bounds, pinning and failed-save checks for the native-first verification gate."""
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('native_gate', Path(__file__).with_name('verify-native-feedback.py'))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


class NativeGateTests(unittest.TestCase):
    def test_notice_is_visible_before_the_next_case_or_batch_exit(self):
        import contextlib
        import io
        import threading
        from verification_case_progress import watch_cases
        delivered = threading.Event()

        class Sink(io.StringIO):
            def flush(self):
                delivered.set()

        cases = [{'id': str(i), 'scenario': {}} for i in range(2)]
        paths = {'0': 'first.json', '1': 'second.json'}
        sink = Sink()
        with contextlib.redirect_stderr(sink):
            with watch_cases(cases, paths, 'engine', Path.cwd(), 60) as env:
                root = Path(env['ENGINE_VERIFY_CASE_PROGRESS_DIR'])
                first = root / 'first.partial'
                first.write_text(json.dumps({'id': '0', 'outcome': 'passed'}))
                first.rename(root / '0.json')
                self.assertTrue(delivered.wait(5), 'No progress while the worker is still active')
                row = json.loads(sink.getvalue())
                self.assertEqual(row['scenario'], 'first.json')
                self.assertTrue(row['provisional'])
            self.assertFalse(root.exists())

    def test_live_notice_matches_final_assertion_after_compact_reordering(self):
        from verification_case_progress import case_event, encoded_notice
        with tempfile.TemporaryDirectory() as temporary:
            project = Path(temporary).resolve()
            (project / 'launch.json').touch()
            assertion = self.assertion()
            full = {'passed': False, 'assertions': [{'passed': True}, assertion]}
            expected = self.failed_case(full).diagnostics[0]
            row = {'id': '0', 'outcome': 'failed', 'result': {
                'passed': False, 'assertions': [dict(assertion, index=1)]}}
            event = case_event(row, {'id': '0', 'scenario': {}}, {'0': 'launch.json'},
                               'engine', project, 1800)
            self.assertEqual(event['cause']['assertion_index'], expected['assertion_index'])
            self.assertEqual(event['cause']['expected'], expected['expected'])
            self.assertEqual(event['cause']['actual'], expected['actual'])
            self.assertEqual(event['rerun'][5], str(project / 'launch.json'))
            self.assertTrue(event['provisional'])
            event['cause']['message'] = '界' * 8000
            self.assertLessEqual(len(encoded_notice(event).encode()), 8192)

    def test_live_rerun_deadline_follows_the_pinned_scenario_ticks(self):
        from verification_case_progress import case_event
        with tempfile.TemporaryDirectory() as temporary:
            project = Path(temporary).resolve()
            (project / 'long.json').touch()
            row = {'id': '0', 'outcome': 'failed', 'result': {'passed': False}}
            event = case_event(row, {'id': '0', 'scenario': {'ticks': 10000}}, {'0': 'long.json'},
                               'engine', project, 1800)
            self.assertEqual(event['rerun'][-2:], ['--timeout-ms', '250000'])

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

    def test_exact_replay_fault_preserves_boundary_tick_and_hashes(self):
        fault = {'code': 'playtest_divergence', 'input_boundary': 9, 'tick': 3,
                 'expected': 'A' * 64, 'actual': 'b' * 64}
        error = self.failed_case({'passed': False, 'fault': fault, 'assertions': [self.assertion()]})
        cause, = error.diagnostics
        self.assertEqual(cause['runtime'], 'native')
        self.assertEqual({k: cause[k] for k in fault}, fault)
        for invalid in [{'tick': True}, {'input_boundary': 3601}, {'expected': 'bad'}, {'actual': fault['expected']}]:
            error = self.failed_case({'passed': False, 'fault': {**fault, **invalid}})
            self.assertEqual(error.diagnostics[0]['code'], 'scenario_runtime_fault')

    def ui_observation(self, **changes):
        return {'index': 4, 'at': 12, 'tick': 3, 'passed': False,
                'layout': {'viewport': [390, 844], 'elements': {'large': 'x' * 300000}},
                'assertions': [self.assertion(path='/elements/button/text/plain_text',
                                               expected='Ready', actual='Wait')], **changes}

    def test_live_ui_keeps_observation_address_and_paused_boundary(self):
        rows = [self.ui_observation(), self.ui_observation(index=1, at=15)]
        error = self.failed_case({'passed': False, 'assertions': [], 'ui_observations': rows})
        self.assertEqual(len(error.diagnostics), 2)
        for cause, index, boundary in zip(error.diagnostics, [4, 1], [12, 15]):
            self.assertEqual(cause['code'], 'scenario_ui_assertion_failed')
            self.assertEqual(cause['observation_index'], index)
            self.assertEqual(cause['input_boundary'], boundary)
            self.assertEqual(cause['tick'], 3)
            self.assertEqual(cause['viewport'], [390, 844])
            self.assertEqual(cause['run'], 'original')
            self.assertEqual(cause['path'], '/elements/button/text/plain_text')
            self.assertEqual(cause['expected']['value'], 'Ready')
            self.assertEqual(cause['actual']['value'], 'Wait')
            self.assertNotIn('layout', cause)
        self.assertLess(len(json.dumps(error.diagnostics)), 3000)

    def test_restored_ui_failure_is_distinct_from_original(self):
        error = self.failed_case({'passed': False, 'assertions': [],
            'ui_observations': [self.ui_observation(passed=True, assertions=[])],
            'continuation': {'passed': False, 'restored_ui_observations': [self.ui_observation()],
                             'ui_observations_match': False}}, checkpoint=12)
        cause = error.diagnostics[0]
        self.assertEqual(cause['code'], 'scenario_ui_assertion_failed')
        self.assertEqual(cause['run'], 'restored')
        self.assertEqual(cause['input_boundary'], 12)
        self.assertEqual([c['code'] for c in error.diagnostics[1:]],
                         ['scenario_ui_continuation_mismatch', 'scenario_continuation_failed'])

    def test_missing_ui_and_restore_mismatch_do_not_invent_assertion_values(self):
        error = self.failed_case({'passed': False, 'assertions': [],
            'ui_observation_summary': {'missing': 2},
            'continuation': {'passed': False, 'ui_observations_match': False,
                             'restored_ui_observation_summary': {'missing': 1}}}, checkpoint=0)
        original, restored = error.diagnostics[:2]
        self.assertEqual(original['code'], 'scenario_ui_observation_missing')
        self.assertEqual(original['missing_count'], 2)
        self.assertEqual(restored['missing_count'], 1)
        self.assertEqual(restored['run'], 'restored')
        self.assertNotIn('input_boundary', original)
        self.assertNotIn('actual', original)

    def test_observed_ui_failure_survives_later_fault_but_endpoint_does_not(self):
        error = self.failed_case({'passed': False, 'fault': 'late fault',
                                 'assertions': [self.assertion()],
                                 'ui_observations': [self.ui_observation()]})
        self.assertEqual([c['code'] for c in error.diagnostics],
                         ['scenario_runtime_fault', 'scenario_ui_assertion_failed'])

    def test_malformed_ui_metadata_falls_back_without_invented_context(self):
        for change in [{'index': True}, {'index': 16}, {'at': -1}, {'tick': 2 ** 53},
                       {'layout': {'viewport': [True, 844]}}, {'layout': {'viewport': [0, 844]}},
                       {'layout': {'viewport': [390, float('inf')]}}, {'layout': None}]:
            with self.subTest(change=change):
                error = self.failed_case({'passed': False, 'ui_observations': [self.ui_observation(**change)]})
                self.assertEqual(error.diagnostics[0]['code'], 'scenario_result_failed')

    def test_ui_shares_the_eight_cause_budget_with_endpoint_assertions(self):
        error = self.failed_case({'passed': False, 'assertions': [self.assertion()] * 7,
            'ui_observations': [self.ui_observation()],
            'continuation': {'passed': False, 'restored_ui_observations': [self.ui_observation()]}})
        self.assertEqual(len(error.diagnostics), 8)
        self.assertEqual(error.diagnostics[-1]['run'], 'original')
        self.assertTrue(error.diagnostics_truncated)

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

    def test_continuation_difference_is_diagnostic_not_a_new_verdict(self):
        for restored, expected_status in [({'coins': 2}, 'different'), ({'coins': 1}, 'no_difference')]:
            error = self.failed_case({'passed': False, 'snapshot': {'coins': 1},
                'continuation': {'passed': False, 'restored_snapshot': restored}}, checkpoint=0)
            cause = error.diagnostics[0]
            self.assertEqual(cause['code'], 'scenario_continuation_failed')
            self.assertEqual(cause['difference']['status'], expected_status)
            self.assertEqual('final snapshots match' in cause['message'], expected_status == 'no_difference')
            if expected_status == 'different':
                self.assertEqual(cause['difference']['path'], '/coins')
                self.assertEqual(cause['difference']['expected']['value'], 1)
                self.assertEqual(cause['difference']['actual']['value'], 2)

    def test_continuation_comparison_limit_does_not_hide_failure(self):
        snapshot = {'values': list(range(10001))}
        error = self.failed_case({'passed': False, 'snapshot': snapshot,
            'continuation': {'passed': False, 'restored_snapshot': snapshot}}, checkpoint=0)
        self.assertEqual(error.diagnostics[0]['difference']['status'], 'limit_reached')

    def test_diagnostics_past_the_cause_limit_do_not_compare_snapshots(self):
        with patch('verification_diagnostics.continuation_difference', side_effect=AssertionError('unneeded comparison')):
            error = self.failed_case({'passed': False, 'assertions': [self.assertion()] * 8,
                'snapshot': {}, 'continuation': {'passed': False, 'restored_snapshot': {}}}, checkpoint=0)
        self.assertEqual(len(error.diagnostics), 8)
        self.assertTrue(error.diagnostics_truncated)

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

    def test_deadline_follows_batch_ticks_within_timeout(self):
        table = {(3593, 1800): 120000, (4800, 1800): 120000, (66921, 120): 120000, (66921, 60): 60000,
                 (10, 1): 1000, (4801, 1800): 120025, (17737, 14400): 443425, (66921, 1800): 1673025,
                 (66921, 14400): 1673025, (66921, 600): 600000, (72000, 14400): 1800000,
                 (100000, 14400): 1800000}
        for (ticks, timeout), expected in table.items():
            with self.subTest(ticks=ticks, timeout=timeout):
                self.assertEqual(gate.deadline_ms(ticks, timeout), expected)
        self.assertEqual(gate.BATCH_TICKS, 72000)
        self.assertEqual(gate.MAX_DEADLINE_MS, 1800000)

    def test_batches_preserve_order_and_case_and_time_bounds(self):
        def ids(ticks):
            cases = [{'id': str(i), 'scenario': {'ticks': n}} for i, n in enumerate(ticks)]
            return [[c['id'] for c in g] for g in gate.batches(cases)]
        cases = [{'id': str(i), 'scenario': {'ticks': 0}} for i in range(128)]
        groups = list(gate.batches(cases))
        self.assertEqual([len(g) for g in groups], [50, 50, 28])
        self.assertEqual(ids([60000, 40000, 1, 100000]), [['0'], ['1', '2'], ['3']])
        self.assertEqual(ids([72000, 1]), [['0'], ['1']])
        self.assertEqual(ids([71999, 1]), [['0', '1']])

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
