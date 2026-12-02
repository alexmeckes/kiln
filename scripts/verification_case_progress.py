"""Read advisory per-case notices while the pinned native worker is still running."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sys
import tempfile
import threading

from verification_diagnostics import scenario_failure_causes, scenario_rerun


def case_event(row, case, paths, engine, project, timeout):
    case_id = case['id']
    if row.get('id') != case_id or row.get('outcome') not in ('passed', 'failed', 'error'):
        raise ValueError('Unexpected case progress record')
    path = paths[case_id]
    event = {'engine_progress': True, 'phase': 'native_scenario', 'status': row['outcome'],
             'scenario': path[:1024], 'id': case_id, 'provisional': True}
    if event['scenario'] != path:
        event['scenario_truncated'] = True
    if row['outcome'] != 'passed':
        checkpoints = {case_id} if case['scenario'].get('checkpoint_at') is not None else set()
        causes, _ = scenario_failure_causes([row], paths, checkpoints, compare_states=False)
        if row.get('details_truncated') or (row.get('result') or {}).get('response', {}).get('truncated'):
            event['details_truncated'] = True
        if causes:
            event['cause'] = causes[0]
        rerun = scenario_rerun(engine, project, path, timeout, case['scenario'].get('ticks', 1))
        if rerun:
            event['rerun'] = rerun['command']
    return event


def encoded_notice(event):
    # ChildProgress forwards lines of at most 8192 bytes. Paths and non-ASCII
    # assertion previews may expand beyond that even after field-level bounds.
    def encode():
        return json.dumps(event, ensure_ascii=False, separators=(',', ':'))
    line = encode()
    for optional in ('rerun', 'cause'):
        if len(line.encode('utf-8')) <= 8192:
            break
        event.pop(optional, None)
        event['details_truncated'] = True
        line = encode()
    return line


@contextmanager
def watch_cases(group, paths, engine, project, timeout, announced=None):
    # The private directory is fresh for each batch. Numeric slots refer to the
    # prepared input order; a worker publishes each file by an atomic rename.
    # `announced` holds case ids already noticed: a batch retried after the
    # worker's output limit reruns cases its rejected attempt may have announced.
    announced = set() if announced is None else announced
    with tempfile.TemporaryDirectory(prefix='engine-verify-cases-') as temp:
        directory = Path(temp)
        stop = threading.Event()

        def follow():
            for index, case in enumerate(group):
                path = directory / f'{index}.json'
                while not path.exists():
                    if stop.wait(0.05) and not path.exists():
                        # Older workers return the normal final envelope only.
                        return
                try:
                    if path.stat().st_size > 80 * 1024:
                        raise ValueError('Case exceeds compact progress limit')
                    row = json.loads(path.read_bytes())
                    event = case_event(row, case, paths, engine, project, timeout)
                    if case['id'] not in announced:
                        print(encoded_notice(event), file=sys.stderr, flush=True)
                        announced.add(case['id'])
                    path.unlink()
                except (OSError, ValueError, KeyError, TypeError) as error:
                    print(f'Live scenario progress unavailable: {error}', file=sys.stderr, flush=True)
                    return

        observer = threading.Thread(target=follow, name='native-case-progress')
        observer.start()
        try:
            yield dict(os.environ, ENGINE_VERIFY_CASE_PROGRESS_DIR=temp)
        finally:
            stop.set()
            observer.join()
