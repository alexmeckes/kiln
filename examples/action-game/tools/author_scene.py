#!/usr/bin/env python3
"""Author Signal Run through discovered MCP operations and revision-guarded apply.

Original geometry and sound are generated here. Re-running is an intentional full
scene replacement: the observed revision is retained, never refreshed after conflict.
"""
import importlib.util
import io
import json
import math
from pathlib import Path
import sys
import tomllib
import struct
import tempfile
import uuid
import wave
from character_content import install_character
from effects_content import install_effects

ROOT = Path(__file__).resolve().parents[1]
SDK = (ROOT / tomllib.loads((ROOT / "engine.toml").read_text())["engine_path"]).resolve()
sys.path.insert(0, str(SDK / "scripts"))
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev'))
from example_ui_layout import compose
spec = importlib.util.spec_from_file_location("agent_workflow", SDK / "scripts/verify/check-agent-workflow.py")
workflow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workflow)


def uid(n):
    return f"30000000-0000-4000-8000-{n:012d}"


def transform(position=(0, 0, 0), scale=(1, 1, 1), rotation=(0, 0, 0, 1)):
    return dict(translation=list(position), rotation=list(rotation), scale=list(scale))


def body(kind="fixed"):
    return dict(kind=kind, mass=1, restitution=0, friction=0.6, velocity=[0, 0, 0], gravity_scale=0)


def entity(label, position=(0, 0, 0), scale=(1, 1, 1), color=(0.14, 0.22, 0.3), shape="box", physical=False, parent=None):
    components = {"engine.transform3d@1": transform(position, scale)}
    if shape:
        components["engine.shape@1"] = dict(kind=shape, color=list(color))
        components["engine.material@1"] = dict(color=list(color), roughness=0.65, metallic=0.15)
    if physical:
        components["engine.rigid_body@1"] = body()
        components["engine.collider@1"] = dict(shape=shape, sensor=False)
    return dict(label=label, parent=parent, components=components)


def character(label, position, player=False):
    result = entity(label, position, (0.8, 1.8, 0.8), (0.95, 0.18, 0.25), shape=None if player else "sphere")
    result["components"].update({
        "engine.rigid_body@1": body("kinematic"),
        "engine.collider@1": dict(shape="capsule", sensor=False),
        "engine.character_controller@1": dict(max_speed=12, jump_speed=8, gravity=20, max_fall_speed=50,
            max_slope_angle=0.7853982, step_height=0.32, ground_snap=0.15, skin_width=0.02),
        "engine.character_motor@1": {},
    })
    return result


def make_sound():
    stream = io.BytesIO()
    with wave.open(stream, "wb") as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(16000)
        output.writeframes(b"".join(struct.pack("<h", round(
            (math.sin(2 * math.pi * 660 * i / 16000) + 0.5 * math.sin(2 * math.pi * 990 * i / 16000))
            * math.exp(-i / 2200) * min(i / 160, 1) * 12000
        )) for i in range(8000)))
    path = ROOT / "content/relay.wav"
    path.write_bytes(stream.getvalue())
    return "content/relay.wav"


RAMP_VERTICES = [[-2, 0, 2.5], [2, 0, 2.5], [-2, 2, -2.5], [2, 2, -2.5], [-2, 0, -2.5], [2, 0, -2.5]]
RAMP_TRIANGLES = [[0, 1, 2], [1, 3, 2], [4, 2, 3], [4, 3, 5], [0, 2, 4], [1, 5, 3], [0, 4, 1], [1, 4, 5]]


