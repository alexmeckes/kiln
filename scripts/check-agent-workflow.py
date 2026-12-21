#!/usr/bin/env python3
"""Exercise engine discovery, authorship, assertions, assets, and export via MCP.

Requires `cargo build -p engine_cli` and a built web/pkg runtime. No third-party
Python packages or network service are needed; all authored files are temporary.
"""
import argparse
import hashlib
import json
from pathlib import Path
import selectors
import shutil
import subprocess
import tempfile
import time


class Client:
    def __init__(self, executable, project, web, stderr):
        self.process = subprocess.Popen(
            [str(executable), "mcp", "--all-tools", "--project", str(project), "--web", str(web)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr,
            text=True, bufsize=1,
        )
        self.next_id = 0

    def send(self, message):
        self.process.stdin.write(json.dumps(message, separators=(",", ":")) + "\n")
        self.process.stdin.flush()

    def rpc(self, method, params=None):
        self.next_id += 1
        self.send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params or {}})
        with selectors.DefaultSelector() as selector:
            selector.register(self.process.stdout, selectors.EVENT_READ)
            assert selector.select(60), f"MCP response timed out: {method}"
        line = self.process.stdout.readline()
        assert line, f"MCP process ended while awaiting {method}"
        response = json.loads(line)
        assert response.get("jsonrpc") == "2.0" and response.get("id") == self.next_id, response
        assert "error" not in response, response
        return response["result"]

    def tool(self, name, arguments=None, error=None):
        response = self.rpc("tools/call", {"name": name, "arguments": arguments or {}})
        envelope = response["structuredContent"]
        assert json.loads(response["content"][0]["text"]) == envelope
        if error:
            assert response["isError"] is True and envelope["ok"] is False, envelope
            assert envelope["error"]["code"] == error, envelope
            return envelope["error"]
        assert response["isError"] is False and envelope["ok"] is True, envelope
        return envelope["result"]

    def close(self):
        self.process.stdin.close()
        try:
            assert self.process.wait(timeout=10) == 0, "MCP did not exit cleanly on EOF"
            assert self.process.stdout.read() == "", "Nonprotocol stdout appeared after EOF"
        finally:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait()


def body(label, translation, scale, kind, shape):
    return {"label": label, "parent": None, "components": {
        "engine.transform3d@1": {"translation": translation, "rotation": [0, 0, 0, 1], "scale": scale},
        "engine.shape@1": {"kind": shape, "color": [0.3, 0.6, 0.8]},
        "engine.rigid_body@1": {"kind": kind, "mass": 1, "restitution": 0, "friction": 0.6, "velocity": [0, 0, 0], "gravity_scale": 1},
        "engine.collider@1": {"shape": shape, "sensor": False},
    }}


