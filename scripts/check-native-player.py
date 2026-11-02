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
    'crates/engine_desktop/src/native/offscreen.rs',
    'crates/engine_desktop/src/native_capture.rs',
    'crates/engine_desktop/src/native/window.rs',
    'crates/engine_desktop/src/native/resources.rs',
    'crates/engine_desktop/src/native_gamepad.rs',
    'crates/engine_desktop/src/native_input.rs',
    'crates/engine_desktop/src/native_ui.rs',
    'crates/engine_desktop/src/native_ui_widgets.rs',
    'crates/engine_desktop/src/native_ui_drag.rs',
    'crates/engine_desktop/src/native_ui_collection_touch.rs',
    'crates/engine_features/src/ui_collection_touch.rs',
    'crates/engine_features/src/ui_collection.rs',
    'crates/engine_features/src/ui_collection_events.rs',
    'crates/engine_features/src/ui_collection_presentation.rs',
    'crates/engine_features/src/ui_drag.rs',
    'crates/engine_features/src/ui_focus.rs',
    'crates/engine_features/src/ui_popup.rs',
    'crates/engine_features/src/ui_source.rs',
    'crates/engine_features/src/ui_mask.rs',
    'crates/engine_features/src/ui_viewport.rs',
    'crates/engine_render/src/renderer_ui_views.rs',
    'crates/engine_render/src/ui-views.wgsl',
    'crates/engine_features/src/ui_layout.rs',
    'crates/engine_features/src/ui_control.rs',
    'crates/engine_features/src/ui_widgets.rs',
    'crates/engine_features/src/lib.rs',
    'crates/engine_features/src/input/controllers.rs',
    'crates/engine_render/src/renderer_capture.rs',
)

