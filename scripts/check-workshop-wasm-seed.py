#!/usr/bin/env python3
"""Benchmark the experimental Wasm-only seed patch on two disposable Workshop projects."""
import argparse
import json
import os
from pathlib import Path
import runpy
import signal
import subprocess
import tempfile
import threading
import time

from build_storage import allocated_bytes, finish_proof, require_build_space

ROOT = Path(__file__).resolve().parents[1]
copy_workshop = runpy.run_path(str(ROOT / 'scripts/check-workshop-edit-loop.py'))['copy_workshop']
checks = runpy.run_path(str(ROOT / 'scripts/check-native-authoring.py'))
run_owned = checks['owned'].run_owned
require = checks['require']


def call(engine, project, folder, name, arguments, env):
    print(f'{folder.name}: {name}', flush=True)
    start = time.monotonic()
    with (folder / f'{name}.json').open('w') as out, (folder / f'{name}.log').open('w') as err:
        result = run_owned([engine, *arguments, '--project', project], 3600,
                           stdout=out, stderr=err, env=env)
    seconds = time.monotonic() - start
    require(result.returncode == 0, f'{name} failed in {folder}')
    envelope = json.loads((folder / f'{name}.json').read_text())
    require(envelope['ok'] and envelope['result']['passed'], f'{name} did not pass')
    return seconds, envelope['result']


def measure(engine, project, folder, donor, env):
    require_build_space(project.parent)
    copy_workshop(project)
    folder.mkdir()
    request = project / 'tests/focus-active.scenario.json'
    warm_seconds, warm = call(engine, project, folder, 'feedback',
                              ['feedback', '--request', request], env)
    target = project / '.engine/target'
    require(warm['scenario']['continuation']['passed'] and (target / 'debug/deps').is_dir()
            and not (target / 'wasm32-unknown-unknown').exists(), 'Expected a warm native-only target')
    # Seed only after native playtesting. The baseline becomes the compatible donor.
    verify_env = dict(env, ENGINE_BUILD_CACHE_SOURCE=str(donor)) if donor else env
    seconds, summary = call(engine, project, folder, 'verify', [
        'verify', '--mode', 'iteration', '--output', folder / 'iteration', '--timeout', '1800'], verify_env)
    detail = checks['validate_iteration'](folder, summary)
    build = json.loads((folder / 'iteration/build.json').read_text())['result']
    receipt = build['build_cache_seed']
    counts = {name: {k: data['messages'][k] for k in ('compiled_artifacts', 'fresh_artifacts')}
              for name, data in build['cargo_output'].items()}
    require(counts['native']['compiled_artifacts'] == 0, 'Paired build recompiled native artifacts')
    if donor:
        require(receipt['status'] == 'seeded' and receipt['scope'] == 'wasm_only', f'Unexpected seed: {receipt}')
    else:
        require(receipt['status'] == 'not_requested', 'Baseline used a donor')
    return {'feedback_seconds': warm_seconds, 'verification_seconds': seconds,
            'paired_build_seconds': next(s['seconds'] for s in detail['stages'] if s['stage'] == 'build'),
            'profile_timings_ms': build['successful_build_timings_ms'], 'seed': receipt, 'cargo': counts,
            'suite_id': detail['suite_id'], 'scenario_count': detail['scenario_count'],
            'target_allocated_bytes': allocated_bytes(target)}


def sample_storage(projects, stopped, samples):
    while True:
        size = subprocess.run(['du', '-sk', str(projects)], capture_output=True, text=True)
        if size.returncode == 0:
            samples.append(int(size.stdout.split()[0]) * 1024)
        if stopped.wait(10):
            return


def compare_runs(output, runs):
    def replay(name):
        folder = output / name
        native = json.loads((folder / 'feedback.json').read_text())['result']['native_sha256']
        build = json.loads((folder / 'iteration/build.json').read_text())['result']
        require(native == build['provenance']['payloads']['native'], f'{name}: native executable changed')
        report = json.loads((folder / 'iteration/simulation/report.json').read_text())
        return [(case['path'], case['request_sha256'], case['snapshot_sha256']) for case in report['cases']]

    # Suite IDs bind the canonical project directory. Compare the declared input
    # bytes, order and final state across the two independent Workshop roots.
    require(replay('baseline') == replay('seeded'), 'Workshop scenario requests or final snapshots differ')
    baseline, candidate = runs['baseline'], runs['seeded']
    saved_artifacts = baseline['cargo']['wasm']['compiled_artifacts'] - candidate['cargo']['wasm']['compiled_artifacts']
    saved_seconds = baseline['verification_seconds'] - candidate['verification_seconds']
    return {'keep': saved_artifacts > 0 and saved_seconds > 0, 'seconds_saved': saved_seconds,
            'wasm_compilations_saved': saved_artifacts}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True, help='Fresh evidence directory')
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    # Keep unpublished compiler caches outside the repository evidence budget.
    projects = Path(tempfile.mkdtemp(prefix='workshop-wasm-seed-')).resolve()
    env = dict(os.environ)
    env.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    report = {'passed': False, 'projects': str(projects), 'runs': {}, 'cleanup': {}}

    def interrupt(signum, frame):
        raise KeyboardInterrupt('Workshop proof interrupted')

    signal.signal(signal.SIGTERM, interrupt)
    stopped, samples = threading.Event(), []
    sampler = threading.Thread(target=sample_storage, args=(projects, stopped, samples))
    sampler.start()
    try:
        donor = projects / 'baseline'
        for name in ('baseline', 'seeded'):
            row = measure(args.engine.resolve(), projects / name, output / name,
                          donor if name == 'seeded' else None, env)
            report['runs'][name] = row
            (output / 'report.json').write_text(json.dumps(report, indent=2))
        report['performance_gate'] = compare_runs(output, report['runs'])
        report['passed'] = True
    finally:
        stopped.set()
        sampler.join()
        samples.append(allocated_bytes(projects))
        report['sampled_peak_project_bytes'] = max(samples)
        for name in ('seeded', 'baseline'):
            cleanup = finish_proof(projects / name)
            report['cleanup'][name] = cleanup
            if cleanup.get('cleanup_failed'):
                report['passed'] = False
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        require(all('cleanup_failed' not in c for c in report['cleanup'].values()), 'Proof cache cleanup failed')
    print(json.dumps(report['performance_gate']))
    require(report['performance_gate']['keep'], 'Performance gate rejected this candidate')


if __name__ == '__main__':
    main()
