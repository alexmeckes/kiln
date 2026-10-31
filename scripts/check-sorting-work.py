#!/usr/bin/env python3
"""Compare stable sorting allocations/work, exact images/state and existing scratch bounds."""
import argparse
import copy
import json
import statistics
from pathlib import Path

COUNTS = {'staging_mixed': 1024, 'staging_multiview': 1024, 'staging_small': 2, 'staging_empty': 0, 'staging_sorting': 512, 'staging_sorting_multiview': 512}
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
        for sample in bw['samples']:
            if sample['preparation'][3] != [0, 0]:
                raise ValueError('Already ordered transparency still allocates')
            if name not in ['staging_sorting', 'staging_sorting_multiview'] and sample['preparation'][2] != [0, 0]:
                raise ValueError('Already ordered sprites still allocate')
        views = 3 if 'multiview' in name else 1
        for work, passes in [(aw, 2), (bw, 1)]:
            for sample in work['samples']:
                counts = sample.get('sorting')
                if not isinstance(counts, list) or len(counts) != 2:
                    raise ValueError('Missing sorting work')
                if any(len(c) != 3 or any(type(n) is not int or n < 0 for n in c) for c in counts):
                    raise ValueError('Invalid sorting work')
                if [c[0] for c in counts] != [passes * views, views]:
                    raise ValueError('Wrong sort invocation count')
        if name not in ['staging_empty', 'staging_small']:
            if any(s['sorting'][0][1] >= aw['samples'][0]['sorting'][0][1] for s in bw['samples']):
                raise ValueError('Redundant sprite sorting work remains')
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
        row = {'name': name}
        for key in ['calls', 'requested_bytes']:
            av = statistics.median(s[key] for s in aw['samples'])
            bv = statistics.median(s[key] for s in bw['samples'])
            if name not in ['staging_empty', 'staging_small'] and bv >= av:
                raise ValueError(f'{name}: {key} did not decrease')
            if name in ['staging_empty', 'staging_small'] and key == 'calls' and bv > av:
                raise ValueError('Empty draw allocation calls changed')
            row[key] = {'baseline': av, 'candidate': bv}
        row['preparation'] = {stage: {
            side: [statistics.median(s['preparation'][i][j] for s in work['samples']) for j in [0, 1]]
            for side, work in [('baseline', aw), ('candidate', bw)]
        } for i, stage in enumerate(PREPARATION)}
        row['sorting'] = {
            side: [[statistics.median(s['sorting'][i][j] for s in work['samples']) for j in range(3)] for i in range(2)]
            for side, work in [('baseline', aw), ('candidate', bw)]
        }
        for sample in bw['samples']:
            if sum(v[2] for v in sample['sorting']) > sum(v[2] for v in aw['samples'][0]['sorting']):
                raise ValueError('Sorting comparisons increased in the fixture')
        rows.append(row)
    return {'passed': True, 'exact_native_pixel_cases': len(new), 'timing_gate': False,
            'counter_units': ['allocation_calls', 'requested_bytes'],
            'scope': 'Sorting work triples are invocations, input items and comparisons. Preparation allocations are subsets of draw stages. Empty-frame bytes are diagnostic.', 'cases': rows}


def compare_browser(before, after):
    for report in [before, after]:
        if report.get('passed') is not True or report.get('matching_native_wasm_component_catalog') is not True:
            raise ValueError('Missing browser execution or native/Wasm catalog match')
    old = {c['name']: c for c in before['cases']}
    new = {c['name']: c for c in after['cases']}
    if old.keys() != new.keys() or not COUNTS.keys() <= new.keys():
        raise ValueError('Changed or missing browser cases')
    if len(old) != len(before['cases']) or len(new) != len(after['cases']):
        raise ValueError('Duplicate browser cases')
    rejected = 0
    for name, a in old.items():
        b = new[name]
        if a.get('unsupported_rejected') is True:
            if b != a:
                raise ValueError('Browser rejection changed')
            rejected += 1
            continue
        for key in ['pixel_sha256', 'environment_diagnostics', 'samples']:
            if key not in a or a[key] != b.get(key):
                raise ValueError(f'{name}: browser {key} changed')
        if a.get('exact_restore_pixels') is not True or b.get('exact_restore_pixels') is not True:
            raise ValueError('Missing browser saved restoration')
    if after['ui_surfaces'] != before['ui_surfaces']:
        raise ValueError('Browser UI input/save/pixels changed')
    if not new['staging_mixed']['staging_work']['rejected_draw_recovered']:
        raise ValueError('Missing browser rejection recovery')
    return {'passed': True, 'rendered': len(new) - rejected, 'expected_rejections': rejected,
            'previous_outcomes_unchanged': len(new), 'matching_native_wasm_catalog': True,
            'mixed_rejected_draw_recovered': True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['baseline', 'candidate', 'output']:
        parser.add_argument(name, type=Path)
    parser.add_argument('--self-test', action='store_true')
    parser.add_argument('--baseline-browser', type=Path)
    parser.add_argument('--candidate-browser', type=Path)
    args = parser.parse_args()
    if bool(args.baseline_browser) != bool(args.candidate_browser):
        parser.error('Supply both browser directories')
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
            lambda r: case(r).__setitem__('exact_restore_pixels', False),
            lambda r: case(r)['staging_work']['samples'][0]['preparation'].__setitem__(3, [1, 49152]),
            lambda r: case(r)['staging_work']['samples'][0]['preparation'].__setitem__(2, [1, 232]),
            lambda r: case(r)['staging_work']['samples'][0].pop('preparation'),
            lambda r: r['cases'].pop(),
            lambda r: case(r)['staging_work']['samples'][0]['sorting'][0].__setitem__(0, 2),
            lambda r: case(r)['staging_work']['samples'][0].pop('sorting'),
            lambda r: case(r)['staging_work']['samples'][0]['sorting'][0].__setitem__(2, 1000000),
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
    if args.baseline_browser:
        browser_reports = {}
        for backend in ['webgpu', 'webgl']:
            old, new = (json.loads((p / (backend + '.json')).read_text())
                        for p in [args.baseline_browser, args.candidate_browser])
            browser_reports[backend] = compare_browser(old, new)
            if args.self_test:
                for key, value in [('pixel_sha256', 'wrong'), ('exact_restore_pixels', False)]:
                    bad = copy.deepcopy(new)
                    next(c for c in bad['cases'] if c['name'] == 'staging_sorting')[key] = value
                    try:
                        compare_browser(old, bad)
                    except ValueError:
                        continue
                    raise AssertionError('Corrupted browser outcome passed')
                bad = copy.deepcopy(new)
                bad['matching_native_wasm_component_catalog'] = False
                try:
                    compare_browser(old, bad)
                except ValueError:
                    pass
                else:
                    raise AssertionError('Missing browser catalog match passed')
                browser_reports[backend]['negative_controls'] = 3
        report['browser_comparison'] = browser_reports
    args.output.write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
