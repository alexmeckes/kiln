"""Invalidate a feedback worker after admission, using only its disposable game copy."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Event


def launched_path(project, gate, expected_name):
    launched = Path((gate / 'worker-path').read_text())
    if launched.name != expected_name or not launched.resolve(strict=True).is_relative_to(
            (project / '.engine/target').resolve(strict=True)):
        raise RuntimeError(f'Expected a private Workshop {expected_name}, got {launched}')
    return launched


def replace_executable(project, gate, label, cleanup):
    name = 'engine_project' if label == 'direct-executable' else '.engine-feedback-worker'
    launched = launched_path(project, gate, name)
    path = launched.with_name('engine_project') if label == 'cargo-executable' else launched
    if path.is_symlink() or not path.is_file():
        raise RuntimeError(f'Unexpected Workshop executable: {path}')
    directory = Path(cleanup.enter_context(tempfile.TemporaryDirectory(dir=path.parent)))
    backup = directory / 'original'
    os.link(path, backup)
    replacement = directory / 'replacement'
    marker = b'Workshop invalidation control'
    replacement.write_bytes(marker)
    os.replace(replacement, path)

    def restore_executable():
        if path.is_symlink() or path.read_bytes() != marker:
            raise RuntimeError(f'Preserving concurrent edit to {path}')
        os.replace(backup, path)

    cleanup.callback(restore_executable)


def verify_invalidation(engine, project, output, environment, run_owned, *, check_timeout=False,
                        check_direct=False):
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
        if !gate.join("warming").exists() {
            std::fs::write(gate.join("worker-path"), std::env::current_exe().unwrap().to_str().unwrap()).unwrap();
            std::fs::write(gate.join("admitted"), b"ready").unwrap();
            while !gate.join("release").exists() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
'''.replace('DEPENDENCY', dependency.relative_to(source.parent).as_posix()).encode()
        instrumented = original.replace(start, start + hook)
        expected_source = instrumented
        source.write_bytes(instrumented)
        try:
            executable_controls = ['cargo-executable', 'launch-link'] if sys.platform == 'darwin' else []
            labels = ['unchanged', *executable_controls, 'source', 'dependency']
            if check_direct and sys.platform == 'darwin':
                # The instrumented source produces a new binary. Both rejected
                # requests precede the success that remembers a warm launch link.
                labels = ['direct-source', 'direct-executable', *labels]
                executable_controls.append('direct-executable')
            if check_timeout:
                labels.append('timeout')
            for label in labels:
                gate = output / ('invalidation-' + label)
                gate.mkdir()
                stopped = Event()

                def edit_after_admission():
                    nonlocal expected_source
                    while not stopped.wait(.02):
                        if not (gate / 'admitted').exists():
                            continue
                        if label == 'timeout':
                            return  # Keep startup blocked until the supervisor kills this worker.
                        try:
                            if label == 'unchanged':
                                return
                            if label in executable_controls:
                                replace_executable(project, gate, label, cleanup)
                                return
                            if label == 'direct-source':
                                launched_path(project, gate, 'engine_project')
                            edits_source = label in ('source', 'direct-source')
                            path = source if edits_source else dependency
                            before = instrumented if edits_source else b'one'
                            replacement = instrumented.replace(b'b"ready"', b'b"other"') if edits_source else b'two'
                            if path.read_bytes() != before or before == replacement or len(before) != len(replacement):
                                raise RuntimeError(f'Unexpected input to {label} invalidation')
                            info = path.stat()
                            path.write_bytes(replacement)
                            if edits_source:
                                expected_source = replacement
                            os.utime(path, ns=(info.st_atime_ns, info.st_mtime_ns))
                        finally:
                            (gate / 'release').touch()
                        return

                with ExitStack() as cleanup, ThreadPoolExecutor(max_workers=1) as monitor:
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
                elif label == 'timeout':
                    expected_code = 'debug_timeout'
                    passed = completed.returncode != 0 and response.get('error', {}).get('code') == expected_code
                else:
                    error = response.get('error', {})
                    expected_code = 'feedback_build_changed' if label in executable_controls else 'build_inputs_changed'
                    passed = (completed.returncode != 0 and error.get('code') == 'debug_worker_rejected'
                              and error.get('details', {}).get('code') == expected_code)
                if not passed:
                    raise RuntimeError(f'Unexpected {label} outcome; inspect {gate}')
                outcomes[label] = 'passed' if label == 'unchanged' else expected_code
                if label in ('source', 'direct-source'):
                    if source.read_bytes() != expected_source:
                        raise RuntimeError('Concurrent edit to Workshop source')
                    source.write_bytes(instrumented)
                    expected_source = instrumented
        finally:
            if source.read_bytes() != expected_source:
                raise RuntimeError('Preserving concurrent edit to Workshop source')
            source.write_bytes(original)
    return outcomes
