#!/usr/bin/env python3
"""Public serve/dev browser lifecycle proof on one copied existing counter fixture.

Owns one private target, browser children and service process groups. Parent-only
termination is checked before group cleanup, so cleanup cannot hide an orphan.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import platform
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.request

from build_storage import allocated_bytes, finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('first_run', ROOT / 'scripts/check-first-run-builds.py')
first_run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(first_run)


def processes(group):
    result = subprocess.run(['ps', '-axo', 'pid=,ppid=,pgid=,command='],
                            capture_output=True, text=True, check=True)
    rows = []
    for line in result.stdout.splitlines():
        parts = line.strip().split(None, 3)
        if len(parts) == 4 and int(parts[2]) == group:
            rows.append(dict(zip(('pid', 'ppid', 'pgid', 'command'),
                                 [int(parts[0]), int(parts[1]), int(parts[2]), parts[3]])))
    return rows


def available_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def record_service_stderr(stream, log, timing_path, errors):
    """Timestamp existing progress messages without polling the project service."""
    try:
        with timing_path.open('w') as timing:
            for line in stream:
                observed = {'observed_at_unix_ns': time.time_ns(), 'line': line.rstrip('\n')}
                try:
                    observed['event'] = json.loads(line)
                except ValueError:
                    pass
                log.write(line)
                log.flush()
                timing.write(json.dumps(observed) + '\n')
                timing.flush()
    except (OSError, ValueError, UnicodeError) as error:
        errors.append(str(error))


def require_owned_project(project):
    """Resume only a copied proof with a successful, explicitly retained cache."""
    marker = json.loads((project / '.engine/serve-workflow-owner.json').read_text())
    first_run.require(marker.get('format') == 'engine-serve-workflow-owner-v1',
                      'Missing owned-proof marker')
    prior = json.loads(Path(marker['report']).read_text())
    first_run.require(prior.get('format') == 'engine-serve-workflow-v1'
                      and prior.get('passed') is True
                      and prior.get('fixture') is not None
                      and Path(prior.get('project', '')).resolve() == project
                      and prior.get('storage_cleanup', {}).get('skipped', '').startswith(
                          'Explicit --keep-build-cache'),
                      'Existing project must be this helper\'s successful retained source copy')


def wait_ready(process, url, timeout=120):
    began = time.monotonic()
    while time.monotonic() - began < timeout:
        first_run.require(process.poll() is None, f'Public wrapper exited early: {process.returncode}')
        try:
            with urllib.request.urlopen(url + '/api/reload', timeout=2) as response:
                value = json.load(response)
            if value.get('ok') and value['result'].get('status') == 'ready':
                return value['result']
        except (OSError, ValueError):
            pass
        time.sleep(.2)
    raise TimeoutError('Public wrapper did not expose a ready project service')


def stop_parent(process, row, signum):
    row['before_parent_signal'] = processes(process.pid)
    row['signal'] = signal.Signals(signum).name
    row['signal_scope'] = 'wrapper PID only; no process-group signal before observation'
    began = time.monotonic()
    process.send_signal(signum)
    process.wait(timeout=10)
    remaining = processes(process.pid)
    while remaining and time.monotonic() - began < 10:
        time.sleep(.1)
        remaining = processes(process.pid)
    row['shutdown_seconds'] = time.monotonic() - began
    row['wrapper_exit_code'] = process.returncode
    row['after_parent_signal'] = remaining
    row['parent_only_shutdown_passed'] = not remaining
    address = row['url'].removeprefix('http://').split(':')
    with socket.socket() as sock:
        sock.settimeout(1)
        row['port_closed'] = sock.connect_ex((address[0], int(address[1]))) != 0
    first_run.require(not remaining, 'Owned service remained after parent-only termination')
    first_run.require(row['port_closed'], 'Service port remained open after parent-only termination')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--fixture', type=Path)
    source.add_argument('--existing-project', type=Path,
                        help='Reuse this task-owned copied fixture/cache for a before/after comparison')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--keep-build-cache', action='store_true')
    parser.add_argument('--warm-samples', type=int, default=0,
                        help='Measure 1–10 warm dev edits before the ordinary failure/recovery checks')
    args = parser.parse_args()
    first_run.require(os.name == 'posix', 'This process-lifecycle proof currently requires POSIX ps/signals')
    first_run.require(0 <= args.warm_samples <= 10, '--warm-samples must be 0–10')
    output, engine = args.output.resolve(), args.engine.resolve()
    output.mkdir(parents=True, exist_ok=False)
    project = args.existing_project.resolve() if args.existing_project else output / 'project'
    report = {'format': 'engine-serve-workflow-v1', 'passed': False,
              'engine_sha256': first_run.sha(engine),
              'fixture': str(args.fixture.resolve()) if args.fixture else None,
              'project': str(project), 'warm_samples': args.warm_samples,
              'machine': {'platform': platform.platform(), 'logical_cpus': os.cpu_count(),
                          'load_average_before_1_5_15m': list(os.getloadavg())},
              'scope': ('Public dev warm edits and parent-only shutdown; ' if args.warm_samples else
                        'Public serve launch and parent-only shutdown; public dev code watch; ')
                       + 'real Chrome WebGL/WebGPU submissions, failed compilation retains the live last-good factory, then recovery. No GPU completion, physical input, audio or arbitrary plugin descendant claim.',
              'commands': [], 'services': []}
    environment = dict(os.environ)
    environment.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    service = None
    cleanup_authorized = False
    recorder = None
    recorder_errors = []
    handles = []
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Serve workflow cancelled')
    signal.signal(signal.SIGTERM, interrupted)
    try:
        require_build_space(output)
        if args.fixture:
            first_run.copy_fixture(args.fixture.resolve(), project)
            cleanup_authorized = True
            (project / '.engine').mkdir(exist_ok=True)
            first_run.save(project / '.engine/serve-workflow-owner.json',
                           {'format': 'engine-serve-workflow-owner-v1',
                            'report': str(output / 'report.json')})
        else:
            require_owned_project(project)
            cleanup_authorized = True
            first_run.require((project / 'engine.toml').is_file()
                              and (project / '.engine/target').is_dir(),
                              'Use the retained copied fixture/private target from this comparison')
        source = (project / 'game/src/lib.rs').read_text()
        match = first_run.re.search(r'counter\.speed \* (?:(\d+)\.0 \* )?context\.input', source)
        first_run.require(match is not None, 'Expected existing counter expression')
        multiplier = int(match.group(1) or 1)
        build_command = [engine, 'build', '--project', project, '--profile', 'dev']
        print('Building one copied fixture; logs: ' + str(output / 'build.stderr.log'), flush=True)
        began = time.monotonic()
        with (output / 'build.json').open('w') as stdout, (output / 'build.stderr.log').open('w') as stderr:
            result = first_run.desktop.run_owned(build_command, 1800, env=environment, stdout=stdout, stderr=stderr)
        report['commands'].append({'command': list(map(str, build_command)), 'exit_code': result.returncode,
                                   'seconds': time.monotonic() - began})
        first_run.require(result.returncode == 0, 'Initial coherent build failed')
        built = json.loads((output / 'build.json').read_text())
        first_run.require(built.get('ok'), 'Initial build envelope failed')
        report['initial_build'] = built['result']
        report['private_target_bytes_before_workflow'] = allocated_bytes(project / '.engine/target')
        for mode in (('dev',) if args.warm_samples else ('serve', 'dev')):
            port = available_port()
            url = f'http://127.0.0.1:{port}'
            command = [engine, mode, '--project', project, '--port', port]
            if mode == 'serve':
                command.extend(['--web', ROOT / 'web'])
            row = {'mode': mode, 'command': list(map(str, command)), 'url': url, 'fallback_group_cleanup': False}
            report['services'].append(row)
            stdout = (output / f'{mode}.stdout.log').open('w')
            stderr = (output / f'{mode}.stderr.log').open('w')
            handles.extend((stdout, stderr))
            service = subprocess.Popen(list(map(str, command)), cwd=ROOT, env=environment,
                                       start_new_session=True, stdout=stdout,
                                       stderr=subprocess.PIPE if args.warm_samples else stderr,
                                       text=bool(args.warm_samples))
            if args.warm_samples:
                recorder = threading.Thread(target=record_service_stderr,
                                            args=(service.stderr, stderr, output / 'dev-timings.jsonl',
                                                  recorder_errors), daemon=True)
                recorder.start()
            row['wrapper_pid'] = service.pid
            row['ready_status'] = wait_ready(service, url)
            row['ready_processes'] = processes(service.pid)
            first_run.require(any(p['ppid'] == service.pid and '--parent-watch' in p['command']
                                  for p in row['ready_processes']), 'No directly watched compiled service observed')
            browser_command = ['node', ROOT / 'scripts/check-serve-workflow-browser.mjs', '--url', url,
                               '--project', project, '--output', output / f'{mode}-browser',
                               '--mode', 'warm' if args.warm_samples else mode,
                               '--multiplier', multiplier]
            if args.warm_samples:
                browser_command.extend(['--samples', args.warm_samples])
            with (output / f'{mode}-browser.stdout.log').open('w') as browser_out, (output / f'{mode}-browser.stderr.log').open('w') as browser_err:
                result = first_run.desktop.run_owned(browser_command, 900, env=environment,
                                                     stdout=browser_out, stderr=browser_err)
            first_run.require(result.returncode == 0, f'{mode} browser workflow failed; inspect browser report')
            row['browser'] = json.loads((output / f'{mode}-browser/report.json').read_text())
            # Distinct parent-only termination routes; neither signals the child/group.
            stop_parent(service, row, signal.SIGTERM if mode == 'serve' else signal.SIGKILL)
            if recorder:
                recorder.join(timeout=5)
                first_run.require(not recorder.is_alive(), 'Service diagnostic recorder did not stop')
                first_run.require(not recorder_errors, f'Diagnostic capture failed: {recorder_errors}')
                recorder = None
            service = None
            first_run.save(output / 'report.json', report)
        report['private_target_bytes_after_workflow'] = allocated_bytes(project / '.engine/target')
        report['passed'] = True
    except (Exception, KeyboardInterrupt) as error:
        report['error'] = str(error)
    finally:
        if service is not None:
            report['services'][-1]['fallback_group_cleanup'] = True
            try:
                os.killpg(service.pid, signal.SIGTERM)
                service.wait(timeout=5)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                pass
            try:
                os.killpg(service.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            try:
                service.wait(timeout=5)
                report['services'][-1]['after_fallback_cleanup'] = processes(service.pid)
            except (OSError, subprocess.SubprocessError) as error:
                report['services'][-1]['cleanup_error'] = str(error)
        if recorder:
            recorder.join(timeout=5)
            if recorder.is_alive():
                recorder_errors.append('Diagnostic recorder remained alive after bounded teardown')
        if recorder_errors:
            report['diagnostic_capture_errors'] = recorder_errors
            report['passed'] = False
        for handle in handles:
            handle.close()
        report['storage_cleanup'] = (finish_proof(project, keep_cache=args.keep_build_cache)
                                     if cleanup_authorized else
                                     {'skipped': 'Project ownership was not admitted; no cleanup attempted'})
        if 'cleanup_failed' in report['storage_cleanup']:
            report['passed'] = False
        report['machine']['load_average_after_1_5_15m'] = list(os.getloadavg())
        first_run.save(output / 'report.json', report)
    print(json.dumps({'passed': report['passed'], 'report': str(output / 'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