def main():
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, default=root / "target/debug/engine")
    parser.add_argument("--web", type=Path, default=root / "web")
    args = parser.parse_args()
    executable, web = args.engine.resolve(), args.web.resolve()
    assert executable.is_file(), "Build engine_cli before running this acceptance check"
    assert (web / "pkg/engine_web_bg.wasm").is_file(), "Build the web runtime first"
    source_asset = next(iter(sorted((root / "assets").glob("*.glb"))), None)
    assert source_asset, "This check requires a repository GLB fixture in assets/"
    checks = []
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="engine-agent-acceptance-") as temporary:
        project = Path(temporary)
        with tempfile.TemporaryFile(mode="w+") as stderr:
            client = Client(executable, project, web, stderr)
            try:
                handshake = client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "engine-agent-acceptance", "version": "1"}})
                assert handshake["protocolVersion"] == "2025-11-25"
                client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
                tools = {tool["name"]: tool for tool in client.rpc("tools/list")["tools"]}
                required = {"kiln_project", "kiln_schema", "kiln_inspect", "kiln_set", "kiln_apply", "kiln_undo", "kiln_scene_create", "kiln_scenario", "kiln_asset_import", "kiln_export"}
                assert required <= tools.keys(), tools.keys()
                schema = client.tool("engine_schema")
                assert len(schema["request_schema"]["properties"]["params"]["properties"]["operations"]["items"]["oneOf"]) == 8
                assert client.tool("engine_project")["scenes"] == []
                checks.append("MCP lifecycle, tool discovery, component and operation schemas")

                path = "scenes/agent.scene.json"
                scene = client.tool("engine_scene_create", {"path": path, "template": "empty"})
                assert scene["scene"]["entities"] == {}
                floor = "10000000-0000-4000-8000-000000000001"
                ball = "10000000-0000-4000-8000-000000000002"
                mesh = "10000000-0000-4000-8000-000000000003"

                def inspect():
                    return client.tool("engine_inspect", {"path": path})

                def request(inspected, request_id, operations):
                    return {"protocol_version": "1.0", "request_id": request_id, "method": "project.apply", "params": {
                        "documents": {inspected["document_id"]: inspected["document_revision"]},
                        "validation_catalog": schema["validation_catalog"],
                        "operations": [{**operation, "document_id": inspected["document_id"]} for operation in operations],
                    }}

                creation = request(scene, "acceptance-create-physics", [
                    {"op": "entity.create", "entity_id": floor, "entity": body("Floor", [0, -0.5, 0], [20, 1, 20], "fixed", "box")},
                    {"op": "entity.create", "entity_id": ball, "entity": body("Ball", [0, 5, 0], [1, 1, 1], "dynamic", "sphere")},
                ])
                receipt = client.tool("engine_apply", {"path": path, "request": creation})
                assert client.tool("engine_apply", {"path": path, "request": creation}) == receipt
                stale = request(scene, "acceptance-stale", [{"op": "entity.rename", "entity_id": ball, "expected": "Ball", "value": "Stale"}])
                client.tool("engine_apply", {"path": path, "request": stale}, error="revision_conflict")
                authored = inspect()
                assert authored["scene"]["entities"][ball]["label"] == "Ball"
                assert "runtime_catalog" in authored
                checks.append("Guarded structural batch, durable receipt deduplication, stale revision rejection")

                position = f"/scene/entities/{ball}/components/engine.transform3d@1/translation/1"
                scenario = {"path": path, "ticks": 240, "seed": 17, "assertions": [
                    {"path": position, "op": "gt", "value": 0.45},
                    {"path": position, "op": "lt", "value": 0.55},
                    {"path": "/tick", "op": "eq", "value": 240},
                    {"path": "/events/0/kind", "op": "eq", "value": "collision.started"},
                    {"path": "/resources/engine.physics.state@1/contacts/0", "op": "exists"},
                ]}
                report = client.tool("engine_scenario", {"request": scenario})
                assert report["passed"] is True, report["assertions"]
                assert client.tool("engine_scenario", {"request": scenario})["state_hash"] == report["state_hash"]
                assert inspect()["document_revision"] == authored["document_revision"], "Scenario mutated authored scene"
                failed = client.tool("engine_scenario", {"request": {"path": path, "ticks": 0, "assertions": [{"path": "/missing", "op": "exists"}]}})
                assert failed["passed"] is False and failed["assertions"][0]["actual_exists"] is False
                fault = client.tool("engine_scenario", {"request": {"path": path, "ticks": 1, "actions": [{"actions": {"not_registered": 1}}], "assertions": [{"path": "/tick", "op": "eq", "value": 1}]}})
                assert fault["passed"] is False and "Unknown input action" in fault["fault"]
                checks.append("Generic physics scenario: settled sphere, contact event/state, deterministic repeat, explicit assertion/action failures")

                rename = request(authored, "acceptance-rename", [{"op": "entity.rename", "entity_id": ball, "expected": "Ball", "value": "Renamed sphere"}])
                rename_receipt = client.tool("engine_apply", {"path": path, "request": rename})
                assert inspect()["scene"]["entities"][ball]["label"] == "Renamed sphere"
                client.tool("engine_undo", {"path": path, "transaction_id": rename_receipt["transaction_id"], "request_id": "acceptance-undo"})
                assert inspect()["document_revision"] == authored["document_revision"]
                checks.append("Rename and guarded undo restore exact authored bytes")

                shutil.copyfile(source_asset, project / "source.glb")
                asset = client.tool("engine_asset_import", {"path": "source.glb"})
                assert asset["asset_id"] == hashlib.sha256(source_asset.read_bytes()).hexdigest()
                assert asset == client.tool("engine_asset_import", {"path": "source.glb"})
                mesh_entity = {"label": "Imported GLB", "parent": None, "components": {"engine.transform3d@1": {"translation": [3, 1, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}, "engine.mesh@1": {"asset": asset["asset_id"]}}}
                client.tool("engine_apply", {"path": path, "request": request(inspect(), "acceptance-mesh", [{"op": "entity.create", "entity_id": mesh, "entity": mesh_entity}])})
                export = client.tool("engine_export", {"path": path, "output": "export"})
                output = project / "export"
                assert (output / "scene.json").read_bytes() == (project / path).read_bytes()
                assert (output / asset["path"]).read_bytes() == source_asset.read_bytes()
                manifest = json.loads((output / "export-manifest.json").read_text())
                assert manifest == export["manifest"] and manifest["development_service_required"] is False
                assert manifest["game_module_bindings"]["catalog"]["systems"]
                for payload in manifest["payloads"]:
                    content = (output / payload["path"]).read_bytes()
                    assert hashlib.sha256(content).hexdigest() == payload["sha256"]
                    assert len(content) == payload["bytes"]
                assert (output / "index.html").is_file() and (output / "pkg/engine_web_bg.wasm").is_file()
                client.tool("engine_export", {"path": path, "output": "export"}, error="output_exists")
                checks.append("GLB content import, mesh authorship, complete static export and payload hashes, no-clobber publication")
            except Exception:
                if client.process.poll() is not None:
                    stderr.seek(0)
                    print(stderr.read())
                raise
            finally:
                client.close()
    print(json.dumps({"ok": True, "checks": checks, "scenario_state_hash": report["state_hash"], "seconds": round(time.monotonic() - started, 3)}, indent=2))


if __name__ == "__main__":
    main()
