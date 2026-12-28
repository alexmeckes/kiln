"""Shared pieces of the lab drivers `mobile-perf.py` and `device-profile.py` (Python 3.9, standard library only).

* every device command goes through `heavy_lock.py run --device ID --device-only` as a subprocess, when
  there is such a script: `$HEAVY_LOCK`, then `$HL`, then `plan/heavy_lock.py` in a folder one or two
  levels above the repository (nothing of it is imported). It only keeps concurrent jobs off one device,
  so without it the commands run directly and one line says so;
* request building and launching reuse `lab_request.py`: the same `plan()` steps, run here under
  the lock; pulls are `pull_report.py` runs under the lock;
* the Android readings the drivers need (battery, thermal status, meminfo, density, window origin,
  crash markers) are small pure parsers, tested in tests/test_lab_driver.py;
* `record_case` adds a case to an `engine.device-acceptance@1` record through `acceptance.py`, and
  refuses emulators and Simulators.

An exit code of 75 from the lock means another job holds the device: `DeviceBusy`, which the drivers
turn into their own exit code 75 (retry, never failure).
"""
import datetime
import functools
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import acceptance  # noqa: E402
import lab_request as L  # noqa: E402

REPO = HERE.parents[1]
BUSY = 75
CLASS_FOR_PLATFORM = {'android': 'mid_android', 'ios-device': 'iphone', 'ios-sim': 'iphone'}
SETTINGS_APP = 'com.apple.Preferences'


class DriverError(Exception):
    """A problem to report without a traceback."""


class DeviceBusy(DriverError):
    """The heavy lock timed out waiting for the device (exit 75): retry, not a failure."""


def heavy_lock_path():
    """The lock script to run device commands under, or None."""
    named = os.environ.get('HEAVY_LOCK') or os.environ.get('HL')
    if named:
        return named
    found = (up / 'plan/heavy_lock.py' for up in list(REPO.parents)[:2])
    return next((str(path) for path in found if path.is_file()), None)


@functools.lru_cache(maxsize=None)
def warn_unlocked():
    print('lab_driver: no heavy lock script (set HEAVY_LOCK or HL): device commands run without a lock', file=sys.stderr)


def lock_command(device, argv, label='SPK-3', wait_max=200):
    lock = heavy_lock_path()
    if lock is None:
        warn_unlocked()
        return list(map(str, argv))
    return [sys.executable, lock, 'run', '--device', device, '--device-only', '--label', label, '--wait-max', str(wait_max), '--',
            *map(str, argv)]


def run_id_for(case, prefix='spk3'):
    """A fresh run id (1 to 64 of [A-Za-z0-9_-])."""
    return f'{prefix}-{case}-{datetime.datetime.now().strftime("%Y%m%d%H%M%S")}'[:64]


def prepare_out(out):
    """Create the output directory: it must not exist or must be empty."""
    out = Path(out)
    if out.exists() and (not out.is_dir() or any(out.iterdir())):
        raise DriverError(f'{out} exists and is not an empty directory (pass a new directory)')
    out.mkdir(parents=True, exist_ok=True)
    return out


def write_request(path, run_id, mode, duration_s, tape=None, scenario=None, render_scale=None, report_interval_ms=None,
                  validation=None, pacing=None):
    """Build, validate and write an `engine.lab-request@1`; returns the request dict.

    `tape` and `scenario` are (local file, relative path in the lab directory) pairs. `validation` is
    the request's value (`"full"` or `{"periodic": N}`); None and `"full"` leave the field out.
    `pacing` `'active'` writes the field (EN-34: the pacer held Active while the run records); None
    and `'auto'` leave it out."""
    request = {'format': 'engine.lab-request@1', 'run_id': run_id, 'mode': mode, 'duration_s': duration_s}
    if report_interval_ms is not None:
        request['report_interval_ms'] = report_interval_ms
    if tape is not None:
        request['trace'] = {'tape': L.sha256_file(tape[0]), 'path': tape[1]}
    if scenario is not None:
        request['scenario'] = {'sha256': L.sha256_file(scenario[0]), 'path': scenario[1]}
    if render_scale is not None:
        request['host'] = {'render_scale': render_scale}
    if validation not in (None, 'full'):
        request['validation'] = validation
    if pacing not in (None, 'auto'):
        request['pacing'] = pacing
    problems = L.request_problems(request)
    if problems:
        raise DriverError('invalid lab request:\n  ' + '\n  '.join(problems))
    Path(path).write_bytes(json.dumps(request, separators=(',', ':')).encode())
    return request


