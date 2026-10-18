#!/usr/bin/env python3
"""Exercise an already exported development APK on an explicitly selected Android device.

Uses real Android input events, then verifies background freeze, surface
recreation and saved relaunch. Does not install SDKs, create games or claim
physical GPU/audio performance from an emulator. Output owns reports only.
"""
import argparse
import json
import re
from pathlib import Path
import subprocess
import time
from build_storage import finish_proof


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    manifest = json.loads((out / 'export/export-manifest.json').read_text())
    app = manifest['app_id']
    if manifest['package_kind'] != 'android_player':
        raise ValueError('Expected an Android export')
    if app != 'com.engine.mobilefixture':
        raise ValueError('Acceptance requires the dedicated com.engine.mobilefixture app ID')
    report = {'passed': False, 'device': args.serial, 'scope': 'Android lifecycle, input and save behavior; no physical GPU or audible-output performance claim'}

    def adb(*parts, binary=False):
        return subprocess.check_output([str(args.adb), '-s', args.serial, *map(str, parts)], timeout=90, text=not binary)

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
                    (out / f'{name}.json').write_text(json.dumps(last, indent=2) + '\n')
                    return last
            except (subprocess.CalledProcessError, json.JSONDecodeError):
                pass
            time.sleep(0.25)
        summary = {key: last.get(key) for key in ('error', 'frames', 'presented_frames', 'tick', 'focused', 'touch_events', 'action_samples', 'resumes')} if last else None
        raise TimeoutError(f'{name}: {summary}')

    try:
        report['device_model'] = adb('shell', 'getprop', 'ro.product.model').strip()
        report['emulator'] = adb('shell', 'getprop', 'ro.kernel.qemu').strip() == '1'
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
        adb('shell', 'input', 'swipe', x, y, x, y, 1000)
        moved = wait_report(lambda r: r.get('action_samples', 0) > 0 and r.get('touch_events', 0) >= 2, 'touched')
        (out / 'android.png').write_bytes(adb('exec-out', 'screencap', '-p', binary=True))
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        background = wait_report(lambda r: not r.get('focused') and r.get('renderer') is None, 'background')
        time.sleep(1)
        if read_report()['tick'] != background['tick']:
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
        report.update(passed=True, initial_tick=initial['tick'], background_tick=background['tick'], resumed_tick=resumed['tick'], saved_tick=saved['tick'], restored_checkpoint_hash=relaunched['restored_checkpoint_hash'], touch_events=moved['touch_events'], action_samples=moved['action_samples'])
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        try:
            adb('shell', 'am', 'force-stop', app)
            (out / 'logcat.txt').write_text(adb('logcat', '-d', '-t', '2000'))
        finally:
            report['storage'] = finish_proof(out)
            (out / 'mobile-report.json').write_text(json.dumps(report, indent=2) + '\n')
            if 'cleanup_failed' in report['storage']:
                raise RuntimeError(report['storage']['cleanup_failed'])


if __name__ == '__main__':
    main()
