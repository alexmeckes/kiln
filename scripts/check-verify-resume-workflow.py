#!/usr/bin/env python3
"""Interrupt and resume real verification on an explicitly owned existing fixture.

No game is generated. Requires current CLI, fixture sources and normal iteration
prerequisites. Retains reports; only --owned-project authorizes cache teardown.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('desktop_proof', ROOT / 'scripts/check-desktop-export.py')
desktop_proof = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop_proof)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--owned-project', action='store_true')
    args = parser.parse_args()
    require(args.owned_project, 'Explicit --owned-project is required for this disposable fixture')
    project, output = args.project.resolve(), args.output.resolve()
    require(project != ROOT and not (project / '.git').exists(), 'Use a disposable fixture, not a checkout')
    require((project / 'game/src/lib.rs').is_file(), 'Expected an existing game fixture')
    require(not output.is_relative_to(project), 'Keep trial evidence outside the fixture')
    require(os.name == 'posix', 'This interruption proof currently requires POSIX signals')
    require_build_space(output)
    output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'project': str(project), 'scope': __doc__}
    blocker, reached = output / 'block-simulation', output / 'simulation-reached'
    blocker.touch()
    node = shutil.which('node')
    require(node is not None, 'Node is required')
    wrapper = output / 'node-gate'
    wrapper.write_text('#!' + sys.executable + '\n' + f'''import os,sys,time
from pathlib import Path
if any(a.endswith('verify-simulation.mjs') for a in sys.argv[1:]) and Path({str(blocker)!r}).exists():
    Path({str(reached)!r}).touch()
    while True: time.sleep(0.1)
os.execv({node!r}, [{node!r}, *sys.argv[1:]])
''')
    wrapper.chmod(0o755)
    common = ['--project', str(project), '--mode', 'iteration', '--node', str(wrapper),
              '--owned-fixture', '--cache-retention-hours', '24', '--timeout', '3600']
    child = None
    original = None

    def run(name, resume):
        command = [str(ROOT / 'target/debug/engine'), 'verify', *common,
                   '--python', sys.executable,
                   '--resume', str(resume / 'report.json'), '--output', str(output / name)]
        with (output / (name + '.stdout.json')).open('w') as stdout, \
                (output / (name + '.stderr.log')).open('w') as stderr:
            completed = desktop_proof.run_owned(command, stdout=stdout, stderr=stderr, timeout=3600)
        return completed.returncode, json.loads((output / name / 'report.json').read_text())

    try:
        first = output / 'interrupted'
        command = [sys.executable, str(ROOT / 'scripts/verify-game.py'), *common,
                   '--engine', str(ROOT / 'target/debug/engine'), '--output', str(first)]
        with (output / 'first.stdout.json').open('w') as stdout, \
                (output / 'first.stderr.log').open('w') as stderr:
            child = subprocess.Popen(command, stdout=stdout, stderr=stderr, start_new_session=True)
            deadline = time.monotonic() + 3600
            while not reached.exists():
                require(child.poll() is None, 'First verification stopped before simulation; inspect logs')
                require(time.monotonic() < deadline, 'Timed out waiting for simulation gate')
                time.sleep(0.25)
            child.send_signal(signal.SIGTERM)
            require(child.wait(timeout=30) != 0, 'Interrupted verification unexpectedly passed')
            child = None
        initial = json.loads((first / 'report.json').read_text())
        require(not initial['passed'], 'Interrupted report claimed success')
        receipts = json.loads((first / '.verify-session.json').read_text())
        require(set(receipts['stages']) == {'native-feedback', 'build', 'test', 'ui'}, 'Wrong completed-stage frontier')
        require((project / '.engine/target').exists(), 'Interrupted fixture cache was discarded')
        blocker.unlink()
        code, resumed = run('resumed', first)
        require(code == 0 and resumed['passed'], 'Resume failed; inspect retained reports')
        require(resumed['reused_stages'] == ['native-feedback', 'build', 'test', 'ui'], 'Completed stages repeated')
        require(not (project / '.engine/target').exists(), 'Successful owned run left its compiler cache')
        code, replayed = run('replayed', output / 'resumed')
        require(code == 0 and replayed['passed'] and replayed['reused_stages'] == ['native-feedback', 'build', 'test', 'ui', 'simulation'],
                'Completed simulation evidence was not reused')
        source = project / 'game/src/lib.rs'
        original = source.read_bytes()
        source.write_bytes(original + b'\n// resume proof: changed source\n')
        code, rejected = run('source-rejected', output / 'resumed')
        require(code != 0 and not rejected['passed'] and rejected['error']['code'] == 'resume_rejected',
                'Changed source was accepted')
        require(not rejected['stages'] and not rejected['reused_stages'], 'Stale source reached a command')
        source.write_bytes(original)
        original = None
        report.update(passed=True, reused=resumed['reused_stages'], replayed=replayed['reused_stages'],
                      scenario_count=resumed['scenario_count'], source_change_rejected=True)
    finally:
        if child and child.poll() is None:
            child.send_signal(signal.SIGTERM)
            try:
                child.wait(timeout=30)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait(timeout=5)
        if original is not None:
            (project / 'game/src/lib.rs').write_bytes(original)
        report['cleanup'] = finish_proof(project)
        if 'cleanup_failed' in report['cleanup']:
            report['passed'] = False
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    require(report['passed'], 'Proof or cleanup failed')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
