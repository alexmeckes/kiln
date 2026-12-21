#!/usr/bin/env python3
"""Check runtime Focus HUD assertions before Wasm, then exact paired iteration.

Reuses every declared UI-observation scenario in the owned Workshop fixture,
including the seven Focus cases and interactive panel. Native
feedback runs with an absent wasm-bindgen and preserves selected publications.
Wrong text, missing entities and wrong geometry must fail in full and compact
responses. Final iteration covers the complete declared suite and exact live UI
and save continuation. No game, GPU, browser or device evidence is created.
"""

import argparse
import copy
import importlib.util
import json
from pathlib import Path
import signal
import re
import statistics
import time

from build_storage import finish_proof, require_build_space
from verification_diagnostics import scenario_failure_causes

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('native_ui_layout_proof', ROOT / 'scripts/check-native-ui-layout.py')
layout = importlib.util.module_from_spec(spec)
spec.loader.exec_module(layout)
native = layout.native
require, save, digest = native.require, native.save, native.digest
FOCUS = '/elements/' + native.FOCUS_TIMER


def summary(count):
    return {'requested': count, 'observed': count, 'passed': count, 'failed': 0, 'missing': 0}


def validate_compact(full, selected):
    require(selected['response']['mode'] == 'compact'
            and selected['response']['omitted_ui_assertions'] == 0,
            'Small fixture compact response omitted UI assertion evidence')
    omitted = selected['response']['omitted_state']
    require('ui_observations[].layout' in omitted
            and 'continuation.restored_ui_observations[].layout' in omitted,
            'Compact response did not disclose omitted live layouts')
    for original_owner, compact_owner, field in [
        (full, selected, 'ui_observations'),
        (full['continuation'], selected['continuation'], 'restored_ui_observations'),
    ]:
        originals, rows = original_owner[field], compact_owner[field]
        require(len(originals) == len(rows), 'Compact response omitted live UI rows')
        for original, row in zip(originals, rows):
            require(all(row[key] == original[key] for key in ('index', 'at', 'tick', 'passed'))
                    and 'layout' not in row, 'Compact live UI identity/verdict/layout selection changed')
            assertions = original['assertions']
            passed = sum(assertion['passed'] is True for assertion in assertions)
            require(row['assertion_summary'] == {'total': len(assertions), 'passed': passed,
                                                  'failed': len(assertions) - passed}
                    and row['omitted_assertions'] == 0
                    and len(row['assertions']) == len(assertions),
                    'Compact response lost live UI assertion counts')
            by_index = {assertion['index']: assertion for assertion in row['assertions']}
            require(set(by_index) == set(range(len(assertions))),
                    'Compact response lost live UI assertion identity')
            for index, expected in enumerate(assertions):
                actual = dict(by_index[index])
                del actual['index']
                require(actual == expected,
                        'Compact response changed small live UI actual/expected/operator details')


def validate_ui(request, result, *, compact=False, full=None):
    observations = request['ui_observations']
    restored = [(index, row) for index, row in enumerate(observations)
                if row['at'] >= request['checkpoint_at']]
    require(result['passed'] is True and result['continuation']['passed'] is True,
            'Scenario or continuation failed')
    require(result['ui_observation_summary'] == summary(len(observations)),
            'Missing or failed live UI observations')
    continuation = result['continuation']
    require(continuation['ui_observations_match'] is True
            and continuation['restored_ui_observation_summary'] == summary(len(restored)),
            'Missing or failed restored UI observations')
    if compact:
        require(full is not None, 'Full evidence is required to check compact selection')
        validate_compact(full, result)
        return
    rows = result['ui_observations']
    require(len(rows) == len(observations), 'Full response omitted observation rows')
    for index, (declared, actual) in enumerate(zip(observations, rows)):
        require(actual['index'] == index and actual['at'] == declared['at']
                and actual['layout']['viewport'] == declared['viewport']
                and actual['passed'] is True
                and len(actual['assertions']) == len(declared['assertions'])
                and all(item['passed'] is True for item in actual['assertions']),
                'Full response lost declared live UI evidence')
    require(continuation['restored_ui_observations'] == [rows[index] for index, _ in restored],
            'Restored live layouts/assertions differ from original continuation')


