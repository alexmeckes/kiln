#!/usr/bin/env python3
"""Compare scene edits or rendered HUD edits through a feedback session and one-shot commands."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, suppress
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import signal
import statistics
import subprocess
import time

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space
from evidence_storage import budget
from workshop_recheck_controls import verify_invalidation

workshop = runpy.run_path(str(Path(__file__).with_name('check-workshop-edit-loop.py')))
ROOT, SCENE, RULE = (workshop[key] for key in ('ROOT', 'SCENE', 'RULE'))
require = workshop['require']


@contextmanager
def client(engine, project, env, stderr):
    ownership = ({'creationflags': subprocess.CREATE_NEW_PROCESS_GROUP} if os.name == 'nt'
                 else {'start_new_session': True})
    child = subprocess.Popen([engine, 'feedback-session', '--project', project],
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, env=env, **ownership)

    reader = ThreadPoolExecutor(max_workers=1)

    def request(scenario, timeout=120000, captures=None):
        payload = {'scenario': scenario, 'timeout_ms': timeout}
        if captures is not None:
            payload['captures'] = captures
        message = json.dumps(payload).encode() + b'\n'
        child.stdin.write(message)
        child.stdin.flush()
        line = reader.submit(child.stdout.readline, 128 * 1024 * 1024 + 1024).result(timeout=5400)
        require(line.endswith(b'\n'), 'Session closed or returned an oversized reply')
        return json.loads(line)

    try:
        yield request
    finally:
        try:
            with suppress(BrokenPipeError):
                child.stdin.close()
            with suppress(subprocess.TimeoutExpired):
                child.wait(timeout=10)
        finally:
            # Interrupted cold builds can still have a compiler holding our pipes.
            if os.name == 'nt' and child.poll() is None:
                subprocess.run(['taskkill', '/PID', str(child.pid), '/T', '/F'], capture_output=True)
            elif os.name != 'nt':
                with suppress(ProcessLookupError):
                    os.killpg(child.pid, signal.SIGKILL)
            if child.poll() is None:
                child.kill()
            child.wait()
            reader.shutdown()
            child.stdout.close()


def session_control(command, _timeout, *, env, **_kwargs):
    """Use the ordinary control's input mutation after a first, unblocked request."""
    gate = Path(env['WORKSHOP_RECHECK_GATE'])
    scenario = json.loads(Path(command[command.index('--request') + 1]).read_bytes())
    with (gate / 'session.log').open('wb') as log, client(command[0], command[3], env, log) as ask:
        warming = gate / 'warming'
        warming.touch()
        try:
            first = ask(scenario)
            require(first['result']['passed'] and first['result']['build_route'] == 'cargo',
                    'Control must start on the normal build path')
        finally:
            warming.unlink()
        timeout_control = gate.name == 'invalidation-timeout'
        reply = ask(scenario, 4000 if timeout_control else 30000)
        if timeout_control:
            (gate / 'release').touch()
            fresh = ask(scenario)['result']
            require(fresh['passed'] and fresh['build_route'] == 'cargo', 'Timeout must discard the worker')
        if reply['ok']:
            require(reply['result']['build_route'] == 'reused', 'Control did not reuse its build')
        return subprocess.CompletedProcess(command, 0 if reply['ok'] else 1, json.dumps(reply).encode(), b'')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--owned-project', type=Path)
    parser.add_argument(
        '--engine',
        type=Path,
        default=ROOT / ('target/debug/engine.exe' if os.name == 'nt' else 'target/debug/engine'),
    )
    parser.add_argument('--hud', action='store_true', help='Compare 12 edited HUD PNGs, including CPU/capture switching')
    parser.add_argument('--check-invalidation', action='store_true')
    parser.add_argument('--keep-build-cache', action='store_true',
                        help='Retain the private Cargo cache for an immediate follow-up')
    args = parser.parse_args()
    out = args.output.resolve()
    project = (args.owned_project or out / 'project').resolve()
    require_build_space(out.parent)
    require(not project.is_relative_to(workshop['SOURCE']) and not workshop['SOURCE'].is_relative_to(project)
            and not out.is_relative_to(project), 'Use an isolated Workshop copy and output directory')
    out.mkdir()
    if not args.owned_project:
        workshop['copy_workshop'](project)
    originals = {f: (workshop['SOURCE'] / f).read_bytes() for f in (SCENE, RULE)}
    for f, source in originals.items():
        require((project / f).resolve(strict=True) == project / f and (project / f).read_bytes() == source,
                f'Expected an owned, unmodified Workshop {f}')
    last = dict(originals)
    env = {**os.environ, 'CARGO_NET_OFFLINE': 'true'}
    cargo_log = out / 'cargo.log'
    cargo_log.touch()
    if os.name == 'posix':
        shim = out / 'bin/cargo'
        shim.parent.mkdir()
        shim.write_text(
            '#!/bin/sh\nprintf "%s\\n" "$*" >> "$WORKSHOP_CARGO_LOG"\nexec "$WORKSHOP_REAL_CARGO" "$@"\n',
            encoding='utf-8',
        )
        shim.chmod(0o755)
        env.update(WORKSHOP_REAL_CARGO=shutil.which('cargo'), WORKSHOP_CARGO_LOG=str(cargo_log),
                   PATH=str(shim.parent) + os.pathsep + env['PATH'])
    engine = args.engine.resolve()
    report = {'passed': False, 'pairs': []}

    kind = 'hud' if args.hud else 'scene'

    def capture_request(png):
        return [{'at': 1, 'width': 801, 'height': 450, 'output': str(png)}]

    def checked_pixels(result, png):
        receipt = result['captures'][0]
        require(receipt['state_unchanged'] and
                receipt['png_sha256'] == hashlib.sha256(png.read_bytes()).hexdigest(),
                f'PNG or simulation state differs from receipt: {png}')
        return receipt['pixel_sha256']

    def write(path, data):
        require((project / path).read_bytes() == last[path], f'Concurrent change to {path}')
        (project / path).write_bytes(data)
        last[path] = data

    try:
        with (out / 'session.log').open('wb') as log:
            first_started = time.perf_counter()
            with client(engine, project, env, log) as ask:
                path, data, scenario = workshop['workload'](kind, 13, originals)
                write(path, data)
                if args.hud:
                    cpu = ask(scenario)['result']
                    require(cpu['passed'] and 'captures' not in cpu, 'CPU warmup failed')
                    invalid = ask(scenario, captures=[{'at': 1, 'width': 0, 'height': 450,
                                                       'output': str(out / 'invalid.png')}])
                    require(not invalid['ok'] and invalid['error']['code'] == 'invalid_feedback_capture'
                            and not (out / 'invalid.png').exists(), 'Invalid capture was admitted')
                    first_started = time.perf_counter()
                    first_png = out / 'first.png'
                    first = ask(scenario, captures=capture_request(first_png))['result']
                    first_finished = time.perf_counter()
                    checked_pixels(first, first_png)
                    require(first['scenario'] == cpu['scenario'], 'Capture changed CPU gameplay or save')
                    exists = ask(scenario, captures=capture_request(first_png))
                    require(not exists['ok'] and exists['error']['code'] == 'feedback_capture_exists',
                            'Existing PNG was accepted')
                    checked_pixels(first, first_png)
                    cpu_again = ask(scenario)['result']
                    require(cpu_again['build_route'] == 'reused' and 'captures' not in cpu_again
                            and cpu_again['scenario'] == cpu['scenario'], 'CPU after capture lost the worker or state')
                else:
                    first = ask(scenario)['result']
                    first_finished = time.perf_counter()
                report['first_seconds'] = first_finished - first_started
                report['first_native_cargo_ms'] = first['timings_ms']['native_cargo']
                report['first_compiled_artifacts'] = first['cargo_output']['messages']['compiled_artifacts']
                report['first_build_route'] = first['build_route']
                require(first['passed'] and first['build_route'] in ('cargo', 'publication'), 'First admission failed')
                for i in range(12):
                    path, data, scenario = workshop['workload'](kind, i, originals)
                    case = out / 'request.json'
                    case.write_text(json.dumps(scenario), encoding='utf-8')
                    pair = {}
                    states = []
                    timings = {}
                    pixels = []
                    for route in (('session', 'normal') if i % 2 else ('normal', 'session')):
                        write(path, originals[path])
                        cargo_before = cargo_log.stat().st_size
                        png = out / f'{route}-{i}.png'
                        captures = capture_request(png) if args.hud else None
                        command = [engine, 'feedback', '--project', project, '--request', case]
                        if args.hud and route == 'normal':
                            capture_file = out / 'captures.json'
                            capture_file.write_text(json.dumps(captures), encoding='utf-8')
                            command.extend(['--captures', capture_file])
                        start = time.perf_counter()
                        write(path, data)
                        if route == 'session':
                            result = ask(scenario, captures=captures)['result']
                            require(result['build_route'] == 'reused' and result['cargo_output'] is None,
                                    'Warm session went through Cargo')
                        else:
                            proc = workshop['run_owned'](command,
                                                         5400, stdout=subprocess.PIPE, stderr=log, env=env)
                            result = json.loads(proc.stdout)['result']
                            require(proc.returncode == 0 and result['cargo_output']['messages']['compiled_artifacts'] == 0,
                                    'Warm one-shot command failed or recompiled')
                        pair[route] = time.perf_counter() - start
                        timings[route] = result['timings_ms']
                        if os.name == 'posix':
                            cargo_invoked = cargo_log.stat().st_size > cargo_before
                            require(cargo_invoked == (route == 'normal'), f'Unexpected Cargo activity on {route}')
                        state = result['scenario']
                        require(result['passed'] and state['assertions'][0]['passed'] and state['continuation']['passed']
                                and state['continuation']['continued_input_frames'] == 1, 'Edited scene or save failed')
                        states.append((result['source_hash'], result['native_sha256'], state))
                        if args.hud:
                            pixels.append(checked_pixels(result, png))
                    require(states[0] == states[1], 'Session and one-shot results differ')
                    if args.hud:
                        require(pixels[0] == pixels[1] and (out / f'session-{i}.png').read_bytes()
                                == (out / f'normal-{i}.png').read_bytes(), 'Session and one-shot pixels differ')
                        require(not report['pairs'] or pixels[0] != report['pairs'][-1]['pixel_sha256'],
                                'HUD edit did not change the rendered pixels')
                        pair['pixel_sha256'] = pixels[0]
                    report['pairs'].append({**pair, 'state_hash': states[0][2]['state_hash'], 'timings_ms': timings})
                    print(i, pair, flush=True)
                report['medians'] = {k: statistics.median(v[k] for v in report['pairs']) for k in ('session', 'normal')}
                report['met_target'] = report['medians']['session'] < min(1.0, report['medians']['normal'])
                report['native_sha256'] = first['native_sha256']
                report['source_hash'] = first['source_hash']
                if args.check_invalidation:
                    write(SCENE, originals[SCENE])
                    path, data, scenario = workshop['workload']('rust', 0, originals)
                    write(path, data)
                    changed = ask(scenario)['result']
                    require(changed['passed'] and changed['build_route'] == 'cargo'
                            and changed['identities']['simulation'] != first['identities']['simulation'],
                            'Gameplay edit did not rebuild and run new behavior')
                    write(path, data + b'\ncompile_error!("Workshop rebuild control");\n')
                    rejected = ask(scenario)
                    require(not rejected['ok'] and rejected['error']['code'] == 'build_failed',
                            'Broken game code must fail without returning old behavior')
                    write(path, originals[path])
        if args.check_invalidation:
            report['invalidation'] = verify_invalidation(engine, project, out, env, session_control, check_timeout=True)
        report['correctness_passed'] = True
    finally:
        try:
            workshop['restore'](project, originals, last)
        finally:
            report['cleanup'] = finish_proof(project, keep_cache=args.keep_build_cache)
            report['evidence_budget'] = budget()
            report['passed'] = (report.get('correctness_passed', False) and report.get('met_target', False)
                                and not report['cleanup'].get('cleanup_failed') and report['evidence_budget']['within_budget'])
            (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
            require(not report['cleanup'].get('cleanup_failed'), str(report['cleanup']))
    require(report['met_target'], f'Session missed the one-second target: {report["medians"]}')
    require(report['passed'], 'Inspect the session report')


if __name__ == '__main__':
    main()
