#!/usr/bin/env python3
"""The BACKGROUND reward kill check on the Kotlin shell (MH-09b, B4 and B5).

    check-echo-kill.py --output NEW_DIR --adb ABS_ADB --serial SERIAL --apk APK
                       [--app-id com.engine.mobilefixture] [--delay-ms 8000]

`APK` is a lab export of the platform fixture with `core.router` and `lab.echo` enabled. The script
installs it, taps `Watch ad` once, presses HOME as soon as `lab.echo` logs the show, and then asserts:

  * the reward the echo module sends while the app is in the OS background is journaled there: the
    journal's `next_seq` (it grows only when a grant is journaled; baseline taken right after HOME, with
    no `sent` line yet) rises within 2 s of the `sent` line. The open show holds the overlay, so the host is
    OBSCURED and runs no frame: the growth is the shell's poll after the delivered batch. The exit save
    (last_exit background_saved, renderer null, coins 0) is observed after the reward;
  * after a force-stop and relaunch the coins are 10, and still 10 three seconds later (granted once).

Exit codes: 0 passed, 1 failed, 2 a device problem or an inconclusive run (the reward was already sent at
the HOME baseline: rerun with a longer --delay-ms). Writes report.json, the report snapshots and logcat.txt
to NEW_DIR. Only the allowlisted fixture app id is installed, cleared or uninstalled.
"""
import argparse
import importlib.util
import json
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / 'mobile'))
from fixture_ids import resolve  # noqa: E402
import launcher  # noqa: E402

_spec = importlib.util.spec_from_file_location('check_mobile_player', HERE / 'check-mobile-player.py')
_player = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_player)
Blocked = _player.Blocked
count_crashes = _player.count_crashes
explain = _player.explain

WAIT_S = 90
SHOW_LINE = 'lab.echo: ads.show id='
SENT_LINE = 'lab.echo: ads.reward id='
JOURNAL_WINDOW_S = 2.0


def find_coins(node):
    """The `coins` of the `fixture.coins@1` resource anywhere under a report's state."""
    if isinstance(node, dict):
        for key, value in node.items():
            if key == 'fixture.coins@1':
                return value.get('coins') if isinstance(value, dict) else value
            found = find_coins(value)
            if found is not None:
                return found
    elif isinstance(node, list):
        for value in node:
            found = find_coins(value)
            if found is not None:
                return found
    return None