def make_ramp():
    """A flat-shaded GLB and its collision source share the exact same triangles."""
    positions, normals = [], []
    for indices in RAMP_TRIANGLES:
        a, b, c = [RAMP_VERTICES[index] for index in indices]
        u, v = [[end[i] - a[i] for i in range(3)] for end in [b, c]]
        n = [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]]
        length = math.sqrt(sum(value * value for value in n))
        for vertex in [a, b, c]:
            positions.extend(vertex)
            normals.extend(value / length for value in n)
    binary = struct.pack("<" + "f" * (len(positions) + len(normals)), *(positions + normals))
    count = len(positions) // 3
    document = dict(asset=dict(version="2.0", generator="Signal Run original ramp"),
        buffers=[dict(byteLength=len(binary))],
        bufferViews=[dict(buffer=0, byteOffset=0, byteLength=count*12), dict(buffer=0, byteOffset=count*12, byteLength=count*12)],
        accessors=[dict(bufferView=0, componentType=5126, count=count, type="VEC3", min=[-2,0,-2.5], max=[2,2,2.5]),
                   dict(bufferView=1, componentType=5126, count=count, type="VEC3")],
        meshes=[dict(primitives=[dict(attributes=dict(POSITION=0, NORMAL=1))])],
        nodes=[dict(mesh=0)], scenes=[dict(nodes=[0])], scene=0)
    encoded = json.dumps(document, separators=(",", ":")).encode()
    encoded += b" " * (-len(encoded) % 4)
    glb = struct.pack("<III", 0x46546C67, 2, 28 + len(encoded) + len(binary))
    glb += struct.pack("<II", len(encoded), 0x4E4F534A) + encoded
    glb += struct.pack("<II", len(binary), 0x004E4942) + binary
    (ROOT / "content/ramp.glb").write_bytes(glb)
    return "content/ramp.glb"


def rotate_x(angle):
    return [math.sin(angle / 2), 0, 0, math.cos(angle / 2)]


