#!/usr/bin/env python3
"""Shadow replay of the release validation policy (docs/validation-policy.md, "Shadow replay").

Replays an input under `Periodic { every: N }` and under Full and fails when Periodic masked a
fault that Full sees, which is the one thing a clean-state comparison cannot show: a cross-entity
or whole-world violation written and repaired between two Full points.

Inputs (one or more, combined):
  --scenario FILE        an engine scenario request (`engine scenario`/`engine profile` scenario)
  --scene S --ticks T    a scene of --project, stepped T ticks with --seed (default 1) and --tape
  --lab-report DIR       a pulled lab `trace` run (report.json and its pushed tapes/*.json) with --scene
For each input and each N of --every, one `engine profile` request (runs 1, warmup_runs 0, validation
periodic N): its reference is Full and its measured run is the policy.

Exit 1 when
  - Full faults and the policy does not (a masked fault: the step is printed);
  - the policy faults outside [full_step, full_step + N - 1], or faults while Full does not;
  - state_hash or snapshot_digest differ and neither faults, or differ on the prefix before the
    first fault (both re-run for first_fault - 1 ticks);
  - `engine profile` itself fails for a case.
Fault messages are not compared. Exit 2 on bad arguments. Standard library only.

A --scenario input is normalised for `engine profile` and each change is listed on its case in
verdict.json: `ui_observations` and `assertions` are removed (profiling refuses the former; the
shadow compares faults and hashes, not assertions), and `ticks` over 10,000 is capped at 10,000
with `actions`, `device_inputs` (both by `hold`) and `checkpoint_at` trimmed to the cap. A normalised
case is a full case.

  check-validation-shadow.py --engine BIN --project DIR --every 7,300 --output NEW_DIR INPUT...
  check-validation-shadow.py --self-test --engine BIN [--output NEW_DIR]
"""
import argparse
import copy
import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space
from proof_process import start_process_group, stop_process_group

HERE = Path(__file__).resolve().parents[1]
FIXTURES = HERE / 'fixtures' / 'validation-shadow'
MAX_TICKS = 10_000
MAX_EVERY = 600
PLACEHOLDER_ASSERTIONS = [{'path': '/tick', 'op': 'gte', 'value': 0}]
PROFILE_TIMEOUT_S = 1200


class UsageError(Exception):
    """Bad arguments or an unreadable input: exit 2."""


class EngineError(Exception):
    """`engine profile` failed for one case: that case fails, the run goes on."""


# -- inputs ------------------------------------------------------------------------------------

def load_json(path, what):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError) as error:
        raise UsageError(f'{what} {path}: {error}')


def dense_actions(tape, ticks):
    """The tape's first `ticks` inputs as a scenario's compact `actions` (neutral runs become one
    `hold`); equal tick for tick to `InputTape::expand` and to device-profile.py's `dense_actions`."""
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


def trim_actions(actions, ticks):
    """`actions` or `device_inputs` (compact frames with an optional `hold`) cut after `ticks` ticks."""
    out, used = [], 0
    for frame in actions:
        hold = frame.get('hold', 1)
        if used + hold <= ticks:
            out.append(frame)
            used += hold
        else:
            if ticks > used:
                out.append({**frame, 'hold': ticks - used})
            break
        if used == ticks:
            break
    return out


def trim_inputs(scenario, ticks):
    """Trim the scenario's `actions` and `device_inputs` to `ticks` in place: `engine profile` refuses
    device_inputs that expand past `ticks` (invalid_device_inputs)."""
    for key in ('actions', 'device_inputs'):
        if scenario.get(key) is not None:
            scenario[key] = trim_actions(scenario[key], ticks)


def normalise(scenario):
    """(a scenario request `engine profile` accepts, {stripped, truncated_from}) for a scenario request."""
    out = copy.deepcopy(scenario)
    stripped = []
    if out.pop('ui_observations', None):
        stripped.append('ui_observations')
    if out.get('assertions'):
        stripped.append('assertions')
    out['assertions'] = copy.deepcopy(PLACEHOLDER_ASSERTIONS)  # a request needs one; it always holds
    out.pop('response', None)
    truncated_from = None
    if out['ticks'] > MAX_TICKS:
        truncated_from = out['ticks']
        out['ticks'] = MAX_TICKS
        trim_inputs(out, MAX_TICKS)
    if out.get('checkpoint_at') is not None and out['checkpoint_at'] > out['ticks']:
        out.pop('checkpoint_at')
        stripped.append('checkpoint_at')
    return out, {'stripped': stripped, 'truncated_from': truncated_from}


