#!/usr/bin/env python3
"""One driver per Gate 0 case on a phone, emulator or Simulator (SPK-3; Python 3.9, standard library only).

    mobile-perf.py --case launch|soak|lifecycle|touch --platform android|ios-device|ios-sim --device ID --app APP
                   --out NEW_DIR [--class iphone|mid_android|low_android] [--tape FILE] [--duration-s N]
                   [--cycles N] [--render-scale 1|0.5] [--export DIR] [--web-pkg DIR] [--install PACKAGE]
                   [--tap-x X --tap-y Y] [--pacing active|auto] [--judge] [--dry-run]
                   [--record FILE --device-id ID [--run-dir DIR]]

Every device command goes through `heavy_lock.py run --device ID --device-only` when that script is present (lab_driver.py), and the
lab runs are `lab_request.py` requests pulled with `pull_report.py`. Each case writes `case.json` (the
metrics of spikes.md section 4 from scripts/device-lab/metrics.py, the host-viability thresholds for
`--class`, and the status they give) and the primary lab report as `report.json` beside it; pulled
directories are under `lab/` or `runs/`.

  launch     One first launch after `pm clear` (Android; iOS: a fresh install of `--install PACKAGE`), then
             five launches after force-stop, each a 15 s `play` request. `cold_start_s` is the median of the
             five `interactive` times from process start, `first_launch_s` the first launch's.
  soak       One `soak` request of `--duration-s` (default 610: 10 s warm-up plus 10 minutes), replaying
             `--tape` when given. Every 10 s the driver samples the battery (Android `dumpsys battery`; iOS is
             assisted: not sampled) and `dumpsys thermalservice` (used when the report's `thermal_api` is
             `none`); at the end it reads `dumpsys meminfo <app>`, pulls and checks the report. `--pacing`
             (soak only) is the request's `pacing`: `active` (default) holds the frame pacer Active for the whole
             run, so the frame rows measure the Active rate whatever the input; `auto` lets an untouched run
             idle down (DL-PERF-IDLE-30, MH-08's idle-power follow-up) and is recorded, never judged: with
             `--judge` or `--record` it is an argument error.
  lifecycle  One `play` request spanning `--cycles` (default 20) background/foreground cycles (Android HOME key
             and `am start`; iOS launches com.apple.Preferences and the app), counting crashes (a changed
             process id or a crash marker in logcat, whichever is more) and `background_ticks` from the
             lifecycle log, then runs SPK-1's check script once on a fresh install for `restore_exact`
             (needs `--export`: the directory holding export-manifest.json and the package).
  touch      A 60 s `play` request with a tap on the left touch control (default 95,200 logical px, the
             fixture's "Move right" button) every 500 ms: Android `input tap`; iOS is assisted. Reports
             `touch_to_tick_p95_ms` and the native/Wasm `parity` of `full-report.json` (about 3,600 frames,
             under the 4,096-frame trace bound) from replay_report.mjs (needs `--export` and `--web-pkg`).

`--record` adds the case to an `engine.device-acceptance@1` record through acceptance.py (the device must
already be in the record) and refuses emulators and Simulators. `--judge` makes a metric outside the
host-viability threshold an exit 1; without it only a functional failure (a refused or incomplete run, an
error, a failing report check) is. Exit 75: the device is busy (retry). `--dry-run` validates the arguments,
writes and checks the first request and prints the launch commands without touching a device.
"""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import acceptance  # noqa: E402
import lab_driver as D  # noqa: E402
import lab_request as L  # noqa: E402
import metrics as M  # noqa: E402

CASE_IDS = {'launch': 'DL-LAUNCH', 'soak': 'DL-PERF-SOAK-10', 'lifecycle': 'DL-LIFE', 'touch': 'DL-TOUCH'}
LAUNCH_PLAY_S = 15
SAMPLE_PERIOD_S = 10
SOAK_GRACE_S = 120
TOUCH_RUN_S = 60
TAP_PERIOD_S = 0.5
CYCLE_S = 10
CHECK_SCRIPTS = {
    'android': 'browser/check-mobile-player.py',
    'ios-sim': 'browser/check-ios-player.py',
    'ios-device': 'verify/check-ios-device.py',
}


class Context:
    def __init__(self, args):
        self.args = args
        self.cls = args.device_class or D.CLASS_FOR_PLATFORM[args.platform]
        self.run_id = args.run_id or D.run_id_for(args.case)
        self.out = Path(args.out)
        self.device = D.Device(args.platform, args.device, args.app, label=f'SPK-3-{args.case}', wait_max=args.wait_max)
        self.dry = args.dry_run

    def tape(self):
        path = self.args.tape
        return (Path(path), f'tapes/{Path(path).stem}.json') if path else None


