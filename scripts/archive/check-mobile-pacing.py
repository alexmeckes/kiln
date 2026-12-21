#!/usr/bin/env python3
"""Check MH-08's frame pacing: the embed tape's rate sequence, or the Android emulator.

`--embed-report DIR`: DIR holds the `embed-report.json` and the snapshots of
`scripts/fixtures/mobile-embed/pacing.tape.json` (written by `check-mobile-embed.py --output DIR
--tape ...`). It asserts, with no device: the `set_frame_rate` callback sequence equals EXPECTED_RATES
(each triple `min == max == preferred`); each pacer edge lies between its bracketing snapshots; ticks
advance by 60 per second of the delivered frames in every span with no prepare, attach, resume or
INACTIVE inside; `pacing.renders + pacing.skips` equals the frames delivered; the renderer presents
30 fps at Idle and 20 fps at Deep idle (`presented_frames`, equal to the `pacing.renders` delta); one
frame is presented after INACTIVE; and no snapshot's input trace is truncated or reaches 4,096 frames.

`--output NEW_DIR --adb ADB --serial S --app-id ID`: on the Android emulator, launches the installed
fixture lab build, waits for Idle, taps twice and reads `logcat -s EngineActivity:I` (the shell logs
`setFrameRate <hz>` per C4): 60 within 5 s of tap 1, then 30 within 1.9-3.0 s, then 60 within 5 s of
tap 2. The report's per-state presented rates are recorded, never asserted (SwiftShader is slow).
It touches only the allowlisted fixture app and installs nothing.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent / 'mobile'))

DT = 0.016667  # the pacing tape's dt_s in Parts B and C

# The set_frame_rate sequence of the tape, written before its first run: one rate per callback,
# `min == max == preferred`, and the tape op that causes it. `environment` alone never adds an entry
# (it does not call update_callbacks); the next frame's H17 does.
EXPECTED_RATES = [
    0,   # A: prepare (effective INACTIVE)
    60,  # A: lifecycle ACTIVE
    0,   # A: lifecycle INACTIVE keeps 60 (one pending frame), lifecycle BACKGROUND stops
    60,  # A: attach + lifecycle ACTIVE (still inside the touch window)
    30,  # A: the touch window ends during the `resumed` frames
    0,   # A: lifecycle INACTIVE, BACKGROUND (`saved`)
    0,   # A: destroy, prepare: a new handle sends again
    60,  # A: lifecycle ACTIVE (`relaunched`)
    30,  # B: 2.0 s after the first tap
    60,  # B: the second tap
    30,  # B: 2.0 s after the second tap
    20,  # B: 60 s after the second tap (Deep idle)
    0,   # C: destroy of a handle that was sending 20 sends 0 (changed after the first run)
    0,   # C: prepare: a new handle sends again
    60,  # C: lifecycle ACTIVE
    20,  # C: low power, once the tap's 2.0 s window passes
    60,  # C: flags cleared, tap
    20,  # C: thermal SERIOUS, once the tap's window passes
    60,  # C: thermal NOMINAL, tap
    0,   # C: lifecycle INACTIVE, after its one pending frame
    60,  # C: lifecycle ACTIVE
    0,   # the tape's final destroy of an ACTIVE handle (changed after the first run)
]

# Frames each tape segment delivers (Parts B and C), and the snapshot after it. (name, frames, state, rate)
B_SPANS = [
    ('relaunched', 30, None, None),
    ('pre-idle', 119, 'active', 60),
    ('idle', 2, 'idle', 30),
    ('active', 10, 'active', 60),
    ('idle-2', 115, 'idle', 30),
    ('pre-deep', 3475, 'idle', 30),
    ('deep', 2, 'deep_idle', 20),
    ('deep-2', 180, 'deep_idle', 20),
]
C_SPANS = [
    ('fresh', 10, 'active', 60),
    ('lp-active', 100, 'active', 60),
    ('lp-deep', 25, 'deep_idle', 20),
    ('thermal-active', 100, 'active', 60),
    ('thermal-deep', 30, 'deep_idle', 20),
    ('pre-inactive', 10, 'active', 60),
    ('inactive', 3, 'suspended', 0),
    ('reactive', 10, 'active', 60),
]
# Spans with no prepare, attach, resume or INACTIVE inside: ticks = 60 x seconds +- 2.
TICK_SPANS = [
    ('pre-idle', 'idle'), ('idle', 'active'), ('active', 'idle-2'), ('idle-2', 'pre-deep'),
    ('pre-deep', 'deep'), ('deep', 'deep-2'),
    ('fresh', 'lp-active'), ('lp-active', 'lp-deep'), ('lp-deep', 'thermal-active'),
    ('thermal-active', 'thermal-deep'), ('thermal-deep', 'pre-inactive'),
]
FRAMES = {name: frames for name, frames, _, _ in B_SPANS + C_SPANS}
LIFECYCLE = ('touched', 'background', 'frozen', 'resumed', 'saved', 'relaunched')


def check_embed(directory):
    out = Path(directory)
    driver = json.loads((out / 'embed-report.json').read_text())
    problems = []
    rates = [c['hz'] for c in driver['callbacks'] if c.get('callback') == 'set_frame_rate']
    if any(not (hz[0] == hz[1] == hz[2]) for hz in rates):
        problems.append(f'a set_frame_rate triple is not one rate: {rates}')
    got = [hz[2] for hz in rates]
    if got != [float(r) for r in EXPECTED_RATES]:
        problems.append(f'set_frame_rate sequence {got} != expected {EXPECTED_RATES}')
    names = sorted({name for name, *_ in B_SPANS + C_SPANS} | set(LIFECYCLE))
    snaps = {}
    for name in names:
        path = out / f'{name}.json'
        if path.exists():
            snaps[name] = json.loads(path.read_text())
        else:
            problems.append(f'missing snapshot {name}')
    if len(snaps) != len(names):
        return problems[:6], {}
    largest = 0
    for name, snap in snaps.items():
        length = len(snap.get('input_frames', []))
        largest = max(largest, length)
        if snap.get('trace_truncated') is not False or length >= 4096:
            problems.append(f'{name}: input trace truncated or at the cap ({length} frames)')
        if not isinstance(snap.get('pacing'), dict):
            problems.append(f'{name}: the report has no pacing key')
    if any(not isinstance(snap.get('pacing'), dict) for snap in snaps.values()):
        return problems[:6], {}
    # Parts B and C: the bracketing snapshots date every edge.
    for part in (B_SPANS, C_SPANS):
        for name, _, state, rate in part:
            if state is None:
                continue
            pacing = snaps[name]['pacing']
            if (pacing['state'], pacing['rate']) != (state, rate):
                problems.append(f'{name}: pacer is {pacing["state"]}/{pacing["rate"]}, expected {state}/{rate}')
    # Frames delivered: renders + skips.
    def total(name):
        return snaps[name]['pacing']['renders'] + snaps[name]['pacing']['skips']
    for part in (B_SPANS, C_SPANS):
        for (prev, *_), (name, frames, _, _) in zip(part, part[1:]):
            if total(name) - total(prev) != frames:
                problems.append(f'{name}: renders + skips advanced {total(name) - total(prev)}, expected {frames}')
    if total('relaunched') != 30:
        problems.append(f'relaunched: {total("relaunched")} frames, expected 30')
    # Ticks advance 60 per second of delivered frames.
    for first, last in TICK_SPANS:
        seconds = FRAMES[last] * DT
        ticks = snaps[last]['tick'] - snaps[first]['tick']
        if abs(ticks - 60 * seconds) > 2:
            problems.append(f'{first} -> {last}: {ticks} ticks in {seconds:.2f} s, expected {60 * seconds:.1f} +- 2')
    # The renderer presents at the pacer's rate, and presented == renders.
    for first, last, want in (('idle-2', 'pre-deep', 30), ('deep', 'deep-2', 20)):
        seconds = FRAMES[last] * DT
        presented = snaps[last]['presented_frames'] - snaps[first]['presented_frames']
        renders = snaps[last]['pacing']['renders'] - snaps[first]['pacing']['renders']
        if abs(presented / seconds - want) > 1:
            problems.append(f'{first} -> {last}: presented {presented / seconds:.2f}/s, expected {want} +- 1')
        if presented != renders:
            problems.append(f'{first} -> {last}: presented {presented} != pacing renders {renders}')
    # INACTIVE renders exactly one frame, then stops.
    presented = snaps['inactive']['presented_frames'] - snaps['pre-inactive']['presented_frames']
    if presented != 1:
        problems.append(f'INACTIVE presented {presented} frames, expected 1')
    for name in ('lp-deep', 'thermal-deep'):
        if snaps[name]['pacing']['state'] != 'deep_idle':
            problems.append(f'{name}: not deep_idle')
    return problems[:8], {'largest_trace': largest, 'rates': got}


# ---- the Android emulator check -------------------------------------------------------------

LINE = re.compile(r'^\s*(\d+\.\d+)\s+\d+\s+\d+\s+I\s+EngineActivity\s*:\s+setFrameRate\s+([\d.]+)')


def parse_logcat(text):
    """[(device_seconds, hz)] of the shell's `setFrameRate` lines."""
    return [(float(m.group(1)), float(m.group(2))) for m in map(LINE.match, text.splitlines()) if m]


