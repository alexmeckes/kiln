#!/usr/bin/env python3
"""Small shared UI/native and complete-scene effects acceptance; no game project."""
import argparse
import base64
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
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
    ui_entities = {key: entity for key, entity in browser_scene['entities'].items() if any(name in entity['components'] for name in ['engine.ui@1', 'engine.ui_theme@1', 'engine.ui_font@1'])}
    # A world UI anchor needs its target in the scene: keep only the target's transform.
    for entity in list(ui_entities.values()):
        anchor = entity['components'].get('engine.ui_world_anchor@1')
        if anchor and anchor['target'] not in ui_entities:
            target = browser_scene['entities'][anchor['target']]
            ui_entities[anchor['target']] = {**target, 'components': {'engine.transform3d@1': target['components']['engine.transform3d@1']}}
    # A UI viewport names a view of the scene's render pipeline.
    if any('engine.ui_viewport@1' in entity['components'] for entity in ui_entities.values()):
        ui_entities.update({key: entity for key, entity in browser_scene['entities'].items() if 'engine.render_pipeline@1' in entity['components']})
    browser_scene['entities'] = ui_entities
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

GRID_FIXTURE = ROOT / 'scripts/fixtures/ui-grid-window.scene.json'
GRID_ATLAS = ROOT / 'scripts/fixtures/ui-stylized-atlas.png'
# Fit-table surfaces (test-assets/pixel-art/fit/fit-table.json) with k = 2, 3 and 4.
GRID_SURFACES = ([750, 1334], [828, 1792], [1080, 1920])
# The desktop window cases: the same rows plus the k = 3 row 720 x 1600, whose 800 pt tall
# window fits a 14-inch MacBook's visible frame. A row taller than the visible frame (every
# k = 4 row needs 1920 px, 960 pt at scale 2) pins the window's render surface to the exact
# fit-table size; a row beyond the GPU's surface limit is BLOCKED with the display size.
GRID_WINDOW_SURFACES = ([750, 1334], [720, 1600], [828, 1792], [1080, 1920])
# The pixel-measured label is the one 'A' (3 x 5 font pixels, 10 of them set, bitmap scale 2)
# of grid_scene() in crates/engine_desktop/src/native_ui_grid_tests.rs, drawn on the real
# offscreen renderer. The window fixture's 'AAA' label is not pixel-measured: the window step
# compares its resolved grid/device with the receipt.
GRID_GLYPH = (3, 5, 10, 2)

def grid_rows(surfaces=GRID_SURFACES):
    table = read(ROOT / 'test-assets/pixel-art/fit/fit-table.json')['rows']
    return [next(row for row in table if row['surface'] == surface) for surface in surfaces]

def display_frames():
    """The main display's frame and visible frame (menu bar and Dock excluded), in points."""
    script = ('ObjC.import("AppKit"); var s = $.NSScreen.mainScreen, f = s.frame, v = s.visibleFrame;'
              'JSON.stringify({frame_pt: [f.size.width, f.size.height],'
              'visible_frame_pt: [v.origin.x, v.origin.y, v.size.width, v.size.height], scale: s.backingScaleFactor})')
    result = subprocess.run(['osascript', '-l', 'JavaScript', '-e', script], capture_output=True, text=True, timeout=30)
    check(result.returncode == 0, f'NSScreen visibleFrame could not be read: {result.stderr.strip()}')
    return json.loads(result.stdout)

