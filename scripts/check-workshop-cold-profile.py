#!/usr/bin/env python3
"""Compare native first builds and repeat feedback for two Workshop dev manifests."""
import argparse
import json
import os
from pathlib import Path
import runpy
import statistics
import time

from build_storage import allocated_bytes, finish_proof, require_build_space
from evidence_storage import require_evidence_budget

session = runpy.run_path(str(Path(__file__).with_name('check-workshop-feedback-session.py')))
workshop, require = session['workshop'], session['require']
OVERRIDE = '\n[profile.dev.package.engine_cli]\nopt-level = 0\n'


def probe(engine, sdk, directory, wrapper, label):
    directory.mkdir()
    require_build_space(directory)
    project = directory / 'project'
    report = {'load_before': os.getloadavg()}
    try:
        workshop['copy_workshop'](project, sdk)
        manifest_path = project / 'Cargo.toml'
        manifest = manifest_path.read_text().removesuffix(OVERRIDE)
        require('[profile.dev.package.engine_cli]' not in manifest and '[profile.dev.package."*"]' in manifest,
                'Unexpected Workshop dependency profile')
        manifest_path.write_text(manifest + (OVERRIDE if label == 'candidate' else ''))
        env = {**os.environ, 'CARGO_NET_OFFLINE': 'true', 'RUSTC_WRAPPER': str(wrapper),
               'WORKSHOP_CLI_TIMES': str(directory / 'compiler.json')}
        env.pop('ENGINE_BUILD_CACHE_SOURCE', None)
        require(not (project / '.engine').exists(), 'Cold trial requires fresh sources without cached artifacts')
        scene = project / workshop['SCENE']
        originals = {workshop['SCENE']: scene.read_bytes()}
        warm = []
        evidence = []
        with (directory / 'feedback.log').open('wb') as log:
            start = time.perf_counter()
            with session['client'](engine, project, env, log) as ask:
                for index in range(9):
                    _, edited, case = workshop['workload']('scene', index, originals)
                    edit_start = time.perf_counter()
                    scene.write_bytes(edited)
                    reply = ask(case)
                    elapsed = time.perf_counter() - edit_start
                    require(reply['ok'], str(reply.get('error')))
                    result = reply['result']
                    state = result['scenario']
                    require(result['passed'] and state['continuation']['passed']
                            and state['continuation']['continued_input_frames'] == 1, 'Scenario or save failed')
                    evidence.append([state['assertions'], state['fields'], state['document_revision']])
                    if index == 0:
                        require(result['build_route'] == 'cargo' and result['build_cache_seed']['status'] == 'not_requested',
                                'First request must compile without a donor')
                        report['first_seconds'] = time.perf_counter() - start
                        report['artifacts'] = result['cargo_output']['messages']
                        artifacts = report['artifacts']
                        require(artifacts['compiled_artifacts'] > 0 and artifacts['fresh_artifacts'] == 0,
                                'Expected the entire private target to be compiled from scratch')
                        report['native_cargo_ms'] = result['timings_ms']['native_cargo']
                    else:
                        require(result['build_route'] == 'reused' and result['cargo_output'] is None, 'Expected warm session')
                        warm.append(elapsed)
        scene.write_bytes(originals[workshop['SCENE']])
        report.update(warm_seconds=warm, warm_median=statistics.median(warm), observations=evidence,
                      cli_compiler=json.loads((directory / 'compiler.json').read_text()),
                      target_bytes=allocated_bytes(project / '.engine/target'))
    finally:
        report['load_after'] = os.getloadavg()
        report['cleanup'] = finish_proof(project)
        (directory / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        require(not report['cleanup'].get('cleanup_failed'), str(report['cleanup']))
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--sdk', type=Path, default=workshop['ROOT'])
    parser.add_argument('--engine', type=Path, default=workshop['ROOT'] / 'target/debug/engine')
    args = parser.parse_args()
    out = args.output.resolve()
    require(os.name == 'posix', 'The timed rustc wrapper requires POSIX')
    require(not out.is_relative_to(workshop['SOURCE']), 'Keep proof output outside the Workshop source fixture')
    require_build_space(out.parent)
    out.mkdir()
    # The same wrapper path is part of both projects' build identity. Only time
    # rustc compiling engine_cli. Forward all other invocations directly.
    wrapper = out / 'timed-rustc'
    wrapper.write_text('''#!/bin/sh
case " $* " in
  *" --crate-name engine_cli "*) exec python3 "$(dirname "$0")/time-cli.py" "$@" ;;
  *) exec "$@" ;;
esac
''')
    wrapper.chmod(0o755)
    (out / 'time-cli.py').write_text('''import json, os, resource, subprocess, sys, time
from pathlib import Path
start = time.monotonic()
completed = subprocess.run(sys.argv[1:])
usage = resource.getrusage(resource.RUSAGE_CHILDREN)
Path(os.environ['WORKSHOP_CLI_TIMES']).write_text(json.dumps({
    'wall_seconds': time.monotonic() - start, 'cpu_seconds': usage.ru_utime + usage.ru_stime,
    'optimization': [a for a in sys.argv if a.startswith('opt-level=')] or ['rustc default (0)']}))
sys.exit(completed.returncode)
''')
    rows = {}
    for label in ('baseline', 'candidate'):
        rows[label] = probe(args.engine.resolve(), args.sdk.resolve(), out / label, wrapper, label)
    require(rows['baseline']['cli_compiler']['optimization'] == ['opt-level=1']
            and rows['candidate']['cli_compiler']['optimization'] in (['opt-level=0'], ['rustc default (0)']),
            'Cargo did not compile engine_cli with the expected settings')
    require(rows['baseline']['observations'] == rows['candidate']['observations'], 'Gameplay observations differ')
    require_evidence_budget()
    metrics = ('first_seconds', 'warm_median', 'cli_compiler', 'target_bytes')
    summary = {label: {key: row[key] for key in metrics} for label, row in rows.items()}
    print(json.dumps(summary, indent=2))


if __name__ == '__main__':
    main()
