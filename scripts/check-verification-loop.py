#!/usr/bin/env python3
"""Measure three warm, complete iteration verifications of an existing project.

Run an ordinary iteration first to warm its native/Wasm/test artifacts. This
helper never edits or cleans the supplied project; its owner retains responsibility
for proof-cache cleanup. Verification may build if inputs changed, but such a run
is rejected as warm timing evidence. No browser, export or new game is created.
"""
import argparse
import importlib.util
import json
from pathlib import Path

from build_storage import require_build_space
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('owned_process', ROOT / 'scripts/check-desktop-export.py')
owned = importlib.util.module_from_spec(spec)
spec.loader.exec_module(owned)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--target', choices=['web', 'macos'], default='web')
    parser.add_argument('--baseline', type=Path, help='Earlier report.json from this helper on the same authored fixture')
    args = parser.parse_args()
    project, output = args.project.resolve(), args.output.resolve()
    if output.is_relative_to(project) and not output.is_relative_to(project / '.engine/evidence'):
        parser.error('output must be outside the project or under .engine/evidence')
    output.mkdir(parents=True, exist_ok=False)
    report = {'format': 'engine-verification-loop-v1', 'passed': False, 'project': str(project),
              'target': args.target, 'samples': [],
              'scope': 'Warm iteration wall time including every diagnostic, test, UI, native/Wasm replay, save and freshness stage. No device or cold-build performance claim.'}
    try:
        require_build_space(project)
        original = None
        for index in range(3):
            directory = output / f'run-{index + 1}'
            command = [str(args.engine.resolve()), 'verify', '--project', str(project),
                       '--mode', 'iteration', '--target', args.target, '--output', str(directory)]
            start = time.monotonic()
            with (output / f'run-{index + 1}.json').open('w') as stdout, (output / f'run-{index + 1}.stderr.log').open('w') as stderr:
                result = owned.run_owned(command, 1800, stdout=stdout, stderr=stderr)
            sample = {'seconds': time.monotonic() - start, 'exit_code': result.returncode,
                      'report': str(directory / 'report.json')}
            report['samples'].append(sample)
            require(result.returncode == 0, f'Iteration {index + 1} failed; see retained logs')
            evidence = json.loads((directory / 'report.json').read_text())
            require(evidence['passed'] is True and evidence['mode'] == 'iteration' and evidence['target'] == args.target
                    and evidence['full_acceptance'] is False, 'Expected complete passing iteration evidence')
            required = ['development_build', 'project_diagnostics', 'declared_tests', 'authored_ui',
                        'simulation_parity_and_saves', 'final_freshness']
            require(all(evidence['coverage'].get(name) == 'passed' for name in required), 'Incomplete verification coverage')
            require(evidence['build_work']['build_reused'] is True, 'Warm measurement requires a reused development build')
            require(evidence['tests']['cargo']['messages']['compiled_artifacts'] == 0,
                    'Warm measurement requires already-built Rust tests; warm up and rerun')
            observation = {'sources': json.loads((directory / 'source-guard.json').read_text()),
                           'suite_id': evidence['suite_id'], 'coverage': evidence['coverage'],
                           'build_id': evidence['development_build_id']}
            if original is None:
                original = observation
            require(observation == original, 'Inputs, selection or coverage changed between timing samples')
            sample['stages'] = {stage['stage']: stage['seconds'] for stage in evidence['stages']}
            sample['test_timings_seconds'] = evidence['tests']['timings_seconds']
        report['observation'] = original
        report['median_seconds'] = statistics.median(sample['seconds'] for sample in report['samples'])
        report['stage_medians_seconds'] = {
            stage: statistics.median(sample['stages'][stage] for sample in report['samples'])
            for stage in report['samples'][0]['stages']}
        if args.baseline:
            baseline = json.loads(args.baseline.read_text())
            require(baseline['passed'] is True and baseline['format'] == report['format']
                    and baseline['target'] == args.target, 'Baseline must be a passing measurement of the same target')
            for key in ['sources', 'suite_id', 'coverage']:
                require(baseline['observation'][key] == original[key], f'Baseline {key} differs; comparison is not like-for-like')
            report['comparison'] = {'baseline': str(args.baseline.resolve()),
                                    'baseline_median_seconds': baseline['median_seconds'],
                                    'reduction_percent': 100 * (1 - report['median_seconds'] / baseline['median_seconds']),
                                    'performance_improved': report['median_seconds'] < baseline['median_seconds']}
        report['passed'] = True
    except (AssertionError, OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
        report['error'] = str(error)
    finally:
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
