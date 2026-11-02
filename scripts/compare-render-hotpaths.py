#!/usr/bin/env python3
"""Compare paired render-work reports. External-load-sensitive timings are diagnostic."""
import argparse
import json
import math
import statistics
from pathlib import Path


def percentile(values, fraction):
    return sorted(values)[math.ceil(len(values) * fraction) - 1]


def compare(before, after):
    for report in (before, after):
        if report.get('format') != 'engine.render-hotpaths@1' or report.get('profile') != 'release':
            raise ValueError('Expected a release render-hotpaths report')
    old = {c['name']: c for c in before['cases']}
    new = {c['name']: c for c in after['cases']}
    expected = {'culled_scene', 'static_effects', 'animated_effects', 'animated_multiview'}
    if set(old) != expected or set(new) != expected or len(before['cases']) != 4 or len(after['cases']) != 4:
        raise ValueError('Missing, duplicate or unexpected workloads')
    results = []
    for name, a in old.items():
        b = new[name]
        for key in ('entities', 'particles', 'views', 'animated', 'pixels', 'checkpoint_sha256'):
            if a[key] != b[key]:
                raise ValueError(f'{name}: {key} changed')
        if len(a['samples']) != 24 or len(b['samples']) != 24 or len(a['pixels']) != 24:
            raise ValueError(f'{name}: expected all 24 measured frames')
        for c in (a, b):
            if not c['render_targets_unchanged']:
                raise ValueError(f'{name}: target allocation changed')
            for key in ('copied_view_entities', 'material_binding_creations', 'material_buffer_creations', 'material_binding_reuses', 'material_uniform_upload_bytes'):
                if type(c['work'][key]) is not int or c['work'][key] < 0:
                    raise ValueError(f'{name}: invalid work counter {key}')
            for sample in c['samples']:
                for key in ('submit_ms', 'rust_allocation_calls', 'rust_requested_bytes'):
                    if type(sample[key]) not in (int, float) or not math.isfinite(sample[key]) or sample[key] < 0:
                        raise ValueError(f'{name}: invalid {key}')
        if b['work']['copied_view_entities'] != 0:
            raise ValueError(f'{name}: unnecessary view entity copies remain')
        if b['work']['material_binding_creations'] != 0 or b['work']['material_buffer_creations'] != 0:
            raise ValueError(f'{name}: warmed material GPU allocation remains')
        if a['animated']:
            if not b['work']['material_binding_reuses'] or b['work']['material_uniform_upload_bytes'] >= a['work']['material_uniform_upload_bytes']:
                raise ValueError(f'{name}: parameter upload work did not decrease')
        summary = {'name': name, 'before_work': a['work'], 'after_work': b['work']}
        for key in ('submit_ms', 'rust_allocation_calls', 'rust_requested_bytes'):
            av = [s[key] for s in a['samples']]
            bv = [s[key] for s in b['samples']]
            am, bm = statistics.median(av), statistics.median(bv)
            summary[key] = {'before_median': am, 'after_median': bm,
                            'median_ratio': bm / am if am else None,
                            'before_p95': percentile(av, .95), 'after_p95': percentile(bv, .95)}
        if summary['rust_requested_bytes']['median_ratio'] is None or summary['rust_requested_bytes']['median_ratio'] >= 1:
            raise ValueError(f'{name}: requested allocation bytes did not decrease')
        results.append(summary)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pair', nargs=2, action='append', required=True, metavar=('BASELINE', 'CANDIDATE'))
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.output.exists():
        parser.error('Output already exists')
    pairs = []
    for a, b in args.pair:
        pairs.append({'baseline': a, 'candidate': b, 'cases': compare(json.loads(Path(a).read_text()), json.loads(Path(b).read_text()))})
    names = [c['name'] for c in pairs[0]['cases']]
    summaries = []
    for name in names:
        rows = [next(c for c in p['cases'] if c['name'] == name) for p in pairs]
        summaries.append({'name': name, 'median_paired_submit_ratio': statistics.median(c['submit_ms']['median_ratio'] for c in rows),
                          'submit_pairs_improved': sum(c['submit_ms']['median_ratio'] < 1 for c in rows),
                          'pairs': len(rows), 'median_paired_requested_bytes_ratio': statistics.median(c['rust_requested_bytes']['median_ratio'] for c in rows)})
    result = {'passed': True, 'timing_gate': False, 'scope': 'Exact every-frame pixels and complete checkpoint hashes; warmed work/allocation reductions. Submit timings are diagnostic under external load, not an FPS or isolated GPU estimate.', 'summary': summaries, 'pairs': pairs}
    args.output.write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps({'passed': True, 'summary': summaries}, indent=2))


if __name__ == '__main__':
    main()
