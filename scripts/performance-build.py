#!/usr/bin/env python3
"""Measure coherent native/Wasm builds for actual generated-game code edits.

Cold means the private Cargo target did not exist. Shared registry/OS caches
are not evicted. Timing excludes browser restart and first interactive frame.
Use --project to repeat warm measurements without relabeling a warm cache cold.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import tempfile
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent


def summary(values):
    ordered = sorted(values)
    return {"count": len(values), "minimum_seconds": min(values),
            "median_seconds": statistics.median(values),
            "p95_seconds": ordered[math.ceil(len(values) * .95) - 1],
            "maximum_seconds": max(values)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--baseline-engine', type=Path,
                        help='Alternate edit pairs against a retained CLI on the same current sources/cache')
    parser.add_argument('--keep', action='store_true')
    parser.add_argument('--project', type=Path, help='Existing disposable generated counter game; edits are retained')
    parser.add_argument('--fixture', type=Path, help='Copy an existing counter fixture beside the report; never copy its caches')
    parser.add_argument('--keep-build-cache', action='store_true', help='Retain only the owned --fixture cache for another measurement')
    parser.add_argument('--profile', choices=['dev', 'release'], default='dev')
    parser.add_argument('--samples', type=int, default=3)
    parser.add_argument('--max-compiled-artifacts', type=int, default=2,
                        help='Per target, permit only game and wrapper recompilation after warmup (default: 2)')
    parser.add_argument('--require-packaging-overlap', action='store_true',
                        help='Require bindgen and native build phase intervals to overlap on each gameplay edit')
    parser.add_argument('--verify-release', action='store_true', help='After timing, test release export isolation and profile checkpoint rejection')
    args = parser.parse_args()
    if not 1 <= args.samples <= 100:
        parser.error('--samples must be between 1 and 100')
    if args.max_compiled_artifacts < 1:
        parser.error('--max-compiled-artifacts must be positive')
    if args.fixture and args.project:
        parser.error('--fixture and --project are mutually exclusive')
    if args.keep_build_cache and not args.fixture:
        parser.error('--keep-build-cache requires --fixture')
    temporary = Path(tempfile.mkdtemp(prefix='engine-build-measurement-'))
    project = args.project.resolve() if args.project else temporary / 'game'
    if args.fixture:
        project = args.output.resolve().parent / 'project'
        if project.exists():
            parser.error('--fixture requires a fresh output directory')
        require_build_space(project.parent)
        project.mkdir(parents=True)
        # The existing fixture supplies the game and its test. Generated builds,
        # journals, saves and exports are deliberately not part of this copy.
        for name in ['Cargo.toml', 'Cargo.lock', 'engine.toml', 'rust-toolchain.toml',
                     '.cargo', 'game', 'app_native', 'app_web', 'scenes', 'tests', 'assets']:
            source = args.fixture.resolve() / name
            if source.is_dir():
                shutil.copytree(source, project / name, ignore=shutil.ignore_patterns('target', '.engine'))
            elif source.is_file():
                shutil.copy2(source, project / name)
    candidate = args.engine.resolve()
    baseline = args.baseline_engine.resolve() if args.baseline_engine else None
    executable = candidate
    implementation = 'candidate'
    records = []
    checks = []
    loops = []
    baseline_loops = []
    report = {'passed': False, 'measurements': records, 'checks': checks}

    def run(label, arguments, expected_failure=False):
        print(f'Measuring {implementation}: {label}...', flush=True)
        began = time.perf_counter_ns()
        process = subprocess.run([str(executable), *map(str, arguments)], capture_output=True, text=True, timeout=1800)
        elapsed = (time.perf_counter_ns() - began) / 1e9
        phases = []
        phase_events = []
        for line in process.stderr.splitlines():
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(event, dict) and event.get('engine_progress') and event.get('status') in ['started', 'ended']:
                phase_events.append((event['phase'], event['status']))
                if event['status'] == 'ended':
                    phases.append({'phase': event['phase'], 'seconds': event['seconds']})
        envelope = json.loads(process.stdout)
        if expected_failure:
            assert process.returncode != 0 and envelope['ok'] is False, envelope
            return envelope['error']
        assert process.returncode == 0 and envelope['ok'], envelope
        result = envelope['result']
        overlapping = False
        required = [('package_bindgen', 'started'), ('package_bindgen', 'ended'),
                    ('native_build', 'started'), ('native_build', 'ended')]
        if all(event in phase_events for event in required):
            package_start, package_end, native_start, native_end = map(phase_events.index, required)
            overlapping = package_start < native_end and native_start < package_end
        if args.require_packaging_overlap and implementation == 'candidate' and label == 'one_line_gameplay_edit_native_and_wasm':
            assert overlapping, 'Bindgen and native build were serialized; inspect the packaging pipeline'
        payload_bytes = None
        if result.get('native') and result.get('web'):
            payload_bytes = {'native': Path(result['native']).stat().st_size,
                             'wasm': (Path(result['web']) / 'pkg/engine_web_bg.wasm').stat().st_size}
        records.append({'name': label, 'seconds': elapsed, 'build_id': result.get('build_id'),
                        'implementation': implementation,
                        'source_hash': result.get('source_hash'), 'profile': result.get('profile'),
                        'payload_bytes': payload_bytes,
                        'phases': phases,
                        'packaging_overlaps_native': overlapping,
                        'cargo_output': result.get('cargo_output'),
                        'successful_build_timings_ms': result.get('successful_build_timings_ms')})
        return result

    def build(label, profile=args.profile):
        return run(label, ['build', '--project', project, '--profile', profile])

    def verify(build_result, multiplier, reject_checkpoint=None):
        began = time.perf_counter_ns()
        request = json.loads((project / 'tests/advance.scenario.json').read_text())
        upper = None
        for assertion in request['assertions']:
            if assertion['path'].endswith('/my_game.counter@1/value'):
                assertion['value'] *= multiplier
                upper = dict(assertion, op='lt', value=1.01 * multiplier)
        assert upper is not None, 'Fixture must assert its 60-tick counter value'
        request['assertions'].append(upper)
        request_file = temporary / 'modified.scenario.json'
        request_file.write_text(json.dumps(request))
        native = run('modified_gameplay_scenario', ['scenario', '--project', project, '--request', request_file])
        assert native['passed'], native
        native_file = temporary / 'native.json'
        native_file.write_text(json.dumps(native))
        checkpoint_file = temporary / f"checkpoint-{build_result['build_id']}.json"
        # Imports the actual published binding; no manual second start call.
        node = r"""
