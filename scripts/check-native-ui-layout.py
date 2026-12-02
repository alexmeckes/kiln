#!/usr/bin/env python3
"""Prove native-only authored UI batches on the existing Workshop Focus HUD.

--owned-project authorizes temporary guarded scene edits and completed-proof
cache cleanup. Native commands use an absent wasm-bindgen and preserve every
selected publication byte. The final paired iteration checks every scenario
declared by Workshop. Wasm editor previews compare complete layouts without startup.
Timings are shared-host observations, not a performance guarantee or GPU proof.
"""

import argparse
import copy
import importlib.util
import json
from pathlib import Path
import signal
import statistics

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('native_authoring_proof', ROOT / 'scripts/check-native-authoring.py')
native = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native)
require, save, digest = native.require, native.save, native.digest
VIEWPORTS = [[1280, 720], [390, 844], [844, 390]]
FOCUS = native.FOCUS_TIMER
AIM_LEFT = '10000000-0000-4000-8000-000000008100'


def publication_bytes(project):
    """Hash payloads of every selected profile, including native and browser files."""
    builds = project / '.engine/builds'
    ids = {json.loads(path.read_text()).get('build_id')
           for path in (project / '.engine').glob('build-status*.json')}
    return {str(path.relative_to(project)): digest(path.read_bytes())
            for build_id in sorted(value for value in ids if value)
            for path in sorted((builds / build_id).rglob('*')) if path.is_file()}


