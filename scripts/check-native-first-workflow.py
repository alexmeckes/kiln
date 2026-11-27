#!/usr/bin/env python3
"""Measure early native failure, then full native/Wasm acceptance on an owned fixture.

Uses the existing fixture's first scenario for a deliberate failed assertion,
restores it, verifies the complete suite, and removes only its compiler cache.
No game is created. The selected project's sources must be idle.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('desktop', ROOT / 'scripts/check-desktop-export.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def live_cases(stderr):
    notices = []
    for line in stderr.read_text().splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        child = event.get('child', {}) if isinstance(event, dict) else {}
        if isinstance(child, dict) and child.get('phase') == 'native_scenario':
            notices.append(child)
    return notices


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--owned-project', action='store_true')
    args = parser.parse_args()
    project, output = args.project.resolve(), args.output.resolve()
    require(args.owned_project and not project.is_relative_to(ROOT)
            and not any((p / '.git').exists() for p in [project, *project.parents]), 'Use an owned disposable fixture')
    require(not output.is_relative_to(project), 'Evidence must be outside the fixture')
    require_build_space(output)
    output.mkdir(parents=True, exist_ok=False)
    engine = ROOT / 'target/debug/engine'
    suite = json.loads(desktop.run_owned([engine, 'test-suite', '--project', project], 60,
                                        stdout=subprocess.PIPE).stdout)['result']
    source = project / suite['cases'][0]['path']
    original = source.read_bytes()
    changed = json.loads(original)
    changed.setdefault('assertions', []).append({'path': '/tick', 'op': 'eq', 'value': -1})
    replacement = (json.dumps(changed, indent=2) + '\n').encode()
    expected = original
    report = {'passed': False, 'project': str(project), 'initial_cache_present': (project / '.engine/target').exists()}

    def run(name, resume=None):
        command = [engine, 'verify', '--project', project, '--output', output / name, '--mode', 'iteration',
                   '--python', sys.executable, '--timeout', '3600', '--owned-fixture', '--cache-retention-hours', '24']
        if resume:
            command += ['--resume', output / resume / 'report.json']
        start = time.monotonic()
        with (output / (name + '.json')).open('w') as out, (output / (name + '.stderr.log')).open('w') as err:
            result = desktop.run_owned(command, 3700, stdout=out, stderr=err)
        return result.returncode, json.loads((output / name / 'report.json').read_text()), time.monotonic() - start

    try:
        require(source.read_bytes() == original, 'Concurrent source change')
        source.write_bytes(replacement)
        expected = replacement
        code, failed, seconds = run('native-failure')
        require(code != 0 and not failed['passed'] and failed['error']['stage'] == 'native-feedback', 'Expected early native failure')
        require(failed['error'].get('stage_report_status') == 'read'
                and suite['cases'][0]['path'] in failed['error']['message'],
                'Early failure must expose the failed scenario without opening compiler logs')
        causes = failed['findings'][0]['details'].get('causes', [])
        require(any(c.get('code') == 'scenario_assertion_failed'
                    and c.get('scenario') == suite['cases'][0]['path']
                    and c.get('assertion_index') == len(changed['assertions']) - 1
                    and c.get('path') == '/tick' and c.get('op') == 'eq'
                    and c.get('expected', {}).get('value') == -1
                    and c.get('actual', {}).get('exists') is True
                    for c in causes),
                'The injected assertion must retain typed details in compact findings')
        reruns = failed['findings'][0]['remediation'].get('reruns', [])
        require(len(reruns) == 1 and reruns[0]['scenario'] == suite['cases'][0]['path']
                and reruns[0]['command'] == [str(engine), 'feedback', '--project', str(project),
                                              '--request', str(source), '--timeout-ms', '120000'],
                'Expected one focused native rerun for the injected failure')
        expected_paths = [case['path'] for case in suite['cases']]
        notices = live_cases(output / 'native-failure.stderr.log')
        require([n['scenario'] for n in notices] == expected_paths and all(n['provisional'] for n in notices),
                'Expected one ordered live notification for every native scenario')
        require(notices[0]['status'] == 'failed' and notices[0]['cause'] in causes
                and notices[0]['rerun'] == reruns[0]['command']
                and all(n['status'] == 'passed' for n in notices[1:]),
                'Live failure must match the final diagnostic and leave later scenarios running')
        require(failed['first_native_failure_seconds'] <= failed['first_gameplay_result_seconds'],
                'Live assertion arrived after the final gate result')
        report['first_live_failure_seconds'] = failed['first_native_failure_seconds']
        native_failure = json.loads((output / 'native-failure/native-feedback/report.json').read_text())
        require(any(c.get('outcome') == 'failed' and c.get('result', {}).get('passed') is False
                    for c in native_failure.get('cases', [])), 'Expected an actual failed gameplay assertion')
        require(not any(s['stage'] in ('build', 'test', 'ui', 'simulation') for s in failed['stages']), 'Failure reached paired acceptance')
        phases = set()
        for line in (output / 'native-failure/native-feedback.stderr.log').read_text().splitlines():
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if isinstance(event, dict) and event.get('engine_progress'):
                phases.add(event.get('phase'))
        require(not phases.intersection({'wasm_build', 'package_bindgen', 'bindgen_and_staging'}),
                'Early failure compiled or packaged Wasm')
        report['failure_seconds'] = seconds
        report['first_failed_gameplay_seconds'] = failed['first_gameplay_result_seconds']
        require(source.read_bytes() == replacement, 'Concurrent edit to modified source')
        source.write_bytes(original)
        expected = original
        with (output / 'focused-feedback.json').open('w') as out, (output / 'focused-feedback.stderr.log').open('w') as err:
            focused = desktop.run_owned(reruns[0]['command'], 3600, stdout=out, stderr=err)
        feedback = json.loads((output / 'focused-feedback.json').read_text())
        require(focused.returncode == 0 and feedback.get('ok') is True
                and feedback['result']['passed'] is True and feedback['result']['acceptance'] is False,
                'The suggested command must pass native feedback after the repair')
        report['focused_rerun_passed'] = True
        code, passed, seconds = run('accepted')
        require(code == 0 and passed['passed'], 'Full iteration failed')
        notices = live_cases(output / 'accepted.stderr.log')
        require([n['scenario'] for n in notices] == expected_paths and all(n['status'] == 'passed' for n in notices),
                'Passing suite must emit one live pass per case')
        stages = [s['stage'] for s in passed['stages']]
        require(stages.index('native-feedback') < stages.index('build') < stages.index('simulation'), 'Wrong verification order')
        build = json.loads((output / 'accepted/build.json').read_text())['result']
        native_cargo = (build.get('cargo_output') or {}).get('native')
        require(native_cargo is None or native_cargo['messages']['compiled_artifacts'] == 0,
                'Paired build recompiled native artifacts after feedback')
        report.update(accepted_seconds=seconds, first_passing_gameplay_seconds=passed['first_gameplay_result_seconds'],
                      scenario_count=passed['scenario_count'], paired_native_cargo=native_cargo,
                      build_work=passed.get('build_work'))
        work = passed['native_scenario_work']
        count = len(suite['cases'])
        with_saves = sum(json.loads((project / row['path']).read_text()).get('checkpoint_at') is not None
                         for row in suite['cases'])
        require(work['declared_tests'] == {'native_reused': count, 'native_executed': 0},
                'Declared tests repeated accepted native scenarios')
        require(work['parity'] == {'native_reused': with_saves, 'native_executed': count - with_saves},
                'Parity must reuse exact requests and execute missing save boundaries')
        report['native_scenario_work'] = work
        report['native_executions'] = count + work['declared_tests']['native_executed'] + work['parity']['native_executed']
        report['previous_native_executions'] = 3 * count
        require(not (project / '.engine/target').exists(), 'Successful owned verification left its compiler cache')
        code, resumed, seconds = run('resumed', 'accepted')
        require(code == 0 and resumed['passed'] and resumed['reused_stages'] ==
                ['native-feedback', 'build', 'test', 'ui', 'simulation'], 'Resume did not reuse all completed stages')
        report.update(passed=True, resumed_seconds=seconds, reused_stages=resumed['reused_stages'])
    finally:
        try:
            if source.read_bytes() != expected:
                report['passed'] = False
                raise AssertionError('Preserving a concurrent source edit; manual restoration needed')
            source.write_bytes(original)
        finally:
            report['cleanup'] = finish_proof(project)
            if 'cleanup_failed' in report['cleanup']:
                report['passed'] = False
            (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    require(report['passed'], 'Proof or cleanup failed')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
