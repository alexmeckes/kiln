#!/usr/bin/env python3
"""Check native-only authoring on the existing Workshop Focus fixture.

--owned-project explicitly authorizes temporary edits and completed-proof cache
cleanup for this fixture. No game is scaffolded or copied. A fresh evidence
directory retains requests, responses, stderr, timings and the final complete
iteration verification. Native steps deliberately use an absent wasm-bindgen.
Shared-host timings are observations, not an isolated performance benchmark.
"""

import argparse
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import time
import uuid

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
SCENE = 'scenes/main.scene.json'
FOCUS_TIMER = '10000000-0000-4000-8000-000000000108'
DESCRIPTION = b'Widen the delivery gate for three seconds'
WORKSHOP_CASES = frozenset(f'tests/{name}.scenario.json' for name in (
    'launch', 'aim', 'idle', 'completion', 'focus-active', 'focus-expiry',
    'focus-held-cooldown', 'focus-rearm', 'focus-pause', 'focus-delivery',
    'focus-gamepad', 'interactive-panel', 'missed-delivery',
))
spec = importlib.util.spec_from_file_location('owned_process', ROOT / 'scripts/check-desktop-export.py')
owned = importlib.util.module_from_spec(spec)
spec.loader.exec_module(owned)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n', encoding='utf-8')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def require_workshop_suite(paths):
    """Require the fixture's regressions without rejecting new declared cases."""
    require(isinstance(paths, list) and all(isinstance(path, str) for path in paths),
            'Workshop suite must be a list of scenario paths')
    require(len(paths) == len(set(paths)), 'Workshop suite contains duplicate scenarios')
    require(WORKSHOP_CASES.issubset(paths),
            'Workshop suite omitted required cases: ' + ', '.join(sorted(WORKSHOP_CASES - set(paths))))


def selection(project):
    """Native work must preserve every selected profile and publication."""
    directory = project / '.engine'
    statuses = {path.name: digest(path.read_bytes()) for path in directory.glob('build-status*.json')}
    builds = directory / 'builds'
    return {'statuses': statuses, 'publications': sorted(path.name for path in builds.iterdir()) if builds.exists() else []}


def rename_request(observed, entity_id, expected, value, request_id):
    return {'protocol_version': '1.0', 'request_id': request_id, 'method': 'project.apply',
            'params': {'documents': {observed['document_id']: observed['document_revision']},
                       'validation_catalog': observed['validation_catalog'],
                       'operations': [{'op': 'entity.rename', 'document_id': observed['document_id'],
                                       'entity_id': entity_id, 'expected': expected, 'value': value}]}}


def validate_iteration(output, summary):
    """The CLI returns a compact summary; complete suite evidence is on disk."""
    directory = output / 'iteration'
    report_path = directory / 'report.json'
    require(Path(summary['report']).resolve() == report_path.resolve(),
            'Iteration summary points outside this proof evidence')
    detail = json.loads(report_path.read_text())
    for report in (summary, detail):
        require(report['passed'] is True and report['mode'] == 'iteration'
                and report['target'] == 'web' and report['full_acceptance'] is False,
                'Complete iteration verification failed')
        coverage = ('development_build', 'project_diagnostics', 'declared_tests', 'authored_ui',
                    'simulation_parity_and_saves', 'final_freshness')
        require(all(report['coverage'].get(key) == 'passed' for key in coverage),
                'Iteration verification omitted required coverage')
    declared = json.loads((directory / 'discovery.json').read_text())['result']['manifest']['tests']
    require_workshop_suite(declared)
    scenarios = detail['tests']['scenarios']
    require(detail['tests']['rust_tests'] == 'passed' and detail['scenario_count'] == len(declared)
            and [case['path'] for case in scenarios] == declared
            and all(case['passed'] is True for case in scenarios),
            'Iteration verification did not cover the complete existing Workshop suite')
    simulation = json.loads((directory / 'simulation/report.json').read_text())
    comparisons = ('exact_native_wasm', 'native_save_continuation',
                   'wasm_save_continuation', 'native_save_loaded_in_wasm')
    require(simulation['passed'] is True and simulation['case_count'] == len(declared)
            and simulation['suite_id'] == detail['suite_id']
            and simulation['build_id'] == detail['development_build_id']
            and [case['path'] for case in simulation['cases']] == declared
            and all(case['passed'] is True and all(case[key] is True for key in comparisons)
                    for case in simulation['cases']),
            'Exact native/Wasm replay and save checks did not cover the complete Workshop suite')
    return detail