def functional(report, name):
    """Why a pulled lab report is not a clean run (empty when it is)."""
    if report is None:
        return [f'{name}: no report.json was pulled']
    problems = []
    if report.get('error'):
        problems.append(f'{name}: the run reported error {report["error"]!r}')
    if not report.get('complete'):
        problems.append(f'{name}: the report is not complete')
    return problems


def conclude(ctx, case_id, report, extra, problems, automation='auto', evidence=(), blocked=None, parity=None, **notes):
    """Write case.json, record the case when asked, print the result; returns the exit code."""
    args = ctx.args
    metrics = M.case_metrics(case_id, report, extra) if report is not None else {}
    thresholds = M.thresholds_for(ctx.cls, case_id)
    judged = M.problems(case_id, metrics, thresholds, ctx.cls)
    if blocked:
        status = 'blocked'
    elif problems:
        status = 'failed'
    else:
        status = 'failed' if judged else 'passed'
    evidence = [ctx.out / 'case.json'] + [Path(p) for p in evidence]
    D.write_case(ctx.out, case_id, status, automation, metrics, thresholds, device_class=ctx.cls, run_id=ctx.run_id,
                 functional_problems=problems, threshold_problems=judged, blocked=blocked, notes=notes)
    print(f'{case_id} on {ctx.device.id} ({ctx.cls}): {status}')
    for key, value in metrics.items():
        print(f'  {key} = {value}')
    for problem in problems:
        print(f'  PROBLEM {problem}')
    for problem in judged:
        print(f'  threshold {problem}')
    if blocked:
        print(f'  BLOCKED {blocked}')
    if args.record:
        run_dir = Path(args.run_dir) if args.run_dir else ctx.out.parent
        reason = '; '.join(problems + ([blocked] if blocked else []) + judged) or None
        D.record_case(args.record, args.device_id, case_id, status, automation, metrics, D.relative_evidence(evidence, run_dir), run_dir,
                      parity=parity, reason=reason)
        print(f'  recorded in {args.record}')
    if problems or blocked:
        return 1
    return 1 if args.judge and judged else 0


def need_export(ctx):
    export = Path(ctx.args.export) if ctx.args.export else ctx.out.parent / 'android' / 'export'
    if not (export / 'export-manifest.json').is_file():
        raise D.DriverError(f'BLOCKED: {export} has no export-manifest.json (pass --export with the exported package directory)')
    return export.resolve()


def publish_report(ctx, source):
    """The primary lab report beside case.json."""
    destination = ctx.out / 'report.json'
    shutil.copyfile(source / 'report.json', destination)
    return destination


# -- launch ----------------------------------------------------------------------------------

def case_launch(ctx):
    a, device = ctx.args, ctx.device
    if device.platform != 'android' and not a.install:
        raise D.DriverError('--install PACKAGE is required for an iOS launch case (a fresh install)')
    runs = ctx.out / 'runs'
    reports, problems, evidence = [], [], []
    names = ['first'] + [f'cold-{i}' for i in range(1, 6)]
    if device.platform == 'android':
        device.clear_data()
    else:
        device.install(a.install)
    for name in names:
        request = ctx.out / f'request-{name}.json'
        D.write_request(request, f'{ctx.run_id}-{name}'[:64], 'play', LAUNCH_PLAY_S, render_scale=a.render_scale)
        device.launch_lab(request)
        report, message = device.pull(runs / name, wait_complete=LAUNCH_PLAY_S + 75)
        problems += functional(report, name)
        if report is not None:
            reports.append(report)
            evidence.append(runs / name / 'report.json')
            ok, summary = D.check_report(runs / name, 'play')
            if not ok:
                problems.append(f'{name}: check-lab-report.py failed:\n{summary}')
    if len(reports) < len(names):
        return conclude(ctx, 'DL-LAUNCH', reports[0] if reports else None, {}, problems, evidence=evidence)
    publish_report(ctx, runs / 'first')
    evidence.insert(0, ctx.out / 'report.json')
    if any(M.interactive_s(r) is None for r in reports):
        problems.append('a report has no interactive event or no process start time (clock.run_started_ms_since_process_start)')
    return conclude(ctx, 'DL-LAUNCH', reports[0], {'launch_reports': reports[1:]}, problems, evidence=evidence,
                    automation='auto' if device.platform != 'ios-device' else 'assisted')


