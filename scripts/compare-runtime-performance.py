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
    assert files and files == candidate_files
    for name in files:
        assert (baseline / name).read_bytes() == (candidate / name).read_bytes(), (
            f'State mismatch: {pair}/{program}/{name}'
        )


def median_comparison(cohorts, read_median):
    """Give each run equal weight by comparing medians of per-run medians."""
    row = {
        side: statistics.median(read_median(cohort['results'][side]) for cohort in cohorts)
        for side in SIDES
    }
    row['reduction_percent'] = 100 * (1 - row['candidate'] / row['baseline'])
    return row


def summarize(cohorts):
    summary = {}
    runtime_results = cohorts[0]['results']['baseline']['runtime_hotpaths_bench']['results']
    for workload in runtime_results:
        for operation in OPERATIONS:
            summary[f'{workload}/{operation}'] = median_comparison(
                cohorts,
                lambda result: result['runtime_hotpaths_bench']['results'][workload][operation]['median_ms'],
            )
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
    args = parser.parse_args()
    args.output.mkdir(parents=False, exist_ok=False)
    binaries = {
        side: {program: resolve_program(getattr(args, side), program) for program in PROGRAMS}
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
                for program in PROGRAMS:
                    cohort['results'][side][program] = run_benchmark(
                        binaries[side][program], args.output, pair, side, program,
                    )
            for program in PROGRAMS:
                compare_states(args.output, pair, program)
            # A failed or incomplete pair never contributes to the summary.
            report['cohorts'].append(cohort)
        report.update(passed=True, summary=summarize(report['cohorts']))
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report['summary'], indent=2))


if __name__ == '__main__':
    main()