class Proof:
    def __init__(self, args):
        self.args = args
        self.project, self.output, self.engine = args.owned_project.resolve(), args.output.resolve(), args.engine.resolve()
        require(self.project == (ROOT / 'examples/workshop-game').resolve(),
                'Use the explicitly owned existing examples/workshop-game Focus fixture')
        require(not self.output.is_relative_to(self.project), 'Keep evidence outside the edited fixture')
        require(self.engine.is_file(), 'Build the current engine_cli before running this check')
        self.source, self.scene = self.project / 'game/src/lib.rs', self.project / SCENE
        self.original_source, self.original_scene = self.source.read_bytes(), self.scene.read_bytes()
        require(self.original_source.count(DESCRIPTION) == 1, 'Expected the existing Focus registration')
        scene = json.loads(self.original_scene)
        self.original_label = scene['entities'][FOCUS_TIMER]['label']
        self.changed_label = self.original_label + ' / native authoring proof'
        binding = scene['entities'][FOCUS_TIMER]['components']['engine.ui@1']['binding']
        require(binding['resource'] == 'workshop.state@1' and binding['pointer'] == '/focus_status',
                'Expected the existing resource-bound Focus HUD')
        self.last_source, self.last_scene = self.original_source, self.original_scene
        self.environment = dict(os.environ)
        self.environment.pop('ENGINE_BUILD_CACHE_SOURCE', None)
        self.output.mkdir(parents=True, exist_ok=False)
        self.environment['WASM_BINDGEN'] = str(self.output / 'absent-wasm-bindgen')
        self.selected = selection(self.project)
        self.prefix = 'native-authoring-' + uuid.uuid4().hex
        self.report = {'format': 'engine-native-authoring-v1', 'passed': False,
                       'project': str(self.project), 'controlled_host': False,
                       'scope': __doc__, 'engine_sha256': digest(self.engine.read_bytes()),
                       'script_sha256': digest(Path(__file__).read_bytes()),
                       'original_source_sha256': digest(self.original_source),
                       'original_scene_sha256': digest(self.original_scene),
                       'selection_before': self.selected, 'steps': [], 'controls': {}}

    def write_source(self, data):
        require(self.source.read_bytes() == self.last_source, 'Concurrent Rust edit: refusing to overwrite it')
        self.source.write_bytes(data)
        self.last_source = data

    def call(self, label, arguments, *, failure=None, native=True):
        stdout_path, stderr_path = self.output / (label + '.json'), self.output / (label + '.stderr.log')
        environment = self.environment if native else dict(os.environ)
        with stdout_path.open('w') as stdout, stderr_path.open('w') as stderr:
            started = time.monotonic()
            result = owned.run_owned([self.engine, *arguments, '--project', self.project],
                                     self.args.timeout, env=environment, stdout=stdout, stderr=stderr)
            elapsed = time.monotonic() - started
        require(stdout_path.stat().st_size <= 32 * 1024 ** 2, 'Unexpectedly large command response')
        body = json.loads(stdout_path.read_text())
        row = {'label': label, 'seconds': elapsed, 'exit_code': result.returncode}
        phases = []
        for line in stderr_path.read_text().splitlines():
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if isinstance(event, dict) and event.get('engine_progress'):
                phases.append({key: event[key] for key in ('phase', 'status', 'seconds') if key in event})
        row['phases'] = phases
        self.report['steps'].append(row)
        if native:
            require(selection(self.project) == self.selected, label + ': native work changed publication selection')
            require(not {'wasm_build', 'package_bindgen', 'bindgen_and_staging'}.intersection(
                event.get('phase') for event in phases), label + ': native operation built browser artifacts')
        if failure:
            require(result.returncode != 0 and body.get('ok') is False,
                    label + ': rejected operation returned success')
            require(body['error']['code'] == failure, label + ': wrong rejection: ' + str(body))
            row['error'] = failure
            self.report['controls'][label] = failure
        else:
            require(result.returncode == 0 and body.get('ok') is True,
                    label + ': public operation failed; inspect retained response')
            for key in ('timings_ms', 'cargo_output'):
                if key in body['result']:
                    row[key] = body['result'][key]
        save(self.output / 'report.json', self.report)
        print(json.dumps({'phase': label, 'seconds': elapsed}), flush=True)
        return body.get('result')

    def author(self, label, request, *, failure=None):
        path = self.output / (label + '-request.json')
        save(path, dict(request, timeout_ms=10000))
        result = self.call(label, ['native-authoring', '--request', path], failure=failure)
        if not failure:
            require(result['scope'] == 'native_authoring' and result['acceptance'] is False,
                    'Native authoring incorrectly claims acceptance')
        return result

    def inspect(self, label):
        result = self.author(label, {'operation': 'inspect', 'path': SCENE})
        require(result['result']['registry_validation']['status'] == 'passed', 'Inspect did not validate using compiled registry')
        context = result['context']
        require(all(context.get(key) for key in ('project_id', 'source_hash', 'identities', 'native_sha256')),
                'Missing native authoring provenance')
        return result

    def apply(self, label, observed, request, *, failure=None):
        before = self.scene.read_bytes()
        result = self.author(label, {'operation': 'apply', 'path': SCENE,
                                     'context': observed['context'], 'request': request}, failure=failure)
        if failure:
            require(self.scene.read_bytes() == before, label + ': rejected operation modified source')
        else:
            self.last_scene = self.scene.read_bytes()
        return result

    def restore(self):
        self.write_source(self.original_source)
        require(self.scene.read_bytes() == self.last_scene, 'Concurrent scene edit preserved during restoration')
        if self.last_scene != self.original_scene:
            expected = json.loads(self.original_scene)
            expected['entities'][FOCUS_TIMER]['label'] = self.changed_label
            require(json.loads(self.last_scene) == expected, 'Scene contains edits beyond the controlled rename')
            observed = self.inspect('restore-inspect')
            request = rename_request(observed['result'], FOCUS_TIMER, self.changed_label,
                                     self.original_label, self.prefix + '-restore')
            self.apply('restore-label', observed, request)
            require(json.loads(self.last_scene) == json.loads(self.original_scene), 'Guarded restoration changed scene content')
            # Public rename serialization may canonicalize source formatting.
            # Preserve original bytes only after the guarded content restoration
            # and an exact check that nobody replaced the bytes we just wrote.
            if self.last_scene != self.original_scene:
                require(self.scene.read_bytes() == self.last_scene, 'Concurrent formatting edit preserved')
                self.scene.write_bytes(self.original_scene)
                self.last_scene = self.original_scene
                self.report['restoration_formatting_fallback'] = 'Original bytes restored after guarded content restoration'
        self.report['authored_bytes_restored'] = (self.source.read_bytes() == self.original_source
                                                   and self.scene.read_bytes() == self.original_scene)
        require(self.report['authored_bytes_restored'], 'Original authored fixture was not restored')

    def run(self):
        require_build_space(self.project)
        changed_description = DESCRIPTION + b' (native-authoring proof)'
        compiled_source = self.original_source.replace(DESCRIPTION, changed_description)
        self.write_source(compiled_source)
        action = self.author('discover-focus', {'operation': 'discover', 'request': {
            'operation': 'get', 'kind': 'action', 'name': 'focus'}})
        require(action['result']['value']['description'] == changed_description.decode(),
                'Discovery did not observe the newly compiled Focus action')
        resource = self.author('discover-focus-resource', {'operation': 'discover', 'request': {
            'operation': 'get', 'kind': 'resource', 'name': 'workshop.state@1', 'pointer': '/initial/focus_status'}})
        require(resource['result']['value'] == 'FOCUS READY / F', 'Compiled Focus resource default was not discovered')
        ui = self.author('discover-ui-binding', {'operation': 'discover', 'request': {
            'operation': 'get', 'kind': 'component', 'name': 'engine.ui@1', 'pointer': '/fields/binding'}})
        require(ui['result']['value']['fields']['resource'] == 'registered resource name'
                and ui['result']['value']['fields']['pointer'] == 'JSON pointer to scalar',
                'UI discovery did not expose the exact resource binding contract')
        observed = self.inspect('inspect-focus')
        require(observed['result']['scene']['entities'][FOCUS_TIMER]['label'] == self.original_label,
                'Unexpected Focus entity label')
        request = rename_request(observed['result'], FOCUS_TIMER, self.original_label,
                                 self.changed_label, self.prefix + '-rename')
        tampered = copy.deepcopy(observed)
        tampered['context']['native_sha256'] = '0' * 64
        self.apply('tampered-context', tampered, request, failure='native_authoring_context_conflict')
        missing = copy.deepcopy(request)
        missing['request_id'] = self.prefix + '-missing-catalog'
        del missing['params']['validation_catalog']
        self.apply('missing-catalog', observed, missing, failure='invalid_request')
        wrong = copy.deepcopy(request)
        wrong['request_id'] = self.prefix + '-wrong-catalog'
        wrong['params']['validation_catalog'] = '0' * 64
        self.apply('wrong-catalog', observed, wrong, failure='catalog_conflict')
        self.write_source(compiled_source + b'\n// controlled source change after observation\n')
        self.apply('stale-code-context', observed, request, failure='native_authoring_context_conflict')
        self.write_source(compiled_source)
        receipt = self.apply('rename-focus', observed, request)
        require(json.loads(self.last_scene)['entities'][FOCUS_TIMER]['label'] == self.changed_label,
                'Guarded rename did not reach the authored fixture')
        retry = self.apply('retry-after-own-mutation', observed, request)
        require(retry['result'] == receipt['result'], 'Identical retry did not preserve the original receipt')
        self.apply('same-id-changed-context', tampered, request, failure='request_id_conflict')
        self.write_source(compiled_source + b'\nthis deliberately cannot compile\n')
        retry = self.apply('retry-after-broken-code', observed, request)
        require(retry['result'] == receipt['result'], 'Code edit prevented replay of the durable original receipt')
        changed = copy.deepcopy(request)
        changed['params']['operations'][0]['value'] += ' changed'
        self.apply('changed-request-same-id', observed, changed, failure='request_id_conflict')
        stale = copy.deepcopy(request)
        stale['request_id'] = self.prefix + '-stale-source'
        # Keep a distinct source generation so this tests the code guard even
        # when the edited scene is not itself a compiled input.
        self.write_source(self.original_source)
        self.apply('stale-source-context', observed, stale, failure='native_authoring_context_conflict')
        self.write_source(compiled_source)
        current = self.inspect('inspect-renamed-focus')
        stale['request_id'] = self.prefix + '-stale-revision'
        stale['params']['validation_catalog'] = current['result']['validation_catalog']
        self.apply('stale-document-revision', current, stale, failure='revision_conflict')
        self.restore()
        feedback = self.call('focus-feedback', ['feedback', '--request', self.project / 'tests/focus-active.scenario.json'])
        require(feedback['scope'] == 'native_feedback' and feedback['acceptance'] is False
                and feedback['passed'] and feedback['scenario']['passed']
                and feedback['scenario']['continuation']['passed'], 'Focus feedback/assertions/save continuation failed')
        self.report['selection_after_native'] = selection(self.project)
        verification = self.call('iteration', ['verify', '--mode', 'iteration', '--target', 'web',
                                               '--timeout', str(self.args.timeout),
                                              '--output', self.output / 'iteration'], native=False)
        self.report['iteration'] = verification
        self.report['iteration_detail'] = validate_iteration(self.output, verification)
        self.report['passed'] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--owned-project', type=Path, required=True,
                        help='Existing Workshop fixture; authorizes temporary edits and completed-proof cache cleanup')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--timeout', type=int, default=5400, help='Seconds per owned command, including cold compilation')
    parser.add_argument('--keep-build-cache', action='store_true', help='Retain only for an explicit immediate follow-up')
    args = parser.parse_args()
    require(args.timeout > 0, 'Command timeout must be positive')
    proof = Proof(args)

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Native authoring proof cancelled')

    signal.signal(signal.SIGTERM, interrupted)
    try:
        proof.run()
    except BaseException as error:
        proof.report['error'] = str(error)
        proof.report['passed'] = False
    finally:
        try:
            if proof.source.read_bytes() != proof.original_source or proof.scene.read_bytes() != proof.original_scene:
                proof.restore()
        except BaseException as error:
            proof.report['restore_failed'] = str(error)
            proof.report['passed'] = False
        finally:
            # run_owned reaps each command's compiler/worker group before return.
            proof.report['cleanup'] = finish_proof(proof.project, keep_cache=args.keep_build_cache)
            if 'cleanup_failed' in proof.report['cleanup']:
                proof.report['passed'] = False
            save(proof.output / 'report.json', proof.report)
    print(json.dumps(proof.report))
    return 0 if proof.report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
