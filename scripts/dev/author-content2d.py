#!/usr/bin/env python3
"""Import original atlases and author the 2D course/unit templates publicly.

Build Engine Lab and Lumen Tactics first. Each publication uses the original
observed source/catalog; uncertain requests remain on disk for exact retries.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import uuid
from content2d_assets import animation, atlas_png, uv, COLUMNS, ROWS

SDK = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("workflow", SDK / "scripts/verify/check-agent-workflow.py")
workflow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workflow)


def uid(number):
    return f"89000000-0000-4000-8000-{number:012d}"


def entity(label, position=(0, 0, 0), scale=(1, 1, 1), **components):
    return dict(label=label, parent=None, components={
        "engine.transform3d@1": dict(translation=list(position), scale=list(scale), rotation=[0, 0, 0, 1]),
        **components})


def sprite(texture, frame, size=(1, 1), layer=0):
    return dict(texture=texture, uv_rect=uv(frame), size=list(size), layer=layer)


def course_scene(texture):
    entities = {uid(1): entity("Courier terrain · named tiles and collision", (-16, 7, 0)),
        uid(2): entity("Courier · arrows / Space", (-13, -1.05, .1), (.7, 1.3, 1), **{
            "engine.sprite@1": sprite(texture, 8, (1.6, 1.15), 10),
            "engine.sprite_animation@1": animation(8, hero=True),
            "engine.rigid_body2d@1": dict(kind="kinematic", lock_rotation=True),
            "engine.collider2d@1": dict(shape="capsule"),
            "engine.character_controller2d@1": dict(max_speed=6, jump_speed=9, gravity=24),
            "engine.character_motor2d@1": {}, "lab.courier@1": dict(spawn=[-13, -1.05]),
        }),
        uid(3): entity("Course camera", (0, 1.5, 0), **{
            "engine.camera2d@1": dict(height=12, minimum_width=34, viewport_insets=[100, 24, 50, 24]),
            "engine.input_map@1": dict(bindings=[dict(kind="keyboard", code=key, action=action, value=value)
                for key, action, value in [("ArrowLeft", "lab.move", -1), ("KeyA", "lab.move", -1),
                    ("ArrowRight", "lab.move", 1), ("KeyD", "lab.move", 1), ("Space", "lab.jump", 1),
                    ("KeyR", "lab.restart_course", 1)]]),
        }),
    }
    for number, position in [(10, (-9, -1.1, .1)), (11, (-3.5, 0, .1)), (12, (8, -1.1, .1))]:
        entities[uid(number)] = entity("Energy cell", position, **{
            "engine.sprite@1": sprite(texture, 5, (.6, .8), 5),
            "engine.presentation@1": dict(active=True, role="object"), "lab.course_item@1": dict(kind="pickup", radius=.8),
        })
    entities[uid(20)] = entity("Red spikes · jump across", (3, -1.6, .05), **{
        "engine.sprite@1": sprite(texture, 4, (1.2, .8), 5),
        "engine.presentation@1": dict(active=True, role="object"), "lab.course_item@1": dict(kind="hazard", radius=.75),
    })
    entities[uid(21)] = entity("Delivery gate", (12.5, -1, .05), **{
        "engine.sprite@1": sprite(texture, 6, (1.4, 2), 5),
        "engine.presentation@1": dict(active=True, role="object"), "lab.course_item@1": dict(kind="exit", radius=1),
    })
    for number, text, y, size, color, binding in [
        (30, "COURIER / 2D CONTENT LAB", 18, 25, [.74, .96, .91, 1], None),
        (31, "Arrows or A/D move · Space jumps · R restarts", 54, 16, [.64, .74, .83, 1], None),
        (32, "Collect three energy cells, jump the spikes, reach the gate", 16, 16, [1, .83, .45, 1],
         dict(resource="lab.course_state@1", pointer="/message", format="{value}")),
    ]:
        ui = dict(kind="text", text=text, rect=[24, y, 950, 30], font_size=size, color=color,
                  anchor="bottom_left" if number == 32 else "top_left", fit_viewport=True)
        if binding:
            ui["binding"] = binding
        entities[uid(number)] = entity(text, **{"engine.ui@1": ui})
    return dict(schema_version=1, id=uid(900), label="08 · Courier sprite and tileset course", entities=entities)


def course_map(texture):
    return dict(tileset=dict(texture=texture, atlas_columns=COLUMNS, atlas_rows=ROWS,
        tiles={"ground": dict(frame=0, solid=True, tags=["ground"]),
               "wall": dict(frame=1, solid=True, tags=["wall"]),
               "platform": dict(frame=2, solid=True, tags=["ground", "platform"]),
               "lamp": dict(frame=7, solid=False, tags=["decoration"])}),
        size=[32, 10], cell_size=[1, 1], cells=[None] * 320,
        stamps={"low_platform": dict(size=[4, 2], cells=["platform"] * 4 + ["wall"] * 4)},
        layer=0)


def publish(client, project, path, scene, schema):
    if (project / path).exists():
        observed = client.tool("engine_inspect", {"path": path})
        read_set = {path: dict(document_id=observed["document_id"], revision=observed["document_revision"])}
    else:
        read_set = {path: dict(document_id=scene["id"], revision=None)}
    request = dict(operation="apply", request_id=str(uuid.uuid4()),
                   validation_catalog=schema["validation_catalog"], read_set=read_set,
                   writes={path: scene}, world_roots=[])
    pending = project / ".engine" / f"content2d-{request['request_id']}.json"
    pending.write_text(json.dumps(request, indent=2) + "\n")
    return client.tool("engine_transact", {"request": request})


def author(name):
    project = SDK / "examples" / name
    source = project / "content" / "content2d-atlas.png"
    source.parent.mkdir(parents=True, exist_ok=True)
    source.write_bytes(atlas_png())
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(SDK / "target/debug/engine", project, SDK / "web", stderr)
        try:
            client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                       "clientInfo": {"name": "content2d-author", "version": "1"}})
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            texture = client.tool("engine_asset_import", {"path": str(source.relative_to(project))})["asset_id"]
            schema = client.tool("engine_schema")
            if name == "engine-lab":
                path = "scenes/sprites.scene.json"
                # Initial empty anchor is a valid scene. The public preparation
                # operation, rather than Python, generates every map projection.
                created = publish(client, project, path, course_scene(texture), schema)
                observed = client.tool("engine_inspect", {"path": path})
                prepared = client.tool("engine_tiles", {"request": dict(action="prepare", scene=path, map=uid(1),
                    document_revision=observed["document_revision"], validation_catalog=schema["validation_catalog"],
                    candidate=course_map(texture), edits=[
                        dict(op="rectangle", origin=[0, 9], size=[32, 1], tile="ground"),
                        dict(op="rectangle", origin=[0, 0], size=[1, 9], tile="wall"),
                        dict(op="rectangle", origin=[31, 0], size=[1, 9], tile="wall"),
                        dict(op="stamp", origin=[11, 8], stamp="low_platform"),
                        dict(op="paint", cell=[7, 8], tile="lamp"),
                        dict(op="paint", cell=[24, 8], tile="lamp"),
                    ])})
                request = dict(protocol_version="1.0", request_id=str(uuid.uuid4()), method="project.apply", params=dict(
                    documents={prepared["document_id"]:prepared["document_revision"]},
                    validation_catalog=prepared["validation_catalog"], operations=prepared["operations"]))
                (project / ".engine" / f"content2d-map-{request['request_id']}.json").write_text(json.dumps(request, indent=2) + "\n")
                receipt = client.tool("engine_apply", {"path": path, "request": request})
                return dict(project=name, texture=texture, creation=created, map=receipt)
            path = "scenes/main.scene.json"
            observed = client.tool("engine_inspect", {"path": path})
            source_bytes = (project / path).read_bytes()
            if hashlib.sha256(source_bytes).hexdigest() != observed["document_revision"]:
                raise RuntimeError("Scene changed after inspection")
            scene = json.loads(source_bytes)
            for role in range(4):
                id_ = f"20000000-0000-4000-8000-{970 + role:012d}"
                scene["entities"][id_] = entity(f"Unit animation template {role}", **{
                    "engine.sprite@1": sprite(texture, 16 + role * 8, (.98, 1.06), 10),
                    "engine.sprite_animation@1": animation(16 + role * 8),
                    "engine.presentation@1": dict(active=False, role="template"),
                })
            # Pin the observation consumed above; never reacquire a newer guard.
            request = dict(operation="apply", request_id=str(uuid.uuid4()), validation_catalog=schema["validation_catalog"],
                read_set={path:dict(document_id=observed["document_id"], revision=observed["document_revision"])},
                writes={path:scene}, world_roots=[])
            (project / ".engine" / f"content2d-{request['request_id']}.json").write_text(json.dumps(request, indent=2) + "\n")
            return dict(project=name, texture=texture, receipt=client.tool("engine_transact", {"request":request}))
        finally:
            client.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", choices=["engine-lab", "tactics-game", "all"], default="all")
    options = parser.parse_args()
    projects = ["engine-lab", "tactics-game"] if options.project == "all" else [options.project]
    print(json.dumps([author(name) for name in projects], indent=2))
