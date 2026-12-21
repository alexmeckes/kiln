"""Failure-path probes for the owned native feedback batch fixture."""
import copy
import json
import os
from pathlib import Path
import signal
import subprocess
import threading
import time


def check_controls(project, output, engine, environment, run_owned):
    output.mkdir()
    source = project / 'game/src/lib.rs'
    scene_path = project / 'scenes/stress.scene.json'
    original = {source: source.read_bytes(), scene_path: scene_path.read_bytes()}
    written = dict(original)
    report = {}

    def require(condition, message):
        if not condition:
            raise RuntimeError(message)

    def save(path, value):
        path.write_text(json.dumps(value, indent=2) + '\n')

    def write(path, data):
        require((path.read_bytes() if path.exists() else None) == written[path], 'Concurrent edit: refusing to overwrite ' + str(path))
        require(data is not None, 'Use remove() for intentional deletion')
        path.write_bytes(data)
        written[path] = data

    def remove(path):
        require(path.read_bytes() == written[path], 'Concurrent edit: refusing to remove ' + str(path))
        path.unlink()
        written[path] = None

    def command(path, timeout=10000):
        return list(map(str, [engine, 'feedback', '--batch', '--project', project, '--request', path, '--timeout-ms', timeout]))

    def call(label, cases, timeout=10000, expected_error=None, expected_passed=True):
        path = output / (label + '-request.json')
        save(path, {'cases': cases})
        with (output / (label + '.json')).open('w') as stdout, (output / (label + '.stderr.log')).open('w') as stderr:
            result = run_owned(command(path, timeout), 5400, env=environment, stdout=stdout, stderr=stderr)
        body = json.loads((output / (label + '.json')).read_text())
        if expected_error:
            require(result.returncode != 0 and body.get('ok') is False, label + ': unexpected success')
            error = body['error']
            code = error['details']['code'] if error['code'] == 'debug_worker_rejected' else error['code']
            require(code == expected_error, label + ': ' + str(body))
            report[label] = {'passed': True, 'error': code}
        else:
            require(body.get('ok') and body['result']['passed'] is expected_passed, label + ': wrong outcome ' + str(body))
            require((result.returncode == 0) is expected_passed, label + ': wrong CLI exit status')
            report[label] = {'passed': True}
        return body

    request = json.loads((project / 'tests/advance.scenario.json').read_text())
    request['response'] = {'mode': 'full'}
    normal = {'id': 'normal', 'scenario': request}
    failed = copy.deepcopy(normal)
    failed['id'] = 'failed'
    failed['scenario']['assertions'] = [{'path': '/tick', 'op': 'eq', 'value': 999}]
    repeat = dict(normal, id='repeat')
    marker = output / 'running-worker.json'
    advance = b'fn advance(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {\n'
    require(original[source].count(advance) == 1, 'Use the existing counter fixture')
    hook = ('    if context.input.action("advance") == 0.5 || context.input.action("advance") == 0.25 {\n'
            '        std::fs::write(%s, std::process::id().to_string()).unwrap();\n'
            '        if context.input.action("advance") == 0.5 { loop { std::thread::sleep(std::time::Duration::from_millis(20)); } }\n'
            '        std::thread::sleep(std::time::Duration::from_millis(30));\n'
            '    }\n' % json.dumps(str(marker))).encode()
    instrumented = original[source].replace(advance, advance + hook)
    slow = copy.deepcopy(normal)
    slow['id'] = 'slow'
    slow['scenario']['actions'] = [{'actions': {'advance': .25}} for _ in range(request['ticks'])]
    slow['scenario']['assertions'] = [{'path': '/tick', 'op': 'eq', 'value': request['ticks']}]
    later = copy.deepcopy(normal)
    later['id'] = 'later-scene'
    later['scenario']['path'] = 'scenes/stress.scene.json'
    later['scenario']['assertions'] = [{'path': '/tick', 'op': 'eq', 'value': request['ticks']}]
    stuck = copy.deepcopy(slow)
    stuck['id'] = 'stuck'
    stuck['scenario']['actions'] = [{'actions': {'advance': .5}} for _ in range(request['ticks'])]

    try:
        body = call('isolation-and-failure', [normal, failed, repeat], expected_passed=False)
        cases = body['result']['cases']
        require([case['outcome'] for case in cases] == ['passed', 'failed', 'passed'], 'Failed case stopped the batch')
        require(cases[0]['result'] == cases[2]['result'], 'Runtime state leaked between cases')
        require(cases[0]['result']['continuation']['passed'], 'Save continuation failed')
        # Invalid authored content rejects admission before any case is run.
        bad_scene = json.loads(original[scene_path])
        entity = next(iter(bad_scene['entities'].values()))
        entity['components']['my_game.counter@1'] = {'value': 0, 'speed': 101}
        write(scene_path, (json.dumps(bad_scene, indent=2) + '\n').encode())
        call('invalid-scene-admission', [normal, later, repeat], expected_error='validation_failed')
        write(scene_path, original[scene_path])
        # A structurally valid request can still fail at runtime restoration.
        invalid_restore = copy.deepcopy(normal)
        invalid_restore['id'] = 'invalid-restore'
        checkpoint = copy.deepcopy(cases[0]['result']['continuation']['save']['checkpoint'])
        checkpoint['checksum'] = '0' * 64
        invalid_restore['scenario']['playtest'] = {'checkpoint': checkpoint, 'pauses': []}
        body = call('restore-error', [normal, invalid_restore, repeat], expected_passed=False)
        require([case['outcome'] for case in body['result']['cases']] == ['passed', 'error', 'passed'], 'Restore error stopped later cases')
        # Same-size/mtime edits must compile new code rather than reuse stale success.
        before_stat = source.stat()
        changed = original[source].replace(b'counter.speed * 27.0 *', b'counter.speed * 28.0 *')
        require(changed != original[source] and len(changed) == len(original[source]), 'Counter fixture changed')
        write(source, changed)
        os.utime(source, ns=(before_stat.st_atime_ns, before_stat.st_mtime_ns))
        body = call('same-size-mtime-edit', [normal, repeat], expected_passed=False)
        require(all(case['outcome'] == 'failed' for case in body['result']['cases']), 'Old gameplay executable was reused')
        write(source, changed + b'\nthis intentionally does not compile\n')
        call('compiler-failure', [normal], expected_error='build_failed')
        write(source, instrumented)
        call('slow-baseline', [slow, later], timeout=30000)

        def race(label, mutation, expected_error):
            marker.unlink(missing_ok=True)
            stopped = threading.Event()
            edited = threading.Event()
            errors = []

            def monitor():
                try:
                    while not stopped.wait(.025):
                        if marker.exists():
                            mutation()
                            edited.set()
                            return
                except BaseException as error:
                    errors.append(str(error))

            thread = threading.Thread(target=monitor)
            thread.start()
            try:
                call(label, [slow, later], timeout=30000, expected_error=expected_error)
            finally:
                stopped.set()
                thread.join()
            require(edited.is_set() and not errors, 'Race hook did not execute: ' + str(errors))

        race('source-race', lambda: write(source, instrumented + b'\n// concurrent batch edit\n'), 'build_inputs_changed')
        write(source, instrumented)
        edited_scene = json.loads(original[scene_path])
        edited_scene['label'] += ' changed during earlier case'
        race('later-scene-race', lambda: write(scene_path, (json.dumps(edited_scene, indent=2) + '\n').encode()), 'feedback_source_changed')
        write(scene_path, original[scene_path])
        race('later-scene-deleted', lambda: remove(scene_path), 'feedback_source_changed')
        write(scene_path, original[scene_path])
        marker.unlink(missing_ok=True)
        call('deadline', [normal, stuck, repeat], timeout=5000, expected_error='debug_timeout')
        require(marker.exists(), 'Deadline did not reach the stuck callback')
        marker.unlink()
        path = output / 'cancel-request.json'
        save(path, {'cases': [normal, stuck, repeat]})
        with (output / 'cancel.json').open('w') as stdout, (output / 'cancel.stderr.log').open('w') as stderr:
            with subprocess.Popen(command(path, 120000), env=environment, stdout=stdout, stderr=stderr, start_new_session=True) as parent:
                try:
                    deadline = time.monotonic() + 120
                    while not marker.exists():
                        require(parent.poll() is None and time.monotonic() < deadline, 'Cancellation never reached gameplay')
                        time.sleep(.05)
                    worker_pid = int(marker.read_text())
                    parent.terminate()  # Deliberately stop only coordinator; parent-watch must stop worker.
                    parent.wait(timeout=5)
                    deadline = time.monotonic() + 5
                    while True:
                        observed = subprocess.run(['ps', '-p', str(worker_pid), '-o', 'stat='], capture_output=True, text=True, check=False)
                        require(observed.returncode in (0, 1) and not observed.stderr.strip(), 'Could not observe worker liveness: ' + observed.stderr)
                        status = observed.stdout.strip()
                        if not status or status.startswith('Z'):
                            break
                        require(time.monotonic() < deadline, 'Orphaned feedback worker after coordinator cancellation')
                        time.sleep(.05)
                    report['parent-cancellation'] = {'passed': True, 'worker_stopped_without_group_signal': True}
                finally:
                    try:
                        os.killpg(parent.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    parent.wait(timeout=5)
        write(source, original[source])
        call('restored', [normal, repeat])
        report['passed'] = True
    finally:
        failures = []
        for path, data in original.items():
            try:
                write(path, data)
            except BaseException as error:
                failures.append(str(error))
        report['restoration_errors'] = failures
        save(output / 'report.json', report)
        if failures:
            raise RuntimeError('Failed to restore owned fixture: ' + '; '.join(failures))
    return report
