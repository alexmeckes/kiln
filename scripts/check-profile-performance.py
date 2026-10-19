#!/usr/bin/env python3
"""Negative controls for paired native profiling evidence; no builds or devices."""
import copy
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('comparison', Path(__file__).with_name('compare-profile-performance.py'))
comparison = importlib.util.module_from_spec(spec)
spec.loader.exec_module(comparison)


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        self.result = {
            'passed': True,
            'validation': dict.fromkeys(('exact_snapshot_replay', 'scenario_assertions', 'clock_valid',
                                         'provenance_unchanged'), True),
            'identity': dict.fromkeys(('source', 'catalog_digest', 'application_identity', 'request_digest',
                                      'input_digest'), 'same'),
            'workload': {'ticks': 480}, 'schedule': ['movement', 'physics'],
            'reference': {'snapshot_digest': 'complete-state', 'state_hash': 'state', 'fault': None},
        }

    def test_identical_complete_evidence_passes(self):
        comparison.equivalent(self.result, copy.deepcopy(self.result))

    def test_failed_or_missing_validation_is_rejected(self):
        for key in self.result['validation']:
            candidate = copy.deepcopy(self.result)
            candidate['validation'][key] = False
            with self.assertRaises(ValueError):
                comparison.equivalent(self.result, candidate)
        candidate['validation'] = {}
        with self.assertRaises(ValueError):
            comparison.equivalent(self.result, candidate)

    def test_changed_identity_is_rejected(self):
        for key in self.result['identity']:
            candidate = copy.deepcopy(self.result)
            candidate['identity'][key] = 'different'
            with self.assertRaises(ValueError):
                comparison.equivalent(self.result, candidate)

    def test_matching_short_hash_does_not_override_complete_reference(self):
        candidate = copy.deepcopy(self.result)
        candidate['reference']['snapshot_digest'] = 'different-complete-state'
        with self.assertRaises(ValueError):
            comparison.equivalent(self.result, candidate)


if __name__ == '__main__':
    unittest.main()
