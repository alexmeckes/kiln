#!/usr/bin/env python3
"""Compare diagnostic allocation work and exact native frame/state/report results."""
import argparse
import copy
import json
import statistics
from pathlib import Path

CASES = {f'staging_{mode}' for mode in ['mixed', 'multiview', 'small', 'empty']}


def compare(before, after):
    if before.get('passed') is not True or after.get('passed') is not True:
        raise ValueError('Both fixture runs must pass')
    old = {c['name']: c for c in before['cases']}
    new = {c['name']: c for c in after['cases']}
    if old.keys() != new.keys() or not CASES <= new.keys():
        raise ValueError('Missing or changed fixture cases')
    if len(old) != len(before['cases']) or len(new) != len(after['cases']):
        raise ValueError('Duplicate cases')
    rows = []
    for name, a in old.items():
        b = new[name]
        for key in ['pixel_sha256', 'layout', 'preview_scene', 'visibility_continued', 'environment_diagnostics']:
            if a.get(key) != b.get(key):
                raise ValueError(f'{name}: {key} changed')
        if not isinstance(b.get('environment_diagnostics'), dict):
            raise ValueError('Missing diagnostic report')
        if a.get('exact_restore_pixels') is not True or b.get('exact_restore_pixels') is not True:
            raise ValueError('Missing saved-pixel comparison')
        if name not in CASES:
            continue
        aw, bw = a['staging_work'], b['staging_work']
        for work in [aw, bw]:
            if len(work['samples']) != 8 or work['pixels'] != [b['pixel_sha256']] * 8:
                raise ValueError('Missing samples or unstable frames')
            for sample in work['samples']:
                nested = sample.get('environment_diagnostics')
                stages = sample.get('stages')
                if not isinstance(nested, list) or len(nested) != 2 or not isinstance(stages, list) or len(stages) != 6:
                    raise ValueError('Missing diagnostic instrumentation')
                if any(type(n) is not int or n < 0 for n in nested):
                    raise ValueError('Invalid diagnostic counters')
                if any(len(stage) != 2 or any(type(n) is not int or n < 0 for n in stage) for stage in stages):
                    raise ValueError('Invalid stage counters')
                for index, key in enumerate(['calls', 'requested_bytes']):
                    if type(sample[key]) is not int or not nested[index] <= stages[2][index] <= sum(s[index] for s in stages) <= sample[key]:
                        raise ValueError('Invalid nested allocation accounting')
            for key in ['growth_views', 'trims', 'retained_bytes']:
                if work['before'][key] != work['after'][key]:
                    raise ValueError('Warm staging changed')
            if work['after']['lengths'] != [0, 0, 0]:
                raise ValueError('Stale staging contents')
        if aw['after']['last_view_lengths'] != bw['after']['last_view_lengths']:
            raise ValueError('Upload populations changed')
        row = {'name': name, 'environment_draws': len(b['environment_diagnostics']['draws'])}
        for key in ['calls', 'requested_bytes']:
            av = statistics.median(s[key] for s in aw['samples'])
            bv = statistics.median(s[key] for s in bw['samples'])
            if name != 'staging_empty' and bv >= av:
                raise ValueError(f'{name}: {key} did not decrease')
            if name == 'staging_empty' and key == 'calls' and bv != av:
                raise ValueError('Empty draw allocation calls changed')
            row[key] = {'baseline': av, 'candidate': bv}
        for label, field in [('environment_diagnostics', None), ('mesh_grouping', 2)]:
            row[label] = {}
            for side, work in [('baseline', aw), ('candidate', bw)]:
                row[label][side] = [statistics.median(
                    (s[label] if field is None else s['stages'][field])[i]
                    for s in work['samples']) for i in [0, 1]]
        if name != 'staging_empty':
            old_diag = row['environment_diagnostics']['baseline']
            new_diag = row['environment_diagnostics']['candidate']
            if any(new_diag[i] >= old_diag[i] for i in [0, 1]):
                raise ValueError('Diagnostic capture did not improve')
        elif row['environment_diagnostics'] != {'baseline': [0, 0], 'candidate': [0, 0]}:
            raise ValueError('Empty draw captured diagnostics')
        rows.append(row)
    mixed = next(r for r in rows if r['name'] == 'staging_mixed')
    if mixed['environment_diagnostics']['baseline'][0] < mixed['mesh_grouping']['baseline'][0] * 0.9:
        raise ValueError('Diagnostic capture was not the dominant grouping allocation count')
    return {'passed': True, 'exact_native_pixel_and_diagnostic_cases': len(new),
            'timing_gate': False, 'counter_units': ['allocation_calls', 'requested_bytes'],
            'scope': 'Nested environment counters are a subset of grouping, never added to its total. Empty-frame requested bytes are diagnostic.', 'cases': rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['baseline', 'candidate', 'output']:
        parser.add_argument(name, type=Path)
    parser.add_argument('--self-test', action='store_true')
    args = parser.parse_args()
    if args.output.exists():
        parser.error('Output already exists')
    before, after = (json.loads(p.read_text()) for p in [args.baseline, args.candidate])
    report = compare(before, after)
    if args.self_test:
        def case(r):
            return next(c for c in r['cases'] if c['name'] == 'staging_mixed')
        mutations = [
            lambda r: case(r).__setitem__('pixel_sha256', 'wrong'),
            lambda r: case(r)['preview_scene'].__setitem__('changed', True),
            lambda r: case(r)['environment_diagnostics']['draws'][0].__setitem__('environment', 'wrong'),
            lambda r: case(r)['staging_work']['samples'][0].pop('environment_diagnostics'),
            lambda r: case(r)['staging_work']['samples'][0].__setitem__('environment_diagnostics', [999999, 999999999]),
            lambda r: case(r)['staging_work']['after'].__setitem__('lengths', [1, 0, 0]),
            lambda r: r['cases'].pop(),
        ]
        for index, mutate in enumerate(mutations):
            bad = copy.deepcopy(after)
            mutate(bad)
            try:
                compare(before, bad)
            except ValueError:
                continue
            raise AssertionError(f'Corrupted report {index} passed')
        report['negative_controls'] = len(mutations)
    args.output.write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
