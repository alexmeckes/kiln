#!/usr/bin/env python3
"""Compare retained native CLIs or project releases on a non-manifest fixture.

Manifest projects dispatch both CLIs to one selected worker, so are rejected.
Passing means equivalent workload/state and valid timing evidence, not a speedup.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess

VALIDATION_CHECKS = (
    'exact_snapshot_replay', 'scenario_assertions', 'clock_valid', 'provenance_unchanged',
)
WORKLOAD_FIELDS = ('source', 'request_digest', 'input_digest')
IDENTITY_FIELDS = (*WORKLOAD_FIELDS, 'catalog_digest', 'application_identity')
TIMING_METRICS = (
    'tick.total', 'phase.world_validation', 'phase.restore_validation', 'phase.presentation',
)
OPTIONAL_METRICS = ('world_validation.model', 'world_validation.projection')
QUANTILES = ('median_ms', 'p95_ms')


def digest(path):
    sha = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            sha.update(block)
    return sha.hexdigest()


def equivalent(left, right, *, identity_fields=IDENTITY_FIELDS):
    for value in (left, right):
        validation = value.get('validation', {})
        checks_passed = all(validation.get(key) is True for key in VALIDATION_CHECKS)
        if value.get('passed') is not True or not checks_passed:
            raise ValueError('Profiling assertions, replay, clocks and provenance must pass')
    for key in identity_fields:
        if left['identity'][key] != right['identity'][key]:
            raise ValueError(f'Workload identity changed: {key}')
    if left['identity'].get('scenario_document') != right['identity'].get('scenario_document'):
        raise ValueError('Scenario document changed')
    for key in ('workload', 'schedule', 'reference'):
        if left[key] != right[key]:
            raise ValueError(f'Complete reference/workload differs: {key}')
    for key in ('kind', 'version', 'measurement_contract'):
        if left.get(key) != right.get(key):
            raise ValueError(f'Profiler contract changed: {key}')


def release_identity(directory, binary_digest):
    """Check the build record before invoking the trusted project executable."""
    raw = (directory / 'provenance.json').read_bytes()
    record = json.loads(raw)
    if record['format_version'] != 2 or record['profile'] != 'release':
        raise ValueError('Expected a version 2 release publication')
    if not record['application'] or record['payloads']['native'] != binary_digest:
        raise ValueError('Release application or native executable does not match provenance')
    simulation = record['identities']['simulation']
    if any(not re.fullmatch('[a-f0-9]{64}', value) for value in (record['build_id'], simulation)):
        raise ValueError('Invalid release build or simulation identity')
    return {'build_id': record['build_id'], 'simulation': simulation,
            'application': record['application'], 'profile_overrides': record['profile_overrides'],
            'native_capture': record.get('native_capture', False),
            'provenance_sha256': hashlib.sha256(raw).hexdigest()}


def catalog_signature(catalog, simulation):
    # A release binds its simulation hash into the runtime catalog. Compare
    # everything else, including ordering within arrays and numeric types.
    if catalog.get('application_identity') != simulation or 'systems' not in catalog:
        raise ValueError('Runtime catalog does not match release simulation')
    shared = {key: value for key, value in catalog.items() if key != 'application_identity'}
    encoded = json.dumps(shared, sort_keys=True, allow_nan=False, separators=(',', ':'))
    return hashlib.sha256(encoded.encode()).hexdigest()


def check_releases(binaries, executables):
    releases = {side: release_identity(binary.parent, executables[side])
                for side, binary in binaries.items()}
    baseline, candidate = releases['baseline'], releases['candidate']
    if executables['baseline'] == executables['candidate']:
        raise ValueError('Use two distinct retained native executables')
    for key in ('application', 'profile_overrides', 'native_capture'):
        if baseline[key] != candidate[key]:
            raise ValueError(f'Release configuration differs: {key}')
    for side, binary in binaries.items():
        output = subprocess.check_output([str(binary), '--compact', 'schema'], timeout=60)
        envelope = json.loads(output)
        if envelope.get('ok') is not True:
            raise ValueError('Could not read release schema')
        releases[side]['shared_catalog_sha256'] = catalog_signature(
            envelope['result']['runtime_catalog'], releases[side]['simulation'])
    if baseline['shared_catalog_sha256'] != candidate['shared_catalog_sha256']:
        raise ValueError('Runtime catalogs differ beyond the pinned application identity')
    return releases


def check_release_sample(result, release):
    identity = result['identity']
    if (identity['build']['kind'] != 'direct_application'
            or identity['application_identity'] != release['simulation']
            or not re.fullmatch('[a-f0-9]{64}', identity['catalog_digest'])):
        raise ValueError('Profile did not measure the expected direct release')
    policy = result['validation_policy']
    if policy['policy'] != 'full' or policy['partial_steps'] != 0:
        raise ValueError('Release comparisons require full step validation')


def run_profile(binary, project, request, output, expected_digest):
    """Retain raw output before checking transport and executable identity."""
    command = [str(binary), 'profile', '--project', str(project.resolve()),
               '--request', str(request.resolve())]
    with output.open('w') as stdout, output.with_suffix('.stderr.log').open('w') as stderr:
        subprocess.run(command, stdout=stdout, stderr=stderr, check=True, timeout=180)
    envelope = json.loads(output.read_text())
    if envelope.get('ok') is not True:
        raise ValueError('Profile transport failed')
    result = envelope['result']
    if result['identity']['native_sha256'] != expected_digest:
        raise ValueError('Profiler did not run the requested retained executable')
    return result


def compare_timings(baseline, candidate):
    """Positive reductions mean faster; reject nonfinite or unusable samples."""
    metrics = {}
    for metric in (*TIMING_METRICS, *OPTIONAL_METRICS):
        if metric in OPTIONAL_METRICS and all(
                metric not in result['timings'] for result in (baseline, candidate)):
            continue
        left = baseline['timings'].get(metric)
        right = candidate['timings'].get(metric)
        if not left or not right or left['count'] != right['count'] or left['count'] <= 0:
            raise ValueError(f'Missing or inconsistent timing samples: {metric}')
        metrics[metric] = {}
        for quantile in QUANTILES:
            before = left[quantile]
            after = right[quantile]
            if not (0 < before < float('inf') and 0 <= after < float('inf')):
                raise ValueError('Invalid timing sample')
            metrics[metric][quantile] = {
                'baseline': before,
                'candidate': after,
                'reduction_percent': 100 * (1 - after / before),
            }
    return metrics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', required=True, type=Path)
    parser.add_argument('--candidate', required=True, type=Path)
    parser.add_argument('--release-builds', action='store_true',
                        help='Use two trusted project release directories instead of CLI files')
    parser.add_argument('--project', required=True, type=Path)
    parser.add_argument('--request', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--pairs', type=int, default=5, choices=range(3, 11))
    args = parser.parse_args()
    if (args.project / 'engine.toml').exists():
        parser.error('Use a non-manifest fixture; project dispatch would measure the same worker')
    args.output.mkdir(parents=False, exist_ok=False)
    binaries = {side: getattr(args, side).resolve() for side in ('baseline', 'candidate')}
    if args.release_builds:
        name = 'engine_project.exe' if os.name == 'nt' else 'engine_project'
        binaries = {side: path / name for side, path in binaries.items()}
    report = {'passed': False, 'scope': 'Alternating native CPU profiles, excluding GPU and display timing',
              'mode': 'project_releases' if args.release_builds else 'caller_supplied_clis',
              'platform': platform.platform(), 'pairs': []}
    references = {}
    try:
        report['executables'] = {side: digest(path) for side, path in binaries.items()}
        report['request_sha256'] = digest(args.request)
        fields = IDENTITY_FIELDS
        if args.release_builds:
            releases = check_releases(binaries, report['executables'])
            report['releases'] = releases
            if releases['baseline']['simulation'] != releases['candidate']['simulation']:
                fields = WORKLOAD_FIELDS
        for pair in range(args.pairs):
            order = ['baseline', 'candidate'] if pair % 2 == 0 else ['candidate', 'baseline']
            results = {}
            for side in order:
                path = args.output / f'{pair}-{side}.json'
                result = run_profile(binaries[side], args.project, args.request,
                                     path, report['executables'][side])
                if args.release_builds:
                    check_release_sample(result, report['releases'][side])
                equivalent(references.setdefault(side, result), result)
                results[side] = result
            # Each side always checks its exact application and catalog across
            # pairs. Only independently verified releases can differ across sides.
            equivalent(results['baseline'], results['candidate'], identity_fields=fields)
            metrics = compare_timings(results['baseline'], results['candidate'])
            report['pairs'].append({'order': order, 'metrics': metrics})
            print(f'Completed pair {pair + 1}/{args.pairs}', flush=True)
        if digest(args.request) != report['request_sha256'] or any(
                digest(path) != report['executables'][side] for side, path in binaries.items()):
            raise ValueError('Request or retained executable changed during measurement')
        if args.release_builds and any(
                digest(path.parent / 'provenance.json') != report['releases'][side]['provenance_sha256']
                for side, path in binaries.items()):
            raise ValueError('Release provenance changed during measurement')
        report['median_paired_reduction_percent'] = {
            metric: {q: statistics.median(pair['metrics'][metric][q]['reduction_percent']
                                         for pair in report['pairs']) for q in QUANTILES}
            for metric in report['pairs'][0]['metrics']}
        report['passed'] = True
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
