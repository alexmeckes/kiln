#!/usr/bin/env python3
"""Measure first Wasm verification after native Workshop feedback in both physics configurations."""
import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import signal
import subprocess
import sys
import time

from build_storage import allocated_bytes, finish_proof, require_build_space
from evidence_storage import budget

ROOT = Path(__file__).resolve().parents[1]
workshop = runpy.run_path(str(ROOT / 'scripts/check-native-authoring.py'))
copy_workshop = runpy.run_path(str(ROOT / 'scripts/check-workshop-edit-loop.py'))['copy_workshop']
require = workshop['require']
WASM = 'wasm32-unknown-unknown'
PLANAR = {'engine_physics2d', 'parry2d', 'rapier2d'}


def configure(project, planar):
    copy_workshop(project)
    manifest = project / 'engine.toml'
    text = re.sub(r'^physics2d\s*=.*\n?', '', manifest.read_text(), flags=re.M)
    require(text.count('[build]') == 1, 'Expected one Workshop build table')
    manifest.write_text(text.replace('[build]', '[build]\nphysics2d = ' + ('true' if planar else 'false')))
    for wrapper in ('app_native', 'app_web'):
        path = project / wrapper / 'Cargo.toml'
        setting = '' if planar else ', default-features = false'
        text, count = re.subn(r'(?m)^(engine_runtime = \{ path = "[^"]+")(?:, default-features = false)? \}$',
                              r'\1' + setting + ' }', path.read_text())
        require(count == 1, f'Expected one runtime dependency in {wrapper}')
        path.write_text(text)
    # The wrapper feature graph participates in the independent project's lock.
    # Resolve the prepared variant before timing any locked compiler command.
    args = ['cargo', 'metadata', '--offline', '--format-version', '1']
    if planar:
        args.extend(['--features', 'engine_cli/physics2d,engine_web/physics2d'])
    subprocess.run(args, cwd=project, stdout=subprocess.DEVNULL, check=True)


def call(engine, project, output, stage, args, env):
    started = time.monotonic()
    print(f'{output.name}: {stage}', flush=True)
    with (output / f'{stage}.json').open('w') as out, (output / f'{stage}.log').open('w') as err:
        result = workshop['owned'].run_owned([engine, *args, '--project', project], 3600,
                                             env=env, stdout=out, stderr=err)
    elapsed = time.monotonic() - started
    require(result.returncode == 0, f'Inspect {output / (stage + ".json")}')
    envelope = json.loads((output / f'{stage}.json').read_text())
    require(envelope['ok'] and envelope['result']['passed'], f'{stage} did not pass')
    return elapsed, envelope['result']


def state_digest(value):
    # The native batch can emit 1.0 where the test bridge emits 1. Normalize
    # only exact integral floats. Keep booleans, strings and fractions distinct.
    def normalize(item):
        if isinstance(item, float) and item.is_integer():
            return int(item)
        if isinstance(item, list):
            return [normalize(element) for element in item]
        if isinstance(item, dict):
            return {key: normalize(element) for key, element in item.items()}
        return item

    encoded = json.dumps(normalize(value), sort_keys=True, separators=(',', ':'), allow_nan=False)
    return hashlib.sha256(encoded.encode()).hexdigest()


def compare_evidence(directory):
    cases = json.loads((directory / 'simulation/report.json').read_text())['cases']
    batches = {}
    evidence = {}
    native = json.loads((directory / 'native-feedback/report.json').read_text())
    receipts = {row['path']: row for row in native['cases']}
    for case in cases:
        if case.get('native_evidence', {}).get('stage') == 'test':
            # The selected executable was run during declared tests on an early-feedback miss.
            index = case['index'] - 1
            require(case['native_evidence']['file'] == f'case-{index}.json', 'Unexpected test evidence path')
            raw = (directory / 'test' / f'case-{index}.json').read_bytes()
            require(hashlib.sha256(raw).hexdigest() == case['native_evidence']['sha256'], 'Test evidence changed')
            scenario = json.loads(raw)['result']
        elif case['native_reused']:
            receipt = receipts[case['path']]
            batch = receipt['evidence']
            if batch not in batches:
                data = json.loads((directory / 'native-feedback' / batch).read_text())
                batches[batch] = {row['id']: row['result'] for row in data['result']['cases']}
            scenario = batches[batch][receipt['id']]
        else:
            # Replay can add a checkpoint to the authored request and execute it again.
            index = case['index'] - 1
            scenario = json.loads((directory / 'simulation' / f'case-{index:03d}-native.json').read_text())['result']
        original_ui = scenario.get('ui_observations', [])
        restored_ui = scenario['continuation'].get('restored_ui_observations', [])
        counts = case['ui_observations']
        require(len(original_ui) == counts['original'] and len(restored_ui) == counts['native_save_restored'],
                f"Missing UI evidence for {case['path']}")
        evidence[case['path']] = dict(request=case['request_sha256'], snapshot=case['snapshot_sha256'],
                                      ui=state_digest(original_ui), restored_ui=state_digest(restored_ui),
                                      checkpoint=case['checkpoint_at'])
    return evidence


