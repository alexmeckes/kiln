#!/usr/bin/env python3
"""iOS 27 canary: does the winit iOS host launch, take touch, suspend and restore on each installed Xcode? (SPK-1)

  ios-canary.py --output NEW --simulator UDID [--developer-dir DIR]...
                [--device UDID --identity SHA1 --profile FILE.mobileprovision]

For every developer directory (the current `xcode-select -p` first, then each --developer-dir, once per resolved
path; each runs with DEVELOPER_DIR set) it records `xcodebuild -version`, prepares the Arena fixture, exports it with
`--target ios --ios-platform simulator`, runs check-ios-player.py on the already booted Simulator and
reads (read-only) the Simulator log of the fixture's process for UIKit's UIScene-lifecycle messages. With --device it also exports
`--ios-platform device`, re-signs the app with the developer's chosen identity and profile
(sign-ios-dev.py) and runs check-ios-device.py on the iPhone (the Personal Team install needs U-03).

Layout of NEW (each run directory also keeps the exact export, logs and reports of its check):
  canary.json                          engine.ios-canary@1, the result below
  fixture/                             the prepared Arena fixture, shared by all runs
  xcode-<version>/simulator/           e.g. xcode-27.1/simulator: `check-mobile-replay.mjs NEW/xcode-27.1/simulator web/pkg`
  xcode-<version>/device/              only with --device

canary.json outcome, judged on the newest Xcode 27 run:
  winit_ok       the Simulator check passed (and the iPhone check, if one was run)
  winit_fails    the app was built with that Xcode and a check then failed: CONT-6 fires (PLAN section 14)
  inconclusive   anything earlier failed (missing Rust target or tool, export or signing error) or no Xcode 27 run

A winit_fails run also says why. `uiscene_launch_failure` is true when UIKit logged "Application failed to launch:
UIScene life cycle is required for apps built with this SDK" (iOS 27 with the Xcode 27 SDK; the app is then killed
with EXC_BREAKPOINT in _UIApplicationEvaluateRuntimeIssueForNoSceneLifecycleAdoption before it writes a report, so
the XCTest driver only sees a timeout). canary.json then has "cause": "uiscene_required", which rules out a driver
fault: the host itself is refused, and CONT-6 (a UIScene shell) is the fix.

Exit status 0 when the canary reached a conclusive answer: winit_ok, or winit_fails with a cause. 1 for inconclusive
and for a failed check with no cause (the gate then reads the logs). The answer itself is `outcome` in canary.json
and on the last line printed. Never boots, erases or shuts down a Simulator; installs only the allowlisted
fixture app. The Simulator and the iPhone are functional evidence: no performance claim.
"""
import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'mobile'))
from build_storage import finish_proof  # noqa: E402
from fixture_ids import resolve  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
# check-ios-player.py (unchanged) only accepts this id; --app-id (and a Personal Team replacement) applies to the device leg.
SIMULATOR_APP = 'com.engine.mobilefixture'
FORMAT = 'engine.ios-canary@1'
UISCENE = re.compile(r'UIScene[^\n]*(life ?cycle|required|assert|deprecat)', re.IGNORECASE)
# UIKit's own text when it kills an app that has no scene delegate (seen on iOS 27.0 with Xcode 27.1, UIApplication_RuntimeIssues.m).
UISCENE_LAUNCH_FAILURE = re.compile(r'Application failed to launch: UIScene life ?cycle is required', re.IGNORECASE)


def uiscene_warning(log_text):
    return bool(UISCENE.search(log_text))


def uiscene_launch_failure(log_text):
    return bool(UISCENE_LAUNCH_FAILURE.search(log_text))


def log_predicate(app_bundle):
    """The log filter for the fixture's process, named by the exported app's CFBundleExecutable (not the bundle name, `Game`)."""
    with (app_bundle / 'Info.plist').open('rb') as handle:
        return 'process == "%s"' % plistlib.load(handle)['CFBundleExecutable']


def newest_xcode_27(runs):
    newest = [r for r in runs if (r.get('xcode_major') or 0) >= 27]
    return max(newest, key=lambda r: r.get('xcode_version') or ()) if newest else None


def cause(runs):
    """Why the newest Xcode 27 run failed its check, when the logs name the host: 'uiscene_required', else None."""
    run = newest_xcode_27(runs)
    if run is None:
        return None
    failed = [r for r in [run['simulator']] + ([run['device']] if run.get('device') else []) if not r['passed']]
    return 'uiscene_required' if failed and all(r.get('uiscene_launch_failure') for r in failed) else None


def exit_status(outcome, why):
    """0 for a conclusive answer (winit_ok, or winit_fails with a cause); 1 when the gate has to read the logs."""
    return 0 if outcome == 'winit_ok' or (outcome == 'winit_fails' and why) else 1