# -- soak ------------------------------------------------------------------------------------

def case_soak(ctx):
    a, device = ctx.args, ctx.device
    tape = ctx.tape()
    request = ctx.out / 'request.json'
    D.write_request(request, ctx.run_id, 'soak', a.duration_s, tape=tape, render_scale=a.render_scale, pacing=a.pacing)
    start = time.monotonic()
    device.launch_lab(request, files=[tape[0]] if tape else [])
    battery, thermal = [], []
    android = device.platform == 'android'
    tick = 0
    while True:
        elapsed = time.monotonic() - start
        if android:
            level = D.parse_battery(device.shell('dumpsys', 'battery', check=False))
            if level is not None:
                battery.append({'t_s': round(elapsed, 1), 'level': level})
            status = D.parse_thermal_status(device.shell('dumpsys', 'thermalservice', check=False, timeout=60))
            if status is not None:
                thermal.append(status)
        if elapsed >= a.duration_s:
            break
        tick += 1
        time.sleep(max(0.0, min(start + tick * SAMPLE_PERIOD_S, start + a.duration_s) - time.monotonic()))
    meminfo = D.parse_meminfo_pss_mb(device.shell('dumpsys', 'meminfo', device.app, check=False, timeout=60)) if android else None
    report, message = device.pull(ctx.out / 'lab', wait_complete=SOAK_GRACE_S)
    problems = functional(report, 'soak')
    evidence = []
    if report is not None:
        evidence = [publish_report(ctx, ctx.out / 'lab')]
        ok, summary = D.check_report(ctx.out / 'lab', 'soak')
        if not ok:
            problems.append(f'check-lab-report.py failed:\n{summary}')
    extra = {'battery': battery, 'thermal_status': thermal}
    return conclude(ctx, 'DL-PERF-SOAK-10', report, extra, problems, evidence=evidence,
                    automation='auto' if android else 'assisted', meminfo_total_pss_mb=meminfo, battery_samples=len(battery),
                    render_scale=a.render_scale, tape=a.tape, pacing=a.pacing)


# -- lifecycle -------------------------------------------------------------------------------

def run_check(ctx, export):
    """SPK-1's check script on a fresh install, in `check/` with the export linked in; (restore_exact, report, problems)."""
    a, device = ctx.args, ctx.device
    check = ctx.out / 'check'
    check.mkdir()
    (check / 'export').symlink_to(export)
    script = D.REPO / 'scripts' / CHECK_SCRIPTS[device.platform]
    if device.platform == 'android':
        argv = [sys.executable, script, '--output', check, '--adb', device.adb_path, '--serial', device.id, '--app-id', device.app]
    elif device.platform == 'ios-sim':
        argv = [sys.executable, script, '--output', check, '--simulator', device.id]
    else:
        argv = [sys.executable, script, '--output', check, '--device', device.id, '--app-id', device.app]
    result = device.run(argv, timeout=330, check=False)
    report_file = check / 'report.json'
    report = json.loads(report_file.read_text()) if report_file.is_file() else {}
    problems = []
    if result.returncode != 0 or report.get('passed') is not True:
        problems.append(f'{script.name} did not pass (exit {result.returncode}): {str(report.get("error") or result.stderr.strip()[-300:])}')
    return report.get('restore_exact') is True and report.get('passed') is True, report, problems


def case_lifecycle(ctx):
    a, device = ctx.args, ctx.device
    export = need_export(ctx)
    duration = min(7200, max(30, a.cycles * CYCLE_S + 45))
    request = ctx.out / 'request.json'
    D.write_request(request, ctx.run_id, 'play', duration, render_scale=a.render_scale)
    android = device.platform == 'android'
    since = int(device.shell('date', '+%s').strip()) if android else None
    start = time.monotonic()
    device.launch_lab(request)
    time.sleep(8)
    pids = [device.pid()]
    for _ in range(a.cycles):
        device.background()
        time.sleep(2)
        device.foreground()
        time.sleep(3)
        pids.append(device.pid())
    remaining = max(0.0, duration - (time.monotonic() - start))
    report, message = device.pull(ctx.out / 'lab', wait_complete=remaining + 90)
    problems = functional(report, 'lifecycle')
    crashes = None
    if android:
        logcat = device.adb('logcat', '-d', '-T', f'{since}.000', timeout=120).stdout
        (ctx.out / 'logcat.txt').write_text(logcat)
        changed = sum(1 for pid in pids if pid != pids[0])
        crashes = max(changed, D.count_crashes(logcat, device.app))
    evidence = [ctx.out / 'logcat.txt'] if android else []
    if report is not None:
        evidence.insert(0, publish_report(ctx, ctx.out / 'lab'))
        ok, summary = D.check_report(ctx.out / 'lab', 'play')
        if not ok:
            problems.append(f'check-lab-report.py failed:\n{summary}')
    restore_exact, check_report, check_problems = run_check(ctx, export)
    problems += check_problems
    evidence += [p for p in (ctx.out / 'check' / 'report.json', ctx.out / 'check' / 'logcat.txt') if p.is_file()]
    extra = {'crashes': crashes if crashes is not None else 0, 'restore_exact': restore_exact}
    return conclude(ctx, 'DL-LIFE', report, extra, problems, evidence=evidence,
                    automation='auto' if device.platform != 'ios-device' else 'assisted', cycles=a.cycles,
                    process_ids=pids, crashes_known=android)


