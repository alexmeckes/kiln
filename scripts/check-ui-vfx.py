#!/usr/bin/env python3
"""Small shared UI/native and complete-scene effects acceptance; no game project."""
import argparse
import base64
import hashlib
import importlib.util
import json
import math
from pathlib import Path
import struct
import sys
import zlib
from build_storage import require_build_space
from native_desktop import require_unlocked_desktop

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('native_proof', ROOT / 'scripts/check-native-player.py')
helper = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = helper
spec.loader.exec_module(helper)
run, read, write, check = helper.run_command, helper.read_json, helper.write_json, helper.check

def uid(number):
    return f'd6000000-0000-4000-8000-{number:012}'

def png():
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    rows = bytearray()
    for y in range(12):
        rows.append(0)
        for x in range(12):
            color = (240, 80, 60, 255) if x < 3 and y < 3 else (60, 180, 240, 255) if x >= 9 or y >= 9 else (30, 45, 65, 255)
            rows.extend(color)
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 12, 12, 8, 6, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(rows)) + chunk(b'IEND', b'')

def prepare(output, artifacts):
    resources = helper.prepare_fixture(output, artifacts)
    player = resources / 'player'
    scene = read(player / 'scene.json')
    texture = png()
    texture_id = hashlib.sha256(texture).hexdigest()
    texture_path = f'assets/{texture_id}.png'
    (player / texture_path).write_bytes(texture)
    assets = read(player / 'assets.index.json')
    audio = next(item['asset_id'] for item in assets if item['kind'] == 'audio')
    assets.append({'asset_id': texture_id, 'kind': 'texture', 'path': texture_path, 'bytes': len(texture)})
    write(player / 'assets.index.json', assets)
    entities = scene['entities']
    def add(number, label, components):
        entities[uid(number)] = {'label': label, 'parent': None, 'components': components}
    add(90, 'Shared theme', {'engine.ui_theme@1': {'styles': {'control': {
        'font_size': 18, 'padding': [4, 8, 4, 8], 'gap': 8,
        'normal': {'color': [1, 1, 1, 1], 'background': [0.08, 0.12, 0.18, 1], 'border_width': 2, 'border_color': [0.2, 0.3, 0.4, 1]},
        'hover': {'background': [0.1, 0.3, 0.45, 1]},
        'pressed': {'background': [0.05, 0.5, 0.7, 1]},
        'focused': {'border_color': [1, 0.7, 0.1, 1]},
        'disabled': {'color': [0.45, 0.45, 0.45, 1]}
    }}}})
    image = {'texture': texture_id, 'size': [12, 12], 'source': [0, 0, 12, 12], 'insets': [3, 3, 3, 3]}
    add(80, 'Nine-slice frame', {'engine.ui@1': {'rect': [215, 65, 400, 350], 'z_index': -1}, 'engine.ui_image@1': image})
    controls = [
        {'kind': 'text_entry', 'initial': 'Pilot', 'max_bytes': 64},
        {'kind': 'toggle', 'initial': False},
        {'kind': 'slider', 'initial': 0, 'min': 0, 'max': 1, 'step': 0.25},
        {'kind': 'select', 'initial': 'a', 'options': [{'id': 'a', 'label': 'Low'}, {'id': 'b', 'label': 'High'}]},
        {'kind': 'list', 'initial': [], 'options': [{'id': 'a', 'label': 'Sparks'}, {'id': 'b', 'label': 'Trails'}], 'max_selected': 2},
    ]
    for number, control in enumerate(controls, 1):
        add(number, control['kind'], {
            'engine.ui@1': {'rect': [235, 75 + (number - 1) * 60, 350, 50], 'text': ''},
            'engine.ui_widget@1': {'control': control}, 'engine.ui_text@1': {},
            'engine.ui_style@1': {'theme': uid(90), 'name': 'control'},
        })
    font_bytes = (ROOT / 'crates/engine_features/assets/fonts/Roboto.ttf').read_bytes()
    add(91, 'Shared authored font', {'engine.ui_font@1': {'sha256': hashlib.sha256(font_bytes).hexdigest(), 'data_base64': base64.b64encode(font_bytes).decode(), 'license': 'Bundled Roboto, SIL Open Font License; see engine_features/assets/fonts/OFL.txt'}})
    add(81, 'Shaped typography', {'engine.ui@1': {'rect': [235, 430, 350, 50], 'text': 'office — Café', 'font_size': 28}, 'engine.ui_text@1': {'shaping': {'font': uid(91)}, 'vertical_align': 'end'}, 'engine.ui_layout@1': {'padding': [3, 5, 4, 5]}})
    add(82, 'Atlas icon', {'engine.ui@1': {'rect': [30, 150, 48, 48], 'background': [0, 0, 0, 1]}, 'engine.ui_image@1': {**image, 'insets': [0, 0, 0, 0], 'tint': [0, 0.5, 1, 0.5]}})
    # The original button exercises hover/press/focus and keeps its test action.
    button = entities['cb000000-0000-4000-8000-000000000003']['components']
    button['engine.ui_style@1'] = {'theme': uid(90), 'name': 'control'}
    button['engine.ui_text@1'] = {'vertical_align': 'center'}
    write(player / 'scene.json', scene)
    browser_scene = json.loads(json.dumps(scene))
    browser_scene['entities'] = {key: entity for key, entity in browser_scene['entities'].items() if any(name in entity['components'] for name in ['engine.ui@1', 'engine.ui_theme@1', 'engine.ui_font@1'])}
    for entity in browser_scene['entities'].values():
        ui = entity['components'].get('engine.ui@1')
        if ui:
            ui.pop('binding', None)
            if 'action' in ui:
                ui['action'] = 'move_x'
    write(output / 'ui.scene.json', browser_scene)
    config = read(resources / 'desktop.json')
    config.update(width=640, height=520, app_name='UI and effects fixture')
    paths = [entry['path'] for entry in config['payloads']] + [texture_path]
    config['payloads'] = [{'path': path, 'bytes': len((player / path).read_bytes()), 'sha256': hashlib.sha256((player / path).read_bytes()).hexdigest()} for path in paths]
    write(resources / 'desktop.json', config)
    return resources, texture_id, audio

