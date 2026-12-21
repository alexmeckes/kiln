#!/usr/bin/env python3
"""Prepare and independently score a fresh-agent repair of the existing hold fixture.

The participant must not read this coordinator or its evidence directory. This is
an opt-in local evaluation, not a security boundary or a completion-rate study.
Use --keep-build-cache only between phases of one ongoing trial; cleanup at end.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import shlex
import shutil
import time
from types import SimpleNamespace
from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parents[2]


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


fixture = module('interaction_fixture', ROOT / 'scripts/verify/check-interaction-project.py')
identity = module('agent_identity', ROOT / 'scripts/dev/run-agent-evaluation.py')


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def prepare(args):
    if args.resume_prepare:
        proof = fixture.Proof.__new__(fixture.Proof)
        proof.args = SimpleNamespace(timeout=1800)
        proof.output, proof.engine = args.output.resolve(), args.engine.resolve()
        proof.project = proof.output / 'project'
        proof.sequence, proof.started = 50, time.monotonic()
        proof.report = {'checks': []}
        fixture.require((proof.project / fixture.SCENE).is_file(), 'No prepared project to resume')
    else:
        proof = fixture.Proof(SimpleNamespace(output=args.output, engine=args.engine, timeout=1800))
    try:
        if not args.resume_prepare:
            proof.source()
        wrapper = proof.project / 'tools/engine'
        wrapper.write_text('#!/bin/sh\nexec python3 ' + shlex.quote(str(ROOT / 'scripts/fixtures/repair-engine-command.py'))
                           + ' --engine ' + shlex.quote(str(proof.engine)) + ' --logs '
                           + shlex.quote(str(proof.project / '.engine/evidence/commands')) + ' -- "$@"\n')
        wrapper.chmod(0o755)
        brief = (ROOT / 'scripts/fixtures/agent-repair-brief.txt').read_text().format(
            project=proof.project, sdk=ROOT, cli=wrapper)
        (proof.output / 'participant-brief.txt').write_text(brief)
        (proof.project / 'sources').mkdir(exist_ok=True)
        texture = ROOT / 'assets/3c834a669532b23e92a60a4782e0f37d8fd961b4e346ccb7650b10c3025a0134.png'
        shutil.copyfile(texture, proof.project / 'sources/switch.png')
        proof.call('build', '--project', proof.project, '--profile', 'dev')
        if not args.resume_prepare:
            proof.author()
        asset = proof.call('asset-import', '--project', proof.project, '--path', 'sources/switch.png')['asset_id']
        observed = proof.call('inspect', '--source-only', '--project', proof.project, fixture.SCENE)
        material = {'color_texture': asset, 'color': [1, 1, 1], 'roughness': 0.7, 'metallic': 0}
        request = {'protocol_version': '1.0', 'request_id': 'repair-fixture-material', 'method': 'project.apply', 'params': {
            'documents': {observed['document_id']: observed['document_revision']},
            'validation_catalog': observed['validation_catalog'], 'operations': [{
                'op': 'component.add', 'document_id': observed['document_id'], 'entity_id': fixture.TARGET,
                'component': 'engine.material@1', 'value': material}]}}
        save(proof.output / 'material-request.json', request)
        proof.call('apply', fixture.SCENE, '--project', proof.project, '--request', proof.output / 'material-request.json')
        baseline = proof.call('verify', '--project', proof.project, '--target', 'web', '--output', proof.output / 'baseline')
        fixture.require(baseline['full_acceptance'], 'Intact fixture did not pass full web verification')
        baseline_native = proof.call('verify', '--project', proof.project, '--target', 'macos', '--output', proof.output / 'baseline-macos')
        fixture.require(baseline_native['full_acceptance'], 'Intact fixture did not pass native macOS verification')
        files = [proof.project / fixture.SCENE, proof.project / 'game/src/interaction.rs']
        for path in files:
            shutil.copyfile(path, proof.output / ('baseline-' + path.name))
        # Controlled fault injection is deliberately outside public authoring:
        # guarded operations correctly refuse a missing asset dependency.
        scene = json.loads(files[0].read_text())
        scene['entities'][fixture.TARGET]['components']['engine.material@1']['color_texture'] = 'f' * 64
        bindings = scene['entities'][fixture.ACTOR]['components']['engine.input_map@1']['bindings']
        next(b for b in bindings if b.get('code') == 'KeyE')['action'] = 'reset_interaction'
        save(files[0], scene)
        source = files[1].read_text()
        fixture.require(source.count('    reset_held: bool,') == 1, 'Reset edge source changed')
        files[1].write_text(source.replace('    reset_held: bool,', '    #[serde(skip)]\n    reset_held: bool,'))
        proof.call('build', '--project', proof.project, '--profile', 'dev')
        protected = ['tools/engine', 'engine.toml', 'verification.json', 'sources/switch.png', 'tools/check-player.mjs']
        protected += ['tests/' + p.name for p in (proof.project / 'tests').glob('*.json')]
        record = {'format': 'engine-repair-trial-v1', 'prepared': True, 'project': str(proof.project),
                  'asset_id': asset, 'baseline': baseline, 'baseline_native': baseline_native, 'faults': ['missing texture reference', 'wrong KeyE route', 'reset edge omitted from serialization'],
                  'protected_sources': {p: digest(proof.project / p) for p in protected},
                  'initial_identity': identity.capture_identity(proof.project, proof.output, 'seeded')}
        save(proof.output / 'trial.json', record)
    finally:
        save(proof.output / 'prepare-storage.json', finish_proof(proof.project, keep_cache=args.keep_build_cache))


def evaluate(args):
    root = args.output.resolve()
    record = json.loads((root / 'trial.json').read_text())
    project = Path(record['project'])
    # Reuse the existing command owner, without creating a new project/cache.
    proof = fixture.Proof.__new__(fixture.Proof)
    proof.args = SimpleNamespace(timeout=1800)
    proof.engine, proof.output, proof.project = args.engine.resolve(), root, project
    proof.sequence, proof.started = 100, time.monotonic()
    result = {'passed': False, 'scope': 'independent frozen-submission checks; separate from participant claims'}
    try:
        result['final_identity'] = identity.capture_identity(project, root, 'submitted')
        fixture.require(result['final_identity']['sdk_source_sha256'] == record['initial_identity']['sdk_source_sha256'], 'SDK changed during participant run')
        for path, expected in record['protected_sources'].items():
            fixture.require(digest(project / path) == expected, f'Protected test/brief input changed: {path}')
        scene = json.loads((project / fixture.SCENE).read_text())
        fixture.require(scene['entities'][fixture.TARGET]['components']['engine.material@1']['color_texture'] == record['asset_id'], 'Required texture was removed or not restored')
        bindings = scene['entities'][fixture.ACTOR]['components']['engine.input_map@1']['bindings']
        fixture.require(any(b.get('code') == 'KeyE' and b.get('action') == 'interact' and b.get('value') == 1 for b in bindings), 'E does not route to interact')
        # Unpublished continuation trace uses different held-reset duration and
        # save boundary from every public scenario. Do not alter the manifest.
        actions = fixture.frames(60, move=1) + fixture.frames(180, interact=1)
        actions += fixture.frames(1, reset_interaction=1) + fixture.frames(17, reset_interaction=1, interact=1)
        request = {'path': fixture.SCENE, 'ticks': len(actions), 'seed': 23, 'checkpoint_at': 248,
                   'actions': actions, 'assertions': [
                       {'path': '/resources/interaction_proof.run@1/hold/progress_ticks', 'op': 'eq', 'value': 17},
                       {'path': '/resources/interaction_proof.run@1/activations', 'op': 'eq', 'value': 0}]}
        save(root / 'held-out.scenario.json', request)
        held_out = proof.call('scenario', '--project', project, '--request', root / 'held-out.scenario.json')
        fixture.require(held_out['passed'] and held_out['continuation']['passed'], 'Independent held-reset continuation failed')
        result['held_out'] = {'passed': True, 'checkpoint_at': 248, 'progress_ticks': 17}
        result['web'] = proof.call('verify', '--project', project, '--target', 'web', '--output', root / 'evaluated-web')
        result['macos'] = proof.call('verify', '--project', project, '--target', 'macos', '--output', root / 'evaluated-macos')
        fixture.require(result['web']['full_acceptance'] and result['macos']['full_acceptance'], 'Target verification incomplete')
        result['passed'] = True
    except BaseException as error:
        result['error'] = str(error)
        raise
    finally:
        result['storage'] = finish_proof(project, keep_cache=args.keep_build_cache)
        if 'cleanup_failed' in result['storage']:
            result['passed'] = False
        save(root / 'evaluation.json', result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('phase', choices=['prepare', 'evaluate', 'cleanup'])
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--keep-build-cache', action='store_true')
    parser.add_argument('--resume-prepare', action='store_true', help='Resume setup after an authoring failure, reusing its warm cache')
    args = parser.parse_args()
    if args.phase == 'prepare':
        require_build_space(args.output)
        prepare(args)
    elif args.phase == 'evaluate':
        evaluate(args)
    else:
        save(args.output / 'cleanup.json', finish_proof(args.output / 'project'))


if __name__ == '__main__':
    main()