class Proof(native.Proof):
    def __init__(self, args):
        super().__init__(args)
        self.publications = layout.publication_bytes(self.project)
        manifest = self.project / 'engine.toml'
        # This fixed fixture uses one JSON-compatible array, as in check-change-suites.py.
        # Keep the proof runnable on system Python without a general TOML parser.
        declaration = re.search(r'(?m)^tests\s*=\s*(\[[^\n]*\])\s*$', manifest.read_text())
        require(declaration is not None, 'Review fixture parsing if its test declaration changes')
        paths = json.loads(declaration[1])
        native.require_workshop_suite(paths)
        # Follow the declared suite as it grows: panel assertions are just as
        # important as the original Focus HUD cases. Never infer coverage from
        # an old fixed scenario count or a filename prefix.
        selected = [(path, json.loads((self.project / path).read_text())) for path in paths]
        selected = [(path, request) for path, request in selected if request.get('ui_observations')]
        self.paths = [path for path, _ in selected]
        self.requests = [request for _, request in selected]
        self.original_tests = {path: (self.project / path).read_bytes() for path in self.paths}
        required_ui = {path for path in native.WORKSHOP_CASES
                       if '/focus-' in path or path.endswith('/interactive-panel.scenario.json')}
        require(required_ui.issubset(self.paths),
                'Every Focus and interactive-panel scenario must declare live UI assertions')
        self.report.update(format='engine-live-ui-feedback-v1', scope=__doc__,
                           script_sha256=digest(Path(__file__).read_bytes()),
                           inherited_helper_sha256=digest((ROOT / 'scripts/check-native-authoring.py').read_bytes()),
                           scenario_sha256={path: digest(data) for path, data in self.original_tests.items()},
                           selected_publication_bytes_before=self.publications)

    def call(self, label, arguments, *, failure=None, native=True):
        try:
            return super().call(label, arguments, failure=failure, native=native)
        finally:
            if native:
                require(layout.publication_bytes(self.project) == self.publications,
                        label + ': native operation changed selected publication bytes')

    def feedback(self, label, requests, *, expect_pass=True):
        """Use the owned process runner, allowing transport success with failed assertions."""
        path = self.output / (label + '-request.json')
        save(path, {'cases': [{'id': str(index), 'scenario': request}
                              for index, request in enumerate(requests)]})
        stdout_path, stderr_path = self.output / (label + '.json'), self.output / (label + '.stderr.log')
        with stdout_path.open('w') as stdout, stderr_path.open('w') as stderr:
            started = time.monotonic()
            result = native.owned.run_owned([self.engine, 'feedback', '--batch', '--project', self.project,
                                            '--request', path, '--timeout-ms', '120000'], self.args.timeout,
                                           env=self.environment, stdout=stdout, stderr=stderr)
            elapsed = time.monotonic() - started
        require(stdout_path.stat().st_size <= 32 * 1024 ** 2, 'Unexpectedly large feedback evidence')
        body = json.loads(stdout_path.read_text())
        require(body.get('ok') is True and (result.returncode == 0) == expect_pass,
                label + ': wrong CLI/transport verdict; inspect retained logs')
        value = body['result']
        require(value['passed'] == expect_pass and value['scope'] == 'native_feedback_batch'
                and value['acceptance'] is False and value['case_count'] == len(requests),
                label + ': wrong feedback verdict/scope')
        phases = []
        for line in stderr_path.read_text().splitlines():
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if isinstance(event, dict) and event.get('engine_progress'):
                phases.append(event.get('phase'))
        require('native_build' in phases and not {'wasm_build', 'package_bindgen', 'bindgen_and_staging'}.intersection(phases),
                label + ': native feedback built browser artifacts')
        require(native.selection(self.project) == self.selected
                and layout.publication_bytes(self.project) == self.publications,
                label + ': native feedback changed selected publications')
        rows = value['cases']
        require([row['id'] for row in rows] == [str(index) for index in range(len(requests))]
                and all(row['outcome'] == ('passed' if expect_pass else 'failed') for row in rows),
                label + ': feedback lost a case verdict')
        self.report['steps'].append({'label': label, 'seconds': elapsed, 'exit_code': result.returncode,
                                     'timings_ms': value['timings_ms'], 'phases': sorted(set(phases))})
        save(self.output / 'report.json', self.report)
        print(json.dumps({'phase': label, 'seconds': elapsed}), flush=True)
        return rows

    def controls(self):
        requests = []
        for name, assertion in [
            ('wrong-text', {'path': FOCUS + '/text/plain_text', 'op': 'eq', 'value': 'DELIBERATELY WRONG'}),
            ('missing-entity', {'path': '/elements/00000000-0000-4000-8000-000000000000', 'op': 'exists'}),
            ('wrong-geometry', {'path': FOCUS + '/clip/3', 'op': 'eq', 'value': 4000}),
        ]:
            request = copy.deepcopy(self.requests[0])
            # Keep the real simulation and checkpoint, then replace one declared expectation.
            request['ui_observations'] = [copy.deepcopy(request['ui_observations'][-1])]
            request['ui_observations'][0]['assertions'] = [assertion]
            requests.append((name, request))
        full = self.feedback('negative-full', [request for _, request in requests], expect_pass=False)
        compact_requests = [dict(copy.deepcopy(request), response={'mode': 'compact', 'paths': ['/tick']})
                            for _, request in requests]
        compact = self.feedback('negative-compact', compact_requests, expect_pass=False)
        for (name, _), original, selected in zip(requests, full, compact):
            left, right = original['result'], selected['result']
            require(left['passed'] is False and right['passed'] is False
                    and left['ui_observation_summary'] == right['ui_observation_summary']
                    and left['ui_observation_summary']['failed'] == 1
                    and left['ui_observation_summary']['missing'] == 0
                    and left['continuation']['passed'] == right['continuation']['passed'],
                    name + ': compact selection changed the failed live UI verdict')
            validate_compact(left, right)
            require(left['ui_observations'][0]['assertions'][0]['passed'] is False,
                    name + ': negative control did not fail its UI assertion')
            causes, truncated = scenario_failure_causes([original], {original['id']: name}, set())
            observation = left['ui_observations'][0]
            require(not truncated and any(
                cause['code'] == 'scenario_ui_assertion_failed' and cause['run'] == 'original'
                and cause['observation_index'] == observation['index']
                and cause['input_boundary'] == observation['at'] and cause['tick'] == observation['tick']
                and cause['viewport'] == observation['layout']['viewport']
                and cause['path'] == observation['assertions'][0]['path'] for cause in causes),
                name + ': failed live UI context was not preserved')
            self.report['controls'][name] = {'full_failed': True, 'compact_failed': True,
                                            'same_ui_summary': True, 'nonzero_exit': True,
                                            'structured_ui_failure': True}

    def measure(self):
        request = copy.deepcopy(self.requests[0])
        baseline = copy.deepcopy(request)
        del baseline['ui_observations']
        requests = [copy.deepcopy(item) for pair in [(baseline, request), (request, baseline), (baseline, request)]
                    for item in pair]
        rows = self.feedback('warm-overhead', requests)
        samples = []
        for index in range(0, len(rows), 2):
            pair = list(zip(requests[index:index + 2], rows[index:index + 2]))
            by_mode = {'ui' if 'ui_observations' in request else 'baseline': row for request, row in pair}
            left, right = by_mode['baseline']['result'], by_mode['ui']['result']
            require(left['state_hash'] == right['state_hash'] and left['snapshot'] == right['snapshot']
                    and left['continuation']['restored_snapshot'] == right['continuation']['restored_snapshot'],
                    'Opt-in UI queries changed complete state/save continuation')
            validate_ui(request, right)
            samples.append({'baseline_case_ms': by_mode['baseline']['elapsed_ms'],
                            'ui_case_ms': by_mode['ui']['elapsed_ms']})
        self.report['measurement'] = {'controlled_host': False, 'samples': samples,
                                      'baseline_median_ms': statistics.median(row['baseline_case_ms'] for row in samples),
                                      'ui_median_ms': statistics.median(row['ui_case_ms'] for row in samples),
                                      'scope': 'Warm worker case timings include complete scenario/save continuation; no isolated performance claim'}

    def restore(self):
        # This proof changes request copies only. Never overwrite concurrent source edits.
        require(self.source.read_bytes() == self.original_source and self.scene.read_bytes() == self.original_scene
                and all((self.project / path).read_bytes() == data for path, data in self.original_tests.items()),
                'Concurrent authored source change preserved')
        self.report['authored_bytes_restored'] = True

    def run(self):
        require_build_space(self.project)
        full = self.feedback('focus-full', self.requests)
        compact_requests = [dict(copy.deepcopy(request), response={'mode': 'compact', 'paths': ['/tick', '/fault']})
                            for request in self.requests]
        compact = self.feedback('focus-compact', compact_requests)
        for request, original, selected in zip(self.requests, full, compact):
            validate_ui(request, original['result'])
            validate_ui(request, selected['result'], compact=True, full=original['result'])
            require(original['result']['state_hash'] == selected['result']['state_hash'],
                    'Full/compact selection changed state hash')
        self.controls()
        self.measure()
        self.restore()
        self.report['selection_after_native'] = native.selection(self.project)
        self.report['selected_publication_bytes_after_native'] = layout.publication_bytes(self.project)
        verification = self.call('iteration', ['verify', '--mode', 'iteration', '--target', 'web',
                                               '--timeout', str(self.args.timeout),
                                               '--output', self.output / 'iteration'], native=False)
        self.report['iteration'] = verification
        self.report['iteration_detail'] = native.validate_iteration(self.output, verification)
        simulation = json.loads((self.output / 'iteration/simulation/report.json').read_text())
        cases = {case['path']: case for case in simulation['cases']}
        for path, request in zip(self.paths, self.requests):
            evidence = cases[path]['ui_observations']
            count = len(request['ui_observations'])
            resumed = sum(row['at'] >= request['checkpoint_at'] for row in request['ui_observations'])
            require(evidence['coverage'] == 'passed' and evidence['requested'] == count
                    and evidence['original'] == count
                    and all(evidence[key] == resumed for key in ('native_save_restored', 'wasm_save_restored',
                                                                  'native_save_loaded_in_wasm'))
                    and evidence['repeated_queries'] and evidence['read_only_queries'],
                    path + ': iteration omitted exact UI or restored continuation evidence')
        self.report['live_ui'] = {'cases': len(self.requests),
                                  'observations': sum(len(request['ui_observations']) for request in self.requests),
                                  'exact_native_wasm_and_restored': True}
        self.report['passed'] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--owned-project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--timeout', type=int, default=5400)
    parser.add_argument('--keep-build-cache', action='store_true', help='Retain only for an explicit immediate follow-up')
    args = parser.parse_args()
    require(args.timeout > 0, 'Command timeout must be positive')
    proof = Proof(args)

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Live UI feedback proof cancelled')

    signal.signal(signal.SIGTERM, interrupted)
    try:
        proof.run()
    except BaseException as error:
        proof.report.update(passed=False, error=str(error))
    finally:
        try:
            proof.restore()
        except BaseException as error:
            proof.report.update(passed=False, restore_failed=str(error))
        finally:
            # Shared run_owned stops/reaps each compiler and worker on every exit path.
            proof.report['cleanup'] = finish_proof(proof.project, keep_cache=args.keep_build_cache)
            if 'cleanup_failed' in proof.report['cleanup']:
                proof.report['passed'] = False
            save(proof.output / 'report.json', proof.report)
    print(json.dumps(proof.report))
    return 0 if proof.report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
