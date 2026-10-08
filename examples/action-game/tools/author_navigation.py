#!/usr/bin/env python3
"""Prepare and publish navigation through public guarded project operations.

The complete campaign read set stays guarded even though the separate navigation
course is deliberately not a world member. Preparation never writes scenes.
"""
import hashlib
import json
import tempfile
import uuid

from author_scene import ROOT, SDK, workflow
from navigation_content import demo_scene, install_navigation, recipe_for_scene

PATHS = {"scenes/main.scene.json": "main", "scenes/hub.scene.json": "hub",
         "scenes/relay-yard.scene.json": "relay-yard", "scenes/navigation.scene.json": "navigation"}


def main():
    request_id = str(uuid.uuid4())
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(SDK / "target/debug/engine", ROOT, SDK / "web", stderr)
        try:
            client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                      "clientInfo": {"name": "signal-navigation-author", "version": "1"}})
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            if not (ROOT / "scenes/navigation.scene.json").exists():
                client.tool("engine_scene_create", {"path": "scenes/navigation.scene.json", "template": "empty"})
            schema = client.tool("engine_schema")
            read_set, writes, preparations = {}, {}, {}
            for path, kind in PATHS.items():
                observed = client.tool("engine_inspect", {"path": path})
                source = (ROOT / path).read_bytes()
                if hashlib.sha256(source).hexdigest() != observed["document_revision"]:
                    raise RuntimeError(f"{path} changed after inspection; no transaction submitted")
                scene = demo_scene(observed["document_id"]) if kind == "navigation" else json.loads(source)
                recipe = recipe_for_scene(scene, kind)
                prepared = client.tool("engine_navigation", {"request": {
                    "action": "prepare", "scene": path, "recipe": recipe,
                }})
                if (prepared["document_id"] != observed["document_id"]
                        or prepared["document_revision"] != observed["document_revision"]
                        or prepared["validation_catalog"] != schema["validation_catalog"]):
                    raise RuntimeError(f"{path} changed during preparation; original guards retained")
                install_navigation(scene, prepared["candidate_component"]["engine.navigation_mesh@1"], kind)
                read_set[path] = {"document_id": observed["document_id"], "revision": observed["document_revision"]}
                writes[path] = scene
                preparations[path] = {"recipe": recipe, "result": prepared}
            request = {"operation": "apply", "request_id": request_id,
                       "validation_catalog": schema["validation_catalog"],
                       "read_set": read_set, "writes": writes,
                       "world_roots": ["scenes/hub.scene.json"]}
            evidence = ROOT / ".engine" / f"navigation-preparations-{request_id}.json"
            evidence.write_text(json.dumps(preparations, indent=2) + "\n")
            pending = ROOT / ".engine" / f"navigation-transaction-{request_id}.json"
            pending.write_text(json.dumps(request, indent=2) + "\n")
            receipt = client.tool("engine_transact", {"request": request})
            print(json.dumps({"receipt": receipt, "preparations": str(evidence),
                              "request": str(pending)}, indent=2))
        finally:
            client.close()


if __name__ == "__main__":
    main()
