#!/usr/bin/env python3
"""Verify a small native player fixture and exact Wasm save continuation.

The fixture reuses the SDK target directory. Its output owns only reports,
packaged resources, saves and Wasm bindings; it never creates a game project.
"""

import argparse
from contextlib import suppress
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import time

from build_storage import finish_proof, require_build_space
from native_desktop import require_unlocked_desktop

ROOT = Path(__file__).resolve().parents[1]
FIXTURE_SOURCES = (
    'crates/engine_runtime/examples/support/native_player.rs',
    'crates/engine_runtime/examples/native_player.rs',
    'crates/engine_desktop/examples/native_fixture.rs',
    'scripts/check-native-player.py',
    'Cargo.lock',
)

# The comparison deliberately runs in JavaScript, just like browser JSON
# transport: Rust's integer/float JSON variants must not weaken full-state parity.
PARITY_SCRIPT = """import { createRequire } from 'node:module';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import assert from 'node:assert/strict';

const [output] = process.argv.slice(2);
const readJson = (name) => JSON.parse(readFileSync(join(output, name), 'utf8'));
const require = createRequire(join(output, 'pkg', 'package.json'));
const bindings = require(join(output, 'pkg', 'native_player.js'));
const scene = readFileSync(join(output, 'resources', 'player', 'scene.json'), 'utf8');
const reports = [];

for (const file of ['native.json', 'relaunch.json']) {
  const native = readJson(file);
  assert.equal(native.passed, true);
  assert.equal(native.trace_truncated, false, 'Complete native trace is required');
  const trace = JSON.stringify(native.trace);
  const actual = JSON.parse(file === 'native.json'
    ? bindings.replay_native_player(scene, trace)
    : bindings.replay_native_player_from_save(
        scene, trace, readFileSync(join(output, 'saved-envelope.json'), 'utf8')));
  assert.equal(actual.passed, true);
  assert.deepEqual(actual.states, native.trace.map((entry) => entry.state));
  reports.push({ file, states: actual.states.length });
  writeFileSync(join(output, file.replace('.json', '-wasm.json')), JSON.stringify(actual));
}
writeFileSync(join(output, 'parity.json'), JSON.stringify({ passed: true, reports }, null, 2));
"""


@dataclass(frozen=True)
class Artifacts:
    native: Path
    replay: Path
    wasm: Path
    bindgen: Path

    @classmethod
    def sdk(cls):
        suffix = '.exe' if os.name == 'nt' else ''
        examples = ROOT / 'target' / 'debug' / 'examples'
        return cls(
            native=examples / f'native_fixture{suffix}',
            replay=examples / f'native_player{suffix}',
            wasm=ROOT / 'target/wasm32-unknown-unknown/release/examples/native_player.wasm',
            bindgen=ROOT / '.tools' / 'bin' / f'wasm-bindgen{suffix}',
        )


def check(condition, message):
    """Keep acceptance assertions enabled even when Python is invoked with -O."""
    if not condition:
        raise AssertionError(message)


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n', encoding='utf-8')


def read_json(path):
    return json.loads(path.read_text(encoding='utf-8'))


def sha256_file(path):
    digest = hashlib.sha256()
    with path.open('rb') as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def source_hashes():
    return {relative: sha256_file(ROOT / relative) for relative in FIXTURE_SOURCES}


def artifact_identity(path):
    return {'path': str(path), 'bytes': path.stat().st_size, 'sha256': sha256_file(path)}


def stop_process_group(child):
    """Reap this proof's process tree before any cache maintenance can run."""
    if os.name == 'nt':
        if child.poll() is None:
            subprocess.run(
                ['taskkill', '/PID', str(child.pid), '/T', '/F'],
                capture_output=True, timeout=15, check=False,
            )
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)
        return

    # The leader may already have exited while descendants still own its fresh
    # process group. Clean that group on both successful and failed commands.
    with suppress(ProcessLookupError):
        os.killpg(child.pid, signal.SIGTERM)
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        try:
            os.killpg(child.pid, 0)
        except ProcessLookupError:
            break
        time.sleep(0.02)
    else:
        with suppress(ProcessLookupError):
            os.killpg(child.pid, signal.SIGKILL)
    if child.poll() is None:
        child.wait(timeout=5)


def run_command(output, command, name, timeout=600, require_success=True):
    """Log one command and own compiler/device descendants through finally."""
    process_options = (
        {'creationflags': subprocess.CREATE_NEW_PROCESS_GROUP}
        if os.name == 'nt' else {'start_new_session': True}
    )
    log_path = output / f'{name}.log'
    with log_path.open('w', encoding='utf-8') as log:
        with subprocess.Popen(
            [str(argument) for argument in command], cwd=ROOT,
            stdout=log, stderr=subprocess.STDOUT, **process_options,
        ) as child:
            try:
                status = child.wait(timeout=timeout)
            finally:
                stop_process_group(child)
    if require_success:
        check(status == 0, f'{name} exited {status}; see {log_path}')
    return status


