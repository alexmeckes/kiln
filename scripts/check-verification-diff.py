#!/usr/bin/env python3
"""Recorded JSON comparison controls; no runtime, compiler or browser required."""
import copy
from pathlib import Path
import runpy
import unittest

from verification_diagnostics import (
    MAX_DIFF_NODES, checked_difference, continuation_difference, first_difference,
)


class DifferenceTests(unittest.TestCase):
    def test_json_numeric_equivalence_does_not_equate_booleans(self):
        for left, right in [(0, -0.0), (1, 1.0), ({'x': [1, None]}, {'x': [1.0, None]})]:
            self.assertEqual(first_difference(left, right)['status'], 'no_difference')
        for left, right in [(True, 1), (False, 0), (1, 1.0000001), ('1', 1)]:
            difference = first_difference(left, right)
            self.assertEqual(difference['status'], 'different')
            self.assertEqual(difference['path'], '')

    def test_workshop_ui_digests_across_evidence_routes(self):
        checker = Path(__file__).with_name('check-workshop-wasm-physics.py')
        digest = runpy.run_path(str(checker))['state_digest']
        def observation(alpha):
            return [{'assertions': [{'expected': [0, 0.25, 0.75, alpha]}]}]

        self.assertEqual(digest(observation(1)), digest(observation(1.0)))
        self.assertEqual(digest([-0.0]), digest([0]))
        for left, right in [(True, 1), ('1', 1), (1.0000000000000002, 1),
                            (2**53 + 1, float(2**53)), ([0, 1], [1, 0]), ({}, {'x': None})]:
            self.assertNotEqual(digest(left), digest(right))
        for value in (float('inf'), float('-inf'), float('nan')):
            with self.assertRaises(ValueError):
                digest(value)

    def test_missing_null_escaped_keys_and_array_order(self):
        difference = first_difference({'a~/b': None}, {})
        self.assertEqual(difference['path'], '/a~0~1b')
        self.assertEqual(difference['expected']['type'], 'null')
        self.assertEqual(difference['actual'], {'exists': False})
        self.assertEqual(first_difference({'': 1}, {'': 2})['path'], '/')
        self.assertEqual(first_difference([1], [1, None])['path'], '/1')
        actual = list(range(12))
        actual[2] = actual[10] = -1
        self.assertEqual(first_difference(list(range(12)), actual)['path'], '/2')
        self.assertEqual(first_difference({'z': 1, 'a': 1}, {'a': 2, 'z': 2})['path'], '/a')

    def test_clipped_paths_still_report_correct_values(self):
        key = '~/' * 2000
        difference = first_difference({key: 'a' * 10000}, {key: 'b' * 10000})
        self.assertEqual(len(difference['path']), 1024)
        self.assertTrue(difference['path_truncated'])
        self.assertEqual(difference['expected']['value'], 'a' * 256)
        self.assertTrue(difference['expected']['truncated'])
        self.assertEqual(difference['actual']['value'], 'b' * 256)

    def test_bounds_cover_nodes_depth_keys_and_key_characters(self):
        values = list(range(MAX_DIFF_NODES + 1))
        difference = first_difference(values, values[:])
        self.assertEqual(difference['status'], 'limit_reached')
        self.assertEqual(difference['reason'], 'nodes')
        self.assertEqual(difference['visited_nodes'], MAX_DIFF_NODES)
        nested = 1
        for _ in range(66):
            nested = {'x': nested}
        self.assertEqual(first_difference(nested, copy.deepcopy(nested))['reason'], 'depth')
        wide = {str(i): i for i in range(6000)}
        self.assertEqual(first_difference(wide, wide.copy())['reason'], 'keys')
        long_key = {'x' * (600 * 1024): 1}
        self.assertEqual(first_difference(long_key, long_key.copy())['reason'], 'keys')

    def test_early_difference_in_large_array_does_not_scan_the_rest(self):
        expected = list(range(MAX_DIFF_NODES + 1))
        actual = expected[:]
        actual[0] = -1
        difference = first_difference(expected, actual)
        self.assertEqual(difference['status'], 'different')
        self.assertEqual(difference['visited_nodes'], 2)

    def test_restored_ui_selects_input_boundaries_and_preserves_authored_order(self):
        rows = [{'index': i, 'at': at, 'tick': 3, 'layout': {'width': 10}}
                for i, at in enumerate([15, 2, 12, 8])]
        restored = copy.deepcopy([rows[0], rows[2]])
        restored[1]['layout']['width'] = 11
        result = {'ui_observations': rows}
        continuation = {'checkpoint_at': 12, 'restored_ui_observations': restored}
        before = copy.deepcopy((result, continuation))
        difference = continuation_difference(result, continuation, 'ui_observations')
        self.assertEqual(difference['path'], '/1/layout/width')
        self.assertEqual(difference['expected']['value'], 10)
        self.assertEqual(difference['actual']['value'], 11)
        self.assertEqual((result, continuation), before)
        self.assertEqual(checked_difference(difference), difference)

    def test_unavailable_evidence_and_faults_do_not_become_comparisons(self):
        self.assertEqual(continuation_difference({}, None, 'snapshot')['status'], 'unavailable')
        difference = continuation_difference({'snapshot': {}}, {'restored_snapshot': {}, 'fault': 'fault'}, 'snapshot')
        self.assertEqual(difference['reason'], 'faulted_run')
        for checkpoint in [None, True, -1, 100001]:
            difference = continuation_difference({'ui_observations': []},
                {'restored_ui_observations': [], 'checkpoint_at': checkpoint}, 'ui_observations')
            self.assertEqual(difference['status'], 'unavailable')

    def test_invalid_child_comparison_context_is_rejected(self):
        base = {'comparison': 'snapshot', **first_difference({'x': 1}, {'x': 2})}
        self.assertEqual(checked_difference(base), base)
        for changes in [{'status': 'passed'}, {'visited_nodes': True}, {'visited_nodes': MAX_DIFF_NODES + 1},
                        {'actual': {'exists': True, 'type': 'number', 'value': True}},
                        {'comparison': 'save-payload'}, {'path': []}]:
            self.assertIsNone(checked_difference({**base, **changes}))
        self.assertIsNone(checked_difference({'comparison': 'snapshot', 'status': 'unavailable', 'reason': 'success'}))


if __name__ == '__main__':
    unittest.main()