def coins_of(report):
    return find_coins(report.get('state'))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    parser.add_argument('--apk', type=Path, required=True)
    parser.add_argument('--app-id', default='com.engine.mobilefixture')
    parser.add_argument('--delay-ms', type=int, default=8000)
    args = parser.parse_args()
    if not 0 <= args.delay_ms <= 10000:
        raise ValueError('--delay-ms must be 0..10000')
    app = resolve(args.app_id)  # refuses any id that is not an allowlisted fixture
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'stage': 'preflight', 'blocked': None, 'device': args.serial, 'app_id': app,
              'delay_ms': args.delay_ms, 'coins': {}, 'journal_seq': {}, 'crashes': None}
    code = 1

    def adb(*parts):
        return subprocess.check_output([str(args.adb), '-s', args.serial, *map(str, parts)], stderr=subprocess.PIPE, timeout=90,
                                       text=True, errors='replace')

    def device_lost():
        try:
            state = subprocess.run([str(args.adb), '-s', args.serial, 'get-state'], capture_output=True, text=True, timeout=20)
        except (OSError, subprocess.SubprocessError):
            return True
        return state.returncode != 0 or state.stdout.strip() != 'device'

    def read_report():
        return json.loads(adb('shell', 'run-as', app, 'cat', 'files/mobile-report.json'))

    def snapshot(name, report_):
        (out / f'{name}.json').write_text(json.dumps(report_, indent=2) + '\n')
        report['coins'][name] = coins_of(report_)
        return report_

    def wait_report(predicate, name, seconds=WAIT_S):
        deadline = time.monotonic() + seconds
        last = None
        while time.monotonic() < deadline:
            try:
                last = read_report()
                if last.get('error'):
                    raise RuntimeError(last['error'])
                if predicate(last):
                    return snapshot(name, last)
            except (subprocess.CalledProcessError, json.JSONDecodeError):
                pass
            time.sleep(0.25)
        summary = {key: last.get(key) for key in ('error', 'presented_frames', 'focused', 'renderer')} if last else None
        raise TimeoutError(f'{name}: {summary}')

    def host_state():
        try:
            return json.loads(adb('shell', 'run-as', app, 'cat', 'files/saves/mobile-host.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return {}

    def journal_seq():
        """`next_seq` of files/saves/platform.journal; a missing file is 0."""
        try:
            return int(json.loads(adb('shell', 'run-as', app, 'cat', 'files/saves/platform.journal')).get('next_seq', 0))
        except (subprocess.CalledProcessError, json.JSONDecodeError, ValueError):
            return 0

    def logcat_since():
        return adb('logcat', '-d', '-T', f'{started}.000')

    def wait_line(prefix, seconds):
        """The monotonic time the first line holding `prefix` was seen, or None."""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if prefix in logcat_since():
                return time.monotonic()
            time.sleep(0.2)
        return None

    started = None
    try:
        started = int(adb('shell', 'date', '+%s').strip())
        adb('shell', 'input', 'keyevent', 'KEYCODE_WAKEUP')
        adb('shell', 'wm', 'dismiss-keyguard')
        if adb('shell', 'am', 'get-started-user-state', '0').strip() == 'RUNNING_LOCKED':
            raise Blocked('developer action', f'{args.serial} is locked: unlock it, then rerun. Nothing was installed')
        report['stage'] = 'install'
        if ('package:' + app) in adb('shell', 'pm', 'list', 'packages', app).splitlines():
            adb('uninstall', app)
        adb('install', args.apk)
        adb('shell', 'pm', 'clear', app)
        activity = launcher.component(args.adb, args.serial, app)

        report['stage'] = 'launch'
        adb('shell', 'am', 'start', '-n', activity, '--es', 'engine.lab.echo', f'delay_ms={args.delay_ms}')
        initial = wait_report(lambda r: (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'initial')
        if coins_of(initial) != 0:
            raise AssertionError(f'initial coins {coins_of(initial)}, expected 0')

        report['stage'] = 'tap'
        scale = initial['viewport']['scale']
        windows = adb('shell', 'dumpsys', 'window', 'windows')
        section = windows.split(activity + '}:', 1)[1].split('\n  Window #', 1)[0]
        frame = re.search(r'Frames:.*? frame=\[(-?\d+),(-?\d+)\]', section)
        if frame is None:
            raise AssertionError('Cannot locate the actual app surface origin')
        left, top = map(int, frame.groups())
        rect = initial['viewport']['content_rect']
        x, y = round(95 * scale + left + rect[0]), round(200 * scale + top + rect[1])
        adb('shell', 'input', 'swipe', x, y, x, y, 300)
        seen = wait_line(SHOW_LINE, 15)
        if seen is None:
            raise AssertionError('the tap did not reach lab.echo: no ads.show line within 15 s')
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        report['home_after_ms'] = round((time.monotonic() - seen) * 1000)
        report['stage'] = 'baseline'
        wait_report(lambda r: not r.get('focused'), 'home')
        # Only Journal::add_grant raises next_seq, so the exit save cannot move the baseline. The open show
        # holds the L2 overlay, so the host stays OBSCURED (no frame, no exit save) until the reward lands.
        baseline = journal_seq()
        report['journal_seq']['baseline'] = baseline
        if SENT_LINE in logcat_since():
            report['blocked'] = 'inconclusive'
            raise Blocked('inconclusive', 'the reward was sent before the baseline; rerun with a longer --delay-ms')

        report['stage'] = 'journal'
        sent = wait_line(SENT_LINE, args.delay_ms / 1000 + 5)
        if sent is None:
            raise AssertionError('lab.echo never sent the reward')
        grown = None
        deadline = sent + JOURNAL_WINDOW_S
        while time.monotonic() < deadline:
            seq = journal_seq()
            if seq > baseline:
                grown = seq
                report['journal_changed_ms'] = round((time.monotonic() - sent) * 1000)
                break
            time.sleep(0.25)
        report['journal_seq']['after'] = grown if grown is not None else journal_seq()
        if grown is None:
            raise AssertionError('the BACKGROUND reward was not journaled (B5)')

        report['stage'] = 'background'
        background = wait_report(lambda r: not r.get('focused') and r.get('renderer') is None
                                 and host_state().get('last_exit') == 'background_saved', 'background', 15)
        if coins_of(background) != 0:
            raise AssertionError(f'coins {coins_of(background)} at background, expected 0 (no frame runs there)')

        report['stage'] = 'relaunch'
        adb('shell', 'am', 'force-stop', app)
        adb('shell', 'am', 'start', '-n', activity)
        wait_report(lambda r: r.get('loaded_save') and (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'loaded')
        try:
            relaunched = wait_report(lambda r: coins_of(r) == 10, 'relaunched', 10)
        except TimeoutError:
            raise AssertionError(f'relaunched coins {report["coins"].get("loaded")}, expected 10 (the journaled grant was lost)')
        time.sleep(3)
        settled = snapshot('settled', read_report())
        if coins_of(settled) != 10:
            raise AssertionError(f'settled coins {coins_of(settled)}, expected 10 (granted exactly once)')
        report['passed'] = True
        code = 0
    except BaseException as error:
        report['error'] = explain(error)
        kind = error.kind if isinstance(error, Blocked) else (
            'adb connection lost' if isinstance(error, (subprocess.SubprocessError, TimeoutError, OSError)) and device_lost() else None)
        if kind:
            report['blocked'] = kind
            report['error'] += f' (BLOCKED: {kind})'
            code = 2
        print(f'check-echo-kill: {report["error"]}', file=sys.stderr)
    finally:
        try:
            adb('shell', 'am', 'force-stop', app)
            if started is not None:
                logcat = logcat_since()
                (out / 'logcat.txt').write_text(logcat)
                report['crashes'] = count_crashes(logcat, app)
                report['echo_lines'] = logcat.count(SHOW_LINE)
                report['sent_lines'] = logcat.count(SENT_LINE)
                if report['passed'] and (report['crashes'] or report['echo_lines'] != 1 or report['sent_lines'] != 1):
                    report['passed'] = False
                    report['error'] = f'crashes {report["crashes"]}, ads.show lines {report["echo_lines"]}, reward lines {report["sent_lines"]}'
                    code = 1
                    print(f'check-echo-kill: {report["error"]}', file=sys.stderr)
        except (subprocess.SubprocessError, OSError) as error:
            report['cleanup_error'] = explain(error)
            if report['passed']:
                report['passed'] = False
                code = 1
        (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    sys.exit(code)


if __name__ == '__main__':
    main()
