#!/usr/bin/env python3
"""Measure scene, HUD and Rust edit-to-feedback latency in a disposable Workshop copy."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import signal
import statistics
import subprocess
import time

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space
from evidence_storage import budget
from workshop_recheck_controls import verify_invalidation

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / 'examples/workshop-game'
SCENE = Path('scenes/main.scene.json')
RULE = Path('game/src/lib.rs')
CARRIAGE = '10000000-0000-4000-8000-000000000010'
HUD = '10000000-0000-4000-8000-000000000108'
run_owned = runpy.run_path(str(ROOT / 'scripts/verify/check-desktop-export.py'))['run_owned']


def require(condition, message):
    if not condition:
        raise ValueError(message)


def copy_workshop(project, sdk=ROOT):
    shutil.copytree(SOURCE, project, ignore=shutil.ignore_patterns('.engine', 'target', 'exports'))
    manifest = project / 'engine.toml'
    config = manifest.read_text(encoding='utf-8')
    pinned = sdk / 'examples/workshop-game'
    if sdk != ROOT and (pinned / 'engine.toml').is_file():
        # Older comparison SDKs have their own solver graph and lockfile.
        # Keep today's game, scenes and suite while using that SDK's build inputs.
        for relative in ('app_native/Cargo.toml', 'app_web/Cargo.toml', 'Cargo.lock'):
            shutil.copyfile(pinned / relative, project / relative)
        build_table = re.compile(r'^\[build\][ \t]*\n.*?(?=^\[|\Z)', re.M | re.S)
        pinned_build = build_table.search((pinned / 'engine.toml').read_text(encoding='utf-8'))
        config = build_table.sub('', config).rstrip() + '\n'
        if pinned_build:
            config += '\n' + pinned_build[0]
    if '[build]' not in config:
        config += '\n[build]\njobs = 2\n'
    manifest.write_text(
        config.replace('engine_path = "../.."', f'engine_path = "{sdk.as_posix()}"'),
        encoding='utf-8',
    )
    for manifest in project.glob('*/Cargo.toml'):
        manifest.write_text(
            manifest.read_text(encoding='utf-8').replace('../../../crates/', (sdk / 'crates').as_posix() + '/'),
            encoding='utf-8',
        )


def workload(kind, index, originals):
    case = {'path': SCENE.as_posix(), 'ticks': 1, 'checkpoint_at': 0}
    if kind == 'rust':
        path = RULE
        value = 181 + index
        marker = b'pub const FOCUS_DURATION: u32 = 180;'
        require(originals[path].count(marker) == 1, 'Expected the Workshop Focus duration declaration')
        data = originals[path].replace(marker, f'pub const FOCUS_DURATION: u32 = {value};'.encode())
        case['device_inputs'] = [{'sample': {'keys': ['KeyF']}}]
        pointer = '/resources/workshop.state@1/focus_active_ticks'
    else:
        path = SCENE
        model = json.loads(originals[path])
        if kind == 'scene':
            entity, component, field = CARRIAGE, 'engine.material@1', 'roughness'
            value = (index + 1) / 16
        else:
            entity, component, field = HUD, 'engine.ui@1', 'background'
            value = [float(index % 2), 0.25, float(1 - index % 2), 1.0]
        model['entities'][entity]['components'][component][field] = value
        data = json.dumps(model, ensure_ascii=False, indent=2).encode() + b'\n'
        pointer = f'/scene/entities/{entity}/components/{component}/{field}'
    case['assertions'] = [{'path': pointer, 'op': 'eq', 'value': value}]
    case['response'] = {'mode': 'compact', 'paths': [pointer]}
    return path, data, case


def measure(engine, project, out, kind, index, label, originals, last_written, environment):
    path, data, case = workload(kind, index, originals)
    request = out / (label + '-request.json')
    request.write_text(json.dumps(case), encoding='utf-8')
    command = [engine, 'feedback', '--project', project, '--request', request, '--timeout-ms', '120000']
    png = out / (label + '.png')
    if kind == 'hud':
        capture = out / (label + '-capture.json')
        capture.write_text(json.dumps([{'at': 1, 'width': 801, 'height': 450, 'output': str(png)}]), encoding='utf-8')
        command.extend(['--captures', capture])
    cargo_log = out / (label + '-cargo.log')
    require((project / path).read_bytes() == last_written[path], f'Concurrent edit to {path}')
    require(data != last_written[path], f'{label} would measure an unchanged file')
    start = time.perf_counter()
    (project / path).write_bytes(data)
    last_written[path] = data
    completed = run_owned(command, 5400, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env={**environment, 'WORKSHOP_CARGO_LOG': str(cargo_log)})
    elapsed = time.perf_counter() - start
    result_path = out / (label + '-result.json')
    result_path.write_bytes(completed.stdout)
    (out / (label + '.log')).write_bytes(completed.stderr)
    envelope = json.loads(completed.stdout)
    require(completed.returncode == 0 and envelope['result']['passed'], f'{label} failed: inspect {result_path}')
    result = envelope['result']
    scenario = result['scenario']
    require(scenario['assertions'][0]['passed'] and scenario['continuation']['passed']
            and scenario['continuation']['continued_input_frames'] == 1,
            f'{label} failed assertion or one-frame save continuation')
    receipt = result['captures'][0] if kind == 'hud' else None
    if receipt:
        require(receipt['state_unchanged'] and receipt['png_sha256'] == hashlib.sha256(png.read_bytes()).hexdigest(),
                f'{label} capture receipt disagrees with the PNG or simulation')
    return {
        'seconds': elapsed, 'timings_ms': result['timings_ms'],
        'cargo_commands': cargo_log.read_text(encoding='utf-8').splitlines() if cargo_log.exists() else [],
        'compiled_artifacts': result['cargo_output']['messages']['compiled_artifacts'],
        'build_route': result.get('build_route'), 'worker_launch': result.get('worker_launch'),
        'cargo_output_bytes': sum(result['cargo_output'][k]['total_bytes'] for k in ('stdout', 'stderr')),
        'worker_launches_completed': int('worker' in result['timings_ms']),
        'authored_bytes_written': len(data), 'request_bytes': request.stat().st_size,
        'result_bytes': len(completed.stdout), 'capture_bytes_written': png.stat().st_size if receipt else 0,
        'pixel_sha256': receipt['pixel_sha256'] if receipt else None,
        'scenario_sha256': hashlib.sha256(json.dumps(scenario, sort_keys=True).encode()).hexdigest(),
        'state_hash': scenario['state_hash'], 'simulation': result['identities']['simulation'],
        'source_hash': result['source_hash'], 'native_sha256': result['native_sha256'],
    }


def inspect_after_feedback(engine, project, out, label, row, environment, started):
    request = out / (label + '-inspect-request.json')
    request.write_text(json.dumps({'operation': 'inspect', 'path': SCENE.as_posix()}), encoding='utf-8')
    inspect_started = time.perf_counter()
    command = [engine, 'native-authoring', '--project', project, '--request', request]
    completed = run_owned(command, 5400, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env={**environment, 'WORKSHOP_CARGO_LOG': str(out / (label + '-inspect-cargo.log'))})
    finished = time.perf_counter()
    result_path = out / (label + '-inspect-result.json')
    result_path.write_bytes(completed.stdout)
    (out / (label + '-inspect.log')).write_bytes(completed.stderr)
    envelope = json.loads(completed.stdout)
    require(completed.returncode == 0 and envelope['ok'], f'Inspection failed: see {result_path}')
    result = envelope['result']
    context = result['context']
    require(context['source_hash'] == row['source_hash'] and context['identities']['simulation'] == row['simulation'],
            f'{label} inspected a different build from gameplay feedback')
    row.update(feedback_seconds=row['seconds'], inspect_seconds=finished - inspect_started,
               seconds=finished - started, inspect_native_sha256=context['native_sha256'],
               inspect_result_sha256=hashlib.sha256(json.dumps(result['result'], sort_keys=True).encode()).hexdigest())


def restore(project, originals, last_written):
    for path, data in originals.items():
        if last_written[path] != data:
            require((project / path).read_bytes() == last_written[path], f'Preserving concurrent edit to {path}')
            (project / path).write_bytes(data)
            last_written[path] = data


def verify_samples(kind, samples, baseline):
    if kind == 'hud':
        colors = {}
        for index, row in enumerate(samples):
            color = index % 2
            require(colors.setdefault(color, row['pixel_sha256']) == row['pixel_sha256'],
                    'Repeating the HUD color produced different pixels')
        require(len(set(colors.values())) == 2, 'The two HUD colors produced identical pixels')
    if kind == 'rust':
        require(len({row['simulation'] for row in samples}) == len(samples), 'Rust edits reused a stale identity')
        require(all(row['compiled_artifacts'] > 0 for row in samples), 'Rust edit skipped compilation')
    elif not baseline:
        require(all(row['compiled_artifacts'] == 0 for row in samples), f'{kind} edit recompiled Rust')
        for key in ('source_hash', 'simulation', 'native_sha256'):
            require(len({row[key] for row in samples}) == 1, f'{kind} edit changed {key}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True, help='Fresh evidence directory')
    parser.add_argument('--owned-project', type=Path, help='Reuse a disposable Workshop copy instead of creating one')
    parser.add_argument(
        '--engine',
        type=Path,
        default=ROOT / ('target/debug/engine.exe' if os.name == 'nt' else 'target/debug/engine'),
    )
    parser.add_argument('--compare-engine', type=Path,
                        help='Alternate coordinators on matched edits and compare complete scenario and save results')
    parser.add_argument('--samples', type=int, choices=range(2, 13), default=3)
    parser.add_argument('--cases', choices=['scene', 'hud', 'rust'], nargs='+', default=['scene', 'hud', 'rust'])
    parser.add_argument('--inspect-after-rust', action='store_true',
                        help='Time the Rust edit through native feedback and a guarded scene inspection')
    parser.add_argument('--require-publication', action='store_true',
                        help='Require the current CLI to reuse a dev publication for every scene or HUD edit, including warmup')
    parser.add_argument('--baseline', action='store_true', help='Measure an older version that can rebuild on content edits')
    parser.add_argument('--keep-build-cache', action='store_true', help='Keep the private cache for an immediate follow-up')
    parser.add_argument('--check-invalidation', action='store_true',
                        help='Check live invalidation of source, dependency and macOS Cargo executable edits')
    args = parser.parse_args()
    out = args.output.resolve()
    project = (args.owned_project or out / 'project').resolve()
    require(not project.is_relative_to(SOURCE) and not SOURCE.is_relative_to(project),
            'Use a disposable project outside the source fixture')
    require(not out.is_relative_to(project), 'Keep evidence outside the project')
    require(len(args.cases) == len(set(args.cases)), 'Select each case once')
    if args.inspect_after_rust:
        require(args.cases == ['rust'], 'Use --inspect-after-rust with --cases rust')
    if args.require_publication:
        require('rust' not in args.cases and args.owned_project,
                'Publication reuse needs --owned-project and --cases scene and/or hud')
    if args.compare_engine:
        require(not args.baseline, 'Use --compare-engine on one current SDK')
    require_build_space(out.parent)
    out.mkdir(parents=True)
    if not args.owned_project:
        copy_workshop(project)
    for path in (SCENE, RULE):
        require((project / path).resolve(strict=True) == project / path, f'Refusing linked input {path}')
    originals = {path: (project / path).read_bytes() for path in (SCENE, RULE)}
    require(all(data == (SOURCE / path).read_bytes() for path, data in originals.items()),
            'The disposable scene and Rust rule must match Workshop exactly')
    last_written = dict(originals)
    # Native feedback does not invoke wasm-bindgen. Preserve the caller's build
    # environment so a matching retained dev publication stays eligible.
    environment = {**os.environ, 'CARGO_NET_OFFLINE': 'true'}
    if os.name == 'posix':
        shim = out / 'bin' / 'cargo'
        shim.parent.mkdir()
        shim.write_text(
            '#!/bin/sh\nprintf "%s\\n" "$*" >> "$WORKSHOP_CARGO_LOG"\nexec "$WORKSHOP_REAL_CARGO" "$@"\n',
            encoding='utf-8',
        )
        shim.chmod(0o755)
        cargo = shutil.which('cargo')
        require(cargo, 'Cargo must be on PATH')
        environment.update(WORKSHOP_REAL_CARGO=cargo, PATH=str(shim.parent) + os.pathsep + os.environ['PATH'])
    report = {'passed': False, 'cases': {}, 'baseline': args.baseline,
              'scope': 'Authored write through native feedback exit, including requested GPU/PNG work. Byte counts describe named payloads.'}
    try:
        for kind in args.cases:
            samples = []
            case = report['cases'][kind] = {'samples': samples}
            engines = [('current', args.engine.resolve())]
            if args.compare_engine:
                engines.append(('previous', args.compare_engine.resolve()))
                case['previous'] = {'samples': []}
            for index in range(-1, args.samples):
                # Use the opposite HUD color to sample 0, even for an even sample count.
                variant = (args.samples | 1) if index < 0 else index
                label = f'{kind}-warmup' if index < 0 else f'{kind}-{index}'
                pair = []
                order = engines if index % 2 else reversed(engines)
                for arm, engine in order:
                    if args.compare_engine:
                        restore(project, originals, last_written)
                    name = label if arm == 'current' else f'{label}-previous'
                    if args.compare_engine and kind == 'rust':
                        # Both arms must compile a genuine change, even when the
                        # preceding arm just measured the same Focus duration.
                        measure(engine, project, out, kind, variant + 32, name + '-reset',
                                originals, last_written, environment)
                    started = time.perf_counter()
                    row = measure(engine, project, out, kind, variant, name, originals, last_written, environment)
                    if args.inspect_after_rust:
                        inspect_after_feedback(engine, project, out, name, row, environment, started)
                    if args.require_publication and arm == 'current':
                        require(row['build_route'] == 'publication' and row['compiled_artifacts'] == 0,
                                f'{label} did not reuse the published native worker; inspect {name}-result.json')
                    group = case if arm == 'current' else case['previous']
                    if index < 0:
                        group['warmup'] = row
                    else:
                        group['samples'].append(row)
                        pair.append(row)
                    print(name, round(row['seconds'], 3), flush=True)
                if len(pair) == 2:
                    keys = ['source_hash', 'simulation', 'scenario_sha256', 'pixel_sha256']
                    if kind != 'rust' or args.inspect_after_rust:
                        keys.append('native_sha256')
                    if args.inspect_after_rust:
                        keys.append('inspect_result_sha256')
                    for key in keys:
                        require(pair[0][key] == pair[1][key], f'{label} coordinators disagree on {key}')
            verify_samples(kind, samples, args.baseline)
            case['median_seconds'] = statistics.median(row['seconds'] for row in samples)
            if args.compare_engine:
                previous = case['previous']['samples']
                verify_samples(kind, previous, False)
                case['previous']['median_seconds'] = statistics.median(row['seconds'] for row in previous)
                case['faster_pairs'] = sum(new['seconds'] < old['seconds'] for new, old in zip(samples, previous))
            target = {'scene': 1.0, 'hud': 2.0}.get(kind)
            if target is not None:
                case['target_seconds'] = target
                case['met_latency_target'] = case['median_seconds'] < target
            restore(project, originals, last_written)
        if args.check_invalidation:
            report['invalidation'] = verify_invalidation(
                args.engine.resolve(), project, out, environment, run_owned, check_direct=True)
        report['passed'] = True
    finally:
        try:
            restore(project, originals, last_written)
        finally:
            report['cleanup'] = finish_proof(project, keep_cache=args.keep_build_cache)
            report['evidence_budget'] = budget()
            storage_ok = not report['cleanup'].get('cleanup_failed') and report['evidence_budget']['within_budget']
            report['passed'] = report['passed'] and storage_ok
            (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
            require(storage_ok, f'Check storage and cleanup in {out}/report.json')


if __name__ == '__main__':
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Workshop edit check interrupted')

    signal.signal(signal.SIGTERM, interrupted)
    main()
