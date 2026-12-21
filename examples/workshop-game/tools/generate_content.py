#!/usr/bin/env python3
"""Rebuild original checked-in game content with Python's standard library.

The prefab expansion mirrors the documented stable UUID/revision wire contract;
Rust tests compare every generated child and link to engine_features::expand_prefab.
"""
import copy
import hashlib
import io
import json
import math
from pathlib import Path
import sys
import tomllib
import shutil
import struct
import uuid
import wave

ROOT = Path(__file__).resolve().parents[1]
SDK = (ROOT / tomllib.loads((ROOT / "engine.toml").read_text())["engine_path"]).resolve()
sys.path.insert(0, str(SDK / "scripts"))
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev'))
from example_ui_layout import compose
PNG = '3c834a669532b23e92a60a4782e0f37d8fd961b4e346ccb7650b10c3025a0134'
GLB = '775e4782601308d3727fa42c96802fefd184f1d64a4910381eb8dd3f8f2a6b79'


def uid(n):
    return f'10000000-0000-4000-8000-{n:012d}'


def canonical(value):
    if isinstance(value, dict):
        return {key: canonical(item) for key, item in sorted(value.items())}
    if isinstance(value, list):
        return [canonical(item) for item in value]
    if isinstance(value, float) and value.is_integer():
        return int(value)
    return value


def save(path, value):
    target = ROOT / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(value, indent=2) + '\n')


def transform(position=(0, 0, 0), scale=(1, 1, 1), rotation=(0, 0, 0, 1)):
    return dict(translation=list(position), scale=list(scale), rotation=list(rotation))


def body(kind='fixed', friction=0.04, restitution=0.18, gravity=1):
    return dict(kind=kind, mass=1, restitution=restitution, friction=friction,
                velocity=[0, 0, 0], gravity_scale=gravity)


def entity(label, position=(0, 0, 0), scale=(1, 1, 1), color=(0.12, 0.45, 0.5),
           shape='box', physics=False, parent=None, extras=None):
    components = {'engine.transform3d@1': transform(position, scale)}
    if shape:
        components['engine.shape@1'] = dict(kind=shape, color=list(color))
        components['engine.material@1'] = dict(color=list(color), roughness=0.52, metallic=0.15)
    if physics:
        components['engine.rigid_body@1'] = body()
        components['engine.collider@1'] = dict(shape=shape, sensor=False)
    components.update(extras or {})
    return dict(label=label, parent=parent, components=components)


def make_wav():
    stream = io.BytesIO()
    with wave.open(stream, 'wb') as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(16000)
        samples = bytearray()
        for i in range(12000):
            t = i / 16000
            envelope = min(t / 0.008, 1) * math.exp(-6 * t) * min((0.75 - t) / 0.05, 1)
            value = sum(math.sin(2 * math.pi * f * t) * weight for f, weight in [(523.25, 0.5), (659.25, 0.3), (783.99, 0.2)])
            samples.extend(struct.pack('<h', round(value * envelope * 24000)))
        output.writeframes(bytes(samples))
    data = stream.getvalue()
    digest = hashlib.sha256(data).hexdigest()
    (ROOT / 'assets' / f'{digest}.wav').write_bytes(data)
    return digest


def prefab_id(template, instance, local):
    data = b'engine-prefab-uuid-v8\0' + b''.join(uuid.UUID(s).bytes for s in [template, instance, local])
    value = bytearray(hashlib.sha256(data).digest()[:16])
    value[6] = value[6] & 15 | 128
    value[8] = value[8] & 63 | 128
    return str(uuid.UUID(bytes=bytes(value)))


