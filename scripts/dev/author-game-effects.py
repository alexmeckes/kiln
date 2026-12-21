#!/usr/bin/env python3
"""Install game-owned emitter presets through guarded public transactions.

Requires current native/Wasm project factories containing the particle schema.
All consumed campaign members retain their original observed revision guards.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import uuid

SDK = Path(__file__).resolve().parents[2]


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


def author(name):
    project = SDK / "examples" / name
    content = module(f"{name}_effects", project / "tools/effects_content.py")
    workflow = module("workflow", SDK / "scripts/verify/check-agent-workflow.py")
    paths = ["scenes/main.scene.json"]
    world_roots = []
    if name == "action-game":
        paths += ["scenes/hub.scene.json", "scenes/relay-yard.scene.json"]
        world_roots = ["scenes/hub.scene.json"]
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(SDK / "target/debug/engine", project, SDK / "web", stderr)
        try:
            client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                      "clientInfo": {"name": "game-effects-author", "version": "1"}})
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            schema = client.tool("engine_schema")
            read_set, writes = {}, {}
            for path in paths:
                observed = client.tool("engine_inspect", {"path": path})
                source = (project / path).read_bytes()
                if hashlib.sha256(source).hexdigest() != observed["document_revision"]:
                    raise RuntimeError(f"{path} changed after inspection; no request submitted")
                scene = json.loads(source)
                content.install_effects(scene)
                read_set[path] = {"document_id": observed["document_id"],
                                  "revision": observed["document_revision"]}
                writes[path] = scene
            request = {"operation": "apply", "request_id": str(uuid.uuid4()),
                       "validation_catalog": schema["validation_catalog"],
                       "read_set": read_set, "writes": writes, "world_roots": world_roots}
            pending = project / ".engine" / f"effects-transaction-{request['request_id']}.json"
            pending.write_text(json.dumps(request, indent=2) + "\n")
            receipt = client.tool("engine_transact", {"request": request})
            return {"project": name, "request": str(pending), "receipt": receipt}
        finally:
            client.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", choices=["action-game", "tactics-game", "all"], default="all")
    options = parser.parse_args()
    projects = ["action-game", "tactics-game"] if options.project == "all" else [options.project]
    print(json.dumps([author(name) for name in projects], indent=2))
