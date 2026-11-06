#!/usr/bin/env python3
"""Compare single-tick and batched Wasm replay on an existing owned fixture.

Reuses a retained paired build and suite; never compiles or edits game sources.
Runs all native assertions and exact Wasm/save/UI comparisons in each mode.
Wall times are informational on shared hosts; call counts and equality are gates.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import statistics
import subprocess

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('desktop', ROOT / 'scripts/check-desktop-export.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--owned-project', action='store_true')
    parser.add_argument('--build', type=Path, required=True)
    parser.add_argument('--suite', type=Path, required=True)
    parser.add_argument('--native-evidence', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--pairs', type=int, default=3)
    args = parser.parse_args()
    project, output = args.project.resolve(), args.output.resolve()
    require(args.owned_project and not project.is_relative_to(ROOT)
            and not any((p / '.git').exists() for p in [project, *project.parents]),
            'Use an owned disposable fixture')
    require(not output.is_relative_to(project), 'Evidence must be outside the fixture')
    require(1 <= args.pairs <= 5, 'Use 1..5 measurement pairs')
    require_build_space(output)
    output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'project': str(project), 'runs': [],
              'scope': 'Exact scenario, UI and save parity; no GPU claim. Timings are informational.'}
    def check_build(name):
        result = desktop.run_owned([ROOT / 'target/debug/engine', 'build-status', '--project', project],
                                   60, stdout=subprocess.PIPE, text=True)
        require(result.returncode == 0, 'Cannot inspect retained build')
        (output / f'{name}.json').write_text(result.stdout)
        current = json.loads(result.stdout)
        expected = json.loads(args.build.read_text())['result']
        require(current.get('ok') and current['result'].get('status') == 'ready'
                and current['result'].get('stale') is False, 'Retained build is not current')
        require(current['result']['build_id'] == expected['build_id'], 'Retained build changed')

    try:
        check_build('initial-build')
        command = ['node', ROOT / 'scripts/verify-simulation.mjs', '--project', project,
                   '--build', args.build.resolve(), '--suite', args.suite.resolve()]
        if args.native_evidence:
            evidence = args.native_evidence.resolve()
            command += ['--native-evidence', evidence, '--native-evidence-sha256',
                        hashlib.sha256(evidence.read_bytes()).hexdigest()]
        reference = None
        for pair in range(args.pairs):
            modes = ['single', 'batched'] if pair % 2 == 0 else ['batched', 'single']
            for mode in modes:
                name = f'{pair}-{mode}'
                folder = output / name
                with (output / f'{name}.log').open('w') as log:
                    result = desktop.run_owned(command + ['--output', folder, '--replay-mode', mode],
                                               600, stdout=log, stderr=subprocess.STDOUT)
                require(result.returncode == 0, f'{name} failed; inspect its log and report')
                observed = json.loads((folder / 'report.json').read_text())
                require(observed['passed'], f'{name}: incomplete verification')
                # Compare every semantic result and the complete serialized save.
                # Performance counters, run location and native execution times differ.
                identity = {key: observed[key] for key in
                            ('build_id', 'suite_id', 'native_sha256', 'wasm_sha256', 'case_count')}
                identity['cases'] = []
                for index, case in enumerate(observed['cases']):
                    identity['cases'].append({
                        key: case[key] for key in (
                            'path', 'request_sha256', 'passed', 'checkpoint_at', 'continued_input_frames',
                            'snapshot_sha256', 'exact_native_wasm', 'native_save_continuation',
                            'wasm_save_continuation', 'native_save_loaded_in_wasm', 'ui_observations')})
                    identity['cases'][-1]['save'] = json.loads(
                        (folder / f'case-{index:03d}-wasm-save.json').read_text())
                if reference is None:
                    reference = identity
                require(identity == reference, f'{name}: single/batched evidence differs')
                work = [case['replay_work'] for case in observed['cases']]
                row = {'name': name, 'mode': mode, 'case_count': observed['case_count'],
                       'replay_seconds': sum(case['replay_seconds'] for case in observed['cases'])}
                for key in ('action_step_calls', 'input_frames', 'serialized_input_bytes',
                            'prepare_seconds', 'step_seconds'):
                    row[key] = sum(item[key] for item in work)
                row['other_seconds'] = row['replay_seconds'] - row['prepare_seconds'] - row['step_seconds']
                report['runs'].append(row)
                print(json.dumps(row), flush=True)
        report['medians'] = {mode: {key: statistics.median(
            row[key] for row in report['runs'] if row['mode'] == mode)
            for key in ('replay_seconds', 'action_step_calls', 'input_frames', 'serialized_input_bytes',
                        'prepare_seconds', 'step_seconds', 'other_seconds')}
            for mode in ('single', 'batched')}
        single, batched = report['medians']['single'], report['medians']['batched']
        require(single['input_frames'] == batched['input_frames'], 'Input coverage changed')
        require(batched['action_step_calls'] < single['action_step_calls'],
                'Choose a fixture with repeatable logical inputs to establish batching')
        report['identity'] = {key: reference[key] for key in
                              ('build_id', 'suite_id', 'native_sha256', 'wasm_sha256', 'case_count')}
        check_build('final-build')
        report['passed'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        try:
            report['cleanup'] = finish_proof(project)
            require(not report['cleanup'].get('cleanup_failed'), str(report['cleanup']))
        except Exception as error:
            report['passed'] = False
            report['cleanup_error'] = str(error)
            raise
        finally:
            (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