def load_tape(path):
    tape = load_json(path, 'tape')
    if tape.get('format') != 'engine.input-tape@1' or not isinstance(tape.get('frames'), list):
        raise UsageError(f'tape {path}: not an engine.input-tape@1')
    return tape


def cases_from_args(args):
    """[(name, scenario request, notes)] for every input the arguments name."""
    cases = []
    for file in args.scenario or []:
        scenario, notes = normalise(load_json(file, 'scenario'))
        cases.append((Path(file).name.split('.')[0], scenario, notes))
    if args.lab_report:
        if not args.scene:
            raise UsageError('--lab-report needs --scene')
        report_dir = Path(args.lab_report)
        report = load_json(report_dir / 'report.json', 'lab report')
        if report.get('error') is not None:
            raise UsageError(f'{report_dir}: the run reported error {report["error"]!r}')
        completed = (report.get('ticks') or {}).get('completed')
        if not isinstance(completed, int) or completed < 1:
            raise UsageError(f'{report_dir}: report has no ticks.completed')
        tapes = sorted((report_dir / 'tapes').glob('*.json'))
        if len(tapes) != 1:
            raise UsageError(f'{report_dir}/tapes: expected exactly one pushed tape, found {len(tapes)}')
        ticks = min(completed, MAX_TICKS)
        scenario = scene_scenario(args.scene, ticks, args.seed, load_tape(tapes[0]))
        notes = {'stripped': [], 'truncated_from': completed if completed > MAX_TICKS else None}
        cases.append((report_dir.name, scenario, notes))
    if args.scene and not args.lab_report:
        if not args.ticks or not 1 <= args.ticks <= MAX_TICKS:
            raise UsageError(f'--scene needs --ticks 1 to {MAX_TICKS}')
        tape = load_tape(args.tape) if args.tape else None
        cases.append((Path(args.scene).name.split('.')[0], scene_scenario(args.scene, args.ticks, args.seed, tape),
                      {'stripped': [], 'truncated_from': None}))
    if not cases:
        raise UsageError('give at least one input: --scenario, --scene and --ticks, or --lab-report and --scene')
    return cases


def scene_scenario(scene, ticks, seed, tape):
    return {'path': scene, 'mode': 'scene', 'ticks': ticks, 'seed': seed,
            'actions': dense_actions(tape, ticks), 'assertions': copy.deepcopy(PLACEHOLDER_ASSERTIONS)}


# -- the engine --------------------------------------------------------------------------------

