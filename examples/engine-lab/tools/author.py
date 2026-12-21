#!/usr/bin/env python3
"""Publish the lab's physics, animation and materials scenes with one observed transaction.

All persistent scene changes go through the compiled application's MCP operations.
Procedural sprite masks are original assets, imported by content ID. A failed guard
is returned to the caller; this script never substitutes a refreshed revision.
"""
import importlib.util
import json
import math
from pathlib import Path
import struct
import sys
import tempfile
import uuid
import zlib

ROOT = Path(__file__).resolve().parents[1]
SDK = ROOT.parents[1]
spec = importlib.util.spec_from_file_location("workflow", SDK / "scripts/verify/check-agent-workflow.py")
workflow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workflow)
sys.path.insert(0, str(SDK / "scripts"))
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev'))
import material_lab_fixture
import character_fixture


def uid(n):
    return f"88000000-0000-4000-8000-{n:012d}"


def transform(position=(0, 0, 0), scale=(1, 1, 1), rotation=(0, 0, 0, 1)):
    return dict(translation=list(position), scale=list(scale), rotation=list(rotation))


def entity(label, position=(0, 0, 0), scale=(1, 1, 1), parent=None, **components):
    return dict(label=label, parent=parent, components={"engine.transform3d@1": transform(position, scale), **components})


def bindings(items):
    return dict(bindings=[dict(kind="keyboard", code=code, action=action, value=value) for code, action, value in items])


def mask_png(kind):
    """Rasterize unit collider silhouettes; capsule uses a 1:2 aspect ratio."""
    width, height = (64, 128) if kind == "capsule" else (64, 64)
    pixels = bytearray()
    for y in range(height):
        pixels.append(0)
        for x in range(width):
            dx, dy = (x + 0.5) / width - 0.5, (y + 0.5) / width - height / width / 2
            if kind == "capsule":
                dy = max(0, abs(dy) - 0.5)
            inside = kind == "box" or dx * dx + dy * dy <= 0.25
            pixels.extend((255, 255, 255, 255 if inside else 0))
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b"")


