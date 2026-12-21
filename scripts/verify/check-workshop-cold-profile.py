#!/usr/bin/env python3
"""Compare native first builds and repeat feedback for two Workshop dev manifests."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import runpy
import shutil
import statistics
import subprocess
import time

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import allocated_bytes, finish_proof, require_build_space
from evidence_storage import require_evidence_budget
from workshop_feature_inventory import catalog_inventory, check_declared_cases, compare_inventories, find_llvm_nm, inventory

session = runpy.run_path(str(Path(__file__).with_name('check-workshop-feedback-session.py')))
workshop, require = session['workshop'], session['require']
SDK_COMPARISONS = {'feature-boundary', 'physics3d-only'}
RUNTIME_COMPARISONS = {'features-codegen', 'features-opt', 'physics-opt', 'focused-composition'} | SDK_COMPARISONS
CLI_OVERRIDE = '\n[profile.dev.package.engine_cli]\nopt-level = 0\n'


def configure_profile(manifest_path, comparison, candidate):
    wildcard = '[profile.dev.package."*"]'
    manifest = manifest_path.read_text().removesuffix(CLI_OVERRIDE)
    require(manifest.count(wildcard) == 1 and '[profile.dev.package.engine_cli]' not in manifest,
            'Unexpected Workshop dependency profile')
    if comparison != 'cli-opt' or candidate:
        manifest += CLI_OVERRIDE
    compact_cache = comparison in RUNTIME_COMPARISONS or (comparison == 'dependency-incremental' and candidate)
    if compact_cache:
        manifest = manifest.replace(wildcard, wildcard + '\nincremental = false')
    if comparison == 'features-codegen' and candidate:
        manifest += '\n[profile.dev.package.engine_features]\ncodegen-units = 32\n'
    if comparison == 'features-opt' and candidate:
        manifest += '\n[profile.dev.package.engine_features]\nopt-level = 0\n'
    if comparison == 'physics-opt' and candidate:
        manifest += '\n[profile.dev.package.engine_physics]\nopt-level = 0\n'
    manifest_path.write_text(manifest)
    return compact_cache


def configure_composition(project, focused):
    # Set the game dependency default on the private copy. Both wrapper crates
    # and the game's own Rust tests then exercise the same application factory.
    path = project / 'game/Cargo.toml'
    manifest = path.read_text()
    defaults = '[features]\ndefault = []\n'
    require(manifest.count(defaults) == 1 and 'focused-composition = []' in manifest,
            'Expected the full Workshop default and its opt-in focused composition')
    if focused:
        path.write_text(manifest.replace(defaults, '[features]\ndefault = ["focused-composition"]\n'))


def compiler_overlap(invocations):
    """Count wall time with exactly one measured rustc running."""
    events = []
    for index, row in enumerate(invocations):
        if row['crate'] == '___':
            continue
        start = row['compiler_start']
        events.extend([(start, index, True), (start + row['wall_seconds'], index, False)])
    events.sort(key=lambda event: event[0])
    require(events, 'No compiler intervals in the cold build')
    active = set()
    alone = Counter()
    previous = events[0][0]
    for when, index, starting in events:
        if when > previous and len(active) == 1:
            package = invocations[next(iter(active))]['package']
            alone[package] += when - previous
        if starting:
            active.add(index)
        else:
            active.remove(index)
        previous = when
    return {'span_seconds': previous - events[0][0],
            'unoverlapped_rustc_seconds': dict(alone.most_common())}


def compiler_summary(path, cold_start, cold_end):
    invocations = [json.loads(line) for line in path.read_text().splitlines()]
    require(all(row['status'] == 0 for row in invocations), 'A timed compiler invocation failed')
    cpu = Counter()
    for row in invocations:
        if row['crate'] != '___':  # Cargo's target information probe
            start = row['compiler_start']
            require(cold_start <= start <= start + row['wall_seconds'] <= cold_end,
                    f"Compiler interval outside the first request: {row['crate']}")
            cpu[row['package']] += row['cpu_seconds']
    cli, = [row for row in invocations if row['crate'] == 'engine_cli']
    features, = [row for row in invocations if row['crate'] == 'engine_features']
    physics_optimization = {row['crate']: row['optimization'] for row in invocations
                            if row['crate'] in ('engine_physics', 'rapier3d', 'parry3d')}
    return {'compiler_overlap': compiler_overlap(invocations), 'physics_optimization': physics_optimization,
            'features_compiler': features, 'cli_compiler': cli, 'compiler_cpu_seconds': sum(cpu.values()),
            'package_cpu_seconds': dict(cpu.most_common())}


def check_game_code_edit(engine, project, directory, env):
    # Time a real rule change separately so its compilation is excluded from
    # the cold-build package ranking. Cargo must only recompile workspace code.
    rule = workshop['RULE']
    original = (project / rule).read_bytes()
    _, edited, scenario = workshop['workload']('rust', 0, {rule: original})
    env = {**env, 'WORKSHOP_COMPILER_LOG': str(directory / 'game-edit-compiler.jsonl')}
    try:
        with (directory / 'game-edit.log').open('wb') as log:
            with session['client'](engine, project, env, log) as ask:
                start = time.perf_counter()
                (project / rule).write_bytes(edited)
                reply = ask(scenario)
                elapsed = time.perf_counter() - start
        require(reply['ok'], str(reply.get('error')))
        result = reply['result']
        require(result['passed'] and result['scenario']['continuation']['passed'], 'Changed game rule or save failed')
        artifacts = result['cargo_output']['messages']
        require(artifacts['compiled_artifacts'] == 2 and artifacts['fresh_artifacts'] > 0,
                'Expected only the game and its native wrapper to compile')
        calls = [json.loads(line) for line in (directory / 'game-edit-compiler.jsonl').read_text().splitlines()]
        compiled = {row['package'] for row in calls if row['crate'] != '___'}
        require(compiled == {'game', 'engine_project_native'}, f'Unexpected compiler work after game edit: {compiled}')
        return {'seconds': elapsed, 'packages': sorted(compiled), 'artifacts': artifacts}
    finally:
        (project / rule).write_bytes(original)


def check_completion(ask, project):
    scenario = json.loads((project / 'tests/completion.scenario.json').read_text())
    paths = [assertion['path'] for assertion in scenario['assertions']]
    scenario['response'] = {'mode': 'compact', 'paths': paths}
    samples = []
    observations = []
    for _ in range(3):
        reply = ask(scenario)
        require(reply['ok'], str(reply.get('error')))
        result = reply['result']
        state = result['scenario']
        require(result['passed'] and state['tick'] == 1000 and state['continuation']['passed']
                and state['continuation']['continued_input_frames'] == 550, 'Completion or save replay failed')
        observations.append((state['assertions'], state['fields'], state['state_hash']))
        samples.append(result['timings_ms']['worker']['execution'])
    require(all(row == observations[0] for row in observations), 'Repeated completion results differ')
    return {'execution_ms': samples, 'execution_median_ms': statistics.median(samples),
            'assertions': state['assertions'], 'fields': state['fields']}


def prepare_schema_binary(engine, project, directory, env):
    if (project / '.engine/target/debug/engine_project').is_file():
        return
    # Use native authoring's locked Cargo settings and factory environment.
    # The extra full binary supplies the complete schema after timing finishes.
    request = directory / 'inspect.json'
    request.write_text(json.dumps({'operation': 'inspect', 'path': 'scenes/main.scene.json'}))
    shim = directory / 'schema-bin/cargo'
    shim.parent.mkdir()
    shim.write_text(
        '#!/usr/bin/env python3\nimport os, sys\n'
        'args = sys.argv[1:]\n'
        'if ("--example", "engine_authoring") in zip(args, args[1:]):\n'
        '    args.extend(["--bin", "engine_project"])\n'
        'cargo = os.environ["WORKSHOP_SCHEMA_CARGO"]\nos.execv(cargo, [cargo, *args])\n')
    shim.chmod(0o755)
    schema_env = dict(env, WORKSHOP_SCHEMA_CARGO=shutil.which('cargo'),
                      PATH=str(shim.parent) + os.pathsep + env['PATH'])
    result = workshop['run_owned'](
        [engine, 'native-authoring', '--project', project, '--request', request],
        1200, env=schema_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    result.check_returncode()


def check_first_frame(engine, project, directory):
    output = directory / 'browser'
    command = ['node', Path(__file__).with_name('check-workshop-web-play.mjs'), '--cold-start',
               '--engine', engine, '--project', project, '--output', output]
    env = dict(os.environ, CARGO_NET_OFFLINE='true')
    env.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    with (directory / 'browser.log').open('wb') as log:
        result = workshop['run_owned'](command, 2100, env=env, stdout=log, stderr=log)
    require(result.returncode == 0, f"Cold play failed: see {directory / 'browser.log'} and {output}")
    evidence = json.loads((output / 'report.json').read_text())
    require(evidence['passed'] and evidence['save_continuation']['restored_after_reload']
            and evidence['save_continuation']['resumed'],
            'Cold player failed keyboard or save/reload checks')
    launch, = evidence['runs']
    return {**launch, 'save_continuation': evidence['save_continuation']}


def probe(engine, sdk, directory, wrapper, label, comparison, nm=None, first_frame=False):
    directory.mkdir()
    require_build_space(directory)
    project = directory / 'project'
    report = {'load_before': os.getloadavg()}
    try:
        workshop['copy_workshop'](project, sdk)
        compact_cache = configure_profile(project / 'Cargo.toml', comparison, label == 'candidate')
        if comparison == 'focused-composition':
            configure_composition(project, label == 'candidate')
        if first_frame:
            report['player'] = check_first_frame(engine, project, directory)
            return report
        env = {**os.environ, 'CARGO_NET_OFFLINE': 'true', 'RUSTC_WRAPPER': str(wrapper),
               'WORKSHOP_COMPILER_LOG': str(directory / 'compiler.jsonl')}
        env.pop('ENGINE_BUILD_CACHE_SOURCE', None)
        require(not (project / '.engine').exists(), 'Cold trial requires fresh sources without cached artifacts')
        scene = project / workshop['SCENE']
        originals = {workshop['SCENE']: scene.read_bytes()}
        warm = []
        evidence = []
        with (directory / 'feedback.log').open('wb') as log:
            start = time.perf_counter()
            cold_start = time.clock_gettime(time.CLOCK_MONOTONIC)
            with session['client'](engine, project, env, log) as ask:
                for index in range(9):
                    _, edited, case = workshop['workload']('scene', index, originals)
                    edit_start = time.perf_counter()
                    scene.write_bytes(edited)
                    reply = ask(case)
                    elapsed = time.perf_counter() - edit_start
                    require(reply['ok'], str(reply.get('error')))
                    result = reply['result']
                    state = result['scenario']
                    require(result['passed'] and state['continuation']['passed']
                            and state['continuation']['continued_input_frames'] == 1, 'Scenario or save failed')
                    evidence.append([state['assertions'], state['fields'], state['document_revision']])
                    if index == 0:
                        cold_end = time.clock_gettime(time.CLOCK_MONOTONIC)
                        require(result['build_route'] == 'cargo' and result['build_cache_seed']['status'] == 'not_requested',
                                'First request must compile without a donor')
                        report['first_seconds'] = time.perf_counter() - start
                        report['source_hash'] = result['source_hash']
                        report['artifacts'] = result['cargo_output']['messages']
                        artifacts = report['artifacts']
                        require(artifacts['compiled_artifacts'] > 0 and artifacts['fresh_artifacts'] == 0,
                                'Expected the entire private target to be compiled from scratch')
                        report['native_cargo_ms'] = result['timings_ms']['native_cargo']
                    else:
                        require(result['build_route'] == 'reused' and result['cargo_output'] is None, 'Expected warm session')
                        warm.append(elapsed)
                if comparison in RUNTIME_COMPARISONS:
                    scene.write_bytes(originals[workshop['SCENE']])
                    report['completion'] = check_completion(ask, project)
                if comparison in SDK_COMPARISONS or comparison in ('physics-opt', 'focused-composition'):
                    report['declared_cases'] = check_declared_cases(engine, project, workshop['run_owned'], ask)
        scene.write_bytes(originals[workshop['SCENE']])
        incremental = project / '.engine/target/debug/incremental'
        report['incremental_bytes'] = allocated_bytes(incremental)
        report['incremental_crates'] = sorted(path.name.rsplit('-', 1)[0] for path in incremental.iterdir()
                                             if path.is_dir())
        if comparison != 'cli-opt':
            entries = report['incremental_crates']
            require('game' in entries and 'engine_project' in entries, 'Game and wrapper should remain incremental')
            if compact_cache:
                require(set(entries) == {'game', 'engine_project'}, f'Unexpected dependency caches: {entries}')
            else:
                require('engine_features' in entries, 'Expected an incremental SDK cache in the baseline')
        report.update(warm_seconds=warm, warm_median=statistics.median(warm), observations=evidence,
                      **compiler_summary(directory / 'compiler.jsonl', cold_start, cold_end),
                      target_bytes=allocated_bytes(project / '.engine/target'))
        if nm or comparison == 'focused-composition':
            prepare_schema_binary(engine, project, directory, env)
            if nm:
                report['feature_inventory'] = inventory(project, scene, nm, workshop['run_owned'])
            else:
                report['feature_inventory'] = catalog_inventory(project, scene, workshop['run_owned'])
        if comparison != 'cli-opt':
            report['game_code_edit'] = check_game_code_edit(engine, project, directory, env)
    finally:
        report['load_after'] = os.getloadavg()
        report['cleanup'] = finish_proof(project)
        (directory / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        require(not report['cleanup'].get('cleanup_failed'), str(report['cleanup']))
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--sdk', type=Path, default=workshop['ROOT'])
    parser.add_argument('--engine', type=Path, default=workshop['ROOT'] / 'target/debug/engine')
    parser.add_argument('--compare', choices=('cli-opt', 'dependency-incremental', *sorted(RUNTIME_COMPARISONS)), default='cli-opt',
                        help='Compare compiler settings, or compare feature registration and emitted code across two SDKs')
    parser.add_argument('--candidate-sdk', type=Path, help='Second SDK checkout for feature-boundary or physics3d-only')
    parser.add_argument('--baseline-first', action='store_true',
                        help='Time the baseline first, e.g. to repeat an SDK comparison in the opposite order')
    parser.add_argument('--first-frame', action='store_true',
                        help='Time cold standalone WebGL play and verify keyboard input and save/reload')
    parser.add_argument('--expect-removed-component', action='append', default=[],
                        help='Expected removed catalog key (repeat for the complete set)')
    args = parser.parse_args()
    boundary = args.compare in SDK_COMPARISONS
    if args.first_frame and boundary:
        parser.error('--first-frame compares Cargo profile settings in one SDK')
    if boundary != bool(args.candidate_sdk):
        parser.error('Provide --candidate-sdk only with feature-boundary or physics3d-only')
    if args.expect_removed_component and args.compare != 'feature-boundary':
        parser.error('--expect-removed-component requires --compare feature-boundary')
    if boundary and args.sdk.resolve() == args.candidate_sdk.resolve():
        parser.error('Use distinct SDK checkouts for the feature-boundary comparison')
    out = args.output.resolve()
    if boundary:
        for root in (args.sdk.resolve(), args.candidate_sdk.resolve()):
            if not (root / 'crates/engine_features/Cargo.toml').is_file():
                parser.error(f'Missing engine_features manifest in SDK {root}')
            if out.is_relative_to(root / 'crates'):
                parser.error('Keep proof output outside the SDK crate sources')
    nm = find_llvm_nm() if boundary else None
    require(os.name == 'posix', 'The timed rustc wrapper requires POSIX')
    require(not out.is_relative_to(workshop['SOURCE']), 'Keep proof output outside the Workshop source fixture')
    require_build_space(out.parent)
    out.mkdir()
    wrapper = (Path(__file__).resolve().parents[1] / 'dev' / 'profile-rustc.py').resolve()
    rows = {}
    candidate_first = (boundary or args.compare in ('features-opt', 'physics-opt', 'focused-composition')) and not args.baseline_first
    labels = ('candidate', 'baseline') if candidate_first else ('baseline', 'candidate')
    for label in labels:
        sdk = args.candidate_sdk if boundary and label == 'candidate' else args.sdk
        rows[label] = probe(args.engine.resolve(), sdk.resolve(), out / label, wrapper, label, args.compare,
                            nm, first_frame=args.first_frame)
    if args.first_frame:
        require_evidence_budget()
        print(json.dumps({label: row['player'] for label, row in rows.items()}, indent=2))
        return
    level_zero = (['opt-level=0'], ['rustc default (0)'])
    expected_baseline = (['opt-level=1'],) if args.compare == 'cli-opt' else level_zero
    require(rows['baseline']['cli_compiler']['optimization'] in expected_baseline
            and rows['candidate']['cli_compiler']['optimization'] in level_zero,
            'Cargo did not compile engine_cli with the expected settings')
    require(rows['baseline']['observations'] == rows['candidate']['observations'], 'Gameplay observations differ')
    if args.compare in RUNTIME_COMPARISONS:
        for label, row in rows.items():
            compiler = row['features_compiler']
            units = 32 if args.compare == 'features-codegen' and label == 'candidate' else 256
            optimization = level_zero if args.compare == 'features-opt' and label == 'candidate' else (['opt-level=1'],)
            require(compiler['codegen_units'] == [f'codegen-units={units}'] and compiler['optimization'] in optimization,
                    f'Unexpected engine_features compiler flags in {label}')
        for field in ('fields', 'assertions'):
            require(rows['baseline']['completion'][field] == rows['candidate']['completion'][field],
                    f'Completion {field} differ')
    if args.compare == 'physics-opt':
        for label, allowed in [('baseline', (['opt-level=1'],)), ('candidate', level_zero)]:
            flags = rows[label]['physics_optimization']
            require(flags.get('engine_physics') in allowed and
                    flags.get('rapier3d') == flags.get('parry3d') == ['opt-level=1'],
                    f'Unexpected 3D physics optimization in {label}: {flags}')
    require_evidence_budget()
    metrics = ('first_seconds', 'warm_median', 'cli_compiler', 'compiler_cpu_seconds', 'target_bytes', 'incremental_bytes')
    summary = {label: {key: row[key] for key in metrics} for label, row in rows.items()}
    for label, row in rows.items():
        summary[label]['top_packages_cpu_seconds'] = dict(list(row['package_cpu_seconds'].items())[:10])
        summary[label]['compiler_overlap'] = row['compiler_overlap']
        if args.compare == 'physics-opt':
            summary[label]['physics_cpu_seconds'] = row['package_cpu_seconds']['engine_physics']
        if 'completion' in row:
            summary[label]['completion_execution_median_ms'] = row['completion']['execution_median_ms']
        if 'game_code_edit' in row:
            summary[label]['game_code_edit'] = row['game_code_edit']
    if boundary or args.compare in ('physics-opt', 'focused-composition'):
        require(rows['baseline']['declared_cases'] == rows['candidate']['declared_cases'],
                'Declared scenario assertions, UI observations or continuation results differ')
        summary['declared_case_count'] = len(rows['baseline']['declared_cases'])
    if boundary or args.compare == 'focused-composition':
        summary['catalog_changes'] = compare_inventories(rows['baseline']['feature_inventory'],
                                                        rows['candidate']['feature_inventory'],
                                                        args.expect_removed_component)
    if args.compare == 'focused-composition':
        removed = summary['catalog_changes']
        require('engine.navigation_mesh@1' in removed['components']['removed']
                and 'features.sequence' in removed['systems']['removed'],
                'Expected the focused factory to omit unused navigation and sequence playback')
        for label, row in rows.items():
            catalog = row['feature_inventory']
            summary[label]['registered_components'] = len(catalog['components'])
            summary[label]['scheduled_systems'] = len(catalog['systems'])
    if args.compare == 'physics3d-only':
        before = set(rows['baseline']['package_cpu_seconds'])
        after = set(rows['candidate']['package_cpu_seconds'])
        skipped = before - after
        require({'engine_physics2d', 'rapier2d', 'parry2d'} <= skipped,
                f'Expected all three 2D physics packages to disappear, saw {sorted(skipped)}')
        require({'engine_physics', 'rapier3d', 'parry3d'} <= (before & after), 'Missing 3D solver in compiler log')
        catalogs = [row['feature_inventory']['runtime_declarations_sha256'] for row in rows.values()]
        require(catalogs[0] == catalogs[1], 'Workshop runtime declarations differ')
        summary['skipped_packages'] = sorted(skipped)
        summary['added_packages'] = sorted(after - before)
        summary['runtime_declarations_sha256'] = catalogs[0]
    print(json.dumps(summary, indent=2))


if __name__ == '__main__':
    main()
