#!/usr/bin/env python3
"""Tap the world on an Android device (U2, MH-05), and assert a recorded world tap.

Android run: `--output NEW_DIR --export EXPORT_DIR --adb ADB --serial S --app-id ID --point-pt X,Y [--hold-ms N]`
installs `EXPORT_DIR/game.apk` (an export of the `prepare-world-tap-fixture.py` project, so the Player
has pointer bindings), waits for a presented, focused report (`initial.json`, `before.png`), holds one
finger at the surface point X,Y (points from the surface origin, like check-mobile-player.py's 95,200)
for N ms with `input swipe`, and writes `during.png` mid-press, then `touched.json` and `after.png`.
It then backgrounds (`background.json`), resumes (`resumed.json`), saves again (`saved.json`) and
relaunches after `force-stop` (`relaunched.json`). It copies the export's `resources/` to
`NEW_DIR/export/resources/`, so `node scripts/check-mobile-replay.mjs NEW_DIR web/pkg` runs unchanged.
Touches only the allowlisted fixture app id; does not start or stop an emulator.

Report mode: `--assert-world-tap TOUCHED.json --initial INITIAL.json` (the Android run, the iOS run and
the embed tape all write these) asserts, from the recorded input frames and the Player's state, that
  1. some frame holds the primary button (`dash`) with a pointer ray (a nonzero `move_x` or `move_z`);
  2. no frame holds the button without a ray;
  3. the Player's x translation moved the way the held pointer pushed it (the sign of its mean `move_x`).
`--assert-released BACKGROUND.json RESUMED.json` asserts that a world finger held into INACTIVE (L4) left
no button 0 or ray in the frames the host ticked after resuming.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / 'mobile'))
from build_storage import finish_proof  # noqa: E402
from fixture_ids import resolve  # noqa: E402

PLAYER = 'a0000000-0000-4000-8000-00000000000c'

spec = importlib.util.spec_from_file_location('check_mobile_player', HERE / 'check-mobile-player.py')
player = importlib.util.module_from_spec(spec)
spec.loader.exec_module(player)


def player_x(report):
    for entity in report['state']['snapshot']['entities']:
        if entity['id'] == PLAYER:
            return entity['translation'][0]
    raise AssertionError('The report has no Player')


def assert_world_tap(touched, initial):
    frames = touched['input_frames']
    if touched.get('trace_truncated'):
        raise AssertionError('Input trace truncated')

    def pointing(frame):
        return frame['actions'].get('move_x', 0) != 0 or frame['actions'].get('move_z', 0) != 0

    down = [f for f in frames if f['actions'].get('dash', 0) == 1]
    held = [f for f in down if pointing(f)]
    if not held:
        raise AssertionError('No input frame holds the primary button with a pointer ray')
    print(f'world pointer: {len(held)} frames hold button 0 with a ray')
    blind = len(down) - len(held)
    if blind:
        raise AssertionError(f'{blind} frames hold button 0 without a pointer ray')
    print('world pointer: no frame holds button 0 without a ray')
    side = sum(f['actions'].get('move_x', 0) for f in held) / len(held)
    moved = player_x(touched) - player_x(initial)
    if side == 0 or moved * side <= 0:
        raise AssertionError(f'Player x moved {moved:+.4f} while the pointer pushed {side:+.4f}')
    print(f'world pointer: Player x {player_x(initial):+.4f} -> {player_x(touched):+.4f} (pointer {side:+.4f})')


def assert_released(background, resumed):
    later = resumed['input_frames'][len(background['input_frames']):]
    if not later:
        raise AssertionError('The host did not tick after resuming')
    held = [f for f in later if f['actions'].get('dash', 0) != 0 or f['actions'].get('move_x', 0) != 0 or f['actions'].get('move_z', 0) != 0]
    if held:
        raise AssertionError(f'{len(held)} of {len(later)} frames after resuming still hold the released world finger')
    print(f'world pointer: released by the lifecycle, {len(later)} idle frames after resuming')


def run(args):
    app = resolve(args.app_id)  # refuses any id that is not an allowlisted fixture
    out = args.output.resolve()
    export = args.export.resolve()
    manifest = json.loads((export / 'export-manifest.json').read_text())
    if manifest['package_kind'] not in ('android_player', 'android_apk') or manifest['app_id'] != app:
        raise ValueError(f'Expected the dedicated {app} Android export')
    point = [float(v) for v in args.point_pt.split(',')]
    if len(point) != 2 or not 0 < args.hold_ms <= 10000:
        raise ValueError('--point-pt is X,Y and --hold-ms is above 0 and at most 10000')
    out.mkdir(parents=True, exist_ok=True)
    shutil.copytree(export / 'resources', out / 'export/resources', dirs_exist_ok=True)
    shutil.copy2(export / 'export-manifest.json', out / 'export/export-manifest.json')
    report = {'passed': False, 'device': args.serial, 'app_id': app, 'point_pt': point, 'hold_ms': args.hold_ms,
              'stage': 'preflight', 'scope': 'Android world tap through the shared mobile host; no physical GPU claim'}

    def adb(*parts, binary=False):
        return subprocess.check_output([str(args.adb), '-s', args.serial, *map(str, parts)], stderr=subprocess.PIPE, timeout=90,
                                       text=not binary, errors=None if binary else 'replace')

    def read_report():
        return json.loads(adb('shell', 'run-as', app, 'cat', 'files/mobile-report.json'))

    def wait_report(predicate, name):
        deadline = time.monotonic() + player.WAIT_S
        last = None
        while time.monotonic() < deadline:
            try:
                last = read_report()
                if last.get('error'):
                    raise RuntimeError(last['error'])
                if predicate(last):
                    if last.get('trace_truncated'):
                        raise AssertionError(f'{name}: input trace truncated at {len(last.get("input_frames", []))} frames')
                    (out / f'{name}.json').write_text(json.dumps(last, indent=2) + '\n')
                    return last
            except (subprocess.CalledProcessError, json.JSONDecodeError):
                pass
            time.sleep(0.25)
        raise TimeoutError(f'{name}: {last and {k: last.get(k) for k in ("error", "presented_frames", "tick", "focused", "touch_events")}}')

    def launch():
        adb('shell', 'am', 'start', '-n', player.launcher.component(args.adb, args.serial, app))

    started = None
    try:
        started = int(adb('shell', 'date', '+%s').strip())
        adb('shell', 'input', 'keyevent', 'KEYCODE_WAKEUP')
        adb('shell', 'wm', 'dismiss-keyguard')
        if adb('shell', 'am', 'get-started-user-state', '0').strip() == 'RUNNING_LOCKED':
            raise player.Blocked('developer action', f'{args.serial} is locked: unlock it, then rerun. Nothing was installed')
        report['stage'] = 'install'
        if ('package:' + app) in adb('shell', 'pm', 'list', 'packages', app).splitlines():
            adb('uninstall', app)
        adb('install', export / 'game.apk')
        adb('shell', 'pm', 'clear', app)
        report['stage'] = 'initial'
        launch()
        initial = wait_report(lambda r: (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'initial')
        (out / 'before.png').write_bytes(adb('exec-out', 'screencap', '-p', binary=True))
        report['stage'] = 'touched'
        windows = adb('shell', 'dumpsys', 'window', 'windows')
        section = windows.split(player.launcher.component(args.adb, args.serial, app) + '}:', 1)[1].split('\n  Window #', 1)[0]
        frame = re.search(r'Frames:.*? frame=\[(-?\d+),(-?\d+)\]', section)
        if frame is None:
            raise AssertionError('Cannot locate the actual app surface origin')
        left, top = map(int, frame.groups())
        scale = initial['viewport']['scale']
        x, y = round(point[0] * scale + left), round(point[1] * scale + top)
        report['touch_px'] = [x, y]
        press = subprocess.Popen([str(args.adb), '-s', args.serial, 'shell', 'input', 'swipe', str(x), str(y), str(x), str(y), str(args.hold_ms)])
        try:
            time.sleep(args.hold_ms / 2000)
            (out / 'during.png').write_bytes(adb('exec-out', 'screencap', '-p', binary=True))
        finally:
            press.wait(timeout=args.hold_ms / 1000 + 30)
        touched = wait_report(lambda r: r.get('touch_events', 0) >= initial.get('touch_events', 0) + 2 and r['tick'] > initial['tick'], 'touched')
        (out / 'after.png').write_bytes(adb('exec-out', 'screencap', '-p', binary=True))
        assert_world_tap(touched, initial)
        report['stage'] = 'background'
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        background = wait_report(lambda r: not r.get('focused') and r.get('renderer') is None, 'background')
        report['stage'] = 'resumed'
        launch()
        resumed = wait_report(lambda r: r.get('resumes', 0) > initial['resumes'] and (r.get('presented_frames') or 0) >= 1 and r.get('focused') and r['tick'] > background['tick'], 'resumed')
        report['stage'] = 'saved'
        adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        saved = wait_report(lambda r: not r.get('focused') and r.get('renderer') is None and r['tick'] >= resumed['tick'], 'saved')
        report['stage'] = 'relaunched'
        adb('shell', 'am', 'force-stop', app)
        launch()
        relaunched = wait_report(lambda r: r.get('loaded_save') and (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'relaunched')
        if relaunched['restored_checkpoint_hash'] != saved['checkpoint_hash']:
            raise AssertionError('Relaunch did not restore the exact saved checkpoint')
        report.update(passed=True, player_x=[player_x(initial), player_x(touched)], touch_events=touched['touch_events'],
                      restored_checkpoint_hash=relaunched['restored_checkpoint_hash'])
    except BaseException as error:
        report['error'] = player.explain(error)
        if isinstance(error, player.Blocked):
            report['blocked'] = error.kind
        raise
    finally:
        problems = []
        try:
            adb('shell', 'am', 'force-stop', app)
            if started is not None:
                logcat = adb('logcat', '-d', '-T', f'{started}.000')
                (out / 'logcat.txt').write_text(logcat)
                report['crashes'] = player.count_crashes(logcat, app)
                if report['crashes']:
                    problems.append(f"{report['crashes']} crash or ANR marker(s) for {app} in logcat.txt")
        except (subprocess.SubprocessError, OSError) as error:
            problems.append(f'cleanup failed: {player.explain(error)}')
        report['storage'] = finish_proof(out)
        if 'cleanup_failed' in report['storage']:
            problems.append('cleanup failed: ' + report['storage']['cleanup_failed'])
        failure = None
        if report['passed'] and problems:
            report.update(passed=False, error='; '.join(problems))
            failure = RuntimeError(report['error'])
        (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        if failure:
            raise failure


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--assert-world-tap', type=Path, metavar='TOUCHED.json')
    parser.add_argument('--initial', type=Path, metavar='INITIAL.json')
    parser.add_argument('--assert-released', type=Path, nargs=2, metavar=('BACKGROUND.json', 'RESUMED.json'))
    parser.add_argument('--output', type=Path)
    parser.add_argument('--export', type=Path)
    parser.add_argument('--adb', type=Path)
    parser.add_argument('--serial')
    parser.add_argument('--app-id', default='com.engine.mobilefixture')
    parser.add_argument('--point-pt', default='280,420', help='X,Y in points from the surface origin')
    parser.add_argument('--hold-ms', type=int, default=1500)
    args = parser.parse_args()
    if args.assert_released:
        assert_released(*(json.loads(path.read_text()) for path in args.assert_released))
        return
    if args.assert_world_tap:
        if args.initial is None:
            parser.error('--assert-world-tap needs --initial')
        assert_world_tap(json.loads(args.assert_world_tap.read_text()), json.loads(args.initial.read_text()))
        return
    if not (args.output and args.export and args.adb and args.serial):
        parser.error('an Android run needs --output, --export, --adb and --serial')
    run(args)


if __name__ == '__main__':
    main()