def decide(runs):
    """winit_ok | winit_fails | inconclusive, judged on the newest Xcode 27 run (see the module docstring)."""
    run = newest_xcode_27(runs)
    if run is None:
        return 'inconclusive'
    results = [run['simulator']] + ([run['device']] if run.get('device') else [])
    if all(r['passed'] for r in results):
        return 'winit_ok'
    # A check that ran against a built app is evidence about the host; an earlier failure is not.
    return 'winit_fails' if any(not r['passed'] and r['stage'] == 'check' for r in results) else 'inconclusive'


def run_command(command, log, env, timeout, cwd=ROOT):
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open('w', encoding='utf-8') as handle:
        try:
            return subprocess.run([str(c) for c in command], cwd=cwd, env=env, stdout=handle, stderr=subprocess.STDOUT, timeout=timeout).returncode
        except subprocess.TimeoutExpired:
            handle.write(f'\ntimed out after {timeout} s\n')
            return 124


def tail(log, lines=6):
    try:
        return ' | '.join(log.read_text(errors='replace').strip().splitlines()[-lines:])[-600:]
    except OSError:
        return ''


def developer_directories(extra, selected):
    """The selected Xcode (`xcode-select -p`) first, then each extra --developer-dir; one entry per resolved directory."""
    seen, found = set(), []
    for directory in [selected, *extra]:
        key = str(Path(directory).resolve()) if directory else ''
        if key not in seen:
            seen.add(key)
            found.append(directory)
    return found


def xcodebuild_version(env):
    done = subprocess.run(['xcodebuild', '-version'], env=env, capture_output=True, text=True, timeout=60)
    match = re.search(r'Xcode (\d+(?:\.\d+)*)\s+Build version (\w+)', done.stdout)
    return (match.group(1), match.group(2)) if done.returncode == 0 and match else None


def rust_target_installed(triple):
    done = subprocess.run(['rustup', 'target', 'list', '--installed'], cwd=ROOT, capture_output=True, text=True, timeout=60)
    return triple in done.stdout.split()


def stage(passed, where, error=None, **extra):
    return dict({'passed': passed, 'stage': where, 'error': error, 'uiscene_warning': None}, **extra)


def export_fixture(engine, fixture, platform, app, output, env, log):
    return run_command([engine, 'export', '--project', fixture, '--scene', 'scenes/main.scene.json', '--web', ROOT / 'web',
                        '--target', 'ios', '--ios-platform', platform, '--backend', 'native', '--app-id', app,
                        '--app-name', 'Mobile Fixture', '--output', output], log, env, timeout=2400)


def blockers(triple):
    """Every missing install this leg needs, so one run reports them all."""
    missing = []
    if not rust_target_installed(triple):
        missing.append(f'BLOCKED I-1: rustup target {triple} is not installed')
    if not (ROOT / 'web/pkg/engine_web_bg.wasm').is_file():
        missing.append('BLOCKED I-3: web/pkg is not built (scripts/build-web.sh needs wasm-bindgen 0.2.129)')
    return '; '.join(missing)


def run_simulator(args, engine, fixture, app, run_dir, env):
    out = run_dir / 'simulator'
    missing = blockers('aarch64-apple-ios-sim')
    if missing:
        return stage(False, 'prerequisites', missing)
    if export_fixture(engine, fixture, 'simulator', SIMULATOR_APP, out / 'export', env, out / 'export.log'):
        return stage(False, 'export', 'engine export failed: ' + tail(out / 'export.log'))
    started = time.strftime('%Y-%m-%d %H:%M:%S')
    check = run_command([sys.executable, ROOT / 'scripts/browser/check-ios-player.py', '--output', out, '--simulator', args.simulator], out / 'check.log', env, timeout=1500)
    log = subprocess.run(['xcrun', 'simctl', 'spawn', args.simulator, 'log', 'show', '--start', started, '--style', 'compact',
                          '--predicate', log_predicate(out / 'export/Game.app')],
                         env=env, capture_output=True, text=True, timeout=120).stdout
    (out / 'simulator-log.txt').write_text('\n'.join(line for line in log.splitlines() if UISCENE.search(line))[:65536] + '\n')
    error = None
    if check:
        error = 'check-ios-player.py exited %d: %s' % (check, tail(out / 'check.log'))
        if uiscene_launch_failure(log):
            error = 'UIKit killed the app at launch: UIScene life cycle is required for apps built with this SDK (simulator-log.txt); ' + error
    result = stage(check == 0, 'check', error, logs=['check.log', 'ios-report.json', 'simulator-log.txt'])
    result['uiscene_warning'] = uiscene_warning(log)
    result['uiscene_launch_failure'] = uiscene_launch_failure(log)
    return result


