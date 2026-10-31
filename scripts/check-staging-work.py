#!/usr/bin/env python3
"""Compare renderer staging allocation work and exact frames; no timing gates."""
import argparse
import copy
import json
import statistics
from pathlib import Path

POPULATIONS = {
    'staging_mixed': [256, 128, 1024],
    'staging_multiview': [256, 128, 1024],
    'staging_small': [1, 1, 2],
    'staging_empty': [0, 0, 0],
}


def compare(before, after):
    if before.get('passed') is not True or after.get('passed') is not True:
        raise ValueError('Both native fixture runs must pass')
    old = {c['name']: c for c in before['cases']}
    new = {c['name']: c for c in after['cases']}
    if old.keys() != new.keys() or len(old) != len(before['cases']) or len(new) != len(after['cases']):
        raise ValueError('Fixture cases differ or contain duplicates')
    if not POPULATIONS.keys() <= new.keys():
        raise ValueError('Missing staging cases')
    rows = []
    for name, a in old.items():
        b = new[name]
        for key in ('pixel_sha256', 'layout', 'preview_scene', 'visibility_continued'):
            if a.get(key) != b.get(key):
                raise ValueError(f'{name}: {key} changed')
        if a.get('exact_restore_pixels') is not True or b.get('exact_restore_pixels') is not True:
            raise ValueError(f'{name}: missing save restoration')
        if name not in POPULATIONS:
            continue
        if not isinstance(b.get('preview_scene'), dict):
            raise ValueError(f'{name}: missing complete scene')
        aw, bw = a['staging_work'], b['staging_work']
        for work in (aw, bw):
            if len(work['samples']) != 8 or work['pixels'] != [b['pixel_sha256']] * 8:
                raise ValueError(f'{name}: missing samples or unstable pixels')
            for sample in work['samples']:
                for key in ('calls', 'requested_bytes'):
                    if type(sample[key]) is not int or sample[key] < 0:
                        raise ValueError('Invalid allocation measurement')
        for receipt in (bw['before'], bw['after']):
            if receipt['lengths'] != [0, 0, 0] or receipt['last_view_success'] is not True:
                raise ValueError(f'{name}: staging not cleared after success')
            if receipt['last_view_lengths'] != POPULATIONS[name]:
                raise ValueError(f'{name}: staging populations changed')
            if receipt['per_buffer_limit_bytes'] != 2097152 or receipt['limit_bytes'] != 6291456:
                raise ValueError('Retention contract changed')
            sizes = receipt['retained_bytes']
            if len(sizes) != 3 or any(type(n) is not int or not 0 <= n <= 2097152 for n in sizes):
                raise ValueError('Staging retention exceeded bound')
        for key in ('growth_views', 'trims', 'retained_bytes'):
            if bw['before'][key] != bw['after'][key]:
                raise ValueError(f'{name}: warm staging changed {key}')
        row = {'name': name, 'retained_bytes': bw['after']['retained_bytes']}
        for key in ('calls', 'requested_bytes'):
            a_median = statistics.median(s[key] for s in aw['samples'])
            b_median = statistics.median(s[key] for s in bw['samples'])
            if name == 'staging_empty':
                # This control has no upload work to remove. Keep calls fixed;
                # retain byte totals as diagnostics, including small host overhead.
                if key == 'calls' and b_median != a_median:
                    raise ValueError('Empty draw allocation calls changed')
            elif b_median >= a_median:
                raise ValueError(f'{name}: {key} did not improve')
            row[key] = {'baseline': a_median, 'candidate': b_median}
        rows.append(row)
    return {'passed': True, 'exact_native_pixel_cases': len(new), 'timing_gate': False,
            'scope': 'Eight warmed draw samples per case; Rust caller-thread allocations only, excluding readback and diagnostics. Full scenes and saved pixels unchanged.',
            'cases': rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=Path)
    parser.add_argument('candidate', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--self-test', action='store_true')
    args = parser.parse_args()
    if args.output.exists():
        parser.error('Output already exists')
    before, after = (json.loads(p.read_text()) for p in (args.baseline, args.candidate))
    report = compare(before, after)
    if args.self_test:
        def case(r):
            return next(c for c in r['cases'] if c['name'] == 'staging_mixed')
        mutations = [
            lambda r: case(r).__setitem__('pixel_sha256', 'wrong'),
            lambda r: case(r)['preview_scene'].__setitem__('unexpected', True),
            lambda r: case(r)['staging_work']['after'].__setitem__('lengths', [1, 0, 0]),
            lambda r: case(r)['staging_work']['after'].__setitem__('retained_bytes', [2097153, 0, 0]),
            lambda r: case(r)['staging_work']['after'].__setitem__('growth_views', [999, 999, 999]),
            lambda r: case(r)['staging_work']['samples'][0].__setitem__('calls', -1),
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