# -- touch -----------------------------------------------------------------------------------

def tap_script(x, y, seconds):
    """The on-device loop that taps (x, y) every TAP_PERIOD_S for `seconds` (one `adb shell`, so the lock is held once)."""
    return (f'end=$(( $(date +%s) + {int(seconds)} )); '
            f'while [ $(date +%s) -lt $end ]; do input tap {x} {y}; sleep {TAP_PERIOD_S}; done')


def parity_of(ctx, export, lab):
    """The native/Wasm replay of `full-report.json`: (parity reports or None, problems, blocked reason)."""
    web_pkg = Path(ctx.args.web_pkg) if ctx.args.web_pkg else D.REPO / 'web' / 'pkg'
    full = lab / 'full-report.json'
    if not ((web_pkg / 'engine_web.js').is_file() and (web_pkg / 'engine_web_bg.wasm').is_file()):
        return None, [], f'BLOCKED: {web_pkg} has no Wasm package (scripts/build-web.sh, I-3)'
    if not full.is_file():
        return None, ['full-report.json was not pulled'], None
    if json.loads(full.read_text()).get('trace_truncated'):
        return None, ['the input trace was truncated: the segment is longer than 4,096 frames'], None
    result = subprocess.run(['node', str(HERE / 'replay_report.mjs'), str(export), str(web_pkg), str(full)], cwd=D.REPO, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, timeout=240)
    parity_file = lab / 'parity.json'
    reports = json.loads(parity_file.read_text()).get('reports', []) if parity_file.is_file() else []
    problems = []
    if result.returncode != 0 or not acceptance.parity_passed(reports):
        problems.append(f'replay_report.mjs found a difference or failed (exit {result.returncode}): {result.stdout.strip()[-300:]}')
    return reports, problems, None


def case_touch(ctx):
    a, device = ctx.args, ctx.device
    export = need_export(ctx)
    request = ctx.out / 'request.json'
    D.write_request(request, ctx.run_id, 'play', TOUCH_RUN_S, render_scale=a.render_scale)
    device.launch_lab(request)
    start = time.monotonic()
    if device.platform == 'android':
        time.sleep(6)
        scale = D.parse_density_scale(device.shell('wm', 'density'))
        origin = D.parse_window_origin(device.shell('dumpsys', 'window', 'windows', timeout=90), device.app)
        if scale is None or origin is None:
            raise D.DriverError('cannot locate the app surface (wm density / dumpsys window)')
        x, y = round(a.tap_x * scale + origin[0]), round(a.tap_y * scale + origin[1])
        seconds = TOUCH_RUN_S - (time.monotonic() - start) - 8
        device.shell(tap_script(x, y, seconds), timeout=seconds + 90)
    else:
        print(f'ASSISTED: tap the left touch control at ({a.tap_x}, {a.tap_y}) every 500 ms for the next {TOUCH_RUN_S - 8} s')
        time.sleep(TOUCH_RUN_S)
    remaining = max(0.0, TOUCH_RUN_S - (time.monotonic() - start))
    report, message = device.pull(ctx.out / 'lab', wait_complete=remaining + 90)
    problems = functional(report, 'touch')
    evidence, parity, blocked = [], None, None
    if report is not None:
        evidence = [publish_report(ctx, ctx.out / 'lab')]
        ok, summary = D.check_report(ctx.out / 'lab', 'play')
        if not ok:
            problems.append(f'check-lab-report.py failed:\n{summary}')
        if report['touch_to_tick_ms']['count'] == 0:
            problems.append('no touch reached the simulation (touch_to_tick_ms.count is 0)')
        parity, parity_problems, blocked = parity_of(ctx, export, ctx.out / 'lab')
        problems += parity_problems
        evidence += [p for p in (ctx.out / 'lab' / 'parity.json', ctx.out / 'lab' / 'full-report.json') if p.is_file()]
    return conclude(ctx, 'DL-TOUCH', report, {}, problems, evidence=evidence, blocked=blocked, parity=parity,
                    automation='auto' if device.platform == 'android' else 'assisted',
                    parity_passed=acceptance.parity_passed(parity or []), touches=report['touch_to_tick_ms']['count'] if report else 0)


