#!/usr/bin/env python3
"""Presentation faults degrade on a real Android device (BETA-E5, docs/mobile-hosts.md F5).

    check-presentation-faults.py --output DIR --adb ADB --serial S --app ID
        [--kinds none|K1,K2,...] [--require K1,...] [--duration-s 60]

DIR must already hold `export/` (a lab export of the fixture or the game, same convention as
check-mobile-player.py). The script reads the device clock (logcat is only read from there on and is
never cleared: the buffer is shared), uninstalls the allowlisted app and installs DIR/export/game.apk
(each export signs with its own debug key), then launches a `play` lab request through
`lab_request.py build` and `launch`. With --kinds K1,... the request carries `presentation_faults`:
the host fails the first mesh, texture, audio, material_program or instance_table resource it loads
of each kind, on purpose, so the real degrade path runs. --kinds none (the default) injects nothing
and asserts a clean run reports zero presentation faults.

Samples of `engine-lab/report.json` (engine.lab-report@1: `ticks.completed`, `frames.count`,
`complete`, `error`) are taken 10 s apart (sample-1.json, sample-2.json), the app is backgrounded
(HOME) and resumed, and a third sample (sample-3.json) is taken 10 s after the resume. When the lab
run ends `engine-lab/full-report.json` is pulled as DIR/faults.json: the host's own report with
`presentation_faults`, `presentation_faults_dropped` and `presentation_fault_injection`. Those keys
live only there, never in report.json. It is the replayable report.

It asserts: the pid is alive and unchanged across the samples and the background cycle; no error and
no `runtime_error`; frames presented; `ticks.completed` advanced by at least 120 between samples 1
and 2 and again from the resume to sample 3; with --kinds none no presentation fault at all; with
kinds, `applied` is non-empty, within the requested kinds and covers --require; every entry is
`lab_injected`, and each applied id appears exactly once in the list and in exactly one logcat
`presentation_fault` line. It also saves DIR/screen.png (after sample 2), DIR/logcat.txt and
DIR/result.json. Exit 0 passes, 1 fails, 2 is a device problem. Python 3.9, standard library plus
scripts/device-lab/lab_request.py.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / 'device-lab'))
sys.path.insert(0, str(HERE / 'mobile'))
import lab_request as L  # noqa: E402
import launcher  # noqa: E402

SAMPLE_GAP_S = 10
MIN_TICKS = 120
STEP_TIMEOUT_S = 90
KINDS = ('mesh', 'texture', 'audio', 'material_program', 'instance_table')
FAULT_LINE = re.compile(r'presentation_fault kind=(\S+) id=(\S+) action=(\S+) reason=(.*)')


class Device(RuntimeError):
    """The device or adb, not the app, stopped the run (exit 2)."""


def fault_lines(logcat):
    """[(kind, id, reason)] of the `presentation_fault` lines in a logcat dump."""
    return [(m.group(1), m.group(2), m.group(4).strip()) for m in map(FAULT_LINE.search, logcat.splitlines()) if m]


def check(sample1, sample2, resume_ticks, sample3, faults, logcat, kinds, require, pids):
    """The assertions over the run's artifacts; returns the problems (empty when it passes)."""
    problems = []
    if len(set(pids)) != 1 or not pids[0]:
        problems.append(f'the app process changed or died: pids {pids}')
    for name, sample in (('sample-1', sample1), ('sample-2', sample2), ('sample-3', sample3), ('faults.json', faults)):
        if sample.get('error') not in (None, ''):
            problems.append(f'{name}: error {sample["error"]}')
    if 'runtime_error' in logcat:
        problems.append('logcat holds a runtime_error')
    if (sample3.get('frames') or {}).get('count', 0) <= 0:
        problems.append('no frames were presented')
    ticks = [s['ticks']['completed'] for s in (sample1, sample2)]
    if ticks[1] - ticks[0] < MIN_TICKS:
        problems.append(f'ticks advanced {ticks[1] - ticks[0]} between samples 1 and 2, need {MIN_TICKS}')
    if sample3['ticks']['completed'] - resume_ticks < MIN_TICKS:
        problems.append(f'ticks advanced {sample3["ticks"]["completed"] - resume_ticks} after the resume, need {MIN_TICKS}')
    entries = faults.get('presentation_faults')
    if not isinstance(entries, list):
        return problems + ['faults.json has no presentation_faults list']
    lines = fault_lines(logcat)
    if not kinds:
        if entries:
            problems.append(f'a clean run reported presentation faults: {entries[:6]}')
        if lines:
            problems.append(f'a clean run logged presentation_fault lines: {lines[:6]}')
        return problems
    injection = faults.get('presentation_fault_injection') or {}
    applied = injection.get('applied') or []
    if not applied:
        problems.append('no injection was applied')
    if not {a['kind'] for a in applied} <= set(kinds):
        problems.append(f'applied kinds {[a["kind"] for a in applied]} are not within the requested {kinds}')
    missing = set(require) - {a['kind'] for a in applied}
    if missing:
        problems.append(f'required kinds not applied: {sorted(missing)}')
    for entry in entries:
        if entry.get('reason') != 'lab_injected':
            problems.append(f'unexpected presentation fault: {entry}')
    for item in applied:
        listed = [e for e in entries if e.get('id') == item['id']]
        logged = [line for line in lines if line[1] == item['id']]
        if len(listed) != 1:
            problems.append(f'{item["kind"]} {item["id"]} is listed {len(listed)} times in faults.json')
        if len(logged) != 1:
            problems.append(f'{item["kind"]} {item["id"]} has {len(logged)} logcat presentation_fault lines')
    return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    parser.add_argument('--app', required=True)
    parser.add_argument('--kinds', default='none')
    parser.add_argument('--require', default='')
    parser.add_argument('--duration-s', type=int, default=60)
    args = parser.parse_args(argv)
    kinds = [] if args.kinds == 'none' else args.kinds.split(',')
    require = [k for k in args.require.split(',') if k]
    if not set(kinds) <= set(KINDS) or not set(require) <= set(kinds) or len(set(kinds)) != len(kinds):
        raise SystemExit(f'--kinds must be none or unique members of {KINDS}; --require within them')
    if not 40 <= args.duration_s <= 600:
        raise SystemExit('--duration-s must cover load, the samples and the background cycle: 40 to 600')
    app = L.check_app(args.app)
    out = args.output.resolve()
    apk = out / 'export/game.apk'
    if not apk.is_file():
        raise SystemExit(f'{apk}: DIR must already hold export/game.apk')
    os.environ['ADB'] = str(args.adb)
    result = {'passed': False, 'device': args.serial, 'app_id': app, 'kinds': kinds, 'require': require, 'duration_s': args.duration_s}
    started = None

    def adb(*parts, binary=False, check=True):
        try:
            done = subprocess.run([str(args.adb), '-s', args.serial, *map(str, parts)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120, check=check)
        except (OSError, subprocess.SubprocessError) as error:
            raise Device(f'adb {" ".join(map(str, parts[:3]))}: {error}')
        return done.stdout if binary else done.stdout.decode(errors='replace')

    def pid():
        return adb('shell', 'pidof', app, check=False).strip()

    def lab_report(name='report.json'):
        try:
            return json.loads(adb('shell', 'cat', L.LAB_DIR_ANDROID.format(app=app) + '/' + name, check=False))
        except ValueError:
            return None

    def host_report():
        """files/mobile-report.json, written on every lifecycle transition (D1)."""
        try:
            return json.loads(adb('shell', 'run-as', app, 'cat', 'files/mobile-report.json', check=False))
        except ValueError:
            return None

    def wait(read, predicate, what, seconds=STEP_TIMEOUT_S):
        deadline = time.monotonic() + seconds
        last = None
        while time.monotonic() < deadline:
            last = read()
            if last is not None and predicate(last):
                return last
            time.sleep(0.5)
        raise TimeoutError(f'{what}: {json.dumps(last)[:300] if last else None}')

    def running(report):
        return report.get('complete') is False and (report.get('frames') or {}).get('count', 0) > 0 and (report.get('ticks') or {}).get('completed', 0) > 0

    def save(name, value):
        (out / name).write_text(json.dumps(value, indent=2) + '\n')

    code = 1
    try:
        started = int(adb('shell', 'date', '+%s').strip())
        adb('shell', 'input', 'keyevent', 'KEYCODE_WAKEUP')
        adb('shell', 'wm', 'dismiss-keyguard', check=False)
        if ('package:' + app) in adb('shell', 'pm', 'list', 'packages', app).splitlines():
            adb('uninstall', app)
        adb('install', apk)
        build = [sys.executable, str(HERE / 'device-lab/lab_request.py'), 'build', '--mode', 'play', '--duration-s', str(args.duration_s),
                 '--run-id', 'presentation-faults', '--out', str(out / 'request.json')]
        if kinds:
            build += ['--presentation-faults', ','.join(kinds)]
        subprocess.run(build, check=True, stdout=subprocess.DEVNULL)
        subprocess.run([sys.executable, str(HERE / 'device-lab/lab_request.py'), 'launch', '--platform', 'android', '--device', args.serial,
                        '--app', app, '--request', str(out / 'request.json')], check=True, stdout=subprocess.DEVNULL)
        sample1 = wait(lab_report, running, 'sample 1: the lab run has not started presenting')
        pids = [pid()]
        save('sample-1.json', sample1)
        time.sleep(SAMPLE_GAP_S)
        sample2 = wait(lab_report, lambda r: running(r) and r['ticks']['completed'] > sample1['ticks']['completed'], 'sample 2')
        pids.append(pid())
        save('sample-2.json', sample2)
        (out / 'screen.png').write_bytes(adb('exec-out', 'screencap', '-p', binary=True))
        # Background and resume the way check-mobile-player.py does, after the faults were applied.
        before = host_report() or {}
        frames_before = ((lab_report() or sample2).get('frames') or {}).get('count', 0)
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        wait(host_report, lambda r: not r.get('focused') and r.get('renderer') is None, 'background: the app did not release its devices')
        activity = launcher.component(args.adb, args.serial, app)
        adb('shell', 'am', 'start', '-n', activity)
        # With a lab request the host report is rewritten only on lifecycle transitions, so its
        # presented_frames is still 0 here; the lab report shows the new renderer presenting.
        wait(host_report, lambda r: r.get('focused') and r.get('resumes', 0) > before.get('resumes', 0), 'resume')
        wait(lab_report, lambda r: ((r.get('frames') or {}).get('count', 0)) > frames_before, 'resume: no frames presented', 60)
        pids.append(pid())
        resume_ticks = (lab_report() or sample2)['ticks']['completed']
        time.sleep(SAMPLE_GAP_S)
        sample3 = wait(lab_report, lambda r: r['ticks']['completed'] > resume_ticks, 'sample 3')
        save('sample-3.json', sample3)
        pids.append(pid())
        wait(lab_report, lambda r: r.get('complete') is True, 'the lab run did not complete', args.duration_s + 60)
        faults = wait(lambda: lab_report('full-report.json'), lambda r: 'presentation_faults' in r or r.get('error'), 'full-report.json', 30)
        save('faults.json', faults)
        logcat = adb('logcat', '-d', '-T', f'{started}.000')
        (out / 'logcat.txt').write_text(logcat)
        problems = check(sample1, sample2, resume_ticks, sample3, faults, logcat, kinds, require, pids)
        result.update(passed=not problems, problems=problems, pids=pids, ticks=[s['ticks']['completed'] for s in (sample1, sample2, sample3)],
                      presentation_faults=faults.get('presentation_faults'), presentation_fault_injection=faults.get('presentation_fault_injection'))
        code = 0 if not problems else 1
    except Device as error:
        result['error'] = f'device problem: {error}'
        code = 2
    except (TimeoutError, subprocess.CalledProcessError) as error:
        result['error'] = f'{type(error).__name__}: {error}'
        code = 1
    finally:
        try:
            adb('shell', 'am', 'force-stop', app, check=False)
        except Device as error:
            result.setdefault('cleanup_error', str(error))
        save('result.json', result)
    if code:
        print(json.dumps(result.get('problems') or result.get('error')), file=sys.stderr)
    return code


if __name__ == '__main__':
    sys.exit(main())