# The comparison deliberately runs in JavaScript, just like browser JSON
# transport: Rust's integer/float JSON variants must not weaken full-state parity.
PARITY_SCRIPT = """import { createRequire } from 'node:module';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import assert from 'node:assert/strict';

const [output, ...files] = process.argv.slice(2);
assert(files.length > 0, 'Declare the complete expected native report set');
const readJson = (name) => JSON.parse(readFileSync(join(output, name), 'utf8'));
const require = createRequire(join(output, 'pkg', 'package.json'));
const bindings = require(join(output, 'pkg', 'native_player.js'));
const scene = readFileSync(join(output, 'resources', 'player', 'scene.json'), 'utf8');
const reports = [];

for (const file of files) {
  const native = readJson(file);
  assert.equal(native.passed, true);
  assert.equal(native.trace_truncated, false, 'Complete native trace is required');
  const trace = JSON.stringify(native.trace);
  const actual = JSON.parse(file !== 'relaunch.json'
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
    # Explicit focus avoids inheriting an ambient startup Focused(false) event.
    # This uses the shipped focus adapter; actual OS grabs remain required below.
    # First neutral sample acknowledges initial capture reset. Quick pointer
    # ownership, pause, saved input history and a post-load fresh key are explicit.
    return [
        {'op': 'focus', 'focused': True},
        {'op': 'step'},
        {'op': 'pointer', 'x': 630, 'y': 270},
        {'op': 'wheel', 'delta': [0, -1], 'lines': True},
        {'op': 'key', 'code': 'KeyD', 'down': True},
        # Rebuild the GPU with a held key; no input sample or runtime is replaced.
        {'op': 'device_loss'},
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
        # The fixture explicitly opts into relative capture. These primary clicks
        # run through the same OS-grab adapter as live window events.
        {'op': 'focus', 'focused': True},
        {'op': 'pointer', 'x': 790, 'y': 440},
        {'op': 'button', 'down': True}, {'op': 'button', 'down': False},
        {'op': 'step'},
        {'op': 'relative_motion', 'delta': [12.5, -7.25]}, {'op': 'step'},
        {'op': 'step'},
        {'op': 'save'},
        {'op': 'relative_motion', 'delta': [80, 40]}, {'op': 'step'},
        {'op': 'focus', 'focused': True},
        {'op': 'button', 'down': True}, {'op': 'button', 'down': False},
        {'op': 'step'},
        {'op': 'relative_motion', 'delta': [10, 0]},
        {'op': 'pause', 'paused': True}, {'op': 'step'},
        {'op': 'pause', 'paused': False}, {'op': 'step'},
        {'op': 'focus', 'focused': True},
        {'op': 'pointer', 'x': 790, 'y': 440},
        {'op': 'button', 'down': True}, {'op': 'button', 'down': False},
        {'op': 'step'},
        {'op': 'focus', 'focused': False},
        {'op': 'relative_motion', 'delta': [10, 0]}, {'op': 'step'},
        {'op': 'focus', 'focused': True}, {'op': 'step'},
    ] + controller_script()


def controller_script():
    """Inject standard device observations through the native adapter, not actions."""
    def pad(held=False, connected=True):
        return {'op': 'gamepad', 'slot': 0, 'connected': connected,
                'buttons': [0, 0, int(held)], 'axes': [int(held), 0, 0, 0]}
    return [
        pad(), {'op': 'gamepad_claim', 'slot': 0, 'player': 0},
        pad(), {'op': 'step'},
        pad(True), {'op': 'step'}, {'op': 'step'},
        pad(connected=False), {'op': 'step'},
        pad(True), {'op': 'step'},
        pad(), {'op': 'step'},
        pad(True), {'op': 'step'},
        {'op': 'gamepad_claim', 'slot': 0, 'player': 0},
        pad(), {'op': 'step'},
        pad(True), {'op': 'step'},
        {'op': 'focus', 'focused': False}, {'op': 'step'},
        {'op': 'focus', 'focused': True}, {'op': 'step'},
        pad(True), {'op': 'step'},
        pad(), {'op': 'step'},
        pad(True), {'op': 'step'},
        pad(), {'op': 'step'},
    ]


def relaunch_script():
    return [
        {'op': 'focus', 'focused': True},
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
    check(native['device_recoveries'] == 1, 'Expected one admitted GPU reconstruction')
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
    check(native['pointer_lock_acquisitions'] == 3, 'Missing actual OS pointer grabs')
    check(native['pointer_lock_releases'] == 3 and not native['pointer_locked'],
          'Save, pause and focus loss must release actual OS pointer capture')
    look = [item['operation']['input']['actions'].get('look_x', 0)
            for item in trace if item['operation']['op'] == 'step']
    check(sum(abs(value - 0.125) < 1e-6 for value in look) == 1,
          'Captured relative motion must map exactly once')
    check(all(value == 0 for value in look[-7:]),
          'Release must discard pending relative motion and prevent reacquisition')
    controller_steps = [item for item in trace if item['operation']['op'] == 'step'][-15:]
    expected = [0, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0]
    for action in ['move', 'pad_fire']:
        actual = [item['operation']['input']['actions'].get(action, 0)
                  for item in controller_steps]
        check(actual == expected, f'Native controller {action}: {actual} != {expected}')



def retain_saved_envelope(output):
    saves = [read_json(path) for path in (output / 'saves').glob('*.json')]
    check(len(saves) == 1, f'Expected one app-scoped save, found {len(saves)}')
    (output / 'saved-envelope.json').write_text(saves[0]['json'], encoding='utf-8')


def compare_wasm(output, files=('native.json', 'relaunch.json', 'modal.json', 'drag.json', 'collection.json')):
    # Specialized device proofs declare their complete case set. Do not infer it
    # from files that happen to exist: a missing required report must still fail.
    allowed = {'native.json', 'relaunch.json', 'modal.json', 'drag.json', 'collection.json'}
    check(bool(files) and len(set(files)) == len(files) and set(files) <= allowed,
          'Declare unique known native replay cases')
    script = output / 'check-parity.mjs'
    script.write_text(PARITY_SCRIPT, encoding='utf-8')
    run_command(output, ['node', script, output, *files], 'parity')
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


def check_modal_routing(output, common):
    """Real native window: nested scopes, trapped cancel and save/load reset."""
    outer = 'cb000000-0000-4000-8000-000000000031'
    inner = 'cb000000-0000-4000-8000-000000000032'
    def key(code):
        return [{'op': 'key', 'code': code, 'down': True},
                {'op': 'key', 'code': code, 'down': False}]
    def click(x, y):
        return [{'op': 'pointer', 'x': x, 'y': y},
                {'op': 'button', 'down': True}, {'op': 'button', 'down': False}]
    script = []
    observations = {}
    step_count = 0

    def sample(name, operations, *, settle=False):
        nonlocal step_count
        script.extend(operations)
        script.append({'op': 'step'})
        step_count += 1
        if settle:
            # Trace UI fields describe the last painted frame, while runtime
            # state is post-step. Observe again after the changed UI is drawn.
            script.append({'op': 'step'})
            step_count += 1
        observations[name] = step_count - 1

    # Focus, save and controller ownership changes enqueue capture resets.
    # Settle those boundaries before sending a fresh logical button press.
    sample('initial', [{'op': 'focus', 'focused': True}])
    sample('open', click(240, 90), settle=True)
    sample('blocked', [
        {'op': 'key', 'code': 'KeyD', 'down': True},
        *click(40, 90), *key('Escape'),
        {'op': 'wheel', 'delta': [0, 100], 'lines': False},
    ])
    sample('nested', [
        {'op': 'key', 'code': 'KeyD', 'down': False}, *key('Enter'),
    ], settle=True)
    sample('controller', [
        {'op': 'gamepad', 'slot': 0, 'connected': True, 'buttons': [], 'axes': []},
        {'op': 'gamepad_claim', 'slot': 0, 'player': 0},
        {'op': 'gamepad', 'slot': 0, 'connected': True,
         'buttons': [0, 1, 1], 'axes': [1, 0]}, *key('Escape'),
    ])
    sample('saved', [
        {'op': 'gamepad', 'slot': 0, 'connected': True, 'buttons': [], 'axes': []},
        {'op': 'save'},
    ])
    sample('back', key('Enter'), settle=True)
    sample('loaded_paused', [{'op': 'load'}], settle=True)
    # Exercise the advertised native resume key through the keyboard adapter.
    # An explicit pause(false) operation would hide a modal swallowing Escape.
    sample('resumed', key('Escape'), settle=True)
    sample('back_after_load', key('Enter'), settle=True)
    sample('closed', click(420, 160), settle=True)
    report = run_player(output, common, script, 'modal', 'modal-script.json')
    steps = [entry for entry in report['trace'] if entry['operation']['op'] == 'step']
    observed = {name: steps[index] for name, index in observations.items()}
    expected = [None, outer, outer, inner, inner, inner, outer, inner, inner, outer, None]
    check([entry['ui_modal'] for entry in observed.values()] == expected,
          'Native modal routing did not follow nested/save/load transitions')
    check([entry['ui_focus'] for entry in observed.values()] == expected,
          'Native focus restoration or load reset failed')
    blocked = observed['blocked']['operation']['input']['actions']
    check(all(blocked.get(action, 0) == 0 for action in
              ['move', 'confirm', 'wheel', 'look_x', 'aim_x', 'aim_z']),
          'Background keyboard/pointer escaped the native modal')
    controller = observed['controller']['operation']['input']['actions']
    check(controller.get('move', 0) == controller.get('pad_fire', 0) == 0,
          'Controller cancel or held gameplay input escaped the native modal')
    loaded = observed['loaded_paused']['state']['snapshot']
    resumed = observed['resumed']['state']['snapshot']
    saved = next(entry['state']['snapshot'] for entry in report['trace']
                 if entry['operation']['op'] == 'save')
    pause = 'engine.player_pause@1'
    resource = 'fixture.native_observations@1'
    check(loaded['resources'][pause]['paused'] is True,
          'Loading an open modal must leave the native player paused')
    check(loaded['tick'] == saved['tick']
          and loaded['resources'][resource] == saved['resources'][resource],
          'Paused modal samples advanced the restored game')
    check(resumed['resources'][pause]['paused'] is False
          and resumed['resources'][resource]['steps'] == loaded['resources'][resource]['steps'] + 2,
          'Escape did not resume the native schedule through a loaded modal')
    for modal in [outer, inner]:
        for component in ['engine.ui@1', 'engine.ui_focus_scope@1']:
            check(resumed['scene']['entities'][modal]['components'][component]
                  == loaded['scene']['entities'][modal]['components'][component],
                  'Resume Escape changed the restored modal instead of preserving it')
    check(not report['paused'], 'Modal Escape leaked into global pause')
    return {'passed': True, 'nested_scopes': True, 'save_load_focus_reset': True,
            'escape_resumes_loaded_modal': True, 'background_devices_blocked': True,
            'physical_input_tested': False}


def check_drag_routing(output, common):
    """Small shared-UI fixture: pointer semantics, reset and modal routing."""
    source = 'cb000000-0000-4000-8000-000000000040'
    target = 'cb000000-0000-4000-8000-000000000041'

    def pointer(x, y):
        return {'op': 'pointer', 'x': x, 'y': y}

    def button(down):
        return {'op': 'button', 'down': down}

    def key(code):
        return [{'op': 'key', 'code': code, 'down': True},
                {'op': 'key', 'code': code, 'down': False}]

    def begin():
        return [pointer(40, 270), button(True), pointer(210, 270)]

    script = [
        {'op': 'focus', 'focused': True}, {'op': 'step'},
        pointer(40, 270), button(True), pointer(43, 271), button(False), {'op': 'step'},
        *begin(), button(False), {'op': 'step'},
        pointer(40, 270), button(True), pointer(500, 310), button(False), {'op': 'step'},
        *begin(), *key('Escape'), button(False), {'op': 'step'},
        *begin(), {'op': 'step'},
        {'op': 'focus', 'focused': False}, {'op': 'focus', 'focused': True}, {'op': 'step'},
        button(False), {'op': 'step'},
        {'op': 'save'}, *begin(), {'op': 'load'},
        {'op': 'pause', 'paused': False}, button(False), {'op': 'step'},
        pointer(240, 90), button(True), button(False), {'op': 'step'},
        *begin(), button(False), {'op': 'step'},
        pointer(420, 160), button(True), button(False), {'op': 'step'},
    ]
    report = run_player(output, common, script, 'drag', 'drag-script.json')
    steps = [entry for entry in report['trace'] if entry['operation']['op'] == 'step']
    messages = [[message for message in entry['operation']['input'].get('messages', [])
                 if message['channel'] == 'engine.ui.drag@1'] for entry in steps]
    kinds = [[message['payload']['kind'] for message in frame] for frame in messages]
    check(kinds == [[], [], ['start', 'move', 'drop'], ['start', 'move', 'cancel'],
                    ['start', 'move', 'cancel'], ['start', 'move'], ['cancel'],
                    [], [], [], [], []],
          f'Native drag threshold/delivery/reset/modal ordering failed: {kinds}')
    drop = messages[2][-1]['payload']
    check(drop['source'] == source and drop['target'] == target and
          drop['payload'] == {'kind': 'fixture', 'value': 'token'},
          'Native drag did not retain its declared source, target and payload')
    for index, frame in enumerate(messages):
        delivered = steps[index]['state']['checkpoint']['resources']['engine.ui_drag_events@1']['events']
        check(delivered == [message['payload'] for message in frame],
              f'Native fixed-tick drag delivery rejected an observed event at step {index}')
    check(not report['paused'], 'Drag Escape leaked into global pause')
    return {'passed': True, 'threshold': True, 'ordered_fixed_tick_delivery': True,
            'invalid_target_cancelled': True, 'focus_loss_cancelled': True,
            'load_discarded_pending_drag': True, 'modal_blocked_background_drag': True,
            'game_specific_transfer': False, 'physical_input_tested': False}


def check_collection_routing(output, common):
    """Scripted adapters in a real native window; no physical input is claimed."""
    owner = 'cb000000-0000-4000-8000-000000000042'
    channel = 'engine.ui.collection_activate@1'
    events_resource = 'engine.ui_collection_events@1'
    script, samples = [], {}
    def key(code):
        return [{'op': 'key', 'code': code, 'down': True},
                {'op': 'key', 'code': code, 'down': False}]
    def sample(name, operations):
        script.extend(operations)
        script.append({'op': 'step'})
        samples[name] = len(samples)
    sample('initial', [{'op': 'focus', 'focused': True}])
    sample('pressed', [{'op': 'pointer', 'x': 550, 'y': 266},
                       {'op': 'button', 'down': True}])
    # The fixture updates the button label every fixed tick. The captured press
    # must survive the new price while the structural source remains unchanged.
    sample('mouse', [{'op': 'button', 'down': False}])
    sample('leave_pressed', [{'op': 'button', 'down': True}])
    sample('leave_cancelled', [{'op': 'pointer', 'x': 400, 'y': 266},
                               {'op': 'pointer', 'x': 550, 'y': 266},
                               {'op': 'button', 'down': False}])
    sample('disabled', [{'op': 'pointer', 'x': 550, 'y': 298},
                        {'op': 'button', 'down': True}, {'op': 'button', 'down': False}])
    sample('keyboard', [*key('Home'), *key('ArrowRight'), *key('Enter')])
    sample('cleared', [])
    report = run_player(output, common, script, 'collection', 'collection-script.json')
    check(report['physical_key_events'] == 0 and report['physical_mouse_events'] == 0,
          'Collection acceptance must not admit physical gameplay input')
    steps = [entry for entry in report['trace'] if entry['operation']['op'] == 'step']
    check(len(steps) == len(samples), 'Incomplete native collection observations')
    source = None
    prices = []
    for name, index in samples.items():
        entry = steps[index]
        messages = [message for message in entry['operation']['input'].get('messages', [])
                    if message['channel'] == channel]
        frame = entry['state']['checkpoint']['resources'][events_resource]
        delivered = frame['events']
        check(frame['tick'] + 1 == entry['state']['checkpoint']['tick'],
              'Native collection event frame did not belong to the completed tick')
        expected = 1 if name in ('mouse', 'keyboard') else 0
        check(len(messages) == len(delivered) == expected,
              f'Native collection {name} activation delivery failed: {messages}, {delivered}')
        for message, event in zip(messages, delivered):
            check(message['entity'] == owner and event == {'owner': owner, **message['payload']},
                  f'Native collection {name} changed activation identity')
            check(event['item'] == 'offer' and event['button'] == 'buy',
                  f'Native collection {name} targeted a disabled or recycled item')
        entity = entry['state']['checkpoint']['scene']['entities'][owner]
        widget = entity['components']['engine.ui_widget@1']
        value = entity['components']['engine.ui_widget_state@1']['value']
        check(value['value']['selected'] == [], 'Native collection button selected its item')
        current_source = value['value']['source']
        source = current_source if source is None else source
        check(current_source == source, 'Live native price changed collection structure')
        prices.append(widget['control']['collection']['presentation']['items']['offer']['buttons']['buy']['label'])
    check(len(set(prices)) == len(prices), 'Native collection did not update live prices each tick')
    return {'passed': True, 'live_price_capture': True, 'mouse_and_keyboard_activation': True,
            'disabled_absorbed': True, 'leave_cancelled': True, 'current_tick_events': True,
            'physical_input_tested': False}


def png_rgba(path):
    """Decode the bounded RGBA8 PNG emitted by the shared Rust encoder."""
    import struct
    import zlib
    data = path.read_bytes()
    check(data[:8] == b'\x89PNG\r\n\x1a\n', 'Capture is not PNG')
    offset, chunks = 8, []
    width = height = None
    while offset < len(data):
        length = int.from_bytes(data[offset:offset + 4], 'big')
        kind = data[offset + 4:offset + 8]
        payload = data[offset + 8:offset + 8 + length]
        if kind == b'IHDR':
            width, height, depth, color, compression, filtering, interlace = struct.unpack('>IIBBBBB', payload)
            check(depth == 8 and color == 6 and compression == filtering == interlace == 0,
                  'Capture must be noninterlaced RGBA8 PNG')
        if kind == b'IDAT':
            chunks.append(payload)
        offset += length + 12
    check(width and height and width <= 2048 and height <= 2048, 'PNG dimensions exceed capture bounds')
    stride = width * 4
    expected = (stride + 1) * height
    decoder = zlib.decompressobj()
    source = decoder.decompress(b''.join(chunks), expected + 1)
    check(decoder.eof and len(source) == expected, 'PNG decoded data exceeds its exact dimensions')
    pixels, prior = bytearray(), bytearray(stride)
    for y in range(height):
        method = source[y * (stride + 1)]
        row = bytearray(source[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        check(method <= 4, 'Unsupported PNG filter')
        for x in range(stride):
            left = row[x - 4] if x >= 4 else 0
            up = prior[x]
            corner = prior[x - 4] if x >= 4 else 0
            if method == 1:
                predictor = left
            elif method == 2:
                predictor = up
            elif method == 3:
                predictor = (left + up) // 2
            elif method == 4:
                estimate = left + up - corner
                distances = [abs(estimate - v) for v in (left, up, corner)]
                predictor = (left, up, corner)[distances.index(min(distances))]
            else:
                predictor = 0
            row[x] = (row[x] + predictor) & 255
        pixels.extend(row)
        prior = row
    return width, height, bytes(pixels)


def check_offscreen(output, common):
    directory = output / 'offscreen'
    directory.mkdir()
    moving = 'cb000000-0000-4000-8000-000000000001'
    anchor = 'cb000000-0000-4000-8000-000000000011'
    camera = {'projection': 'orthographic', 'target': [0, 1, 0], 'yaw': 0.8,
              'pitch': 0.5, 'distance': 15, 'ortho_height': 4}
    def capture(name, alpha=1, width=65, height=37):
        return {'op': 'capture', 'output': str(directory / f'{name}.png'),
                'width': width, 'height': height, 'alpha': alpha, 'camera': camera,
                'observe_entities': [moving, anchor]}
    script = [capture('tick-zero'), {'op': 'step', 'input': {'actions': {'move': 1}}},
              capture('previous', 0, width=800, height=450),
              capture('fractional', 0.5, width=800, height=450),
              capture('current', 1, width=800, height=450),
              capture('large', width=800, height=450), capture('repeat', width=800, height=450)]
    script_path, report_path = directory / 'script.json', directory / 'report.json'
    write_json(script_path, script)
    run_command(output, [*common, '--offscreen', '--script', script_path, '--report', report_path],
                'offscreen', timeout=60)
    report = read_json(report_path)
    check(report['passed'] and not report['window_created'] and not report['surface_created'],
          'Offscreen capture created a window/surface or failed')
    receipts = report['captures']
    check(len(receipts) == 6 and receipts[0]['tick'] == 0 and all(r['tick'] == 1 for r in receipts[1:]),
          'Capture did not retain explicit fixed ticks')
    check(all(r['unchanged_state'] and r['ui'] == 'shared_native_ui' for r in receipts),
          'Capture mutated simulation or bypassed shared native UI')
    check(len({r['state_sha256'] for r in receipts[1:]}) == 1, 'Capture changed complete simulation state')
    check(receipts[-1]['pixel_sha256'] == receipts[-2]['pixel_sha256'], 'Repeated capture pixels drifted')
    for receipt in receipts:
        width, height, rgba = png_rgba(Path(receipt['output']))
        check([width, height] == [receipt['width'], receipt['height']], 'PNG dimensions mismatch')
        check(hashlib.sha256(rgba).hexdigest() == receipt['pixel_sha256'], 'PNG pixels differ from GPU readback')
        check(any(max(rgba[i:i + 3]) > 32 for i in range(0, len(rgba), 4)),
              'Headless GPU produced no visible scene/UI color')
    check(len({r['pixel_sha256'] for r in receipts[1:4]}) == 3, 'Fractional native GPU poses rendered identical pixels')
    observed = [r['observations'] for r in receipts[1:4]]
    xs = [values[0]['visual']['translation'][0] for values in observed]
    check(xs[0] < xs[1] < xs[2] and abs(xs[1] - (xs[0] + xs[2]) / 2) < 0.000001,
          'Native offscreen renderer did not sample fractional movement')
    rects = [values[1]['ui']['rect'][0] for values in observed]
    check(rects[0] != rects[2] and abs(rects[1] - (rects[0] + rects[2]) / 2) < 0.0001,
          'World UI did not use the same fractional presentation matrices')
    import math
    for receipt in receipts[1:4]:
        sample = receipt['observations']
        progress = sample[1]['ui']['progress']
        check(progress['fraction'] == 0.5, 'Headless UI progress did not preserve its resolved fill')
        check(sample[1]['ui']['visible'], 'Headless world UI was not visible')
        active_camera = receipt['camera']
        yaw, pitch = active_camera['yaw'], active_camera['pitch']
        tx, ty, tz = sample[0]['visual']['translation']
        target = active_camera['target']
        dx, dy, dz = tx - target[0], ty + 1.4 - target[1], tz - target[2]
        expected_x = receipt['width'] / 2 + (dx * math.cos(yaw) - dz * math.sin(yaw)) * receipt['height'] / active_camera['ortho_height'] - 64
        expected_y = receipt['height'] / 2 - (-dx * math.sin(yaw) * math.sin(pitch) + dy * math.cos(pitch) - dz * math.cos(yaw) * math.sin(pitch)) * receipt['height'] / active_camera['ortho_height'] - 42
        rect = sample[1]['ui']['rect']
        check(abs(rect[0] - expected_x) < 0.001 and abs(rect[1] - expected_y) < 0.001,
              'World UI rectangle differs from independent camera projection')
        width, _, pixels = png_rgba(Path(receipt['output']))
        def pixel(x, y):
            offset = (int(y) * width + int(x)) * 4
            return pixels[offset:offset + 3]
        green = pixel(rect[0] + 32, rect[1] + 12)
        blue = pixel(rect[0] + 96, rect[1] + 12)
        check(green[1] > green[0] + 40 and green[1] > green[2] + 40,
              'Headless progress fill pixels missing')
        check(blue[2] > blue[0] + 40 and blue[2] > blue[1] + 40,
              'Headless progress track pixels missing')

    parity = directory / 'parity.mjs'
    parity.write_text("""import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
