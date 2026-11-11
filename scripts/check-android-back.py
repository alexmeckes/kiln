#!/usr/bin/env python3
"""Predictive back on an installed Mobile Fixture build (MH-04b, U4).

    check-android-back.py --output NEW_DIR --adb ADB --serial S --app ID [--expect-consumed]

The app is already installed (by `check-mobile-player.py` or `adb install`); nothing is built or
signed here. The script starts the launcher activity, waits for a presented, focused report, sends
KEYCODE_BACK and reads the shell's `engine back consumed=<bool>` logcat line (EngineActivity logs one
per back press its callback receives, and the callback is enabled only while EH_STATE_WANTS_BACK).

  without --expect-consumed (no modal; the engine does not want back): no `consumed=true` line, the
      activity reaches onStop (the system back-to-home animation ran) and the report shows the
      BACKGROUND transition (not focused, no renderer).
  with --expect-consumed (an active modal focus scope, `prepare-mobile-fixture.py --modal`): a
      `consumed=true` line, and the app stays focused.

Writes back-report.json to NEW_DIR. Only the allowlisted fixture app id is touched.
"""
import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / 'mobile'))
from fixture_ids import resolve  # noqa: E402
import launcher  # noqa: E402

WAIT_S = 60
CONSUMED = re.compile(r'engine back consumed=(true|false)')


def consumed_lines(logcat):
    """The `consumed=` values of the shell's back lines in a logcat dump, in order."""
    return [m.group(1) == 'true' for m in map(CONSUMED.search, logcat.splitlines()) if m]


def remove_stale_report(adb, app):
    """Delete the previous run's mobile-report.json so the launch wait sees only a fresh one."""
    adb('shell', 'run-as', app, 'rm', '-f', 'files/mobile-report.json')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    parser.add_argument('--app', default='com.engine.mobilefixture')
    parser.add_argument('--expect-consumed', action='store_true')
    args = parser.parse_args()
    app = resolve(args.app)  # refuses any id that is not an allowlisted fixture
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'device': args.serial, 'app_id': app, 'expect_consumed': args.expect_consumed}

    def adb(*parts):
        return subprocess.check_output([str(args.adb), '-s', args.serial, *map(str, parts)], stderr=subprocess.PIPE, text=True, errors='replace', timeout=90)

    def read_report():
        try:
            return json.loads(adb('shell', 'run-as', app, 'cat', 'files/mobile-report.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return None

    def wait(predicate, what):
        deadline = time.monotonic() + WAIT_S
        last = None
        while time.monotonic() < deadline:
            last = read_report()
            if last and predicate(last):
                return last
            time.sleep(0.25)
        raise TimeoutError(f'{what}: {last and {k: last.get(k) for k in ("error", "presented_frames", "focused", "renderer")}}')

    try:
        started = int(adb('shell', 'date', '+%s').strip())
        report['sdk'] = int(adb('shell', 'getprop', 'ro.build.version.sdk').strip())
        adb('shell', 'input', 'keyevent', 'KEYCODE_WAKEUP')
        adb('shell', 'wm', 'dismiss-keyguard')
        activity = launcher.component(args.adb, args.serial, app)
        adb('shell', 'am', 'force-stop', app)
        # A report left by an earlier run (check-mobile-player's cleanup) would satisfy the wait below
        # before the engine ran a frame; only a report this launch writes may count.
        remove_stale_report(adb, app)
        adb('shell', 'am', 'start', '-n', activity)
        wait(lambda r: (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'launch: no presented, focused report')
        adb('shell', 'input', 'keyevent', 'KEYCODE_BACK')
        if args.expect_consumed:
            time.sleep(2)
            after = read_report()
            report['focused_after_back'] = bool(after and after.get('focused'))
        else:
            after = wait(lambda r: not r.get('focused') and r.get('renderer') is None, 'back: the app did not reach BACKGROUND')
            report['focused_after_back'] = False
        time.sleep(0.5)
        logcat = adb('logcat', '-d', '-T', f'{started}.000')
        (out / 'logcat.txt').write_text(logcat)
        lines = consumed_lines(logcat)
        report['back_lines'] = lines
        if args.expect_consumed:
            report['passed'] = True in lines and report['focused_after_back']
            if not report['passed']:
                report['error'] = f'expected a consumed back that kept the app focused: lines {lines}, focused {report["focused_after_back"]}'
        else:
            report['passed'] = True not in lines and not report['focused_after_back']
            if not report['passed']:
                report['error'] = f'expected the system back-to-home (no consumed line, app backgrounded): lines {lines}'
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        try:
            adb('shell', 'am', 'force-stop', app)
        except (subprocess.SubprocessError, OSError) as error:
            report['cleanup_error'] = str(error)
        (out / 'back-report.json').write_text(json.dumps(report, indent=2) + '\n')
    if not report['passed']:
        raise SystemExit(report.get('error', 'back check failed'))


if __name__ == '__main__':
    main()
