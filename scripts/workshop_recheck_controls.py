"""Invalidate a feedback worker after admission, using only its disposable game copy."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Event


def verify_invalidation(engine, project, output, environment, run_owned):
    source = project / 'game/src/lib.rs'
    original = source.read_bytes()
    start = b'fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {'
    if original.count(start) != 1:
        raise ValueError('Expected one Workshop startup system')
    request = output / 'invalidation-request.json'
    request.write_text(json.dumps({'path': 'scenes/main.scene.json', 'ticks': 0,
                                  'assertions': [{'path': '/tick', 'op': 'eq', 'value': 0}],
                                  'response': {'mode': 'compact'}}))
    command = [engine, 'feedback', '--project', project, '--request', request, '--timeout-ms', '30000']
    outcomes = {}
    with tempfile.TemporaryDirectory(prefix='recheck-', dir=source.parent) as inputs:
        dependency = Path(inputs) / 'rules.data'
        dependency.write_bytes(b'one')
        hook = '''
        const _: &[u8] = include_bytes!("DEPENDENCY");
        let gate = std::path::PathBuf::from(std::env::var_os("WORKSHOP_RECHECK_GATE").unwrap());
        std::fs::write(gate.join("admitted"), b"ready").unwrap();
        while !gate.join("release").exists() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
'''.replace('DEPENDENCY', dependency.relative_to(source.parent).as_posix()).encode()
        instrumented = original.replace(start, start + hook)
        expected_source = instrumented
        source.write_bytes(instrumented)
        try:
            for label in ('unchanged', 'source', 'dependency'):
                gate = output / ('invalidation-' + label)
                gate.mkdir()
                stopped = Event()

                def edit_after_admission():
                    nonlocal expected_source
                    while not stopped.wait(.02):
                        if not (gate / 'admitted').exists():
                            continue
                        try:
                            if label == 'unchanged':
                                return
                            path = source if label == 'source' else dependency
                            before = instrumented if label == 'source' else b'one'
                            replacement = instrumented.replace(b'b"ready"', b'b"other"') if label == 'source' else b'two'
                            if path.read_bytes() != before or before == replacement or len(before) != len(replacement):
                                raise RuntimeError(f'Unexpected input to {label} invalidation')
                            info = path.stat()
                            path.write_bytes(replacement)
                            if label == 'source':
                                expected_source = replacement
                            os.utime(path, ns=(info.st_atime_ns, info.st_mtime_ns))
                        finally:
                            (gate / 'release').touch()
                        return

                with ThreadPoolExecutor(max_workers=1) as monitor:
                    mutation = monitor.submit(edit_after_admission)
                    try:
                        completed = run_owned(command, 5400, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                              env={**environment, 'WORKSHOP_RECHECK_GATE': str(gate),
                                                   'WORKSHOP_CARGO_LOG': str(gate / 'cargo.log')})
                    finally:
                        stopped.set()
                        mutation.result()
                (gate / 'result.json').write_bytes(completed.stdout)
                (gate / 'stderr.log').write_bytes(completed.stderr)
                response = json.loads(completed.stdout)
                if not (gate / 'admitted').exists():
                    raise RuntimeError(f'{label} never reached Workshop startup; inspect {gate}')
                if label == 'unchanged':
                    passed = completed.returncode == 0 and response.get('result', {}).get('passed')
                else:
                    error = response.get('error', {})
                    passed = (completed.returncode != 0 and error.get('code') == 'debug_worker_rejected'
                              and error.get('details', {}).get('code') == 'build_inputs_changed')
                if not passed:
                    raise RuntimeError(f'Unexpected {label} outcome; inspect {gate}')
                outcomes[label] = 'passed' if label == 'unchanged' else 'build_inputs_changed'
                if label == 'source':
                    if source.read_bytes() != expected_source:
                        raise RuntimeError('Concurrent edit to Workshop source')
                    source.write_bytes(instrumented)
                    expected_source = instrumented
        finally:
            if source.read_bytes() != expected_source:
                raise RuntimeError('Preserving concurrent edit to Workshop source')
            source.write_bytes(original)
    return outcomes
