#!/usr/bin/env python3
"""Prove Workshop's physics2d opt-out with real native/Wasm compilers and saves.

Copies only the existing Workshop sources. No gameplay is generated or edited.
The default-on control reuses the existing Engine Lab
fixture. Neither check establishes browser rendering or device behavior.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

from build_storage import finish_proof, require_build_space
from verify_resume import copy_authored_fixture

ROOT = Path(__file__).resolve().parent.parent


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / 'scripts' / filename)
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value


workshop = module('workshop_proof', 'check-native-authoring.py')
first = module('first_run_proof', 'check-first-run-builds.py')
DENIED_CRATES = {'engine_physics2d', 'rapier2d', 'parry2d'}


def resolve_fixture_lock(project, *features):
    """Prepare a modified wrapper graph before checking locked engine commands."""
    subprocess.run(['cargo', 'metadata', '--offline', '--format-version', '1', *features],
                   cwd=project, stdout=subprocess.DEVNULL, check=True)


def copy_fixture(project, source, *, disabled):
    manifest_text = (source / 'engine.toml').read_text()
    declared = json.loads(re.search(r'^tests\s*=\s*(\[.*\])$', manifest_text, re.M)[1])
    if disabled:
        workshop.require_workshop_suite(declared)
    copy_authored_fixture(source, project)
    config = project / 'engine.toml'
    text = config.read_text()
    text = re.sub(r'^engine_path\s*=.*$', f'engine_path = {json.dumps(str(ROOT))}', text, flags=re.M)
    config.write_text(text)
    # Resolve SDK paths from the source fixture before moving it into evidence.
    for relative in ('game/Cargo.toml', 'app_native/Cargo.toml', 'app_web/Cargo.toml'):
        path = project / relative
        text = path.read_text()
        text = re.sub(r'path = "(\.\./\.\./\.\./crates/[^"]+)"',
                      lambda match: 'path = ' + json.dumps(str((source / Path(relative).parent / match[1]).resolve())), text)
        if not disabled and relative.startswith('app_'):
            # Make the default-on control depend on the host's feature selection.
            # Workshop already opts out in its authored wrapper manifests.
            text, count = re.subn(r'(engine_runtime\s*=\s*\{[^}\n]*)(\})',
                                  r'\1, default-features = false \2', text)
            workshop.require(count == 1, f'Expected one runtime dependency in {relative}')
        path.write_text(text)
    if disabled:
        workshop.require((project / 'prefabs/marble.prefab.json').is_file(),
                         'Workshop unit tests require the authored marble prefab')
    else:
        resolve_fixture_lock(project, '--features', 'engine_cli/physics2d,engine_web/physics2d')
    return declared


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--timeout', type=int, default=3600)
    parser.add_argument('--keep-build-cache', action='store_true')
    args = parser.parse_args()
    output = args.output.resolve()
    project = output / 'project'
    control = output / 'default-on-project'
    workshop.require(args.engine.resolve().is_file(), 'Build the current CLI first')
    workshop.require(not output.is_relative_to(ROOT / 'examples/workshop-game'),
                     'Evidence must be outside the source fixture')
    output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'scope': __doc__, 'commands': [], 'project': str(project),
              'engine_sha256': first.sha(args.engine.resolve())}
    environment = dict(os.environ)
    environment.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    workshop.require(not environment.get('RUSTC_WRAPPER') and not environment.get('RUSTC_WORKSPACE_WRAPPER'),
                     'Unset compiler wrappers so the proof can record actual compiler invocations')
    compiler_log = output / 'rustc.jsonl'
    # A native wrapper preserves Cargo's dynamic-library search environment.
    # macOS strips DYLD_* when a shebang launches /usr/bin/env or system Python,
    # which makes rust-lld fail before it can link Wasm.
    wrapper = output / ('record-rustc.exe' if os.name == 'nt' else 'record-rustc')
    wrapper_source = output / 'record-rustc.rs'
    wrapper_source.write_text(r'''use std::{env, fs::OpenOptions, io::Write, process::Command};
fn main() {
    let mut arguments = env::args_os().skip(1);
    let compiler = arguments.next().expect("rustc path");
    let arguments: Vec<_> = arguments.collect();
    let value = |flag: &str| arguments.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].to_string_lossy().into_owned());
    if let Some(name) = value("--crate-name") {
        let target = value("--target").unwrap_or_else(|| "native".into());
        // Rust crate names and target triples are ASCII identifiers. Refuse a
        // custom target path instead of emitting an invalid JSON string.
        for field in [&name, &target] {
            assert!(field.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c)));
        }
        let row = format!("{{\"crate\":\"{name}\",\"target\":\"{target}\"}}\n");
        let mut log = OpenOptions::new().create(true).append(true)
            .open(env::var_os("ENGINE_PROOF_RUSTC_LOG").expect("compiler log")).unwrap();
        log.write_all(row.as_bytes()).unwrap();
    }
    let mut command = Command::new(compiler);
    command.args(arguments);
    #[cfg(unix)] {
        use std::os::unix::process::CommandExt;
        panic!("could not execute rustc: {}", command.exec());
    }
    #[cfg(not(unix))]
    std::process::exit(command.status().expect("rustc status").code().unwrap_or(1));
}
''')
    compiled_wrapper = first.desktop.run_owned(
        ['rustc', '--edition=2021', str(wrapper_source), '-o', str(wrapper)],
        60, env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    workshop.require(compiled_wrapper.returncode == 0, compiled_wrapper.stderr)
    environment.update(RUSTC_WRAPPER=str(wrapper), ENGINE_PROOF_RUSTC_LOG=str(compiler_log))

    def records():
        if not compiler_log.exists():
            return []
        # Cargo asks rustc about target properties during metadata resolution.
        # Keep those probes in the raw log, but count actual crates here.
        rows = [json.loads(line) for line in compiler_log.read_text().splitlines()]
        return [row for row in rows if row['crate'] != '___']

    def call(label, arguments, *, failure=False, cwd=None):
        print(label, flush=True)
        started = time.monotonic()
        stdout_path = output / f'{label}.json'
        with stdout_path.open('w') as stdout, (output / f'{label}.stderr.log').open('w') as stderr:
            command = [str(args.engine.resolve()), *map(str, arguments)]
            if cwd is not None:
                # The shared process owner pins its own cwd; exec preserves its
                # process group while selecting this project's schema context.
                command = [sys.executable, '-c',
                           'import os,sys;os.chdir(sys.argv[1]);os.execv(sys.argv[2],sys.argv[2:])',
                           str(cwd), *command]
            result = first.desktop.run_owned(command, args.timeout, env=environment,
                                             stdout=stdout, stderr=stderr)
        value = json.loads(stdout_path.read_text())
        report['commands'].append({'label': label, 'exit_code': result.returncode,
                                   'seconds': time.monotonic() - started})
        if failure:
            workshop.require(result.returncode != 0 and value.get('ok') is False,
                             f'{label}: expected a public preflight rejection')
            return value
        workshop.require(result.returncode == 0 and value.get('ok') is True,
                         f'{label}: inspect retained response and stderr')
        return value['result']

    try:
        require_build_space(output)
        declared = copy_fixture(project, ROOT / 'examples/workshop-game', disabled=True)
        native_manifest = project / 'app_native/Cargo.toml'
        original = native_manifest.read_text()
        invalid, count = re.subn(r'^(engine_runtime = \{ path = "[^"]+"), default-features = false \}$',
                                 r'\1 }', original, flags=re.M)
        workshop.require(count == 1, 'Expected Workshop to disable runtime defaults')
        lockfile = project / 'Cargo.lock'
        original_lock = lockfile.read_bytes()
        try:
            native_manifest.write_text(invalid)
            # Admit the deliberately invalid dependency graph to the lockfile so
            # the CLI can diagnose solver selection before any build starts.
            resolve_fixture_lock(project)
            before = records()
            report['negative_graph_preflight'] = call('reject-runtime-defaults',
                ['build', '--project', project, '--profile', 'dev'], failure=True)
            workshop.require(report['negative_graph_preflight']['error']['code'] == 'physics2d_dependency_enabled',
                             'Expected the dedicated dependency graph preflight diagnostic')
            workshop.require(records() == before, 'Invalid dependency graph reached the compiler')
        finally:
            native_manifest.write_text(original)
            lockfile.write_bytes(original_lock)
        built = call('build', ['build', '--project', project, '--profile', 'dev'])
        compiled = records()
        workshop.require(compiled, 'Missing actual compiler evidence')
        workshop.require(not any(row['crate'] in DENIED_CRATES for row in compiled),
                         'Opt-out compiled a dedicated 2D physics crate')
        for target in ('native', 'wasm32-unknown-unknown'):
            for crate in ('engine_runtime', 'engine_physics', 'rapier3d', 'parry3d'):
                workshop.require(any(row['crate'] == crate and row['target'] == target for row in compiled),
                                 f'Missing real {target} {crate} compilation')
        schema = call('schema', ['schema'], cwd=project)
        catalog = json.dumps(schema['schema'])
        workshop.require('engine.rigid_body2d@1' not in catalog and 'engine.collider2d@1' not in catalog,
                         'Opt-out still exposes dedicated 2D components')
        workshop.require('engine.rigid_body@1' in catalog, 'Workshop lost its 3D physics catalog')
        request = output / 'disabled-platformer-request.json'
        first.save(request, {'action': 'platformer_inspect', 'scene': 'scenes/main.scene.json',
                             'graph': '00000000-0000-4000-8000-000000000001'})
        disabled = call('disabled-platformer', ['navigation2d', '--project', project, '--request', request],
                        failure=True)
        workshop.require(disabled['error']['code'] == 'feature_disabled'
                         and disabled['error']['details']['feature'] == 'physics2d',
                         'Disabled platformer command did not return its feature diagnostic')
        verified = call('iteration', ['verify', '--project', project, '--mode', 'iteration',
                                      '--output', output / 'iteration'])
        detail = workshop.validate_iteration(output, verified)
        workshop.require(detail['scenario_count'] == len(declared), 'Declared scenario coverage changed')
        workshop.require(not any(row['crate'] in DENIED_CRATES for row in records()),
                         'Iteration verification compiled dedicated 2D physics')
        report.update(build_id=built['build_id'], scenario_count=len(declared),
                      compiler_invocations=compiled, exact_native_wasm_and_saves=True)
        report['storage_cleanup'] = {project.name: finish_proof(project, keep_cache=args.keep_build_cache)}
        workshop.require('cleanup_failed' not in report['storage_cleanup'][project.name],
                         'Workshop cache cleanup failed')
        require_build_space(output)
        control_declared = copy_fixture(control, ROOT / 'examples/engine-lab', disabled=False)
        control_start = len(records())
        control_built = call('default-on-build', ['build', '--project', control, '--profile', 'dev'])
        control_compiled = records()[control_start:]
        for target in ('native', 'wasm32-unknown-unknown'):
            crates = {row['crate'] for row in control_compiled if row['target'] == target}
            workshop.require(DENIED_CRATES <= crates,
                             f'Default-on control did not compile the full 2D solver for {target}')
        report['default_on_compiler_invocations'] = control_compiled
        control_schema = call('default-on-schema', ['schema'], cwd=control)
        workshop.require('engine.rigid_body2d@1' in json.dumps(control_schema['schema']),
                         'Default-on project lost its 2D component catalog')
        # This is a physics compatibility control, not Engine Lab's phone UI
        # acceptance. Reuse the same declared tests and exact save verifier as
        # iteration mode without coupling this proof to unrelated UI layouts.
        control_tests = call('default-on-test', ['test', '--project', control])
        control_suite = call('default-on-suite', ['test-suite', '--project', control])
        workshop.require(control_tests['passed'] is True
                         and control_tests['rust_tests'] == 'passed'
                         and control_tests['build_id'] == control_built['build_id']
                         and control_tests['suite_id'] == control_suite['suite_id']
                         and [case['path'] for case in control_tests['tests']] == control_declared
                         and all(case['result']['passed'] is True for case in control_tests['tests']),
                         'Default-on declared Rust/scenario tests failed')
        control_output = output / 'default-on-simulation'
        with (output / 'default-on-simulation.json').open('w') as stdout, \
                (output / 'default-on-simulation.stderr.log').open('w') as stderr:
            checked = first.desktop.run_owned(
                ['node', str(ROOT / 'scripts/verify-simulation.mjs'), '--project', str(control),
                 '--build', str(output / 'default-on-build.json'),
                 '--suite', str(output / 'default-on-suite.json'), '--output', str(control_output),
                 '--timeout-ms', str(min(args.timeout, 3600) * 1000)],
                args.timeout, env=environment, stdout=stdout, stderr=stderr)
        simulation = json.loads((control_output / 'report.json').read_text())
        comparisons = ('exact_native_wasm', 'native_save_continuation',
                       'wasm_save_continuation', 'native_save_loaded_in_wasm')
        workshop.require(checked.returncode == 0 and simulation['passed'] is True
                         and simulation['build_id'] == control_built['build_id']
                         and simulation['suite_id'] == control_suite['suite_id']
                         and [case['path'] for case in simulation['cases']] == control_declared
                         and all(case['passed'] is True and all(case[key] is True for key in comparisons)
                                 for case in simulation['cases']),
                         'Default-on project failed exact native/Wasm and save continuation')
        current = call('default-on-final-status', ['build-status', '--project', control])
        workshop.require(current['build_id'] == control_built['build_id'] and current['stale'] is False,
                         'Default-on build changed during verification')
        report['default_on_control'] = str(control_output / 'report.json')
        report['passed'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        for owned in (project, control):
            if owned.name in report.get('storage_cleanup', {}):
                continue
            if not owned.exists():
                continue
            try:
                cleanup = finish_proof(owned, keep_cache=args.keep_build_cache)
                report.setdefault('storage_cleanup', {})[owned.name] = cleanup
                if 'cleanup_failed' in cleanup:
                    report['passed'] = False
            except Exception as error:
                report['passed'] = False
                report.setdefault('cleanup_errors', {})[owned.name] = str(error)
        first.save(output / 'report.json', report)
    workshop.require(report['passed'], 'Proof or cache cleanup failed')


if __name__ == '__main__':
    main()
