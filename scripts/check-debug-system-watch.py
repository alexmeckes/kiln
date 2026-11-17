#!/usr/bin/env python3
"""Public watched-system acceptance and preparation of an existing debug fixture.

Build first: cargo build -p engine_cli --example debug_faults --locked.
--prepare-trials NEW_DIRECTORY only writes authored cases and a neutral brief.
--verify-trials DIRECTORY independently checks repaired cases with public scenarios.
No game project, Cargo build, or browser publication is created by this helper.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[1]
WORKER = ROOT / 'target/debug/examples/debug_faults'
ENTITY = '72000000-0000-4000-8000-000000000002'
COMPONENT = 'fixture.motion@1'
PATH = f'/scene/entities/{ENTITY}/components/{COMPONENT}'


def uid():
    return str(uuid.uuid4())


def scene(motion=None):
    return {'schema_version': 1, 'id': '72000000-0000-4000-8000-000000000001',
            'label': 'Motion fixture', 'entities': {ENTITY: {'label': 'Actor', 'parent': None,
            'components': {COMPONENT: motion or {'action': 'advance', 'multiplier': 1,
                                               'limit': None, 'intent': 0, 'position': 0}}}}}


def command(root, operation, request, ok=True):
    request_path = root / 'request.json'
    request_path.write_text(json.dumps(request))
    process = subprocess.run([str(WORKER), operation, '--project', str(root), '--request', str(request_path)],
                             capture_output=True, text=True, timeout=20)
    response = json.loads(process.stdout)
    assert response['ok'] == ok, response
    return response['result'] if ok else response['error']


def control(start, tick=0, generation=0):
    return {'session_id': start['identity']['session_id'], 'token': start['control_token'],
            'generation': generation, 'expected_tick': tick, 'request_id': uid()}


def prepare_trials(root):
    root.mkdir(parents=True, exist_ok=False)
    baseline = scene()
    for name, field, value in [('a', 'action', 'alternate'), ('b', 'multiplier', 0), ('c', 'limit', 0)]:
        candidate = json.loads(json.dumps(baseline))
        candidate['entities'][ENTITY]['components'][COMPONENT][field] = value
        (root / f'case-{name}.scene.json').write_text(json.dumps(candidate, indent=2) + '\n')
    runner = r'''#!/usr/bin/env python3
"""Run the existing fixture CLI and record bounded operation timing metadata."""
import datetime
import json
from pathlib import Path
import subprocess
import sys
import time
worker = @WORKER@
started = datetime.datetime.now(datetime.timezone.utc).isoformat()
began = time.monotonic()
command = sys.argv[1] if len(sys.argv) > 1 else None
operation = None
if '--request' in sys.argv:
    try:
        payload = json.loads(Path(sys.argv[sys.argv.index('--request') + 1]).read_text())
        operation = payload.get('operation')
    except (OSError, ValueError, IndexError):
        pass
exit_code = 1
try:
    exit_code = subprocess.run([worker, *sys.argv[1:]]).returncode
finally:
    record = {'started_utc': started, 'duration_seconds': time.monotonic() - began,
              'command': command, 'operation': operation, 'exit_code': exit_code}
    with Path(__file__).with_name('operations.jsonl').open('a') as output:
        output.write(json.dumps(record) + '\n')
sys.exit(exit_code)
'''
    runner_path = root / 'engine'
    runner_path.write_text(runner.replace('@WORKER@', repr(str(WORKER))))
    runner_path.chmod(0o755)
    brief = f'''Repair the three authored motion scenes in this directory using the existing debug_faults application.
Executable wrapper (use for all public engine operations): {runner_path}
The wrapper records command names, debug sub-operation names and timing only.
Source available for inspection: {ROOT / 'crates/engine_cli/examples/debug_faults.rs'}
Use public inspect/schema/debug/scenario/apply operations. Persistent scene fixes must use guarded apply.
Each scene should advance the Actor position by exactly one per tick while logical action `advance` is held.
Three held ticks must yield position 3; three empty ticks or `alternate` ticks must yield position 0.
The fixture starts at position 0 with no intent. Preserve its general motion pipeline and unrelated configuration.
Report evidence identifying the failing stage, authored fix, regression results, and bounded replay.
Record the time and tool calls used for your diagnosis/repair; coordinator builds are excluded.
'''
    (root / 'BRIEF.txt').write_text(brief)
    hashes = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in sorted(root.glob('case-*.scene.json'))}
    print(json.dumps({'prepared': str(root), 'brief': str(root / 'BRIEF.txt'), 'initial_scene_sha256': hashes}))


def verify_trials(root):
    checks = []
    for case in ['a', 'b', 'c']:
        actual = json.loads((root / f'case-{case}.scene.json').read_text())
        assert actual == scene(), f'Case {case} did not restore the complete expected authored scene or changed unrelated fields'
        for action, expected in [('advance', 3), ('alternate', 0), (None, 0)]:
            request = {'path': f'case-{case}.scene.json', 'seed': 17, 'ticks': 3,
                       'actions': [{'actions': {action: 1} if action else {}} for _ in range(3)],
                       'assertions': [{'path': PATH + '/position', 'op': 'eq', 'value': expected}]}
            result = command(root, 'scenario', request)
            assert result['passed'], result
            checks.append({'case': case, 'action': action, 'passed': True})
    print(json.dumps({'passed': True, 'checks': checks}, indent=2))


def acceptance():
    response = subprocess.run([str(WORKER), 'schema'], capture_output=True, text=True, timeout=20)
    schema = json.loads(response.stdout)['result']
    step = next(item for item in schema['debug_schema']['oneOf'] if item['properties']['operation']['const'] == 'step')
    assert step['properties']['actions']['maxItems'] == 10_000
    assert 'hold' not in step['properties']['actions']['items']['properties']
    assert 'hold' in schema['scenario_schema']['properties']['actions']['items']['properties']
    for item in schema['progress_schema']['oneOf']:
        if item['properties']['action']['const'] in ['capture', 'verify']:
            assert item['properties']['actions']['maxItems'] == 100_000
            assert 'hold' not in item['properties']['actions']['items']['properties']
    with tempfile.TemporaryDirectory(prefix='engine-debug-watch-') as directory:
        root = Path(directory)
        (root / 'main.scene.json').write_text(json.dumps(scene({'action': 'advance', 'multiplier': 1,
                                                               'limit': 0, 'intent': 0, 'position': 0})))
        call = lambda request, ok=True: command(root, 'debug', request, ok)
        config = {'selectors': [{'kind': 'component', 'entity': ENTITY,
                                'component': COMPONENT, 'pointer': pointer}
                               for pointer in ['/intent', '/position']]}
        starts = [call({'operation': 'start', 'request_id': uid(), 'path': 'main.scene.json', 'seed': 17})
                  for _ in range(2)]
        bundles = []
        for index, initial in enumerate(starts):
            request = {'operation': 'step', 'control': control(initial), 'ticks': 3,
                       'actions': [{'actions': {'advance': 1}} for _ in range(3)], 'watch': [PATH + '/position']}
            if index:
                rejected = call({**request, 'system_watch': {'selectors': [
                    {'kind': 'component', 'entity': ENTITY, 'component': 'fixture.authored@1'}]}}, ok=False)
                assert rejected['code'] == 'invalid_system_watch', rejected
                unchanged = call({'operation': 'status', 'session_id': initial['identity']['session_id']})
                assert unchanged['identity'] == initial['identity'] and unchanged['status'] == 'paused', unchanged
                # Reconsider the unadmitted payload with its still-unused control ID.
                request['system_watch'] = config
            result = call(request)
            assert result['passed'], result
            assert call(request) == result, 'Retry re-executed a committed watched step'
            assert call({'operation': 'replay', 'session_id': initial['identity']['session_id']})['passed']
            artifact = call({'operation': 'bundle', 'session_id': initial['identity']['session_id']})
            bundles.append(json.loads(Path(artifact['artifact']).read_text()))
        for field in ['checkpoint', 'snapshot', 'actions', 'tick_hashes']:
            assert bundles[0][field] == bundles[1][field], f'Complete {field} differs with tracing enabled'
        systems = {item['system']: item for item in bundles[1]['trace'][0]['systems']}
        route = systems['fixture.route']['watched']['changes']
        integrated = systems['fixture.integrate']['watched']['changes']
        constrained = systems['fixture.constrain']['watched']['changes']
        assert route[0]['selector_index'] == 0 and route[0]['after'] == {'status': 'present', 'value': 1}, route
        assert integrated[0]['selector_index'] == 1 and integrated[0]['after'] == {'status': 'present', 'value': 1}, integrated
        assert constrained[0]['selector_index'] == 1 and constrained[0]['after'] == {'status': 'present', 'value': 0}, constrained
        assert bundles[1]['trace'][0]['changes'] == [], 'Tick-level watch must retain legacy end-of-tick semantics'
        # A tiny diagnostic budget must still commit exactly the ordinary state.
        small = call({'operation': 'start', 'request_id': uid(), 'path': 'main.scene.json', 'seed': 17})
        tiny = {**config, 'max_value_bytes': 1, 'max_trace_bytes': 1024}
        result = call({'operation': 'step', 'control': control(small), 'ticks': 3,
                       'actions': [{'actions': {'advance': 1}} for _ in range(3)], 'system_watch': tiny})
        assert result['passed'], result
        artifact = call({'operation': 'bundle', 'session_id': small['identity']['session_id']})
        tiny_bundle = json.loads(Path(artifact['artifact']).read_text())
        assert tiny_bundle['checkpoint'] == bundles[0]['checkpoint']
        assert any(system.get('watched', {}).get('truncated') for system in tiny_bundle['trace'][0]['systems'])
        paging = call({'operation': 'start', 'request_id': uid(), 'path': 'main.scene.json', 'seed': 17})
        wide_config = {'selectors': [{'kind': 'component', 'entity': ENTITY, 'component': COMPONENT},
                                     {'kind': 'resource', 'resource': 'fixture.counter@1', 'pointer': '/value'}]}
        stepped = call({'operation': 'step', 'control': control(paging), 'ticks': 9,
                        'actions': [{'actions': {'advance': 1}} for _ in range(9)], 'system_watch': wide_config})
        assert stepped['passed'], stepped
        cursor, ticks, page_limited = None, [], False
        while True:
            page = call({'operation': 'trace', 'session_id': paging['identity']['session_id'],
                         'generation': 0, 'after_tick': cursor, 'limit': 9})
            page_limited |= page['page_limited']
            ticks.extend(record['tick'] for record in page['records'])
            cursor = page['next_after_tick']
            if not page['has_more']:
                break
            assert cursor == ticks[-1]
        assert page_limited and ticks == list(range(1, 10)), {'limited': page_limited, 'ticks': ticks}
        restored = call({'operation': 'restore', 'control': control(paging, 9), 'name': 'initial'})
        assert restored['identity']['generation'] == 1
        stale = call({'operation': 'trace', 'session_id': paging['identity']['session_id'],
                      'generation': 0, 'after_tick': cursor, 'limit': 9}, ok=False)
        assert stale['code'] == 'stale_observation', stale
        print(json.dumps({'passed': True, 'checks': ['later writer boundary evidence', 'legacy tick watch unchanged',
              'complete checkpoint/snapshot/input/hash equality with tracing off/on', 'authoring-only selector rejected before admission without quarantine', 'exact retry', 'full replay',
              'tiny-budget truncation retains complete checkpoint', 'public ordinary input schema excludes scenario holds',
              'adaptive nine-record trace paging drains all ticks with stale-generation rejection']}, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--prepare-trials', type=Path)
    group.add_argument('--verify-trials', type=Path)
    args = parser.parse_args()
    if args.prepare_trials:
        prepare_trials(args.prepare_trials.resolve())
    elif args.verify_trials:
        verify_trials(args.verify_trials.resolve())
    else:
        acceptance()


if __name__ == '__main__':
    main()
