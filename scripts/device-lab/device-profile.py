#!/usr/bin/env python3
"""Run `engine profile`'s workload headless on a phone, emulator or Simulator and compare it with the desktop (SPK-3).

    device-profile.py --platform android|ios-device|ios-sim --device ID --app APP --project DIR
                      (--request PROFILE.json --scenario HEADLESS.json [--tape TAPE]
                       | --scene SCENE --ticks N [--seed S] [--tape TAPE])
                      --out NEW_DIR [--class iphone|mid_android|low_android] [--engine PATH]
                      [--wait-s N] [--judge] [--dry-run] [--record FILE --device-id ID [--run-dir DIR]]

1. The desktop reference: `target/debug/engine profile --project DIR --request PROFILE.json`. Its
   `result.reference.state_hash` (every `runs[]` hash must equal it) is what the phone must reach.
   With `--scene` the driver writes that request itself (the tape expanded to the compact `actions` of a
   scenario request, assertion `/tick == N`, 3 runs, 1 warm-up) and the headless scenario of spikes.md 3.5
   with the desktop hash in `expected`; with `--request` and `--scenario` both are yours, and the
   scenario's `expected.state_hash` must equal the desktop hash (all zeros means "fill it in").
2. The phone: the scenario and its tape are pushed into the app's lab directory and a `headless_profile`
   request is launched (scripts/device-lab/lab_request.py steps under the heavy lock). The app runs the
   workload as `engine profile` does, with the same statistics code, opens no window or audio, writes
   `report.json` with `headless` filled and `complete: true`, and ends. The driver pulls and checks it.
3. `headless.json`: `passed`, `phone_state_hash`, `desktop_state_hash`, `tick_p95_ms`,
   `world_validation_share`, the run ids and the report's error. `passed` needs a complete report
   without an error, the phone's `headless.passed`, and every phone hash equal to the desktop's.
   `case.json` adds the DL-HEADLESS metrics against the host-viability thresholds of `--class`.

`--tape` is the local tape file; without it a scenario's tape is read from `DIR/<tape.path>`. `--seed`
(default 1) is the simulation seed on both sides: it is part of the state hash. `--record` adds the
DL-HEADLESS case to an `engine.device-acceptance@1` record (physical devices only). Exit 0: the phone
reproduced the desktop hash; 1: it did not, or the run failed; 2: bad arguments; 75: the device is busy.
`--judge` also fails a tick p95 above the threshold. `--dry-run` writes and checks the files and prints
the launch commands without running the engine or touching a device.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import acceptance  # noqa: E402
import lab_driver as D  # noqa: E402
import lab_request as L  # noqa: E402
import metrics as M  # noqa: E402

ZERO_HASH = '0' * 64
HEADLESS_RUN_S = 60  # the request's duration_s; a headless run ends on its own
PROFILE_TIMEOUT_S = 900


def load_json(path, what):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError) as error:
        raise D.DriverError(f'{what} {path}: {error}')


def checked(value, schema_name, what):
    problems = L.validate(value, L.load_schema(schema_name))
    if problems:
        raise D.DriverError(f'{what} is not valid ({schema_name}):\n  ' + '\n  '.join(problems[:10]))
    return value


def load_tape(path):
    """An `engine.input-tape@1` file, checked against the schema and the order rule the schema cannot state."""
    tape = checked(load_json(path, 'tape'), 'input-tape-1.json', f'tape {path}')
    if Path(path).stat().st_size > 2 * 1024 * 1024:
        raise D.DriverError(f'tape {path} exceeds 2 MiB')
    ticks = [frame['tick'] for frame in tape['frames']]
    limit = tape.get('loop_ticks', 432000)
    if any(b <= a for a, b in zip(ticks, ticks[1:])) or any(t >= limit for t in ticks):
        raise D.DriverError(f'tape {path}: frame ticks must be ascending, unique and below {limit}')
    return tape


def dense_actions(tape, ticks):
    """The tape's first `ticks` inputs as a scenario request's compact `actions`: neutral runs become one `hold`.

    Equal tick for tick to `InputTape::expand` (crates/engine_desktop/src/lab_tape.rs), which the phone steps."""
    frames = {frame['tick']: frame['input'] for frame in tape['frames']} if tape else {}
    loop = tape.get('loop_ticks') if tape else None
    actions, neutral = [], 0
    for tick in range(ticks):
        frame = frames.get(tick % loop if loop else tick)
        if frame is None:
            neutral += 1
            continue
        if neutral:
            actions.append({'actions': {}, 'hold': neutral})
            neutral = 0
        entry = {'actions': frame['actions']}
        if frame.get('messages'):
            entry['messages'] = frame['messages']
        actions.append(entry)
    if neutral:
        actions.append({'actions': {}, 'hold': neutral})
    return actions


def profile_request(scene, ticks, seed, tape, validation='full'):
    request = {'scenario': {'path': scene, 'mode': 'scene', 'ticks': ticks, 'seed': seed, 'actions': dense_actions(tape, ticks),
                            'assertions': [{'path': '/tick', 'op': 'eq', 'value': ticks}]},
               'runs': 3, 'warmup_runs': 1, 'max_samples': 16}
    if validation != 'full':
        request['validation'] = validation
    return request


def desktop_reference(engine, project, request_file):
    """(reference state_hash, the `engine profile` result): every measured run must have the reference's hash."""
    if not Path(engine).is_file():
        raise D.DriverError(f'{engine} not found (cargo build -p engine_cli --locked -j2 in a build slot, or pass --engine)')
    run = subprocess.run([str(engine), 'profile', '--project', str(project), '--request', str(request_file)], stdout=subprocess.PIPE,
                         stderr=subprocess.PIPE, text=True, timeout=PROFILE_TIMEOUT_S)
    try:
        envelope = json.loads(run.stdout)
    except ValueError:
        raise D.DriverError(f'engine profile printed no JSON (exit {run.returncode}): {run.stderr.strip()[-300:]}')
    if run.returncode != 0 or not envelope.get('ok'):
        raise D.DriverError(f'engine profile failed (exit {run.returncode}): {json.dumps(envelope.get("error", envelope))[:400]}')
    result = envelope['result']
    reference = result['reference']['state_hash']
    hashes = [run_['state_hash'] if 'state_hash' in run_ else run_['result']['state_hash'] for run_ in result['runs']]
    if result.get('passed') is not True or any(h != reference for h in hashes):
        raise D.DriverError(f'the desktop profile did not pass or its runs disagree (outcome {result.get("outcome")!r}): fix the workload first')
    return reference, result


