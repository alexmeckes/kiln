#!/usr/bin/env python3
"""Negative controls for paired native profiling evidence; no builds or devices."""
import copy
import importlib.util
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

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

    def test_changed_scenario_file_or_measurement_contract_is_rejected(self):
        candidate = copy.deepcopy(self.result)
        candidate['identity']['scenario_document'] = {'path': 'mission.json', 'revision': 'other'}
        with self.assertRaisesRegex(ValueError, 'Scenario document'):
            comparison.equivalent(self.result, candidate)
        candidate = copy.deepcopy(self.result)
        candidate['measurement_contract'] = {'percentile': 'other'}
        with self.assertRaisesRegex(ValueError, 'Profiler contract'):
            comparison.equivalent(self.result, candidate)

    def test_timing_reports_require_equal_sample_counts_and_finite_values(self):
        timings = {key: {'count': 4, 'median_ms': 1.0, 'p95_ms': 2.0}
                   for key in comparison.TIMING_METRICS}
        baseline = {'timings': timings}
        self.assertEqual(set(comparison.compare_timings(baseline, baseline)), set(timings))
        candidate = copy.deepcopy(baseline)
        for key, invalid in [('count', 2), ('median_ms', float('nan')), ('p95_ms', -1.0)]:
            with self.subTest(key=key), patch.dict(candidate['timings']['tick.total'], {key: invalid}):
                with self.assertRaises(ValueError):
                    comparison.compare_timings(baseline, candidate)
        timings['world_validation.model'] = timings['tick.total']
        with self.assertRaisesRegex(ValueError, 'world_validation.model'):
            comparison.compare_timings(baseline, candidate)

    def test_release_comparison_still_checks_inputs_schedule_and_complete_reference(self):
        candidate = copy.deepcopy(self.result)
        candidate['identity'].update(application_identity='new', catalog_digest='new')
        comparison.equivalent(self.result, candidate, identity_fields=comparison.WORKLOAD_FIELDS)
        for key in ('source', 'request_digest', 'input_digest', 'schedule', 'workload', 'reference'):
            changed = copy.deepcopy(candidate)
            (changed if key in changed else changed['identity'])[key] = 'changed'
            with self.subTest(field=key), self.assertRaises(ValueError):
                comparison.equivalent(self.result, changed, identity_fields=comparison.WORKLOAD_FIELDS)


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.binaries = {}
        self.hashes = {}
        self.records = {}
        self.catalogs = {}
        for side, letter in [('baseline', 'a'), ('candidate', 'b')]:
            binary = Path(directory.name) / side / 'engine_project'
            binary.parent.mkdir()
            self.binaries[side] = binary
            self.hashes[side] = letter * 64
            self.records[side] = {
                'format_version': 2, 'profile': 'release', 'application': 'Example',
                'build_id': letter * 64, 'identities': {'simulation': letter * 64},
                'payloads': {'native': letter * 64}, 'profile_overrides': {},
            }
            self.catalogs[side] = {'application_identity': letter * 64,
                                   'systems': ['movement', 'physics'], 'tick_hz': 60}

    def check(self):
        for side, binary in self.binaries.items():
            (binary.parent / 'provenance.json').write_text(json.dumps(self.records[side]))

        def schema(command, timeout):
            side = Path(command[0]).parent.name
            return json.dumps({'ok': True, 'result': {'runtime_catalog': self.catalogs[side]}})

        with patch.object(comparison.subprocess, 'check_output', side_effect=schema):
            return comparison.check_releases(self.binaries, self.hashes)

    def test_only_the_pinned_simulation_can_differ_in_catalogs(self):
        self.check()
        for key, value in [('application_identity', 'a' * 64), ('tick_hz', 30),
                           ('systems', ['physics', 'movement'])]:
            with self.subTest(key=key), patch.dict(self.catalogs['candidate'], {key: value}):
                with self.assertRaises(ValueError):
                    self.check()

    def test_invalid_or_mismatched_builds_are_rejected(self):
        for key, value in [('format_version', 1), ('profile', 'dev'), ('application', 'Other'),
                           ('profile_overrides', {'opt-level': 1}), ('native_capture', True),
                           ('build_id', 'invalid'), ('payloads', {'native': 'stale'})]:
            with self.subTest(key=key), patch.dict(self.records['candidate'], {key: value}):
                with self.assertRaises(ValueError):
                    self.check()
        self.hashes['candidate'] = self.hashes['baseline']
        self.records['candidate']['payloads']['native'] = self.hashes['baseline']
        with self.assertRaisesRegex(ValueError, 'distinct'):
            self.check()

    def test_profile_must_be_the_direct_release_with_full_validation(self):
        release = self.check()['candidate']
        sample = {
            'identity': {'application_identity': release['simulation'], 'catalog_digest': 'c' * 64,
                         'build': {'kind': 'direct_application'}},
            'validation_policy': {'policy': 'full', 'partial_steps': 0},
        }
        comparison.check_release_sample(sample, release)
        for field, key, value in [('identity', 'application_identity', 'a' * 64),
                                  ('identity', 'build', {'kind': 'project'}),
                                  ('identity', 'catalog_digest', ''),
                                  ('validation_policy', 'policy', 'periodic'),
                                  ('validation_policy', 'partial_steps', 1)]:
            with self.subTest(key=key), patch.dict(sample[field], {key: value}):
                with self.assertRaises(ValueError):
                    comparison.check_release_sample(sample, release)


if __name__ == '__main__':
    unittest.main()
