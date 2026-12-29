#!/usr/bin/env python3
"""Exercise the dedicated iOS fixture on a physical iPhone through devicectl (SPK-1; scope: lifecycle, input and save).

  check-ios-device.py --output OUT --device UDID [--app-id ID] [--signed-app APP] [--touch assisted|xctest]

OUT/export is a `--ios-platform device` export of the fixture (export-manifest.json: package_kind ios_player,
platform device, app Game.app) and the signed app comes from `sign-ios-dev.py` (default OUT/signed/Game.app;
the Personal Team install needs U-03). Steps mirror check-mobile-player.py and write the same six reports
(initial, touched, background, resumed, saved, relaunched) plus report.json, so
`check-mobile-replay.mjs OUT web/pkg` works unchanged:

  devicectl install, process launch --terminate-existing, the app's Library/Application Support/engine/
  mobile-report.json read with `devicectl device copy from --domain-type appDataContainer`, background by
  launching com.apple.Preferences (if devicectl refuses, one instruction is printed and the script waits up
  to 90 s for focused: false), touch (`assisted`: you tap the left touch control twice; `xctest`: a signed
  UI-test runner you built does it, see --xctestrun), relaunch with `process terminate` then launch, and the
  exact restored checkpoint hash. report.json records `automation: scripted | assisted` per step.

It installs, clears (uninstalls) and terminates only the allowlisted fixture app id and only the process it
launched. No performance claim; the iPhone's confirmation of the Gate 0 rows belongs to SPK-6.

report.json always says how the run ended: `stage` is the last step started (preflight, install, initial,
touched, background, resumed, saved, relaunched) and, when the phone or its connection stopped the run (a locked
phone, a devicectl connection that is gone) rather than the app, `blocked` names the cause. A run whose cleanup
fails has not passed: `passed` is false and `error` says why. acceptance.py from-check reads both.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import time
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'mobile'))
from fixture_ids import resolve  # noqa: E402

REPORT_SOURCE = 'Library/Application Support/engine/mobile-report.json'
SETTINGS = 'com.apple.Preferences'
WAIT_S = 90
POLL_S = float(os.environ.get('ENGINE_DEVICE_POLL_S', '0.5'))  # tests shorten it


class DevicectlError(RuntimeError):
    """`xcrun devicectl` exited non-zero."""


def find_values(node, key):
    """Every value stored under `key` anywhere in a devicectl JSON document."""
    if isinstance(node, dict):
        for k, v in node.items():
            if k == key:
                yield v
            yield from find_values(v, key)
    elif isinstance(node, list):
        for item in node:
            yield from find_values(item, key)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--device', required=True, help='UDID, as listed by `xcrun devicectl list devices`')
    parser.add_argument('--app-id', default='com.engine.mobilefixture')
    parser.add_argument('--signed-app', type=Path, help='default: OUT/signed/Game.app')
    parser.add_argument('--touch', choices=('assisted', 'xctest'), default='assisted')
    parser.add_argument('--xctestrun', type=Path, help='--touch xctest: a developer-signed .xctestrun whose test activates the running app and presses the left control')
    args = parser.parse_args()
    app = resolve(args.app_id)
    out = args.output.resolve()
    udid = args.device
    signed = (args.signed_app or out / 'signed/Game.app').resolve()
    if args.touch == 'xctest' and not args.xctestrun:
        raise ValueError('--touch xctest needs --xctestrun, a runner the developer signed')
    manifest = json.loads((out / 'export/export-manifest.json').read_text())
    if (manifest['app_id'] != app or manifest['package_kind'] != 'ios_player'
            or manifest['platform'] != 'device' or manifest['app'] != 'Game.app'):
        raise ValueError(f'Expected the dedicated {app} iOS device export (package_kind ios_player, platform device, app Game.app)')
    bundle = out / 'export/Game.app'
    for item in manifest['payloads']:
        path = bundle / item['path']
        if not path.resolve().is_relative_to(bundle.resolve()):
            raise ValueError('Invalid package path')
        data = path.read_bytes()
        if len(data) != item['bytes'] or hashlib.sha256(data).hexdigest() != item['sha256']:
            raise ValueError('Package integrity mismatch: ' + item['path'])
    if plistlib.loads((signed / 'Info.plist').read_bytes())['CFBundleIdentifier'] != app:
        raise ValueError(f'{signed} is not a {app} app')
    if not (signed / 'embedded.mobileprovision').is_file():
        raise ValueError(f'{signed} has no embedded.mobileprovision; sign it with scripts/dev/sign-ios-dev.py')
    subprocess.run(['codesign', '--verify', '--strict', str(signed)], check=True, capture_output=True, timeout=60)
    report = {'passed': False, 'device': udid, 'app_id': app, 'steps': {}, 'crashes': 0, 'touch_mode': args.touch, 'emulator': False, 'stage': 'preflight',
              'scope': 'iOS device lifecycle, input and save behavior; no GPU, thermal or audible-output performance claim'}
    state = {'pid': None}

    def ctl(*parts, timeout=120):
        """Run `xcrun devicectl PARTS` and return the `result` of its JSON output."""
        with tempfile.TemporaryDirectory(prefix='devicectl-') as temp:
            target = Path(temp) / 'out.json'
            done = subprocess.run(['xcrun', 'devicectl', *map(str, parts), '--json-output', str(target)],
                                  capture_output=True, text=True, timeout=timeout)
            if done.returncode != 0:
                raise DevicectlError(f'devicectl {" ".join(map(str, parts[:3]))} exited {done.returncode}: {(done.stderr + done.stdout)[-1500:]}')
            return json.loads(target.read_text()).get('result', {}) if target.exists() else {}

    def device_lost():
        """True when devicectl cannot reach the phone any more: unplugged, tunnel down or not paired."""
        try:
            details = ctl('device', 'info', 'details', '--device', udid, timeout=60)
        except (DevicectlError, subprocess.SubprocessError, OSError):
            return True
        return any(state != 'connected' for state in find_values(details, 'tunnelState'))

    def blocked_kind(error):
        """Why the phone rather than the app stopped the run; None for a real failure."""
        if isinstance(error, DevicectlError) and re.search(r'unlocked|device is locked|\bLocked\b', str(error)):
            return 'developer action'  # unlock the phone and keep it awake
        if isinstance(error, (DevicectlError, subprocess.SubprocessError, TimeoutError, OSError)) and device_lost():
            return 'devicectl connection lost'
        return None

    def step(name, automation):
        report['steps'][name] = {'automation': automation}

    def launch(bundle_id, *flags):
        result = ctl('device', 'process', 'launch', '--device', udid, *flags, bundle_id)
        pids = [p for p in find_values(result, 'processIdentifier') if isinstance(p, int)]
        if bundle_id == app and pids:
            state['pid'] = pids[0]

    def alive():
        """True/False when the launched process is (not) running; None when devicectl cannot say."""
        if state['pid'] is None:
            return None
        try:
            result = ctl('device', 'info', 'processes', '--device', udid, '--filter', f"processIdentifier == {state['pid']}")
        except (RuntimeError, subprocess.SubprocessError):
            return None
        return state['pid'] in [p for p in find_values(result, 'processIdentifier')]

    def read_report():
        with tempfile.TemporaryDirectory(prefix='ios-report-') as temp:
            target = Path(temp) / 'mobile-report.json'
            ctl('device', 'copy', 'from', '--device', udid, '--domain-type', 'appDataContainer', '--domain-identifier', app,
                '--source', REPORT_SOURCE, '--destination', target, timeout=60)
            return json.loads(target.read_text())

    def wait_report(predicate, name):
        deadline = time.monotonic() + WAIT_S
        last = trouble = None
        while time.monotonic() < deadline:
            try:
                last = read_report()
            except (RuntimeError, json.JSONDecodeError, subprocess.SubprocessError) as error:
                trouble = str(error)[-300:]
            else:
                if last.get('error'):
                    raise RuntimeError(last['error'])
                if predicate(last):
                    if last.get('trace_truncated'):
                        raise AssertionError(f'{name}: input trace truncated at {len(last.get("input_frames", []))} frames')
                    (out / f'{name}.json').write_text(json.dumps(last, indent=2) + '\n')
                    return last
            time.sleep(POLL_S)
        summary = {key: last.get(key) for key in ('error', 'frames', 'presented_frames', 'tick', 'focused', 'touch_events', 'action_samples', 'resumes')} if last else {'devicectl': trouble}
        if alive() is False:
            report['crashes'] += 1
            raise TimeoutError(f'{name}: the app process {state["pid"]} is gone (crash or jetsam kill; check the device crash logs): {summary}')
        raise TimeoutError(f'{name}: {summary}')

    def background(name):
        try:
            launch(SETTINGS)
            step(name, 'scripted')
        except RuntimeError as refused:
            print(f'devicectl cannot open Settings ({str(refused)[:120]}). On the iPhone: press Home or swipe up to leave the app; waiting up to {WAIT_S} s.', flush=True)
            step(name, 'assisted')
        return wait_report(lambda r: r.get('focused') is False and r.get('effective_state') == 'background', name)

    try:
        details = ctl('device', 'info', 'details', '--device', udid)
        hardware = next(iter(find_values(details, 'hardwareProperties')), {}) or {}
        properties = next(iter(find_values(details, 'deviceProperties')), {}) or {}
        report['device_model'] = hardware.get('marketingName') or hardware.get('productType') or 'unknown'
        report['manufacturer'] = 'Apple'
        report['os'] = properties.get('osVersionNumber') or 'unknown'
        report['page_size'] = 16384  # every arm64 iPhone since the A9 uses 16 KB pages; devicectl does not report it
        report['stage'] = 'install'
        if app in find_values(ctl('device', 'info', 'apps', '--device', udid, '--bundle-id', app), 'bundleIdentifier'):
            ctl('device', 'uninstall', 'app', '--device', udid, app)  # clears this fixture's old saves
        ctl('device', 'install', 'app', '--device', udid, signed)
        step('install', 'scripted')
        report['stage'] = 'initial'
        launch(app, '--terminate-existing')
        step('launch', 'scripted')
        initial = wait_report(lambda r: (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'initial')
        report['gpu'] = (initial.get('renderer') or {}).get('adapter')

        def touched_when(r):
            return r.get('action_samples', 0) > 0 and r.get('touch_events', 0) >= 2

        report['stage'] = 'touched'
        if args.touch == 'xctest':
            subprocess.run(['xcodebuild', 'test-without-building', '-xctestrun', str(args.xctestrun), '-destination', 'id=' + udid,
                            '-parallel-testing-enabled', 'NO'], check=True, capture_output=True, timeout=240)
            step('touched', 'scripted')
        else:
            print('On the iPhone, tap the left touch control twice (the blue "Move right" button), then wait.', flush=True)
            step('touched', 'assisted')
        moved = wait_report(touched_when, 'touched')
        report['stage'] = 'background'
        background_report = background('background')
        time.sleep(1)
        advance = read_report()['tick'] - background_report['tick']
        if advance != 0:
            raise AssertionError('Background advanced simulation')
        report['stage'] = 'resumed'
        launch(app)  # brings the running app back to the foreground
        step('resumed', 'scripted')
        resumed = wait_report(lambda r: r.get('resumes', 0) > initial['resumes'] and (r.get('presented_frames') or 0) >= 1 and r.get('focused') and r['tick'] > background_report['tick'], 'resumed')
        if resumed['action_samples'] != background_report['action_samples']:
            raise AssertionError('Held touch survived suspension')
        report['stage'] = 'saved'
        saved = background('saved')
        if alive() is False:
            report['crashes'] += 1
            raise AssertionError('The app process exited while backgrounded')
        report['stage'] = 'relaunched'
        ctl('device', 'process', 'terminate', '--device', udid, '--pid', state['pid'])
        step('relaunched', 'scripted')
        launch(app)
        relaunched = wait_report(lambda r: r.get('loaded_save') and (r.get('presented_frames') or 0) >= 1 and r.get('focused'), 'relaunched')
        if relaunched['restored_checkpoint_hash'] != saved['checkpoint_hash']:
            raise AssertionError('Relaunch did not restore the exact saved checkpoint')
        report.update(passed=True, faults=0, restore_exact=True, background_advance_ticks=advance, trace_frames=len(background_report['input_frames']),
                      initial_tick=initial['tick'], background_tick=background_report['tick'], resumed_tick=resumed['tick'], saved_tick=saved['tick'],
                      restored_checkpoint_hash=relaunched['restored_checkpoint_hash'], touch_events=moved['touch_events'], action_samples=moved['action_samples'])
    except BaseException as error:
        report['error'] = str(error)
        kind = blocked_kind(error)
        if kind:
            report['blocked'] = kind
            report['error'] += f' (BLOCKED: {kind})'
        raise
    finally:
        problems = []  # whatever the cleanup could not do; any of it fails a run that had passed
        if state['pid'] is not None:
            try:
                ctl('device', 'process', 'terminate', '--device', udid, '--pid', state['pid'])
            except (DevicectlError, subprocess.SubprocessError, OSError) as error:
                if device_lost():  # otherwise the process is already gone
                    problems.append(f'cleanup failed: could not terminate the app (BLOCKED: devicectl connection lost): {str(error)[-300:]}')
                    report.setdefault('blocked', 'devicectl connection lost')
        report['storage'] = finish_proof(out)
        if 'cleanup_failed' in report['storage']:
            problems.append('cleanup failed: ' + report['storage']['cleanup_failed'])
        failure = None
        if problems and report['passed']:
            report.update(passed=False, error='; '.join(problems))  # a run whose cleanup failed has not passed
            failure = RuntimeError(report['error'])
        elif problems:
            report['cleanup_error'] = '; '.join(problems)  # the run's own error stays the first one
        (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        if failure:
            raise failure


if __name__ == '__main__':
    main()
