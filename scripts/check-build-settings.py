#!/usr/bin/env python3
"""Verify stable job settings and guarded build reuse on a copy of an existing fixture."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import sys
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('first_run', ROOT / 'scripts/check-first-run-builds.py')
first = importlib.util.module_from_spec(spec)
spec.loader.exec_module(first)


def with_project_jobs(manifest, jobs):
    """Return engine.toml bytes whose [build].jobs is `jobs`.

    `engine new` serializes the whole manifest, so a starter has a [build] table
    and appending a second one would be invalid TOML that no proof could get past.
    """
    header = re.search(rb'^\[build\][ \t]*$', manifest, re.MULTILINE)
    if header is None:
        return manifest + b'\n[build]\njobs=%d\n' % jobs
    following = re.search(rb'^\[', manifest[header.end():], re.MULTILINE)
    end = header.end() + following.start() if following else len(manifest)
    table = manifest[header.end():end]
    line = re.compile(rb'^jobs[ \t]*=[ \t]*\d+[ \t]*$', re.MULTILINE)
    table = line.sub(b'jobs=%d' % jobs, table) if line.search(table) else b'\njobs=%d' % jobs + table
    return manifest[:header.end()] + table + manifest[end:]


def self_test():
    # The first case is what `engine new` writes. The table after [build] must keep its own key.
    starter = b'name = "counter"\n\n[build]\njobs = 2\n\n[other]\njobs = 9\n'
    first.require(with_project_jobs(starter, 3) == b'name = "counter"\n\n[build]\njobs=3\n\n[other]\njobs = 9\n',
                  'A scaffolded [build] table was not edited in place')
    first.require(with_project_jobs(b'name = "x"\n', 3) == b'name = "x"\n\n[build]\njobs=3\n',
                  'A manifest without [build] did not gain the table')
    first.require(with_project_jobs(b'[build]\n\n[other]\njobs = 9\n', 3) == b'[build]\njobs=3\n\n[other]\njobs = 9\n',
                  'A [build] table without jobs did not gain the key')
    print('check-build-settings self-test passed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--self-test', action='store_true', help='Check the manifest edit only; builds nothing')
    parser.add_argument('--fixture', type=Path)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--keep-build-cache', action='store_true')
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if args.fixture is None or args.output is None:
        parser.error('--fixture and --output are required unless --self-test is given')
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    project = output / 'project'
    report = {'passed': False, 'project': str(project), 'commands': [], 'checks': [],
              'scope': 'Existing counter source copy, real native/Wasm builds and iteration verification; no new game or device evidence'}
    environment = dict(os.environ)
    environment.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    real_cargo = shutil.which('cargo')
    first.require(real_cargo, 'Cargo is required')
    shim = output / 'bin'
    shim.mkdir()
    cargo = shim / 'cargo'
    cargo.write_text('''#!/usr/bin/env python3
import json, os, sys
with open(os.environ['ENGINE_PROOF_CARGO_LOG'], 'a') as log:
    log.write(json.dumps({'arguments':sys.argv[1:], 'jobs':os.environ.get('CARGO_BUILD_JOBS'),
                              'target_dir_env':os.environ.get('CARGO_TARGET_DIR'),
                              'project_in_cargo_variables':[key for key, value in os.environ.items()
                                                            if key.startswith('CARGO_')
                                                            and os.environ['ENGINE_PROOF_PROJECT'] in value]}) + '\\n')
os.execv(os.environ['ENGINE_PROOF_REAL_CARGO'], [os.environ['ENGINE_PROOF_REAL_CARGO'], *sys.argv[1:]])
''')
    cargo.chmod(0o755)
    cargo_log = output / 'cargo.jsonl'
    environment.update(PATH=str(shim) + os.pathsep + environment.get('PATH', ''),
                       ENGINE_PROOF_REAL_CARGO=real_cargo, ENGINE_PROOF_CARGO_LOG=str(cargo_log),
                       ENGINE_PROOF_PROJECT=str(project))

    def call(label, arguments, *, jobs=None, extra=None):
        env = dict(environment)
        env.pop('CARGO_BUILD_JOBS', None)
        if jobs is not None:
            env['CARGO_BUILD_JOBS'] = jobs
        env.update(extra or {})
        command = [str(args.engine.resolve()), *map(str, arguments)]
        start = time.perf_counter()
        print(label, flush=True)
        with (output / f'{label}.json').open('w') as stdout, (output / f'{label}.stderr.log').open('w') as stderr:
            result = first.desktop.run_owned(command, 1800, env=env, stdout=stdout, stderr=stderr)
        value = json.loads((output / f'{label}.json').read_text())
        report['commands'].append({'label': label, 'seconds': time.perf_counter() - start,
                                   'exit_code': result.returncode, 'caller_jobs': jobs})
        first.require(result.returncode == 0 and value.get('ok'), f'{label}: see retained result/error')
        return value['result']

    def refused(label, arguments, extra):
        # A failing command: the engine must exit non-zero with a structured error.
        env = dict(environment)
        env.update(extra)
        command = [str(args.engine.resolve()), *map(str, arguments)]
        print(label, flush=True)
        with (output / f'{label}.json').open('w') as stdout, (output / f'{label}.stderr.log').open('w') as stderr:
            result = first.desktop.run_owned(command, 300, env=env, stdout=stdout, stderr=stderr)
        value = json.loads((output / f'{label}.json').read_text())
        first.require(result.returncode != 0 and value.get('ok') is False, f'{label}: expected a refusal')
        return value['error']

    def compile_children(offset=0):
        rows = [json.loads(line) for line in cargo_log.read_text().splitlines()[offset:]]
        return [row for row in rows if any(op in row['arguments'] for op in ['build', 'test'])]

    def status(label, **kwargs):
        return call(label, ['build-status', '--project', project], **kwargs)

    def changed_file(label, path, change):
        # Only this proof-owned source copy is changed; never mutate the input fixture.
        original = path.read_bytes()
        candidate = change(original)
        first.require(candidate != original, f'{label}: the probe left the file unchanged')
        path.write_bytes(candidate)
        try:
            changed = status(label)
            first.require(changed['stale'] and changed['rebuild_plan']['native']
                          and changed['rebuild_plan']['wasm'], f'{label}: changed input was reused')
            first.require(any(row['path'] == 'project/' + str(path.relative_to(project))
                              for row in changed['invalidation']['changed_inputs']),
                          f'{label}: missing actionable input path')
            report['checks'].append({'name': label, 'passed': True})
        finally:
            first.require(path.read_bytes() == candidate, f'{label}: concurrent edit; original retained in input fixture, refusing overwrite')
            path.write_bytes(original)

    try:
        require_build_space(output)
        report['copied_source_bytes'] = first.copy_fixture(args.fixture.resolve(), project)
        report['source_fixture'] = str(args.fixture.resolve())
        built = call('initial-build', ['build', '--project', project, '--profile', 'dev'], jobs='2')
        first.require(built['build_settings']['jobs'] == 2, 'Expected the fixture default job setting')
        for index, jobs in enumerate([None, '1', '7', 'invalid']):
            current = status(f'caller-jobs-{index}', jobs=jobs)
            first.require(current['status'] == 'ready' and current['stale'] is False
                          and current['build_id'] == built['build_id']
                          and current['current_source_hash'] == built['source_hash'],
                          'Caller job environment invalidated the same publication')
        offset = len(cargo_log.read_text().splitlines())
        reused = call('repeat-build', ['build', '--project', project, '--profile', 'dev'])
        commands = [json.loads(line) for line in cargo_log.read_text().splitlines()[offset:]]
        first.require(reused['build_reused'] and reused['artifact_actions'] ==
                      {'native': 'reused', 'wasm': 'reused', 'web': 'reused'}, 'Repeat did not reuse the complete bundle')
        first.require(not any('build' in row['arguments'] or 'rustc' in row['arguments'] for row in commands),
                      'Repeat invoked a Cargo compilation')
        report['checks'].append({'name': 'caller-job-variants-and-repeat-reuse', 'passed': True,
                                 'repeat_cargo_commands': commands})
        offset = len(cargo_log.read_text().splitlines())
        override = call('repeat-build-job-override', ['build', '--project', project, '--profile', 'dev'],
                        extra={'ENGINE_BUILD_JOBS': '4'})
        first.require(override['build_reused'] and override['build_id'] == built['build_id']
                      and override['identities'] == built['identities']
                      and override['build_settings'] == built['build_settings']
                      and override['build_settings']['jobs'] == 2,
                      'ENGINE_BUILD_JOBS changed the build identity or settings')
        first.require(not compile_children(offset), 'ENGINE_BUILD_JOBS reuse invoked a Cargo compilation')
        offset = len(cargo_log.read_text().splitlines())
        for label, value in [('zero', '0'), ('too-many', '65'), ('text', 'abc'), ('empty', '')]:
            error = refused(f'invalid-build-jobs-{label}', ['build', '--project', project, '--profile', 'dev'],
                            {'ENGINE_BUILD_JOBS': value})
            first.require(error['code'] == 'invalid_build_jobs' and error['details'] ==
                          {'variable': 'ENGINE_BUILD_JOBS', 'actual': value, 'minimum': 1, 'maximum': 64},
                          f'ENGINE_BUILD_JOBS={value!r} was not refused with invalid_build_jobs')
        first.require(not compile_children(offset), 'An invalid ENGINE_BUILD_JOBS reached a Cargo compilation')
        report['checks'].append({'name': 'job-override-keeps-identity-and-rejects-invalid-values', 'passed': True})
        changed_file('source-change', project / 'game/src/lib.rs', lambda text: text + b'\n// freshness probe\n')
        changed_file('dependency-manifest-change', project / 'Cargo.toml', lambda text: text + b'\n# freshness probe\n')
        changed_file('lock-change', project / 'Cargo.lock', lambda text: text + b'\n# freshness probe\n')
        changed_file('project-job-setting-change', project / 'engine.toml', lambda text: with_project_jobs(text, 3))
        flags = status('compiler-flags-change', extra={'RUSTFLAGS': '--cfg engine_build_settings_probe'})
        first.require(flags['stale'] and flags['rebuild_plan']['native'] and flags['rebuild_plan']['wasm'],
                      'Compiler flag change did not invalidate both targets')
        first.require(any(row['key'] == 'environment/RUSTFLAGS'
                          for row in flags['invalidation']['configuration_changes']['changed_inputs']),
                      'Compiler change lacks a named configuration diagnostic')
        first.require('engine_build_settings_probe' not in json.dumps(flags['invalidation']),
                      'Diagnostic disclosed compiler values')
        report['checks'].append({'name': 'compiler-flags-change', 'passed': True})
        restored = status('restored-status')
        first.require(restored['status'] == 'ready' and not restored['stale'], 'Restored inputs are not fresh')
        verified = call('iteration', ['verify', '--project', project, '--mode', 'iteration',
                                      '--output', output / 'iteration'], jobs='7')
        first.require(verified['passed'], 'Iteration/native-Wasm/save verification failed')
        compiled = compile_children()
        first.require(compiled and all(row['jobs'] == '2' and 'build.jobs=2' in row['arguments'] for row in compiled),
                      'Cargo execution did not use the fingerprinted job limit')
        first.require(all('--target-dir' in row['arguments'] and row['target_dir_env'] is None for row in compiled),
                      'An engine-managed Cargo child lacks --target-dir or carries CARGO_TARGET_DIR')
        # Compiler caches key on every CARGO_* variable, so a project path in one costs every crate its entry.
        first.require(not any(row['project_in_cargo_variables'] for row in compiled),
                      'A CARGO_* variable of an engine-managed Cargo child names the project')
        report['checks'].append({'name': 'native-wasm-iteration-and-actual-cargo-settings', 'passed': True,
                                 'compile_and_test_commands': len(compiled)})
        offset = len(cargo_log.read_text().splitlines())
        call('job-override-test', ['test', '--project', project], extra={'ENGINE_BUILD_JOBS': '4'})
        tested = compile_children(offset)
        first.require(tested and all('build.jobs=4' in row['arguments'] and 'build.jobs=2' not in row['arguments']
                                     and row['jobs'] == '2' and '--target-dir' in row['arguments']
                                     and row['target_dir_env'] is None for row in tested),
                      'ENGINE_BUILD_JOBS child lacks build.jobs=4, the project CARGO_BUILD_JOBS or --target-dir')
        report['checks'].append({'name': 'job-override-cargo-child', 'passed': True, 'commands': tested})
        report['build_id'] = built['build_id']
        report['passed'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        if project.exists():
            report['storage'] = ({'kept_for_followup': True} if args.keep_build_cache else finish_proof(project))
            if 'cleanup_failed' in report['storage']:
                report['passed'] = False
        first.save(output / 'report.json', report)
    first.require(report['passed'], 'Verification or cleanup failed')


if __name__ == '__main__':
    main()
