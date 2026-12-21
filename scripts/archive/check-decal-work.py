#!/usr/bin/env python3
"""Compare renderer fixture pixels/state and deterministic decal work, without timing gates."""
import argparse
import copy
import json
from pathlib import Path


def compare(before, after):
    if before.get('passed') is not True or after.get('passed') is not True:
        raise ValueError('Both native fixture runs must pass')
    old = {case['name']: case for case in before['cases']}
    new = {case['name']: case for case in after['cases']}
    if old.keys() != new.keys() or len(old) != len(before['cases']) or len(new) != len(after['cases']):
        raise ValueError('Fixture cases differ or contain duplicates')
    names = {f'decal_work_{mode}' for mode in ('clipped', 'shifted', 'rotated', 'hidden')}
    if not names.issubset(new):
        raise ValueError('Missing decal cases')
    rows = []
    for name, a in old.items():
        b = new[name]
        for key in ('pixel_sha256', 'layout', 'preview_scene', 'visibility_continued'):
            if a.get(key) != b.get(key):
                raise ValueError(f'{name}: {key} changed')
        if a.get('exact_restore_pixels') is not True or b.get('exact_restore_pixels') is not True:
            raise ValueError(f'{name}: missing save restoration check')
        if name not in names:
            continue
        scene = b['preview_scene']
        if not isinstance(scene, dict):
            raise ValueError('Missing complete decal scene')
        aw, bw = a['decal_work'], b['decal_work']
        for receipt in (aw, bw):
            for key in ('rust_allocation_calls', 'rust_requested_bytes'):
                if type(receipt[key]) is not int or receipt[key] < 0:
                    raise ValueError('Invalid allocation count')
        for key in ('decal_input_triangles', 'decal_output_triangles', 'mesh_particle_triangles'):
            if aw['effects'][key] != bw['effects'][key]:
                raise ValueError(f'{name}: geometry work changed')
        visits = bw['effects']['receiver_lookup_entity_visits']
        if type(visits) is not int or visits != len(scene['entities']) or visits >= aw['effects']['receiver_lookup_entity_visits']:
            raise ValueError(f'{name}: receiver scan reduction missing')
        if name != 'decal_work_hidden':
            for key in ('rust_allocation_calls', 'rust_requested_bytes'):
                if bw[key] >= aw[key]:
                    raise ValueError(f'{name}: {key} did not decrease')
        rows.append({'name': name, 'before': aw, 'after': bw})
    return {'passed': True, 'exact_native_pixel_cases': len(new), 'timing_gate': False,
            'scope': 'Exact pixels, full projected scenes and save restoration; work/allocation counts only. Hidden decals still require receiver admission and may pay bounded index allocation.', 'cases': rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=Path)
    parser.add_argument('candidate', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--self-test', action='store_true')
    args = parser.parse_args()
    if args.output.exists():
        parser.error('Output already exists')
    before, after = [json.loads(p.read_text()) for p in (args.baseline, args.candidate)]
    report = compare(before, after)
    if args.self_test:
        def decal(r):
            return next(c for c in r['cases'] if c['name'] == 'decal_work_clipped')
        mutations = [
            lambda r: decal(r).__setitem__('pixel_sha256', 'wrong'),
            lambda r: decal(r)['preview_scene'].__setitem__('unexpected', True),
            lambda r: decal(r)['decal_work']['effects'].__setitem__('receiver_lookup_entity_visits', 34848),
            lambda r: decal(r)['decal_work'].__setitem__('rust_allocation_calls', 10**9),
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