def build_fixture(output):
    run_command(output, [
        'cargo', 'build', '-p', 'engine_desktop', '--features', 'native',
        '--example', 'native_fixture', '--locked',
    ], 'build-native')
    run_command(output, [
        'cargo', 'build', '-p', 'engine_runtime', '--example', 'native_player', '--locked',
    ], 'build-replay')
    run_command(output, [
        'cargo', 'build', '-p', 'engine_runtime', '--example', 'native_player',
        '--release', '--target', 'wasm32-unknown-unknown', '--locked',
    ], 'build-wasm')


def prepare_fixture(output, artifacts):
    resources = output / 'resources'
    run_command(output, [artifacts.replay, '--prepare', resources], 'prepare')
    run_command(output, [
        artifacts.bindgen, artifacts.wasm, '--target', 'nodejs', '--out-dir', output / 'pkg',
    ], 'bindgen')
    write_json(output / 'pkg/package.json', {'type': 'commonjs'})
    return resources


def initial_script():
    # First neutral sample acknowledges initial capture reset. Quick pointer
    # ownership, pause, saved input history and a post-load fresh key are explicit.
    return [
        {'op': 'step'},
        {'op': 'pointer', 'x': 630, 'y': 270},
        {'op': 'wheel', 'delta': [0, -1], 'lines': True},
        {'op': 'key', 'code': 'KeyD', 'down': True},
        *[{'op': 'step'} for _ in range(3)],
        {'op': 'key', 'code': 'KeyD', 'down': False},
        {'op': 'step'},
        {'op': 'pointer', 'x': 100, 'y': 90},
        {'op': 'button', 'down': True},
        {'op': 'step'},
        {'op': 'button', 'down': False},
        {'op': 'step'},
        {'op': 'save'},
        {'op': 'step'},
        {'op': 'pause', 'paused': True},
        {'op': 'step'},
        {'op': 'load'},
        {'op': 'step'},
        {'op': 'pause', 'paused': False},
        {'op': 'step'},
        {'op': 'key', 'code': 'KeyD', 'down': True},
        {'op': 'step'},
        {'op': 'key', 'code': 'KeyD', 'down': False},
        {'op': 'step'},
        {'op': 'resize', 'width': 800, 'height': 450},
        {'op': 'step'},
    ]


def relaunch_script():
    return [
        {'op': 'load'},
        {'op': 'step'},
        {'op': 'pause', 'paused': False},
        {'op': 'step'},
        {'op': 'key', 'code': 'KeyA', 'down': True},
        *[{'op': 'step'} for _ in range(4)],
    ]


def run_player(output, common, script, name, script_name):
    require_unlocked_desktop()
    script_path = output / script_name
    report_path = output / f'{name}.json'
    write_json(script_path, script)
    run_command(output, [
        *common, '--script', script_path, '--report', report_path,
    ], name, timeout=90)
    report = read_json(report_path)
    check(report['passed'], report.get('error'))
    check(report['frames'] > 0, f'{name}: native renderer did not present frames')
    check(report['presented_frames'] > 0, f'{name}: native GPU did not present a frame')
    check(report['trace_truncated'] is False, f'{name}: native trace was truncated')
    check(bool(report['trace']), f'{name}: native trace was empty')
    return report


def check_native_behavior(native):
    check(native['physical_key_events'] == 0 and native['physical_mouse_events'] == 0,
          'Scripted acceptance must not admit live OS gameplay input')
    audio = native['audio']
    check(audio['callbacks'] > 0 and audio['nonzero_samples'] > 0, audio)
    check(audio['device_errors'] == 0, audio)
    resource = 'fixture.native_observations@1'
    state = native['final']['snapshot']['resources'][resource]
    check(state['confirmations'] == 1, state)
    trace = native['trace']
    check(all(value == 0 for value in trace[0]['operation']['input']['actions'].values()),
          'The first scripted sample must be neutral')
    moved = [
        item['operation']['input']['actions'].get('move', 0)
        for item in trace if item['operation']['op'] == 'step'
    ]
    check(moved.count(1) >= 4, f'Expected keyboard movement before and after load: {moved}')
    check(all(item['operation']['input']['actions'].get('pointer_x', 0) == 0
              for item in trace if item['operation']['op'] == 'step'),
          'A 3D camera must not produce a world-XY PointerAxis value')
    wheel_values = [item['operation']['input']['actions'].get('wheel', 0)
                    for item in trace if item['operation']['op'] == 'step']
    check(sum(abs(value - 0.24) < 1e-6 for value in wheel_values) == 1,
          'Native line wheel must map to downward 24 logical pixels exactly once')
    check(any(abs(item['operation']['input']['actions'].get('aim_x', 0)) > 0.01
              for item in trace if item['operation']['op'] == 'step'),
          'A 3D camera must map the real outside-UI cursor onto its authored XZ plane')
    paused_checks = 0
    load_checks = 0
    for index, item in enumerate(trace[:-1]):
        operation = item['operation']
        if operation == {'op': 'pause', 'paused': True}:
            following = trace[index + 1]
            check(following['operation']['op'] == 'step', 'Pause must be followed by a sampled step')
            before = item['state']['snapshot']
            after = following['state']['snapshot']
            check(before['resources'][resource] == after['resources'][resource], 'Paused step ran fixture gameplay')
            check(before['scene'] == after['scene'], 'Paused step moved scene entities')
            paused_checks += 1
        if operation['op'] == 'load':
            check(
                item['state']['snapshot']['resources']['engine.player_pause@1']['paused'],
                'Restored native save did not enter paused state',
            )
            load_checks += 1
    check(paused_checks > 0 and load_checks > 0, 'Missing pause/load observations')