def safe_stem(path):
    return re.sub(r'[^A-Za-z0-9_-]', '-', Path(path).stem.split('.')[0])[:64] or 'headless'


def prepare_inputs(args, out):
    """(profile request file, tape (file, lab path) or None, scenario dict without the final hash filled, scenario stem)."""
    if args.scene:
        tape_file = Path(args.tape) if args.tape else None
        tape = load_tape(tape_file) if tape_file else None
        request = profile_request(args.scene, args.ticks, args.seed, tape, args.validation)
        request_file = out / 'profile-request.json'
        request_file.write_text(json.dumps(request, indent=1) + '\n')
        scenario = {'format': 'engine.headless-scenario@1', 'ticks': args.ticks, 'runs': 3, 'warmup_runs': 1, 'max_samples': 16, 'seed': args.seed}
        stem = f'headless-{args.ticks}-{args.seed}'[:64]
        pushed = None
        if tape_file:
            pushed = (tape_file, f'tapes/{safe_stem(tape_file)}.json')
            scenario['tape'] = {'path': pushed[1], 'sha256': L.sha256_file(tape_file)}
        scenario['expected'] = {'tick': args.ticks, 'state_hash': ZERO_HASH}
        return request_file, pushed, scenario, stem
    request_file = Path(args.request)
    request = load_json(request_file, 'profile request')
    scenario = load_json(args.scenario, 'scenario')
    seed = scenario.get('seed', 1)
    if request.get('scenario', {}).get('seed', 1) != seed or request.get('scenario', {}).get('ticks') != scenario.get('ticks'):
        raise D.DriverError('the profile request and the headless scenario disagree on ticks or seed')
    if request.get('validation', 'full') != args.validation:
        raise D.DriverError(f'the profile request\'s validation {request.get("validation", "full")!r} differs from --validation {args.validation!r}')
    pushed = None
    if scenario.get('tape'):
        tape_file = Path(args.tape) if args.tape else Path(args.project) / scenario['tape']['path']
        load_tape(tape_file)
        if L.sha256_file(tape_file) != scenario['tape']['sha256']:
            raise D.DriverError(f'{tape_file} does not match the scenario\'s tape sha256')
        pushed = (tape_file, scenario['tape']['path'])
    return request_file, pushed, scenario, safe_stem(args.scenario)