def make_scene(scene_id, sound, ramp):
    entities = {uid(1): character("Courier · capsule controller", (0, 0.95, 12), True)}
    entities[uid(2)] = entity("Courier · articulated rig", (0, 0.05, 12), shape=None)
    entities[uid(3)] = entity("Third-person follow camera", shape=None)
    entities[uid(3)]["components"]["engine.follow_camera@1"] = dict(
        target=uid(1), offset=[0, 0.8, 0], distance=7.5, yaw=0, pitch=0.42,
        min_pitch=0.15, max_pitch=1.2, follow_factor=0.18, orbit_speed=0.033333333,
        yaw_action="orbit", pitch_action=None, fov_y=0.9, near=0.05, far=160, enabled=True)
    entities[uid(4)] = entity("Relay activation sound", shape=None)
    entities[uid(4)]["components"]["engine.audio_source@1"] = dict(
        asset=sound, gain=0.18, duration_ticks=30, autoplay=False, spatial=False, looped=False)
    # The two districts are separated by a genuine two-meter gap.
    entities[uid(10)] = entity("South district", (0, -0.5, 5), (22, 1, 18), physical=True)
    entities[uid(11)] = entity("North district", (0, -0.5, -12), (22, 1, 12), physical=True)
    for n, x in enumerate([-11, 11]):
        entities[uid(12+n)] = entity("Perimeter wall", (x, 0.7, -2), (0.5, 1.4, 32), physical=True)
    # Upper relay: ramp is triangle collision; stairs provide a second approach.
    entities[uid(20)] = entity("Upper relay terrace", (7, 1, -1.5), (6, 2, 5), physical=True)
    entities[uid(21)] = entity("Ramp · matching mesh and collision", (7, 0, 3.5), shape=None)
    entities[uid(21)]["components"].update({"engine.mesh@1": dict(asset=ramp),
        "engine.material@1": dict(color=[0.2,0.36,0.43], roughness=0.7, metallic=0.1),
        "engine.rigid_body@1": body(), "engine.collider@1": dict(shape="trimesh", sensor=False),
        "engine.trimesh_collider@1": dict(vertices=RAMP_VERTICES, triangles=RAMP_TRIANGLES)})
    for step in range(8):
        height = (step + 1) * 0.25
        entities[uid(30+step)] = entity(f"Walkable step {step+1}", (3.5 - (7-step)*0.5, height/2, -1.5), (0.5, height, 2), (0.18,0.29,0.36), physical=True)
    # Cover divides combat spaces without hiding the raised route.
    for n, (x,z) in enumerate([(-3,4), (-7,7), (2,8), (-4,-10), (5,-13)]):
        entities[uid(50+n)] = entity("Utility cover", (x,0.6,z), (1.8,1.2,1.2), (0.21,0.3,0.36), physical=True)
        entities[uid(60+n)] = entity("Cover status strip", (x,1.22,z), (1.5,0.05,0.8), (0.13,0.75,0.76))
    for index, point in enumerate([[-7,1,-1], [7,3,-1.5], [0,1,-11]]):
        relay = entity(f"Relay {index+1}", point, (0.5,1.8,0.5), (1,0.52,0.12))
        relay["components"]["signal.relay@1"] = dict(index=index, activated=False)
        entities[uid(100+index)] = relay
        entities[uid(110+index)] = entity("Relay base", (point[0],point[1]-0.85,point[2]), (2.2,0.15,2.2), (0.18,0.5,0.5))
        entities[uid(120+index)] = entity("Relay crown", (point[0],point[1]+1.15,point[2]), (1.1,0.15,1.1), (0.2,0.95,0.85))
    for index, point in enumerate([[-7,0.95,2], [3,0.95,1], [-3,0.95,-10], [4,0.95,-15]]):
        drone = character(f"Sentinel {index+1}", point)
        drone["components"]["signal.drone@1"] = dict(home=point, health=2, cooldown=0)
        entities[uid(200+index)] = drone
    entities[uid(70)] = entity("Extraction beacon", (0,0.08,-16), (3,0.15,3), (0.12,0.8,0.7))
    for n, x in enumerate([-1.6,1.6]):
        entities[uid(71+n)] = entity("Extraction pylon", (x,1.5,-16), (0.25,3,0.25), (0.16,0.65,0.7))
    for n in range(12):
        z = 11 - n*2.5
        if -6 < z < -4: continue
        entities[uid(80+n)] = entity("Route marker", (0,0.02,z), (0.12,0.025,0.7), (0.3,0.8,0.8))
    # Modular rigid meshes follow six named joints. Their scale belongs to art.
    joints = [
        (400,"torso",(0,1.15,0),(0.6,0.6,0.34),(0.18,0.72,0.8),None),
        (401,"head",(0,0.52,0),(0.44,0.4,0.4),(0.85,0.93,0.88),400),
        (402,"left_arm",(-0.43,0.15,0),(0.22,0.65,0.24),(0.1,0.45,0.57),400),
        (403,"right_arm",(0.43,0.15,0),(0.22,0.65,0.24),(0.1,0.45,0.57),400),
        (404,"left_leg",(-0.18,0.72,0),(0.25,0.7,0.3),(0.09,0.18,0.25),None),
        (405,"right_leg",(0.18,0.72,0),(0.25,0.7,0.3),(0.09,0.18,0.25),None),
    ]
    for number, name, position, scale, color, parent in joints:
        joint = entity(name, position, shape=None, parent=uid(parent or 2))
        joint["components"]["engine.joint@1"] = dict(rig=uid(2),name=name,rest=transform(position))
        entities[uid(number)] = joint
        offset = (0,-0.25,0) if name.endswith("arm") or name.endswith("leg") else (0,0,0)
        entities[uid(number+20)] = entity(name+" shell", offset, scale, color, parent=uid(number))
    entities[uid(430)] = entity("Courier visor", (0,0.02,0.215), (0.32,0.1,0.03), (0.02,0.22,0.28), parent=uid(401))

    def track(joint, angles, duration):
        return dict(joint=joint,property="rotation",keys=[dict(tick=round(i*duration/(len(angles)-1)),value=rotate_x(angle)) for i,angle in enumerate(angles)])

    clips = {
        "idle": dict(duration_ticks=90,looped=True,tracks=[track("torso",[0,0.025,0],90)],markers=[]),
        "run": dict(duration_ticks=28,looped=True,tracks=[track(name,[angle,-angle,angle],28) for name,angle in [("left_leg",0.65),("right_leg",-0.65),("left_arm",-0.55),("right_arm",0.55)]],markers=[dict(tick=0,name="left_step"),dict(tick=14,name="right_step")]),
        "jump": dict(duration_ticks=30,looped=False,tracks=[track("left_leg",[-0.4,-0.65],30),track("right_leg",[0.2,0.4],30),track("left_arm",[-1.2,-0.7],30),track("right_arm",[-1.2,-0.7],30)],markers=[]),
        "pulse": dict(duration_ticks=12,looped=False,tracks=[track("left_arm",[-1.8,-1.4],12),track("right_arm",[-1.8,-1.4],12),track("torso",[-0.12,0],12)],markers=[dict(tick=1,name="pulse")]),
    }
    entities[uid(2)]["components"]["engine.rig@1"] = dict(clips=clips,autoplay="idle")
    bindings = []
    for code,action,value in [("KeyW","move_z",-1),("KeyS","move_z",1),("KeyA","move_x",-1),("KeyD","move_x",1),
        ("ArrowUp","move_z",-1),("ArrowDown","move_z",1),("ArrowLeft","move_x",-1),("ArrowRight","move_x",1),
        ("KeyQ","orbit",-1),("KeyE","orbit",1),("Space","jump",1),("ShiftLeft","sprint",1),("KeyF","attack",1),("KeyR","restart",1),("KeyC","interact",1)]:
        bindings.append(dict(kind="keyboard",code=code,action=action,value=value))
    for axis,action in [(0,"move_x"),(1,"move_z"),(2,"orbit")]:
        bindings.append(dict(kind="gamepad_axis",gamepad=0,axis=axis,action=action,deadzone=0.15,scale=1))
    for button,action in [(0,"jump"),(2,"attack"),(3,"interact"),(5,"sprint")]:
        bindings.append(dict(kind="gamepad_button",gamepad=0,button=button,action=action))
    entities[uid(5)] = dict(label="Keyboard and gamepad controls",parent=None,components={"engine.input_map@1":dict(bindings=bindings)})

    def ui(n,label,rect,text="",field=None,anchor="top_left",font=14,background=(0,0,0,0),action=None):
        entities[uid(600+n)] = dict(label=label,parent=None,components={"engine.ui@1":dict(
            kind="button" if action else "text",text=text,rect=rect,anchor=anchor,font_size=font,
            color=[0.88,0.97,0.98,1],background=list(background),visible=True,z_index=n,fit_viewport=True,action=action,
            binding=dict(resource="signal.state@1",pointer="/"+field,format="{value}") if field else None)})
    ui(0,"Title",[20,18,340,32],"SIGNAL / RUN",font=25,background=(0.025,0.06,0.09,0.85))
    ui(1,"Mission counters",[20,54,390,26],field="objective",font=13)
    ui(2,"Integrity and energy",[20,84,390,26],field="vitals",font=13)
    ui(3,"Mission status",[20,64,640,44],field="status",anchor="bottom_left",background=(0.025,0.06,0.09,0.92))
    ui(4,"Controls",[20,32,720,24],"WASD move  ·  SPACE jump  ·  SHIFT sprint  ·  F pulse  ·  C relay  ·  Q/E orbit",anchor="bottom_left",font=12)
    ui(5,"Restart",[20,18,90,32],"Restart / R",anchor="top_right",background=(0.15,0.2,0.27,0.9),action="restart",font=12)
    # view.rs shows this once the mission is won or lost. The center is the one
    # gap between the HUD panels on desktop and on phones in either orientation.
    ui(10,"Mission outcome",[0,8,640,60],field="status",anchor="center",font=24,background=(0.02,0.05,0.08,0.94))
    entities[uid(610)]["components"]["engine.ui@1"].update(visible=False,z_index=1001)
    entities[uid(610)]["components"]["engine.ui_text@1"] = dict(align="center",vertical_align="center",wrap="word",max_lines=2,line_height=1.2)
    return compose(dict(schema_version=1,id=scene_id,label="Signal Run · restore the relay district",entities=entities), "signal")


