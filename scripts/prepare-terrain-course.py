#!/usr/bin/env python3
"""Prepare a terrain variant of the courier course through public operations.

Requires a current Engine Lab build. Preparation/import receipts and the exact
transaction are retained under .engine/scratch. Only --publish writes a scene;
--replace explicitly regenerates an existing destination. Original read guards
are never refreshed to make a rejected publication succeed.
"""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import tempfile
import uuid
from terrain_assets import atlas_png, definitions, COLUMNS, ROWS

SDK = Path(__file__).resolve().parents[1]
PROJECT = SDK / "examples/engine-lab"
SOURCE = "scenes/sprites.scene.json"
DESTINATION = "scenes/terrain.scene.json"
MAP = "89000000-0000-4000-8000-000000000001"
SCENE_ID = "8b000000-0000-4000-8000-000000000999"


def edits():
    return [
        dict(op="rectangle", origin=[0, 9], size=[32, 3], tile="earth"),
        dict(op="rectangle", origin=[18, 9], size=[13, 3], tile="moss"),
        dict(op="rectangle", origin=[0, 0], size=[1, 9], tile="earth"),
        dict(op="rectangle", origin=[31, 0], size=[1, 9], tile="moss"),
        dict(op="stamp", origin=[11, 8], stamp="ledge"),
        dict(op="paint", cell=[7, 8], tile="lamp"),
        dict(op="paint", cell=[24, 8], tile="lamp"),
        dict(op="paint", cell=[4, 10], tile="stone"),
        dict(op="rectangle", origin=[5, 3], size=[6, 1], tile="conduit"),
        dict(op="rectangle", origin=[8, 2], size=[1, 4], tile="conduit"),
        dict(op="rectangle", origin=[19, 2], size=[7, 1], tile="conduit"),
        dict(op="rectangle", origin=[19, 3], size=[1, 3], tile="conduit"),
        dict(op="rectangle", origin=[20, 5], size=[6, 1], tile="conduit"),
        dict(op="rectangle", origin=[25, 3], size=[1, 2], tile="conduit"),
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--publish", action="store_true")
    parser.add_argument("--replace", action="store_true")
    options = parser.parse_args()
    if options.publish and (PROJECT / DESTINATION).exists() and not options.replace:
        raise RuntimeError("Destination exists; review it before explicitly using --replace")
    scratch = PROJECT / ".engine/scratch/terrain-course" / str(uuid.uuid4())
    scratch.mkdir(parents=True)
    source = PROJECT / "content/terrain-atlas.png" if options.publish else scratch / "terrain-atlas.png"
    source.parent.mkdir(parents=True, exist_ok=True)
    source.write_bytes(atlas_png())
    spec = importlib.util.spec_from_file_location("workflow", SDK / "scripts/check-agent-workflow.py")
    workflow = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(workflow)
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(SDK / "target/debug/engine", PROJECT, SDK / "web", stderr)
        sequence = 0

        def invoke(tool, args=None):
            nonlocal sequence
            sequence += 1
            prefix = scratch / f"{sequence:02}-{tool}"
            prefix.with_suffix(".request.json").write_text(json.dumps(args or {}, indent=2) + "\n")
            transport = client.rpc("tools/call", {"name": tool, "arguments": args or {}})
            prefix.with_suffix(".transport.json").write_text(json.dumps(transport, indent=2) + "\n")
            envelope = transport["structuredContent"]
            if transport.get("isError") or not envelope.get("ok"):
                raise RuntimeError(f"Public operation failed; original request/response retained at {prefix}")
            response = envelope["result"]
            prefix.with_suffix(".response.json").write_text(json.dumps(response, indent=2) + "\n")
            return response

        try:
            client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                     "clientInfo": {"name": "terrain-course", "version": "1"}})
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            texture = invoke("engine_asset_import", {"path": str(source.relative_to(PROJECT))})["asset_id"]
            observation = invoke("engine_query", {"request": {"operation": "entities", "limit": 1}})["observation"]
            guards = invoke("engine_query", {"request": {"operation": "guards", "observation": observation}})
            if DESTINATION in guards["read_set"] and not options.replace:
                raise RuntimeError("Observed destination exists; explicit --replace is required")
            inspected = invoke("engine_tiles", {"request": dict(action="inspect", scene=SOURCE, map=MAP)})
            if guards["read_set"][SOURCE]["revision"] != inspected["document_revision"]:
                raise RuntimeError("Source changed after query; original observations retained, no publication")
            candidate = dict(tileset=dict(texture=texture, atlas_columns=COLUMNS, atlas_rows=ROWS,
                                         tiles=definitions()), size=[32, 12], cell_size=[1, 1],
                             cells=[None] * 384, layer=0,
                             stamps={"ledge": dict(size=[4, 2], cells=["earth"] * 8)})
            prepared = invoke("engine_tiles", {"request": dict(
                action="prepare", scene=SOURCE, map=MAP, candidate=candidate, edits=edits(),
                document_revision=inspected["document_revision"], validation_catalog=guards["validation_catalog"])})
            scene = copy.deepcopy(prepared["preview"]["scene"])
            scene.update(id=SCENE_ID, label="13 · Terrain courier / connected edges and corners")
            scene["entities"][MAP]["label"] = "Terrain / semantic source and derived collision"
            for entity in scene["entities"].values():
                ui = entity["components"].get("engine.ui@1")
                if ui and "COURIER /" in ui.get("text", ""):
                    ui["text"] = "TERRAIN / COURIER LAB"
                camera = entity["components"].get("engine.camera2d@1")
                if camera:
                    camera.update(height=16, minimum_width=35, viewport_insets=[100, 0, 65, 0])
                    entity["components"]["engine.transform3d@1"]["translation"] = [0, 1, 0]
            (scratch / "draft.scene.json").write_text(json.dumps(scene, indent=2) + "\n")
            read_set = guards["read_set"]
            if DESTINATION in read_set and read_set[DESTINATION]["document_id"] != SCENE_ID:
                raise RuntimeError("Destination belongs to another document")
            read_set.setdefault(DESTINATION, dict(document_id=SCENE_ID, revision=None))
            request = dict(operation="apply_content", request_id=str(uuid.uuid4()),
                           validation_catalog=guards["validation_catalog"], query_observation=observation,
                           read_set=read_set, writes={DESTINATION: scene}, world_roots=guards["world_roots"])
            (scratch / "publication.request.json").write_text(json.dumps(request, indent=2) + "\n")
            receipt = invoke("engine_transact", {"request": request}) if options.publish else None
            print(json.dumps(dict(published=options.publish, evidence=str(scratch), texture=texture,
                                  map_summary=prepared["summary"], receipt=receipt)))
        finally:
            client.close()
            stderr.seek(0)
            (scratch / "mcp.stderr.txt").write_text(stderr.read())


if __name__ == "__main__":
    main()
