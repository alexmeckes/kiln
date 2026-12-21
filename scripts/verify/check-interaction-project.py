#!/usr/bin/env python3
"""Prove the hold-interaction recipe through an independent project and engine verify.

Creates an isolated scaffold, adds a small game-owned Rust fixture, authors its
scene through guarded public operations, declares nine regression scenarios, and
runs full verification with physical input/IndexedDB browser checks on both GPU
backends. Requires a fresh CLI, pinned Rust/Wasm/bindgen, Node and Chromium.
Evidence is always new. Sources/exports/logs are retained; successful private Cargo
caches are removed unless --keep-build-cache is specified, including on failure.
"""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import time
import uuid
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / 'scripts/fixtures/interaction-project'
SCENE = 'scenes/main.scene.json'
ACTOR = 'b8200000-0000-4000-8000-000000000001'
TARGET = 'b8200000-0000-4000-8000-000000000002'
PARENT = 'b8200000-0000-4000-8000-000000000003'
HUD = 'b8200000-0000-4000-8000-000000000004'
CAMERA = 'b8200000-0000-4000-8000-000000000005'
RESOURCE = 'interaction_proof.run@1'


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n', encoding='utf-8')


def frames(count, **actions):
    return [{'actions': actions.copy()} for _ in range(count)]


def scenarios():
    near = frames(60, move=1)
    hold = lambda count: frames(count, interact=1)
    cases = [
        ('out-of-range', hold(220), 110, 0, 0),
        ('release-retains', near + hold(13) + frames(9), 73, 13, 0),
        ('leaving-cancels', near + hold(13) + frames(60, move=-1), 73, 0, 0),
        ('threshold', near + hold(179), 180, 179, 0),
        ('completed-save', near + hold(230), 250, 180, 1),
        ('partial-save', near + hold(13) + frames(9) + hold(167), 73, 180, 1),
        ('paused-save', near + hold(13) + frames(1, pause=1) + frames(15)
         + frames(1, pause=1) + frames(9) + hold(167), 80, 180, 1),
        ('reset-held-save', near + hold(180) + frames(1, reset_interaction=1)
         + frames(5, reset_interaction=1, interact=1), 242, 5, 0),
        ('rearmed-completion', near + hold(180) + frames(1, reset_interaction=1)
         + frames(1) + hold(180), 242, 180, 1),
    ]
    result = {}
    for name, actions, checkpoint, progress, activations in cases:
        text = 'Switch online' if progress == 180 else f'Hold E: {progress * 100 // 180}%'
        values = {
            '/fault': None,
            f'/resources/{RESOURCE}/hold/progress_ticks': progress,
            f'/resources/{RESOURCE}/activations': activations,
            f'/resources/{RESOURCE}/hud': text,
            f'/scene/entities/{HUD}/components/engine.ui_state@1/text': text,
        }
        result[f'tests/{name}.scenario.json'] = {
            'path': SCENE, 'ticks': len(actions), 'seed': 17,
            'checkpoint_at': checkpoint, 'actions': actions,
            'assertions': [{'path': path, 'op': 'eq', 'value': value} for path, value in values.items()],
        }
    return result


def transform(x, y=0, scale=1):
    return {'translation': [x, y, 0], 'rotation': [0, 0, 0, 1], 'scale': [scale] * 3}


def entities():
    bindings = [
        {'kind': 'keyboard', 'code': code, 'action': action, 'value': value}
        for code, action, value in [('ArrowRight', 'move', 1), ('ArrowLeft', 'move', -1),
                                    ('KeyE', 'interact', 1), ('KeyR', 'reset_interaction', 1),
                                    ('Escape', 'pause', 1)]
    ]
    return {
        ACTOR: {'label': 'Nonphysical proof actor', 'parent': None, 'components': {
            'engine.transform3d@1': transform(0, scale=0.35),
            'engine.shape@1': {'kind': 'box', 'color': [0.2, 0.7, 1]},
            'engine.input_map@1': {'bindings': bindings},
        }},
        PARENT: {'label': 'Switch anchor', 'parent': None, 'components': {
            'engine.transform3d@1': transform(2),
        }},
        TARGET: {'label': 'Selected switch', 'parent': PARENT, 'components': {
            'engine.transform3d@1': transform(1, scale=0.5),
            'engine.shape@1': {'kind': 'box', 'color': [1, 0.6, 0.1]},
        }},
        HUD: {'label': 'Interaction HUD', 'parent': None, 'components': {
            'engine.ui@1': {'text': 'Hold E: 0%', 'rect': [12, 12, 220, 36],
                            'fit_viewport': True, 'font_size': 18,
                            'binding': {'resource': RESOURCE, 'pointer': '/hud', 'format': '{value}'}},
        }},
        CAMERA: {'label': 'Proof camera', 'parent': None, 'components': {
            'engine.transform3d@1': transform(1.5),
            'engine.camera2d@1': {'height': 5, 'minimum_width': 6, 'viewport_insets': [60, 12, 12, 12]},
        }},
    }