def font_blocks(path, k):
    """Measure the composed label: every font pixel is one scale x k block, nothing else is white."""
    width, height, pixels = helper.png_rgba(path)
    white = [(i % width, i // width) for i in range(width * height) if pixels[4 * i:4 * i + 4] == b'\xff\xff\xff\xff']
    columns, rows_, set_pixels, scale = GRID_GLYPH
    block = scale * k
    xs, ys = [x for x, _ in white], [y for _, y in white]
    extent = (max(xs) - min(xs) + 1, max(ys) - min(ys) + 1)
    check(extent == (columns * block, rows_ * block) and len(white) == set_pixels * block * block,
          f'{path.name}: font pixels are not uniform {block} px blocks (extent {extent}, {len(white)} white pixels)')
    lit = set(white)
    for axis in (0, 1):
        for x, y in white:
            step = (1, 0) if axis == 0 else (0, 1)
            before = (x - step[0], y - step[1])
            if before not in lit:
                run = 0
                while (x + run * step[0], y + run * step[1]) in lit:
                    run += 1
                check(run % block == 0, f'{path.name}: run of {run} px is not a multiple of {block}')
    return {'k': k, 'block': block, 'extent': extent, 'white_pixels': len(white)}

def check_grid_captures(output, rows):
    """The grid label composed over a real pixel-mode frame, from the renderer's receipt (offscreen)."""
    directory = output / 'grid-captures'
    os.environ['HK_GRID_CAPTURE_DIR'] = str(directory)
    try:
        run(output, ['cargo', 'test', '-p', 'engine_desktop', '--features', 'capture', '--locked', '-j2',
                     'native_ui::grid_tests::a_grid_label_over_a_pixel_mode_frame_is_exact_at_k_two_three_and_four',
                     '--', '--exact'], 'grid-captures')
    finally:
        del os.environ['HK_GRID_CAPTURE_DIR']
    return [font_blocks(directory / f"grid-label-k{row['k']}-{row['surface'][0]}x{row['surface'][1]}.png", row['k'])
            for row in rows]

def grid_resources(output, resources):
    """The prepared native package with the grid fixture as its scene."""
    grid = output / 'grid-resources'
    shutil.copytree(resources, grid)
    player = grid / 'player'
    atlas = GRID_ATLAS.read_bytes()
    atlas_id = hashlib.sha256(atlas).hexdigest()
    fixture = read(GRID_FIXTURE)
    check(atlas_id in json.dumps(fixture), 'The grid fixture font does not name the fixture atlas')
    # The native fixture application needs its own scene content; the grid entities join it.
    scene = read(player / 'scene.json')
    check(not set(scene['entities']) & set(fixture['entities']), 'Grid fixture ids collide with the native fixture')
    scene['entities'].update(fixture['entities'])
    # Pixel mode is a block of the fixture's one render pipeline.
    pipeline = scene['entities']['cb000000-0000-4000-8000-000000000007']['components']['engine.render_pipeline@1']
    pipeline['pixel'] = read(ROOT / 'test-assets/pixel-art/fit/fit-table.json')['settings']
    path = f'assets/{atlas_id}.png'
    (player / path).write_bytes(atlas)
    write(player / 'scene.json', scene)
    assets = read(player / 'assets.index.json')
    assets.append({'asset_id': atlas_id, 'kind': 'texture', 'path': path, 'bytes': len(atlas)})
    write(player / 'assets.index.json', assets)
    config = read(grid / 'desktop.json')
    names = [entry['path'] for entry in config['payloads']] + [path]
    config['payloads'] = [{'path': name, 'bytes': len((player / name).read_bytes()),
                           'sha256': hashlib.sha256((player / name).read_bytes()).hexdigest()} for name in names]
    write(grid / 'desktop.json', config)
    return grid, config

def check_grid_window(output, artifacts, resources):
    """The desktop window paints the grid fixture at k = 2, 3, 4 with the receipt's k and origin.

    A window surface cannot be read back, so the proof compares what the window resolved
    (ui_stats grid and device) with the renderer's pixel receipt in the same report; the
    composed pixels are measured by check_grid_captures. Each case first asks for a window of
    the fit-table size. When the display's visible frame constrains that window, the case runs
    again with the window's render surface pinned to the exact fit-table size (the swapchain
    the window presents), and the report keeps the window size the OS gave next to it."""
    rows = grid_rows(GRID_WINDOW_SURFACES)
    display = display_frames()
    grid, config = grid_resources(output, resources)
    common = [artifacts.native, '--resources', grid, '--data-dir', output / 'grid-saves']
    run(output, [*common, '--verify'], 'grid-verify')
    probe = helper.run_player(output, common, [{'op': 'step'}] * 3, 'grid-scale', 'grid-scale-script.json')
    scale = probe['ui_stats']['device']['scale']
    display['monitor'] = probe['window']['monitor']
    max_side = probe['renderer']['max_texture_dimension']
    sizes = [[round(side / scale) for side in row['surface']] for row in rows]
    config.update(width=sizes[0][0], height=sizes[0][1])
    write(grid / 'desktop.json', config)
    cases = []
    for row, (width, height) in zip(rows, sizes):
        name = f"grid-window-k{row['k']}-{row['surface'][0]}x{row['surface'][1]}"
        resize = {'op': 'resize', 'width': width, 'height': height}
        def play(case, operation):
            tape = [{'op': 'step'}] * 2 + [operation] + [{'op': 'step'}] * 5
            return helper.run_player(output, common, tape, case, f'{case}-script.json')
        native = play(name, resize)
        window, mode, constrained = native['window'], 'window', None
        if window['inner_px'] != row['surface']:
            constrained = window['inner_px']
            check(all(got <= want for got, want in zip(constrained, row['surface'])),
                  f"{name}: the window surface {constrained} is not the fit-table surface {row['surface']} "
                  f'and the display did not constrain it (display {display})')
            if max(row['surface']) > max_side:
                cases.append({'k': row['k'], 'surface': row['surface'], 'status': 'BLOCKED',
                              'reason': f'the window got {constrained} px and the GPU surface limit is {max_side} px',
                              'display': display})
                continue
            name, mode = f'{name}-pinned', 'pinned_surface'
            native = play(name, {**resize, 'surface': row['surface']})
            window = native['window']
            check(window['pinned_surface'] == row['surface'], f'{name}: the host did not pin the surface: {window}')
        pixel, stats = native['renderer']['pixel'], native['ui_stats']
        check(window['surface_px'] == row['surface'] and stats['device']['surface'] == row['surface'],
              f"{name}: the window surface {window['surface_px']} (UI device {stats['device']['surface']}) "
              f"is not the fit-table surface {row['surface']}")
        check(pixel['active'] and pixel['k'] == row['k'] and pixel['origin'] == row['origin'],
              f'{name}: the receipt differs from the fit table: {pixel}')
        check(stats['device']['pixel_k'] == pixel['k'] and stats['device']['align'] == pixel['origin']
              and stats['grid']['divisor'] == pixel['k'], f'{name}: the window did not pass the receipt: {stats}')
        check(all((stats['grid']['origin'][axis] - pixel['origin'][axis]) % pixel['k'] == 0 for axis in (0, 1)),
              f'{name}: the UI pixel grid is off the world pixel grid: {stats}')
        check(stats['grid_frame_oversized'] is False, f'{name}: unexpected oversized fallback')
        cases.append({'k': pixel['k'], 'surface': row['surface'], 'origin': pixel['origin'], 'grid': stats['grid'],
                      'status': 'passed', 'mode': mode, 'window_px': window['inner_px'],
                      'constrained_window_px': constrained})
    ran = {case['k'] for case in cases if case['status'] == 'passed'}
    check({2, 3, 4} <= ran, f'BLOCKED grid_window_display: no window case ran for k = {sorted({2, 3, 4} - ran)} '
                            f'on display {display}: {cases}')
    return {'display': display, 'cases': cases}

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
    rows = grid_rows()
    report['grid'] = {'captures': check_grid_captures(output, rows)}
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
        report['grid']['window'] = check_grid_window(output, artifacts, resources)
        report['native'] = {'passed': True, 'presented_frames': native['presented_frames'], 'relaunch_frames': relaunch['presented_frames'], 'values': values, 'audio': audio_stats, 'parity': helper.compare_wasm(output, ('native.json', 'relaunch.json'))}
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