def main(argv=None):
    args = parse(argv)
    try:
        out = D.prepare_out(args.out)
        device = D.Device(args.platform, args.device, args.app, label='SPK-3-headless', wait_max=args.wait_max)
        cls = args.device_class or D.CLASS_FOR_PLATFORM[args.platform]
        if not args.dry_run:
            D.refuse_record_for(device, args)
        request_file, tape, scenario, stem = prepare_inputs(args, out)
        # 1. the desktop reference
        if args.dry_run:
            desktop_hash = ZERO_HASH
        else:
            desktop_hash, desktop = desktop_reference(args.engine, args.project, request_file)
            (out / 'desktop-profile.json').write_text(json.dumps(desktop, indent=1) + '\n')
        expected = scenario['expected']['state_hash']
        if expected != ZERO_HASH and expected != desktop_hash and not args.dry_run:
            raise D.DriverError(f'the scenario expects {expected}, the desktop reached {desktop_hash}')
        scenario['expected']['state_hash'] = desktop_hash
        # 2. the phone
        scenario_file = out / 'scenarios' / f'{stem}.json'
        scenario_file.parent.mkdir()
        scenario_file.write_text(json.dumps(scenario, indent=1) + '\n')
        checked(scenario, 'headless-scenario-1.json', 'the headless scenario')
        run_id = args.run_id or D.run_id_for('headless')
        lab_request = out / 'request.json'
        D.write_request(lab_request, run_id, 'headless_profile', HEADLESS_RUN_S, scenario=(scenario_file, f'scenarios/{stem}.json'),
                    validation=args.validation)
        if args.dry_run:
            print(f'# headless_profile of {args.scene or args.request} on {device.id} ({cls}); scenario {scenario_file}')
            print('\n'.join(device.launch_plan(lab_request, files=[scenario_file], tape=tape)))
            print(f'# then: pull_report.py --out {out}/lab --wait-complete {args.wait_s}, check-lab-report.py, headless.json, case.json')
            return 0
        device.launch_lab(lab_request, files=[scenario_file], tape=tape)
        report, message = device.pull(out / 'lab', wait_complete=args.wait_s)
        return conclude(args, device, cls, out, run_id, report, message, desktop_hash)
    except D.DeviceBusy as error:
        print(f'device-profile: {error}', file=sys.stderr)
        return D.BUSY
    except (D.DriverError, L.LabError, ValueError) as error:
        print(f'device-profile: {error}', file=sys.stderr)
        return 2


