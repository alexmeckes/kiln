#!/usr/bin/env python3
"""Prepare the existing Arena scene plus two native touch controls via public operations."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def prepare(project):
    project.mkdir(parents=True, exist_ok=False)
    (project / 'scenes').mkdir()
    shutil.copy2(ROOT / 'examples/arena.scene.json', project / 'scenes/main.scene.json')
    engine = ROOT / 'target/debug/engine'

    def call(*args):
        result = json.loads(subprocess.check_output([str(engine), *map(str, args)], timeout=120))
        if not result['ok']:
            raise RuntimeError(result)
        return result['result']

    schema = call('schema')
    observed = call('inspect', 'scenes/main.scene.json', '--project', project)
    operations = []
    for suffix, label, action, rect in [('1', 'Move right', 'move_x', [20, 160, 150, 80]), ('2', 'Move forward', 'move_z', [190, 160, 150, 80])]:
        operations.append({'op': 'entity.create', 'document_id': observed['document_id'], 'entity_id': f'ec000000-0000-4000-8000-00000000000{suffix}', 'entity': {'label': label, 'parent': None, 'components': {
            'engine.ui@1': {'kind': 'button', 'text': label, 'rect': rect, 'font_size': 18, 'background': [0.12, 0.25, 0.4, 1]},
            'engine.ui_control@1': {'kind': 'hold', 'action': action, 'value': 1},
        }}})
    request = {'protocol_version': '1.0', 'request_id': 'mobile-fixture-controls', 'method': 'project.apply', 'params': {
        'documents': {observed['document_id']: observed['document_revision']},
        'validation_catalog': schema['validation_catalog'], 'operations': operations}}
    request_path = project / 'touch-request.json'
    request_path.write_text(json.dumps(request, indent=2) + '\n')
    result = call('apply', 'scenes/main.scene.json', '--project', project, '--request', request_path)
    (project / 'touch-receipt.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    prepare(parser.parse_args().project.resolve())