CASES = {'launch': case_launch, 'soak': case_soak, 'lifecycle': case_lifecycle, 'touch': case_touch}


def dry_run(ctx):
    a, device = ctx.args, ctx.device
    tape = ctx.tape()
    mode, duration = {'launch': ('play', LAUNCH_PLAY_S), 'soak': ('soak', a.duration_s), 'lifecycle': ('play', min(7200, max(30, a.cycles * CYCLE_S + 45))),
                      'touch': ('play', TOUCH_RUN_S)}[a.case]
    request = ctx.out / 'request.json'
    D.write_request(request, ctx.run_id, mode, duration, tape=tape if a.case == 'soak' else None, render_scale=a.render_scale,
                    pacing=a.pacing)
    print(f'# {a.case}: {CASE_IDS[a.case]} on {device.id} ({ctx.cls}); request {request}')
    print('\n'.join(device.launch_plan(request, files=[tape[0]] if tape and a.case == 'soak' else [])))
    print(f'# then: pull_report.py --out {ctx.out}/lab --wait-complete N, check-lab-report.py, metrics.py case_metrics({CASE_IDS[a.case]!r}), case.json')
    return 0


def parse(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--case', required=True, choices=sorted(CASES))
    p.add_argument('--platform', required=True, choices=L.PLATFORMS)
    p.add_argument('--device', required=True, help='adb serial or device/Simulator UDID')
    p.add_argument('--app', required=True)
    p.add_argument('--out', required=True)
    p.add_argument('--class', dest='device_class', choices=acceptance.CLASSES, help='threshold class (default: mid_android on Android, iphone on iOS)')
    p.add_argument('--tape', help='input tape for the soak')
    p.add_argument('--duration-s', type=int, default=610)
    p.add_argument('--cycles', type=int, default=20)
    p.add_argument('--render-scale', type=float, choices=(1.0, 0.5))
    p.add_argument('--export', help='the exported package directory (export-manifest.json): lifecycle and touch')
    p.add_argument('--web-pkg', help='the Wasm package for the replay (default web/pkg)')
    p.add_argument('--install', help='iOS launch: the .app to install afresh')
    p.add_argument('--tap-x', type=float, default=95.0)
    p.add_argument('--tap-y', type=float, default=200.0)
    p.add_argument('--run-id')
    p.add_argument('--record', help='an engine.device-acceptance@1 record to add the case to (physical devices only)')
    p.add_argument('--device-id', help="the device's id in the record")
    p.add_argument('--run-dir', help="the run directory evidence paths are relative to (default: the parent of --out)")
    p.add_argument('--pacing', choices=('active', 'auto'), help='soak only: the request\'s pacing (default active; auto is recorded, never judged)')
    p.add_argument('--judge', action='store_true', help='exit 1 when a metric misses its host-viability threshold')
    p.add_argument('--wait-max', type=int, default=200, help='seconds to wait for the device lock before exit 75')
    p.add_argument('--dry-run', action='store_true')
    args = p.parse_args(argv)
    if not 1 <= args.duration_s <= 7200:
        p.error('--duration-s must be 1 to 7200')
    if not 1 <= args.cycles <= 200:
        p.error('--cycles must be 1 to 200')
    if args.case != 'soak':
        if args.pacing is not None:
            p.error('--pacing is only valid with --case soak')
    elif args.pacing is None:
        args.pacing = 'active'
    elif args.pacing == 'auto' and (args.judge or args.record):
        p.error('--pacing auto is not a DL-PERF-SOAK run: it is recorded, never judged')
    return args


def main(argv=None):
    args = parse(argv)
    try:
        ctx = Context(args)
        if not args.dry_run:
            D.refuse_record_for(ctx.device, args)
        D.prepare_out(args.out)
        return dry_run(ctx) if ctx.dry else CASES[args.case](ctx)
    except D.DeviceBusy as error:
        print(f'mobile-perf: {error}', file=sys.stderr)
        return D.BUSY
    except (D.DriverError, L.LabError, ValueError) as error:
        print(f'mobile-perf: {error}', file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())
