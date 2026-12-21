#!/usr/bin/env python3
"""Prepare the 2D mechanisms course using Rust tile projection and guarded publication.

--publish imports the original atlas and writes the reviewed scene through a
project transaction. --replace explicitly regenerates an existing destination.
Failed guards are retained, never refreshed automatically.
"""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import tempfile
import uuid
from mechanics_assets import atlas_png, definitions

SDK = Path(__file__).resolve().parents[2]
PROJECT = SDK / 'examples/engine-lab'
SCENE_PATH = 'scenes/mechanics.scene.json'
SOURCE_PATH = 'scenes/sprites.scene.json'
SOURCE_MAP = '89000000-0000-4000-8000-000000000001'
BOX = '62c0427f7d57063a367052730c50cfa33e9c9001d38fa7146a708640b656d05c'
CAPSULE = '9725284e2143436e252d1833b0afbd2c2a19965c0ae74a36df4704c9954cfa4f'


def identity(number):
    return f'8c000000-0000-4000-8000-{number:012d}'


def candidate_map(texture):
    cells = [None] * 320
    for row in [8, 9]:
        for column in range(32):
            cells[row * 32 + column] = 'ground'
    for column, row, tile in [(9, 7, 'slope_right'), (10, 7, 'ground'),
                               (10, 6, 'slope_right'), (11, 6, 'slope_left'),
                               (11, 7, 'ground'), (12, 7, 'slope_left')]:
        cells[row * 32 + column] = tile
    for row in [4, 6]:
        for column in range(15, 20):
            cells[row * 32 + column] = 'ledge'
    return {'tileset': {'texture': texture, 'atlas_columns': 4, 'atlas_rows': 1,
                        'tiles': definitions()}, 'size': [32, 10], 'cell_size': [1, 1],
            'cells': cells, 'layer': 0, 'stamps': {}}


