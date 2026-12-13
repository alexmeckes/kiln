#!/usr/bin/env python3
"""Three-scene shared resource proof using SDK caches, no generated game project."""
import argparse
import importlib.util
import json
import platform
import re
import sys
from pathlib import Path

from build_storage import finish_proof, require_build_space
from native_desktop import require_unlocked_desktop

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('native_proof', ROOT / 'scripts/check-native-player.py')
helper = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = helper
spec.loader.exec_module(helper)
run = helper.run_command
write = helper.write_json
read = helper.read_json
check = helper.check


def verify_content(output, binary, resources):
    """Admit the real package before requesting a window or any device."""
    status = run(output, [binary, '--resources', resources, '--verify'], 'verify',
                 require_success=False)
    # The command log may include diagnostics before its single JSON reply.
    log = output / 'verify.log'
    lines = log.read_text(encoding='utf-8').strip().splitlines()
    try:
        reply = json.loads(lines[-1])
    except (IndexError, json.JSONDecodeError) as error:
        raise RuntimeError(f'Missing native verification reply. See {log}') from error
    if status or reply.get('ok') is not True:
        reason = reply.get('error', {}).get('message', f'Native verification exited {status}')
        raise RuntimeError(f'{reason}. See {log}')
    result = reply.get('result', {})
    check(result.get('verified') is True, 'Package verification failed')
    check(re.fullmatch('[0-9a-f]{64}', result.get('catalog_hash', '')), 'Missing catalog hash')
    check(result.get('app_id') == 'com.engine.resource-fixture' and
          result.get('runtime') == 'native', 'Unexpected native fixture')
    check(result.get('content_admission') == 'passed' and
          result.get('device_admission') == 'not_run', 'Expected content-only admission')
    check(len(read(resources / 'player/world.json')['scenes']) == 3, 'Expected three scenes')
    return result


def execute(output, skip_build, report, *, content_only=False):
    if not content_only:
        require_unlocked_desktop()
    require_build_space(ROOT)
    report['build_ran'] = not skip_build
    if not skip_build:
        run(output, ['cargo', 'build', '-p', 'engine_desktop', '--features', 'native',
                     '--bin', 'engine-native', '--locked'], 'build-native', timeout=1800)
        # The fixture embeds its runtime catalog in the native package. Match the
        # default desktop and web factories before preparing any resources.
        run(output, ['cargo', 'build', '-p', 'engine_runtime', '--features', 'bundled-arena',
                     '--example', 'resource_loading', '--locked'], 'build-fixture')
    suffix = '.exe' if sys.platform == 'win32' else ''
    binary = ROOT / f'target/debug/engine-native{suffix}'
    prepare = ROOT / f'target/debug/examples/resource_loading{suffix}'
    resources = output / 'resources'
    run(output, [prepare, resources], 'prepare')
    report['content'] = verify_content(output, binary, resources)
    report['native'] = helper.artifact_identity(binary)
    if content_only:
        report['passed'] = True
        return

    if not skip_build:
        run(output, ['cargo', 'build', '-p', 'engine_cli', '--locked'], 'build-cli')
        run(output, ['./scripts/build-web.sh'], 'build-web', timeout=1800)
    edge = lambda n: f'be000000-0000-4000-8000-{n:012}'
    tape = [{'op': 'step'}, {'op': 'travel', 'transition': edge(5), 'cancel': True}, {'op': 'save'}]
    for _ in range(3):
        for n in [5, 6, 7]:
            tape += [{'op': 'travel', 'transition': edge(n)}, {'op': 'step'}]
    tape += [{'op': 'load'}, {'op': 'pause', 'paused': False}, {'op': 'step'}, {'op': 'travel', 'transition': edge(5)}, {'op': 'step'}]
    write(output / 'script.json', tape)
    require_unlocked_desktop()
    run(output, [binary, '--resources', resources, '--data-dir', output / 'saves', '--script', output / 'script.json', '--report', output / 'native.json'], 'native-window')
    native = read(output / 'native.json')
    report['window_tested'] = True
    check(native['passed'] and not native['trace_truncated'], 'Native trace failed')
    check(native['presented_frames'] > 0, 'No native GPU frames')
    check(len(set(item['state']['session']['active_scene'] for item in native['trace'])) == 3, 'Did not visit all three scenes')
    for entry in native['trace']:
        r = entry['resources']
        check(r['resident_encoded'] + r['reserved_encoded'] <= r['budget']['encoded'], 'Encoded budget exceeded')
        check(r['resident_decoded'] + r['reserved_decoded'] <= r['budget']['decoded'], 'Decoded budget exceeded')
        check(r['in_flight'] <= r['budget']['concurrent'], 'Worker bound exceeded')
    uploads = native['resource_uploads']
    check(uploads['turns'] > 0 and uploads['bytes'] > 0, 'No staged native transfers')
    check(uploads['max_bytes_per_turn'] <= uploads['byte_budget'], 'Native upload byte cap exceeded')
    assets = read(resources / 'player/assets.index.json')
    common = '3c834a669532b23e92a60a4782e0f37d8fd961b4e346ccb7650b10c3025a0134'
    audio = next(a['asset_id'] for a in assets if a['kind'] == 'audio')
    check(native['resource_loads'][common] == 1 and native['resource_loads'][audio] == 1, 'Shared resources decoded again')
    # Every visit to C holds the same active set plus the same one-hop warm set.
    visits = [e['resources']['resident_decoded'] for e in native['trace'] if e['operation']['op'] == 'travel' and e['state']['session']['active_scene'].endswith('000000000003')]
    check(len(set(visits)) == 1, 'Repeated C visits grow residency')
    run(output, ['node', 'scripts/check-resource-loading-browser.mjs', '--output', output / 'browser', '--resources', resources, '--native', output / 'native.json'], 'browser', timeout=600)
    report.update(passed=True, wasm=helper.artifact_identity(ROOT / 'web/pkg/engine_web_bg.wasm'),
                  states=len(native['trace']), resources=native['resources'],
                  loads=native['resource_loads'], max_upload_ms=native['max_resource_upload_ms'],
                  uploads=uploads)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--skip-build', action='store_true', help='Use existing artifacts; does not establish freshness')
    parser.add_argument('--content-only', action='store_true',
                        help='Check native package and resource admission without devices, travel or Wasm')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    scope = ('Native three-scene package and CPU content admission only.'
             if args.content_only else
             'Three-scene resource lifetime, native window, shared ownership and budgets, '
             'cancelled travel, disk save continuation and exact Wasm/GPU replay.')
    report = {'passed': False, 'host': platform.platform(), 'scope': scope,
              'content_only': args.content_only, 'window_tested': False}
    try:
        execute(output, args.skip_build, report, content_only=args.content_only)
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        # Each child process group is already reaped by run_command. The SDK
        # target is shared and must not be cleaned as an independent game cache.
        report['storage'] = finish_proof(output / 'resources')
        if 'cleanup_failed' in report['storage']:
            report['passed'] = False
        write(output / 'report.json', report)
        if 'cleanup_failed' in report['storage']:
            raise RuntimeError(report['storage']['cleanup_failed'])
    print(json.dumps({'passed': report['passed'], 'content_only': args.content_only,
                      'report': str(output / 'report.json')}))


if __name__ == '__main__':
    main()
