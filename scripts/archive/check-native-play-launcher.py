#!/usr/bin/env python3
"""Exercise default native play, package replacement and persistent save restoration.

Uses the existing bundled physics scene and shared SDK compiler cache. Retains
reports/tapes/saves in a fresh output directory and one normal owned play package.
No independent game, copied target directory or disposable compiler cache.
"""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess

from native_desktop import require_unlocked_desktop


def run_launcher(root, output, name, operations):
    require_unlocked_desktop()
    tape = output / f'{name}.tape.json'
    report_path = output / f'{name}.json'
    tape.write_text(json.dumps(operations), encoding='utf-8')
    command = [str(root / 'target/debug/engine'), 'play', '--project', str(root),
               '--scene', 'examples/physics.scene.json', '--data-dir', str(output / 'saves'),
               '--script', str(tape), '--report', str(report_path)]
    with (output / f'{name}.log').open('w') as log, (output / f'{name}.stdout.json').open('w') as stdout:
        child = subprocess.Popen(command, cwd=root, stdout=stdout, stderr=log,
                                 start_new_session=True)
        try:
            if child.wait(timeout=600) != 0:
                raise RuntimeError(f'{name}: launcher failed; inspect {name}.log')
        finally:
            # Terminate this proof's group on failure, including a native child.
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
    result = json.loads(report_path.read_text())
    assert result['passed'], result.get('error')
    assert result['frames'] > 0 and result['presented_frames'] > 0
    assert not result['trace_truncated'] and result['trace']
    assert result['last_save_error'] is None, result['last_save_error']
    launch = json.loads((output / f'{name}.stdout.json').read_text())
    assert launch['ok'] and launch['result']['target'] == 'native', launch
    return result, launch['result']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require_unlocked_desktop()
    root = Path(__file__).resolve().parent.parent
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'scope': 'Bundled physics scene; macOS native window and save/relaunch through default engine play. No custom-game factory or Windows execution claim.'}
    try:
        first, launch = run_launcher(root, output, 'first', [
            {'op': 'focus', 'focused': True},
            *[{'op': 'step'} for _ in range(4)],
            {'op': 'pause', 'paused': True}, {'op': 'save'},
            {'op': 'pause', 'paused': False},
            *[{'op': 'step'} for _ in range(3)],
            {'op': 'load'}, {'op': 'step'},
        ])
        second, relaunch = run_launcher(root, output, 'relaunch', [
            {'op': 'focus', 'focused': True}, {'op': 'load'}, {'op': 'step'},
            {'op': 'pause', 'paused': False}, {'op': 'step'},
        ])
        saved = next(t['state']['snapshot'] for t in first['trace'] if t['operation']['op'] == 'save')
        for session in [first, second]:
            loaded = next(t['state']['snapshot'] for t in session['trace'] if t['operation']['op'] == 'load')
            assert loaded == saved, 'Complete saved snapshot differs after load'
        assert launch['app_id'] == relaunch['app_id'] == first['app_id'] == second['app_id']
        assert launch['package'] == relaunch['package']
        report.update(passed=True, app_id=launch['app_id'], package=launch['package'],
                      presented_frames=[first['presented_frames'], second['presented_frames']],
                      exact_save_restoration=True)
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