# -- readings of an Android device -------------------------------------------------------------

def parse_battery(text):
    """The battery level (percent) of `dumpsys battery`, or None."""
    match = re.search(r'^\s*level:\s*(\d+)', text, re.MULTILINE)
    return int(match.group(1)) if match else None


def parse_thermal_status(text):
    """The `Thermal Status` (0 none .. 6 shutdown) of `dumpsys thermalservice`, or None."""
    match = re.search(r'Thermal Status:\s*(\d+)', text)
    return int(match.group(1)) if match else None


def parse_meminfo_pss_mb(text):
    """Total PSS in MB from `dumpsys meminfo <app>` (the 'TOTAL PSS:' summary, else the table's TOTAL row), or None."""
    match = re.search(r'TOTAL PSS:\s*(\d+)', text) or re.search(r'^\s*TOTAL\s+(\d+)', text, re.MULTILINE)
    return round(int(match.group(1)) / 1024.0, 1) if match else None


def parse_density_scale(text):
    """winit's scale factor on Android (dpi / 160) from `wm density`; the override wins over the physical value."""
    override = re.search(r'Override density:\s*(\d+)', text)
    physical = re.search(r'Physical density:\s*(\d+)', text)
    match = override or physical
    return int(match.group(1)) / 160.0 if match else None


def parse_window_origin(windows, app, activity=None):
    """(left, top) of the app's surface frame in `dumpsys window windows`, or None (check-mobile-player.py's rule).

    `activity` names the window; by default the app's window is found whatever its activity (EngineActivity on the
    template build, NativeActivity on the development APK)."""
    found = re.search(re.escape(f'{app}/{activity}' if activity else app + '/') + r'[\w.$]*\}:', windows)
    if found is None:
        return None
    section = windows[found.end():].split('\n  Window #', 1)[0]
    frame = re.search(r'Frames:.*? frame=\[(-?\d+),(-?\d+)\]', section)
    return (int(frame.group(1)), int(frame.group(2))) if frame else None


def count_crashes(logcat, app):
    """Crash and ANR markers that name this app's process in a logcat dump (the rule of check-mobile-player.py)."""
    pattern = re.compile(r'(Process: |ANR in |>>> )' + re.escape(app) + r'|Fatal signal .*\(' + re.escape(app) + r'\)')
    return sum(1 for line in logcat.splitlines() if pattern.search(line))


def parse_pid(text):
    """The first process id `pidof` printed, or None."""
    for token in text.split():
        if token.isdigit():
            return int(token)
    return None


# -- a device ----------------------------------------------------------------------------------

