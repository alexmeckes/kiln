#!/usr/bin/env python3
"""Measure first project builds from an existing counter fixture, without new game rules.

Fresh private Cargo output is compile-cold; registry/toolchain/OS caches remain.
Use an explicit completed donor only when testing the private cache seed path.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import sys
import time

from build_storage import allocated_bytes, finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('desktop_proof', ROOT / 'scripts/check-desktop-export.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
SOURCE_NAMES = ('Cargo.toml', 'Cargo.lock', 'engine.toml', 'rust-toolchain.toml', '.cargo',
                'game', 'app_native', 'app_web', 'scenes', 'tests', 'assets')


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def phases(path):
    result = []
    for line in path.read_text().splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if isinstance(event, dict) and event.get('engine_progress') and event.get('status') == 'ended':
            result.append({'phase': event['phase'], 'seconds': event['seconds']})
    return result


def copy_fixture(source, project):
    """The authored fixture is retained; compiler outputs/publications never copy here."""
    require((source / 'engine.toml').is_file(), 'Use an existing engine project fixture')
    require((source / 'game/src/lib.rs').is_file(), 'Expected the existing counter game')
    content = (source / 'game/src/lib.rs').read_text()
    require('my_game.counter@1' in content and 'ENGINE_PROJECT_AUTHORING_ID' in content,
            'Use a current existing counter fixture with both application identities')
    source_bytes = 0
    for name in SOURCE_NAMES:
        path = source / name
        if path.is_symlink():
            raise ValueError(f'Source fixture contains a symlink: {path}')
        if path.is_dir():
            for item in path.rglob('*'):
                require(not item.is_symlink(), f'Source fixture contains a symlink: {item}')
                if item.is_file():
                    source_bytes += item.stat().st_size
        elif path.is_file():
            source_bytes += path.stat().st_size
    require(source_bytes <= 32 * 1024 ** 2, 'Use the bounded existing counter fixture (maximum 32 MiB)')
    project.mkdir()
    for name in SOURCE_NAMES:
        path = source / name
        if path.is_dir():
            shutil.copytree(path, project / name, ignore=shutil.ignore_patterns('target', '.engine'))
        elif path.is_file():
            shutil.copy2(path, project / name)
    return source_bytes


def check_refusals(engine, fixture, donor, output, environment):
    """Real CLI cache admission; build-only Cargo stub prevents cold compilation."""
    import fcntl
    output.mkdir()
    shim = output / 'bin'
    shim.mkdir()
    real_cargo = shutil.which('cargo')
    require(real_cargo, 'Cargo is required for metadata during refusal probes')
    cargo = shim / 'cargo'
    cargo.write_text('''#!/usr/bin/env python3
import json, os, sys
arguments = sys.argv[1:]
with open(os.environ['ENGINE_PROOF_CARGO_LOG'], 'a') as log:
    log.write(json.dumps({'arguments': arguments, 'build_stubbed': 'build' in arguments}) + '\\n')
if 'build' in arguments:
    sys.stderr.write('Intentional cache-admission probe: compiler execution disabled.\\n')
    sys.exit(91)
os.execv(os.environ['ENGINE_PROOF_REAL_CARGO'], [os.environ['ENGINE_PROOF_REAL_CARGO'], *arguments])
''')
    cargo.chmod(0o755)
    env = dict(environment, PATH=str(shim) + os.pathsep + environment.get('PATH', ''),
               ENGINE_PROOF_REAL_CARGO=real_cargo, ENGINE_PROOF_CARGO_LOG=str(output / 'cargo.jsonl'))
    report = {'passed': False,
              'scope': 'Real CLI cache refusal with real Cargo metadata and intentionally stubbed Cargo build; no rustc or successful cold-fallback completion claim',
              'cases': [], 'storage_cleanup': []}
    projects = []
    try:
        for name, expected in [('busy', 'cache_seed_source_busy'),
                               ('stale', 'cache_seed_source_stale'),
                               ('mismatch', 'cache_seed_inputs_mismatch'),
                               ('self', 'cache_seed_same_project')]:
            folder = output / name
            folder.mkdir()
            project = folder / 'project'
            copy_fixture(fixture, project)
            projects.append(project)
            source = donor
            if name == 'stale':
                source = folder / 'synthetic-stale-donor'
                copy_fixture(fixture, source)
                projects.append(source)
                (source / '.engine/target').mkdir(parents=True)
                (source / '.engine/build.lock').touch()
                save(source / '.engine/build-status-dev.json',
                     {'status': 'ready', 'profile': 'dev', 'source_hash': '0' * 64})
            elif name == 'mismatch':
                with (project / 'Cargo.toml').open('a') as manifest:
                    manifest.write('\n# Cache refusal probe: changed manifest input.\n')
            elif name == 'self':
                source = project
            env['ENGINE_BUILD_CACHE_SOURCE'] = str(source)
            with (donor / '.engine/build.lock').open('r+') as lock:
                if name == 'busy':
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                with (folder / 'result.json').open('w') as stdout, (folder / 'stderr.log').open('w') as stderr:
                    result = desktop.run_owned([engine, 'build', '--project', project, '--profile', 'dev'],
                                               120, env=env, stdout=stdout, stderr=stderr)
            value = json.loads((folder / 'result.json').read_text())
            require(result.returncode != 0 and value.get('ok') is False
                    and value['error']['code'] == 'build_failed',
                    f'{name}: refusal did not proceed to the intentionally failing Cargo build')
            receipts = []
            for line in (folder / 'stderr.log').read_text().splitlines():
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if isinstance(event, dict) and event.get('phase') == 'build_cache_seed' and 'receipt' in event:
                    receipts.append(event['receipt'])
            require(len(receipts) == 1 and receipts[0].get('status') == 'skipped'
                    and receipts[0].get('reason') == expected, f'{name}: unexpected cache receipt {receipts}')
            require(not (project / '.engine/target').exists(), f'{name}: refused seed created compiler output')
            report['cases'].append({'name': name, 'passed': True, 'receipt': receipts[0],
                                     'cargo_build_stubbed': True})
        report['passed'] = True
    finally:
        for project in projects:
            cleanup = finish_proof(project)
            report['storage_cleanup'].append({'project': str(project), **cleanup})
            if 'cleanup_failed' in cleanup:
                report['passed'] = False
        save(output / 'report.json', report)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixture', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--label', default='compile-cold')
    parser.add_argument('--cache-source', type=Path, help='Explicit completed donor for the safe private seed path')
    parser.add_argument('--multiplier', type=int,
                        help='Change only the existing counter speed multiplier before timing; assert its known output')
    parser.add_argument('--keep-build-cache', action='store_true')
    parser.add_argument('--check-refusals', action='store_true',
                        help='After success, exercise busy/stale/mismatch/self refusal through real CLI admission and stubbed Cargo builds (POSIX)')
    parser.add_argument('--max-cache-gib', type=float, default=8)
    args = parser.parse_args()
    require(0 < args.max_cache_gib <= 32, '--max-cache-gib must be positive and at most 32')
    require(args.multiplier is None or 1 <= args.multiplier <= 1000,
            '--multiplier must be between 1 and 1000')
    require(not args.check_refusals or args.cache_source is not None,
            '--check-refusals requires --cache-source')
    output, engine = args.output.resolve(), args.engine.resolve()
    output.mkdir(parents=True, exist_ok=False)
    project = output / 'project'
    environment = dict(os.environ)
    # No implicit ambient donor may turn an intended compile-cold condition warm.
    environment.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    if args.cache_source:
        environment['ENGINE_BUILD_CACHE_SOURCE'] = str(args.cache_source.resolve())
    report = {'format': 'engine-first-run-builds-v1', 'passed': False, 'label': args.label,
              'fixture': str(args.fixture.resolve()), 'project': str(project),
              'engine_sha256': sha(engine), 'machine': {'platform': platform.platform(), 'logical_cpus': os.cpu_count()},
              'started_at_unix': time.time(), 'commands': [], 'checks': [],
              'method': {'clock': 'perf_counter_ns wall time', 'profile': 'dev',
                         'compile_cold': 'Destination project has no .engine/target before build',
                         'cache_source': str(args.cache_source.resolve()) if args.cache_source else None,
                         'retained_caches': 'Cargo registry, pinned toolchain, OS page and GPU driver caches are untouched',
                         'scope': 'One existing counter workload; first coherent native/Wasm publication, complete declared replay and saves',
                         'concurrent_load': 'Task builders are coordinated serially; unrelated OS applications are not controlled. Load averages include the measured compiler work.',
                         'browser': 'Not measured by this harness; use a separate real-browser proof'}}

    def call(label, command, *, envelope=True):
        print(f'{args.label}: {label}; logs: {output / (label + ".stderr.log")}', file=sys.stderr, flush=True)
        load_before = list(os.getloadavg()) if hasattr(os, 'getloadavg') else None
        start = time.perf_counter_ns()
        stdout_path, stderr_path = output / (label + '.json'), output / (label + '.stderr.log')
        with stdout_path.open('w') as stdout, stderr_path.open('w') as stderr:
            result = desktop.run_owned(command, 1800, env=environment, stdout=stdout, stderr=stderr)
        elapsed = (time.perf_counter_ns() - start) / 1e9
        row = {'name': label, 'seconds': elapsed, 'exit_code': result.returncode,
               'stdout': str(stdout_path), 'stderr': str(stderr_path), 'phases': phases(stderr_path),
               'load_average_before_1_5_15m': load_before,
               'load_average_after_1_5_15m': list(os.getloadavg()) if hasattr(os, 'getloadavg') else None}
        report['commands'].append(row)
        save(output / 'report.json', report)
        require(result.returncode == 0, f'{label} failed; inspect retained logs')
        value = json.loads(stdout_path.read_text())
        if envelope:
            require(value.get('ok') is True, f'{label} did not return a successful envelope')
            return value['result']
        return value

    def engine_call(label, *arguments):
        return call(label, [engine, *arguments, '--project', project])

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('First-run proof cancelled')

    signal.signal(signal.SIGTERM, interrupted)
    try:
        require_build_space(output)
        report['source_copy_bytes'] = copy_fixture(args.fixture.resolve(), project)
        if args.multiplier is not None:
            source = project / 'game/src/lib.rs'
            original = source.read_text()
            pattern = r'counter\.speed \* (?:(\d+)\.0 \* )?context\.input'
            matches = list(re.finditer(pattern, original))
            require(len(matches) == 1, 'Expected the existing counter speed expression exactly once')
            previous = int(matches[0].group(1) or 1)
            source.write_text(re.sub(pattern, f'counter.speed * {args.multiplier}.0 * context.input',
                                     original, count=1))
            report['counter_edit'] = {'previous_multiplier': previous, 'multiplier': args.multiplier,
                                      'before_sha256': hashlib.sha256(original.encode()).hexdigest(),
                                      'after_sha256': sha(source), 'timed': False}
        donor = None
        if args.cache_source:
            donor = call('donor-status', [engine, 'build-status', '--project', args.cache_source.resolve()])
            require(donor['stale'] is False and donor['status'] == 'ready', 'Use a current ready donor')
        require(not (project / '.engine').exists(), 'Cold destination already has build state')
        built = engine_call('first-build', 'build', '--profile', 'dev')
        report['build'] = {key: built.get(key) for key in
                           ('build_id', 'source_hash', 'identities', 'profile', 'artifact_actions',
                            'cargo_output', 'successful_build_timings_ms', 'build_cache_seed')}
        if args.cache_source:
            require(built.get('build_cache_seed', {}).get('status') == 'seeded',
                    'Requested cache donor was not seeded; inspect build_cache_seed receipt')
            if sha(project / 'game/src/lib.rs') != sha(args.cache_source.resolve() / 'game/src/lib.rs'):
                require(built['identities']['simulation'] != donor['identities']['simulation'],
                        'Changed counter code reused the donor simulation identity')
        target = project / '.engine/target'
        report['cache_bytes'] = allocated_bytes(target)
        require(report['cache_bytes'] <= args.max_cache_gib * 1024 ** 3,
                'Owned cache exceeded byte budget; stop before creating another condition')
        report['payload_bytes'] = {'native': Path(built['native']).stat().st_size,
                                   'wasm': (Path(built['web']) / 'pkg/engine_web_bg.wasm').stat().st_size,
                                   'publications': allocated_bytes(project / '.engine/builds')}
        repeated = engine_call('unchanged-build', 'build', '--profile', 'dev')
        require(repeated['build_id'] == built['build_id'] and repeated['build_reused'] is True,
                'Unchanged repeat did not reuse the verified publication')
        require(all(action == 'reused' for action in repeated['artifact_actions'].values()),
                'Unchanged repeat unexpectedly compiled or packaged')
        suite = engine_call('suite', 'test-suite')
        require(suite['case_count'] > 0, 'The existing fixture must declare at least one scenario')
        simulation = call('simulation', ['node', ROOT / 'scripts/verify-simulation.mjs',
                           '--project', project, '--build', output / 'first-build.json',
                           '--suite', output / 'suite.json', '--output', output / 'simulation'], envelope=False)
        require(simulation['passed'] is True, 'Complete native/Wasm replay or serialized saves failed')
        report['simulation'] = json.loads((output / 'simulation/report.json').read_text())
        if args.multiplier is not None:
            request = json.loads((project / 'tests/advance.scenario.json').read_text())
            counter_assertions = [item for item in request['assertions']
                                  if item['path'].endswith('/my_game.counter@1/value')]
            require(len(counter_assertions) == 1 and request['ticks'] == 60,
                    'Expected the existing 60-frame counter scenario')
            path = counter_assertions[0]['path']
            lower, upper = .99 * args.multiplier, 1.01 * args.multiplier
            request['assertions'] += [{'path': path, 'op': 'gt', 'value': lower},
                                      {'path': path, 'op': 'lt', 'value': upper}]
            save(output / 'expected-counter-request.json', request)
            expected = engine_call('expected-counter', 'scenario', '--request', output / 'expected-counter-request.json')
            require(expected['passed'] is True, 'Compiled factory did not implement the requested counter multiplier')
            report['counter_edit']['expected_value_bounds'] = {'greater_than': lower, 'less_than': upper}
        report['first_build_plus_verified_replay_seconds'] = sum(row['seconds'] for row in report['commands']
                                                                   if row['name'] in ('first-build', 'suite', 'simulation', 'expected-counter'))
        final = engine_call('final-status', 'build-status')
        require(final['stale'] is False and final['build_id'] == built['build_id'],
                'Source changed while measuring; the result cannot be accepted')
        if args.check_refusals:
            report['cache_refusals'] = check_refusals(engine, args.fixture.resolve(), args.cache_source.resolve(),
                                                      output / 'refusals', environment)
            require(report['cache_refusals']['passed'], 'Cache refusal probe failed; inspect its report')
        report['checks'] = ['fresh_destination_target', 'coherent_native_wasm_publication',
                            'unchanged_publication_reuse', 'complete_declared_suite',
                            'exact_complete_native_wasm_state', 'native_and_wasm_json_save_continuation',
                            'native_save_loaded_in_wasm', 'final_source_and_build_freshness', 'cache_byte_budget']
        if args.multiplier is not None:
            report['checks'].append('requested_counter_behavior')
        if args.check_refusals:
            report['checks'].append('cache_refusal_continues_to_cargo_stub')
        report['passed'] = True
    except (Exception, KeyboardInterrupt) as error:
        report['error'] = str(error)
    finally:
        report['storage_cleanup'] = finish_proof(project, keep_cache=args.keep_build_cache)
        if 'cleanup_failed' in report['storage_cleanup']:
            report['passed'] = False
        save(output / 'report.json', report)
    print(json.dumps({'passed': report['passed'], 'report': str(output / 'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
