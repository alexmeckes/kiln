#!/usr/bin/env python3
"""Compare repeated single feedback with one bounded batch on an owned fixture.

Reuses tests/advance.scenario.json in an existing test-results project. Never
creates a game or edits its sources. Cold compilation is reported separately.
Use --keep-build-cache only for an immediate follow-up investigation.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import statistics
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('desktop', ROOT / 'scripts/check-desktop-export.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def scenario_requests(project, mixed_scene):
    request = json.loads((project / 'tests/advance.scenario.json').read_text())
    request['response'] = {'mode': 'compact', 'paths': ['/tick', '/fault']}
    requests = [request]
    if mixed_scene:
        alternate = dict(request, path=mixed_scene, assertions=[
            {'path': '/tick', 'op': 'eq', 'value': request['ticks']},
            {'path': '/fault', 'op': 'eq', 'value': None}])
        requests.append(alternate)
    return requests


def summarize_run(body, stderr, *, returncode, seconds, label, batch):
    """Validate completed feedback before retaining its timing and state evidence."""
    require(
        returncode == 0 and body.get('ok') and body['result']['passed'],
        label + ': feedback failed',
    )
    value = body['result']
    phases = set()
    for line in stderr.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if isinstance(event, dict) and event.get('engine_progress'):
            phases.add(event.get('phase'))
    browser_phases = {'wasm_build', 'package_bindgen', 'bindgen_and_staging'}
    require(
        ('native_build' in phases) == (value.get('build_route', 'cargo') == 'cargo')
        and not phases.intersection(browser_phases),
        'Unexpected build phase for this feedback route',
    )
    if not label.startswith('warmup'):
        require(
            value['cargo_output']['messages']['compiled_artifacts'] == 0,
            'Warm scenario-only sample unexpectedly compiled sources',
        )
    require(value['acceptance'] is False, 'Feedback claimed full acceptance')
    states = [row['result'] for row in value['cases']] if batch else [value['scenario']]
    for state in states:
        require(
            state['passed'] and state['continuation']['passed'],
            'Scenario/save continuation failed',
        )
    return {
        'seconds': seconds,
        'timings_ms': value['timings_ms'],
        'state_hashes': [state['state_hash'] for state in states],
        'identities': value['identities'],
        'native_sha256': value['native_sha256'],
        'source_hash': value['source_hash'],
        'cargo_output': value['cargo_output'],
        'phases': sorted(phases),
    }


def require_matching_states(runs, references, count):
    actual = [state_hash for run in runs for state_hash in run['state_hashes']]
    expected = [references[index % len(references)]['state_hashes'][0]
                for index in range(count)]
    require(actual == expected, 'State leaked or changed between cases')


def median_seconds(samples, counts):
    medians = {}
    for count in counts:
        routes = {}
        for mode in ('single', 'batch'):
            seconds = [row['seconds'] for row in samples
                       if row['count'] == count and row['mode'] == mode]
            if seconds:
                routes[mode] = statistics.median(seconds)
        medians[str(count)] = routes
    return medians


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--owned-project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--mode', choices=('single', 'batch', 'compare'), default='compare')
    parser.add_argument('--counts', type=int, nargs='+', default=[1, 10, 50])
    parser.add_argument('--samples', type=int, default=3)
    parser.add_argument('--keep-build-cache', action='store_true')
    parser.add_argument(
        '--mixed-scene',
        help='Alternate the counter with this existing project-relative scene; check tick/fault and saves',
    )
    parser.add_argument(
        '--controls', action='store_true',
        help='Probe failure paths by temporarily editing the owned fixture',
    )
    args = parser.parse_args()
    project = args.owned_project.resolve()
    output = args.output.resolve()
    engine = args.engine.resolve()
    require(
        project.is_relative_to(ROOT / 'test-results'),
        'Use an explicitly owned existing test-results fixture',
    )
    require(not output.is_relative_to(project), 'Evidence must be outside the fixture')
    require(1 <= args.samples <= 5 and all(1 <= n <= 50 for n in args.counts), 'Invalid bounds')
    requests = scenario_requests(project, args.mixed_scene)
    output.mkdir(parents=True, exist_ok=False)
    paths = [output / f'single-{index}-request.json' for index in range(len(requests))]
    for path, scenario in zip(paths, requests):
        save(path, scenario)
    selection = project / '.engine/build-status.json'
    selected_before = selection.read_bytes() if selection.exists() else None
    report = {
        'format': 'engine-native-feedback-batch-v1',
        'passed': False,
        'controlled_host': False,
        'mode': args.mode,
        'samples': [],
        'workload': 'mixed' if args.mixed_scene else 'repeated',
        'requests': requests,
        'engine_sha256': hashlib.sha256(engine.read_bytes()).hexdigest(),
        'script_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        'fixture': str(project),
        'request_sha256': hashlib.sha256(
            (project / 'tests/advance.scenario.json').read_bytes()
        ).hexdigest(),
        'scope': 'Warm repeated checks; cold compilation excluded. Headless state/save checks, not device acceptance.',
    }
    environment = dict(os.environ)
    environment.pop('ENGINE_BUILD_CACHE_SOURCE', None)

    def call(label, path, batch=False):
        command = [engine, 'feedback', '--project', project, '--request', path, '--timeout-ms', '120000']
        if batch:
            command.append('--batch')
        started = time.monotonic()
        stdout_path = output / (label + '.json')
        stderr_path = output / (label + '.stderr.log')
        with stdout_path.open('w') as stdout, stderr_path.open('w') as stderr:
            result = desktop.run_owned(command, 5400, env=environment, stdout=stdout, stderr=stderr)
        seconds = time.monotonic() - started
        body = json.loads(stdout_path.read_text())
        stderr = stderr_path.read_text()
        summary = summarize_run(
            body, stderr, returncode=result.returncode, seconds=seconds,
            label=label, batch=batch,
        )
        current_selection = selection.read_bytes() if selection.exists() else None
        require(current_selection == selected_before, 'Selected publication changed')
        return summary

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Batch proof cancelled')

    signal.signal(signal.SIGTERM, interrupted)
    try:
        require_build_space(project)
        report['warmup'] = call('warmup', paths[0])
        references = [report['warmup']]
        for index, path in enumerate(paths[1:], 1):
            references.append(call(f'warmup-{index}', path))
        report['references'] = references
        save(output / 'report.json', report)
        print(json.dumps({'phase': 'warmup', 'seconds': report['warmup']['seconds']}), flush=True)
        for count in args.counts:
            batch_path = output / f'batch-{count}-request.json'
            cases = [{'id': f'case-{index}', 'scenario': requests[index % len(requests)]}
                     for index in range(count)]
            save(batch_path, {'cases': cases})
            for sample in range(args.samples):
                # Alternate order to reduce systematic warm-cache/order bias.
                modes = ['single', 'batch'] if sample % 2 == 0 else ['batch', 'single']
                for mode in modes:
                    if args.mode not in ('compare', mode):
                        continue
                    row = {'count': count, 'sample': sample, 'mode': mode, 'load_before': os.getloadavg()}
                    start = time.monotonic()
                    if mode == 'single':
                        results = [
                            call(f'{count}-{sample}-single-{index}', paths[index % len(paths)])
                            for index in range(count)
                        ]
                    else:
                        results = [call(f'{count}-{sample}-batch', batch_path, batch=True)]
                    row.update(seconds=time.monotonic() - start, runs=results, load_after=os.getloadavg())
                    require_matching_states(results, references, count)
                    report['samples'].append(row)
                    save(output / 'report.json', report)
                    print(json.dumps({k: row[k] for k in ('count', 'sample', 'mode', 'seconds')}), flush=True)
        report['medians_seconds'] = median_seconds(report['samples'], args.counts)
        if args.controls:
            from native_feedback_batch_controls import check_controls
            report['controls'] = check_controls(
                project, output / 'controls', engine, environment, desktop.run_owned,
            )
        report['passed'] = True
    finally:
        report['cleanup'] = finish_proof(project, keep_cache=args.keep_build_cache)
        save(output / 'report.json', report)
        print(json.dumps({'passed': report['passed'], 'cleanup': report['cleanup']}), flush=True)
    require('cleanup_failed' not in report['cleanup'], 'Proof cleanup failed; inspect report')


if __name__ == '__main__':
    main()
