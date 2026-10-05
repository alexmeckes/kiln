#!/usr/bin/env python3
"""Build and change an independent Rust game, proving native/Wasm and dev recovery.

Requires the pinned Rust/Wasm and wasm-bindgen toolchains. Runs trusted generated
Rust code in a temporary project. --keep preserves that project for inspection.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("--skip-watch", action="store_true")
    args = parser.parse_args()
    engine = args.engine.resolve()
    temporary = Path(tempfile.mkdtemp(prefix="independent-engine-project-"))
    project = temporary / "game"
    checks = []
    started = time.monotonic()

    def record(message):
        checks.append(message)
        print(json.dumps({"check": message, "seconds": round(time.monotonic() - started, 2)}), flush=True)

    def call(*arguments, fail=False):
        result = subprocess.run([str(engine), *map(str, arguments)], capture_output=True, text=True, timeout=900)
        try:
            envelope = json.loads(result.stdout)
        except ValueError as error:
            raise AssertionError(f"CLI did not return JSON: {result.stdout[-2000:]}\n{result.stderr[-2000:]}") from error
        if fail:
            assert not result.returncode == 0 and envelope["ok"] is False, envelope
            return envelope["error"]
        assert result.returncode == 0 and envelope["ok"] is True, envelope
        return envelope["result"]

    def build():
        # SDK edits by a concurrently running developer invalidate publication.
        # A stable snapshot must eventually build; no partial build is accepted.
        for attempt in range(3):
            result = subprocess.run([str(engine), "build", "--project", str(project)], capture_output=True, text=True, timeout=900)
            envelope = json.loads(result.stdout)
            if envelope.get("ok"):
                return envelope["result"]
            if envelope.get("error", {}).get("details", {}).get("cause", {}).get("code") != "build_inputs_changed" or attempt == 2:
                raise AssertionError(envelope)
        raise AssertionError("Unreachable build state")

    def compare_wasm(build_result, request, expected_min, reject_checkpoint=False):
        request_path = temporary / "scenario.json"
        request_path.write_text(json.dumps(request))
        native = call("scenario", "--project", project, "--request", request_path)
        assert native["passed"], native["assertions"]
        assert native["snapshot"]["scene"]["entities"][entity]["components"]["my_game.counter@1"]["value"] > expected_min
        native_path = temporary / "native.json"
        native_path.write_text(json.dumps(native))
        node = r"""
