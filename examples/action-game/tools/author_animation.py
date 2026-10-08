#!/usr/bin/env python3
"""Migrate the existing campaign actor through one guarded public transaction.

Only animation components/clips change. All consumed scenes, including the world
root, are revision guarded; conflicts require a new deliberate read and decision.
"""
import hashlib
import json
import tempfile
import uuid

from animation_content import install_controller
from author_scene import ROOT, SDK, workflow

PATHS = ["scenes/main.scene.json", "scenes/hub.scene.json", "scenes/relay-yard.scene.json"]


def main():
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(SDK / "target/debug/engine", ROOT, SDK / "web", stderr)
        try:
            client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                      "clientInfo": {"name": "signal-animation-author", "version": "1"}})
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            schema = client.tool("engine_schema")
            read_set, writes = {}, {}
            for path in PATHS:
                observed = client.tool("engine_inspect", {"path": path})
                source = (ROOT / path).read_bytes()
                if hashlib.sha256(source).hexdigest() != observed["document_revision"]:
                    raise RuntimeError(f"{path} changed after inspection; no request submitted")
                scene = json.loads(source)
                install_controller(scene["entities"])
                read_set[path] = {"document_id": observed["document_id"],
                                  "revision": observed["document_revision"]}
                writes[path] = scene
            request = {"operation": "apply", "request_id": str(uuid.uuid4()),
                       "validation_catalog": schema["validation_catalog"],
                       "read_set": read_set, "writes": writes,
                       "world_roots": ["scenes/hub.scene.json"]}
            # Retain the exact request before transmission for uncertain outcomes.
            pending = ROOT / ".engine" / f"animation-transaction-{request['request_id']}.json"
            pending.write_text(json.dumps(request, indent=2) + "\n")
            print(json.dumps(client.tool("engine_transact", {"request": request}), indent=2))
        finally:
            client.close()


if __name__ == "__main__":
    main()