def run_device(args, engine, fixture, app, run_dir, env):
    out = run_dir / 'device'
    missing = blockers('aarch64-apple-ios')
    if missing:
        return stage(False, 'prerequisites', missing)
    if export_fixture(engine, fixture, 'device', app, out / 'export', env, out / 'export.log'):
        return stage(False, 'export', 'engine export failed: ' + tail(out / 'export.log'))
    if run_command([sys.executable, ROOT / 'scripts/dev/sign-ios-dev.py', '--app', out / 'export/Game.app', '--identity', args.identity,
                    '--profile', args.profile, '--output', out / 'signed/Game.app', '--device', args.device], out / 'sign.log', env, timeout=300):
        return stage(False, 'sign', 'sign-ios-dev.py failed: ' + tail(out / 'sign.log'))
    check = run_command([sys.executable, ROOT / 'scripts/verify/check-ios-device.py', '--output', out, '--device', args.device, '--app-id', app], out / 'check.log', env, timeout=1500)
    return stage(check == 0, 'check', None if check == 0 else 'check-ios-device.py exited %d: %s' % (check, tail(out / 'check.log')), logs=['check.log', 'report.json'])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True, help='new directory for canary.json and the runs')
    parser.add_argument('--simulator', required=True, help='UDID of the developer\'s already booted Simulator')
    parser.add_argument('--developer-dir', action='append', default=[], help='an extra Xcode Developer directory, run in addition to the one `xcode-select -p` selects; repeatable')
    parser.add_argument('--device', help='iPhone UDID: also export, sign and run check-ios-device.py')
    parser.add_argument('--identity', help='SHA-1 of the development identity (U-03)')
    parser.add_argument('--profile', type=Path, help='the .mobileprovision (U-03)')
    parser.add_argument('--app-id', default='com.engine.mobilefixture', help='fixture id for the iPhone leg (the Simulator leg always uses com.engine.mobilefixture)')
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    args = parser.parse_args()
    if bool(args.device) != bool(args.identity and args.profile):
        parser.error('--device needs --identity and --profile (and the reverse)')
    app = resolve(args.app_id)  # the device leg's id; refuses anything that is not an allowlisted fixture
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    selected = subprocess.run(['xcode-select', '-p'], capture_output=True, text=True, timeout=30).stdout.strip()
    developer_dirs = developer_directories(args.developer_dir, selected)
    fixture = out / 'fixture'
    runs = []
    limitations = ['Simulator and iPhone runs are functional evidence: no performance, thermal or audio claim',
                   'a failed check is judged winit_fails when the build succeeded; "cause" names the reason when the Simulator log does, otherwise the gate reads the run logs to rule out the test driver']
    macos = subprocess.run(['sw_vers', '-productVersion'], capture_output=True, text=True, timeout=30).stdout.strip()
    try:
        for developer_dir in developer_dirs:
            env = dict(os.environ, DEVELOPER_DIR=developer_dir)
            version = xcodebuild_version(env) if developer_dir and Path(developer_dir).is_dir() else None
            if version is None:
                runs.append({'xcode': None, 'developer_dir': developer_dir, 'macos': macos,
                             'simulator': stage(False, 'prerequisites', f'no usable Xcode at {developer_dir or "xcode-select -p"}'), 'device': None})
                continue
            number = tuple(int(p) for p in version[0].split('.'))
            run = {'xcode': f'{version[0]} ({version[1]})', 'xcode_major': number[0], 'xcode_version': number, 'developer_dir': developer_dir, 'macos': macos}
            run_dir = out / f'xcode-{version[0]}'
            if run_dir.exists():
                raise ValueError(f'two developer directories are Xcode {version[0]}')
            if not args.engine.is_file():
                run['simulator'] = stage(False, 'prerequisites', f'BLOCKED: {args.engine} is not built (cargo build -p engine_cli --locked)')
            else:
                if not fixture.exists():
                    prepared = run_command([sys.executable, ROOT / 'scripts/dev/prepare-mobile-fixture.py', '--project', fixture], out / 'prepare.log', os.environ.copy(), timeout=300)
                    if prepared:
                        run['simulator'] = stage(False, 'prerequisites', 'prepare-mobile-fixture.py failed: ' + tail(out / 'prepare.log'))
                if 'simulator' not in run:
                    run['simulator'] = run_simulator(args, args.engine, fixture, app, run_dir, env)
            run['device'] = run_device(args, args.engine, fixture, app, run_dir, env) if args.device and run['simulator']['stage'] == 'check' else None
            if args.device and run['device'] is None:
                run['device'] = stage(False, 'prerequisites', 'not run: the Simulator check did not reach the app')
            runs.append(run)
    finally:
        if fixture.exists():
            finish_proof(fixture)
    if not any((r.get('xcode_major') or 0) == 26 for r in runs):
        limitations.append('no Xcode 26.x run (I-5: Xcode 26.x is not installed or was not selected with --developer-dir)')
    if not args.device:
        limitations.append('no iPhone run (needs U-03: the developer signs Xcode into their Apple ID, then --device/--identity/--profile)')
    outcome = decide(runs)
    why = cause(runs) if outcome == 'winit_fails' else None
    result = {'format': FORMAT, 'runs': [{k: v for k, v in r.items() if k not in ('xcode_major', 'xcode_version')} for r in runs],
              'outcome': outcome, 'cause': why, 'limitations': limitations}
    (out / 'canary.json').write_text(json.dumps(result, indent=2) + '\n')
    print(f'outcome: {outcome}{f" (cause: {why})" if why else ""} ({out / "canary.json"})')
    sys.exit(exit_status(outcome, why))


if __name__ == '__main__':
    main()
