#!/usr/bin/env python3
"""Compare particle scratch allocation work, exact images/state and bounded reuse."""
import argparse
import copy
import json
import statistics
from pathlib import Path

COUNTS = {'staging_mixed': 1024, 'staging_multiview': 1024, 'staging_small': 2, 'staging_empty': 0}
PREPARATION = ['sprite_extraction', 'particle_expansion', 'sprite_sorting', 'transparent_sorting']


def compare(before, after):
    if before.get('passed') is not True or after.get('passed') is not True:
        raise ValueError('Both native runs must pass')
    old = {c['name']: c for c in before['cases']}
    new = {c['name']: c for c in after['cases']}
    if old.keys() != new.keys() or not COUNTS.keys() <= new.keys():
        raise ValueError('Changed or missing cases')
    if len(old) != len(before['cases']) or len(new) != len(after['cases']):
        raise ValueError('Duplicate cases')
    rows = []
    for name, a in old.items():
        b = new[name]
        for key in ['pixel_sha256', 'layout', 'preview_scene', 'visibility_continued', 'environment_diagnostics']:
            if a.get(key) != b.get(key):
                raise ValueError(f'{name}: {key} changed')
        if a.get('exact_restore_pixels') is not True or b.get('exact_restore_pixels') is not True:
            raise ValueError('Missing save restoration')
        if name not in COUNTS:
            continue
        aw, bw = a['staging_work'], b['staging_work']
        for work in [aw, bw]:
            if len(work['samples']) != 8 or work['pixels'] != [b['pixel_sha256']] * 8:
                raise ValueError('Missing samples or unstable frames')
            for sample in work['samples']:
                prep = sample.get('preparation')
                if not isinstance(prep, list) or len(prep) != 4:
                    raise ValueError('Missing preparation counters')
                if any(len(p) != 2 or any(type(n) is not int or n < 0 for n in p) for p in prep):
                    raise ValueError('Invalid preparation counters')
                for i, key in enumerate(['calls', 'requested_bytes']):
                    if type(sample[key]) is not int or sum(p[i] for p in prep) > sample[key]:
                        raise ValueError('Preparation exceeds total draw traffic')
        if any(s['preparation'][1] != [0, 0] for s in bw['samples']):
            raise ValueError('Warm billboard expansion still allocates')
        for edge in ['particle_before', 'particle_after']:
            receipt = bw.get(edge)
            if not isinstance(receipt, dict):
                raise ValueError('Missing particle scratch receipt')
            if receipt['length'] != 0 or receipt['last_billboards'] != COUNTS[name]:
                raise ValueError('Stale references or wrong billboard count')
            if receipt['limit_bytes'] != 2097152 or not 0 <= receipt['retained_bytes'] <= 2097152:
                raise ValueError('Particle retention exceeded cap')
        if bw['particle_before'] != bw['particle_after']:
            raise ValueError('Warm particle scratch changed capacity or work')
        for edge in ['before', 'after']:
            if aw[edge]['last_view_lengths'] != bw[edge]['last_view_lengths'] or bw[edge]['lengths'] != [0, 0, 0]:
                raise ValueError('Upload staging changed')
        row = {'name': name, 'particle_scratch': bw['particle_after']}
        for key in ['calls', 'requested_bytes']:
            av = statistics.median(s[key] for s in aw['samples'])
            bv = statistics.median(s[key] for s in bw['samples'])
            if name != 'staging_empty' and bv >= av:
                raise ValueError(f'{name}: {key} did not decrease')
            if name == 'staging_empty' and key == 'calls' and bv != av:
                raise ValueError('Empty draw allocation calls changed')
            row[key] = {'baseline': av, 'candidate': bv}
        row['preparation'] = {stage: {
            side: [statistics.median(s['preparation'][i][j] for s in work['samples']) for j in [0, 1]]
            for side, work in [('baseline', aw), ('candidate', bw)]
        } for i, stage in enumerate(PREPARATION)}
        rows.append(row)
    mixed = next(r for r in rows if r['name'] == 'staging_mixed')
    if max(PREPARATION, key=lambda stage: mixed['preparation'][stage]['baseline'][1]) != 'particle_expansion':
        raise ValueError('Particle expansion was not the largest preparation allocation source')
    return {'passed': True, 'exact_native_pixel_cases': len(new), 'timing_gate': False,
            'counter_units': ['allocation_calls', 'requested_bytes'],
            'scope': 'Exclusive preparation counters are subsets of draw stages. Empty-frame requested bytes are diagnostic.', 'cases': rows}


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
            lambda r: case(r)['staging_work']['particle_after'].__setitem__('length', 1),
            lambda r: case(r)['staging_work']['particle_after'].__setitem__('retained_bytes', 2097153),
            lambda r: case(r)['staging_work']['samples'][0]['preparation'].__setitem__(1, [1, 232]),
            lambda r: case(r)['staging_work']['samples'][0].pop('preparation'),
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