import assert from 'node:assert/strict';
import {readFileSync,writeFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const [web,scenePath,requestPath,nativePath,checkpointPath,rejectPath]=process.argv.slice(1);
const {initSync,WasmSimulation}=await import(pathToFileURL(web+'/pkg/engine_web.js'));
initSync({module:readFileSync(web+'/pkg/engine_web_bg.wasm')});
const request=JSON.parse(readFileSync(requestPath)), native=JSON.parse(readFileSync(nativePath));
const game=new WasmSimulation(readFileSync(scenePath,'utf8'),request.seed);
if(rejectPath)assert.throws(()=>game.restore_checkpoint(readFileSync(rejectPath,'utf8')),/compatible|different|fingerprint|catalog|identity/i);
let restored;
for(let tick=0;tick<request.ticks;tick++) {
  const input=JSON.stringify(request.actions[tick]||{actions:{}});
  game.action_step(1,input);
  if(restored)restored.action_step(1,input);
  if(tick===Math.floor(request.ticks/2)) {
    restored=WasmSimulation.from_checkpoint(readFileSync(scenePath,'utf8'),game.checkpoint_json());
  }
}
assert.deepEqual(JSON.parse(game.state_json()),native.snapshot);
assert.deepEqual(JSON.parse(restored.state_json()),native.snapshot);
restored.free();
writeFileSync(checkpointPath,game.checkpoint_json());
game.free();
"""
        process = subprocess.run(['node', '--input-type=module', '-e', node, build_result['web'],
                                  str(project / 'scenes/main.scene.json'), str(request_file), str(native_file),
                                  str(checkpoint_file), str(reject_checkpoint or '')], capture_output=True, text=True, timeout=120)
        assert process.returncode == 0, process.stderr
        checks.append({'check': 'complete_native_wasm_snapshot_parity', 'build_id': build_result['build_id'], 'multiplier': multiplier})
        checks.append({'check': 'same_build_save_continuation', 'build_id': build_result['build_id']})
        if reject_checkpoint:
            checks.append({'check': 'previous_simulation_checkpoint_rejected', 'build_id': build_result['build_id']})
        records.append({'name': 'replay_and_parity', 'seconds': (time.perf_counter_ns() - began) / 1e9})
        return checkpoint_file

    try:
        if not args.project and not args.fixture:
            run('scaffold', ['new', project, '--template', 'game'])
        cold = not (project / '.engine/target').exists()
        first = build('fresh_private_target_native_and_wasm' if cold else 'warmup_existing_private_target')
        reused = build('unchanged_ready_project')
        assert first['build_id'] == reused['build_id']
        assert first['profile'] == args.profile
        source = project / 'game/src/lib.rs'
        original = source.read_text()
        pattern = r'counter\.speed \* (?:(\d+)\.0 \* )?context\.input'
        match = re.search(pattern, original)
        assert match, 'Use a disposable generated counter game with its original speed expression'
        initial_multiplier = int(match.group(1) or 1)
        checkpoint = verify(first, initial_multiplier)
        previous = first
        multiplier = initial_multiplier
        for index in range(args.samples):
            conditions = [('candidate', candidate)]
            if baseline:
                conditions.append(('baseline', baseline))
                if index % 2:
                    conditions.reverse()
            for implementation, executable in conditions:
                multiplier += 1
                changed = re.sub(pattern, f'counter.speed * {multiplier}.0 * context.input', original, count=1)
                assert changed != original
                began = time.perf_counter_ns()
                source.write_text(changed)
                modified = build('one_line_gameplay_edit_native_and_wasm')
                assert modified['build_id'] != previous['build_id']
                assert modified['source_hash'] != previous['source_hash']
                assert modified['profile'] == args.profile
                for target in ['native', 'wasm']:
                    compiled = modified['cargo_output'][target]['messages']['compiled_artifacts']
                    assert compiled <= args.max_compiled_artifacts, (target, compiled, args.max_compiled_artifacts)
                checks.append({'check': 'bounded_gameplay_recompilation', 'build_id': modified['build_id'],
                               'maximum_artifacts_per_target': args.max_compiled_artifacts})
                checkpoint = verify(modified, multiplier, checkpoint)
                (loops if implementation == "candidate" else baseline_loops).append((time.perf_counter_ns() - began) / 1e9)
                previous = modified
        implementation, executable = 'candidate', candidate
        # A legacy or incorrectly stamped factory must never publish weaker
        # authoring guards. Both failures must retain the last coherent bundle.
        stamp = 'builder.set_authoring_identity(env!("ENGINE_PROJECT_AUTHORING_ID"))?;'
        assert stamp in changed, 'Use the current counter factory with both compiled identity bindings'
        for replacement in ['', 'builder.set_authoring_identity("' + '0' * 64 + '")?;']:
            source.write_text(changed.replace(stamp, replacement))
            failure = run('invalid_factory_identity', ['build', '--project', project, '--profile', args.profile], True)
            assert failure['details']['cause']['code'] == 'application_identity_mismatch', failure
            status = run('identity_failure_status', ['build-status', '--project', project])
            assert status['build_id'] == modified['build_id'] and status['status'] == 'failed'
            assert not list((project / '.engine/builds').glob('.staging-*')), 'Packaging worker left staging after native failure'
        source.write_text(changed)
        checks.append({'check': 'missing_and_wrong_authoring_binding_rejected_last_good_preserved'})
        # Failure/recovery evidence is separate from the timed edit samples.
        source.write_text(changed + '\nfn broken( {\n')
        failure = run('deliberate_compiler_failure', ['build', '--project', project, '--profile', args.profile], True)
        assert failure['code'] == 'build_failed'
        failed_status = run('failed_build_status', ['build-status', '--project', project])
        assert failed_status['build_id'] == modified['build_id'] and failed_status['status'] == 'failed'
        assert any(d.get('level') == 'error' and d.get('spans') for d in failed_status['diagnostics'])
        source.write_text(changed)
        recovered = build('recover_last_good_profile')
        assert recovered['source_hash'] == modified['source_hash'] and recovered['profile'] == args.profile
        checks.append({'check': 'compiler_spans_last_good_and_recovery', 'build_id': recovered['build_id']})
        if args.verify_release:
            release = build('release_profile_validation', 'release')
            assert release['profile'] == 'release'
            verify(release, multiplier, checkpoint if args.profile == 'dev' else None)
            selected = build('reselect_measured_profile')
            output = temporary / 'release-export'
            exported = run('release_export', ['export', '--project', project, '--scene', 'scenes/main.scene.json', '--output', output])
            packaged = exported['manifest']['application_build']
            assert packaged['build_id'] == release['build_id'] and packaged['provenance']['profile'] == 'release'
            assert run('selected_after_export', ['build-status', '--project', project])['build_id'] == selected['build_id']
            assert not (output / 'app.js').exists()
            checks.append({'check': 'production_export_release_and_preview_selection_preserved', 'release_build_id': release['build_id']})
        samples = [record['seconds'] for record in records if record['name'] == 'one_line_gameplay_edit_native_and_wasm'
                   and record['implementation'] == 'candidate']
        baseline_samples = [record['seconds'] for record in records if record['name'] == 'one_line_gameplay_edit_native_and_wasm'
                            and record['implementation'] == 'baseline']
        report = {
            'passed': True,
            'format': 'engine-build-performance-report', 'version': 4,
            'engine_cli_sha256': hashlib.sha256(executable.read_bytes()).hexdigest(),
            'baseline_cli_sha256': hashlib.sha256(baseline.read_bytes()).hexdigest() if baseline else None,
            'measured_at_unix': time.time(), 'machine': platform.platform(),
            'workload': 'Generated counter game: actual one-line speed multiplier edits',
            'method': {'profile': args.profile, 'samples_per_edit_condition': args.samples,
                       'maximum_compiled_artifacts_per_target': args.max_compiled_artifacts,
                       'require_packaging_overlap': args.require_packaging_overlap,
                       'comparison': 'Adjacent edit pairs, alternating order; only the orchestrator CLI differs, both compile the same current SDK source' if baseline else None,
                       'clock': 'perf_counter_ns wall time',
                       'cold': 'fresh private project Cargo target' if cold else 'not measured: existing private target',
                       'cache_conditions': 'shared Cargo registry, OS and driver caches left intact',
                       'unchanged': 'same source/profile identity; verified published build may be reused',
                       'edit': 'native + Wasm + bindgen + source checks + coherent publication; full snapshots compared after each edit',
                       'limitations': 'One generated workload, not representative 20-edit p95 gate. Browser restart/first interactive frame are not included. Concurrent machine load must be recorded by the operator.'},
            'measurements': records, 'edit_summary': summary(samples), 'checks': checks,
            'edit_to_verified_replay_summary': summary(loops),
            'baseline_edit_summary': summary(baseline_samples) if baseline_samples else None,
            'baseline_edit_to_verified_replay_summary': summary(baseline_loops) if baseline_loops else None,
            'gameplay_change_verified': True,
            'retained_project': str(project) if args.keep or args.project or args.fixture else None,
        }
        print(json.dumps({'ok': True, 'output': str(args.output), 'edit_summary': report['edit_summary']}))
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        if args.fixture:
            report['storage_cleanup'] = finish_proof(project, keep_cache=args.keep_build_cache)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2) + '\n')
        if not args.keep:
            shutil.rmtree(temporary)


if __name__ == '__main__':
    main()
