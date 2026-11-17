#!/usr/bin/env python3
"""Compare retained ui_text example binaries; no builds, devices or cache copies.

Build both from the same fixture sources. Complete outputs and checkpoints must
match. Requested allocations are the work gate; elapsed times are informational.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import platform
import statistics
import subprocess


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_allocations(baseline, candidate, improve_stages):
    """Every stage is bounded; selected stages must strictly improve both metrics."""
    for stage in ('validation', 'layout', 'tick'):
        for metric in ('allocation_calls', 'requested_bytes'):
            before = baseline[stage][metric]
            after = candidate[stage][metric]
            assert after <= before, f'{stage}/{metric} regressed'
            if stage in improve_stages:
                assert after < before, f'{stage}/{metric} did not improve'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', required=True, type=Path)
    parser.add_argument('--candidate', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--pairs', type=int, choices=range(1, 6), default=3)
    parser.add_argument('--improve-stage', action='append', choices=('validation', 'layout', 'tick'),
                        help='Require strict allocation improvement for these stages (default: all); other stages must not regress')
    args = parser.parse_args()
    improve_stages = args.improve_stage or ['validation', 'layout', 'tick']
    args.output.mkdir(parents=False, exist_ok=False)
    binaries = {side: getattr(args, side).resolve() for side in ('baseline', 'candidate')}
    report = {'passed': False, 'host': platform.platform(), 'runs': [],
              'scope': 'Native dev ui_text fixture, exact complete outputs/checkpoints; requested allocations, not live memory. Elapsed CPU work includes preemption; no GPU/FPS claim.',
              'binaries': {side: digest(path) for side, path in binaries.items()},
              'strict_allocation_stages': improve_stages}

    def run(side, name, *flags):
        path = args.output / (name + '.json')
        with path.open('w') as stdout, path.with_suffix('.log').open('w') as stderr:
            subprocess.run([str(binaries[side]), *flags], stdout=stdout, stderr=stderr,
                           check=True, timeout=120)
        return json.loads(path.read_text())

    try:
        original = run('baseline', 'baseline-conformance')
        assert original['ok'] is True, 'Baseline fixture failed'
        assert original == run('candidate', 'candidate-conformance'), 'Complete fixture outputs differ'
        reference = None
        for pair in range(args.pairs):
            for side in (('baseline', 'candidate') if pair % 2 == 0 else ('candidate', 'baseline')):
                value = run(side, f'{pair}-{side}', '--bench')
                for stage in ('validation', 'layout', 'tick'):
                    samples = value[stage]['samples_ms']
                    assert len(samples) == 50 and all(math.isfinite(x) and x >= 0 for x in samples), 'Invalid timing samples'
                state = {key: value[key] for key in ('initial_checkpoint', 'final_checkpoint', 'final_layout')}
                if reference is None:
                    reference = state
                assert reference == state, 'Complete benchmark state/layout differs'
                report['runs'].append({'pair': pair, 'side': side,
                                       **{stage: value[stage] for stage in ('validation', 'layout', 'tick')}})
            current = {row['side']: row for row in report['runs'] if row['pair'] == pair}
            check_allocations(current['baseline'], current['candidate'], improve_stages)
            print(f'Pair {pair + 1}/{args.pairs}: exact output and allocation gates passed', flush=True)
        report['median_ms'] = {
            stage: {side: statistics.median(row[stage]['median_ms'] for row in report['runs']
                                           if row['side'] == side) for side in binaries}
            for stage in ('validation', 'layout', 'tick')}
        assert report['binaries'] == {side: digest(path) for side, path in binaries.items()}, 'Executable changed'
        report['passed'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