def measure(engine, output, project, wrapper, planar):
    require_build_space(project.parent)
    configure(project, planar)
    env = dict(os.environ, RUSTC_WRAPPER=str(wrapper), CARGO_NET_OFFLINE='true')
    env.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    warm, result = call(engine, project, output, 'feedback',
                        ['feedback', '--request', project / 'tests/focus-active.scenario.json'],
                        dict(env, WORKSHOP_COMPILER_LOG=str(output / 'native.jsonl')))
    target = project / '.engine/target'
    require(result['scenario']['continuation']['passed'] and (target / 'debug/deps').is_dir()
            and not (target / WASM).exists(), 'Expected warm native and cold Wasm')
    elapsed, summary = call(engine, project, output, 'verify',
                            ['verify', '--mode', 'iteration', '--output', output / 'iteration', '--timeout', '1800'],
                            dict(env, WORKSHOP_COMPILER_LOG=str(output / 'verification.jsonl')))
    detail = workshop['validate_iteration'](output, summary)
    directory = output / 'iteration'
    build = json.loads((directory / 'build.json').read_text())['result']
    require(build['build_settings']['physics2d'] is planar, 'Wrong physics selection')
    require(build['cargo_output']['native']['messages']['compiled_artifacts'] == 0 and
            build['provenance']['payloads']['native'] == result['native_sha256'], 'Warm native changed')
    cpu = Counter()
    for line in (output / 'verification.jsonl').read_text().splitlines():
        row = json.loads(line)
        require(row['status'] == 0, 'Compiler invocation failed')
        if row['target'] == WASM and row['crate'] != '___':
            cpu[row['package']] += row['cpu_seconds']
    require({'engine_runtime', 'engine_features', 'engine_physics', 'rapier3d', 'parry3d'} <= cpu.keys(),
            'Missing Wasm compiler timing evidence')
    require(cpu.keys() & PLANAR == (PLANAR if planar else set()), 'Unexpected Wasm 2D solver compilation')
    return dict(build_id=build['build_id'], native_feedback_seconds=warm, verify_seconds=elapsed,
                wasm_cargo_seconds=build['successful_build_timings_ms']['wasm_cargo'] / 1000,
                wasm_cpu_by_package=dict(cpu.most_common()), target_bytes=allocated_bytes(target),
                scenarios=detail['scenario_count'], outcomes=compare_evidence(directory))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path, help='Fresh evidence directory')
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--reverse', action='store_true', help='Run the 3D-only configuration first')
    args = parser.parse_args()
    output = args.output.resolve()
    require(not output.is_relative_to(ROOT / 'examples/workshop-game'), 'Keep evidence outside Workshop')
    output.mkdir(parents=True, exist_ok=False)
    # Use the interpreter directly. A /usr/bin/env wrapper strips Cargo's DYLD
    # search paths before rust-lld starts on macOS.
    interpreter = Path(sys.executable).resolve()
    require(sys.platform != 'darwin' or not str(interpreter).startswith(('/usr/bin/', '/Applications/Xcode')),
            'Run this benchmark with a non-system Python on macOS to preserve the Wasm linker environment')
    wrapper = output / 'profile-rustc'
    profiler = (ROOT / 'scripts/profile-rustc.py').read_text().split('\n', 1)[1]
    wrapper.write_text(f'#!{interpreter}\n{profiler}')
    wrapper.chmod(0o755)
    def interrupted(signum, frame):
        raise KeyboardInterrupt('Workshop proof interrupted')
    signal.signal(signal.SIGTERM, interrupted)
    report = {'passed': False, 'order': ['3d', 'full'] if args.reverse else ['full', '3d'], 'runs': {}, 'cleanup': {}}
    for name in report['order']:
        folder = output / name
        project = folder / 'project'
        folder.mkdir()
        try:
            report['runs'][name] = measure(args.engine.resolve(), folder, project, wrapper, name == 'full')
        finally:
            cleanup = finish_proof(project)
            report['cleanup'][name] = cleanup
            report['evidence_budget'] = budget()
            workshop['save'](output / 'report.json', report)
            require('cleanup_failed' not in cleanup, str(cleanup))
            require(report['evidence_budget']['within_budget'], 'Repository evidence exceeds its storage budget')
    full, three = report['runs']['full'], report['runs']['3d']
    require(full['outcomes'] == three['outcomes'], 'Gameplay, HUD or scenario inputs differ between builds')
    report.update(passed=True, seconds_saved=full['verify_seconds'] - three['verify_seconds'])
    workshop['save'](output / 'report.json', report)
    print(f"Verification seconds saved: {report['seconds_saved']:.2f}", flush=True)


if __name__ == '__main__':
    main()