def course(map_entity):
    entities = {identity(1): copy.deepcopy(map_entity)}
    entities[identity(1)]['label'] = 'Slopes, stacked one-way runs and safety floor'
    entities[identity(1)]['components']['engine.transform3d@1'] = {
        'translation': [-16, 8, -1], 'rotation': [0, 0, 0, 1], 'scale': [1, 1, 1]}

    def entity(number, label, position=None, size=(1, 1), **components):
        if position is not None:
            components['engine.transform3d@1'] = {
                'translation': [*position[:2], position[2] if len(position) > 2 else 0],
                'rotation': [0, 0, 0, 1], 'scale': [*size, 1]}
        entities[identity(number)] = {'label': label, 'parent': None, 'components': components}
        return components

    def rectangle(number, label, position, size, color):
        return entity(number, label, position, size, **{'engine.sprite@1': {'texture': BOX, 'tint': color}})

    def body(number, label, position, size, color, kind='fixed', **extra):
        value = rectangle(number, label, position, size, color)
        value.update({'engine.collider2d@1': {'shape': 'box', 'memberships': 1},
                      'engine.rigid_body2d@1': {'kind': kind, **extra}})
        return value

    def joint(number, label, kind, a, b, **settings):
        entity(number, label, **{'engine.physics_joint2d@1': {
            'kind': kind, 'body_a': identity(a), 'body_b': identity(b), **settings}})

    entity(2, 'Rider / swept capsule', (-13, 0.78, 2), (0.7, 1.5), **{
        'engine.sprite@1': {'texture': CAPSULE, 'tint': [1, .48, .19, 1]},
        'engine.collider2d@1': {'shape': 'capsule', 'memberships': 1},
        'engine.rigid_body2d@1': {'kind': 'kinematic', 'lock_rotation': True},
        'engine.character_controller2d@1': {'max_speed': 5.5, 'jump_speed': 10.5, 'gravity': 22, 'step_height': 0, 'max_slope_angle': .9},
        'engine.character_motor2d@1': {}, 'lab.platform_rider@1': {'spawn': [-13, .78]}})
    # A dynamic concave silhouette is made from explicit authored convex parts.
    compound = body(10, 'Compound U / dynamic crate', (-9, 1.5, 1), (1, 1), [1, 1, 1, 0], 'dynamic', mass=2)
    compound['engine.collider2d@1'] = {'shape': 'compound', 'memberships': 1, 'parts': [
        {'shape': {'kind': 'box', 'size': [1.5, .25]}, 'translation': [0, -.6]},
        {'shape': {'kind': 'box', 'size': [.25, 1.2]}, 'translation': [-.625, .125]},
        {'shape': {'kind': 'box', 'size': [.25, 1.2]}, 'translation': [.625, .125]}]}
    for number, offset, size in [(11, (0, -.6, .1), (1.5, .25)), (12, (-.625, .125, .1), (.25, 1.2)), (13, (.625, .125, .1), (.25, 1.2))]:
        rectangle(number, 'Compound visual part', offset, size, [.2, .65, .9, 1])
        entities[identity(number)]['parent'] = identity(10)
    # Hinge, slider, spring and fixed bracket use the same observable joint API.
    body(20, 'Hinge pin', (5, 1.5), (.3, .3), [1, .75, .3, 1])
    body(21, 'Hinged bridge', (6.5, 1.5), (3, .25), [1, .65, .2, 1], 'dynamic', mass=2)
    joint(22, 'Bridge hinge / limited spring return', 'revolute', 20, 21,
          local_frame_b={'translation': [-1.5, 0], 'rotation': 0}, limits=[-.5, .25],
          motor={'target_position': 0, 'target_velocity': 0, 'stiffness': 22, 'damping': 6, 'max_force': 80})
    body(30, 'Gate rail anchor', (10, 3), (.3, .3), [.24, .82, .72, 1])
    body(31, 'Motor slider gate', (10, 1.5), (.35, 2.5), [.24, .82, .72, 1], 'dynamic', mass=2)
    joint(32, 'Vertical prismatic gate', 'prismatic', 30, 31,
          local_frame_a={'translation': [0, -1.5], 'rotation': 1.5707963267948966},
          local_frame_b={'translation': [0, 0], 'rotation': 1.5707963267948966}, limits=[0, 2],
          motor={'target_position': 2, 'target_velocity': 0, 'stiffness': 80, 'damping': 18, 'max_force': 200})
    rectangle(33, 'Gate travel rail', (10, 3, -1), (.06, 4), [.12, .32, .3, 1])
    body(40, 'Spring anchor', (13, 5), (.3, .3), [.85, .4, .68, 1])
    body(41, 'Spring bob', (13, 2.3), (.8, .8), [.85, .4, .68, 1], 'dynamic', mass=1, velocity=[1.5, 0])
    joint(42, 'Soft distance spring', 'spring', 40, 41,
          spring={'rest_length': 2, 'stiffness': 25, 'damping': 2, 'max_force': 100})
    body(50, 'Bracket anchor', (7, 5), (.3, .3), [.42, .53, .75, 1])
    body(51, 'Fixed bracket', (8, 5), (2, .2), [.42, .53, .75, 1], 'dynamic')
    joint(52, 'Fixed bracket joint', 'fixed', 50, 51, local_frame_b={'translation': [-1, 0], 'rotation': 0})
    for number, kind, x, width, group, color in [
        (70, 'projectile', -12.2, .03, 2, [1, .8, .3, 1]),
        (71, 'melee', -12, .3, 4, [.9, .3, .45, .7]),
    ]:
        target = body(number, f'{kind.title()} target / sensor', (x, .78, 3), (width, 1.4), color)
        target['engine.collider2d@1'].update(sensor=True, memberships=group, filter=8)
        target['lab.mechanics_target@1'] = {'kind': kind, 'hits': 0}
    rectangle(72, 'Swept bolt', (-13, .78, 4), (.14, .14), [1, .9, .5, 0])['lab.mechanics_bolt@1'] = {}
    bindings = []
    for codes, action, value in [
        (['KeyA', 'ArrowLeft'], 'lab.platform_move', -1), (['KeyD', 'ArrowRight'], 'lab.platform_move', 1),
        (['Space', 'KeyW', 'ArrowUp'], 'lab.platform_jump', 1), (['KeyS', 'ArrowDown'], 'lab.platform_drop', 1),
        (['KeyR'], 'lab.platform_restart', 1), (['KeyE'], 'lab.mechanics_fire', 1), (['KeyF'], 'lab.mechanics_melee', 1),
    ]:
        bindings.extend({'kind': 'keyboard', 'code': code, 'action': action, 'value': value} for code in codes)
    entity(90, 'Course camera and controls', (0, 3), **{
        'engine.camera2d@1': {'height': 13, 'minimum_width': 34, 'viewport_insets': [115, 0, 110, 0]},
        'engine.input_map@1': {'bindings': bindings}})

    def text(number, label, content, rect, font=14, binding=None, anchor='top_left'):
        ui = {'text': content, 'rect': rect, 'font_size': font, 'anchor': anchor, 'fit_viewport': True,
              'color': [.9, .95, 1, 1], 'background': [.025, .04, .075, .88]}
        if binding:
            ui['binding'] = {'resource': 'lab.mechanics_course@1', 'pointer': '/readout', 'format': '{value}'}
        entity(number, label, **{'engine.ui@1': ui})
    text(200, 'Title', '2D / MECHANISMS COURSE', [18, 16, 820, 34], 23)
    text(201, 'Instructions', 'A/D move   Space jump   S drop   E fire   F melee   R restart rider', [18, 54, 820, 28])
    text(202, 'Course stations', 'Targets → compound crate → slopes → one-way ledges → hinge / slider / spring', [18, 86, 900, 26])
    text(203, 'Query hit receipt', '', [18, 68, 950, 28], binding=True, anchor='bottom_left')
    # Bound each group on wide screens and share the available width on phones.
    for number, label, anchor, percent, maximum in [
        (208, 'Movement controls', 'bottom_left', 65, 316),
        (209, 'Combat controls', 'bottom_right', 35, 164),
    ]:
        entity(number, label, **{
            'engine.ui@1': {'kind': 'panel', 'anchor': anchor, 'rect': [0, 12, maximum, 42],
                            'background': [0, 0, 0, 0]},
            'engine.ui_layout@1': {'direction': 'row', 'width': {'kind': 'percent', 'value': percent},
                                   'height': {'kind': 'px', 'value': 42}, 'max_size': [maximum, 42],
                                   'padding': [0, 6, 0, 6], 'gap': 4}})
    for number, label, action, value, group, order in [
        (210, 'LEFT', 'lab.platform_move', -1, 208, 0),
        (211, 'RIGHT', 'lab.platform_move', 1, 208, 1),
        (212, 'JUMP', 'lab.platform_jump', 1, 208, 2),
        (213, 'DROP', 'lab.platform_drop', 1, 208, 3),
        (214, 'FIRE', 'lab.mechanics_fire', 1, 209, 1),
        (215, 'MELEE', 'lab.mechanics_melee', 1, 209, 0),
    ]:
        entity(number, label, **{
            'engine.ui@1': {'kind': 'button', 'text': label, 'rect': [0, 0, 70, 42],
                            'font_size': 14, 'background': [.1, .19, .29, .95]},
            'engine.ui_layout@1': {'parent': identity(group), 'order': order,
                                   'width': {'kind': 'fill', 'value': 1}, 'height': {'kind': 'px', 'value': 42}},
            'engine.ui_control@1': {'kind': 'hold', 'action': action, 'value': value}})
    return {'schema_version': 1, 'id': identity(999), 'label': '14 · Slopes, query combat and jointed mechanisms', 'entities': entities}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--publish', action='store_true')
    parser.add_argument('--replace', action='store_true')
    options = parser.parse_args()
    if options.publish and (PROJECT / SCENE_PATH).exists() and not options.replace:
        raise RuntimeError('Destination exists; review before explicit --replace')
    # Share the recorded MCP transport, not another implementation of guards.
    spec = importlib.util.spec_from_file_location('terrain_course', SDK / 'scripts/dev/prepare-terrain-course.py')
    helper = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper)
    scratch = PROJECT / '.engine/scratch/mechanics-course' / str(uuid.uuid4())
    scratch.mkdir(parents=True)
    with tempfile.TemporaryFile(mode='w+') as stderr:
        client = helper.create_mcp_client(stderr)
        invoke = helper.RecordedOperations(client, scratch).invoke
        try:
            client.rpc('initialize', {'protocolVersion': '2025-11-25', 'capabilities': {},
                                     'clientInfo': {'name': 'mechanics-course', 'version': '1'}})
            client.send({'jsonrpc': '2.0', 'method': 'notifications/initialized'})
            artwork = atlas_png()
            (scratch / 'mechanics-atlas.png').write_bytes(artwork)
            if options.publish:
                source = PROJECT / 'content/mechanics-atlas.png'
                source.write_bytes(artwork)
                texture = invoke('engine_asset_import', {'path': str(source.relative_to(PROJECT))})['asset_id']
            else:
                with tempfile.TemporaryDirectory(prefix='mechanics-import-', dir=PROJECT) as folder:
                    source = Path(folder) / 'mechanics-atlas.png'
                    source.write_bytes(artwork)
                    texture = invoke('engine_asset_import', {'path': str(source.relative_to(PROJECT))})['asset_id']
            observation = invoke('engine_query', {'request': {'operation': 'entities', 'limit': 1}})['observation']
            guards = invoke('engine_query', {'request': {'operation': 'guards', 'observation': observation}})
            if SCENE_PATH in guards['read_set'] and not options.replace:
                raise RuntimeError('Observed destination exists; explicit --replace required')
            inspected = invoke('engine_tiles', {'request': {'action': 'inspect', 'scene': SOURCE_PATH, 'map': SOURCE_MAP}})
            if guards['read_set'][SOURCE_PATH]['revision'] != inspected['document_revision']:
                raise RuntimeError('Source changed after observation; original guards retained')
            prepared = invoke('engine_tiles', {'request': {
                'action': 'prepare', 'scene': SOURCE_PATH, 'map': SOURCE_MAP,
                'candidate': candidate_map(texture), 'edits': [],
                'document_revision': inspected['document_revision'], 'validation_catalog': guards['validation_catalog']}})
            scene = course(prepared['preview']['scene']['entities'][SOURCE_MAP])
            helper.write_json(scratch / 'draft.scene.json', scene)
            read_set = copy.deepcopy(guards['read_set'])
            if SCENE_PATH in read_set and read_set[SCENE_PATH]['document_id'] != scene['id']:
                raise RuntimeError('Destination belongs to a different scene')
            read_set.setdefault(SCENE_PATH, {'document_id': scene['id'], 'revision': None})
            request = {'operation': 'apply_content', 'request_id': str(uuid.uuid4()),
                       'validation_catalog': guards['validation_catalog'], 'query_observation': observation,
                       'read_set': read_set, 'world_roots': guards['world_roots'], 'writes': {SCENE_PATH: scene}}
            helper.write_json(scratch / 'publication.request.json', request)
            receipt = invoke('engine_transact', {'request': request}) if options.publish else None
            print(json.dumps({'published': options.publish, 'evidence': str(scratch), 'texture': texture, 'receipt': receipt}))
        finally:
            client.close()
            stderr.seek(0)
            (scratch / 'mcp.stderr.txt').write_text(stderr.read())


if __name__ == '__main__':
    main()
