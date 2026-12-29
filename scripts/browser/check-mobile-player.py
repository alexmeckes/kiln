#!/usr/bin/env python3
"""Exercise an already exported development APK on an explicitly selected Android device.

Uses real Android input events, then verifies background freeze, surface
recreation and saved relaunch. Does not install SDKs, create games or claim
physical GPU/audio performance from an emulator. Output owns reports only.

Works on an emulator and, unchanged, on a physical phone's adb serial (USB or Wi-Fi
debugging): it records the device facts, wakes the screen and touches only the
allowlisted fixture app id. `--touch-span-s S` with S above 1 taps every 0.5 s for S
seconds before backgrounding.

The app's input trace holds at most 4,096 frames and counts every focused tick from launch,
through background and resume (EI-115), so `resumed.json` carries the launch overhead plus
S times the tick rate, so S = 60 overflows on any device that holds 60 ticks per second. A device ticks at 4 per presented frame up
to 60 per second: the hk_pixel8 AVD presents about 9.5 frames per second, about 36 ticks per
second (S = 40 gave 1,767 frames at background and 1,779 at resume). On a phone at 60 ticks
per second S of about 45 is the most that fits after the 1,412-frame overhead recorded in
docs/evidence/mobile-acceptance.json, so 40 stays inside the bound everywhere. The run fails if any
recorded trace is truncated.

Crash markers are counted only in logcat lines written since the device clock read before
anything is installed (`logcat -d -T`; the log buffer is shared, so it is never cleared).

report.json always says how the run ended: `stage` is the last step started (preflight,
install, initial, touched, background, resumed, saved, relaunched) and, when the device or
its connection stopped the run (a locked device, a lost adb connection) rather than the app,
`blocked` names the cause. A run whose cleanup fails (force-stop, the logcat read, the
storage cleanup) has not passed: `passed` is false and `error` says why.
"""
import argparse
import json
import re
from pathlib import Path
import subprocess
import sys
import time
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'mobile'))
from fixture_ids import resolve  # noqa: E402
import launcher  # noqa: E402

TAP_PERIOD_S = 0.5
WAIT_S = 90  # how long one step waits for the app's report


class Blocked(RuntimeError):
    """The device, not the app, stopped the run: a developer action or the lab has to put it right."""

    def __init__(self, kind, message):
        super().__init__(message)
        self.kind = kind


def count_crashes(logcat, app):
    """Crash and ANR markers that name this app's process in a logcat dump."""
    pattern = re.compile(r'(Process: |ANR in |>>> )' + re.escape(app) + r'|Fatal signal .*\(' + re.escape(app) + r'\)')
    return sum(1 for line in logcat.splitlines() if pattern.search(line))


def presentation_fault_problems(reports):
    """BETA-E5 decision 9: a clean run reports zero presentation faults, so degrade never masks a broken
    export. At most 6 lines. A report without the key is not from a build that has F5."""
    problems = []
    for name, report in reports.items():
        faults = report.get('presentation_faults')
        if not isinstance(faults, list):
            problems.append(f'{name}: the report has no presentation_faults list')
        else:
            problems.extend(f'{name}: {entry.get("kind")} {entry.get("id")} {entry.get("reason")}' for entry in faults)
    return problems[:6]


