#!/usr/bin/env python3
"""Prove native feedback GPU captures on the existing owned Workshop Focus HUD.

Uses bounded request copies, one existing project cache and no new game/export.
Complete CPU/capture scenario and save evidence must match. Real PNG checks cover
input boundaries, pause ticks, repeated pixels, UI changes and padded odd widths.
Three source-description edits measure warm edit-to-image latency; initial setup
and unchanged-code capture overhead are separate shared-host observations.
Native operations use an absent wasm-bindgen and preserve selected publications.
Final iteration verifies every existing scenario and exact native/Wasm saves.
"""

import argparse
import copy
import importlib.util
import json
import math
from pathlib import Path
import re
import signal
import statistics
import time

from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent


def load_helper(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / 'scripts' / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


layout = load_helper('native_capture_layout', 'check-native-ui-layout.py')
player = load_helper('native_capture_player', 'check-native-player.py')
native = layout.native
require, save, digest = native.require, native.save, native.digest
SIZE = [801, 450]
SHA256 = re.compile(r'^[0-9a-f]{64}$')


def focus_pixels(image, rectangle):
    width, height, rgba = image
    x, y, w, h = rectangle
    left, top = max(0, math.floor(x)), max(0, math.floor(y))
    right, bottom = min(width, math.ceil(x + w)), min(height, math.ceil(y + h))
    require(right > left and bottom > top, 'Focus UI crop is empty')
    return b''.join(rgba[(row * width + left) * 4:(row * width + right) * 4]
                    for row in range(top, bottom))


class Proof(native.Proof):
    def __init__(self, args):
        super().__init__(args)
        self.publications = layout.publication_bytes(self.project)
        self.tests = {name: (self.project / f'tests/focus-{name}.scenario.json').read_bytes()
                      for name in ('active', 'pause')}
        self.requests = {name: json.loads(data) for name, data in self.tests.items()}
        # Keep original assertions. Extra observation copies give a shared-solver
        # rectangle for the exact odd-width native image, without changing inputs.
        self.requests['active']['ui_observations'].extend([
            {'at': at, 'viewport': SIZE, 'assertions': [
                {'path': '/elements/' + native.FOCUS_TIMER, 'op': 'exists'}]}
            for at in (0, 1, 30)])
        self.report.update(format='engine-native-feedback-capture-v1', scope=__doc__,
                           script_sha256=digest(Path(__file__).read_bytes()),
                           helper_sha256={name: digest((ROOT / 'scripts' / name).read_bytes())
                                          for name in ('check-native-authoring.py', 'check-native-ui-layout.py',
                                                       'check-native-player.py')},
                           scenario_sha256={name: digest(data) for name, data in self.tests.items()},
                           selected_publication_bytes_before=self.publications)

    def call(self, label, arguments, *, failure=None, native=True):
        try:
            return super().call(label, arguments, failure=failure, native=native)
        finally:
            if native:
                require(layout.publication_bytes(self.project) == self.publications,
                        label + ': selected publication payload changed')

    def captures(self, label, boundaries, *, size=SIZE):
        return [{'at': at, 'output': str(self.output / f'{label}-{index}.png'),
                 'width': size[0], 'height': size[1]}
                for index, at in enumerate(boundaries)]

    def feedback(self, label, request, captures=None, *, failure=None):
        request_path = self.output / (label + '-request.json')
        save(request_path, request)
        arguments = ['feedback', '--request', request_path, '--timeout-ms', '120000']
        if captures is not None:
            capture_path = self.output / (label + '-captures.json')
            save(capture_path, captures)
            arguments.extend(['--captures', capture_path])
        value = self.call(label, arguments, failure=failure)
        self.feedback_completed = time.monotonic()
        if failure:
            return None
        require(value['scope'] == 'native_feedback' and value['acceptance'] is False
                and value['passed'] is True and value['scenario']['passed'] is True
                and value['scenario']['continuation']['passed'] is True,
                label + ': scenario/save continuation did not pass')
        require(all(SHA256.fullmatch(value[key]) for key in ('source_hash', 'native_sha256'))
                and value['identities'], label + ': missing native build provenance')
        if captures is not None:
            self.check_captures(label, captures, value)
        return value

    def check_captures(self, label, declared, value):
        receipts = value['captures']
        require(len(receipts) == len(declared) and value['renderer_capabilities'],
                label + ': wrong capture count or missing native GPU provenance')
        images = []
        for index, (request, receipt) in enumerate(zip(declared, receipts)):
            path = Path(request['output'])
            require(receipt['index'] == index and receipt['at'] == request['at']
                    and receipt['output'] == str(path)
                    and receipt['width'] == request['width'] and receipt['height'] == request['height'],
                    label + ': capture receipt lost request order/boundary/dimensions')
            require(receipt['state_unchanged'] is True
                    and receipt['state_before'] == receipt['state_after'],
                    label + ': capture mutated complete state or checkpoint')
            require(SHA256.fullmatch(receipt['state_before']['snapshot_sha256'])
                    and SHA256.fullmatch(receipt['state_before']['checkpoint_sha256'])
                    and SHA256.fullmatch(receipt['pixel_sha256']), label + ': missing complete/pixel digests')
            require(receipt['alpha'] == 1, label + ': capture sampled an unsupported fractional pose')
            require(receipt['ui'] == 'shared_native_ui' and receipt['window_created'] is False
                    and receipt['surface_created'] is False, label + ': wrong native capture host/UI route')
            require(path.is_file() and path.stat().st_size <= 20 * 1024 ** 2,
                    label + ': PNG missing or exceeds bounded capture dimensions')
            image = player.png_rgba(path)
            require(list(image[:2]) == [request['width'], request['height']]
                    and digest(image[2]) == receipt['pixel_sha256']
                    and digest(path.read_bytes()) == receipt['png_sha256'], label + ': PNG/readback pixels differ')
            if request['width'] > 1:
                require(any(max(image[2][i:i + 3]) > 32 for i in range(0, len(image[2]), 4)),
                        label + ': native GPU image has no visible content')
            images.append(image)
        return images

    def compare(self, label, cpu, captured):
        # This includes every assertion, full snapshot, UI observation, complete
        # checkpoint save envelope and restored endpoint; hashes alone are weaker.
        require(cpu['scenario'] == captured['scenario'], label + ': capture changed complete CPU scenario/save evidence')
        require(all(cpu[key] == captured[key] for key in ('source_hash', 'identities')),
                label + ': CPU/capture commands used different source or simulation identities')
        # Capture enables the native GPU feature. Its executable may differ from
        # the CPU worker while factory/content/simulation identities remain exact.
        self.report.setdefault('cpu_capture_comparisons', []).append({
            'label': label, 'source_hash': cpu['source_hash'], 'identities': cpu['identities'],
            'cpu_native_sha256': cpu['native_sha256'], 'capture_native_sha256': captured['native_sha256'],
            'complete_scenario_and_save_equal': True})

    def boundaries(self):
        active = self.requests['active']
        started = time.monotonic()
        capture = self.feedback('initial-capture', active, self.captures('initial', [30, 0, 30, 1]))
        self.report['initial_capture_seconds'] = self.feedback_completed - started
        self.report['renderer_capabilities'] = capture['renderer_capabilities']
        cpu = self.feedback('active-cpu', active)
        self.compare('active', cpu, capture)
        receipts = capture['captures']
        require([row['tick'] for row in receipts] == [30, 0, 30, 1],
                'Capture receipts lost requested ordering or boundary ticks')
        require(receipts[0]['pixel_sha256'] == receipts[2]['pixel_sha256'], 'Repeated same-boundary native pixels differ')
        images = [player.png_rgba(Path(row['output'])) for row in receipts]
        crops = []
        for at, image in ((0, images[1]), (1, images[3])):
            rows = [row for row in capture['scenario']['ui_observations']
                    if row['at'] == at and row['layout']['viewport'] == SIZE]
            require(len(rows) == 1, 'Missing odd-width live Focus geometry')
            element = rows[0]['layout']['elements'][native.FOCUS_TIMER]
            crops.append(focus_pixels(image, element['clip']))
        require(crops[0] != crops[1], 'Ready/active Focus UI produced identical native UI pixels')
        pause = self.requests['pause']
        paused_cpu = self.feedback('pause-cpu', pause)
        paused = self.feedback('pause-capture', pause, self.captures('pause', [31, 60, 91, 92]))
        self.compare('pause', paused_cpu, paused)
        require([row['tick'] for row in paused['captures']] == [30, 30, 30, 31],
                'Paused input boundaries were confused with simulation ticks')
        self.report['exact_cpu_capture_state_and_save'] = True
        self.report['gpu_checks'] = {'boundaries': [0, 1, 30], 'odd_viewport': SIZE,
                                     'requested_order_preserved': [30, 0, 30, 1],
                                     'duplicate_pixels_equal': True, 'focus_ui_pixels_changed': True,
                                     'paused_boundary_ticks': [30, 30, 30, 31]}

    def controls(self):
        request = self.requests['active']
        controls = []
        for label, field, value in [('zero-width', 'width', 0), ('zero-height', 'height', 0),
                                     ('oversized-width', 'width', 2049), ('out-of-range', 'at', 31)]:
            captures = self.captures(label, [0])
            captures[0][field] = value
            controls.append((label, captures, 'invalid_feedback_capture'))
        controls.append(('over-count', self.captures('over-count', [0] * 17), 'invalid_feedback_capture'))
        duplicate = self.captures('duplicate-path', [0, 1])
        duplicate[1]['output'] = duplicate[0]['output']
        controls.append(('duplicate-path', duplicate, 'invalid_feedback_capture'))
        missing = self.captures('missing-parent', [0])
        missing[0]['output'] = str(self.output / 'absent-parent' / 'capture.png')
        controls.append(('missing-parent', missing, 'io_error'))
        preexisting = self.output / 'preexisting.png'
        sentinel = b'Owned proof sentinel: never overwrite\n'
        preexisting.write_bytes(sentinel)
        occupied = self.captures('occupied', [0])
        occupied[0]['output'] = str(preexisting)
        controls.append(('occupied', occupied, 'feedback_capture_exists'))
        for label, captures, code in controls:
            self.feedback(label, request, captures, failure=code)
            require(all(not Path(row['output']).exists() for row in captures if Path(row['output']) != preexisting),
                    label + ': rejected admission wrote a partial image')
            require(preexisting.read_bytes() == sentinel, label + ': existing output was overwritten')
        maximum = self.feedback('maximum-count', request, self.captures('maximum-count', [0] * 16, size=[1, 1]))
        require(len(maximum['captures']) == 16, 'Valid maximum capture count did not complete')

    def measure(self):
        request = self.requests['active']
        overhead = []
        for index in range(3):
            pair = {}
            for mode in (('cpu', 'image') if index % 2 == 0 else ('image', 'cpu')):
                label = f'warm-{index}-{mode}'
                pair[mode] = self.feedback(label, request, self.captures(label, [30]) if mode == 'image' else None)
                pair[mode + '_seconds'] = self.report['steps'][-1]['seconds']
            self.compare('warm-overhead', pair['cpu'], pair['image'])
            overhead.append({**{key: pair[key] for key in ('cpu_seconds', 'image_seconds')},
                             'cpu_cargo_output': pair['cpu']['cargo_output'],
                             'image_cargo_output': pair['image']['cargo_output']})
        edits = []
        for index in range(3):
            changed = self.original_source.replace(native.DESCRIPTION,
                                                   native.DESCRIPTION + f' (capture proof {index})'.encode())
            started = time.monotonic()
            self.write_source(changed)
            label = f'edit-{index}'
            value = self.feedback(label, request, self.captures(label, [30]))
            elapsed = self.feedback_completed - started
            require(0 < value['cargo_output']['messages']['compiled_artifacts'] <= 2,
                    label + ': expected only the game/native wrapper to compile after a code edit')
            edits.append({'edit_to_image_seconds': elapsed, 'source_sha256': digest(changed),
                          'source_hash': value['source_hash'], 'native_sha256': value['native_sha256'],
                          'timings_ms': value['timings_ms']})
        require(len({row['source_hash'] for row in edits}) == 3, 'Edited source was not freshly observed')
        self.report['measurement'] = {'controlled_host': False, 'warm_noedit_pairs': overhead,
                                      'cpu_median_seconds': statistics.median(row['cpu_seconds'] for row in overhead),
                                      'image_median_seconds': statistics.median(row['image_seconds'] for row in overhead),
                                      'changed_code_samples': edits,
                                      'edit_to_image_median_seconds': statistics.median(row['edit_to_image_seconds'] for row in edits),
                                      'scope': 'Native command wall latency through a real GPU PNG; initial setup separate. No paired/browser speedup claim.'}

    def restore(self):
        self.write_source(self.original_source)
        require(self.scene.read_bytes() == self.original_scene
                and all((self.project / f'tests/focus-{name}.scenario.json').read_bytes() == data
                        for name, data in self.tests.items()), 'Concurrent authored fixture change preserved')
        self.report['authored_bytes_restored'] = True

    def run(self):
        require_build_space(self.project)
        self.boundaries()
        self.controls()
        self.measure()
        self.restore()
        self.report['selection_after_native'] = native.selection(self.project)
        self.report['selected_publication_bytes_after_native'] = layout.publication_bytes(self.project)
        verification = self.call('iteration', ['verify', '--mode', 'iteration', '--target', 'web',
                                               '--output', self.output / 'iteration'], native=False)
        self.report['iteration'] = verification
        self.report['iteration_detail'] = native.validate_iteration(self.output, verification)
        self.report['passed'] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--owned-project', type=Path, required=True,
                        help='Existing Workshop fixture; authorizes temporary edits and completed-proof cache cleanup')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--timeout', type=int, default=5400, help='Seconds per owned command, including cold compilation')
    parser.add_argument('--keep-build-cache', action='store_true', help='Retain only for an explicit immediate follow-up')
    args = parser.parse_args()
    require(args.timeout > 0, 'Command timeout must be positive')
    proof = Proof(args)

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Native feedback capture proof cancelled')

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
            # run_owned owns and reaps compiler/worker groups on every exit path.
            proof.report['cleanup'] = finish_proof(proof.project, keep_cache=args.keep_build_cache)
            if 'cleanup_failed' in proof.report['cleanup']:
                proof.report['passed'] = False
            save(proof.output / 'report.json', proof.report)
    print(json.dumps(proof.report))
    return 0 if proof.report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
