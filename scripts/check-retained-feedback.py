#!/usr/bin/env python3
"""Check verified Workshop feedback with absent, empty and populated cache directories."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import time

from build_storage import finish_proof
from evidence_storage import require_evidence_budget

support = runpy.run_path(str(Path(__file__).with_name('check-workshop-feedback-session.py')))
workshop, require = support['workshop'], support['require']


@contextmanager
def replaced(path, data):
    require(path.is_file() and not path.is_symlink(), f'Expected a regular file: {path}')
    original = path.read_bytes()
    path.write_bytes(data)
    try:
        yield
    finally:
        require(path.read_bytes() == data, f'Preserving a concurrent edit to {path}')
        path.write_bytes(original)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--owned-project', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--engine', type=Path, default=workshop['ROOT'] / 'target/debug/engine')
    args = parser.parse_args()
    require_evidence_budget()
    root, out, engine = (path.resolve() for path in (args.owned_project, args.output, args.engine))
    require(os.name == 'posix' and not out.is_relative_to(root), 'Use POSIX and an external output directory')
    require(not root.is_relative_to(workshop['SOURCE']) and not workshop['SOURCE'].is_relative_to(root)
            and (root / workshop['RULE']).read_bytes() == (workshop['SOURCE'] / workshop['RULE']).read_bytes(),
            'Use an idle disposable Workshop copy')
    target = root / '.engine/target'
    require(not os.path.lexists(target), 'Retire the disposable compiler cache before the proof')
    status_path = root / '.engine/build-status-dev.json'
    # Serialize diagnostic mutations between proof clients of the same idle fixture.
    import fcntl
    with status_path.open('rb') as guard:
        fcntl.flock(guard, fcntl.LOCK_EX)
        run_proof(root, out, engine, target, status_path)


def check_guarded_metadata_edit(out, source, bundle, blocked, env, call_author):
    # A guarded request must reject an edit during locked metadata even
    # when a damaged publication would normally send it to the compiler.
    scene_name = 'scenes/main.scene.json'
    guarded = out / 'guarded-layout.json'
    guarded.write_text(json.dumps({'operation': 'inspect', 'path': scene_name}))
    inspected = call_author(guarded, env)['result']
    scene = inspected['result']
    guarded.write_text(json.dumps({
        'operation': 'ui_layout_batch',
        'context': inspected['context'],
        'request': {
            'validation_catalog': scene['validation_catalog'],
            'queries': [{'query': {'scene': scene_name, 'viewport': [390, 844]},
                         'document_revision': scene['document_revision']}],
        },
    }))
    original = source.read_bytes()
    addition = out / 'metadata-edit.txt'
    addition.write_bytes(b'\n// Workshop edit during dependency resolution\n')
    with replaced(bundle / 'provenance.json', b'{}'):
        try:
            before = blocked.stat().st_size
            reply = call_author(guarded, {
                **env, 'WORKSHOP_EDIT_AFTER_METADATA': str(source), 'WORKSHOP_METADATA_EDIT': str(addition)})
            require(source.read_bytes() == original + addition.read_bytes(), 'Metadata edit did not run')
            require(not reply['ok'] and reply['error']['code'] == 'native_authoring_context_conflict'
                    and blocked.stat().st_size == before, 'Guarded request attempted to compile changed inputs')
        finally:
            current = source.read_bytes()
            if current != original:
                require(current == original + addition.read_bytes(), f'Preserving concurrent edit to {source}')
                source.write_bytes(original)


def run_proof(root, out, engine, target, status_path):
    status_bytes = status_path.read_bytes()
    status = json.loads(status_bytes)
    selected_path = root / '.engine/build-status.json'
    selected_bytes = selected_path.read_bytes()
    selected = json.loads(selected_bytes)
    require(selected.get('build_id') == status.get('build_id'), 'Select the disposable dev publication first')
    bundle = root / '.engine/builds' / status['build_id']
    require(status['status'] == 'ready' and status['profile'] == 'dev'
            and (root / '.engine/builds').resolve() == bundle.resolve().parent
            and Path(status['native']) == bundle / 'engine_project', 'Expected a ready local dev publication')
    out.mkdir()
    shim = out / 'cargo'
    shim.write_text('''#!/bin/sh
case " $* " in
  *" build "*) echo blocked >> "$BLOCKED_BUILD"; exit 91 ;;
  *" metadata "*)
    if [ -n "$WORKSHOP_EDIT_AFTER_METADATA" ]; then
      "$REAL_CARGO" "$@" || exit $?
      cat "$WORKSHOP_METADATA_EDIT" >> "$WORKSHOP_EDIT_AFTER_METADATA"
      exit $?
    fi ;;
esac
exec "$REAL_CARGO" "$@"
''')
    shim.chmod(0o755)
    blocked = out / 'build-attempts'
    blocked.touch()
    env = {**os.environ, 'PATH': str(out) + os.pathsep + os.environ['PATH'], 'REAL_CARGO': shutil.which('cargo'),
           'BLOCKED_BUILD': str(blocked), 'CARGO_NET_OFFLINE': 'true'}
    env.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    env.pop('WORKSHOP_EDIT_AFTER_METADATA', None)
    case_path = root / 'tests/focus-active.scenario.json'
    case = json.loads(case_path.read_bytes())
    report = {'build_id': status['build_id'], 'passed': False}

    def call(command, args, log, *, environment=env):
        result = workshop['run_owned']([engine, command, '--project', root, *args], 180,
                                       env=environment, stdout=subprocess.PIPE, stderr=log)
        return json.loads(result.stdout)

    try:
        with (out / 'commands.log').open('wb') as log:
            # Run the published application's ordinary scenario directly as the reference.
            ref = workshop['run_owned']([status['native'], 'scenario', '--project', root, '--request', case_path],
                                        180, env=env, stdout=subprocess.PIPE, stderr=log)
            expected = json.loads(ref.stdout)['result']
            require(expected['passed'] and expected['continuation']['passed'], 'Reference scenario failed')
            def check(result, route):
                require(result['build_route'] == route and result['build_id'] == status['build_id']
                        and result['worker_launch'] == 'publication' and result['scenario'] == expected
                        and result['native_sha256'] == status['provenance']['payloads']['native']
                        and result['timings_ms']['native_cargo'] == 0, 'Unexpected publication or scenario result')
            with support['client'](engine, root, env, log) as ask:
                for label, route in [('first_session', 'publication'), ('repeat_session', 'reused')]:
                    start = time.perf_counter()
                    reply = ask(case)
                    report[label + '_seconds'] = time.perf_counter() - start
                    require(reply['ok'], str(reply))
                    check(reply['result'], route)
            start = time.perf_counter()
            check(call('feedback', ['--request', case_path, '--timeout-ms', '120000'], log)['result'], 'publication')
            report['one_shot_seconds'] = time.perf_counter() - start
            batch_path = out / 'batch.json'
            batch_path.write_text(json.dumps({'cases': [{'id': 'focus', 'scenario': case}]}))
            batch = call('feedback', ['--request', batch_path, '--batch', '--timeout-ms', '120000'], log)['result']
            require(batch['build_route'] == 'publication' and batch['cases'][0]['result'] == expected,
                    'Batch diverged from the published scenario')
            author_request = out / 'author-discover.json'
            author_request.write_text(json.dumps({'operation': 'discover', 'request': {
                'operation': 'get', 'kind': 'action', 'name': 'focus'}}))
            def author():
                return call('native-authoring', ['--request', author_request], log)
            authored = author()['result']
            require(authored['build_route'] == 'publication' and authored['build_id'] == status['build_id']
                    and authored['context']['native_sha256'] == status['provenance']['payloads']['native']
                    and authored['timings_ms']['native_cargo'] == 0 and authored['result']['value'],
                    'Native authoring failed to use the verified game worker')
            report['native_authoring'] = 'discovered Focus using the verified publication'
            target.mkdir()
            empty = call('feedback', ['--request', case_path], log)
            require(empty['ok'], f"Feedback with an empty compiler cache failed: {empty.get('error')}")
            check(empty['result'], 'publication')
            require(not any(target.iterdir()), 'Feedback populated the empty compiler cache')
            marker = target / 'existing-cache-entry'
            marker.write_bytes(b'preserve')
            cached_author = author()['result']
            require(cached_author['build_route'] == 'publication' and cached_author['context'] == authored['context']
                    and cached_author['result'] == authored['result'], 'Cache presence changed native authoring')
            with support['client'](engine, root, env, log) as ask:
                check(ask(case)['result'], 'publication')
                check(ask(case)['result'], 'reused')
            require(list(target.iterdir()) == [marker] and marker.read_bytes() == b'preserve',
                    'Publication reuse changed the existing cache')
            marker.unlink()
            target.rmdir()
            report['cache_directories'] = ['absent', 'empty', 'populated']
            require(blocked.stat().st_size == 0, 'Current publication attempted compilation')
            source = root / workshop['RULE']
            def call_author(path, environment):
                return call('native-authoring', ['--request', path], log, environment=environment)
            check_guarded_metadata_edit(out, source, bundle, blocked, env, call_author)
            report['guarded_metadata_edit'] = 'original context rejected before fallback compilation'
            for label, path, data in [('stale_rust', source, source.read_bytes() + b'\n// stale\n'),
                                      ('corrupt_bundle', bundle / 'provenance.json', b'{}')]:
                with replaced(path, data):
                    before = blocked.stat().st_size
                    reply = call('feedback', ['--request', case_path], log)
                    require(not reply['ok'] and reply['error']['code'] == 'build_failed'
                            and blocked.stat().st_size > before, f'{label} must reach the blocked compiler')
                    before = blocked.stat().st_size
                    reply = author()
                    require(not reply['ok'] and reply['error']['code'] == 'build_failed'
                            and blocked.stat().st_size > before, f'{label} must recompile for native authoring')
                    report[label] = 'feedback and authoring rejected reuse and attempted ordinary compilation'
            # An idle session must also discard its pin before a later callback.
            with support['client'](engine, root, env, log) as ask:
                check(ask(case)['result'], 'publication')
                with replaced(bundle / 'provenance.json', b'{}'):
                    before = blocked.stat().st_size
                    reply = ask(case)
                    require(not reply['ok'] and reply['error']['code'] == 'build_failed'
                            and blocked.stat().st_size > before, 'Session ran a damaged publication')
                check(ask(case)['result'], 'publication')
                report['session_recovery'] = 'rejected damaged publication, readmitted restored bundle'
            require(status_path.read_bytes() == status_bytes and selected_path.read_bytes() == selected_bytes
                    and not os.path.lexists(target)
                    and not (bundle / '.engine-feedback-worker').exists(), 'Publication or storage changed')
            report['state_hash'] = expected['state_hash']
            report['passed'] = True
    finally:
        report['cleanup'] = finish_proof(root)
        report['passed'] &= not report['cleanup'].get('cleanup_failed')
        (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        require_evidence_budget()
        require(not report['cleanup'].get('cleanup_failed'), str(report['cleanup']))


if __name__ == '__main__':
    main()