def focus_ui(scene):
    """Add Focus to the existing responsive footer without changing aim controls."""
    entities = scene['entities']
    entities[uid(106)]['components']['engine.ui@1']['text'] = 'A/D aim | Space launch\nF focus | P pause | Pad: A/B'
    entities[uid(8001)]['components']['engine.ui@1']['rect'][3] = 154
    entities[uid(8001)]['components']['engine.ui_layout@1']['height'] = dict(kind='px', value=154)
    entities[uid(8003)] = dict(label='Focus ability row', parent=None, components={
        'engine.ui@1': dict(kind='panel', rect=[0, 0, 320, 40], anchor='top_left',
            color=[1, 1, 1, 1], background=[0, 0, 0, 0], visible=True, z_index=0, font_size=14),
        'engine.ui_layout@1': dict(parent=uid(8001), order=2, direction='row',
            width=dict(kind='fill', value=1), height=dict(kind='px', value=40), gap=8),
    })
    for number, label, text, kind, order, width in [
        (107, 'Focus action', 'FOCUS / F', 'button', 0, 1),
        (108, 'Focus timer', '', 'text', 1, 2),
    ]:
        ui = dict(kind=kind, text=text, rect=[0, 0, 160, 40], anchor='top_left',
            color=[0.88, 1, 1, 1], background=[0.03, 0.19, 0.24, 0.95],
            visible=True, z_index=1, font_size=12, fit_viewport=False)
        if number == 107:
            ui['action'] = 'focus'
        else:
            ui['binding'] = dict(resource='workshop.state@1', pointer='/focus_status', format='{value}')
        entities[uid(number)] = dict(label=label, parent=None, components={
            'engine.ui@1': ui,
            'engine.ui_layout@1': dict(parent=uid(8003), order=order,
                width=dict(kind='fill', value=width), height=dict(kind='px', value=40)),
            'engine.ui_text@1': dict(wrap='word', align='start', vertical_align='center',
                line_height=1.2, max_lines=2),
        })
    bindings = entities[uid(90)]['components']['engine.input_map@1']['bindings']
    bindings.extend([
        dict(kind='keyboard', code='KeyF', action='focus', value=1),
        dict(kind='gamepad_button', gamepad=0, button=1, action='focus'),
        dict(kind='keyboard', code='KeyP', action='pause', value=1),
        dict(kind='keyboard', code='Escape', action='pause', value=1),
    ])
    return scene


def interactive_panel(scene):
    """Style the existing ability and add its saved, modal Focus guide."""
    entities = scene['entities']
    button_style = dict(
        normal=dict(background=[0.03, 0.19, 0.24, 1], color=[0.88, 1, 1, 1],
                    border_color=[0.13, 0.5, 0.56, 1], border_width=2),
        attention=dict(background=[0.08, 0.38, 0.38, 1], border_color=[0.4, 0.95, 0.8, 1]),
        hover=dict(background=[0.1, 0.48, 0.46, 1]),
        focused=dict(border_color=[1, 0.72, 0.23, 1], border_width=3),
        pressed=dict(face_offset=[0, 2], background=[0.03, 0.27, 0.28, 1]),
        disabled=dict(background=[0.1, 0.14, 0.17, 1], color=[0.48, 0.59, 0.63, 1],
                      border_color=[0.23, 0.29, 0.32, 1]),
        release_ms=100)
    entities[uid(109)] = dict(label='Workshop panel theme', parent=None, components={
        'engine.ui_theme@1': dict(styles=dict(workshop=button_style))})
    def style(attention=False):
        return dict(theme=uid(109), name='workshop', overrides={}, disabled=False,
                    attention=attention)
    entities[uid(107)]['components']['engine.ui_style@1'] = style(True)
    entities[uid(115)] = dict(label='Focus guide opener', parent=None, components={
        'engine.ui@1': dict(kind='button', text='FOCUS GUIDE', action='guide_open',
            rect=[0, 0, 260, 34], font_size=12, z_index=1),
        'engine.ui_layout@1': dict(parent=uid(8000), order=5,
            width=dict(kind='fill', value=1), height=dict(kind='px', value=34)),
        'engine.ui_style@1': style(),
        'engine.ui_text@1': dict(vertical_align='center', align='center')})
    entities[uid(110)] = dict(label='Focus guide modal', parent=None, components={
        'engine.ui@1': dict(kind='panel', anchor='center', rect=[0, 0, 420, 310],
            visible=False, background=[0.018, 0.07, 0.09, 1], z_index=2000),
        'engine.ui_layout@1': dict(direction='column', gap=12, padding=[20, 20, 20, 20],
            width=dict(kind='percent', value=90), max_size=[420, 32768],
            height=dict(kind='px', value=310)),
        'engine.ui_focus_scope@1': dict(active=True, modal=True, order=100,
            default_focus=uid(114)),
        'engine.ui_motion@1': dict(offset=[0, -32])})
    for number, text, height, size in [
        (111, 'FOCUS / WIDER DELIVERY GATE', 42, 16),
        (112, 'Activate Focus to widen the amber gate for 3 seconds. Then recharge for 6 seconds.', 76, 14),
        (113, 'Release before activating again. The guide blocks aim and launch; gameplay time continues.', 58, 12),
        (114, 'RESUME WORKSHOP', 40, 14),
    ]:
        value = dict(kind='button' if number == 114 else 'text', text=text,
            rect=[0, 0, 380, height], color=[0.88, 1, 1, 1], font_size=size, z_index=2001)
        if number == 114:
            value['action'] = 'guide_close'
        components = {
            'engine.ui@1': value,
            'engine.ui_layout@1': dict(parent=uid(110), order=number,
                width=dict(kind='fill', value=1), height=dict(kind='px', value=height)),
            'engine.ui_text@1': dict(wrap='word', vertical_align='center', max_lines=4)}
        if number == 114:
            components['engine.ui_style@1'] = style()
        entities[uid(number)] = dict(label='Focus guide ' + str(number), parent=None,
                                     components=components)
    return scene


