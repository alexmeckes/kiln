#!/usr/bin/env python3
"""Measure single versus batched authored UI checks on a current existing project.

Does not compile or clean the supplied project. Creates only a tiny source-only
negative fixture; no game, Cargo cache, browser or device work.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import statistics
import time

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('desktop_proof', ROOT / 'scripts/check-desktop-export.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--discovery', type=Path, required=True)
    parser.add_argument('--policy', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    project = args.project.resolve()
    engine = str(args.engine.resolve())
    report = {'passed': False, 'commands': [], 'scope': 'Authored UI only; exact single/batch results, guards and negative layout policy. No simulation or GPU claim.'}

    def save(path, value):
        path.write_text(json.dumps(value, indent=2) + '\n')

    def run(label, command, *, success=True):
        start = time.perf_counter()
        with (output / f'{label}.json').open('w') as stdout, (output / f'{label}.stderr.log').open('w') as stderr:
            result = desktop.run_owned(command, 300, stdout=stdout, stderr=stderr)
        seconds = time.perf_counter() - start
        value = json.loads((output / f'{label}.json').read_text())
        report['commands'].append({'label': label, 'seconds': seconds, 'exit_code': result.returncode})
        require((result.returncode == 0) == success, f'{label}: unexpected exit status; see retained output')
        return value, seconds

    def query(label, operation, request, root=project, success=True):
        path = output / f'{label}-request.json'
        save(path, request)
        return run(label, [engine, operation, '--project', str(root), '--request', str(path)], success=success)

    def verify(label, root, discovery, *, success):
        discovery_path = output / f'{label}-discovery.json'
        save(discovery_path, discovery)
        return run(label, ['node', str(ROOT / 'scripts/verify-ui.mjs'), '--project', str(root),
                          '--engine', engine, '--discovery', str(discovery_path), '--policy', str(args.policy.resolve()),
                          '--output', str(output / label)], success=success)

    try:
        before, _ = run('before-status', [engine, 'build-status', '--project', str(project)])
        require(before['result']['status'] == 'ready' and not before['result']['stale'], 'Build explicitly before this read-only proof')
        discovery = json.loads(args.discovery.read_text())
        policy = json.loads(args.policy.read_text())
        cases = [{'scene': scene, 'viewport': viewport}
                 for scene in discovery['result']['scenes'] for viewport in policy['viewports']]
        require(0 < len(cases) <= 64, 'Use a small fixture with 1..64 scene/viewport pairs')
        samples = []
        for repetition in range(3):
            expected = []
            singles_seconds = 0
            for index, case in enumerate(cases):
                response, seconds = query(f'single-{repetition}-{index}', 'ui-layout',
                                          {'scene': case['scene']['path'], 'viewport': case['viewport']})
                result = response['result']
                require(result['document_revision'] == case['scene']['document_revision'], 'Input discovery is stale')
                expected.append(result)
                singles_seconds += seconds
            batches_seconds = 0
            for start in range(0, len(cases), 16):
                chunk = cases[start:start + 16]
                request = {'validation_catalog': expected[0]['validation_catalog'], 'queries': [
                    {'query': {'scene': case['scene']['path'], 'viewport': case['viewport']},
                     'document_revision': case['scene']['document_revision']} for case in chunk]}
                response, seconds = query(f'batch-{repetition}-{start}', 'ui-layout-batch', request)
                require(response['result']['results'] == expected[start:start + 16], 'Batch changed complete single-query results')
                batches_seconds += seconds
            samples.append({'single_seconds': singles_seconds, 'batch_seconds': batches_seconds})
        report['measurements'] = {'pairs': len(cases), 'samples': samples,
                                  'single_median_seconds': statistics.median(x['single_seconds'] for x in samples),
                                  'batch_median_seconds': statistics.median(x['batch_seconds'] for x in samples)}
        report['performance_improved'] = report['measurements']['batch_median_seconds'] < report['measurements']['single_median_seconds']
        verify('verifier', project, discovery, success=True)
        item = {'query': {'scene': cases[0]['scene']['path'], 'viewport': cases[0]['viewport']},
                'document_revision': cases[0]['scene']['document_revision']}
        for label, request, code in [
            ('stale-scene', {'queries': [{**item, 'document_revision': 'stale'}]}, 'ui_batch_scene_changed'),
            ('stale-catalog', {'queries': [item], 'validation_catalog': 'stale'}, 'ui_batch_catalog_changed'),
            ('empty-batch', {'queries': []}, 'ui_batch_limit'),
            ('oversized-batch', {'queries': [item] * 17}, 'ui_batch_limit'),
            ('invalid-viewport', {'queries': [item, {'query': {'scene': item['query']['scene'], 'viewport': [0, 300]}}]}, 'ui_layout_invalid'),
        ]:
            response, _ = query(label, 'ui-layout-batch', request, success=False)
            require(response['error']['code'] == code and 'result' not in response, f'{label}: wrong failure or partial result')
        stale_discovery = json.loads(json.dumps(discovery))
        stale_discovery['result']['scenes'][0]['document_revision'] = 'stale'
        verify('stale-verifier', project, stale_discovery, success=False)

        # A bare authored-scene fixture uses the bundled registry, without compilation.
        negative = output / 'negative-fixture'
        run('negative-create', [engine, 'new', str(negative), '--template', 'scene'])
        observed, _ = run('negative-inspect', [engine, 'inspect', 'scene.json', '--project', str(negative), '--source-only'])
        observed = observed['result']
        request = {'protocol_version': '1.0', 'request_id': 'oversized-ui', 'method': 'project.apply', 'params': {
            'documents': {observed['document_id']: observed['document_revision']},
            'validation_catalog': observed['validation_catalog'],
            'operations': [{'op': 'entity.create', 'document_id': observed['document_id'],
                            'entity_id': 'de000000-0000-4000-8000-000000000001',
                            'entity': {'label': 'Oversized UI negative control', 'parent': None, 'components': {
                                'engine.ui@1': {'kind': 'panel', 'rect': [-100, -100, 2000, 2000], 'anchor': 'top_left'}}}}]}}
        path = output / 'negative-apply-request.json'
        save(path, request)
        run('negative-apply', [engine, 'apply', 'scene.json', '--project', str(negative), '--request', str(path)])
        single, _ = query('negative-single', 'ui-layout', {'scene': 'scene.json', 'viewport': [400, 300]}, negative)
        result = single['result']
        require(result['layout']['diagnostics'], 'Negative layout must produce actual diagnostics')
        batch, _ = query('negative-batch', 'ui-layout-batch', {'queries': [{'query': {'scene': 'scene.json', 'viewport': [400, 300]}}]}, negative)
        require(batch['result']['results'] == [result], 'Negative layout diagnostics diverged')
        verify('negative-verifier', negative, {'result': {'scenes': [{'path': 'scene.json', 'valid': True, 'document_revision': result['document_revision']}]}}, success=False)
        negative_report = json.loads((output / 'negative-verifier/report.json').read_text())
        require(negative_report['cases'] and all(not case['passed'] for case in negative_report['cases']), 'Negative UI cases were not checked')
        after, _ = run('after-status', [engine, 'build-status', '--project', str(project)])
        require(after['result']['status'] == 'ready' and not after['result']['stale'] and
                after['result']['build_id'] == before['result']['build_id'], 'Application changed during proof')
        report.update(passed=True, build_id=before['result']['build_id'],
                      guards='Stale scene/catalog, empty/oversized batch, invalid viewport and stale verifier rejected',
                      negative='Complete single/batch layout equality; verifier rejects all oversized-panel cases')
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        save(output / 'report.json', report)
    print(json.dumps({'passed': report['passed'], 'measurements': report['measurements']}))


if __name__ == '__main__':
    main()