class Proof(native.Proof):
    def __init__(self, args):
        super().__init__(args)
        self.report.update(format='engine-native-ui-layout-v1', scope=__doc__,
                           script_sha256=digest(Path(__file__).read_bytes()),
                           inherited_helper_sha256=digest((ROOT / 'scripts/check-native-authoring.py').read_bytes()),
                           wasm_helper_sha256=digest((ROOT / 'scripts/check-native-ui-layout.mjs').read_bytes()))
        self.original_model = json.loads(self.original_scene)
        self.broken_model = copy.deepcopy(self.original_model)
        self.broken_model['entities'][FOCUS]['components']['engine.ui_layout@1']['height'] = {
            'kind': 'px', 'value': 4000}
        self.publications = publication_bytes(self.project)
        self.report['selected_publication_bytes_before'] = self.publications
        self.captures = []

    def call(self, label, arguments, *, failure=None, native=True):
        before = self.scene.read_bytes()
        try:
            return super().call(label, arguments, failure=failure, native=native)
        finally:
            # An interrupted apply can commit before its response is lost. Adopt
            # only our exact intended content, and only if we owned its preimage.
            after = self.scene.read_bytes()
            if before == self.last_scene and after != before:
                if json.loads(after) in (self.original_model, self.broken_model):
                    self.last_scene = after
            if native:
                require(publication_bytes(self.project) == self.publications,
                        label + ': native operation changed selected publication bytes')

    def request(self, observed, viewports=VIEWPORTS):
        return {'validation_catalog': observed['result']['validation_catalog'], 'queries': [
            {'query': {'scene': native.SCENE, 'viewport': viewport, 'scroll': {},
                       'input': {'controls': [{'entity': AIM_LEFT, 'value': [0.75, 0]}]}},
             'document_revision': observed['result']['document_revision']} for viewport in viewports]}

    def batch(self, label, observed, request=None, *, failure=None):
        before = self.scene.read_bytes()
        result = self.author(label, {'operation': 'ui_layout_batch', 'context': observed['context'],
                                    'request': request if request is not None else self.request(observed)},
                             failure=failure)
        require(self.scene.read_bytes() == before, label + ': read-only batch changed authored source')
        if failure:
            body = json.loads((self.output / (label + '.json')).read_text())
            require('result' not in body, label + ': failed batch returned partial results')
        else:
            require(result['result']['scope'] == 'authored_ui_without_startup', 'Wrong batch scope')
        return result

    def edit_height(self, label, observed, expected, value):
        request = {'protocol_version': '1.0', 'request_id': self.prefix + '-' + label,
                   'method': 'project.apply', 'params': {
                       'documents': {observed['result']['document_id']: observed['result']['document_revision']},
                       'validation_catalog': observed['result']['validation_catalog'],
                       'operations': [{'op': 'component.set', 'document_id': observed['result']['document_id'],
                                       'entity_id': FOCUS, 'component': 'engine.ui_layout@1',
                                       'pointer': '/height', 'expected': expected, 'value': value}]}}
        self.apply(label, observed, request)

    def capture(self, label, observed):
        batch = self.batch(label + '-batch', observed)
        source = self.output / (label + '-scene.json')
        source.write_bytes(self.scene.read_bytes())
        require(digest(source.read_bytes()) == observed['result']['document_revision'],
                'Captured scene bytes changed after the original observation')
        results = batch['result']['results']
        require(len(results) == len(VIEWPORTS), 'Missing viewport observation')
        for viewport, result in zip(VIEWPORTS, results):
            require(result['layout']['viewport'] == viewport
                    and result['document_revision'] == observed['result']['document_revision']
                    and result['validation_catalog'] == observed['result']['validation_catalog'],
                    'Batch lost original scene/catalog/viewport guards')
        self.captures.append({'label': label, 'source': str(source), 'source_sha256': digest(source.read_bytes()),
                              'results': results, 'queries': self.request(observed)['queries']})
        save(self.output / 'captured-layouts.json', self.captures)
        return results

    def measure(self, observed, expected):
        samples = []
        for repetition in range(3):
            # Alternate order after warmup without replacing the original context.
            batched, singles = None, []
            batch_seconds = single_seconds = 0
            order = ('batch', 'singles') if repetition % 2 == 0 else ('singles', 'batch')
            for mode in order:
                if mode == 'batch':
                    batched = self.batch(f'warm-{repetition}-batch', observed)['result']['results']
                    batch_seconds = self.report['steps'][-1]['seconds']
                else:
                    for index, viewport in enumerate(VIEWPORTS):
                        result = self.batch(f'warm-{repetition}-single-{index}', observed,
                                            self.request(observed, [viewport]))
                        singles.extend(result['result']['results'])
                        single_seconds += self.report['steps'][-1]['seconds']
            require(batched == singles == expected, 'Warm complete single-item/batch results differ')
            samples.append({'batch_seconds': batch_seconds, 'three_single_item_batches_seconds': single_seconds})
        self.report['measurements'] = {
            'samples': samples, 'warm_same_context': True, 'complete_result_equality': True,
            'batch_median_seconds': statistics.median(row['batch_seconds'] for row in samples),
            'single_median_seconds': statistics.median(row['three_single_item_batches_seconds'] for row in samples)}

    def restore(self):
        require(self.source.read_bytes() == self.original_source, 'Concurrent Rust source change preserved')
        current = self.scene.read_bytes()
        require(current == self.last_scene, 'Concurrent scene edit preserved during restoration')
        if json.loads(current) != self.original_model:
            require(json.loads(current) == self.broken_model, 'Refusing to overwrite unrelated scene changes')
            observed = self.inspect('restore-inspect')
            self.edit_height('restore-height', observed, {'kind': 'px', 'value': 4000},
                             self.original_model['entities'][FOCUS]['components']['engine.ui_layout@1']['height'])
        require(json.loads(self.scene.read_bytes()) == self.original_model, 'Guarded repair changed other scene content')
        require(self.scene.read_bytes() == self.last_scene, 'Concurrent formatting edit preserved')
        if self.last_scene != self.original_scene:
            self.scene.write_bytes(self.original_scene)
            self.last_scene = self.original_scene
        self.report['authored_bytes_restored'] = self.scene.read_bytes() == self.original_scene

    def run(self):
        require_build_space(self.project)
        baseline = self.inspect('baseline-inspect')
        expected = self.capture('baseline', baseline)
        self.measure(baseline, expected)
        wrong_context = copy.deepcopy(baseline)
        wrong_context['context']['native_sha256'] = '0' * 64
        self.batch('tampered-context', wrong_context, failure='native_authoring_context_conflict')
        for label, field, value, code in [
            ('stale-catalog', 'validation_catalog', '0' * 64, 'ui_batch_catalog_changed'),
            ('missing-catalog', 'validation_catalog', None, 'invalid_request'),
            ('stale-document', 'document_revision', '0' * 64, 'ui_batch_scene_changed'),
            ('missing-document', 'document_revision', None, 'invalid_request')]:
            request = self.request(baseline)
            target = request if field == 'validation_catalog' else request['queries'][1]
            if value is None:
                del target[field]
            else:
                target[field] = value
            self.batch(label, baseline, request, failure=code)
        original_height = self.original_model['entities'][FOCUS]['components']['engine.ui_layout@1']['height']
        self.edit_height('break-focus-height', baseline, original_height, {'kind': 'px', 'value': 4000})
        self.batch('stale-scene-context', baseline, failure='native_authoring_context_conflict')
        broken = self.inspect('broken-inspect')
        require(broken['context'] != baseline['context'], 'Scene compile input did not invalidate native context')
        results = self.capture('broken', broken)
        for result in results:
            layout = result['layout']
            focus = layout['elements'][FOCUS]
            require(any(item['entity'] == FOCUS and item['code'] in ('ui_clipped', 'ui_overflow')
                        for item in layout['diagnostics']), 'Broken Focus HUD produced no clipping/overflow diagnostic')
            require(focus['clip'] != focus['rect'], 'Oversized Focus HUD was not clipped')
        self.restore()
        repaired = self.inspect('repaired-inspect')
        require(self.capture('repaired', repaired) == expected, 'Complete repaired authored observations differ from baseline')
        self.report['selection_after_native'] = native.selection(self.project)
        self.report['selected_publication_bytes_after_native'] = publication_bytes(self.project)
        verification = self.call('iteration', ['verify', '--mode', 'iteration', '--target', 'web',
                                               '--timeout', str(self.args.timeout),
                                               '--output', self.output / 'iteration'], native=False)
        self.report['iteration'] = verification
        self.report['iteration_detail'] = native.validate_iteration(self.output, verification)
        self.compare_wasm()
        self.report['passed'] = True

    def compare_wasm(self):
        status = self.call('paired-build-status', ['build-status'], native=False)
        require(status['status'] == 'ready' and status['stale'] is False
                and status['build_id'] == self.report['iteration_detail']['development_build_id'], 'Paired build is stale')
        stdout_path, stderr_path = self.output / 'wasm-layouts.json', self.output / 'wasm-layouts.stderr.log'
        with stdout_path.open('w') as stdout, stderr_path.open('w') as stderr:
            result = native.owned.run_owned(['node', ROOT / 'scripts/check-native-ui-layout.mjs',
                                            '--web', status['web'], '--captures', self.output / 'captured-layouts.json'],
                                           self.args.timeout, stdout=stdout, stderr=stderr)
        require(result.returncode == 0, 'Complete authored Wasm comparison failed; inspect retained logs')
        self.report['wasm'] = json.loads(stdout_path.read_text())
        require(self.report['wasm']['passed'] is True and self.report['wasm']['exact_cases'] == 9,
                'Wasm comparison omitted captured authored layouts')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--owned-project', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--timeout', type=int, default=5400)
    parser.add_argument('--keep-build-cache', action='store_true', help='Retain for an explicit immediate follow-up')
    args = parser.parse_args()
    require(args.timeout > 0, 'Command timeout must be positive')
    proof = Proof(args)

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Native UI layout proof cancelled')

    signal.signal(signal.SIGTERM, interrupted)
    try:
        proof.run()
    except BaseException as error:
        proof.report.update(passed=False, error=str(error))
    finally:
        try:
            proof.restore()
        except BaseException as error:
            proof.report.update(passed=False, restore_failed=str(error))
        finally:
            # Shared run_owned reaps compiler/worker groups on every exit path.
            proof.report['cleanup'] = finish_proof(proof.project, keep_cache=args.keep_build_cache)
            if 'cleanup_failed' in proof.report['cleanup']:
                proof.report['passed'] = False
            save(proof.output / 'report.json', proof.report)
    print(json.dumps(proof.report))
    return 0 if proof.report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