def focus_scenarios():
    resource = '/resources/workshop.state@1/'
    ready = 'FOCUS READY / F'
    # Boundaries count completed input frames, including while the player is paused.
    # Each existing ability scenario checks the shared live report at every HUD size.
    phases = {
        'focus-active': [(0, ready), (10, 'FOCUS ACTIVE / 3s'), (30, 'FOCUS ACTIVE / 3s')],
        'focus-expiry': [(0, ready), (179, 'FOCUS ACTIVE / 1s'), (181, 'FOCUS RECHARGING / 6s')],
        'focus-held-cooldown': [(0, ready), (210, 'FOCUS RECHARGING / 6s'), (541, ready), (600, ready)],
        'focus-rearm': [(0, ready), (540, 'FOCUS RECHARGING / 1s'), (550, 'FOCUS ACTIVE / 3s')],
        'focus-pause': [(31, 'FOCUS ACTIVE / 3s'), (60, 'FOCUS ACTIVE / 3s'), (92, 'FOCUS ACTIVE / 3s')],
        'focus-delivery': [(0, ready), (45, 'FOCUS ACTIVE / 3s'), (140, 'FOCUS ACTIVE / 2s')],
        'focus-gamepad': [(0, ready), (10, 'FOCUS ACTIVE / 3s'), (30, 'FOCUS ACTIVE / 3s')],
    }
    def observe(at, text, viewport):
        timer, button = '/elements/' + uid(108), '/elements/' + uid(107)
        expected = [
            (timer + '/text/plain_text', 'eq', text),
            (timer + '/visible', 'eq', True),
            (timer + '/interactive', 'eq', False),
            (timer + '/text/truncated', 'eq', False),
            (button + '/visible', 'eq', True),
            (button + '/interactive', 'eq', text == ready),
            (timer + '/clip/2', 'gt', 0),
            (timer + '/clip/3', 'eq', 40),
            ('/diagnostics', 'eq', []),
            ('/viewport', 'eq', viewport),
        ]
        return dict(at=at, viewport=viewport,
            assertions=[dict(path=path, op=op, value=value) for path, op, value in expected])
    def case(name, ticks, tape, expected, checkpoint):
        save(f'tests/{name}.scenario.json', dict(path='scenes/main.scene.json', ticks=ticks,
            seed=17, checkpoint_at=checkpoint, device_inputs=tape,
            assertions=[dict(path=resource+key if key != '/tick' else key, op='eq', value=value)
                for key, value in expected.items()],
            ui_observations=[observe(at, text, viewport) for at, text in phases[name]
                for viewport in [[1280, 720], [390, 844], [844, 390]]]))
    def keys(*keys, hold=1):
        return dict(sample=dict(keys=list(keys)), hold=hold)
    case('focus-active', 30, [keys('KeyF', hold=30)],
        dict(focus_active_ticks=151, focus_cooldown_ticks=0, focus_activations=1, focus_held=True), 10)
    case('focus-expiry', 181, [keys('KeyF', hold=181)],
        dict(focus_active_ticks=0, focus_cooldown_ticks=360, focus_activations=1), 179)
    case('focus-held-cooldown', 600, [keys('KeyF'), keys(hold=198), keys('KeyF', hold=401)],
        dict(focus_active_ticks=0, focus_cooldown_ticks=0, focus_activations=1, focus_held=True), 210)
    case('focus-rearm', 550, [keys('KeyF'), keys(hold=539), keys('KeyF', hold=10)],
        dict(focus_active_ticks=171, focus_cooldown_ticks=0, focus_activations=2), 540)
    case('focus-pause', 92, [keys('KeyF'), keys(hold=29), keys('KeyP'), keys(hold=60), keys('KeyP')],
        {'focus_active_ticks':150, 'focus_cooldown_ticks':0, 'focus_activations':1, '/tick':31}, 60)
    case('focus-delivery', 140, [keys('KeyD', hold=20), keys('KeyF', 'Space'), keys(hold=119)],
        dict(score=1, misses=0, shots=1, focus_activations=1, focus_active_ticks=61), 45)
    case('focus-gamepad', 30, [dict(sample=dict(gamepads=[dict(buttons=[0, 1], axes=[0])]), hold=30)],
        dict(focus_active_ticks=151, focus_activations=1), 10)