const require = createRequire(new URL('../pkg/package.json', import.meta.url));
const bindings = require('../pkg/native_player.js');
const scene = readFileSync(new URL('../resources/player/scene.json', import.meta.url), 'utf8');
const report = JSON.parse(readFileSync(new URL('./report.json', import.meta.url), 'utf8'));
const replay = JSON.parse(bindings.replay_native_player(scene, JSON.stringify([
  {operation:{op:'step',input:{actions:{move:1}}}}
])));
assert.deepEqual(report.final_state, replay.states[0]);
console.log(JSON.stringify({passed:true,complete_native_wasm_state:true}));
""", encoding='utf-8')
    run_command(output, ['node', parity], 'offscreen-parity')
    for name, operations in [
        ('bad-bounds', [{**capture('bad'), 'width': 2049}]),
        ('duplicate', [capture('duplicate'), capture('duplicate')]),
        ('existing-output', [capture('large')]),
    ]:
        bad_script, bad_report = directory / f'{name}.json', directory / f'{name}-report.json'
        write_json(bad_script, operations)
        status = run_command(output, [*common, '--offscreen', '--script', bad_script, '--report', bad_report],
                             f'offscreen-{name}', timeout=20, require_success=False)
        check(status != 0 and not bad_report.exists(), f'{name} capture was not rejected before publication')
    old_report = report_path.read_bytes()
    status = run_command(output, [*common, '--offscreen', '--script', script_path, '--report', report_path],
                         'offscreen-existing-report', timeout=20, require_success=False)
    check(status != 0 and report_path.read_bytes() == old_report, 'Existing report was overwritten')
    return {'passed': True, 'captures': len(receipts), 'odd_width_readback': True,
            'fractional_pose_and_ui': True, 'complete_native_wasm_state': True,
            'unchanged_ticks': True, 'fresh_output_negative_controls': True}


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
    modal = check_modal_routing(output, common)
    drag = check_drag_routing(output, common)
    collection = check_collection_routing(output, common)
    parity = compare_wasm(output)
    offscreen = check_offscreen(output, common)
    check_package_integrity(output, resources, artifacts.native)
    check(source_hashes() == report['source_sha256'], 'Fixture sources changed during the proof')
    report.update(
        passed=True,
        parity=parity,
        offscreen=offscreen,
        modal_routing=modal,
        drag_routing=drag,
        collection_routing=collection,
        frames=native['frames'],
        audio=native['audio'],
        renderer=native['renderer'],
        storage_relaunch=True,
        corrupt_package_rejected=True,
        complete_traces=True,
        controller_device_injection=True,
        physical_controller_tested=False,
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