def judge(lines, s1, s2):
    """The emulator assertions on parsed lines; returns (problems, transitions)."""
    problems = []
    after1 = [(t, hz) for t, hz in lines if t >= s1]
    l60 = next(((t, hz) for t, hz in after1 if hz == 60.0), None)
    transitions = {'S1': s1, 'S2': s2, 'L60': l60[0] if l60 else None}
    if l60 is None or l60[0] - s1 > 5:
        problems.append(f'no setFrameRate 60 within 5 s of tap 1: {l60}')
    else:
        following = next(((t, hz) for t, hz in lines if t > l60[0]), None)
        transitions['L30'] = following[0] if following else None
        if following is None or following[1] != 30.0 or not 1.9 <= following[0] - l60[0] <= 3.0:
            problems.append(f'the line after L60 is not 30 within 1.9-3.0 s: {following}')
    again = next(((t, hz) for t, hz in lines if t >= s2 and hz == 60.0), None)
    transitions['L60b'] = again[0] if again else None
    if again is None or again[0] - s2 > 5:
        problems.append(f'no setFrameRate 60 within 5 s of tap 2: {again}')
    return problems, transitions


def check_emulator(args):
    from fixture_ids import resolve
    import launcher
    app = resolve(args.app_id)  # refuses any id that is not an allowlisted fixture
    out = args.output.resolve()
    if out.exists():
        raise SystemExit('--output must be a new directory')
    out.mkdir(parents=True)

    def adb(*parts):
        return subprocess.check_output([str(args.adb), '-s', args.serial, *map(str, parts)], stderr=subprocess.PIPE, timeout=90, text=True, errors='replace')

    def device_now():
        return float(adb('shell', 'date', '+%s.%N').strip())

    def read_report():
        try:
            return json.loads(adb('shell', 'run-as', app, 'cat', 'files/mobile-report.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return None

    report = {'passed': False, 'app_id': app, 'device': args.serial, 'scope': 'Android emulator pacing; functional evidence only'}
    samples = []
    try:
        activity = launcher.component(args.adb, args.serial, app)
        t0 = device_now()  # no `logcat -c`: the buffer is shared
        adb('shell', 'am', 'start', '-W', '-S', '-n', activity)
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            r = read_report()
            if r and not r.get('error') and (r.get('presented_frames') or 0) >= 1 and r.get('focused'):
                break
            time.sleep(0.5)
        else:
            raise TimeoutError('the app never presented a focused frame')
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            r = read_report()
            if r and r.get('pacing', {}).get('state') == 'idle':
                break
            time.sleep(0.5)
        else:
            raise AssertionError('never idle before tap 1')
        size = re.search(r'(\d+)x(\d+)', adb('shell', 'wm', 'size').splitlines()[-1])
        point = (int(size.group(1)) // 2, int(int(size.group(2)) * 0.12))  # top centre: no fixture control sits there
        report['tap_point_px'] = list(point)

        def sample(seconds):
            end = time.monotonic() + seconds
            while time.monotonic() < end:
                r = read_report()
                if r:
                    samples.append({'at': time.monotonic(), 'pacing': r.get('pacing'), 'presented_frames': r.get('presented_frames')})
                time.sleep(0.5)

        s1 = device_now()
        adb('shell', 'input', 'tap', *point)
        sample(6)
        s2 = device_now()
        adb('shell', 'input', 'tap', *point)
        sample(2)
        time.sleep(1)
        raw = adb('logcat', '-d', '-v', 'epoch', '-T', f'{t0:.3f}', '-s', 'EngineActivity:I')
        lines = parse_logcat(raw)
        problems, transitions = judge(lines, s1, s2)
        recorded = {'samples': [{'state': (s['pacing'] or {}).get('state'), 'rate': (s['pacing'] or {}).get('rate')} for s in samples],
                    'presented_fps_by_state': {}, 'overloads': (samples[-1]['pacing'] or {}).get('overloads') if samples else None}
        by_state = {}
        for a, b in zip(samples, samples[1:]):
            state = (a['pacing'] or {}).get('state')
            if state and a['presented_frames'] is not None and b['presented_frames'] is not None and b['at'] > a['at']:
                frames, seconds = by_state.get(state, (0, 0.0))
                by_state[state] = (frames + b['presented_frames'] - a['presented_frames'], seconds + b['at'] - a['at'])
        recorded['presented_fps_by_state'] = {k: round(f / s, 2) for k, (f, s) in by_state.items() if s > 0}
        report.update(passed=not problems, problems=problems, transitions=transitions, recorded=recorded,
                      logcat=[f'{t:.3f} setFrameRate {hz}' for t, hz in lines])
    except BaseException as error:
        report['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        try:
            adb('shell', 'am', 'force-stop', app)
        except (subprocess.SubprocessError, OSError):
            pass
        (out / 'pacing-report.json').write_text(json.dumps(report, indent=2) + '\n')
    if not report['passed']:
        raise SystemExit(json.dumps(report.get('problems')))
    print(json.dumps({k: report[k] for k in ('passed', 'transitions')}))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--embed-report', type=Path, help='DIR of a pacing.tape.json embed run')
    parser.add_argument('--output', type=Path)
    parser.add_argument('--adb', type=Path)
    parser.add_argument('--serial')
    parser.add_argument('--app-id', default='com.engine.mobilefixture')
    args = parser.parse_args()
    if args.embed_report:
        problems, info = check_embed(args.embed_report)
        if problems:
            raise SystemExit(json.dumps(problems))
        print(json.dumps({'passed': True, **info}))
    elif args.output and args.adb and args.serial:
        check_emulator(args)
    else:
        parser.error('use --embed-report DIR, or --output NEW_DIR --adb ADB --serial S [--app-id ID]')


if __name__ == '__main__':
    main()