def interactive_panel_scenarios():
    """Check recharge styling, animated modal blocking and mid-entry exact saves."""
    state = '/resources/workshop.state@1/'
    panel = '/resources/workshop.panel@1/'
    def assertion(path, value):
        return dict(path=path, op='eq', value=value)
    def observation(at, modal, disabled, label):
        # Reports promote authored f32 channels to JSON f64; retain exact values.
        color = [0.03, 0.19, 0.24, 1] if disabled else [0.08, 0.38, 0.38, 1]
        color = [struct.unpack('<f', struct.pack('<f', value))[0] for value in color]
        return dict(at=at, viewport=[390, 844], assertions=[
            assertion('/elements/' + uid(107) + '/visual/disabled', disabled),
            assertion('/elements/' + uid(107) + '/visual/normal/background',
                color),
            assertion('/elements/' + uid(107) + '/text/plain_text', label),
            assertion('/elements/' + uid(110) + '/visible', modal),
            assertion('/elements/' + uid(114) + '/interactive', modal),
            assertion('/routing/active_modal', uid(110) if modal else None),
            assertion('/diagnostics', []),
        ])
    tape = [dict(actions=dict(focus=1)), dict(actions={}, hold=199),
            dict(actions=dict(guide_open=1, launch=1, aim=1, focus=1)),
            dict(actions=dict(launch=1, aim=1, focus=1), hold=39),
            dict(actions=dict(guide_close=1, launch=1, aim=1, focus=1)),
            dict(actions=dict(launch=1, aim=1, focus=1), hold=17),
            dict(actions={}, hold=291), dict(actions=dict(focus=1))]
    observations = [
        observation(0, False, False, 'FOCUS / F'),
        observation(1, False, True, 'FOCUS ACTIVE'),
        observation(181, False, True, 'RECHARGING'),
        observation(201, True, True, 'RECHARGING'),
        observation(210, True, True, 'RECHARGING'),
        observation(220, True, True, 'RECHARGING'),
        observation(241, True, True, 'RECHARGING'),
        observation(250, True, True, 'RECHARGING'),
        observation(259, False, True, 'RECHARGING'),
        observation(541, False, False, 'FOCUS / F'),
        observation(550, False, True, 'FOCUS ACTIVE'),
    ]
    for index in [4, 7]:
        observations[index]['assertions'].extend([
            dict(path='/elements/' + uid(110) + '/rect/1', op='gt', value=235),
            dict(path='/elements/' + uid(110) + '/rect/1', op='lt', value=267)])
    observations[5]['assertions'].append(
        assertion('/elements/' + uid(110) + '/rect/1', 267))
    save('tests/interactive-panel.scenario.json', dict(
        path='scenes/main.scene.json', ticks=550, seed=17, checkpoint_at=210,
        actions=tape, ui_observations=observations,
        assertions=[assertion(state+'shots', 0), assertion(state+'aim_x', 0),
            assertion(state+'focus_activations', 2), assertion(state+'focus_active_ticks', 180),
            assertion(panel+'open', False), assertion(panel+'closing', False),
            assertion(panel+'motion', None)]))