class Device:
    """One allowlisted app on one device, driven through the heavy lock."""

    def __init__(self, platform, device, app, label='SPK-3', wait_max=200):
        if platform not in L.PLATFORMS:
            raise DriverError(f'--platform must be one of {", ".join(L.PLATFORMS)}')
        try:
            self.app = L.check_app(app)
        except L.LabError as error:
            raise DriverError(str(error))
        self.platform, self.id, self.label, self.wait_max = platform, device, label, wait_max
        self.adb_path = L.adb_binary()

    # commands
    def run(self, argv, timeout=180, check=True, env=None, binary=False):
        command = lock_command(self.id, argv, self.label, self.wait_max)
        try:
            result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=not binary, timeout=timeout,
                                    env=dict(os.environ, **env) if env else None)
        except subprocess.TimeoutExpired:
            raise DriverError(f'timed out after {timeout} s: {" ".join(map(str, argv))}')
        if result.returncode == BUSY:
            raise DeviceBusy(f'device {self.id} is busy (heavy lock timed out after {self.wait_max} s)')
        if check and result.returncode != 0:
            said = (result.stderr if not binary else result.stderr.decode(errors='replace')).strip()
            raise DriverError(f'exit {result.returncode}: {" ".join(map(str, argv))}: {said[-400:]}')
        return result

    def adb(self, *parts, timeout=90, check=True, binary=False):
        if self.platform != 'android':
            raise DriverError('adb is for Android devices')
        return self.run([self.adb_path, '-s', self.id, *parts], timeout=timeout, check=check, binary=binary)

    def shell(self, *parts, timeout=90, check=True):
        return self.adb('shell', *map(str, parts), timeout=timeout, check=check).stdout

    # facts
    def is_emulator(self):
        """Emulators and Simulators produce functional evidence only and never become acceptance records."""
        if self.platform == 'ios-sim':
            return True
        if self.platform == 'android':
            return self.id.startswith('emulator-') or self.shell('getprop', 'ro.kernel.qemu', check=False).strip() == '1'
        return False

    # app control
    def force_stop(self):
        if self.platform == 'android':
            self.adb('shell', 'am', 'force-stop', self.app)
        elif self.platform == 'ios-sim':
            self.run(['xcrun', 'simctl', 'terminate', self.id, self.app], check=False)
        else:
            raise DriverError('stopping an app on an iPhone is assisted: close it by hand')

    def clear_data(self):
        """Android: `pm clear` (the fixture ids only, which `check_app` guarantees). iOS needs a fresh install: see install()."""
        if self.platform != 'android':
            raise DriverError('clear_data is Android only')
        self.adb('shell', 'pm', 'clear', self.app)

    def install(self, package):
        """iOS: remove the app (and its data) and install `package` afresh."""
        if self.platform == 'ios-sim':
            self.run(['xcrun', 'simctl', 'uninstall', self.id, self.app], check=False)
            self.run(['xcrun', 'simctl', 'install', self.id, package])
        elif self.platform == 'ios-device':
            self.run(['xcrun', 'devicectl', 'device', 'uninstall', 'app', '--device', self.id, self.app], check=False)
            self.run(['xcrun', 'devicectl', 'device', 'install', 'app', '--device', self.id, package])
        else:
            raise DriverError('install is for iOS; on Android a launch starts from `pm clear`')

    def background(self):
        if self.platform == 'android':
            self.adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        elif self.platform == 'ios-sim':
            self.run(['xcrun', 'simctl', 'launch', self.id, SETTINGS_APP])
        else:
            self.run(['xcrun', 'devicectl', 'device', 'process', 'launch', '--device', self.id, SETTINGS_APP])

    def foreground(self):
        if self.platform == 'android':
            self.adb('shell', 'am', 'start', '-n', L.launch_component(self.id, self.app))
        elif self.platform == 'ios-sim':
            self.run(['xcrun', 'simctl', 'launch', self.id, self.app])
        else:
            self.run(['xcrun', 'devicectl', 'device', 'process', 'launch', '--device', self.id, self.app])

    def pid(self):
        """The app's process id (Android), or None when it is not running."""
        return parse_pid(self.shell('pidof', self.app, check=False)) if self.platform == 'android' else None

    # lab runs
    def launch_lab(self, request_file, files=(), tape=None):
        """Push the named files and launch with the request: `lab_request.py launch`'s steps under the lock.

        `tape` is a (local file, relative path) pair for a tape the request does not name (a headless
        scenario's tape); it is pushed beside `files` into the lab directory."""
        data, request = L.read_request(request_file)
        planned, pushed = dict(request), list(files)
        if tape is not None:
            planned['trace'] = {'tape': L.sha256_file(tape[0]), 'path': tape[1]}
            pushed.append(tape[0])
        with tempfile.TemporaryDirectory(prefix='lab-launch-') as scratch:
            placeholder = Path(scratch) / 'report.json'
            placeholder.write_text(json.dumps(L.PLACEHOLDER_REPORT))
            for _, argv, env in L.plan(self.platform, self.id, self.app, L.encode_request(data), planned, pushed, placeholder):
                if argv[0] == 'simctl-copy':
                    L.simulator_copy(*argv[1:])
                elif argv[0] == 'simctl-clear':
                    L.simulator_clear(*argv[1:])
                else:
                    self.run(argv, env=env)
        return request

    def launch_plan(self, request_file, files=(), tape=None):
        """The printable launch commands, as `lab_request.py launch --dry-run` shows them; nothing runs."""
        data, request = L.read_request(request_file)
        planned, pushed = dict(request), list(files)
        if tape is not None:
            planned['trace'] = {'tape': L.sha256_file(tape[0]), 'path': tape[1]}
            pushed.append(tape[0])
        lines = []
        for description, argv, env in L.plan(self.platform, self.id, self.app, L.encode_request(data), planned, pushed, Path('placeholder.json')):
            lines.append(f'# {description}')
            lines.append(' '.join(lock_command(self.id, argv, self.label, self.wait_max)) if argv[0] not in ('simctl-copy', 'simctl-clear')
                         else L.show(argv, env))
        return lines

    def pull(self, out, wait_complete=None):
        """`pull_report.py` under the lock. Returns (report dict or None, pull_report's message); an
        incomplete report is still pulled (exit 1) and returned."""
        argv = [sys.executable, HERE / 'pull_report.py', '--platform', self.platform, '--device', self.id, '--app', self.app, '--out', out]
        if wait_complete is not None:
            argv += ['--wait-complete', f'{wait_complete:g}']
        result = self.run(argv, timeout=(wait_complete or 0) + 400, check=False)
        report_file = Path(out) / 'report.json'
        report = json.loads(report_file.read_text()) if report_file.is_file() else None
        return report, (result.stdout + result.stderr).strip()


