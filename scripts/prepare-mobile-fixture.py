#!/usr/bin/env python3
"""Prepare Arena touch controls through public operations, optionally in an active modal scope."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]


PIXEL_PIPELINE = {
    'hdr': 'off', 'post': {'tone_mapping': 'none', 'exposure': 1, 'fxaa': False},
    'pixel': {'pixel_world_size': 0.0260417, 'min_internal': [240, 480], 'max_internal': [420, 760]},
}


def presentation_assets(project, call, document_id):
    """BETA-E5: one texture on a box, one GLB mesh and one audio clip on a mixer cue, so a fault run has
    something of each kind to fail. Arena alone has no mesh, texture or audio asset."""
    sources = project / 'sources'
    sources.mkdir()
    glb = min((ROOT / 'examples/action-game/assets').glob('*.glb'), key=lambda path: path.stat().st_size)
    for name, source in (('green.png', ROOT / 'scripts/fixtures/resource-green.png'), ('tone.wav', ROOT / 'scripts/fixtures/resource-tone.wav'), ('mesh.glb', glb)):
        shutil.copy2(source, sources / name)
    green, tone, mesh = (call('asset-import', '--project', project, '--path', f'sources/{name}')['asset_id'] for name in ('green.png', 'tone.wav', 'mesh.glb'))
    pose = lambda x: {'translation': [x, 1.5, 0], 'rotation': [0, 0, 0, 1], 'scale': [1, 1, 1]}
    entities = {
        'ec000000-0000-4000-8000-000000000031': ('Fault fixture texture', {
            'engine.transform3d@1': pose(-2), 'engine.shape@1': {'kind': 'box', 'color': [0.2, 0.8, 0.3]},
            'engine.material@1': {'color': [0.2, 0.8, 0.3], 'roughness': 0.6, 'metallic': 0, 'color_texture': green}}),
        'ec000000-0000-4000-8000-000000000032': ('Fault fixture mesh', {
            'engine.transform3d@1': pose(2), 'engine.mesh@1': {'asset': mesh}}),
        'ec000000-0000-4000-8000-000000000033': ('Fault fixture audio', {
            'engine.audio_mixer@1': {'buses': {'master': {'gain': 1.0}},
                'cues': {'ping': {'bus': 'master', 'variants': [{'asset': tone, 'duration_ticks': 60}]}}}}),
    }
    return [{'op': 'entity.create', 'document_id': document_id, 'entity_id': entity_id,
             'entity': {'label': label, 'parent': None, 'components': components}}
            for entity_id, (label, components) in entities.items()]


def prepare(project, modal=False, ui_grid=False, presentation_surfaces=False, pixel=False, assets=False):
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
    scope = 'ec000000-0000-4000-8000-000000000010'
    if modal:
        operations.append({
            'op': 'entity.create', 'document_id': observed['document_id'],
            'entity_id': scope,
            'entity': {'label': 'Mobile modal touch scope', 'parent': None, 'components': {
                'engine.ui@1': {'kind': 'panel', 'rect': [0, 0, 1, 1]},
                'engine.ui_layout@1': {
                    'direction': 'overlay',
                    'width': {'kind': 'percent', 'value': 100},
                    'height': {'kind': 'percent', 'value': 100},
                },
                'engine.ui_focus_scope@1': {
                    'active': True, 'modal': True,
                    'default_focus': 'ec000000-0000-4000-8000-000000000001',
                },
            }},
        })
    # The checks tap at a fixed point (95, 200) of the surface in layout points. A pixel-mode grid
    # lays controls out in `k`-pixel cells instead (k = 3 or 4 on a phone, not the scale), so
    # with --pixel the controls are taller and still contain that tap for every k and safe area.
    top, height = (60, 180) if pixel and ui_grid else (160, 80)
    for suffix, label, action, rect in [('1', 'Move right', 'move_x', [20, top, 150, height]), ('2', 'Move forward', 'move_z', [190, top, 150, height])]:
        operations.append({'op': 'entity.create', 'document_id': observed['document_id'], 'entity_id': f'ec000000-0000-4000-8000-00000000000{suffix}', 'entity': {'label': label, 'parent': None, 'components': {
            'engine.ui@1': {'kind': 'button', 'text': label, 'rect': rect, 'font_size': 18, 'background': [0.12, 0.25, 0.4, 1]},
            'engine.ui_control@1': {'kind': 'hold', 'action': action, 'value': 1},
        }}})
    if presentation_surfaces:
        for operation in operations:
            if 'engine.ui_control@1' in operation['entity']['components']:
                operation['entity']['components']['engine.ui_mask@1'] = {'kind': 'rounded_rect', 'radius': 12}
        operations.append({'op': 'entity.create', 'document_id': observed['document_id'],
            'entity_id': 'ec000000-0000-4000-8000-000000000021',
            'entity': {'label': 'Masked camera viewport', 'parent': None, 'components': {
                'engine.ui@1': {'kind': 'panel', 'rect': [20, 270, 128, 96]},
                'engine.ui_mask@1': {'kind': 'ellipse'},
                'engine.ui_viewport@1': {'view': 'preview'},
                'engine.render_pipeline@1': {**(PIXEL_PIPELINE if pixel else {}), 'views': [{'id': 'preview', 'size': [128, 128],
                    'camera': {'projection': 'orthographic', 'target': [0, 0, 0], 'yaw': 0.4, 'pitch': 0.5, 'distance': 12, 'ortho_height': 8},
                    'rect': [0, 0, 1, 1], 'opacity': 0}]},
            }}})
    elif pixel:
        operations.append({'op': 'entity.create', 'document_id': observed['document_id'],
            'entity_id': 'ec000000-0000-4000-8000-000000000022',
            'entity': {'label': 'Pixel mode', 'parent': None, 'components': {
                'engine.render_pipeline@1': PIXEL_PIPELINE}}})
    if ui_grid:
        operations.append({'op': 'entity.create', 'document_id': observed['document_id'],
            'entity_id': 'ec000000-0000-4000-8000-000000000020',
            'entity': {'label': 'Integer UI grid', 'parent': None, 'components': {
                'engine.ui_grid@1': {'unit': 'world', 'fallback_points': 1.0}}}})
    if assets:
        operations.extend(presentation_assets(project, call, observed['document_id']))
    if modal:
        for operation in operations[1:]:
            if 'engine.ui@1' in operation['entity']['components']:
                operation['entity']['components']['engine.ui_layout@1'] = {'parent': scope}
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
    parser.add_argument(
        '--modal', action='store_true',
        help='Wrap both touch controls in an active full-viewport modal focus scope',
    )
    parser.add_argument('--ui-grid', action='store_true', help='Exercise shared integer UI raster and touch mapping')
    parser.add_argument('--presentation-surfaces', action='store_true', help='Exercise geometric masks and a live UI camera viewport')
    parser.add_argument('--pixel', action='store_true', help='Turn on render_pipeline.pixel so the UI grid takes the receipt k (with --ui-grid)')
    parser.add_argument('--presentation-assets', action='store_true', help='Add one texture, one GLB mesh and one audio clip (mixer cue) for the BETA-E5 fault runs')
    args = parser.parse_args()
    prepare(args.project.resolve(), modal=args.modal, ui_grid=args.ui_grid, presentation_surfaces=args.presentation_surfaces, pixel=args.pixel, assets=args.presentation_assets)
