#!/usr/bin/env python3
"""Verify the dedicated iOS fixture with XCTest touch and lifecycle input.

Requires Xcode and an already booted, explicitly selected Apple Silicon Simulator.
Never boots, erases or shuts down a user's Simulator. Resets only the dedicated
fixture and test runner. Retains evidence; always removes this run's DerivedData.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof

ROOT = Path(__file__).resolve().parents[2]
APP = 'com.engine.mobilefixture'
RUNNER = 'com.engine.mobilefixture.tests.xctrunner'
spec = importlib.util.spec_from_file_location('native_check', ROOT / 'scripts/browser/check-native-player.py')
native_check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native_check)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--simulator', required=True)
    parser.add_argument(
        '--tap-pt', metavar='X,Y',
        help='Press here (points from the surface origin) instead of the left control at 95,200, '
             'e.g. on the world of the prepare-world-tap-fixture.py project',
    )
    args = parser.parse_args()
    if args.tap_pt is not None:
        point = args.tap_pt.split(',')
        if len(point) != 2 or not all(0 <= float(v) <= 10000 for v in point):
            raise ValueError('--tap-pt is X,Y in points')
    out = args.output.resolve()
    manifest = json.loads((out / 'export/export-manifest.json').read_text())
    if (manifest['app_id'] != APP or manifest['package_kind'] != 'ios_player'
            or manifest['platform'] != 'simulator' or manifest['app'] != 'Game.app'):
        raise ValueError('Expected the dedicated iOS Simulator mobile fixture export')
    bundle = out / 'export/Game.app'
    for item in manifest['payloads']:
        path = bundle / item['path']
        if not path.resolve().is_relative_to(bundle.resolve()):
            raise ValueError('Invalid package path')
        data = path.read_bytes()
        if len(data) != item['bytes'] or hashlib.sha256(data).hexdigest() != item['sha256']:
            raise ValueError('Package integrity mismatch: ' + item['path'])
    if shutil.disk_usage(ROOT).free < 12 * 1024 ** 3:
        raise RuntimeError('At least 12 GiB free required before building the test driver')
    report = {
        'passed': False, 'simulator': args.simulator,
        'scope': 'Native iOS Metal presentation, XCTest touch, OS suspension/resume, save/relaunch and exact replay trace; not physical-phone performance',
    }
    scratch = ROOT / '.engine/scratch'
    scratch.mkdir(parents=True, exist_ok=True)
    derived = Path(tempfile.mkdtemp(prefix='ios-uitest-', dir=scratch))
    logs = Path(tempfile.mkdtemp(prefix='uitest-', dir=out))
    owns_apps = False

    def sim(*parts, check=True):
        result = subprocess.run(
            ['xcrun', 'simctl', *map(str, parts)], check=False,
            capture_output=True, text=True, timeout=60,
        )
        if check and result.returncode != 0:
            raise RuntimeError(f'simctl exited {result.returncode}: {(result.stderr + result.stdout)[-4000:]}')
        return result.stdout

    def read(name):
        value = json.loads((out / f'{name}.json').read_text())
        if value.get('error') or value['trace_truncated']:
            raise AssertionError(f'{name}: invalid or truncated runtime evidence')
        return value

    try:
        devices = json.loads(sim('list', 'devices', 'booted', '-j'))
        report['device'] = next(
            (d for group in devices['devices'].values() for d in group
             if d['udid'] == args.simulator and d['state'] == 'Booted'), None,
        )
        if report['device'] is None:
            raise ValueError('Selected Simulator must already be booted')
        owns_apps = True
        sim('uninstall', args.simulator, APP, check=False)
        sim('install', args.simulator, bundle)
        data_root = Path(sim('get_app_container', args.simulator, APP, 'data').strip())
        native_check.run_command(logs, [
            'xcodebuild', 'build-for-testing', '-project',
            ROOT / 'scripts/fixtures/ios-player/Fixture.xcodeproj',
            '-scheme', 'FixtureTests', '-destination', 'id=' + args.simulator,
            '-derivedDataPath', derived, 'CODE_SIGNING_ALLOWED=NO',
        ], 'build', timeout=180)
        runs = list((derived / 'Build/Products').glob('*.xctestrun'))
        if len(runs) != 1:
            raise AssertionError('Expected exactly one generated XCTest configuration')
        config = plistlib.loads(runs[0].read_bytes())
        config['FixtureTests']['EnvironmentVariables'] = {
            'ENGINE_REPORT_PATH': str(data_root / 'Library/Application Support/engine/mobile-report.json'),
            'ENGINE_EVIDENCE_PATH': str(out),
        }
        if args.tap_pt is not None:
            config['FixtureTests']['EnvironmentVariables']['ENGINE_ACCEPTANCE_TAP'] = args.tap_pt
        runs[0].write_bytes(plistlib.dumps(config))
        native_check.run_command(logs, [
            'xcodebuild', 'test-without-building', '-xctestrun', runs[0],
            '-destination', 'id=' + args.simulator, '-parallel-testing-enabled', 'NO',
            '-resultBundlePath', logs / 'result.xcresult',
        ], 'run', timeout=240)
        initial, touched, background, resumed, saved, restored = [
            read(name) for name in ('initial', 'touched', 'background', 'resumed', 'saved', 'relaunched')
        ]
        if initial['runtime'] != 'ios-native' or initial['renderer']['backend'] != 'Metal':
            raise AssertionError('Expected native iOS Metal presentation')
        if restored['restored_checkpoint_hash'] != saved['checkpoint_hash']:
            raise AssertionError('Relaunch did not restore the exact saved checkpoint')
        report.update(
            passed=True, driver='XCTest', tap_pt=args.tap_pt, touch_events=touched['touch_events'],
            action_samples=touched['action_samples'], background_tick=background['tick'],
            resumed_tick=resumed['tick'], saved_tick=saved['tick'],
            restored_checkpoint_hash=restored['restored_checkpoint_hash'],
            xctest_evidence=str(logs.relative_to(out)),
        )
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        # run_command reaps its process group before returning, even on timeout.
        # Simulator services own the UI runner separately, so stop it explicitly
        # before removing this proof's unique DerivedData directory.
        try:
            if owns_apps:
                sim('terminate', args.simulator, APP, check=False)
                sim('terminate', args.simulator, RUNNER, check=False)
                sim('uninstall', args.simulator, RUNNER, check=False)
            shutil.rmtree(derived)
            report['derived_data_removed'] = True
        except BaseException as error:
            report['passed'] = False
            report['cleanup_error'] = str(error)
            raise
        finally:
            report['storage'] = finish_proof(out)
            (out / 'ios-report.json').write_text(json.dumps(report, indent=2) + '\n')
            if 'cleanup_failed' in report['storage']:
                raise RuntimeError(report['storage']['cleanup_failed'])


if __name__ == '__main__':
    main()