def explain(error):
    """str(error), plus what the failed command printed on stderr."""
    said = getattr(error, 'stderr', None)
    if isinstance(said, bytes):
        said = said.decode(errors='replace')
    return f'{error}: {said.strip()[-300:]}' if said and said.strip() else str(error)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    parser.add_argument('--app-id', default='com.engine.mobilefixture')
    parser.add_argument('--touch-span-s', type=float, default=1.0)
    parser.add_argument('--expect-page-size', type=int, help='fail unless the device reports this getconf PAGE_SIZE (16384 on a 16 KB image)')
    args = parser.parse_args()
    if not 0 < args.touch_span_s <= 300:
        raise ValueError('--touch-span-s must be above 0 and at most 300')
    app = resolve(args.app_id)  # refuses any id that is not an allowlisted fixture
    out = args.output.resolve()
    manifest = json.loads((out / 'export/export-manifest.json').read_text())
    if manifest['package_kind'] not in ('android_player', 'android_apk'):
        raise ValueError('Expected an Android export')
    if manifest['app_id'] != app:
        raise ValueError(f'Acceptance requires the dedicated {app} app ID, not {manifest["app_id"]}')
    report = {'passed': False, 'device': args.serial, 'app_id': app, 'touch_span_s': args.touch_span_s, 'stage': 'preflight',
              'scope': 'Android lifecycle, input and save behavior; no physical GPU or audible-output performance claim'}

    def adb(*parts, binary=False):
        return subprocess.check_output([str(args.adb), '-s', args.serial, *map(str, parts)], stderr=subprocess.PIPE, timeout=90,
                                       text=not binary, errors=None if binary else 'replace')

    def device_lost():
        """True when adb cannot reach the serial any more: unplugged, offline, unauthorized or the adb server gone."""
        try:
            state = subprocess.run([str(args.adb), '-s', args.serial, 'get-state'], capture_output=True, text=True, timeout=20)
        except (OSError, subprocess.SubprocessError):
            return True
        return state.returncode != 0 or state.stdout.strip() != 'device'

    def blocked_kind(error):
        """Why the device rather than the app stopped the run; None for a real failure."""
        if isinstance(error, Blocked):
            return error.kind
        if isinstance(error, (subprocess.SubprocessError, TimeoutError, OSError)) and device_lost():
            return 'adb connection lost'
        return None

    def read_report():
        return json.loads(adb('shell', 'run-as', app, 'cat', 'files/mobile-report.json'))

    def wait_report(predicate, name):
        deadline = time.monotonic() + WAIT_S
        last = None
        while time.monotonic() < deadline:
            try:
                last = read_report()
                if last.get('error'):
                    raise RuntimeError(last['error'])
                if predicate(last):
                    if last.get('trace_truncated'):
                        raise AssertionError(f'{name}: input trace truncated at {len(last.get("input_frames", []))} frames; use a shorter --touch-span-s')
                    (out / f'{name}.json').write_text(json.dumps(last, indent=2) + '\n')
                    return last
            except (subprocess.CalledProcessError, json.JSONDecodeError):
                pass
            time.sleep(0.25)
        summary = {key: last.get(key) for key in ('error', 'frames', 'presented_frames', 'tick', 'focused', 'touch_events', 'action_samples', 'resumes')} if last else None
        raise TimeoutError(f'{name}: {summary}')

    def host_state():
        """`files/saves/mobile-host.json` (MH-07), or {} while it is missing or being replaced."""
        try:
            return json.loads(adb('shell', 'run-as', app, 'cat', 'files/saves/mobile-host.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return {}

    def prop(name):
        return adb('shell', 'getprop', name).strip()

    started = None  # the device clock, read before anything is installed: only logcat lines from here on are this run's
    try:
        started = int(adb('shell', 'date', '+%s').strip())
        report['device_model'] = prop('ro.product.model')
        report['manufacturer'] = prop('ro.product.manufacturer')
        report['android_release'] = prop('ro.build.version.release')
        report['sdk'] = int(prop('ro.build.version.sdk'))
        # Informational facts: recorded as null when the device does not offer them.
        try:
            report['page_size'] = int(adb('shell', 'getconf', 'PAGE_SIZE').strip())
        except (subprocess.CalledProcessError, ValueError):
            report['page_size'] = None
        if args.expect_page_size and report['page_size'] != args.expect_page_size:
            raise AssertionError(f"page size is {report['page_size']}, expected {args.expect_page_size}")
        gles = re.search(r'^GLES: (.+)$', adb('shell', 'dumpsys', 'SurfaceFlinger'), re.MULTILINE)
        report['gpu'] = gles.group(1).strip() if gles else None
        report['emulator'] = prop('ro.kernel.qemu') == '1'
        # A sleeping phone swallows input; wake it (a secure lock screen still needs the person).
        adb('shell', 'input', 'keyevent', 'KEYCODE_WAKEUP')
        adb('shell', 'wm', 'dismiss-keyguard')
        # While user 0 is still locked (a secure lock screen after boot) Android hides apps that are not direct-boot
        # aware, so `am start` fails with "Activity class ... does not exist", which looks like an APK defect (EI-089).
        try:
            user_state = adb('shell', 'am', 'get-started-user-state', '0').strip()
        except subprocess.CalledProcessError:
            user_state = None  # an Android release without the command: let the launch speak for itself
        if user_state == 'RUNNING_LOCKED':
            raise Blocked('developer action', f'{args.serial} is locked (user 0 is RUNNING_LOCKED): unlock it, then rerun. Nothing was installed')
        report['stage'] = 'install'
        # Each development export has its own signing key. Reset only this
        # dedicated fixture so reruns also work across differently signed APKs.
        if ('package:' + app) in adb('shell', 'pm', 'list', 'packages', app).splitlines():
            adb('uninstall', app)
        adb('install', out / 'export/game.apk')
        # This app ID belongs to the dedicated proof fixture. Never clear saves
        # for arbitrary user applications as a side effect of verification.
        adb('shell', 'pm', 'clear', app)
        report['stage'] = 'initial'
        activity = launcher.component(args.adb, args.serial, app)  # EngineActivity on the template route, NativeActivity on the development APK
        adb('shell', 'am', 'start', '-n', activity)
        initial = wait_report(lambda r: (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'initial')
        report['stage'] = 'touched'
        scale = initial['viewport']['scale']
        windows = adb('shell', 'dumpsys', 'window', 'windows')
        section = windows.split(activity + '}:', 1)[1].split('\n  Window #', 1)[0]
        frame = re.search(r'Frames:.*? frame=\[(-?\d+),(-?\d+)\]', section)
        if frame is None:
            raise AssertionError('Cannot locate the actual app surface origin')
        left, top = map(int, frame.groups())
        report['surface_origin'] = [left, top]
        # The UI lays out inside the content rectangle (surface pixels), not the whole surface: on the Gradle route
        # the host reports the system-bar and cutout insets of the edge-to-edge window (EI-627).
        rect = initial['viewport']['content_rect']
        report['content_origin'] = rect[:2]
        x, y = round(95 * scale + left + rect[0]), round(200 * scale + top + rect[1])
        if args.touch_span_s <= 1:
            adb('shell', 'input', 'swipe', x, y, x, y, round(args.touch_span_s * 1000))
        else:
            end = time.monotonic() + args.touch_span_s
            while time.monotonic() < end:
                tapped = time.monotonic()
                adb('shell', 'input', 'tap', x, y)
                time.sleep(max(0.0, TAP_PERIOD_S - (time.monotonic() - tapped)))
        moved = wait_report(lambda r: r.get('action_samples', 0) > 0 and r.get('touch_events', 0) >= 2, 'touched')
        (out / 'android.png').write_bytes(adb('exec-out', 'screencap', '-p', binary=True))
        report['stage'] = 'background'
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        background = wait_report(lambda r: not r.get('focused') and r.get('effective_state') == 'background', 'background')
        background_exact = host_state().get('generations', {}).get('exact', 0)
        time.sleep(1)
        background_advance = read_report()['tick'] - background['tick']
        if background_advance != 0:
            raise AssertionError('Background advanced simulation')
        report['stage'] = 'resumed'
        adb('shell', 'am', 'start', '-n', activity)
        resumed = wait_report(lambda r: r.get('resumes', 0) > initial['resumes'] and (r.get('presented_frames') or 0) >= 1 and r.get('focused') and r['tick'] > background['tick'], 'resumed')
        if resumed['action_samples'] != background['action_samples']:
            raise AssertionError('Held touch survived suspension')
        report['stage'] = 'saved'
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        saved = wait_report(lambda r: not r.get('focused') and r.get('effective_state') == 'background' and r['tick'] >= resumed['tick'], 'saved')
        report['stage'] = 'relaunched'
        # The exit save is asynchronous (MH-07): wait up to 10 s for it to land before the kill (Fable M7).
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            state = host_state()
            if state.get('last_exit') == 'background_saved' and state.get('generations', {}).get('exact', 0) > background_exact:
                break
            time.sleep(0.25)
        else:
            raise TimeoutError(f'saved: the exit save did not land within 10 s: {host_state()}')
        adb('shell', 'am', 'force-stop', app)
        adb('shell', 'am', 'start', '-n', activity)
        relaunched = wait_report(lambda r: r.get('loaded_save') and (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'relaunched')
        if relaunched['restored_checkpoint_hash'] != saved['checkpoint_hash']:
            raise AssertionError('Relaunch did not restore the exact saved checkpoint')
        faulted = presentation_fault_problems({'initial': initial, 'touched': moved, 'background': background, 'resumed': resumed, 'saved': saved, 'relaunched': relaunched})
        if faulted:
            raise AssertionError('presentation faults in a clean run: ' + '; '.join(faulted))
        report.update(passed=True, trace_frames=len(background['input_frames']), background_advance_ticks=background_advance, restore_exact=True, faults=0, initial_tick=initial['tick'], background_tick=background['tick'], resumed_tick=resumed['tick'], saved_tick=saved['tick'], restored_checkpoint_hash=relaunched['restored_checkpoint_hash'], touch_events=moved['touch_events'], action_samples=moved['action_samples'])
    except BaseException as error:
        report['error'] = explain(error)
        kind = blocked_kind(error)
        if kind:
            report['blocked'] = kind
            report['error'] += f' (BLOCKED: {kind})'
        raise
    finally:
        problems, crash_problem = [], None  # problems: whatever the cleanup could not do or read back
        try:
            adb('shell', 'am', 'force-stop', app)
            if started is not None:
                # Only this run's lines: the log buffer is shared with earlier runs of the fixture on the same device, so it
                # is never cleared (`logcat -c`) and never cut to a line count (`-t`), which would drop a crash of a long run.
                logcat = adb('logcat', '-d', '-T', f'{started}.000')
                (out / 'logcat.txt').write_text(logcat)
                report['crashes'] = count_crashes(logcat, app)
                if report['crashes']:
                    crash_problem = f"{report['crashes']} crash or ANR marker(s) for {app} in logcat.txt"
        except (subprocess.SubprocessError, OSError) as error:
            problems.append(f'cleanup failed: {explain(error)}')
            kind = blocked_kind(error)
            if kind:
                report.setdefault('blocked', kind)
                problems[-1] += f' (BLOCKED: {kind})'
        report['storage'] = finish_proof(out)
        if 'cleanup_failed' in report['storage']:
            problems.append('cleanup failed: ' + report['storage']['cleanup_failed'])
        failure = None
        found = problems + ([crash_problem] if crash_problem else [])
        if report['passed'] and found:
            # A run whose cleanup failed or whose app crashed has not passed.
            report.update(passed=False, error='; '.join(found))
            failure = RuntimeError(report['error'])
        elif problems:
            report['cleanup_error'] = '; '.join(problems)  # the run's own error stays the first one
        text = json.dumps(report, indent=2) + '\n'
        (out / 'report.json').write_text(text)
        (out / 'mobile-report.json').write_text(text)  # the name this script used before report.json
        if failure:
            raise failure


if __name__ == '__main__':
    main()