def main():
    (ROOT / 'assets').mkdir(exist_ok=True)
    for digest, extension in [(PNG, 'png'), (GLB, 'glb')]:
        source = SDK / 'assets' / f'{digest}.{extension}'
        assert hashlib.sha256(source.read_bytes()).hexdigest() == digest
        shutil.copyfile(source, ROOT / 'assets' / source.name)
    audio = make_wav()
    template_id, local_id = uid(900), uid(901)
    marble = entity('Reusable delivery marble', (0, 0, 0), (0.7, 0.7, 0.7), (0.95, 0.42, 0.08), shape='sphere')
    marble['components'].update({
        'engine.rigid_body@1': body('dynamic', gravity=0),
        'engine.collider@1': dict(shape='sphere', sensor=False),
        'workshop.marble@1': dict(slot=0, live=False, fired_tick=0),
    })
    template = dict(schema_version=1, id=template_id, label='Delivery marble', entities={local_id: marble})
    save('prefabs/marble.prefab.json', template)
    revision = hashlib.sha256(json.dumps(canonical(template), separators=(',', ':'), ensure_ascii=False).encode()).hexdigest()
    entities = {}
    entities[uid(1)] = entity('Workshop table', (0, -0.4, 0), (9, 0.8, 11), (0.038, 0.12, 0.15), physics=True)
    entities[uid(2)] = entity('Left safety rail', (-4.4, 0.5, 0), (0.2, 1, 11), (0.1, 0.3, 0.34), physics=True)
    entities[uid(3)] = entity('Right safety rail', (4.4, 0.5, 0), (0.2, 1, 11), (0.1, 0.3, 0.34), physics=True)
    entities[uid(4)] = entity('End bumper', (0, 0.5, 5.4), (9, 1, 0.2), (0.1, 0.3, 0.34), physics=True)
    for slot, x in enumerate([-2, 0, 2]):
        entities[uid(20 + slot)] = entity(f'Delivery lane {slot+1}', (x, 0.018, 0.2), (0.075, 0.03, 7.1), (0.14, 0.35, 0.39))
        entities[uid(30 + slot)] = entity(f'Gate base {slot+1}', (x, 0.06, 3.1), (1.5, 0.12, 0.65), (0.2, 0.42, 0.44))
    entities[uid(10)] = entity('Aim carriage • A/D or left stick', (0, 0.15, -4.2), (0.95, 0.3, 1), (0.96, 0.49, 0.09))
    entities[uid(11)] = entity('Active delivery gate', (0, 0.15, 3.1), (1.55, 0.14, 0.75), (1, 0.62, 0.08), extras={
        'engine.animation@1': dict(duration_ticks=90, looped=True, autoplay=True, tracks=[dict(property='color', keys=[
            dict(tick=0, value=[1, 0.62, 0.08]), dict(tick=45, value=[0.65, 0.23, 0.02]), dict(tick=90, value=[1, 0.62, 0.08])])], markers=[])
    })
    entities[uid(12)] = entity('Spatial delivery chime', (0, 1, 3.1), shape=None, extras={
        'engine.audio_source@1': dict(asset=audio, gain=2.5, spatial=True, looped=False, autoplay=False, duration_ticks=45)
    })
    for side in [-1, 1]:
        for leg in [-1, 1]:
            entities[uid(40 + (side+1) + (leg+1)//2)] = entity('Workbench steel leg', (side*3.7, -1.8, leg*4.5), (0.5, 2.2, 0.5), (0.08, 0.13, 0.14))
    entities[uid(50)] = entity('Textured calibration blocks • embedded GLB materials', (-6.6, 0.1, 1.8), (0.7, 0.7, 0.7), shape=None, extras={'engine.mesh@1': dict(asset=GLB)})
    entities[uid(51)] = entity('Calibration plinth', (-6.6, -0.1, 1.8), (4.8, 0.2, 2.3), (0.06, 0.12, 0.14))
    entities[uid(52)] = entity('PNG material • sampling orientation', (6, 1.2, 1.6), (2, 2.4, 0.25), (1, 1, 1))
    entities[uid(52)]['components']['engine.material@1'] = dict(color=[1, 1, 1], roughness=0.72, metallic=0, color_texture=PNG)
    entities[uid(53)] = entity('Animated workshop beacon', (6, 2.8, 1.6), (0.6, 0.6, 0.6), (0.04, 0.64, 0.65), extras={
        'engine.animation@1': dict(duration_ticks=240, looped=True, autoplay=True, tracks=[dict(property='rotation', keys=[
            dict(tick=0, value=[0, 0, 0, 1]), dict(tick=60, value=[0, 0.7071067811865476, 0, 0.7071067811865476]), dict(tick=120, value=[0, 1, 0, 0]), dict(tick=180, value=[0, 0.7071067811865476, 0, -0.7071067811865476]), dict(tick=240, value=[0, 0, 0, -1])])], markers=[dict(tick=120, name='beacon_half_turn')])
    })
    entities[uid(54)] = entity('Backdrop platform', (0, -3, 0), (22, 0.3, 17), (0.022, 0.046, 0.06))
    for slot in range(8):
        instance = uid(200 + slot)
        child = prefab_id(template_id, instance, local_id)
        overrides = [dict(op='set_property', entity=local_id, component='workshop.marble@1', path='/slot', value=slot)]
        anchor = entity(f'Marble rack {slot+1} • prefab anchor', (-3.5+slot, 1, -5), shape=None)
        anchor['components']['engine.prefab_instance@1'] = dict(template_id=template_id, template_revision=revision, instance_id=instance,
            source='prefabs/marble.prefab.json', entity_map={local_id: child}, overrides=overrides)
        # Anchor label is the template label: exact expansion equality is tested.
        anchor['label'] = template['label']
        entities[instance] = anchor
        child_entity = copy.deepcopy(marble)
        child_entity['parent'] = instance
        child_entity['components']['workshop.marble@1']['slot'] = slot
        entities[child] = child_entity
    bindings = []
    for code, action, value in [('KeyA','aim',-1),('ArrowLeft','aim',-1),('KeyD','aim',1),('ArrowRight','aim',1),('Space','launch',1),('Enter','launch',1)]:
        bindings.append(dict(kind='keyboard', code=code, action=action, value=value))
    bindings.extend([dict(kind='gamepad_axis', gamepad=0, axis=0, action='aim', deadzone=0.18, scale=1), dict(kind='gamepad_button', gamepad=0, button=0, action='launch')])
    entities[uid(90)] = dict(label='Keyboard and gamepad bindings', parent=None, components={'engine.input_map@1': dict(bindings=bindings)})
    def ui(n, label, text, rect, **extra):
        value = dict(kind='text', text=text, rect=rect, anchor='top_left', color=[0.87, 0.96, 0.95, 1], background=[0.015, 0.045, 0.055, 0.93], font_size=16, visible=True, z_index=1)
        value.update(extra)
        entities[uid(n)] = dict(label=label, parent=None, components={'engine.ui@1': value})
    ui(100, 'Game title', 'KINETIC / WORKSHOP', [20, 20, 285, 40], font_size=21)
    ui(101, 'Rules', 'Aim at amber. Deliver six marbles.', [20, 62, 285, 34], font_size=13)
    ui(102, 'Score binding', '', [20, 108, 285, 42], color=[1, 0.69, 0.22, 1], font_size=21,
       binding=dict(resource='workshop.state@1', pointer='/score', format='DELIVERIES  {value} / 6'))
    ui(103, 'Shot binding', '', [20, 151, 285, 30], font_size=13, binding=dict(resource='workshop.state@1', pointer='/shots', format='MARBLES LAUNCHED  {value}'))
    ui(104, 'Delivery feedback', '', [20, 24, 430, 58], anchor='bottom_left', font_size=14,
       binding=dict(resource='workshop.state@1', pointer='/status', format='{value}'))
    ui(105, 'Launch action', 'LAUNCH  /  SPACE', [20, 20, 220, 48], anchor='bottom_right', kind='button', action='launch', color=[0.03, 0.07, 0.08, 1], background=[1, 0.64, 0.13, 1], font_size=15)
    ui(106, 'Controls legend', 'A / D or ← / → aim  ·  Space launch  ·  Gamepad: left stick + A', [20, 73, 480, 32], anchor='bottom_left', font_size=12)
    scene = dict(schema_version=1, id=uid(999), label='Kinetic Workshop — six deliveries', entities=entities)
    save('scenes/main.scene.json', interactive_panel(focus_ui(compose(scene, 'workshop'))))
    def scenario(name, ticks, actions, assertions):
        save(f'tests/{name}.scenario.json', dict(path='scenes/main.scene.json', ticks=ticks, seed=17, actions=actions, assertions=assertions))
    def assertion(path, op, value):
        return dict(path=path, op=op, value=value)
    resource = '/resources/workshop.state@1/'
    scenario('launch', 120, [dict(actions=dict(launch=1))], [assertion(resource+'shots','eq',1), assertion(resource+'score','eq',1), assertion(resource+'target_x','eq',-2), assertion('/tick','eq',120)])
    scenario('aim', 60, [dict(actions=dict(aim=1)) for _ in range(60)], [assertion(resource+'aim_x','gte',2.99), assertion(resource+'shots','eq',0), assertion(resource+'score','eq',0)])
    scenario('idle', 240, [], [assertion(resource+'score','eq',0), assertion(resource+'shots','eq',0), assertion(f'/scene/entities/{uid(53)}/components/engine.animation_state@1/cycles','eq',1)])
    focus_scenarios()
    interactive_panel_scenarios()
    save('assets/manifest.json', dict(png=PNG, glb=GLB, chime=audio, provenance='Original procedurally generated fixtures; no third-party art.'))
    print(f'Wrote {len(entities)} entities and original audio {audio}')


if __name__ == '__main__':
    main()