def physics_scene(scene_id, textures):
    entities = {}
    def body(n, label, position, size, kind="dynamic", shape="box", color=(0.15, 0.65, 0.9, 1), sensor=False):
        entities[uid(n)] = entity(label, (*position, 0), (*size, 1), **{
            "engine.sprite@1": dict(texture=textures[shape], tint=list(color)),
            "engine.rigid_body2d@1": dict(kind=kind),
            "engine.collider2d@1": dict(shape=shape, sensor=sensor, restitution=0.25, friction=0.5),
        })
    body(1, "Floor", (0, -0.5), (24, 1), "fixed", color=(0.08, 0.13, 0.22, 1))
    body(2, "Left wall", (-11.5, 5), (1, 10), "fixed")
    body(3, "Right wall", (11.5, 5), (1, 10), "fixed")
    body(4, "Gold capsule — arrows / space", (-7, 2), (1, 2), shape="capsule", color=(1, 0.65, 0.1, 1))
    entities[uid(4)]["components"]["lab.controlled_body@1"] = {}
    entities[uid(4)]["components"]["engine.rigid_body2d@1"]["lock_rotation"] = True
    for i in range(9):
        body(10+i, f"Stack block {i+1}", (i % 3 * 1.1 - 1.1, 0.6 + i // 3 * 1.1), (1, 1))
    for i in range(4):
        body(20+i, f"Bouncing circle {i+1}", (4+i*1.3, 5+i*.6), (1, 1), shape="circle", color=(0.4, 0.9, 0.6, 1))
    body(30, "Sensor zone — contacts are observable", (7, 1), (4, 2), "fixed", color=(0.55, 0.35, 1, 0.2), sensor=True)
    entities[uid(30)]["components"]["engine.sprite@1"]["layer"] = -1
    entities[uid(40)] = entity("2D camera", (0, 4.5, 0), **{
        "engine.camera2d@1": dict(height=14, minimum_width=26),
        "engine.input_map@1": bindings([("ArrowLeft", "lab.move", -1), ("ArrowRight", "lab.move", 1), ("Space", "lab.lift", 1)]),
    })
    return dict(schema_version=1, id=scene_id, label="01 · 2D physics playground", entities=entities)


def rotation_z(angle):
    return [0, 0, math.sin(angle / 2), math.cos(angle / 2)]


def movement_scene(textures):
    """One cell array drives both visual tiles and engine-owned fixed collision."""
    columns, rows = 28, 8
    cells = [False] * (columns * rows)
    for row in range(rows):
        for column in range(columns):
            floor = row == rows - 1
            walls = column in (0, columns - 1)
            stairs = (17 <= column <= 19 and row == 6) or (20 <= column <= 22 and row >= 5)
            platform = 8 <= column <= 12 and row == 4
            cells[row * columns + column] = floor or walls or stairs or platform
    entities = {
        uid(301): entity("Tile terrain — shared visual/collision cells", (-14, 7, 0), **{
            "engine.tilemap@1": dict(texture=textures["box"], tile_size=[1, 1],
                atlas_columns=1, atlas_rows=1, columns=columns,
                tiles=[0 if solid else None for solid in cells], tint=[.12, .28, .4, 1]),
            "engine.rigid_body2d@1": dict(kind="fixed"),
            "engine.collider2d@1": dict(shape="box"),
            "engine.tile_collider2d@1": dict(size=[columns, rows], cell_size=[1, 1], cells=cells),
        }),
        uid(302): entity("Character — arrows to walk / Space to jump", (-10, 2, .1), (.8, 1.6, 1), **{
            "engine.sprite@1": dict(texture=textures["capsule"], tint=[1, .65, .1, 1]),
            "engine.rigid_body2d@1": dict(kind="kinematic", lock_rotation=True),
            "engine.collider2d@1": dict(shape="capsule"),
            "engine.character_controller2d@1": dict(max_speed=6, jump_speed=9, gravity=24),
            "engine.character_motor2d@1": {},
        }),
        uid(303): entity("Dynamic obstacle", (1.5, 1, .1), (1, 1, 1), **{
            "engine.sprite@1": dict(texture=textures["box"], tint=[.4, .85, .6, 1]),
            "engine.rigid_body2d@1": dict(kind="dynamic"),
            "engine.collider2d@1": dict(shape="box"),
        }),
        uid(340): entity("Movement camera", (0, 3.5, 0), **{
            "engine.camera2d@1": dict(height=13, minimum_width=30),
            "engine.input_map@1": bindings([
                ("ArrowLeft", "lab.move", -1), ("ArrowRight", "lab.move", 1), ("Space", "lab.jump", 1),
            ]),
        }),
    }
    return dict(schema_version=1, id=uid(998), label="04 · Character and tile collision", entities=entities)


def animation_scene():
    rig = uid(100)
    entities = {rig: entity("Locomotion + upper body blend")}
    joints = {
        "hip": (101, rig, (0, 1.8, 0)),
        "chest": (102, uid(101), (0, 0.65, 0)),
        "head": (103, uid(102), (0, 0.75, 0)),
        "left_arm": (104, uid(102), (-0.7, 0.3, 0)),
        "right_arm": (105, uid(102), (0.7, 0.3, 0)),
        "left_leg": (106, uid(101), (-0.35, -0.3, 0)),
        "right_leg": (107, uid(101), (0.35, -0.3, 0)),
    }
    for name, (n, parent, position) in joints.items():
        entities[uid(n)] = entity(name, position, parent=parent, **{
            "engine.joint@1": dict(rig=rig, name=name, rest=transform(position)),
        })
        if "leg" in name:
            size, offset = (0.35, 1.35, 0.45), (0, -0.65, 0)
        elif "arm" in name:
            size, offset = (0.3, 1.15, 0.4), (0, -0.55, 0)
        elif name == "head":
            size, offset = (0.6, 0.65, 0.6), (0, 0.15, 0)
        else:
            size, offset = (0.95, 0.55, 0.6), (0, 0, 0)
        color = [0.1, 0.65, 0.8] if name != "head" else [1, 0.65, 0.15]
        entities[uid(n+100)] = entity(name + " mesh", offset, size, parent=uid(n), **{
            "engine.shape@1": dict(kind="box", color=color),
            "engine.material@1": dict(color=color, roughness=0.4, metallic=0.3),
        })
    def swing(joint, amplitude):
        return dict(joint=joint, property="rotation", keys=[dict(tick=t, value=rotation_z(angle)) for t, angle in [(0, -amplitude), (15, 0), (30, amplitude), (45, 0), (60, -amplitude)]])
    clips = {}
    for name, amount in [("idle", .03), ("walk", .35), ("run", .7)]:
        stride = {"idle": 0, "walk": 1.5, "run": 3}[name]
        clips[name] = dict(duration_ticks=60, looped=True, tracks=[
            swing("left_leg", amount), swing("right_leg", -amount),
            swing("left_arm", -amount), swing("right_arm", amount),
            dict(joint="hip", property="translation", keys=[dict(tick=t, value=[stride*t/60, 1.8+height, 0]) for t, height in [(0,0), (15,amount*.2), (30,0), (45,amount*.2), (60,0)]]),
        ])
    clips["wave"] = dict(duration_ticks=60, looped=True, tracks=[
        dict(joint="right_arm", property="rotation", keys=[dict(tick=t, value=rotation_z(angle)) for t, angle in [(0,2.6),(15,2.1),(30,2.6),(45,3.0),(60,2.6)]])
    ])
    clips["lean"] = dict(duration_ticks=60, looped=True, tracks=[
        dict(joint="chest", property="rotation", keys=[
            dict(tick=t, value=rotation_z(angle)) for t, angle in [(0,.35),(30,.45),(60,.35)]
        ]),
    ])
    entities[rig]["components"].update({
        "engine.rig@1": dict(clips=clips),
        "engine.root_motion@1": dict(source_joint=uid(101), axes=[True, False, False]),
        "engine.animation_parameters@1": dict(values=dict(speed=0, upper=0, additive=0)),
        "engine.animation_blend_graph@1": dict(root="additive", nodes={
            **{name:dict(kind="clip", clip=name) for name in clips},
            "locomotion": dict(kind="blend_1d", parameter="speed", samples=[dict(position=value,node=name) for value,name in [(0,"idle"),(.5,"walk"),(1,"run")]]),
            "output": dict(kind="layer", base="locomotion", overlay="wave", mask=["right_arm"], mode="override", weight=dict(kind="parameter", parameter="upper")),
            "additive": dict(kind="layer", base="output", overlay="lean", mask=["chest"], mode="additive", weight=dict(kind="parameter", parameter="additive")),
        }),
        "engine.input_map@1": bindings([("KeyW", "lab.speed", .5), ("KeyR", "lab.speed", 1), ("Space", "lab.upper", 1), ("KeyE", "lab.additive", 1)]),
    })
    entities[uid(250)] = entity("Follow camera", **{"engine.follow_camera@1": dict(target=rig, offset=[0,1.6,0], distance=9, yaw=.35, pitch=.15)})
    entities[uid(251)] = entity("Stage", (24,-.18,0), (64,.25,6), **{
        "engine.shape@1":dict(kind="box",color=[.05,.08,.12]),
        "engine.material@1":dict(color=[.05,.08,.12],roughness=.6,metallic=.1),
    })
    for index in range(28):
        entities[uid(400+index)] = entity("Distance marker", (index*2-4, -.04, 0), (.03,.02,5.8), **{
            "engine.shape@1":dict(kind="box",color=[.25,.38,.5]),
            "engine.material@1":dict(color=[.25,.38,.5],roughness=.8,metallic=0),
        })
    return dict(schema_version=1, id=uid(999), label="02 · Animation blend laboratory", entities=entities)


def add_legend(scene, title, instructions):
    for number, text, y, size in [(9001, title, 18, 22), (9002, instructions, 56, 14)]:
        scene["entities"][uid(number)] = dict(label="Lab instructions", parent=None, components={
            "engine.ui@1": dict(text=text, rect=[20, y, 620, 34], font_size=size,
                color=[.9, .95, 1, 1], background=[.025, .04, .075, .85], fit_viewport=True),
        })


def directional_scene():
    """A complete directional gait graph; the engine owns all blend/motion math."""
    scene = animation_scene()
    scene.update(id=uid(996), label="06 · Directional locomotion and turning")
    entities = scene["entities"]
    for key in [uid(251)] + [uid(n) for n in range(400, 428)]:
        del entities[key]
    rig = uid(100)

    def rotation(axis, angle):
        value = [0, 0, 0, math.cos(angle / 2)]
        value[axis] = math.sin(angle / 2)
        return value

    def gait(direction, axis, amplitude):
        tracks = []
        for joint, sign in [("left_leg", 1), ("right_leg", -1), ("left_arm", -1), ("right_arm", 1)]:
            tracks.append(dict(joint=joint, property="rotation", keys=[
                dict(tick=tick, value=rotation(axis, angle * sign))
                for tick, angle in [(0, 0), (15, amplitude), (30, 0), (45, -amplitude), (60, 0)]
            ]))
        tracks.append(dict(joint="hip", property="translation", keys=[
            dict(tick=tick, value=[direction[0] * tick / 60, 1.8 + lift, direction[1] * tick / 60])
            for tick, lift in [(0, 0), (15, abs(amplitude)*.15), (30, 0), (45, abs(amplitude)*.15), (60, 0)]
        ]))
        return dict(duration_ticks=60, looped=True, tracks=tracks)

    clips = {
        "idle": gait((0, 0), 0, 0),
        "forward": gait((0, -3), 0, .45),
        "back": gait((0, 3), 0, -.3),
        "left": gait((-3, 0), 2, .35),
        "right": gait((3, 0), 2, -.35),
    }
    for name, sign in [("turn_left", 1), ("turn_idle", 0), ("turn_right", -1)]:
        clips[name] = dict(duration_ticks=120, looped=True, tracks=[
            dict(joint="hip", property="rotation", keys=[
                dict(tick=tick, value=rotation(1, sign * math.pi / 2 * tick / 120))
                for tick in [0, 30, 60, 90, 120]
            ]),
        ])
    components = entities[rig]["components"]
    components["engine.rig@1"] = dict(clips=clips)
    components["engine.root_motion@1"] = dict(source_joint=uid(101), axes=[True, False, True], yaw=True)
    components["lab.directional_actor@1"] = {}
    components["engine.animation_parameters@1"] = dict(values=dict(strafe=0, forward=0, turn=0))
    components["engine.animation_blend_graph@1"] = dict(root="output", nodes={
        **{name: dict(kind="clip", clip=name) for name in clips},
        "direction": dict(kind="blend_2d", parameters=["strafe", "forward"], samples=[
            dict(position=position, node=name) for name, position in [
                ("idle", [0, 0]), ("right", [1, 0]), ("forward", [0, 1]),
                ("left", [-1, 0]), ("back", [0, -1]),
            ]
        ], triangles=[[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1]]),
        "turning": dict(kind="blend_1d", parameter="turn", samples=[
            dict(position=value, node=name) for value, name in [(-1, "turn_right"), (0, "turn_idle"), (1, "turn_left")]
        ]),
        "output": dict(kind="layer", base="direction", overlay="turning", mask=["hip"],
            weight=dict(kind="constant", value=1), mode="additive"),
    })
    components["engine.input_map@1"] = bindings([
        ("KeyA", "lab.strafe", -1), ("KeyD", "lab.strafe", 1),
        ("KeyW", "lab.forward", 1), ("KeyS", "lab.forward", -1),
        ("KeyQ", "lab.turn", 1), ("KeyE", "lab.turn", -1),
    ])
    entities[rig]["label"] = "Directional character / WASD and Q E"
    entities[uid(250)]["components"]["engine.follow_camera@1"].update(
        offset=[0, 1.5, 0], distance=11, yaw=.35, pitch=.5,
    )
    # Connected torso and an asymmetric face make orientation visible in a turn.
    for number, label, position, scale, parent, color in [
        (801, "Neck", (0, .43, 0), (.25, .55, .25), uid(102), [.2, .3, .4]),
        (802, "Waist", (0, .32, 0), (.7, .22, .42), uid(101), [.2, .3, .4]),
        (803, "Forward visor", (0, .2, -.33), (.42, .14, .09), uid(103), [1, .9, .6]),
        (804, "Forward direction marker", (0, .1, -.8), (.09, .035, .55), rig, [1, .7, .1]),
    ]:
        entities[uid(number)] = entity(label, position, scale, parent=parent, **{
            "engine.shape@1": dict(kind="box", color=color),
        })
    entities[uid(850)] = entity("Locomotion floor", (0, -.2, 0), (100, .25, 100), **{
        "engine.shape@1": dict(kind="box", color=[.04, .07, .1]),
        "engine.material@1": dict(color=[.04, .07, .1], roughness=.8, metallic=0),
    })
    for index in range(41):
        position = (index - 20) * 2
        for axis in range(2):
            point = (position, -.065, 0) if axis == 0 else (0, -.065, position)
            scale = (.025, .015, 100) if axis == 0 else (100, .015, .025)
            entities[uid(1000 + index*2 + axis)] = entity("World-space grid / 2 metre spacing", point, scale, **{
                "engine.shape@1": dict(kind="box", color=[.16, .26, .33]),
            })
    for number, pointer, y in [(9003, "/motion", 60), (9004, "/weights", 20)]:
        entities[uid(number)] = dict(label="Live locomotion observation", parent=None, components={
            "engine.ui@1": dict(text="", rect=[20, y, 880, 34], anchor="bottom_left", font_size=14,
                color=[.9, .95, 1, 1], background=[.025, .04, .075, .85], fit_viewport=True,
                binding=dict(resource="lab.locomotion_readout@1", pointer=pointer, format="{value}")),
        })
    return scene



def collision_scene():
    """One body owns movement; its inverse-scale visual child owns animation."""
    scene = directional_scene()
    scene.update(id=uid(995), label="07 · Animation-driven collision course")
    entities = scene["entities"]
    body, rig = uid(860), uid(100)
    entities[body] = entity("Swept capsule / animation displacement", (0, 2, 0), (1.2, 3.6, 1.2), **{
        "engine.rigid_body@1": dict(kind="kinematic", mass=70, restitution=0, friction=.6,
            velocity=[0, 0, 0], gravity_scale=0),
        "engine.collider@1": dict(shape="capsule", sensor=False),
        "engine.character_controller@1": dict(max_speed=6, step_height=.3, ground_snap=.15),
        "engine.character_motor@1": {},
        "engine.character_motion@1": {},
        "engine.character_root_motion@1": dict(rig=rig),
    })
    entities[rig]["parent"] = body
    # Collider extents are independent of visual proportions and clip stride.
    # Only Y is offset, so the rig cannot orbit a different planar pivot on turns.
    entities[rig]["components"]["engine.transform3d@1"] = transform(
        (0, -1.975 / 3.6, 0), (1 / 1.2, 1 / 3.6, 1 / 1.2))
    entities[rig]["components"]["engine.input_map@1"]["bindings"].append(
        dict(kind="keyboard", code="Space", action="lab.jump", value=1))
    entities[uid(250)]["components"]["engine.follow_camera@1"].update(
        target=body, offset=[0, .3, 0], distance=13, yaw=.35, pitch=.5)

    def obstacle(number, label, position, size, color):
        entities[uid(number)] = entity(label, position, size, **{
            "engine.shape@1": dict(kind="box", color=color),
            "engine.material@1": dict(color=color, roughness=.85, metallic=0),
            "engine.rigid_body@1": dict(kind="fixed", mass=1, restitution=0, friction=.6,
                velocity=[0, 0, 0], gravity_scale=0),
            "engine.collider@1": dict(shape="box", sensor=False),
        })
    obstacle(850, "Course floor", (0, -.5, 0), (80, 1, 80), [.045, .07, .1])
    obstacle(861, "Wall / stop and slide", (0, 2, -4), (8, 4, .3), [.25, .4, .58])
    for number, top, near, far in [(862, .25, -5, -6), (863, .5, -6, -7),
                                    (864, .75, -7, -8), (865, 1, -8, -11)]:
        obstacle(number, "Stair lane / 0.25 metre rise" if number < 865 else "Landing / one metre drop",
            (6, top / 2, (near + far) / 2), (3, top, near - far), [.8, .5, .18])
    for number in range(1000, 1082):
        entities[uid(number)]["components"]["engine.transform3d@1"]["translation"][1] = .012
    # Replace visual-only motion readouts with physics-owned intent/results.
    for number, pointer in [(9003, "/motion"), (9004, "/support")]:
        entities[uid(number)]["components"]["engine.ui@1"]["binding"] = dict(
            resource="lab.collision_readout@1", pointer=pointer, format="{value}")
        entities[uid(number)]["components"]["engine.ui@1"]["rect"][2] = 1150
    return scene


def characters_scene(client, assets):
    """Prepare both rigs read-only; publish their merged fragment with scene guards."""
    for asset in assets.values():
        inspected = client.tool("engine_character", {"request":dict(operation="inspect", asset_id=asset)})
        assert [node["index"] for node in inspected["nodes"]] == list(range(5))
        assert inspected["skins"][0]["joints"] == list(character_fixture.SKIN_JOINTS)
    source = client.tool("engine_character", {"request":dict(
        operation="prepare", asset_id=assets["source"], root_id=uid(500),
        transform=transform((-3, 0, 0)), clips=dict(reach=dict(source="reach", looped=True)), autoplay="reach",
    )})
    target = client.tool("engine_character", {"request":dict(
        operation="retarget", source_asset_id=assets["source"], target_asset_id=assets["target"],
        root_id=uid(600), transform=transform((2, 0, 0)),
        mapping=[dict(source_node=n, target_node=n) for n in character_fixture.SKIN_JOINTS],
        translation=dict(mode="rest"), clips=dict(reach=dict(source="reach", looped=True)),
    )})
    entities = {**source["entities"], **target["entities"]}
    entities[uid(500)]["label"] = "Source motion / original proportions"
    entities[uid(600)]["label"] = "Explicit retarget / longer arm + different rest rotations"
    entities[uid(600)]["components"].update({
        "engine.animation_parameters@1": dict(values={}),
        "engine.animation_blend_graph@1": dict(root="reach", nodes=dict(reach=dict(kind="clip", clip="reach"))),
    })
    target_home = (3.35, 2.15, .35)
    entities[uid(700)] = entity("Gold target / arrow keys + Q E", target_home, **{
        "lab.ik_target@1": dict(origin=list(target_home)),
    })
    # A crosshair stays visible around a reached wrist; a small solid sphere
    # disappears inside the hand exactly when the solver succeeds.
    for index, (offset, size) in enumerate([
        ((-.3, 0, .4), (.16, .025, .025)),
        ((.3, 0, .4), (.16, .025, .025)),
        ((0, -.3, .4), (.025, .16, .025)),
        ((0, .3, .4), (.025, .16, .025)),
    ]):
        entities[uid(710+index)] = entity("Gold target crosshair", offset, size, parent=uid(700), **{
            "engine.shape@1": dict(kind="box", color=[1, .65, .1]),
            "engine.material@1": dict(color=[1, .65, .1], roughness=.3, metallic=.1),
        })
    entities[uid(701)] = entity("Cyan pole / elbow bend direction", (2.4, 2.5, 2), (.12, .12, .12), **{
        "engine.shape@1": dict(kind="sphere", color=[.1, .8, 1]),
    })
    nodes = target["node_entities"]
    entities[uid(702)] = dict(label="Right arm IK / hold Space to bypass", parent=None, components={
        "engine.two_bone_ik@1": dict(rig=uid(600),
            root_joint=nodes[str(character_fixture.ROOT_JOINT)],
            middle_joint=nodes[str(character_fixture.MIDDLE_JOINT)],
            tip_joint=nodes[str(character_fixture.TIP_JOINT)],
            target=uid(700), pole=uid(701), weight=1, enabled=True),
    })
    entities[uid(750)] = entity("Character comparison camera", **{
        "engine.follow_camera@1": dict(target=uid(751), offset=[0, 0, 0], distance=9, yaw=0, pitch=.12),
        "engine.input_map@1": bindings([
            ("ArrowLeft", "lab.target_x", -1), ("ArrowRight", "lab.target_x", 1),
            ("ArrowDown", "lab.target_y", -1), ("ArrowUp", "lab.target_y", 1),
            ("KeyQ", "lab.target_z", -1), ("KeyE", "lab.target_z", 1),
            ("Space", "lab.ik_bypass", 1),
        ]),
    })
    entities[uid(751)] = entity("Camera focus", (.3, 1.4, 0))
    entities[uid(752)] = entity("Character stage", (.3, -.15, 0), (11, .2, 5), **{
        "engine.shape@1": dict(kind="box", color=[.045, .07, .11]),
        "engine.material@1": dict(color=[.045, .07, .11], roughness=.75, metallic=.1),
    })
    return dict(schema_version=1, id=uid(997), label="05 · Retargeting and two-bone IK", entities=entities)


def publish():
    content = ROOT / "content"
    content.mkdir(exist_ok=True)
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(SDK / "target/debug/engine", ROOT, SDK / "web", stderr)
        try:
            client.rpc("initialize", {"protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"engine-lab-author","version":"1"}})
            client.send({"jsonrpc":"2.0", "method":"notifications/initialized"})
            textures = {}
            for kind in ["box", "circle", "capsule"]:
                source = content / f"{kind}.png"
                source.write_bytes(mask_png(kind))
                textures[kind] = client.tool("engine_asset_import", {"path":str(source.relative_to(ROOT))})["asset_id"]
            material_assets = {}
            for name, source in material_lab_fixture.generate_content(content / "materials").items():
                material_assets[name] = client.tool("engine_asset_import", {"path":str(source.relative_to(ROOT))})["asset_id"]
            character_assets = {}
            for name, source in character_fixture.generate_content(content / "characters").items():
                character_assets[name] = client.tool("engine_asset_import", {"path":str(source.relative_to(ROOT))})["asset_id"]
            observed = client.tool("engine_inspect", {"path":"scenes/main.scene.json"})
            schema = client.tool("engine_schema")
            scenes = {"scenes/main.scene.json":physics_scene(observed["document_id"], textures), "scenes/animation.scene.json":animation_scene(), "scenes/materials.scene.json":material_lab_fixture.make_scene(material_assets), "scenes/movement.scene.json":movement_scene(textures)}
            scenes["scenes/characters.scene.json"] = characters_scene(client, character_assets)
            scenes["scenes/locomotion.scene.json"] = directional_scene()
            scenes["scenes/collision.scene.json"] = collision_scene()
            add_legend(scenes["scenes/main.scene.json"], "2D PHYSICS / PLAYGROUND", "Arrow keys to push · Space to lift · Gold capsule is yours")
            add_legend(scenes["scenes/animation.scene.json"], "ANIMATION / LOCOMOTION LAB", "Hold W to walk · R to run · Space to wave · E for additive lean")
            add_legend(scenes["scenes/materials.scene.json"], "3D / MATERIALS & LIGHT", "Back row: color · normal · metallic/roughness · emission")
            add_legend(scenes["scenes/movement.scene.json"], "2D / CHARACTER & TILES", "Arrow keys to walk · Press Space to jump · Tile geometry stops your capsule")
            add_legend(scenes["scenes/characters.scene.json"], "CHARACTERS / RETARGET + IK", "Left: source · Right: retarget + IK · Arrows / Q E move target · Space bypasses IK")
            add_legend(scenes["scenes/locomotion.scene.json"], "LOCOMOTION / DIRECTION + TURN", "W A S D move · Q E turn · Combined directions blend over an explicit 2D domain")
            add_legend(scenes["scenes/collision.scene.json"], "CHARACTER / COLLISION COURSE", "W A S D travel · Q E turn · Space jumps · Slide around the wall, climb the gold stairs, walk off the landing")
            read_set = {}
            for path, scene in scenes.items():
                if (ROOT/path).exists():
                    current = client.tool("engine_inspect", {"path":path})
                    scene["id"] = current["document_id"]
                    read_set[path] = dict(document_id=current["document_id"], revision=current["document_revision"])
                else:
                    read_set[path] = dict(document_id=scene["id"], revision=None)
            request = dict(operation="apply", request_id=str(uuid.uuid4()), validation_catalog=schema["validation_catalog"], read_set=read_set, writes=scenes, world_roots=[])
            print(json.dumps(client.tool("engine_transact", {"request":request}), indent=2))
        finally:
            client.close()


if __name__ == "__main__":
    publish()
