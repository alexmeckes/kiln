#!/usr/bin/env python3
"""Pair retained native executables without builds; require exact state equality."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess


PROGRAMS = ('runtime_hotpaths_bench', 'sprite_animation_bench')
SIDES = ('baseline', 'candidate')
OPERATIONS = (
    'scene_projection', 'presentation', 'checkpoint',
    'edited_candidate', 'complete_tick',
)
SPRITE_WORKLOADS = ('static', 'animated', 'controlled')


def resolve_program(directory, program):
    if os.name == 'nt':
        candidate = (directory / f'{program}.exe').resolve()
        if candidate.is_file():
            return candidate
    return (directory / program).resolve()


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run_benchmark(executable, output_root, pair, side, program):
    """Run one retained executable; compilation is deliberately outside this tool."""
    name = f'{pair}-{side}-{program}'
    output = (output_root / name).resolve()
    with (output_root / f'{name}.log').open('w') as log:
        subprocess.run(
            [str(executable), '--output', str(output)],
            stdout=log,
            stderr=subprocess.STDOUT,
            check=True,
            timeout=180,
        )
    return json.loads((output / 'report.json').read_text())


def compare_states(output_root, pair, program):
    """Timing differences are meaningful only if complete saved outputs agree."""
    baseline = output_root / f'{pair}-baseline-{program}'
    candidate = output_root / f'{pair}-candidate-{program}'
    files = sorted(path.name for path in baseline.glob('*.json') if path.name != 'report.json')
    candidate_files = sorted(
        path.name for path in candidate.glob('*.json') if path.name != 'report.json'
    )
    if not files or files != candidate_files:
        raise ValueError(f'Missing or different state files: {pair}/{program}')
    for name in files:
        if (baseline / name).read_bytes() != (candidate / name).read_bytes():
            raise ValueError(f'State mismatch: {pair}/{program}/{name}')


def median_comparison(cohorts, measure):
    """Give each run equal weight, including when comparing tail latencies."""
    row = {
        side: statistics.median(measure(cohort['results'][side]) for cohort in cohorts)
        for side in SIDES
    }
    row['reduction_percent'] = 100 * (1 - row['candidate'] / row['baseline']) if row['baseline'] else None
    return row


def summarize(cohorts):
    summary = {}
    baseline = cohorts[0]['results']['baseline']
    for workload in baseline['runtime_hotpaths_bench']['results']:
        def runtime(result):
            return result['runtime_hotpaths_bench']['results'][workload]

        for operation in OPERATIONS:
            summary[f'{workload}/{operation}'] = median_comparison(
                cohorts, lambda result: runtime(result)[operation]['median_ms'],
            )
        summary[f'{workload}/complete_tick_p95'] = median_comparison(
            cohorts, lambda result: runtime(result)['complete_tick']['p95_ms'],
        )
        summary[f'{workload}/world_validation'] = median_comparison(
            cohorts, lambda result: runtime(result)['profiled_phases']['world_validation']['median_ms'],
        )
        # Aggregate the full measured intervals. A reciprocal median would hide stalls.
        summary[f'{workload}/ticks_per_second'] = {
            side: statistics.median(
                1000 / statistics.mean(runtime(pair['results'][side])['complete_tick']['samples_ms'])
                for pair in cohorts
            )
            for side in SIDES
        }
    if 'sprite_animation_bench' not in baseline:
        return summary
    for workload in SPRITE_WORKLOADS:
        summary[f'sprites/{workload}'] = median_comparison(
            cohorts,
            lambda result: result['sprite_animation_bench'][workload]['median_ms'],
        )
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--runtime-only', action='store_true',
                        help='Compare only runtime_hotpaths_bench; no sprite binaries needed')
    args = parser.parse_args()
    programs = ('runtime_hotpaths_bench',) if args.runtime_only else PROGRAMS
    args.output.mkdir(parents=False, exist_ok=False)
    binaries = {
        side: {program: resolve_program(getattr(args, side), program) for program in programs}
        for side in SIDES
    }
    report = {
        'passed': False,
        'platform': platform.platform(),
        'scope': 'Native release CPU; three alternating pairs; no builds during measurements. Exact complete state comparisons. No GPU/device/transport claim.',
        'executables': {
            side: {program: digest(path) for program, path in programs.items()}
            for side, programs in binaries.items()
        },
        'cohorts': [],
    }
    try:
        for pair in range(3):
            order = ['baseline', 'candidate'] if pair % 2 == 0 else ['candidate', 'baseline']
            cohort = {'order': order, 'results': {}}
            for side in order:
                cohort['results'][side] = {}
                for program in programs:
                    cohort['results'][side][program] = run_benchmark(
                        binaries[side][program], args.output, pair, side, program,
                    )
            for program in programs:
                compare_states(args.output, pair, program)
            # A failed or incomplete pair never contributes to the summary.
            report['cohorts'].append(cohort)
        report.update(passed=True, summary=summarize(report['cohorts']))
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report['summary'], indent=2))


if __name__ == '__main__':
    main()
