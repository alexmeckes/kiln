#!/usr/bin/env python3
"""Measure fresh-project, unchanged, and small gameplay-edit Rust feedback.

Creates a disposable generated game. Cold means its private Cargo target did
not exist; the machine's Cargo registry, OS and SDK caches are not evicted.
"""
import argparse
import json
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--keep', action='store_true')
    args = parser.parse_args()
    temporary = Path(tempfile.mkdtemp(prefix='engine-build-measurement-'))
    project = temporary / 'game'
    executable = ROOT / 'target/debug/engine'
    records = []

    def run(label, arguments):
        print(f'Measuring {label}...', flush=True)
        began = time.perf_counter_ns()
        process = subprocess.run([str(executable), *map(str, arguments)], capture_output=True, text=True, timeout=1200)
        elapsed = (time.perf_counter_ns() - began) / 1e9
        envelope = json.loads(process.stdout)
        assert process.returncode == 0 and envelope['ok'], envelope
        records.append({'name': label, 'seconds': elapsed, 'build_id': envelope['result'].get('build_id'), 'source_hash': envelope['result'].get('source_hash')})
        return envelope['result']

    try:
        run('scaffold', ['new', project, '--template', 'game'])
        assert not (project / '.engine/target').exists()
        first = run('fresh_private_target_native_and_wasm', ['build', '--project', project])
        reused = run('unchanged_ready_project', ['build', '--project', project])
        assert first['build_id'] == reused['build_id']
        source = project / 'game/src/lib.rs'
        original = source.read_text()
        changed = original.replace('counter.speed * context.input', 'counter.speed * 2.0 * context.input')
        assert changed != original
        source.write_text(changed)
        modified = run('one_line_gameplay_edit_native_and_wasm', ['build', '--project', project])
        assert modified['build_id'] != first['build_id']
        request = json.loads((project / 'tests/advance.scenario.json').read_text())
        for assertion in request['assertions']:
            if assertion['path'].endswith('/my_game.counter@1/value'):
                assertion['value'] *= 2
        request_file = temporary / 'modified.scenario.json'
        request_file.write_text(json.dumps(request))
        tested = run('modified_gameplay_scenario', ['scenario', '--project', project, '--request', request_file])
        assert tested['passed'], tested
        report = {
            'format': 'engine-build-performance-report', 'version': 1,
            'measured_at_unix': time.time(), 'machine': platform.platform(),
            'workload': 'Generated counter game: one-line speed multiplier changes from1 to2',
            'method': {'samples_per_condition': 1, 'clock': 'perf_counter_ns wall time',
                       'cold': 'fresh private project Cargo target; shared registry and OS caches left intact',
                       'unchanged': 'same project and source identity; published build may be reused',
                       'edit': 'one gameplay expression changed; build native + release Wasm + bindgen + coherent publication',
                       'limitations': 'One local trial per condition, not a statistical performance budget or universal compiler claim'},
            'measurements': records, 'gameplay_change_verified': True,
            'retained_project': str(project) if args.keep else None,
        }
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps({'ok': True, 'output': str(args.output), 'measurements': records}))
    finally:
        if not args.keep:
            shutil.rmtree(temporary)


if __name__ == '__main__':
    main()
