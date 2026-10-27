#!/usr/bin/env python3
"""Exercise an already exported development APK on an explicitly selected Android device.

Uses real Android input events, then verifies background freeze, surface
recreation and saved relaunch. Does not install SDKs, create games or claim
physical GPU/audio performance from an emulator. Output owns reports only.

Works on an emulator and, unchanged, on a physical phone's adb serial (USB or Wi-Fi
debugging): it records the device facts, wakes the screen and touches only the
allowlisted fixture app id. `--touch-span-s S` with S above 1 taps every 0.5 s for S
seconds before backgrounding (S = 60 gives a trace of about 3,600 input frames); the
run fails if any recorded input trace is truncated.
"""
import argparse
import json
import re
from pathlib import Path
import subprocess
import sys
import time
from build_storage import finish_proof

sys.path.insert(0, str(Path(__file__).resolve().parent / 'mobile'))
from fixture_ids import resolve  # noqa: E402

TAP_PERIOD_S = 0.5


def count_crashes(logcat, app):
    """Crash and ANR markers that name this app's process in a logcat dump."""
    pattern = re.compile(r'(Process: |ANR in |>>> )' + re.escape(app) + r'|Fatal signal .*\(' + re.escape(app) + r'\)')
    return sum(1 for line in logcat.splitlines() if pattern.search(line))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    parser.add_argument('--app-id', default='com.engine.mobilefixture')
    parser.add_argument('--touch-span-s', type=float, default=1.0)
    args = parser.parse_args()
    if not 0 < args.touch_span_s <= 300:
        raise ValueError('--touch-span-s must be above 0 and at most 300')
    app = resolve(args.app_id)  # refuses any id that is not an allowlisted fixture
    out = args.output.resolve()
    manifest = json.loads((out / 'export/export-manifest.json').read_text())
    if manifest['package_kind'] != 'android_player':
        raise ValueError('Expected an Android export')
    if manifest['app_id'] != app:
        raise ValueError(f'Acceptance requires the dedicated {app} app ID, not {manifest["app_id"]}')
    report = {'passed': False, 'device': args.serial, 'app_id': app, 'touch_span_s': args.touch_span_s, 'scope': 'Android lifecycle, input and save behavior; no physical GPU or audible-output performance claim'}

    def adb(*parts, binary=False):
        return subprocess.check_output([str(args.adb), '-s', args.serial, *map(str, parts)], timeout=90, text=not binary, errors=None if binary else 'replace')

    def read_report():
        return json.loads(adb('shell', 'run-as', app, 'cat', 'files/mobile-report.json'))

    def wait_report(predicate, name):
        deadline = time.monotonic() + 90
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

    def prop(name):
        return adb('shell', 'getprop', name).strip()

    try:
        report['device_model'] = prop('ro.product.model')
        report['manufacturer'] = prop('ro.product.manufacturer')
        report['android_release'] = prop('ro.build.version.release')
        report['sdk'] = int(prop('ro.build.version.sdk'))
        # Informational facts: recorded as null when the device does not offer them.
        try:
            report['page_size'] = int(adb('shell', 'getconf', 'PAGE_SIZE').strip())
        except (subprocess.CalledProcessError, ValueError):
            report['page_size'] = None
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
            raise RuntimeError(f'{args.serial} is locked (user 0 is RUNNING_LOCKED): unlock it, then rerun. Nothing was installed (BLOCKED: developer action)')
        # Each development export has its own signing key. Reset only this
        # dedicated fixture so reruns also work across differently signed APKs.
        if ('package:' + app) in adb('shell', 'pm', 'list', 'packages', app).splitlines():
            adb('uninstall', app)
        adb('install', out / 'export/game.apk')
        # This app ID belongs to the dedicated proof fixture. Never clear saves
        # for arbitrary user applications as a side effect of verification.
        adb('shell', 'pm', 'clear', app)
        adb('shell', 'am', 'start', '-n', app + '/android.app.NativeActivity')
        initial = wait_report(lambda r: (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'initial')
        scale = initial['viewport']['scale']
        windows = adb('shell', 'dumpsys', 'window', 'windows')
        section = windows.split(app + '/android.app.NativeActivity}:', 1)[1].split('\n  Window #', 1)[0]
        frame = re.search(r'Frames:.*? frame=\[(-?\d+),(-?\d+)\]', section)
        if frame is None:
            raise AssertionError('Cannot locate the actual app surface origin')
        left, top = map(int, frame.groups())
        report['surface_origin'] = [left, top]
        x, y = round(95 * scale + left), round(200 * scale + top)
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
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        background = wait_report(lambda r: not r.get('focused') and r.get('renderer') is None, 'background')
        time.sleep(1)
        background_advance = read_report()['tick'] - background['tick']
        if background_advance != 0:
            raise AssertionError('Background advanced simulation')
        adb('shell', 'am', 'start', '-n', app + '/android.app.NativeActivity')
        resumed = wait_report(lambda r: r.get('resumes', 0) > initial['resumes'] and (r.get('presented_frames') or 0) >= 1 and r.get('focused') and r['tick'] > background['tick'], 'resumed')
        if resumed['action_samples'] != background['action_samples']:
            raise AssertionError('Held touch survived suspension')
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        saved = wait_report(lambda r: not r.get('focused') and r.get('renderer') is None and r['tick'] >= resumed['tick'], 'saved')
        adb('shell', 'am', 'force-stop', app)
        adb('shell', 'am', 'start', '-n', app + '/android.app.NativeActivity')
        relaunched = wait_report(lambda r: r.get('loaded_save') and (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'relaunched')
        if relaunched['restored_checkpoint_hash'] != saved['checkpoint_hash']:
            raise AssertionError('Relaunch did not restore the exact saved checkpoint')
        report.update(passed=True, trace_frames=len(background['input_frames']), background_advance_ticks=background_advance, restore_exact=True, faults=0, initial_tick=initial['tick'], background_tick=background['tick'], resumed_tick=resumed['tick'], saved_tick=saved['tick'], restored_checkpoint_hash=relaunched['restored_checkpoint_hash'], touch_events=moved['touch_events'], action_samples=moved['action_samples'])
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        crashed = False
        try:
            adb('shell', 'am', 'force-stop', app)
            logcat = adb('logcat', '-d', '-t', '2000')
            (out / 'logcat.txt').write_text(logcat)
            report['crashes'] = count_crashes(logcat, app)
            if report['crashes'] and report['passed']:
                report['passed'] = False
                report['error'] = f"{report['crashes']} crash or ANR marker(s) for {app} in logcat.txt"
                crashed = True
        finally:
            report['storage'] = finish_proof(out)
            text = json.dumps(report, indent=2) + '\n'
            (out / 'report.json').write_text(text)
            (out / 'mobile-report.json').write_text(text)  # the name this script used before report.json
            if 'cleanup_failed' in report['storage']:
                raise RuntimeError(report['storage']['cleanup_failed'])
        if crashed:
            raise RuntimeError(report['error'])


if __name__ == '__main__':
    main()
