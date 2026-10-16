#!/usr/bin/env python3
"""Measure an exported macOS game in its real WKWebView, with bounded stress content.

Requires current target/debug/engine and web/pkg and an unlocked interactive Mac.
No independent game compilation. Reuse --fixture-project only for this script's
previous --keep-build-cache run; caches are removed in finally by default.
"""
import argparse
import copy
import hashlib
import importlib.util
import json
import math
from pathlib import Path
import platform
import statistics
import shutil
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / 'scripts' / filename)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


desktop = module('desktop_acceptance', 'check-desktop-export.py')
authoring = module('agent_acceptance', 'check-agent-workflow.py')


def fixture_entities():
    """Deterministic generic content, without player, enemies, objectives or game rules."""
    def identity(index):
        return f'bd000000-0000-4000-8000-{index:012}'

    def transform(position):
        return {'translation': position, 'rotation': [0, 0, 0, 1], 'scale': [1, 1, 1]}

    source = json.loads((ROOT / 'examples/particles3d.scene.json').read_text())['entities']
    emitter = source['99000000-0000-4000-8000-000000000001']
    texture = emitter['components']['engine.particle_emitter@1']['texture']['asset']
    entities = {}
    for index in range(128):
        entities[identity(index)] = {
            'label': f'Animated sprite {index}', 'parent': None,
            'components': {
                'engine.transform3d@1': transform([(index % 16 - 7.5) * .65, 1 + (index // 16) * .55, -2]),
                'engine.sprite@1': {'texture': texture, 'size': [.45, .45]},
                'engine.sprite_animation@1': {
                    'frames': {f'f{i}': {'uv_rect': [i / 4, 0, (i + 1) / 4, 1], 'pivot': [.5, .5]}
                               for i in range(4)},
                    'clips': {'loop': {'frames': [{'frame': f'f{i}', 'duration_ticks': 6}
                                                 for i in range(4)], 'looped': True}},
                    'initial_clip': 'loop', 'autoplay': True,
                },
            },
        }
    entities[identity(200)] = authoring.body('Floor', [0, -.5, 0], [14, 1, 8], 'fixed', 'box')
    for index in range(32):
        entities[identity(201 + index)] = authoring.body(
            f'Physics box {index}', [(index % 8 - 3.5) * 1.3, 2 + index // 8, 1],
            [.4, .4, .4], 'dynamic', 'box')
    for index in range(2):
        item = copy.deepcopy(emitter)
        item['components']['engine.transform3d@1'] = transform([-3 + index * 6, 0, 0])
        entities[identity(300 + index)] = item
    entities[identity(400)] = {'label': 'Camera focus', 'parent': None,
                              'components': {'engine.transform3d@1': transform([0, 2.5, 0])}}
    camera = copy.deepcopy(source['99000000-0000-4000-8000-000000000031'])
    camera['components']['engine.follow_camera@1'].update(target=identity(400), yaw=0, pitch=.15, distance=16)
    entities[identity(401)] = camera
    return entities, texture


def create_fixture(project, output):
    entities, texture = fixture_entities()
    project.mkdir(parents=True)
    with (output / 'authoring.log').open('w') as log:
        client = authoring.Client(ROOT / 'target/debug/engine', project, ROOT / 'web', log)
        try:
            client.rpc('initialize', {'protocolVersion': '2025-11-25', 'capabilities': {},
                                     'clientInfo': {'name': 'desktop-performance', 'version': '1'}})
            client.send({'jsonrpc': '2.0', 'method': 'notifications/initialized'})
            scene = client.tool('engine_scene_create', {'path': 'scenes/main.scene.json', 'template': 'empty'})
            schema = client.tool('engine_schema')
            asset = next((ROOT / 'assets').glob(f'{texture}.*'))
            shutil.copy2(asset, project / asset.name)
            client.tool('engine_asset_import', {'path': asset.name})
            request = {'protocol_version': '1.0', 'request_id': 'desktop-performance-fixture',
                       'method': 'project.apply', 'params': {
                           'documents': {scene['document_id']: scene['document_revision']},
                           'validation_catalog': schema['validation_catalog'],
                           'operations': [{'op': 'entity.create', 'entity_id': key, 'entity': value,
                                           'document_id': scene['document_id']}
                                          for key, value in entities.items()]}}
            (output / 'fixture-request.json').write_text(json.dumps(request, indent=2) + '\n')
            client.tool('engine_apply', {'path': 'scenes/main.scene.json', 'request': request})
        finally:
            client.close()


def measure(package, output, label):
    manifest = json.loads((package / 'export-manifest.json').read_text())
    desktop.verify_manifest_files(package, manifest)
    executable = desktop.local_payload(package, manifest['executable'])
    report_path = output / f'{label}.json'
    started = time.monotonic()
    desktop.run([executable, '--data-dir', output / f'{label}-data', '--smoke-report', report_path,
                 '--smoke-phase', 'performance'], output / f'{label}.log', timeout=150)
    result = json.loads(report_path.read_text())
    assert result['passed'] and result['phase'] == 'performance' and result['errors'] == [], result
    assert result['app_id'] == manifest['app_id']
    assert result['backend']['backend'] == 'Gl', result['backend']
    profile = result['profile']
    assert 180 <= profile['observed_frames'] <= 240, profile['observed_frames']
    assert profile['submissions'] == profile['observed_frames'] and profile['steps'] > 0
    assert profile['invalid_samples'] == 0 and result['end']['tick'] > result['start']['tick']
    snapshot = result['snapshot']
    assert snapshot['fault'] is None and len(snapshot['scene']['entities']) == 165
    assert sum('engine.sprite_animation_state@1' in entity['components']
               for entity in snapshot['scene']['entities'].values()) == 128
    assert sum('engine.rigid_body@1' in entity['components']
               for entity in snapshot['scene']['entities'].values()) == 33
    assert profile['runtime']['faults'] == 0 and profile['runtime']['invalid_clocks'] == 0
    assert profile['runtime']['dropped_series'] == 0
    for values in profile['series'].values():
        assert values['retained'] == profile['observed_frames']
        assert all(isinstance(values[key], (float, int)) and math.isfinite(values[key])
                   and values[key] >= 0 for key in ('p50_ms', 'p95_ms', 'max_ms'))
    return {'label': label, 'process_wall_seconds': time.monotonic() - started,
            'startup_first_submission_ms': result['startup_marks_ms']['first_frame_submitted'],
            'memory': result['memory'], 'series': profile['series'],
            'runtime': profile['runtime'], 'canvas': result['canvas'],
            'backend': {key: result['backend'][key] for key in ('backend', 'adapter', 'requested_backend')}, 'user_agent': result['user_agent'], 'frames': profile['observed_frames'],
            'steps': profile['steps'], 'dropped_seconds': profile['dropped_seconds']}


def summarize(runs):
    return {metric: {quantile: statistics.median(run['series'][metric][quantile] for run in runs)
                     for quantile in ('p50_ms', 'p95_ms')}
            for metric in runs[0]['series']}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--baseline', type=Path, help='Previously exported package with performance phase')
    parser.add_argument('--fixture-project', type=Path, help='Reuse this proof\'s retained fixture/cache')
    parser.add_argument('--keep-build-cache', action='store_true')
    parser.add_argument('--runs', type=int, default=3, choices=range(1, 6))
    parser.add_argument('--max-regression-percent', type=float, default=10,
                        help='With --baseline, reject median CPU p50/p95 regression above this percent')
    args = parser.parse_args()
    assert math.isfinite(args.max_regression_percent) and args.max_regression_percent >= 0
    assert platform.system() == 'Darwin', 'This check requires native macOS'
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    project = args.fixture_project.resolve() if args.fixture_project else output / 'project'
    owned_fixture = not args.fixture_project
    report = {'passed': False, 'scope': 'actual macOS WKWebView, WebGL2, instrumented fixed workload',
              'host': platform.platform(), 'runs': [],
              'limitations': ['CPU spans include scheduling/preemption; not GPU duration or process CPU',
                              'Wasm memory is capacity, not whole-process memory',
                              'Startup uses warm OS caches; no cold-launch or world-transition claim']}
    try:
        require_build_space(output)
        if args.fixture_project:
            assert not (project / 'engine.toml').exists(), 'Only reuse this script\'s bundled fixture'
            assert json.loads((project / 'scenes/main.scene.json').read_text())['entities'] == fixture_entities()[0]
            owned_fixture = True
        else:
            create_fixture(project, output)
        scene = project / 'scenes/main.scene.json'
        report['fixture_sha256'] = hashlib.sha256(scene.read_bytes()).hexdigest()
        package = output / 'package'
        receipt = desktop.cli(ROOT / 'target/debug/engine', [
            'export', '--project', project, '--scene', 'scenes/main.scene.json', '--web', ROOT / 'web',
            '--target', 'macos', '--app-id', 'org.engine.performance.fixture', '--app-name', 'Engine Stress Fixture',
            '--app-version', '1.0.0', '--backend', 'webgl', '--width', '960', '--height', '640',
            '--output', package], output / 'export')
        report['export'] = receipt
        sides = {'candidate': package}
        if args.baseline:
            sides['baseline'] = args.baseline.resolve()
            # Both must measure the identical authored scene, regardless of content-addressed build IDs.
            base_manifest = json.loads((sides['baseline'] / 'export-manifest.json').read_text())
            base_scene = desktop.local_payload(sides['baseline'], base_manifest['web_manifest']).parent / 'scene.json'
            candidate_scene = desktop.local_payload(package, receipt['manifest']['web_manifest']).parent / 'scene.json'
            assert json.loads(base_scene.read_text()) == json.loads(candidate_scene.read_text()), 'Workloads differ'
        request = {'path': 'scenes/main.scene.json', 'seed': 7, 'ticks': 240, 'checkpoint_at': 120,
                   'assertions': [{'path': '/tick', 'op': 'eq', 'value': 240}]}
        request_path = output / 'scenario-request.json'
        request_path.write_text(json.dumps(request, indent=2) + '\n')
        desktop.cli(ROOT / 'target/debug/engine', ['scenario', '--project', project,
                    '--request', request_path], output / 'scenario')
        players = []
        for packaged in sides.values():
            manifest = json.loads((packaged / 'export-manifest.json').read_text())
            desktop.verify_manifest_files(packaged, manifest)
            players.append(desktop.local_payload(packaged, manifest['web_manifest']).parent)
        desktop.run(['node', ROOT / 'scripts/check-desktop-performance-state.mjs', output, *players],
                    output / 'state-check.log', timeout=150)
        report['state_verification'] = json.loads((output / 'state-report.json').read_text())
        assert report['state_verification']['passed']
        for index in range(args.runs):
            order = list(sides) if index % 2 == 0 else list(reversed(sides))
            for side in order:
                run = measure(sides[side], output, f'{side}-{index}')
                run['side'] = side
                report['runs'].append(run)
        report['median_frame_ms'] = {side: summarize([run for run in report['runs'] if run['side'] == side])
                                         for side in sides}
        if args.baseline:
            observations = report['runs']
            for field in ('canvas', 'backend', 'user_agent'):
                assert all(run[field] == observations[0][field] for run in observations), field
            timings = report['median_frame_ms']
            report['cpu_change_percent'] = {
                key: (timings['candidate']['total_cpu_ms'][key] / timings['baseline']['total_cpu_ms'][key] - 1) * 100
                for key in ('p50_ms', 'p95_ms')}
            assert all(change <= args.max_regression_percent for change in report['cpu_change_percent'].values()), report['cpu_change_percent']
        report['passed'] = True
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        report['storage_cleanup'] = (
            finish_proof(project, keep_cache=args.keep_build_cache, legacy_desktop_fixture=True)
            if owned_fixture else {'skipped': 'Supplied project was not a matching owned fixture'})
        if report['storage_cleanup'].get('cleanup_failed'):
            report['passed'] = False
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps({'passed': report['passed'], 'report': str(output / 'report.json')}))
    if not report['passed']:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
