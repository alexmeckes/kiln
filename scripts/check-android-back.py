#!/usr/bin/env python3
"""Predictive back on an installed Mobile Fixture build (MH-04b, U4; EN-38).

    check-android-back.py --output NEW_DIR --adb ADB --serial S --app ID [--expect-consumed | --relaunch]

The app is already installed (by `check-mobile-player.py` or `adb install`); nothing is built or
signed here. The script starts the launcher activity, waits for a presented, focused report, sends
KEYCODE_BACK and reads the shell's logcat lines: `engine back consumed=<bool>` (the engine's callback,
enabled only while EH_STATE_WANTS_BACK) and `engine back home moved=<bool>` (any other Back:
`moveTaskToBack(true)`).

  without --expect-consumed (no modal; the engine does not want back): no `consumed=true` line, the
      report shows BACKGROUND (`effective_state` background), the same activity record is kept and not
      finishing in `dumpsys activity activities`, and the last WM transition for its task is not CLOSE.
      A Back that finishes the activity fails with "Back finished the activity" (EI-926).
  with --expect-consumed (an active modal focus scope, `prepare-mobile-fixture.py --modal`): a
      `consumed=true` line, the app stays focused, and the same record is kept.
  --relaunch (plain case only): after a passing Back, `am start -n` again and require that the same
      activity record resumes in the same process.

Writes back-report.json, logcat.txt, activities-before.txt, activities-after.txt (and
activities-relaunch.txt with --relaunch) to NEW_DIR. Only the allowlisted fixture app id is touched.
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

HOME = re.compile(r'engine back home moved=(true|false)')
HIST = re.compile(r'^\s*\* Hist\s+#\d+: ActivityRecord\{(\S+) u\d+ ([^/\s]+)/(\S+) t(\d+)( f\})?\}')
RESUMED = re.compile(r'^\s*ResumedActivity: ActivityRecord\{(\S+) ')
TRANSITION = re.compile(r'Transition requested.*TransitionRequestInfo \{ type = (\w+), triggerTask = TaskInfo\{userId=\d+ taskId=(\d+)(?!\d)')


def lines_of(pattern, logcat):
    return [m.group(1) == 'true' for m in map(pattern.search, logcat.splitlines()) if m]


def home_lines(logcat):
    """The `moved=` values of the shell's `engine back home` lines in a logcat dump, in order."""
    return lines_of(HOME, logcat)


def app_records(dumpsys, app):
    """The app's activity records in `dumpsys activity activities`: token, component, task, state, finishing."""
    records = []
    current = None
    for line in dumpsys.splitlines():
        hist = HIST.match(line)
        if hist:
            current = None
            if hist.group(2) == app:
                current = {'token': hist.group(1), 'component': f'{hist.group(2)}/{hist.group(3)}', 'task': int(hist.group(4)),
                           'state': None, 'finishing': bool(hist.group(5))}
                records.append(current)
            continue
        if line.lstrip().startswith('* '):
            current = None
        elif current is not None:
            if current['state'] is None:
                state = re.search(r'\bstate=(\w+)', line)
                if state:
                    current['state'] = state.group(1)
            if 'finishing=true' in line:
                current['finishing'] = True
    return records


def resumed_token(dumpsys):
    """The token of the first `ResumedActivity:` line, or None."""
    for line in dumpsys.splitlines():
        match = RESUMED.match(line)
        if match:
            return match.group(1)
    return None


def last_transition(logcat, task):
    """The `type` of the last WM transition requested for `task`, or None (the image may not log it)."""
    found = None
    for line in logcat.splitlines():
        match = TRANSITION.search(line)
        if match and int(match.group(2)) == task:
            found = match.group(1)
    return found


