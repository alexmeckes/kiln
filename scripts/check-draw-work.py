#!/usr/bin/env python3
"""Require exact renderer results and measured mesh-selection allocation removal."""
import argparse
import copy
import json
import statistics
from pathlib import Path

STAGES = ['effects_and_sprites', 'mesh_selection', 'mesh_grouping',
          'batch_assembly', 'transparent_order', 'materials_and_submission']
CASES = {f'staging_{mode}' for mode in ['mixed', 'multiview', 'small', 'empty']}


def compare(before, after):
    if before.get('passed') is not True or after.get('passed') is not True:
        raise ValueError('Both native fixture reports must pass')
    old = {c['name']: c for c in before['cases']}
    new = {c['name']: c for c in after['cases']}
    if old.keys() != new.keys() or not CASES <= new.keys():
        raise ValueError('Fixture cases differ or staging cases are missing')
    if len(old) != len(before['cases']) or len(new) != len(after['cases']):
        raise ValueError('Duplicate cases')
    rows = []
    for name, a in old.items():
        b = new[name]
        for key in ['pixel_sha256', 'layout', 'preview_scene', 'visibility_continued']:
            if a.get(key) != b.get(key):
                raise ValueError(f'{name}: {key} changed')
        if a.get('exact_restore_pixels') is not True or b.get('exact_restore_pixels') is not True:
            raise ValueError('Missing saved pixel check')
        if name not in CASES:
            continue
        aw, bw = a['staging_work'], b['staging_work']
        for work in [aw, bw]:
            if len(work['samples']) != 8 or work['pixels'] != [b['pixel_sha256']] * 8:
                raise ValueError('Missing samples or unstable frames')
            for sample in work['samples']:
                stages = sample.get('stages')
                if not isinstance(stages, list) or len(stages) != len(STAGES):
                    raise ValueError('Missing allocation-tracing instrumentation')
                if any(len(s) != 2 or any(type(n) is not int or n < 0 for n in s) for s in stages):
                    raise ValueError('Invalid stage counters')
                for i, key in enumerate(['calls', 'requested_bytes']):
                    if type(sample[key]) is not int or sample[key] < sum(s[i] for s in stages):
                        raise ValueError('Stage counters exceed whole draw')
        if any(s['stages'][1] != [0, 0] for s in bw['samples']):
            raise ValueError(f'{name}: ordinary selection still allocates')
        if any(s['stages'][1][0] == 0 for s in aw['samples']):
            raise ValueError('Baseline did not exercise owned selection')
        for edge in ['before', 'after']:
            if aw[edge]['last_view_lengths'] != bw[edge]['last_view_lengths']:
                raise ValueError('Upload populations changed')
            if bw[edge]['lengths'] != [0, 0, 0] or bw[edge]['last_view_success'] is not True:
                raise ValueError('Staging lifecycle changed')
        for key in ['growth_views', 'trims', 'retained_bytes']:
            if bw['before'][key] != bw['after'][key]:
                raise ValueError('Warm upload staging changed')
        row = {'name': name}
        for key in ['calls', 'requested_bytes']:
            av = statistics.median(s[key] for s in aw['samples'])
            bv = statistics.median(s[key] for s in bw['samples'])
            if bv >= av:
                raise ValueError(f'{name}: {key} did not decrease')
            row[key] = {'baseline': av, 'candidate': bv}
        row['stages'] = {stage: {
            'baseline': [statistics.median(s['stages'][i][j] for s in aw['samples']) for j in [0, 1]],
            'candidate': [statistics.median(s['stages'][i][j] for s in bw['samples']) for j in [0, 1]],
        } for i, stage in enumerate(STAGES)}
        rows.append(row)
    mixed = next(row for row in rows if row['name'] == 'staging_mixed')
    if max(STAGES, key=lambda stage: mixed['stages'][stage]['baseline'][1]) != 'mesh_selection':
        raise ValueError('Mesh selection was not the largest measured stage by bytes')
    return {'passed': True, 'exact_native_pixel_cases': len(new), 'timing_gate': False,
            'stage_units': ['allocation_calls', 'requested_bytes'], 'cases': rows}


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
            lambda r: case(r)['staging_work']['samples'][0]['stages'].__setitem__(1, [1, 64]),
            lambda r: case(r)['staging_work']['samples'][0].pop('stages'),
            lambda r: case(r)['staging_work']['after'].__setitem__('lengths', [1, 0, 0]),
            lambda r: r['cases'].pop(),
        ]
        for index, change in enumerate(mutations):
            bad = copy.deepcopy(after)
            change(bad)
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