def click(x, y):
    return [{'op': 'pointer', 'x': x, 'y': y}, {'op': 'button', 'down': True}, {'op': 'button', 'down': False}]

def key(code):
    return [{'op': 'key', 'code': code, 'down': True}, {'op': 'key', 'code': code, 'down': False}]

def execute(output, args, report):
    require_build_space(ROOT)
    if not args.headless:
        require_unlocked_desktop()
    if not args.skip_build:
        helper.build_fixture(output)
        run(output, ['cargo', 'build', '-p', 'engine_runtime', '--example', 'combined_effects', '--locked'], 'build-effects')
        run(output, ['cargo', 'build', '-p', 'engine_cli', '--locked'], 'build-cli')
        run(output, ['./scripts/build-web.sh'], 'build-web', timeout=1800)
    artifacts = helper.Artifacts.sdk()
    report['artifacts'] = {name: helper.artifact_identity(path) for name, path in
        [('native', artifacts.native), ('replay', artifacts.replay), ('wasm_replay', artifacts.wasm),
         ('web_wasm', ROOT / 'web/pkg/engine_web_bg.wasm')]}
    sources = [path for base in ['crates', 'web', 'scripts'] for path in (ROOT / base).rglob('*')
               if path.is_file() and path.suffix in ('.rs', '.js', '.mjs', '.py', '.toml')
               and 'pkg' not in path.parts and '__pycache__' not in path.parts]
    report['sources'] = {str(path.relative_to(ROOT)): helper.sha256_file(path) for path in sources}
    report['sources']['Cargo.lock'] = helper.sha256_file(ROOT / 'Cargo.lock')
    resources, texture, audio = prepare(output, artifacts)
    run(output, [ROOT / 'target/debug/examples/combined_effects', texture, audio, output / 'effects'], 'effects-native')
    browser_command = ['node', 'scripts/check-ui-vfx-browser.mjs', '--fixture', output, '--output', output / 'browser']
    for name in ('tick_p95_ms', 'draw_p95_ms', 'frame_p95_ms'):
        if getattr(args, name) is not None:
            browser_command += ['--' + name.replace('_', '-'), str(getattr(args, name))]
    run(output, browser_command, 'browser', timeout=600)
    if not args.headless:
        tape = [
            {'op': 'step'}, *click(100, 90), {'op': 'step'},
            *click(300, 95), {'op': 'text', 'text': ' Café'}, {'op': 'step'},
            *click(300, 155), {'op': 'step'},
            *click(300, 215), *key('ArrowRight'), {'op': 'step'},
            *click(300, 275), {'op': 'step'},
            *click(300, 335), {'op': 'step'},
            {'op': 'save'}, {'op': 'pause', 'paused': True}, {'op': 'step'},
            {'op': 'load'}, {'op': 'step'}, {'op': 'pause', 'paused': False}, {'op': 'step'},
        ]
        common = [artifacts.native, '--resources', resources, '--data-dir', output / 'saves']
        run(output, [*common, '--verify'], 'native-verify')
        native = helper.run_player(output, common, tape, 'native', 'script.json')
        check(native['physical_key_events'] == 0 and native['physical_mouse_events'] == 0,
              'Scripted acceptance admitted live OS gameplay input')
        audio_stats = native['audio']
        check(audio_stats['callbacks'] > 0 and audio_stats['nonzero_samples'] > 0
              and audio_stats['device_errors'] == 0, audio_stats)
        helper.retain_saved_envelope(output)
        relaunch = helper.run_player(output, common, [{'op': 'load'}, {'op': 'pause', 'paused': False}, {'op': 'step'}], 'relaunch', 'relaunch-script.json')
        entities = native['final']['snapshot']['scene']['entities']
        values = [entities[uid(i)]['components']['engine.ui_widget_state@1']['value'] for i in range(1, 6)]
        check(values == [{'kind': 'text', 'value': 'Pilot Café'}, {'kind': 'toggle', 'value': True}, {'kind': 'number', 'value': 0.5}, {'kind': 'selection', 'value': 'b'}, {'kind': 'selections', 'value': ['a']}], values)
        report['native'] = {'passed': True, 'presented_frames': native['presented_frames'], 'relaunch_frames': relaunch['presented_frames'], 'values': values, 'audio': audio_stats, 'parity': helper.compare_wasm(output)}
    report.update(passed=True, build_ran=not args.skip_build, native_scope='not_run' if args.headless else 'scripted macOS input/UI/audio/save and exact Wasm replay', browser=read(output / 'browser/report.json'))

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--skip-build', action='store_true')
    parser.add_argument('--headless', action='store_true')
    for name in ('tick', 'draw', 'frame'):
        parser.add_argument('--' + name + '-p95-ms', type=float, help='Optional measured p95 budget; both backends and densities must pass')
    args = parser.parse_args()
    for name in ('tick_p95_ms', 'draw_p95_ms', 'frame_p95_ms'):
        budget = getattr(args, name)
        if budget is not None and (not math.isfinite(budget) or budget <= 0):
            parser.error(name + ' must be finite and positive')
    output = args.output.resolve(); output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'limitations': ['Scripted input is not physical keyboard or IME compatibility evidence', 'CPU submission timings are not GPU completion times', 'Shared SDK cache only; no independent game project']}
    try:
        execute(output, args, report)
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        write(output / 'report.json', report)
    print(json.dumps({'passed': report['passed'], 'report': str(output / 'report.json')}))

if __name__ == '__main__':
    main()
