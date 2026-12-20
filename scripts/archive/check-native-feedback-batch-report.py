#!/usr/bin/env python3
"""Replay retained batch measurements through the report helpers without building.

Pass one or more report.json files from check-native-feedback-batch.py. Their
adjacent raw JSON/stdout and stderr logs must still exist. This checks report
processing and failure rejection, not current engine or performance acceptance.
"""
import argparse
import copy
import importlib.util
import json
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    'batch_check', Path(__file__).with_name('check-native-feedback-batch.py'),
)
batch_check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(batch_check)


def require_rejected(call):
    try:
        call()
    except RuntimeError:
        return
    raise AssertionError('Invalid evidence was accepted')


def check_report(path):
    report = json.loads(path.read_text())
    assert report['passed'] and report['samples'], 'Use a completed passing measurement report'
    checked = 0

    def replay(label, expected, batch):
        nonlocal checked
        body = json.loads(path.with_name(label + '.json').read_text())
        stderr = path.with_name(label + '.stderr.log').read_text()
        options = dict(returncode=0, seconds=expected['seconds'], label=label, batch=batch)
        assert batch_check.summarize_run(body, stderr, **options) == expected
        checked += 1
        return body, stderr, options

    references = report.get('references', [report['warmup']])
    for index, reference in enumerate(references):
        replay('warmup' if index == 0 else f'warmup-{index}', reference, False)
    for row in report['samples']:
        count, sample, mode = row['count'], row['sample'], row['mode']
        for index, expected in enumerate(row['runs']):
            label = f'{count}-{sample}-batch' if mode == 'batch' else f'{count}-{sample}-single-{index}'
            body, stderr, options = replay(label, expected, mode == 'batch')
        batch_check.require_matching_states(row['runs'], references, count)
    counts = [int(count) for count in report['medians_seconds']]
    assert batch_check.median_seconds(report['samples'], counts) == report['medians_seconds']

    # Ensure the readability refactor cannot turn failed evidence into a timing.
    failed = copy.deepcopy(body)
    failed['result']['passed'] = False
    require_rejected(lambda: batch_check.summarize_run(failed, stderr, **options))
    failed = copy.deepcopy(body)
    failed['result']['acceptance'] = True
    require_rejected(lambda: batch_check.summarize_run(failed, stderr, **options))
    failed = copy.deepcopy(body)
    failed['result']['cargo_output']['messages']['compiled_artifacts'] = 1
    require_rejected(lambda: batch_check.summarize_run(failed, stderr, **options))
    failed = copy.deepcopy(body)
    state = failed['result']['cases'][0]['result'] if options['batch'] else failed['result']['scenario']
    state['continuation']['passed'] = False
    require_rejected(lambda: batch_check.summarize_run(failed, stderr, **options))
    wasm_phase = '\n' + json.dumps({'engine_progress': True, 'phase': 'wasm_build'})
    require_rejected(lambda: batch_check.summarize_run(body, stderr + wasm_phase, **options))
    changed = copy.deepcopy(row['runs'])
    changed[0]['state_hashes'][0] = 'changed'
    require_rejected(lambda: batch_check.require_matching_states(changed, references, row['count']))
    require_rejected(lambda: batch_check.require_matching_states(row['runs'], references, row['count'] + 1))
    return {'report': str(path), 'replayed_runs': checked, 'negative_controls': 7, 'passed': True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('reports', type=Path, nargs='+')
    args = parser.parse_args()
    print(json.dumps({'passed': True, 'checks': [check_report(path) for path in args.reports]}, indent=2))


if __name__ == '__main__':
    main()