def run_command(command, timeout=None):
    with start_process_group(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as child:
        try:
            stdout, stderr = child.communicate(timeout=timeout)
            return subprocess.CompletedProcess(command, child.returncode, stdout, stderr)
        finally:
            stop_process_group(child)


def profile(engine, project, scenario, every, work):
    """(Full evidence, policy evidence) of one `engine profile` request: the reference is Full and the
    one measured run takes `Periodic { every }`. Each is {tick, fault, state_hash, snapshot_digest}."""
    request = {'scenario': scenario, 'runs': 1, 'warmup_runs': 0, 'max_samples': 0, 'validation': {'periodic': every}}
    work.mkdir(parents=True, exist_ok=True)
    file = work / 'request.json'
    file.write_text(json.dumps(request))
    try:
        run = run_command([str(engine), 'profile', '--project', str(project), '--request', str(file)],
                             timeout=PROFILE_TIMEOUT_S)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise EngineError(f'engine profile did not run: {error}')
    try:
        envelope = json.loads(run.stdout)
    except ValueError:
        raise EngineError(f'engine profile printed no JSON (exit {run.returncode}): {run.stderr.strip()[-300:]}')
    if not envelope.get('ok'):
        raise EngineError(f'engine profile failed (exit {run.returncode}): {json.dumps(envelope.get("error", envelope))[:400]}')
    return evidence_of(envelope['result'])


def evidence_of(result):
    """(Full, policy) evidence of a profile result."""
    keys = ('tick', 'fault', 'state_hash', 'snapshot_digest')
    full = {key: result['reference'].get(key) for key in keys}
    run = result['runs'][0]['result']
    return full, {key: run.get(key) for key in keys}


# -- the comparator ----------------------------------------------------------------------------

def compare(full, policy, every, prefix):
    """The verdict of one case: {verdict, step, detail}. `prefix(ticks)` re-runs both policies for
    `ticks` ticks and returns their evidence, the same shape as the two arguments."""
    full_fault, policy_fault = full['fault'] is not None, policy['fault'] is not None
    if full_fault and not policy_fault:
        return {'verdict': 'masked', 'step': full['tick'],
                'detail': f'Full faulted at step {full["tick"]}; periodic:{every} ran clean to step {policy["tick"]}'}
    if policy_fault and not full_fault:
        return {'verdict': 'policy_fault_without_full', 'step': policy['tick'],
                'detail': f'periodic:{every} faulted at step {policy["tick"]} and Full did not'}
    if full_fault:
        low, high = full['tick'], full['tick'] + every - 1
        if not low <= policy['tick'] <= high:
            return {'verdict': 'fault_outside_window', 'step': policy['tick'],
                    'detail': f'periodic:{every} faulted at step {policy["tick"]}, outside [{low}, {high}]'}
        clean_ticks = full['tick'] - 1
        if clean_ticks < 1:
            return {'verdict': 'ok', 'step': full['tick'], 'detail': f'both fault in window [{low}, {high}]; no prefix'}
        before_full, before_policy = prefix(clean_ticks)
        if before_full['fault'] is not None or before_policy['fault'] is not None:
            return {'verdict': 'prefix_difference', 'step': clean_ticks,
                    'detail': f'a fault inside the {clean_ticks}-tick prefix (Full {before_full["fault"] is not None}, policy {before_policy["fault"] is not None})'}
        differs = hash_differences(before_full, before_policy)
        if differs:
            return {'verdict': 'prefix_difference', 'step': clean_ticks, 'detail': f'{differs} differ on the {clean_ticks}-tick prefix'}
        return {'verdict': 'ok', 'step': full['tick'], 'detail': f'both fault in window [{low}, {high}]; prefix of {clean_ticks} ticks equal'}
    differs = hash_differences(full, policy)
    if differs:
        return {'verdict': 'hash_difference', 'step': full['tick'], 'detail': f'{differs} differ after {full["tick"]} ticks'}
    return {'verdict': 'ok', 'step': full['tick'], 'detail': f'clean, equal after {full["tick"]} ticks'}


def hash_differences(a, b):
    return ' and '.join(key for key in ('state_hash', 'snapshot_digest') if a[key] != b[key])


# -- running cases -----------------------------------------------------------------------------

def prefix_scenario(scenario, ticks):
    """`scenario` cut to its first `ticks` ticks (the prefix re-run before a first fault)."""
    shorter = {**scenario, 'ticks': ticks}
    trim_inputs(shorter, ticks)
    if shorter.get('checkpoint_at') is not None and shorter['checkpoint_at'] > ticks:
        shorter.pop('checkpoint_at')
    return shorter


def run_case(engine, project, name, scenario, notes, every, work):
    case = {'input': name, 'every': every, **notes}
    try:
        full, policy = profile(engine, project, scenario, every, work / 'main')

        def prefix(ticks):
            return profile(engine, project, prefix_scenario(scenario, ticks), every, work / 'prefix')

        case.update(compare(full, policy, every, prefix))
        case['full'], case['policy'] = full, policy
    except EngineError as error:
        case.update({'verdict': 'engine_error', 'step': None, 'detail': str(error)})
    return case


def run_cases(engine, project, cases, everys, output):
    results = []
    for name, scenario, notes in cases:
        for every in everys:
            case = run_case(engine, project, name, scenario, notes, every, output / 'work' / f'{name}-{every}')
            results.append(case)
            changed = ''.join(f' [{what}]' for what in case['stripped']) + (f' [truncated from {case["truncated_from"]}]' if case['truncated_from'] else '')
            print(f'{"ok  " if case["verdict"] == "ok" else "FAIL"} {name} every={every}: {case["verdict"]}: {case["detail"]}{changed}')
    shutil.rmtree(output / 'work', ignore_errors=True)
    return results


def write_verdict(output, results, **extra):
    failed = [case for case in results if case['verdict'] != 'ok']
    verdict = {'format': 'engine.validation-shadow@1', 'passed': not failed, 'cases': results, **extra}
    (output / 'verdict.json').write_text(json.dumps(verdict, indent=1) + '\n')
    return verdict


def new_output(path):
    """The output directory: it must not exist or must be empty."""
    output = Path(path) if path else Path(tempfile.mkdtemp(prefix='validation-shadow-'))
    if output.exists() and (not output.is_dir() or any(output.iterdir())):
        raise UsageError(f'{output} exists and is not an empty directory (pass a new directory)')
    output.mkdir(parents=True, exist_ok=True)
    return output


# -- self-test ---------------------------------------------------------------------------------

def evidence(tick, fault=None, state='a' * 64, digest='b' * 64):
    return {'tick': tick, 'fault': fault, 'state_hash': state, 'snapshot_digest': digest}


def self_test_canned():
    """[(case name, expected verdict, actual verdict)] for canned profile results through the comparator."""
    def fail(_):
        raise AssertionError('the comparator re-ran a prefix it did not need')

    def prefix_of(full, policy):
        return lambda ticks: (full, policy)

    out = []

    def check(name, expected, full, policy, every=7, prefix=fail):
        out.append((name, expected, compare(full, policy, every, prefix)['verdict']))

    check('clean', 'ok', evidence(600), evidence(600))
    check('masked', 'masked', evidence(41, 'dangling link'), evidence(600))
    check('late', 'fault_outside_window', evidence(41, 'x'), evidence(48, 'y'))
    check('last step of the window', 'ok', evidence(41, 'x'), evidence(47, 'y'),
          prefix=prefix_of(evidence(40), evidence(40)))
    check('early', 'fault_outside_window', evidence(41, 'x'), evidence(40, 'y'))
    check('policy fault without Full', 'policy_fault_without_full', evidence(600), evidence(12, 'y'))
    check('hash difference', 'hash_difference', evidence(600), evidence(600, state='c' * 64))
    check('snapshot difference', 'hash_difference', evidence(600), evidence(600, digest='c' * 64))
    check('prefix hash difference', 'prefix_difference', evidence(41, 'x'), evidence(44, 'y'),
          prefix=prefix_of(evidence(40), evidence(40, state='c' * 64)))
    check('fault in the first step has no prefix', 'ok', evidence(1, 'x'), evidence(1, 'y'))
    return out


def self_test_normalise():
    """[(case name, expected, actual)] for scenario normalisation."""
    base = {'path': 'scenes/main.scene.json', 'ticks': 12_000, 'seed': 3, 'checkpoint_at': 11_000,
            'actions': [{'actions': {'a': 1.0}, 'hold': 5_000}, {'actions': {}, 'hold': 4_000}, {'actions': {'b': 1.0}, 'hold': 3_000}],
            'assertions': [{'path': '/tick', 'op': 'eq', 'value': 12_000}],
            'ui_observations': [{'x': 1}], 'response': {'x': 1}}
    capped, notes = normalise(base)
    ui_only, ui_notes = normalise({**base, 'ticks': 60, 'checkpoint_at': 30, 'actions': [{'actions': {}, 'hold': 60}]})
    # `engine profile` refuses device_inputs that expand past `ticks` (invalid_device_inputs), so the cap
    # and the prefix re-run trim them by `hold` like `actions`.
    device = {key: value for key, value in base.items() if key != 'actions'}
    device['device_inputs'] = [{'sample': {'keys': ['KeyD']}, 'hold': 7_000}, {'sample': {}, 'hold': 5_000}]
    device_capped, _ = normalise(device)
    device_prefix = prefix_scenario(device_capped, 40)
    return [
        ('ticks capped', 10_000, capped['ticks']),
        ('truncated_from listed', 12_000, notes['truncated_from']),
        ('actions trimmed to the cap', 10_000, sum(frame.get('hold', 1) for frame in capped['actions'])),
        ('checkpoint_at over the cap dropped', False, 'checkpoint_at' in capped),
        ('stripped listed', ['ui_observations', 'assertions', 'checkpoint_at'], notes['stripped']),
        ('profile refuses neither field', True, 'ui_observations' not in capped and capped['assertions'] == PLACEHOLDER_ASSERTIONS and 'response' not in capped),
        ('ui_observations scenario keeps its ticks', 60, ui_only['ticks']),
        ('ui_observations scenario not truncated', None, ui_notes['truncated_from']),
        ('ui_observations scenario keeps checkpoint_at', 30, ui_only['checkpoint_at']),
        ('ui_observations stripped', ['ui_observations', 'assertions'], ui_notes['stripped']),
        ('device_inputs trimmed to the cap', 10_000, sum(frame.get('hold', 1) for frame in device_capped['device_inputs'])),
        ('device_inputs trimmed on the prefix', 40, sum(frame.get('hold', 1) for frame in device_prefix['device_inputs'])),
        ('actions trimmed on the prefix', 40, sum(frame.get('hold', 1) for frame in prefix_scenario(capped, 40)['actions'])),
    ]


def fixture_project(destination):
    """Copy the self-test sources into an owned directory and point them at this SDK."""
    shutil.copytree(FIXTURES / 'project', destination)
    for name in ('engine.toml', 'Cargo.toml', 'game/Cargo.toml', 'app_native/Cargo.toml', 'app_web/Cargo.toml'):
        file = destination / name
        file.write_text(file.read_text().replace('@ENGINE@', str(HERE.parent)))
    return destination


def self_test(args):
    if not args.engine or not Path(args.engine).is_file():
        raise UsageError('--self-test needs --engine BIN (the invalid fixture runs through the real engine)')
    output = new_output(args.output)
    require_build_space(output)
    project = fixture_project(output / 'fixture-project')
    try:
        return run_self_test(args, output, project)
    finally:
        cleanup = finish_proof(project)
        if cleanup.get('cleanup_failed'):
            raise UsageError(f'cleaning the self-test build cache failed: {cleanup["cleanup_failed"]}')


def run_self_test(args, output, project):
    built = run_command([str(args.engine), 'build', '--project', str(project), '--profile', 'dev'])
    if built.returncode != 0:
        raise UsageError(f'building the fixture project failed (exit {built.returncode}): {(built.stdout + built.stderr)[-600:]}')
    rows = [(f'canned: {name}', expected, actual) for name, expected, actual in self_test_canned()]
    rows += [(f'normalise: {name}', expected, actual) for name, expected, actual in self_test_normalise()]
    spec = load_json(FIXTURES / 'expected.json', 'fixture expectations')
    for want in spec['cases']:
        scenario, notes = normalise(load_json(FIXTURES / f'{want["scenario"]}.scenario.json', 'fixture scenario'))
        case = run_case(args.engine, project, want['scenario'], scenario, notes, want['every'], output / 'work' / f'{want["scenario"]}-{want["every"]}')
        expected = [want['verdict'], want.get('step', case['step'])]
        rows.append((f'engine: {want["scenario"]} every={want["every"]} is {want["verdict"]}', expected, [case['verdict'], case['step']]))
    # The normalised forms are accepted by `engine profile`: the fixture scene under a 12,000-tick
    # scenario with ui_observations, run through the same path as a game scenario.
    long_scenario = {**load_json(FIXTURES / 'valid.scenario.json', 'valid fixture scenario'), 'ticks': 12_000,
                     'ui_observations': [{'kind': 'unused'}], 'assertions': [{'path': '/tick', 'op': 'eq', 'value': 12_000}]}
    scenario, notes = normalise(long_scenario)
    long_case = run_case(args.engine, project, 'long', scenario, notes, 7, output / 'work' / 'long')
    rows.append(('engine: capped ui_observations scenario is a valid profile request', ['ok', 10_000, ['ui_observations', 'assertions'], 12_000],
                 [long_case['verdict'], long_case['step'], long_case['stripped'], long_case['truncated_from']]))
    # The same for device_inputs (neutral here: the fixture binds no device input): the capped scenario
    # and a prefix re-run of it are both accepted by `engine profile`.
    device_scenario = {key: value for key, value in long_scenario.items() if key != 'actions'}
    device_scenario['device_inputs'] = [{'sample': {'keys': ['KeyD']}, 'hold': 12_000}]
    scenario, notes = normalise(device_scenario)
    device_case = run_case(args.engine, project, 'device', scenario, notes, 7, output / 'work' / 'device')
    rows.append(('engine: capped device_inputs scenario is a valid profile request', ['ok', 10_000, 12_000],
                 [device_case['verdict'], device_case['step'], device_case['truncated_from']]))
    try:
        full, policy = profile(args.engine, project, prefix_scenario(scenario, 40), 7, output / 'work' / 'device-prefix')
        prefix_result = [full['tick'], full['fault'], policy['tick'], policy['fault']]
    except EngineError as error:
        prefix_result = str(error)
    rows.append(('engine: device_inputs prefix is a valid profile request', [40, None, 40, None], prefix_result))
    shutil.rmtree(output / 'work', ignore_errors=True)
    bad = 0
    for name, expected, actual in rows:
        good = expected == actual
        bad += not good
        print(f'{"ok  " if good else "FAIL"} {name}' + ('' if good else f': expected {expected!r}, got {actual!r}'))
    # The invalid fixture must make the script itself exit 1 naming the masked step.
    script = run_command([sys.executable, str(Path(__file__).resolve()), '--engine', args.engine, '--project', str(project),
                             '--scenario', str(FIXTURES / f'{spec["script"]["scenario"]}.scenario.json'), '--every', str(spec['script']['every']),
                             '--output', str(output / 'script-run')])
    named = f'Full faulted at step {spec["script"]["step"]}' in script.stdout
    print(f'{"ok  " if script.returncode == 1 and named else "FAIL"} script: invalid fixture exits 1 naming the masked step '
          f'(exit {script.returncode}{"" if named else ", step not named"})')
    bad += not (script.returncode == 1 and named)
    write_verdict(output, [], self_test={'rows': len(rows) + 1, 'failed': bad})
    print(f'self-test: {"PASSED" if not bad else f"FAILED ({bad})"} ({len(rows) + 1} cases)')
    return 1 if bad else 0


# -- main --------------------------------------------------------------------------------------

def parse(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--engine', help='the engine binary (cargo build -p engine_cli)')
    p.add_argument('--project', help='the project `engine profile` runs against')
    p.add_argument('--scenario', action='append', metavar='FILE', help='an engine scenario request (repeatable)')
    p.add_argument('--scene', help='scene path in the project (with --ticks or --lab-report)')
    p.add_argument('--ticks', type=int)
    p.add_argument('--seed', type=int, default=1)
    p.add_argument('--tape', help='an engine.input-tape@1 file (with --scene and --ticks)')
    p.add_argument('--lab-report', metavar='DIR', help='a pulled lab trace run (with --scene)')
    p.add_argument('--every', default='7,300', help='comma-separated N of Periodic { every } (1 to 600; default 7,300)')
    p.add_argument('--output', help='a new directory for verdict.json (a temporary directory when omitted)')
    p.add_argument('--self-test', action='store_true', help='canned verdicts plus the invalid fixture through --engine; exit 0 only when all match')
    args = p.parse_args(argv)
    try:
        args.everys = [int(n) for n in args.every.split(',')]
    except ValueError:
        p.error('--every is a comma-separated list of integers')
    if not args.everys or any(not 1 <= n <= MAX_EVERY for n in args.everys):
        p.error(f'--every values must be 1 to {MAX_EVERY}')
    if args.seed < 0:
        p.error('--seed must not be negative')
    if not args.self_test and not (args.engine and args.project):
        p.error('--engine and --project are required')
    return args


def main(argv=None):
    args = parse(argv)
    try:
        if args.self_test:
            return self_test(args)
        if not Path(args.engine).is_file():
            raise UsageError(f'{args.engine} not found (cargo build -p engine_cli --locked -j2 in a build slot)')
        if not Path(args.project).is_dir():
            raise UsageError(f'{args.project} is not a directory')
        cases = cases_from_args(args)
        output = new_output(args.output)
        results = run_cases(args.engine, args.project, cases, args.everys, output)
        verdict = write_verdict(output, results, engine=str(args.engine), project=str(args.project), every=args.everys)
        print(f'shadow: {"PASSED" if verdict["passed"] else "FAILED"} ({sum(case["verdict"] == "ok" for case in results)}/{len(results)} cases ok); {output}/verdict.json')
        return 0 if verdict['passed'] else 1
    except UsageError as error:
        print(f'check-validation-shadow: {error}', file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())
