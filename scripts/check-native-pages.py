#!/usr/bin/env python3
"""Native terrain/tile page traversal using SDK caches and a small authored fixture."""
import argparse
import importlib.util
import json
from pathlib import Path
import platform
import sys
from build_storage import finish_proof, require_build_space
from native_desktop import require_unlocked_desktop
ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('native_proof', ROOT / 'scripts/check-native-player.py')
helper = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = helper
spec.loader.exec_module(helper)
run, read, write, check = helper.run_command, helper.read_json, helper.write_json, helper.check


def execute(output, args, report):
    if not args.headless:
        require_unlocked_desktop()
    require_build_space(ROOT)
    if not args.skip_build:
        run(output, ['cargo', 'build', '-p', 'engine_desktop', '--features', 'native', '--example', 'native_pages', '--bin', 'engine-native', '--locked'], 'build-native')
        run(output, ['./scripts/build-web.sh'], 'build-web', timeout=1800)
    suffix = '.exe' if sys.platform == 'win32' else ''
    example = ROOT / f'target/debug/examples/native_pages{suffix}'
    native = ROOT / f'target/debug/engine-native{suffix}'
    fixture = output / 'fixture'
    run(output, [example, fixture], 'headless')
    run(output, [native, '--resources', fixture / 'resources', '--verify'], 'verify')
    run(output, ['node', 'scripts/check-native-pages-browser.mjs', '--output', output / 'browser', '--fixture', fixture], 'browser')
    cases = read(fixture / 'native.json')
    terrain = 'e7410000-0000-4000-8000-000000000001'
    tiles = 'e5000000-0000-4000-8000-000000000001'
    entities = cases['records'][0]['state']['snapshot']['scene']['entities']
    first = next(key for key, entity in entities.items() if entity['components'].get('engine.terrain_chunk@1', {}).get('coordinate') == [0, 0])
    centers = lambda x, cancel=False: {'op': 'page_centers', 'tiles': {tiles: [x, 0]}, 'terrain': {terrain: [x, 0]}, 'cancel': cancel}
    tape = [
        {'op': 'terrain_edit', 'entity': first, 'brushes': [{'kind': 'raise', 'center': [0, 0], 'radius': 1, 'delta': 2}]},
        centers(2, True), {'op': 'pause', 'paused': False}, {'op': 'step'}, {'op': 'save'},
        centers(0), {'op': 'step'}, {'op': 'load'}, {'op': 'pause', 'paused': False}, centers(0), {'op': 'step'},
    ]
    # Use Rust's serialized brush shape from its contract, not an invented alias.
    write(output / 'script.json', tape)
    if not args.headless:
        require_unlocked_desktop()
        run(output, [native, '--resources', fixture / 'resources', '--data-dir', output / 'saves', '--script', output / 'script.json', '--report', output / 'window.json'], 'window')
        window = read(output / 'window.json')
        check(window['passed'] and window['presented_frames'] > 0, 'No accepted native presentation')
        check(window['page_loading']['discarded'] > 0, 'Cancelled native delivery was not exercised')
        check(window['final'] == cases['records'][3]['state'], 'Window traversal/save continuation differs from headless native')
        report['native_window'] = {'passed': True, 'frames': window['presented_frames'], 'loading': window['page_loading']}
    else:
        report['native_window'] = {'passed': False, 'status': 'not_run_headless_scope'}
    report.update(passed=True, build_ran=not args.skip_build, fixture_records=len(cases['records']), native=helper.artifact_identity(native), fixture=helper.artifact_identity(example), wasm=helper.artifact_identity(ROOT / 'web/pkg/engine_web_bg.wasm'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--skip-build', action='store_true', help='Iteration only; does not establish freshness')
    parser.add_argument('--headless', action='store_true', help='Headless runtime and real browser checks only; no native device acceptance')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'host': platform.platform(), 'scope': 'Headless native workers, exact Wasm save continuation and browser GPU checks' if args.headless else 'Native page traversal, cancellation, edited residency, window/save continuation and exact Wasm/browser checks'}
    try:
        execute(output, args, report)
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        report['storage'] = finish_proof(output / 'fixture/resources')
        if 'cleanup_failed' in report['storage']:
            report['passed'] = False
        write(output / 'report.json', report)
        if 'cleanup_failed' in report['storage']:
            raise RuntimeError(report['storage']['cleanup_failed'])
    print(json.dumps({'passed': True, 'native_window': report['native_window'], 'report': str(output / 'report.json')}))


if __name__ == '__main__':
    main()