def retain_saved_envelope(output):
    saves = [read_json(path) for path in (output / 'saves').glob('*.json')]
    check(len(saves) == 1, f'Expected one app-scoped save, found {len(saves)}')
    (output / 'saved-envelope.json').write_text(saves[0]['json'], encoding='utf-8')


def compare_wasm(output):
    script = output / 'check-parity.mjs'
    script.write_text(PARITY_SCRIPT, encoding='utf-8')
    run_command(output, ['node', script, output], 'parity')
    parity = read_json(output / 'parity.json')
    check(parity['passed'], 'Wasm replay did not pass')
    return parity


def check_package_integrity(output, resources, binary):
    # Integrity must fail before constructing any native window or audio device.
    damaged = output / 'corrupt'
    shutil.copytree(resources, damaged)
    (damaged / 'player/scene.json').write_text('{}', encoding='utf-8')
    status = run_command(output, [
        binary, '--resources', damaged, '--verify',
    ], 'corrupt', timeout=20, require_success=False)
    diagnostic = (output / 'corrupt.log').read_text(encoding='utf-8')
    check(status != 0 and 'integrity' in diagnostic, 'Corrupt package was not rejected by integrity admission')


def execute_proof(output, skip_build, report):
    require_unlocked_desktop()
    require_build_space(ROOT)
    artifacts = Artifacts.sdk()
    report['source_sha256'] = source_hashes()
    if not skip_build:
        build_fixture(output)
    report['build_ran'] = not skip_build
    report['build_freshness'] = (
        'Built fixture executables and release Wasm during this proof'
        if not skip_build else 'Not established: --skip-build uses existing SDK artifacts'
    )
    resources = prepare_fixture(output, artifacts)
    report['artifacts'] = {
        'native_player': artifact_identity(artifacts.native),
        'native_replay': artifact_identity(artifacts.replay),
        'wasm_source': artifact_identity(artifacts.wasm),
        'wasm_bound': artifact_identity(output / 'pkg/native_player_bg.wasm'),
    }
    common = [artifacts.native, '--resources', resources, '--data-dir', output / 'saves']
    run_command(output, [*common, '--verify'], 'verify')
    native = run_player(output, common, initial_script(), 'native', 'script.json')
    check_native_behavior(native)
    retain_saved_envelope(output)
    run_player(output, common, relaunch_script(), 'relaunch', 'relaunch-script.json')
    parity = compare_wasm(output)
    check_package_integrity(output, resources, artifacts.native)
    check(source_hashes() == report['source_sha256'], 'Fixture sources changed during the proof')
    report.update(
        passed=True,
        parity=parity,
        frames=native['frames'],
        audio=native['audio'],
        renderer=native['renderer'],
        storage_relaunch=True,
        corrupt_package_rejected=True,
        complete_traces=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument(
        '--skip-build', action='store_true',
        help='Use current SDK fixture binaries; never claims build freshness',
    )
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {
        'passed': False,
        'host': platform.platform(),
        'scope': (
            'Native Rust/wgpu window, shared UI/input mapping, OS audio callback output, '
            'disk save/relaunch and exact Wasm replay'
        ),
        'limitations': [
            'Scripted devices are not physical input evidence',
            'Audio callback samples do not establish audible speaker output',
            'State parity does not imply pixel or device-sample identity',
        ],
    }
    failed = False
    try:
        execute_proof(output, args.skip_build, report)
    except BaseException as error:
        failed = True
        report['error'] = str(error)
        raise
    finally:
        # run_command reaps every child group first. No independent game/cache
        # exists here; finish_proof must never tear down the shared SDK target.
        report['storage'] = finish_proof(output / 'resources')
        cleanup_failed = 'cleanup_failed' in report['storage']
        if cleanup_failed:
            report['passed'] = False
        write_json(output / 'report.json', report)
        if cleanup_failed and not failed:
            raise RuntimeError(report['storage']['cleanup_failed'])
    print(json.dumps({'passed': True, 'report': str(output / 'report.json')}))


if __name__ == '__main__':
    main()