def check_report(directory, mode):
    """`check-lab-report.py` on a pulled directory (no device): (passed, summary text)."""
    result = subprocess.run([sys.executable, str(REPO / 'scripts/verify/check-lab-report.py'), str(directory), '--expect-complete', '--expect-mode', mode],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=120)
    return result.returncode == 0, result.stdout.strip()


# -- records and case files ------------------------------------------------------------------

def write_case(out, case_id, status, automation, metrics, thresholds, **extra):
    """`case.json` in the case's output directory: what the driver measured and how it reads against the defaults."""
    case = {'id': case_id, 'status': status, 'automation': automation, 'metrics': metrics, 'thresholds': thresholds, **extra}
    path = Path(out) / 'case.json'
    path.write_text(json.dumps(case, indent=2, sort_keys=False) + '\n')
    return path


def record_case(record_path, device_id, case_id, status, automation, metrics, evidence, run_dir, parity=None, reason=None):
    """Add a case to an `engine.device-acceptance@1` record through acceptance.py (replacing this device's case of the
    same id with an extra attempt, the flake rule applied) and save it only when the whole record validates.

    `evidence` paths are relative to `run_dir`; `parity` is the list in a `parity.json`."""
    record = json.loads(Path(record_path).read_text())
    if not any(d['id'] == device_id for d in record['devices']):
        raise DriverError(f'{device_id} is not a device of {record_path} (add it with acceptance.py add-device)')
    existing = next((c for c in record['cases'] if (c['id'], c['device']) == (case_id, device_id)), None)
    attempts = list(existing['attempts']) if existing else []
    attempts.append({'status': status, **({'reason': reason[:512]} if reason else {})})
    acceptance.add_case(record, case_id, device_id, acceptance.derived_status(attempts), automation, metrics, evidence=evidence,
                        attempts=attempts, replace=True)
    if parity:
        acceptance.attach_parity(record, parity)
    try:
        acceptance.finish(record, run_dir)
    except ValueError as error:
        raise DriverError(f'the record would not validate (nothing written):\n{error}')
    path = Path(record_path)
    handle, temp = tempfile.mkstemp(dir=path.parent, prefix='.acceptance-', suffix='.json')
    with os.fdopen(handle, 'w') as stream:
        stream.write(json.dumps(record, indent=2) + '\n')
    os.replace(temp, path)
    return record


def relative_evidence(paths, run_dir):
    run = Path(run_dir).resolve()
    out = []
    for path in paths:
        resolved = Path(path).resolve()
        if run != resolved and run not in resolved.parents:
            raise DriverError(f'{path} is outside the run directory {run_dir} (pass --run-dir)')
        out.append(str(resolved.relative_to(run)))
    return out


def refuse_record_for(device, args):
    """`--record` needs `--device-id`, and refuses emulators and Simulators (their runs are functional evidence only)."""
    if not args.record:
        return
    if not args.device_id:
        raise DriverError('--record needs --device-id (the record\'s device id)')
    if device.is_emulator():
        raise DriverError(f'refusing --record for {device.id}: emulator and Simulator runs never become acceptance records')
