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
from terrain_assets import COLUMNS, ROWS, atlas_png, definitions

SDK = Path(__file__).resolve().parents[2]
PROJECT = SDK / "examples/engine-lab"
SOURCE_SCENE_PATH = "scenes/sprites.scene.json"
DESTINATION_SCENE_PATH = "scenes/terrain.scene.json"
MAP_ENTITY_ID = "89000000-0000-4000-8000-000000000001"
SCENE_ID = "8b000000-0000-4000-8000-000000000999"


def course_edits():
    """Semantic brushes only; Rust derives all terrain frames and collision."""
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


def candidate_map(texture):
    """The complete authored map before applying the course's brushes."""
    return {
        "tileset": {
            "texture": texture,
            "atlas_columns": COLUMNS,
            "atlas_rows": ROWS,
            "tiles": definitions(),
        },
        "size": [32, 12],
        "cell_size": [1, 1],
        "cells": [None] * 384,
        "layer": 0,
        "stamps": {"ledge": {"size": [4, 2], "cells": ["earth"] * 8}},
    }


def course_scene(prepared_scene):
    """Retain the prepared map and game rules; frame the new authored scene."""
    scene = copy.deepcopy(prepared_scene)
    scene.update(id=SCENE_ID, label="13 · Terrain courier / connected edges and corners")
    scene["entities"][MAP_ENTITY_ID]["label"] = "Terrain / semantic source and derived collision"
    for entity in scene["entities"].values():
        ui = entity["components"].get("engine.ui@1")
        if ui and "COURIER /" in ui.get("text", ""):
            ui["text"] = "TERRAIN / COURIER LAB"
        camera = entity["components"].get("engine.camera2d@1")
        if camera:
            camera.update(height=16, minimum_width=35, viewport_insets=[100, 0, 65, 0])
            entity["components"]["engine.transform3d@1"]["translation"] = [0, 1, 0]
    return scene


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def import_atlas(invoke, scratch, publish):
    """Import public source bytes; keep draft runs from replacing source artwork."""
    atlas = atlas_png()
    (scratch / "terrain-atlas.png").write_bytes(atlas)
    if publish:
        source = PROJECT / "content/terrain-atlas.png"
        source.parent.mkdir(parents=True, exist_ok=True)
        source.write_bytes(atlas)
        return invoke("engine_asset_import", {
            "path": str(source.relative_to(PROJECT)),
        })["asset_id"]

    # Public imports reject hidden paths, including .engine/scratch. Stage a
    # project-confined source only for the import, then remove it even on failure.
    with tempfile.TemporaryDirectory(prefix="terrain-import-", dir=PROJECT) as staging:
        source = Path(staging) / "terrain-atlas.png"
        source.write_bytes(atlas)
        return invoke("engine_asset_import", {
            "path": str(source.relative_to(PROJECT)),
        })["asset_id"]


def create_mcp_client(stderr):
    """Reuse the checked public MCP client, without running its acceptance suite."""
    spec = importlib.util.spec_from_file_location(
        "workflow", SDK / "scripts/verify/check-agent-workflow.py"
    )
    workflow = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(workflow)
    return workflow.Client(SDK / "target/debug/engine", PROJECT, SDK / "web", stderr)


class RecordedOperations:
    """Retain exact requests and received envelopes, including tool failures."""

    def __init__(self, client, directory):
        self.client = client
        self.directory = directory
        self.sequence = 0

    def invoke(self, tool, arguments):
        self.sequence += 1
        prefix = self.directory / f"{self.sequence:02}-{tool}"
        write_json(prefix.with_suffix(".request.json"), arguments)
        transport = self.client.rpc("tools/call", {"name": tool, "arguments": arguments})
        write_json(prefix.with_suffix(".transport.json"), transport)
        envelope = transport["structuredContent"]
        if transport.get("isError") or not envelope.get("ok"):
            raise RuntimeError(
                f"Public operation failed; original request/response retained at {prefix}"
            )
        response = envelope["result"]
        write_json(prefix.with_suffix(".response.json"), response)
        return response


def publication_request(scene, guards, observation):
    """Pin the complete consumed read set, including destination absence."""
    read_set = copy.deepcopy(guards["read_set"])
    if DESTINATION_SCENE_PATH in read_set and read_set[DESTINATION_SCENE_PATH]["document_id"] != SCENE_ID:
        raise RuntimeError("Destination belongs to another document")
    read_set.setdefault(DESTINATION_SCENE_PATH, {"document_id": SCENE_ID, "revision": None})
    return {
        "operation": "apply_content",
        "request_id": str(uuid.uuid4()),
        "validation_catalog": guards["validation_catalog"],
        "query_observation": observation,
        "read_set": read_set,
        "writes": {DESTINATION_SCENE_PATH: scene},
        "world_roots": guards["world_roots"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--publish", action="store_true")
    parser.add_argument("--replace", action="store_true")
    options = parser.parse_args()
    if options.publish and (PROJECT / DESTINATION_SCENE_PATH).exists() and not options.replace:
        raise RuntimeError("Destination exists; review it before explicitly using --replace")
    scratch = PROJECT / ".engine/scratch/terrain-course" / str(uuid.uuid4())
    scratch.mkdir(parents=True)
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = create_mcp_client(stderr)
        invoke = RecordedOperations(client, scratch).invoke
        try:
            client.rpc("initialize", {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "terrain-course", "version": "1"},
            })
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            texture = import_atlas(invoke, scratch, options.publish)
            observation = invoke("engine_query", {
                "request": {"operation": "entities", "limit": 1},
            })["observation"]
            guards = invoke("engine_query", {
                "request": {"operation": "guards", "observation": observation},
            })
            # The earlier filesystem check is only a convenience. This observed
            # destination check also covers a scene created before the query.
            if DESTINATION_SCENE_PATH in guards["read_set"] and not options.replace:
                raise RuntimeError("Observed destination exists; explicit --replace is required")
            inspected = invoke("engine_tiles", {
                "request": {"action": "inspect", "scene": SOURCE_SCENE_PATH, "map": MAP_ENTITY_ID},
            })
            if guards["read_set"][SOURCE_SCENE_PATH]["revision"] != inspected["document_revision"]:
                raise RuntimeError("Source changed after query; original observations retained, no publication")
            prepared = invoke("engine_tiles", {"request": {
                "action": "prepare",
                "scene": SOURCE_SCENE_PATH,
                "map": MAP_ENTITY_ID,
                "candidate": candidate_map(texture),
                "edits": course_edits(),
                "document_revision": inspected["document_revision"],
                "validation_catalog": guards["validation_catalog"],
            }})
            scene = course_scene(prepared["preview"]["scene"])
            write_json(scratch / "draft.scene.json", scene)
            request = publication_request(scene, guards, observation)
            write_json(scratch / "publication.request.json", request)
            receipt = invoke("engine_transact", {"request": request}) if options.publish else None
            print(json.dumps({
                "published": options.publish,
                "evidence": str(scratch),
                "texture": texture,
                "map_summary": prepared["summary"],
                "receipt": receipt,
            }))
        finally:
            client.close()
            stderr.seek(0)
            (scratch / "mcp.stderr.txt").write_text(stderr.read())


if __name__ == "__main__":
    main()