def verdict(expect_consumed, lines, focused_after, before, after, transition):
    """(passed, error) for one Back press. `before` and `after` are `app_records` lists."""
    kept = bool(before) and any(r['token'] == before[0]['token'] and r['task'] == before[0]['task'] and not r['finishing'] for r in after)
    if expect_consumed:
        if True in lines and focused_after and kept:
            return True, None
        return False, f'expected a consumed back that kept the app focused and the activity: lines {lines}, focused {focused_after}, kept {kept}'
    if True in lines:
        return False, f'expected the task sent to the back (no consumed line): lines {lines}'
    if focused_after:
        return False, 'expected the task sent to the back: the app is still focused'
    if len(before) != 1:
        return False, f'expected exactly one activity record before Back, saw {len(before)}'
    if not kept or transition == 'CLOSE':
        mine = [r for r in after if r['task'] == before[0]['task']]
        if not mine:
            seen = 'no activity record after Back'
        else:
            seen = f'record finishing, state {mine[0]["state"]}' if mine[0]['finishing'] else 'record kept'
        return False, f'Back finished the activity: {seen}, transition {transition}'
    return True, None


def relaunch_verdict(before, resumed, records, pid_before, pid_after):
    """(ok, error): the relaunch resumed the same activity record in the same process."""
    if not before:
        return False, 'no activity record before Back'
    token = before[0]['token']
    live = any(r['token'] == token and not r['finishing'] for r in records)
    if resumed != token or not live or pid_before != pid_after:
        return False, f'relaunch did not resume the same activity: resumed {resumed}, expected {token}, record live {live}, pid {pid_before} -> {pid_after}'
    return True, None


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
    parser.add_argument('--relaunch', action='store_true')
    args = parser.parse_args()
    if args.relaunch and args.expect_consumed:
        parser.error('--relaunch is for the plain case, not --expect-consumed')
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
        activities_before = adb('shell', 'dumpsys', 'activity', 'activities')
        (out / 'activities-before.txt').write_text(activities_before)
        records_before = app_records(activities_before, app)
        pid_before = adb('shell', 'pidof', app).strip()
        report['records_before'] = records_before
        adb('shell', 'input', 'keyevent', 'KEYCODE_BACK')
        if args.expect_consumed:
            time.sleep(2)
            after = read_report()
            report['focused_after_back'] = bool(after and after.get('focused'))
        else:
            after = wait(lambda r: not r.get('focused') and r.get('effective_state') == 'background', 'back: the app did not reach BACKGROUND')
            report['focused_after_back'] = False
        time.sleep(4)  # a finish reaches DESTROYING or removal by now
        activities_after = adb('shell', 'dumpsys', 'activity', 'activities')
        (out / 'activities-after.txt').write_text(activities_after)
        logcat = adb('logcat', '-d', '-T', f'{started}.000')
        (out / 'logcat.txt').write_text(logcat)
        lines = consumed_lines(logcat)
        records_after = app_records(activities_after, app)
        transition = last_transition(logcat, records_before[0]['task']) if records_before else None
        report['back_lines'] = lines
        report['home_lines'] = home_lines(logcat)
        report['records_after_back'] = records_after
        report['transition'] = transition
        report['passed'], error = verdict(args.expect_consumed, lines, report['focused_after_back'], records_before, records_after, transition)
        if error:
            report['error'] = error
        if args.relaunch and report['passed']:
            adb('shell', 'am', 'start', '-n', activity)
            wait(lambda r: r.get('focused'), 'relaunch: no focused report')
            activities_relaunch = adb('shell', 'dumpsys', 'activity', 'activities')
            (out / 'activities-relaunch.txt').write_text(activities_relaunch)
            records_relaunch = app_records(activities_relaunch, app)
            resumed = resumed_token(activities_relaunch)
            pid_after = adb('shell', 'pidof', app).strip()
            same, relaunch_error = relaunch_verdict(records_before, resumed, records_relaunch, pid_before, pid_after)
            report['relaunch'] = {'resumed': resumed, 'records': records_relaunch, 'pid_before': pid_before, 'pid_after': pid_after, 'same_activity': same}
            if not same:
                report['passed'] = False
                report['error'] = relaunch_error
    except BaseException as error:
        report['passed'] = False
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