import assert from 'node:assert/strict';
import {readFileSync,writeFileSync,existsSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const [web,scenePath,requestPath,nativePath,checkpointPath,reject] = process.argv.slice(1);
const {initSync,WasmSimulation} = await import(pathToFileURL(web+'/pkg/engine_web.js'));
initSync({module:readFileSync(web+'/pkg/engine_web_bg.wasm')});
const scene=readFileSync(scenePath,'utf8'), request=JSON.parse(readFileSync(requestPath)), native=JSON.parse(readFileSync(nativePath));
const game=new WasmSimulation(scene,request.seed);
if(reject==='yes') assert.throws(()=>game.restore_checkpoint(readFileSync(checkpointPath,'utf8')), /compatible|different|fingerprint|catalog|identity/i);
for(let tick=0;tick<request.ticks;tick++)game.action_step(1,JSON.stringify(request.actions[tick]||{actions:{}}));
assert.deepEqual(JSON.parse(game.state_json()),native.snapshot,'Custom native/Wasm state differs');
if(!existsSync(checkpointPath))writeFileSync(checkpointPath,game.checkpoint_json());
const preview=WasmSimulation.editor(scene,request.seed);
assert.equal(JSON.parse(preview.state_json()).tick,0);
preview.free();game.free();
console.log(JSON.stringify({ok:true,state_hash:native.state_hash}));
"""
        result = subprocess.run(["node", "--input-type=module", "-e", node, build_result["web"], str(project / "scenes/main.scene.json"), str(request_path), str(native_path), str(temporary / "old-checkpoint.json"), "yes" if reject_checkpoint else "no"], capture_output=True, text=True, timeout=120)
        assert result.returncode == 0, result.stderr
        assert json.loads(result.stdout)["ok"]
        return native

    try:
        call("new", project, "--template", "game")
        manifest = (project / "engine.toml").read_text()
        assert 'format_version = 1' in manifest and 'entry_scene' in manifest
        scene = json.loads((project / "scenes/main.scene.json").read_text())
        entity = next(key for key, value in scene["entities"].items() if "my_game.counter@1" in value["components"])
        request = json.loads((project / "tests/advance.scenario.json").read_text())
        first = build()
        assert first["status"] == "ready" and first["stale"] is False
        assert call("test", "--project", project)["passed"]
        inspected = call("inspect", project / "scenes/main.scene.json")
        assert "runtime_catalog" in inspected and "my_game.counter@1" in inspected["scene"]["entities"][entity]["components"]
        assert call("check", project / "scenes/main.scene.json")["valid"]
        assert call("simulate", project / "scenes/main.scene.json", "--ticks", 1)["snapshot"]["tick"] == 1
        compare_wasm(first, request, 0.99)
        record("Fresh independent game manifest, custom component/system/action, native+Wasm build, scene preview and identical runtime snapshots")

        spec = importlib.util.spec_from_file_location("agent_acceptance", ROOT / "scripts/check-agent-workflow.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryFile(mode="w+") as stderr:
            client = module.Client(engine, project, Path(first["web"]), stderr)
            try:
                client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "project-workflow", "version": "1"}})
                client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
                assert "my_game.counter@1" in client.tool("engine_schema")["schema"]["components"]
                assert client.tool("engine_build_status")["build_id"] == first["build_id"]
                assert client.tool("engine_test")["passed"]
            finally:
                client.close()
        record("Root MCP adapter discovers and tests the selected compiled application's registry")

        # The SDK can build the same cdylib+rlib crate with a different Cargo
        # unit identity. Rebuilding it must not poison this project's rlib cache.
        assert (project / ".engine/target/wasm32-unknown-unknown/release/engine_project_web.wasm").is_file()
        for library in [ROOT / "target/wasm32-unknown-unknown/release/libengine_web.rlib",
                        ROOT / "target/wasm32-unknown-unknown/release/deps/libengine_web.rlib"]:
            library.unlink(missing_ok=True)
        sdk_build = subprocess.run(["cargo", "+1.98.1", "build", "--locked", "-p", "engine_web",
                                    "--target", "wasm32-unknown-unknown", "--release", "--features", "webgl"],
                                   cwd=ROOT, capture_output=True, text=True, timeout=900)
        assert sdk_build.returncode == 0, sdk_build.stderr
        record("Standalone SDK WebAssembly compilation completes independently of the project's private Cargo target")

        game_file = project / "game/src/lib.rs"
        original = game_file.read_text()
        changed = original.replace("counter.speed * context.input", "counter.speed * 2.0 * context.input")
        assert changed != original
        game_file.write_text(changed)
        second = build()
        assert second["build_id"] != first["build_id"]
        compare_wasm(second, request, 1.99, reject_checkpoint=True)
        record("Game-code change produces matching new native/Wasm behavior and rejects the old application checkpoint")

        game_file.write_text(changed + "\nfn broken( {\n")
        failure = call("build", "--project", project, fail=True)
        status = call("build-status", "--project", project)
        assert status["status"] == "failed" and status["stale"] is True
        assert status["build_id"] == second["build_id"]
        assert any(d.get("level") == "error" and any(span.get("line_start", 0) > 0 and span.get("file_name", "").endswith("game/src/lib.rs") for span in d.get("spans", [])) for d in status["diagnostics"]), status
        assert Path(second["native"]).is_file() and Path(second["web"]).is_dir()
        call("export", "--project", project, "--scene", "scenes/main.scene.json", "--output", project / "exports/rejected", fail=True)
        assert not (project / "exports/rejected").exists()
        record("Compiler failure returns source spans, preserves last good build, marks stale, and blocks incoherent export")
        game_file.write_text(changed)
        recovered = build()
        exported = call("export", "--project", project, "--scene", "scenes/main.scene.json", "--output", project / "exports/game")
        assert exported["manifest"]["application_build"]["build_id"] == recovered["build_id"]
        record("Fixed source recovers and exports the matching compiled application with provenance")

        if not args.skip_watch:
            with socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                port = listener.getsockname()[1]
            url = f"http://127.0.0.1:{port}"
            def http(path, payload=None):
                data = None if payload is None else json.dumps(payload).encode()
                request_http = urllib.request.Request(url + path, data=data, headers={"Content-Type": "application/json"})
                with urllib.request.urlopen(request_http, timeout=10) as response:
                    envelope = json.load(response)
                    assert envelope["ok"], envelope
                    return envelope["result"]
            def await_http(predicate, maximum=300):
                deadline = time.monotonic() + maximum
                last = None
                while time.monotonic() < deadline:
                    try:
                        last = http("/api/reload")
                        if predicate(last):
                            return last
                    except (OSError, urllib.error.URLError):
                        pass
                    time.sleep(0.5)
                raise AssertionError(f"Dev watch did not reach expected state: {last}")
            with tempfile.TemporaryFile(mode="w+") as logs:
                dev = subprocess.Popen([str(engine), "dev", "--project", str(project), "--port", str(port)], stdout=logs, stderr=logs, start_new_session=True)
                try:
                    ready = await_http(lambda status: status["status"] == "ready")
                    third_source = changed.replace("counter.speed * 2.0", "counter.speed * 3.0")
                    game_file.write_text(third_source)
                    next_build = await_http(lambda status: status["status"] == "ready" and status["build_id"] != ready["build_id"])
                    result = http("/api/scenario", request)
                    assert result["snapshot"]["scene"]["entities"][entity]["components"]["my_game.counter@1"]["value"] > 2.99
                    game_file.write_text(third_source + "\nfn broken( {\n")
                    failed = await_http(lambda status: status["status"] == "failed")
                    assert failed["build_id"] == next_build["build_id"]
                    assert http("/api/project")["scenes"], "Last good service became unavailable"
                    game_file.write_text(third_source)
                    await_http(lambda status: status["status"] == "ready")
                    record("Live dev supervisor reloads changed Rust and keeps the last good service available through compile failure and recovery")
                except Exception:
                    logs.seek(0)
                    print(logs.read()[-8000:])
                    raise
                finally:
                    if dev.poll() is None:
                        os.killpg(dev.pid, signal.SIGTERM)
                    dev.wait(timeout=15)
        print(json.dumps({"ok": True, "checks": checks, "seconds": round(time.monotonic() - started, 2), "project": str(project) if args.keep else "temporary project removed"}, indent=2))
    finally:
        if args.keep:
            print(f"Retained project: {project}")
        else:
            shutil.rmtree(temporary)


if __name__ == "__main__":
    main()