def conclude(args, device, cls, out, run_id, report, message, desktop_hash):
    problems = []
    if report is None:
        problems.append(f'no report.json was pulled: {message}')
    else:
        if report.get('error'):
            problems.append(f'the run reported error {report["error"]!r}')
        if not report.get('complete'):
            problems.append('the report is not complete')
        ok, summary = D.check_report(out / 'lab', 'headless_profile')
        if not ok:
            problems.append(f'check-lab-report.py failed:\n{summary}')
    headless = (report or {}).get('headless')
    phone_hashes = (headless or {}).get('state_hashes') or []
    if report is not None and not headless:
        problems.append('the report has no headless object')
    if headless and (not phone_hashes or any(h != desktop_hash for h in phone_hashes)):
        problems.append(f'the phone reached {phone_hashes}, the desktop {desktop_hash}')
    if headless and headless.get('passed') is not True:
        problems.append('the phone\'s own comparison with expected.state_hash did not pass')
    passed = not problems
    stats = ((headless or {}).get('statistics') or {}).get('tick.total') or {}
    summary = {'passed': passed, 'run_id': run_id, 'phone_state_hash': phone_hashes[0] if phone_hashes else None, 'desktop_state_hash': desktop_hash,
               'phone_state_hashes': phone_hashes, 'tick_p50_ms': stats.get('median_ms'), 'tick_p95_ms': stats.get('p95_ms'),
               'validation': args.validation, 'validation_policy': (headless or {}).get('validation_policy'), 'world_validation_share': (report or {}).get('world_validation_share'),
               'ticks': (headless or {}).get('ticks'), 'runs': (headless or {}).get('runs'), 'report_error': (report or {}).get('error'), 'problems': problems}
    (out / 'headless.json').write_text(json.dumps(summary, indent=2) + '\n')
    metrics = M.case_metrics('DL-HEADLESS', report, {}) if report is not None else {}
    thresholds = M.thresholds_for(cls, 'DL-HEADLESS')
    judged = M.problems('DL-HEADLESS', metrics, thresholds, cls)
    status = 'failed' if problems or judged else 'passed'
    D.write_case(out, 'DL-HEADLESS', status, 'auto', metrics, thresholds, device_class=cls, run_id=run_id, functional_problems=problems,
                 threshold_problems=judged)
    evidence = [out / 'case.json', out / 'headless.json'] + ([out / 'lab' / 'report.json'] if report is not None else [])
    print(f'DL-HEADLESS on {device.id} ({cls}): {status}; phone == desktop: {summary["phone_state_hash"] == desktop_hash}; tick_p95_ms={summary["tick_p95_ms"]}')
    for problem in problems + [f'threshold {j}' for j in judged]:
        print(f'  PROBLEM {problem}')
    if args.record:
        run_dir = Path(args.run_dir) if args.run_dir else out.parent
        D.record_case(args.record, args.device_id, 'DL-HEADLESS', status, 'auto', metrics, D.relative_evidence(evidence, run_dir), run_dir,
                      reason='; '.join(problems + judged) or None)
        print(f'  recorded in {args.record}')
    if problems:
        return 1
    return 1 if args.judge and judged else 0


def validation_arg(text):
    try:
        return L.parse_validation(text)
    except L.LabError as error:
        raise argparse.ArgumentTypeError(str(error))


def parse(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--platform', required=True, choices=L.PLATFORMS)
    p.add_argument('--device', required=True, help='adb serial or device/Simulator UDID')
    p.add_argument('--app', required=True)
    p.add_argument('--project', required=True, help='the project `engine profile` runs against')
    p.add_argument('--request', help='an `engine profile` request (with --scenario)')
    p.add_argument('--scenario', help='the engine.headless-scenario@1 for that request')
    p.add_argument('--scene', help='scene path in the project (with --ticks)')
    p.add_argument('--ticks', type=int)
    p.add_argument('--seed', type=int, default=1)
    p.add_argument('--tape', help='the local input tape file')
    p.add_argument('--validation', type=validation_arg, default='full', help='full or periodic:N (N 1 to 600) for the measured runs, on the phone and in the desktop reference request')
    p.add_argument('--out', required=True)
    p.add_argument('--class', dest='device_class', choices=acceptance.CLASSES)
    p.add_argument('--engine', default=str(D.REPO / 'target' / 'debug' / 'engine'))
    p.add_argument('--wait-s', type=float, default=200.0, help='seconds to wait for the phone to finish')
    p.add_argument('--run-id')
    p.add_argument('--record')
    p.add_argument('--device-id')
    p.add_argument('--run-dir')
    p.add_argument('--judge', action='store_true')
    p.add_argument('--wait-max', type=int, default=200, help='seconds to wait for the device lock before exit 75')
    p.add_argument('--dry-run', action='store_true')
    args = p.parse_args(argv)
    if bool(args.scene) == bool(args.request):
        p.error('give either --scene and --ticks, or --request and --scenario')
    if args.scene and not (args.ticks and 1 <= args.ticks <= 10000):
        p.error('--scene needs --ticks 1 to 10000')
    if args.request and not args.scenario:
        p.error('--request needs --scenario')
    if args.seed < 0:
        p.error('--seed must not be negative')
    return args


if __name__ == '__main__':
    sys.exit(main())
