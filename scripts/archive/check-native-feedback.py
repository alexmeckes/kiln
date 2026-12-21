#!/usr/bin/env python3
"""Measure actual gameplay edits on an explicitly owned existing counter fixture.

The fixture must live under test-results: this check temporarily edits its Rust
counter multiplier and restores it in finally. No new game or source copy is
created. Samples include compilation, assertions and JSON save continuation.
Use paired mode for the original public scenario path, native for feedback.
Shared-host wall time is observational; no isolated benchmark claim is made.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import signal
import statistics
import threading
import sys
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('first_run', ROOT / 'scripts/check-first-run-builds.py')
first_run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(first_run)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--owned-project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--mode', choices=('paired', 'native'), default='native')
    parser.add_argument('--samples', type=int, default=3)
    parser.add_argument('--first-multiplier', type=int, default=40)
    parser.add_argument('--keep-build-cache', action='store_true', help='Only for an immediate follow-up on this owned fixture')
    args = parser.parse_args()
    project, output, engine = args.owned_project.resolve(), args.output.resolve(), args.engine.resolve()
    first_run.require(project.is_relative_to(ROOT / 'test-results'), 'Only owned test-results fixtures may be edited')
    first_run.require(not output.is_relative_to(project), 'Keep evidence outside the edited fixture')
    first_run.require(1 <= args.samples <= 10 and 2 <= args.first_multiplier <= 100, 'Invalid sample count or multiplier')
    source = project / 'game/src/lib.rs'
    original = source.read_bytes()
    pattern = rb'counter\.speed \* ([0-9]+\.0) \*'
    matches = list(re.finditer(pattern, original))
    first_run.require(len(matches) == 1, 'Use the existing counter fixture with one explicit multiplier')
    original_value = float(matches[0][1])
    first_run.require(original_value not in range(args.first_multiplier, args.first_multiplier + args.samples + 1), 'Choose fresh measurement multipliers')
    request_source = project / 'tests/advance.scenario.json'
    request = json.loads(request_source.read_text())
    first_run.require(request['ticks'] == 60 and request.get('checkpoint_at') == 17, 'Use the existing 60-tick counter and tick-17 save fixture')
    output.mkdir(parents=True, exist_ok=False)
    report = {'format': 'engine-native-feedback-v2', 'passed': False, 'mode': args.mode,
              'samples': [], 'controls': {}, 'controlled_host': False,
              'scope': __doc__, 'engine_sha256': first_run.sha(engine),
              'script_sha256': first_run.sha(Path(__file__)),
              'source_sha256': first_run.sha(source), 'request_sha256': first_run.sha(request_source)}
    environment = dict(os.environ)
    environment.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    selection = project / '.engine/build-status.json'
    selected_before = selection.read_bytes() if selection.exists() else None
    last_written = original
    scene_path = project / request['path']
    original_scene = scene_path.read_bytes()
    last_scene = original_scene
    original_request = dict(request, response={'mode': 'full'})
    save(output / 'original-request.json', original_request)

    def write_source(data, preserve_mtime=False):
        nonlocal last_written
        first_run.require(source.read_bytes() == last_written, 'Concurrent source edit: refusing to overwrite it')
        stat = source.stat()
        source.write_bytes(data)
        last_written = data
        if preserve_mtime:
            os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns))

    def call(label, arguments, expected_ok=True):
        with (output / (label + '.json')).open('w') as stdout, (output / (label + '.stderr.log')).open('w') as stderr:
            started = time.monotonic()
            result = first_run.desktop.run_owned([engine, *arguments, '--project', project], 5400,
                                                env=environment, stdout=stdout, stderr=stderr)
            elapsed = time.monotonic() - started
        first_run.require((output / (label + '.json')).stat().st_size <= 32 * 1024 ** 2,
                          'Unexpectedly large feedback response')
        body = json.loads((output / (label + '.json')).read_text())
        if expected_ok:
            first_run.require(result.returncode == 0 and body.get('ok') and body['result'].get('passed'), f'{label}: public check failed; inspect retained response')
        else:
            first_run.require(result.returncode != 0 and body.get('ok') is False, f'{label}: failure reused stale success')
        return body, elapsed

    def scenario(label, value, preserve_mtime=False):
        data = original[:matches[0].start(1)] + ('%.1f' % value).encode() + original[matches[0].end(1):]
        write_source(data, preserve_mtime)
        current = json.loads(json.dumps(request))
        current['response'] = {'mode': 'full'}
        for assertion in current['assertions']:
            if assertion['op'] in ('gt', 'lt'):
                first_run.require(assertion['path'].endswith(('/my_game.counter@1/value', '/engine.transform3d@1/translation/0')), 'Unexpected numeric assertion')
                assertion['value'] = value + (-.01 if assertion['op'] == 'gt' else .01)
        request_path = output / (label + '-request.json')
        save(request_path, current)
        row = {'label': label, 'multiplier': value, 'load_before': os.getloadavg()}
        body, elapsed = call(label, ['feedback' if args.mode == 'native' else 'scenario', '--request', request_path])
        result = body['result']
        state = result['scenario'] if args.mode == 'native' else result
        first_run.require(state['continuation']['passed'], 'JSON save continuation failed')
        row.update(seconds=elapsed, load_after=os.getloadavg(), continuation_passed=True,
                   application_identity=state['catalog']['application_identity'])
        if args.mode == 'native':
            first_run.require(result['scope'] == 'native_feedback' and result['acceptance'] is False, 'Native result incorrectly claims acceptance')
            first_run.require(selection.read_bytes() == selected_before if selected_before is not None else not selection.exists(), 'Native feedback changed selected publication')
            first_run.require(result['identities']['simulation'] == state['catalog']['application_identity'], 'Executed a different application')
            row['timings_ms'] = result['timings_ms']
            row['cargo_output'] = result['cargo_output']
            phases = []
            for line in (output / (label + '.stderr.log')).read_text().splitlines():
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if isinstance(event, dict) and event.get('engine_progress'):
                    phases.append(event.get('phase'))
            first_run.require('native_build' in phases and not set(phases).intersection({'wasm_build', 'package_bindgen', 'bindgen_and_staging'}), 'Native feedback invoked browser compilation or packaging')
            row['phases'] = sorted(set(phases))
            if label.startswith('sample-'):
                first_run.require(result['cargo_output']['messages']['compiled_artifacts'] <= 2, 'Warm edit rebuilt more than the game and native wrapper')

        print(json.dumps({'phase': label, 'seconds': elapsed}), flush=True)
        return row

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Native feedback check cancelled')

    signal.signal(signal.SIGTERM, interrupted)
    try:
        require_build_space(project)
        report['warmup'] = scenario('warmup', args.first_multiplier)
        for index in range(args.samples):
            report['samples'].append(scenario('sample-' + str(index), args.first_multiplier + index + 1, preserve_mtime=True))
            save(output / 'report.json', report)
        if args.mode == 'native':
            write_source(last_written + b'\nthis intentionally does not compile\n')
            body, elapsed = call('failed-build', ['feedback', '--request', output / 'warmup-request.json'], expected_ok=False)
            first_run.require(body['error']['code'] == 'build_failed', 'Expected a compiler failure')
            report['controls']['failed_build'] = {'seconds': elapsed, 'error': body['error']['code']}
            identity = b'builder.set_application_identity(env!("ENGINE_PROJECT_BUILD_ID"))?;'
            first_run.require(original.count(identity) == 1, 'Fixture must bind its compiled identity')
            write_source(original.replace(identity, b'builder.set_application_identity("0000000000000000000000000000000000000000000000000000000000000000")?;'))
            body, _ = call('wrong-identity', ['feedback', '--request', output / 'warmup-request.json'], expected_ok=False)
            first_run.require(body['error']['code'] == 'debug_worker_rejected'
                              and body['error']['details']['code'] == 'application_identity_mismatch', 'Stale factory identity was not rejected')
            report['controls']['wrong_identity'] = body['error']['details']['code']
            factory = b'pub fn application() -> Result<EngineBuilder, String> {\n'
            first_run.require(original.count(factory) == 1, 'Expected the guarded factory')
            factory_marker = output / 'factory-started'
            hanging = ('    std::fs::write(%s, b"started").unwrap();\n    loop { std::hint::spin_loop(); }\n' % json.dumps(str(factory_marker))).encode()
            write_source(original.replace(factory, factory + hanging))
            body, _ = call('factory-timeout', ['feedback', '--request', output / 'warmup-request.json', '--timeout-ms', '1000'], expected_ok=False)
            first_run.require(factory_marker.exists(), 'Timeout occurred before the factory entered its loop')
            first_run.require(body['error']['code'] == 'debug_timeout', 'Stuck registration was not terminated')
            report['controls']['factory_timeout'] = body['error']['code']

            # The marker proves the worker reached gameplay, after compilation
            # and admission. A concurrent source edit must invalidate its result.
            marker = output / 'worker-started'
            advance = b'fn advance(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {\n'
            first_run.require(original.count(advance) == 1, 'Expected the existing advance system')
            hook = ('    std::fs::write(%s, b"started").unwrap();\n'
                    '    std::thread::sleep(std::time::Duration::from_millis(50));\n' % json.dumps(str(marker))).encode()
            slow = original.replace(advance, advance + hook)
            write_source(slow)
            def race(label, mutation, expected_code):
                marker.unlink(missing_ok=True)
                write_source(slow)
                stopped, edited = threading.Event(), threading.Event()
                monitor_errors = []

                def edit_after_start():
                    try:
                        while not stopped.wait(.05):
                            if marker.exists():
                                mutation()
                                edited.set()
                                return
                    except BaseException as error:
                        monitor_errors.append(str(error))

                monitor = threading.Thread(target=edit_after_start)
                monitor.start()
                try:
                    body, _ = call(label, ['feedback', '--request', output / 'original-request.json'], expected_ok=False)
                finally:
                    stopped.set()
                    monitor.join()
                first_run.require(edited.is_set() and not monitor_errors, 'Race monitor failed: ' + str(monitor_errors))
                first_run.require(body['error']['code'] == 'debug_worker_rejected'
                                  and body['error']['details']['code'] == expected_code, 'Concurrent edit did not invalidate feedback: ' + str(body))
                report['controls'][label] = body['error']['details']['code']

            body, _ = call('race-without-edit', ['feedback', '--request', output / 'original-request.json'])
            first_run.require(body['result']['scenario']['continuation']['passed'], 'Unchanged slow fixture did not pass before race injection')
            race('source-race', lambda: write_source(slow + b'\n// concurrent edit during native feedback\n'), 'build_inputs_changed')

            def edit_scene():
                nonlocal last_scene
                first_run.require(scene_path.read_bytes() == original_scene, 'Scene changed before injection')
                scene = json.loads(original_scene)
                scene['label'] += ' concurrent feedback edit'
                last_scene = (json.dumps(scene, indent=2) + '\n').encode()
                scene_path.write_bytes(last_scene)

            race('scene-race', edit_scene, 'feedback_source_changed')
            first_run.require(scene_path.read_bytes() == last_scene, 'Scene changed after injection')
            scene_path.write_bytes(original_scene)
            last_scene = original_scene
        if args.mode == 'native':
            previous_bindgen = environment.get('WASM_BINDGEN')
            environment['WASM_BINDGEN'] = str(output / 'missing-wasm-bindgen')
            try:
                report['controls']['no_wasm_bindgen'] = scenario('no-wasm-bindgen', original_value)
            finally:
                if previous_bindgen is None:
                    environment.pop('WASM_BINDGEN', None)
                else:
                    environment['WASM_BINDGEN'] = previous_bindgen
        report['restored'] = scenario('restored', original_value)
        report['median_seconds'] = statistics.median(row['seconds'] for row in report['samples'])
        report['passed'] = True
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        try:
            for label, path, expected, restored in (
                ('source', source, last_written, original),
                ('scene', scene_path, last_scene, original_scene),
            ):
                try:
                    if path.read_bytes() != expected:
                        raise ValueError('Concurrent third-party edit preserved')
                    path.write_bytes(restored)
                except (OSError, ValueError) as error:
                    report[label + '_restore_failed'] = str(error)
                    report['passed'] = False
        finally:
            # A deleted/unreadable source must not bypass owned cache cleanup.
            report['cleanup'] = finish_proof(project, keep_cache=args.keep_build_cache)
            save(output / 'report.json', report)
    first_run.require(report['passed'] and 'cleanup_failed' not in report['cleanup'],
                      'Proof restoration or cleanup failed; inspect report.json')


if __name__ == '__main__':
    main()
