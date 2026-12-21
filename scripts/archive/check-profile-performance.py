#!/usr/bin/env python3
"""Negative controls for paired native profiling evidence; no builds or devices."""
import copy
import hashlib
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
        self.inputs = {}
        for side, letter in [('baseline', 'a'), ('candidate', 'b')]:
            binary = Path(directory.name) / side / 'engine_project'
            binary.parent.mkdir()
            self.binaries[side] = binary
            self.hashes[side] = letter * 64
            identities = dict.fromkeys(('simulation', 'authoring', 'presentation', 'editor',
                                        'native', 'wasm'), letter * 64)
            self.inputs[side] = {
                'format_version': 2, 'identities': identities, 'source_hash': letter * 64,
                'configuration': {
                    'profile': hashlib.sha256(b'"release"').hexdigest(), 'toolchain': 'e' * 64,
                    'environment/CARGO_BUILD_JOBS': letter * 64,
                    'environment/RUSTFLAGS': 'c' * 64,
                },
                'files': {'project/src/lib.rs': letter * 64,
                          'cargo_config/home/config.toml': 'd' * 64},
            }
            self.records[side] = {
                'format_version': 2, 'profile': 'release', 'application': 'Example',
                'identities': identities.copy(), 'source_hash': letter * 64,
                'payloads': {'native': letter * 64, 'wasm': 'f' * 64}, 'profile_overrides': {},
                'web_source_hash': '0' * 64,
            }
            self.publish(side)
            self.catalogs[side] = {'application_identity': letter * 64,
                                   'systems': ['movement', 'physics'], 'tick_hz': 60}

    def publish(self, side='candidate'):
        """Retain a complete input index and bind its bytes to the release ID."""
        record = self.records[side]
        raw = json.dumps(self.inputs[side]).encode()
        (self.binaries[side].parent / 'inputs.json').write_bytes(raw)
        record['input_hash'] = hashlib.sha256(raw).hexdigest()
        fields = {'inputs': record['input_hash'], 'native': record['payloads']['native'],
                  'source': record['source_hash']}
        if record.get('native_only'):
            fields['native_only'] = True
        else:
            fields.update(wasm=record['payloads']['wasm'], web=record['web_source_hash'])
        if record.get('native_capture'):
            fields['native_capture'] = True
        identity = json.dumps(fields, sort_keys=True, separators=(',', ':')).encode()
        record['build_id'] = hashlib.sha256(identity).hexdigest()

    def check(self, *, expect_schema=True):
        for side, binary in self.binaries.items():
            (binary.parent / 'provenance.json').write_text(json.dumps(self.records[side]))

        def schema(command, timeout):
            self.assertTrue(expect_schema, 'Invalid release reached executable invocation')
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

    def test_native_only_release_id_binds_payload_kind_and_capture(self):
        for side, record in self.records.items():
            record['native_only'] = True
            del record['payloads']['wasm']
            del record['web_source_hash']
            with self.assertRaisesRegex(ValueError, 'build ID'):
                self.check(expect_schema=False)
            self.publish(side)
            self.assertTrue(self.check()[side]['native_only'])
        for side in self.records:
            self.records[side]['native_capture'] = True
            self.publish(side)
        self.assertTrue(self.check()['candidate']['native_capture'])
        self.records['candidate']['native_capture'] = False
        with self.assertRaisesRegex(ValueError, 'build ID'):
            self.check(expect_schema=False)

    def test_native_only_requires_explicit_consistent_provenance(self):
        record = self.records['candidate']
        with patch.dict(record, native_only=True), self.assertRaisesRegex(ValueError, 'browser payloads'):
            self.check(expect_schema=False)
        with patch.dict(record, native_only='true'), self.assertRaisesRegex(ValueError, 'native_only'):
            self.check(expect_schema=False)
        del record['payloads']['wasm']
        with self.assertRaisesRegex(ValueError, 'wasm'):
            self.check(expect_schema=False)

    def test_invalid_or_mismatched_builds_are_rejected(self):
        for key, value in [('format_version', 1), ('profile', 'dev'), ('application', 'Other'),
                           ('profile_overrides', {'opt-level': 1}), ('native_capture', True),
                           ('build_id', 'invalid'), ('payloads', {'native': 'stale'})]:
            with self.subTest(key=key), patch.dict(self.records['candidate'], {key: value}):
                if key == 'native_capture':
                    self.publish()
                with self.assertRaises(ValueError):
                    self.check(expect_schema=False)
        self.hashes['candidate'] = self.hashes['baseline']
        self.records['candidate']['payloads']['native'] = self.hashes['baseline']
        self.publish()
        with self.assertRaisesRegex(ValueError, 'distinct'):
            self.check()

    def test_only_build_concurrency_and_source_files_may_vary(self):
        releases = self.check()
        self.assertNotEqual(releases['baseline']['source_hash'], releases['candidate']['source_hash'])
        for side in self.binaries:
            self.assertNotIn('environment/CARGO_BUILD_JOBS', releases[side]['configuration'])
            self.records[side]['native_capture'] = True
            self.publish(side)
        del self.inputs['candidate']['configuration']['environment/CARGO_BUILD_JOBS']
        self.publish()
        self.check()

    def test_changed_compiler_flags_target_or_cargo_config_stop_before_execution(self):
        for section, key in [('configuration', 'toolchain'), ('configuration', 'environment/RUSTFLAGS'),
                             ('configuration', 'native_arch'), ('configuration', 'future-setting'),
                             ('files', 'cargo_config/home/config.toml'),
                             ('files', 'cargo_config/ancestor-2/config')]:
            with self.subTest(key=key), patch.dict(self.inputs['candidate'][section], {key: '9' * 64}):
                self.publish()
                with self.assertRaisesRegex(ValueError, f'configuration differs: {key}'):
                    self.check(expect_schema=False)
        del self.inputs['candidate']['files']['cargo_config/home/config.toml']
        self.publish()
        with self.assertRaisesRegex(ValueError, 'cargo_config/home/config.toml'):
            self.check(expect_schema=False)

    def test_identical_wrong_profile_or_missing_toolchain_is_not_a_release(self):
        for key in ('profile', 'toolchain'):
            with self.subTest(key=key):
                for side in self.binaries:
                    config = self.inputs[side]['configuration']
                    if key == 'profile':
                        config[key] = hashlib.sha256(b'"dev"').hexdigest()
                    else:
                        config['profile'] = hashlib.sha256(b'"release"').hexdigest()
                        del config[key]
                    self.publish(side)
                with self.assertRaisesRegex(ValueError, 'toolchain and release profile'):
                    self.check(expect_schema=False)

    def test_missing_or_changed_index_is_rejected_before_execution(self):
        path = self.binaries['candidate'].parent / 'inputs.json'
        path.write_bytes(path.read_bytes() + b' ')
        with self.assertRaisesRegex(ValueError, 'input index'):
            self.check(expect_schema=False)
        self.records['candidate']['input_hash'] = comparison.digest(path)
        with self.assertRaisesRegex(ValueError, 'build ID'):
            self.check(expect_schema=False)
        path.unlink()
        with self.assertRaisesRegex(ValueError, 'inputs.json'):
            self.check(expect_schema=False)

    def test_source_and_all_input_identities_must_match_provenance(self):
        candidate = self.inputs['candidate']
        with patch.dict(candidate, {'source_hash': 'c' * 64}):
            self.publish()
            with self.assertRaisesRegex(ValueError, 'source'):
                self.check(expect_schema=False)
        for domain in list(candidate['identities']):
            with self.subTest(domain=domain), patch.dict(candidate['identities'], {domain: 'c' * 64}):
                self.publish()
                with self.assertRaisesRegex(ValueError, 'identities'):
                    self.check(expect_schema=False)
        del candidate['identities']['native']
        del self.records['candidate']['identities']['native']
        self.publish()
        with self.assertRaisesRegex(ValueError, 'incomplete'):
            self.check(expect_schema=False)

    def test_measurement_guard_rechecks_both_metadata_files(self):
        releases = self.check()
        comparison.check_metadata_unchanged(self.binaries, releases)
        for side, binary in self.binaries.items():
            for name in ('inputs.json', 'provenance.json'):
                with self.subTest(side=side, name=name):
                    path = binary.parent / name
                    raw = path.read_bytes()
                    path.write_bytes(raw + b'\n')
                    with self.assertRaisesRegex(ValueError, f'{side} {name} changed'):
                        comparison.check_metadata_unchanged(self.binaries, releases)
                    path.write_bytes(raw)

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