def main():
    (ROOT / "content").mkdir(exist_ok=True)
    status = json.loads((ROOT / ".engine/build-status.json").read_text())
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(Path(status["native"]), ROOT, Path(status["web"]), stderr)
        try:
            client.rpc("initialize", {"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"signal-author","version":"1"}})
            client.send({"jsonrpc":"2.0","method":"notifications/initialized"})
            schema = client.tool("engine_schema")
            observed = client.tool("engine_inspect", {"path":"scenes/main.scene.json"})
            sound = client.tool("engine_asset_import", {"path":make_sound()})["asset_id"]
            ramp = client.tool("engine_asset_import", {"path":make_ramp()})["asset_id"]
            scene = make_scene(observed["document_id"], sound, ramp)
            install_effects(scene)
            character_report = install_character(client, scene)
            request = dict(protocol_version="1.0",request_id=str(uuid.uuid4()),method="project.apply",params=dict(
                documents={observed["document_id"]:observed["document_revision"]},validation_catalog=schema["validation_catalog"],
                operations=[dict(op="scene.replace",document_id=observed["document_id"],value=scene)]))
            # Keep the exact request before transmission so an uncertain outcome can
            # be retried verbatim. No conflict path silently swaps revision guards.
            pending = ROOT / ".engine/signal-author-request.json"
            pending.write_text(json.dumps(request,indent=2)+"\n")
            receipt = client.tool("engine_apply", {"path":"scenes/main.scene.json","request":request})
            print(json.dumps(dict(entities=len(scene["entities"]),character=character_report,receipt=receipt)))
        finally:
            client.close()


if __name__ == "__main__":
    main()
