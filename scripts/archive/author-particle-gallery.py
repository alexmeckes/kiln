#!/usr/bin/env python3
"""Author reproducible particle galleries through guarded public project operations.

The four-frame radial atlas is generated from code; there is no external artwork.
"""
import importlib.util
import json
from pathlib import Path
import struct
import tempfile
import uuid
import zlib

ROOT = Path(__file__).resolve().parents[1]
ENGINE = ROOT / "target/debug/engine"


def atlas():
    size = 32
    raw = bytearray()
    for y in range(size):
        raw.append(0)
        for frame in range(4):
            for x in range(size):
                radius = (((x + .5) / size * 2 - 1) ** 2 + ((y + .5) / size * 2 - 1) ** 2) ** .5
                width = .9 - frame * .12
                alpha = round(max(0, min(1, (width - radius) * 6)) * 255)
                raw.extend((255, 255, 255, alpha))
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size * 4, size, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


def entity(label, position, components=None, scale=None):
    return {"label": label, "parent": None, "components": {
        "engine.transform3d@1": {"translation": position, "rotation": [0, 0, 0, 1], "scale": scale or [1, 1, 1]},
        **(components or {}),
    }}


def identity(number):
    return f"99000000-0000-4000-8000-{number:012}"


def scene(plane, texture):
    entities = {}
    colors = [[1, .18, .025, 1], [.02, .55, 1, .85], [.65, .3, 1, .65]]
    for index, color in enumerate(colors):
        source = {
            "capacity": 512, "seed": 111 + index, "autoplay": True, "space": "world",
            "dimension": "xy" if plane else "billboard", "rate_per_second": 75,
            "burst": 12, "lifetime_ticks": [45, 100],
            "position_min": [-.22, 0, 0], "position_max": [.22, .1, 0],
            "velocity_min": [-.5, 1.5, 0 if plane else -.4],
            "velocity_max": [.5, 3, 0 if plane else .4], "acceleration": [0, -.8, 0],
            "size": [{"time": 0, "value": .14}, {"time": .35, "value": .32}, {"time": 1, "value": .02}],
            "color": [{"time": 0, "value": color}, {"time": .65, "value": color}, {"time": 1, "value": [*color[:3], 0]}],
            "rotation": [-3, 3], "angular_velocity": [-1, 1],
            "texture": {"asset": texture, "columns": 4, "rows": 1, "frame_ticks": 8, "looped": True},
            "blend": "alpha" if index == 2 else "additive", "layer": 10,
        }
        entities[identity(index+1)] = entity(["Ember fountain", "Arc sparks", "Violet mist"][index], [(index-1)*3, 0, 0], {"engine.particle_emitter@1": source})
        if not plane:
            entities[identity(index+11)] = entity("Emitter plinth", [(index-1)*3, -.25, 0], {"engine.shape@1": {"kind": "box", "color": [.07, .1, .14]}}, [1.3, .5, 1.3])
    if plane:
        entities[identity(30)] = entity("Gallery camera", [0, 1.5, 0], {"engine.camera2d@1": {"height": 7}})
    else:
        entities[identity(30)] = entity("Gallery focus", [0, 1.3, 0])
        entities[identity(31)] = entity("Gallery camera", [0, 0, 0], {"engine.follow_camera@1": {"target": identity(30), "distance": 13, "yaw": .35, "pitch": .32, "follow_factor": 1, "offset": [0,0,0], "fov_y": .8}})
        entities[identity(32)] = entity("Gallery floor", [0,-.56,0], {"engine.shape@1":{"kind":"box","color":[.04,.06,.09]}}, [13,.1,8])
    return {"schema_version": 1, "id": identity(101 if plane else 100), "label": "Particle gallery " + ("2D" if plane else "3D"), "entities": entities}


def main():
    spec = importlib.util.spec_from_file_location("workflow", ROOT / "scripts/check-agent-workflow.py")
    workflow = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(workflow)
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(ENGINE, ROOT, ROOT / "web", stderr)
        try:
            client.rpc("initialize", {"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"particle-gallery","version":"1"}})
            client.send({"jsonrpc":"2.0","method":"notifications/initialized"})
            image = ROOT / "test-assets" / "particles" / "atlas.png"
            image.parent.mkdir(parents=True, exist_ok=True)
            image.write_bytes(atlas())
            imported = client.tool("engine_asset_import", {"path":str(image.relative_to(ROOT))})
            receipts = []
            for plane in [False, True]:
                path = f"examples/particles{'2d' if plane else '3d'}.scene.json"
                if not (ROOT / path).exists():
                    client.tool("engine_scene_create", {"path":path,"template":"empty"})
                observed = client.tool("engine_inspect", {"path":path})
                candidate = scene(plane, imported["asset_id"])
                candidate["id"] = observed["document_id"]
                request = {"protocol_version":"1.0", "request_id":str(uuid.uuid4()), "method":"project.apply", "params":{
                    "documents":{observed["document_id"]:observed["document_revision"]},
                    "validation_catalog":observed["validation_catalog"],
                    "operations":[{"op":"scene.replace","document_id":observed["document_id"],"value":candidate}],
                }}
                file = ROOT / ".engine" / f"particle-gallery-{request['request_id']}.json"
                file.write_text(json.dumps(request, indent=2) + "\n")
                receipts.append(client.tool("engine_apply", {"path":path,"request":request}))
            print(json.dumps({"asset":imported,"receipts":receipts},indent=2))
        finally:
            client.close()

if __name__ == "__main__":
    main()
