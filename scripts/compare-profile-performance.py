#!/usr/bin/env python3
"""Compare retained release CLIs on a bundled fixture; never compile during timing.

Manifest projects dispatch both CLIs to one selected worker, so are rejected.
Passing means equivalent workload/state and valid timing evidence, not a speedup.
"""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import statistics
import subprocess


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def equivalent(left, right):
    for value in (left, right):
        if value.get('passed') is not True or not all(value.get('validation', {}).get(key) is True
                for key in ('exact_snapshot_replay', 'scenario_assertions', 'clock_valid', 'provenance_unchanged')):
            raise ValueError('Profiling assertions, replay, clocks and provenance must pass')
    for key in ('source', 'catalog_digest', 'application_identity', 'request_digest', 'input_digest'):
        if left['identity'][key] != right['identity'][key]:
            raise ValueError(f'Workload identity changed: {key}')
    for key in ('workload', 'schedule', 'reference'):
        if left[key] != right[key]:
            raise ValueError(f'Complete reference/workload differs: {key}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', required=True, type=Path)
    parser.add_argument('--candidate', required=True, type=Path)
    parser.add_argument('--project', required=True, type=Path)
    parser.add_argument('--request', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--pairs', type=int, default=5, choices=range(3, 11))
    args = parser.parse_args()
    if (args.project / 'engine.toml').exists():
        parser.error('Use a bundled non-manifest fixture; project dispatch would measure the same worker')
    args.output.mkdir(parents=False, exist_ok=False)
    binaries = {side: getattr(args, side).resolve() for side in ('baseline', 'candidate')}
    report = {'passed': False, 'scope': 'Alternating native release CPU profiles; no GPU or display timing',
              'platform': platform.platform(), 'executables': {s: digest(p) for s, p in binaries.items()},
              'request_sha256': digest(args.request), 'pairs': []}
    reference = None
    try:
        for pair in range(args.pairs):
            order = ['baseline', 'candidate'] if pair % 2 == 0 else ['candidate', 'baseline']
            results = {}
            for side in order:
                path = args.output / f'{pair}-{side}.json'
                with path.open('w') as out, path.with_suffix('.stderr.log').open('w') as err:
                    subprocess.run([str(binaries[side]), 'profile', '--project', str(args.project.resolve()),
                                    '--request', str(args.request.resolve())],
                                   stdout=out, stderr=err, check=True, timeout=180)
                envelope = json.loads(path.read_text())
                if envelope.get('ok') is not True:
                    raise ValueError('Profile transport failed')
                result = envelope['result']
                if result['identity']['native_sha256'] != report['executables'][side]:
                    raise ValueError('Profiler did not run the requested retained executable')
                reference = reference or result
                equivalent(reference, result)
                results[side] = result
            metrics = {}
            for metric in ('tick.total', 'phase.world_validation', 'phase.restore_validation', 'phase.presentation'):
                metrics[metric] = {}
                for quantile in ('median_ms', 'p95_ms'):
                    before, after = [results[s]['timings'][metric][quantile] for s in ('baseline', 'candidate')]
                    if not (0 < before < float('inf') and 0 <= after < float('inf')):
                        raise ValueError('Invalid timing sample')
                    metrics[metric][quantile] = {'baseline': before, 'candidate': after,
                                                'reduction_percent': 100 * (1 - after / before)}
            report['pairs'].append({'order': order, 'metrics': metrics})
            print(f'Completed pair {pair + 1}/{args.pairs}', flush=True)
        if digest(args.request) != report['request_sha256'] or any(
                digest(path) != report['executables'][side] for side, path in binaries.items()):
            raise ValueError('Request or retained executable changed during measurement')
        report['median_paired_reduction_percent'] = {
            metric: {q: statistics.median(pair['metrics'][metric][q]['reduction_percent']
                                         for pair in report['pairs']) for q in ('median_ms', 'p95_ms')}
            for metric in report['pairs'][0]['metrics']}
        report['passed'] = True
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
