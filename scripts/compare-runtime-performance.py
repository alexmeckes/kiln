#!/usr/bin/env python3
"""Pair retained native executables without builds; require exact state equality."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import statistics
import subprocess


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=False, exist_ok=False)
    programs = ['runtime_hotpaths_bench', 'sprite_animation_bench']
    binaries = {side: {p: (getattr(args, side) / p).resolve() for p in programs}
                for side in ['baseline', 'candidate']}
    report = {'passed': False, 'platform': platform.platform(),
              'scope': 'Native release CPU; three alternating pairs; no builds during measurements. Exact complete state comparisons. No GPU/device/transport claim.',
              'executables': {s: {p: digest(f) for p, f in files.items()} for s, files in binaries.items()},
              'cohorts': []}
    try:
        for pair in range(3):
            cohort = {'order': ['baseline', 'candidate'] if pair % 2 == 0 else ['candidate', 'baseline'], 'results': {}}
            for side in cohort['order']:
                cohort['results'][side] = {}
                for program in programs:
                    output = (args.output / f'{pair}-{side}-{program}').resolve()
                    with (args.output / f'{pair}-{side}-{program}.log').open('w') as log:
                        subprocess.run([str(binaries[side][program]), '--output', str(output)],
                                       stdout=log, stderr=subprocess.STDOUT, check=True, timeout=180)
                    cohort['results'][side][program] = json.loads((output / 'report.json').read_text())
            for program in programs:
                baseline = args.output / f'{pair}-baseline-{program}'
                candidate = args.output / f'{pair}-candidate-{program}'
                files = sorted(p.name for p in baseline.glob('*.json') if p.name != 'report.json')
                assert files and files == sorted(p.name for p in candidate.glob('*.json') if p.name != 'report.json')
                for name in files:
                    assert (baseline / name).read_bytes() == (candidate / name).read_bytes(), f'State mismatch: {pair}/{program}/{name}'
            report['cohorts'].append(cohort)
        summary = {}
        for count in report['cohorts'][0]['results']['baseline']['runtime_hotpaths_bench']['results']:
            for operation in ['scene_projection', 'presentation', 'checkpoint', 'edited_candidate', 'complete_tick']:
                row = {s: statistics.median(c['results'][s]['runtime_hotpaths_bench']['results'][count][operation]['median_ms'] for c in report['cohorts']) for s in binaries}
                row['reduction_percent'] = 100 * (1 - row['candidate'] / row['baseline'])
                summary[f'{count}/{operation}'] = row
        for workload in ['static', 'animated', 'controlled']:
            row = {s: statistics.median(c['results'][s]['sprite_animation_bench'][workload]['median_ms'] for c in report['cohorts']) for s in binaries}
            row['reduction_percent'] = 100 * (1 - row['candidate'] / row['baseline'])
            summary[f'sprites/{workload}'] = row
        report.update(passed=True, summary=summary)
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report['summary'], indent=2))


if __name__ == '__main__':
    main()