class Proof:
    def __init__(self, args):
        self.args = args
        self.engine = args.engine.resolve()
        require(self.engine.is_file(), 'Build the current engine_cli first')
        self.output = args.output.resolve()
        self.output.parent.mkdir(parents=True, exist_ok=True)
        self.output.mkdir()
        require_build_space(self.output)
        self.project = self.output / 'project'
        self.started = time.monotonic()
        self.sequence = 0
        self.report = {'format': 'interaction-independent-project-proof-v1', 'passed': False,
                       'checks': [], 'project': str(self.project), 'sdk': str(ROOT),
                       'generator_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest()}

    def record(self, message):
        self.report['checks'].append(message)
        print(json.dumps({'check': message, 'seconds': round(time.monotonic() - self.started, 2)}), flush=True)

    def call(self, *arguments, failure=None):
        self.sequence += 1
        prefix = self.output / f'{self.sequence:02d}-{arguments[0]}'
        command = [str(self.engine), *map(str, arguments)]
        save(prefix.with_suffix('.command.json'), command)
        with prefix.with_suffix('.stdout.json').open('w') as stdout, prefix.with_suffix('.stderr.txt').open('w') as stderr:
            process = subprocess.Popen(command, cwd=ROOT, stdout=stdout, stderr=stderr,
                                       start_new_session=os.name != 'nt')
            try:
                deadline = time.monotonic() + self.args.timeout
                while True:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise subprocess.TimeoutExpired(command, self.args.timeout)
                    try:
                        result = process.wait(timeout=min(15, remaining))
                        break
                    except subprocess.TimeoutExpired:
                        print(json.dumps({'phase': arguments[0], 'status': 'running',
                                          'seconds': round(time.monotonic() - self.started, 2),
                                          'log': str(prefix.with_suffix('.stderr.txt'))}), flush=True)
            except BaseException:
                if os.name != 'nt':
                    os.killpg(process.pid, signal.SIGTERM)
                else:
                    process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    if os.name != 'nt':
                        os.killpg(process.pid, signal.SIGKILL)
                    else:
                        process.kill()
                    process.wait()
                raise
        envelope = json.loads(prefix.with_suffix('.stdout.json').read_text())
        if failure:
            require(result != 0 and envelope.get('ok') is False and envelope['error']['code'] == failure,
                    f'Expected {failure}; inspect {prefix}')
            return envelope['error']
        require(result == 0 and envelope.get('ok') is True, f'Command failed; inspect {prefix}: {envelope.get("error")}')
        return envelope['result']

    def source(self):
        self.call('new', self.project, '--template', 'game')
        source = self.project / 'game/src/lib.rs'
        original = source.read_text()
        marker = '    Ok(builder)\n}'
        require(marker in original, 'Template build insertion point changed')
        source.write_text('mod interaction;\n' + original.replace(marker, '    interaction::install(&mut builder)?;\n' + marker, 1))
        shutil.copy2(FIXTURE / 'interaction.rs', source.parent / 'interaction.rs')
        (self.project / 'tools').mkdir()
        shutil.copy2(FIXTURE / 'check-player.mjs', self.project / 'tools/check-player.mjs')
        cases = scenarios()
        for relative, case in cases.items():
            save(self.project / relative, case)
        manifest = self.project / 'engine.toml'
        # The scaffold owns this one-line declaration; verify its shape first.
        lines = manifest.read_text().splitlines()
        require(sum(line.startswith('tests = ') for line in lines) == 1, 'Template test declaration changed')
        manifest.write_text('\n'.join('tests = ' + json.dumps(list(cases)) if line.startswith('tests = ') else line for line in lines) + '\n')
        save(self.project / 'verification.json', {
            'browser_check': 'tools/check-player.mjs',
            'ui': {'viewports': [[1280, 720], [390, 844], [844, 390]], 'allow': []},
        })
        self.report['scenario_paths'] = list(cases)
        self.report['fixture_sha256'] = {
            p.name: hashlib.sha256(p.read_bytes()).hexdigest()
            for p in [FIXTURE / 'interaction.rs', FIXTURE / 'check-player.mjs']
        }
        self.record('Scaffolded isolated project with a game-owned hold helper consumer and nine declared regression traces')

    def author(self):
        observed = self.call('inspect', self.project / SCENE)
        operations = [{'op': 'entity.delete', 'document_id': observed['document_id'], 'entity_id': entity, 'expected': value, 'children': 'reject'}
                      for entity, value in observed['scene']['entities'].items()]
        operations.extend({'op': 'entity.create', 'document_id': observed['document_id'],
                           'entity_id': entity, 'entity': value} for entity, value in entities().items())
        request = {'protocol_version': '1.0', 'request_id': 'interaction-proof-scene',
                   'method': 'project.apply', 'params': {
                       'documents': {observed['document_id']: observed['document_revision']},
                       'validation_catalog': observed['validation_catalog'], 'operations': operations}}
        path = self.output / 'author-request.json'
        save(path, request)
        receipt = self.call('apply', SCENE, '--project', self.project, '--request', path)
        require(self.call('apply', SCENE, '--project', self.project, '--request', path) == receipt,
                'Same-payload retry did not return the original receipt')
        request['request_id'] = 'interaction-proof-stale-scene'
        save(self.output / 'stale-request.json', request)
        before = (self.project / SCENE).read_bytes()
        self.call('apply', SCENE, '--project', self.project, '--request', self.output / 'stale-request.json', failure='revision_conflict')
        require((self.project / SCENE).read_bytes() == before, 'Rejected stale edit mutated the scene')
        self.report['authored_scene_sha256'] = hashlib.sha256(before).hexdigest()
        self.record('Public scene authoring preserves original guards, exact retry and stale-edit rejection')

    def run(self):
        self.source()
        self.call('build', '--project', self.project, '--profile', 'dev')
        self.record('Independent development native/Wasm application built')
        self.author()
        acceptance = self.call('verify', '--project', self.project, '--output', self.output / 'acceptance',
                               '--backend', 'both', '--timeout', str(self.args.timeout), '--browser-timeout', '180')
        require(acceptance.get('passed') is True and acceptance.get('full_acceptance') is True,
                'Full verification did not accept both browser backends')
        self.report['acceptance'] = acceptance
        browser = json.loads((self.output / 'acceptance/browser/report.json').read_text())
        require(len(browser['backends']) == 2 and all(row.get('game', {}).get('passed') is True for row in browser['backends']),
                'Interaction hook did not pass on both backends')
        self.record('All nine scenarios, exact parity/save continuation, authored/live UI, release export and physical-input/IndexedDB hooks passed')
        self.report['passed'] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    parser.add_argument('--output', type=Path, default=ROOT / 'test-results' / f'interaction-project-{stamp}-{uuid.uuid4().hex[:8]}')
    parser.add_argument('--timeout', type=int, default=1800, help='Seconds per child command')
    parser.add_argument('--keep-build-cache', action='store_true')
    args = parser.parse_args()
    require(args.timeout > 0, 'Timeout must be positive')
    proof = Proof(args)
    try:
        proof.run()
    except BaseException as error:
        proof.report['error'] = f'{type(error).__name__}: {error}'
        raise
    finally:
        proof.report['storage_cleanup'] = finish_proof(proof.project, keep_cache=args.keep_build_cache)
        proof.report['build_cache_retained'] = (proof.project / '.engine/target').exists()
        proof.report['seconds'] = round(time.monotonic() - proof.started, 2)
        save(proof.output / 'report.json', proof.report)
        print(json.dumps(proof.report, indent=2), flush=True)


if __name__ == '__main__':
    main()
