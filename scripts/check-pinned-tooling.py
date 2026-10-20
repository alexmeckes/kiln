#!/usr/bin/env python3.11
"""Public suite invalidation and fresh retained-publication capture acceptance.

Uses one existing manifest project and its private compiler cache. Source edits
are reversed in finally; scene edits use original guarded public operations.
Capture checks run while the authored scene differs from the pinned experiment.
"""
import argparse
import json
from pathlib import Path
import subprocess
import os
import selectors
import signal
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--skip-build', action='store_true')
    options = parser.parse_args()
    project = options.project.resolve()
    output = options.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    engine = ROOT / 'target/debug/engine'
    manifest = project / 'engine.toml'
    original_manifest = manifest.read_bytes()
    import tomllib
    original = tomllib.loads(original_manifest.decode())
    assert original['tests'], 'Use an existing fixture with a declared scenario'
    scene_path = original['entry_scene']
    original_scene = json.loads((project / scene_path).read_text())
    cases = [project / 'tests/pinned-tooling-first.scenario.json',
             project / 'tests/pinned-tooling-second.scenario.json']
    assert not any(path.exists() for path in cases), 'Refuse to overwrite fixture tests'
    report = {'passed': False, 'project': str(project), 'checks': []}

    def save(name, value):
        path = output / name
        path.write_text(json.dumps(value, indent=2) + '\n')
        return path

    def call(arguments, name, request=None):
        args = [str(engine), *map(str, arguments)]
        if request is not None:
            args += ['--request', str(save(name + '.request.json', request))]
        completed = subprocess.run(args, capture_output=True, text=True, timeout=600, cwd=project)
        (output / (name + '.stderr.log')).write_text(completed.stderr)
        (output / (name + '.json')).write_text(completed.stdout)
        envelope = json.loads(completed.stdout)
        assert envelope['ok'], envelope
        return envelope['result']

    def test(name, mutate=None):
        child = subprocess.Popen([str(engine), 'test', '--project', str(project)],
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 start_new_session=True)
        changed = False
        stdout = bytearray()
        stderr_pending = bytearray()
        logged = 0
        stderr_bytes = 0
        deadline = time.monotonic() + 180
        completed = False
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ, 'stdout')
        selector.register(child.stderr, selectors.EVENT_READ, 'stderr')
        try:
            with (output / (name + '.stderr.log')).open('wb') as log:
                while selector.get_map():
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError('Public suite proof exceeded its 180-second deadline')
                    for selected, _ in selector.select(min(remaining, 0.25)):
                        chunk = os.read(selected.fileobj.fileno(), 65536)
                        if not chunk:
                            selector.unregister(selected.fileobj)
                            continue
                        if selected.data == 'stdout':
                            stdout.extend(chunk)
                            if len(stdout) > 8 * 1024 * 1024:
                                raise RuntimeError('Compact public suite output exceeds 8 MiB')
                            continue
                        stderr_bytes += len(chunk)
                        retained = chunk[:max(0, 16 * 1024 * 1024 - logged)]
                        log.write(retained)
                        log.flush()
                        logged += len(retained)
                        stderr_pending.extend(chunk)
                        while b'\n' in stderr_pending:
                            line, _, suffix = stderr_pending.partition(b'\n')
                            stderr_pending = bytearray(suffix)
                            try:
                                event = json.loads(line)
                            except (ValueError, UnicodeDecodeError):
                                continue
                            if (mutate and not changed and event.get('phase') == 'scenario'
                                    and event.get('status') == 'started' and event.get('index') == 1):
                                mutate()
                                changed = True
                        # Compiler/nonprotocol output need not contain newlines.
                        if len(stderr_pending) > 65536:
                            stderr_pending.clear()
            child.wait(timeout=5)
            completed = True
        finally:
            selector.close()
            # Reap the owned process group even if a child retained a pipe after
            # its parent exited. No unbounded readline/wait can hold this proof.
            if not completed:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                child.wait(timeout=5)
            child.stdout.close()
            child.stderr.close()
            save(name + '.io.json', {'stdout_bytes': len(stdout), 'stderr_bytes': stderr_bytes,
                 'stderr_retained_bytes': logged, 'stderr_truncated': stderr_bytes > logged,
                 'deadline_seconds': 180, 'completed': completed})
        (output / (name + '.json')).write_bytes(stdout)
        envelope = json.loads(stdout)
        assert envelope['ok'], envelope
        if mutate:
            assert changed, 'Did not observe scenario admission'
            assert child.returncode != 0
        else:
            assert child.returncode == 0
        return envelope['result']

    def apply_color(name, observed, color):
        entity_id, entity = next((key, entity) for key, entity in observed['scene']['entities'].items()
                                 if 'engine.shape@1' in entity['components'])
        previous = entity['components']['engine.shape@1']['color']
        return call(['apply', scene_path, '--project', project], name, {
            'protocol_version': '1.0', 'request_id': f'pinned-tooling-{uuid.uuid4()}',
            'method': 'project.apply', 'params': {
                'documents': {observed['document_id']: observed['document_revision']},
                'validation_catalog': schema['validation_catalog'],
                'operations': [{'op': 'component.set', 'document_id': observed['document_id'],
                                'entity_id': entity_id, 'component': 'engine.shape@1',
                                'pointer': '/color', 'expected': previous, 'value': color}]}})

    def debug(name, request):
        return call(['debug', '--project', project], name, request)

    def bundle(name, session):
        result = debug(name, {'operation': 'bundle', 'session_id': session['identity']['session_id']})
        path = Path(result['artifact'])
        retained = output / (name + '-bundle.json')
        retained.write_bytes(path.read_bytes())
        return retained

    scene_undo = None
    try:
        # Only test declarations change here. The selected application is built
        # once against that exact manifest; authored sources pin later, at the
        # scenario admission boundary after Cargo tests.
        manifest_text = original_manifest.decode()
        import re
        assert len(re.findall(r'(?m)^tests\s*=\s*\[[^\n]*\]\s*$', manifest_text)) == 1, \
            'This existing-fixture proof requires one complete single-line tests array'
        manifest_text = re.sub(r'(?m)^tests\s*=.*$',
                               'tests = ["tests/pinned-tooling-first.scenario.json", "tests/pinned-tooling-second.scenario.json"]',
                               manifest_text)
        assert manifest_text != original_manifest.decode()
        manifest.write_text(manifest_text)
        # Leave a bounded execution window for guarded edits, whose schema/apply
        # dispatch may take seconds; a tiny case can finish before publication.
        first = {'path': scene_path, 'ticks': 100000, 'seed': 17,
                 'assertions': [{'path': '/tick', 'op': 'eq', 'value': 100000}],
                 'response': {'mode': 'compact', 'paths': []}}
        second = {**first, 'ticks': 3, 'assertions': [{'path': '/tick', 'op': 'eq', 'value': 3}]}
        cases[0].write_text(json.dumps(first))
        cases[1].write_text(json.dumps(second))
        if not options.skip_build:
            call(['build', '--project', project, '--profile', 'dev'], 'build')
        # Catalog discovery is independent of each guarded scene revision.
        # Resolve it before starting the concurrent mutation window.
        schema = call(['schema'], 'shared-schema')
        baseline = test('suite-baseline')
        assert baseline['passed'] is True and baseline['outcome'] == 'passed'
        report['build_id'] = baseline['build_id']
        report['suite_id'] = baseline['suite_id']

        def change_test():
            broken = {**second, 'assertions': [{'path': '/tick', 'op': 'eq', 'value': 999}]}
            cases[1].write_text(json.dumps(broken))
        try:
            changed = test('suite-test-edit', change_test)
            assert changed['passed'] is None and changed['outcome'] == 'invalidated', changed
            assert changed['invalidation']['code'] == 'test_suite_conflict', changed
            assert len(changed['tests']) == 2 and all(case['result']['passed'] for case in changed['tests'])
            report['checks'].append('test-file edit invalidates while both originally pinned cases pass')
        finally:
            cases[1].write_text(json.dumps(second))

        game_source = project / 'game/src/lib.rs'
        original_game_source = game_source.read_bytes()
        def change_code():
            game_source.write_bytes(original_game_source + b'\n// Concurrent source observation probe.\n')
        try:
            changed = test('suite-code-edit', change_code)
            assert changed['passed'] is None and changed['outcome'] == 'invalidated', changed
            assert changed['invalidation']['code'] == 'build_not_fresh', changed
            assert len(changed['tests']) == 2 and all(case['result']['passed'] for case in changed['tests'])
            report['checks'].append('code edit invalidates without a mid-suite rebuild or application switch')
        finally:
            game_source.write_bytes(original_game_source)

        observed = call(['inspect', scene_path, '--project', project], 'scene-before')
        def change_scene():
            nonlocal scene_undo
            scene_undo = apply_color('scene-edit', observed, [0.95, 0.1, 0.1])
        changed = test('suite-scene-edit', change_scene)
        assert changed['passed'] is None and changed['outcome'] == 'invalidated', changed
        assert changed['invalidation']['code'] == 'test_source_conflict', changed
        assert len(changed['tests']) == 2 and all(case['result']['passed'] for case in changed['tests'])
        report['checks'].append('guarded scene edit invalidates without mixing prepared sources')
        call(['undo', scene_path, '--project', project, '--transaction', scene_undo['transaction_id'],
              '--request-id', str(uuid.uuid4())], 'scene-undo')
        scene_undo = None

        jobs = []
        initial_bundle = None
        for index, (job_id, ticks, actions) in enumerate([
                ('advance', 60, [{'actions': {'advance': 1}}] * 60), ('idle', 30, [])]):
            session = debug(f'debug-start-{index}', {'operation': 'start', 'path': scene_path,
                            'request_id': str(uuid.uuid4()), 'seed': 17})
            if initial_bundle is None:
                initial_bundle = bundle('initial', session)
            control = {'session_id': session['identity']['session_id'], 'token': session['control_token'],
                       'generation': session['identity']['generation'], 'expected_tick': session['identity']['tick'],
                       'request_id': str(uuid.uuid4())}
            stepped = debug(f'debug-step-{index}', {'operation': 'step', 'control': control,
                            'ticks': ticks, 'actions': actions})
            assert stepped['passed'] is True, stepped
            endpoint = bundle(f'endpoint-{index}', stepped)
            jobs.append({'id': job_id, 'ticks': ticks, 'actions': actions,
                         'capture_ticks': [0, ticks // 2, ticks], 'expected_bundle': str(endpoint)})
        observed = call(['inspect', scene_path, '--project', project], 'capture-scene-before')
        scene_undo = apply_color('capture-scene-edit', observed, [0.95, 0.1, 0.1])
        changed_scene = call(['inspect', scene_path, '--project', project], 'capture-scene-after')
        assert observed['document_revision'] != changed_scene['document_revision']
        report['checks'].append('authored scene differs while native experiment/publication remains pinned')
        for backend in ['webgl', 'webgpu']:
            request = save(f'capture-{backend}.request.json', {
                'format': 'engine-capture-batch', 'version': 1, 'bundle': str(initial_bundle),
                'backend': backend, 'width': 640, 'height': 360, 'max_output_bytes': 16 * 1024 * 1024,
                'jobs': jobs})
            with (output / f'capture-{backend}.log').open('w') as log:
                subprocess.run(['node', str(ROOT / 'scripts/check-capture-batch.mjs'), '--request', str(request),
                                '--output', str(output / ('capture-' + backend))], stdout=log, stderr=log,
                               check=True, timeout=600)
            acceptance = json.loads((output / ('capture-' + backend) / 'acceptance.json').read_text())
            assert acceptance['passed'], acceptance
            report[backend] = acceptance
        report['checks'].append('both GPU backends match complete native snapshots/checkpoints and repeated PNG hashes')
        report['passed'] = True
    except BaseException as error:
        report['error'] = str(error)[:4096]
        raise
    finally:
        try:
            if scene_undo is not None:
                call(['undo', scene_path, '--project', project, '--transaction', scene_undo['transaction_id'],
                      '--request-id', str(uuid.uuid4())], 'final-scene-undo')
        finally:
            manifest.write_bytes(original_manifest)
            for path in cases:
                path.unlink(missing_ok=True)
            report['scene_restored'] = json.loads((project / scene_path).read_text()) == original_scene
            if not report['scene_restored']:
                report['passed'] = False
            save('report.json', report)
            if not report['scene_restored']:
                raise RuntimeError('Guarded undo did not restore the original fixture scene')


if __name__ == '__main__':
    main()
