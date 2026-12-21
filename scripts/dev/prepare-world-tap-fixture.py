#!/usr/bin/env python3
"""Prepare the mobile world-tap fixture: the touch-controls Arena plus an authored world pointer and label.

Starts from `prepare-mobile-fixture.py`'s project (Arena with two hold buttons), then applies, through
public `engine apply` operations only:
  - `engine.input_map@1` on the Player: `pointer_plane_axis` bindings for `move_x` and `move_z` on the
    ground plane (the bindings of `fixtures/follow-camera.mjs`) and a primary-button `dash`, so a world
    tap shows in the recorded input as an action;
  - a world label `Player label` anchored one meter above the Player (`engine.ui_world_anchor@1`).
"""
import argparse
import importlib.util
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
PLAYER = 'a0000000-0000-4000-8000-00000000000c'
LABEL = 'ec000000-0000-4000-8000-000000000030'

spec = importlib.util.spec_from_file_location('prepare_mobile_fixture', ROOT / 'scripts/dev/prepare-mobile-fixture.py')
mobile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mobile)


def call(*args):
    result = json.loads(subprocess.check_output([str(ROOT / 'target/debug/engine'), *map(str, args)], timeout=120))
    if not result['ok']:
        raise RuntimeError(result)
    return result['result']


def prepare(project):
    mobile.prepare(project)
    schema = call('schema')
    observed = call('inspect', 'scenes/main.scene.json', '--project', project)
    document = observed['document_id']
    bindings = [{
        'kind': 'pointer_plane_axis', 'axis': axis, 'normal': [0, 1, 0], 'offset': 0,
        'action': f'move_{axis}', 'min': -16, 'max': 16,
    } for axis in ('x', 'z')]
    bindings.append({'kind': 'mouse_button', 'button': 0, 'action': 'dash', 'value': 1})
    operations = [
        {'op': 'component.add', 'document_id': document, 'entity_id': PLAYER,
         'component': 'engine.input_map@1', 'value': {'bindings': bindings}},
        {'op': 'entity.create', 'document_id': document, 'entity_id': LABEL,
         'entity': {'label': 'Player label', 'parent': None, 'components': {
             'engine.ui@1': {'kind': 'panel', 'text': 'Player label', 'rect': [0, -12, 160, 40],
                             'font_size': 18, 'background': [0.05, 0.1, 0.3, 0.9]},
             'engine.ui_layout@1': {'padding': [4, 4, 4, 4]},
             'engine.ui_text@1': {'vertical_align': 'center'},
             'engine.ui_world_anchor@1': {'target': PLAYER, 'offset': [0, 1, 0]},
         }}},
    ]
    request = {'protocol_version': '1.0', 'request_id': 'world-tap-fixture', 'method': 'project.apply', 'params': {
        'documents': {document: observed['document_revision']},
        'validation_catalog': schema['validation_catalog'], 'operations': operations}}
    request_path = project / 'world-tap-request.json'
    request_path.write_text(json.dumps(request, indent=2) + '\n')
    result = call('apply', 'scenes/main.scene.json', '--project', project, '--request', request_path)
    (project / 'world-tap-receipt.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--project', type=Path, required=True)
    prepare(parser.parse_args().project.resolve())
