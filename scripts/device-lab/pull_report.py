#!/usr/bin/env python3
"""Pull the lab directory (`engine-lab/`) of a lab run and validate its report (SPK-2; Python 3.9).

    pull_report.py --platform android|ios-device|ios-sim --device ID --app APP --out NEW_DIR
                   [--wait-complete S]

Copies the whole `engine-lab/` directory (spikes.md section 3.2) into NEW_DIR, which must not exist
or must be empty: `report.json`, `frames.bin`, `full-report.json` and any pushed tapes. With
--wait-complete S it first polls the report (every 2 s, up to S seconds; on an iPhone each poll
copies report.json with devicectl) until it says `"complete": true`; a report that is still
incomplete after that is pulled anyway and the exit code is 1. Without it the report is pulled as
it is, which is what a faulted run needs. The report is then checked against
schemas/lab-report-1.json; the cross-field rules are scripts/verify/check-lab-report.py.

`lab_request.py launch` clears the previous run's outputs (on an iPhone it leaves a placeholder
report.json instead), so a pull right after a launch waits for the new run's report and never
takes an earlier run's. A placeholder is never pulled: the launched app has not opened the lab.

Android uses `adb pull` of the app's external files directory (no `run-as`, so a non-debuggable lab
build works); the iPhone uses `devicectl device copy from` (development-signed builds only); the
Simulator copies from the app's data container. Only an allowlisted fixture app id is accepted.
"""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lab_request as L  # noqa: E402

POLL_SECONDS = 2.0


def adb(serial, *parts, **options):
    return subprocess.run([L.adb_binary(), '-s', serial, *parts], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, **options)


def devicectl_copy_from(device, app, source, destination, **options):
    return subprocess.run(['xcrun', 'devicectl', 'device', 'copy', 'from', '--device', device, '--domain-type', 'appDataContainer', '--domain-identifier', app,
                           '--source', source, '--destination', str(destination)], **options)


def read_remote_report(platform, device, app):
    """The device's current report.json as a dict, or None when it is missing or mid-write."""
    try:
        if platform == 'android':
            result = adb(device, 'shell', 'cat', L.LAB_DIR_ANDROID.format(app=app) + '/report.json', timeout=30)
            return json.loads(result.stdout) if result.returncode == 0 else None
        if platform == 'ios-sim':
            return json.loads((L.simulator_lab_dir(device, app) / 'report.json').read_text())
        with tempfile.TemporaryDirectory(prefix='lab-poll-') as scratch:
            result = devicectl_copy_from(device, app, L.LAB_DIR_IOS + '/report.json', Path(scratch) / 'report.json',
                                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
            copies = [p for p in Path(scratch).rglob('report.json') if p.is_file()]
            return json.loads(copies[0].read_text()) if result.returncode == 0 and copies else None
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def wait_complete(platform, device, app, seconds):
    """True once the report says complete, polled every POLL_SECONDS until `seconds` have passed."""
    deadline = time.monotonic() + seconds
    while True:
        report = read_remote_report(platform, device, app)
        if report is not None and report.get('complete') is True:
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(POLL_SECONDS)


def pull(platform, device, app, staging):
    """Copy the lab directory into `staging` and return the directory that holds report.json."""
    if platform == 'android':
        result = adb(device, 'pull', L.LAB_DIR_ANDROID.format(app=app) + '/', str(staging), timeout=300)
        if result.returncode != 0:
            raise L.LabError('adb pull failed: ' + (result.stderr or result.stdout).strip())
    elif platform == 'ios-device':
        devicectl_copy_from(device, app, L.LAB_DIR_IOS, staging, check=True, timeout=300)
    else:
        shutil.copytree(L.simulator_lab_dir(device, app), staging / 'engine-lab')
    reports = sorted(staging.rglob('report.json'), key=lambda p: len(p.parts))
    if not reports:
        raise L.LabError('no report.json in the lab directory (was the app launched with a lab request?)')
    try:
        placeholder = L.is_placeholder(json.loads(reports[0].read_text()))
    except ValueError:
        placeholder = False
    if placeholder:
        raise L.LabError("report.json is lab_request.py launch's placeholder: the launched app has not opened the lab yet (nothing pulled)")
    return reports[0].parent


def move_contents(source, out):
    out.mkdir(parents=True, exist_ok=True)
    for child in source.iterdir():
        shutil.move(str(child), str(out / child.name))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--platform', required=True, choices=L.PLATFORMS)
    parser.add_argument('--device', required=True)
    parser.add_argument('--app', required=True)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--wait-complete', type=float, default=None, metavar='S')
    args = parser.parse_args(argv)
    try:
        app = L.check_app(args.app)
        if args.out.exists() and (not args.out.is_dir() or any(args.out.iterdir())):
            raise L.LabError(f'{args.out} exists and is not an empty directory (pass a new directory)')
        complete = True
        if args.wait_complete is not None:
            complete = wait_complete(args.platform, args.device, app, args.wait_complete)
        with tempfile.TemporaryDirectory(prefix='lab-pull-') as staging:
            source = pull(args.platform, args.device, app, Path(staging))
            move_contents(source, args.out)
        report = json.loads((args.out / 'report.json').read_text())
        problems = L.report_problems(report)
        if problems:
            raise L.LabError('report.json is not a valid engine.lab-report@1:\n  ' + '\n  '.join(problems[:20]))
        files = sorted(p.name for p in args.out.iterdir())
        print(f'pulled {", ".join(files)} to {args.out}')
        print(f'run {report["run_id"]} ({report["mode"]}): complete={report["complete"]} error={report["error"]}')
        if args.wait_complete is not None and not (complete and report['complete']):
            raise L.LabError(f'report not complete after {args.wait_complete:g} s (pulled as it is)')
        return 0
    except (L.LabError, ValueError) as error:
        print(f'pull_report: {error}', file=sys.stderr)
        return 1
    except subprocess.SubprocessError as error:
        print(f'pull_report: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
