#!/usr/bin/env python3
"""Measure coherent native/Wasm builds for actual generated-game code edits.

Cold means the private Cargo target did not exist. Shared registry/OS caches
are not evicted. Timing excludes browser restart and first interactive frame.
Use --project to repeat warm measurements without relabeling a warm cache cold.
"""
import argparse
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
    parser.add_argument('--keep', action='store_true')
    parser.add_argument('--project', type=Path, help='Existing disposable generated counter game; edits are retained')
    parser.add_argument('--profile', choices=['dev', 'release'], default='dev')
    parser.add_argument('--samples', type=int, default=3)
    parser.add_argument('--verify-release', action='store_true', help='After timing, test release export isolation and profile checkpoint rejection')
    args = parser.parse_args()
    if not 1 <= args.samples <= 100:
        parser.error('--samples must be between 1 and 100')
    temporary = Path(tempfile.mkdtemp(prefix='engine-build-measurement-'))
    project = args.project.resolve() if args.project else temporary / 'game'
    executable = ROOT / 'target/debug/engine'
    records = []
    checks = []

    def run(label, arguments, expected_failure=False):
        print(f'Measuring {label}...', flush=True)
        began = time.perf_counter_ns()
        process = subprocess.run([str(executable), *map(str, arguments)], capture_output=True, text=True, timeout=1800)
        elapsed = (time.perf_counter_ns() - began) / 1e9
        envelope = json.loads(process.stdout)
        if expected_failure:
            assert process.returncode != 0 and envelope['ok'] is False, envelope
            return envelope['error']
        assert process.returncode == 0 and envelope['ok'], envelope
        result = envelope['result']
        payload_bytes = None
        if result.get('native') and result.get('web'):
            payload_bytes = {'native': Path(result['native']).stat().st_size,
                             'wasm': (Path(result['web']) / 'pkg/engine_web_bg.wasm').stat().st_size}
        records.append({'name': label, 'seconds': elapsed, 'build_id': result.get('build_id'),
                        'source_hash': result.get('source_hash'), 'profile': result.get('profile'),
                        'payload_bytes': payload_bytes,
                        'successful_build_timings_ms': result.get('successful_build_timings_ms')})
        return result

    def build(label, profile=args.profile):
        return run(label, ['build', '--project', project, '--profile', profile])

    def verify(build_result, multiplier, reject_checkpoint=None):
        request = json.loads((project / 'tests/advance.scenario.json').read_text())
        for assertion in request['assertions']:
            if assertion['path'].endswith('/my_game.counter@1/value'):
                assertion['value'] *= multiplier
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
for(let tick=0;tick<request.ticks;tick++)game.action_step(1,JSON.stringify(request.actions[tick]||{actions:{}}));
assert.deepEqual(JSON.parse(game.state_json()),native.snapshot);
writeFileSync(checkpointPath,game.checkpoint_json());
game.free();
"""
        process = subprocess.run(['node', '--input-type=module', '-e', node, build_result['web'],
                                  str(project / 'scenes/main.scene.json'), str(request_file), str(native_file),
                                  str(checkpoint_file), str(reject_checkpoint or '')], capture_output=True, text=True, timeout=120)
        assert process.returncode == 0, process.stderr
        checks.append({'check': 'complete_native_wasm_snapshot_parity', 'build_id': build_result['build_id'], 'multiplier': multiplier})
        return checkpoint_file

    try:
        if not args.project:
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
        for index in range(args.samples):
            multiplier = initial_multiplier + index + 1
            changed = re.sub(pattern, f'counter.speed * {multiplier}.0 * context.input', original, count=1)
            assert changed != original
            source.write_text(changed)
            modified = build('one_line_gameplay_edit_native_and_wasm')
            assert modified['build_id'] != previous['build_id']
            assert modified['source_hash'] != previous['source_hash']
            assert modified['profile'] == args.profile
            checkpoint = verify(modified, multiplier, checkpoint)
            previous = modified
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
        samples = [record['seconds'] for record in records if record['name'] == 'one_line_gameplay_edit_native_and_wasm']
        report = {
            'format': 'engine-build-performance-report', 'version': 2,
            'measured_at_unix': time.time(), 'machine': platform.platform(),
            'workload': 'Generated counter game: actual one-line speed multiplier edits',
            'method': {'profile': args.profile, 'samples_per_edit_condition': args.samples,
                       'clock': 'perf_counter_ns wall time',
                       'cold': 'fresh private project Cargo target' if cold else 'not measured: existing private target',
                       'cache_conditions': 'shared Cargo registry, OS and driver caches left intact',
                       'unchanged': 'same source/profile identity; verified published build may be reused',
                       'edit': 'native + Wasm + bindgen + source checks + coherent publication; full snapshots compared after each edit',
                       'limitations': 'One generated workload, not representative 20-edit p95 gate. Browser restart/first interactive frame are not included. Concurrent machine load must be recorded by the operator.'},
            'measurements': records, 'edit_summary': summary(samples), 'checks': checks,
            'gameplay_change_verified': True,
            'retained_project': str(project) if args.keep or args.project else None,
        }
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps({'ok': True, 'output': str(args.output), 'edit_summary': report['edit_summary']}))
    finally:
        if not args.keep:
            shutil.rmtree(temporary)


if __name__ == '__main__':
    main()
