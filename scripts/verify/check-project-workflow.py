#!/usr/bin/env python3
"""Build and change an independent Rust game, proving native/Wasm and dev recovery.

Requires the pinned Rust/Wasm and wasm-bindgen toolchains. Runs trusted generated
Rust code in a temporary project. --keep preserves that project for inspection.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space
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

ROOT = Path(__file__).resolve().parents[2]


@contextmanager
def sdk_rebuild(project):
    # Only start after publication. Project Cargo uses .engine/target and
    # .engine-cache/build{,-wasm} (or private intermediates). Pin both SDK
    # directories to target/ so no Cargo output lock or build-selection lock is
    # shared. Registry downloads are Cargo-coordinated. --locked leaves the
    # fingerprinted SDK sources unchanged. Only one foreground CLI at a time.
    wasm = project / ".engine/target/wasm32-unknown-unknown/release/engine_project_web.wasm"
    assert wasm.is_file()
    release = ROOT / "target/wasm32-unknown-unknown/release"
    for library in (release / "libengine_web.rlib", release / "deps/libengine_web.rlib"):
        library.unlink(missing_ok=True)
    jobs = max(1, min(4, (os.cpu_count() or 1) - 1))
    command = ["cargo", "+1.98.1", "build", "--locked", "-p", "engine_web",
               "--target", "wasm32-unknown-unknown", "--release", "--features", "webgl",
               "--target-dir", "target", "--config", 'build.build-dir="target"', "--jobs", str(jobs)]
    started = time.monotonic()
    with tempfile.TemporaryFile() as logs, ThreadPoolExecutor(max_workers=1) as pool:
        process = subprocess.Popen(command, cwd=ROOT, stdout=logs, stderr=logs, start_new_session=True)

        def stop():
            if process.poll() is None:
                if os.name == "posix":
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                else:
                    process.kill()
            process.wait()

        def wait():
            # Enforce the original deadline even while the main thread is in MCP.
            try:
                code = process.wait(timeout=900)
            except subprocess.TimeoutExpired:
                stop()
                raise
            print(json.dumps({"phase": "sdk_rebuild", "exit_code": code,
                              "seconds": round(time.monotonic() - started, 2)}), flush=True)
            if code:
                logs.seek(0)
                raise AssertionError(f"{command} failed ({code}): {logs.read().decode(errors='replace')}")

        try:
            completion = pool.submit(wait)
            yield
            completion.result()
            assert wasm.is_file()
        finally:
            stop()


def log_tail(logs, maximum=8000):
    # The child shares this file description. pread must not move its write offset.
    size = os.fstat(logs.fileno()).st_size
    return os.pread(logs.fileno(), maximum, max(0, size - maximum)).decode("utf-8", errors="replace")


def await_dev_http(dev, logs, project, fetch_status, predicate, *, maximum=300, phase="warm watcher transition"):
    started = time.monotonic()
    deadline = started + maximum
    last = None
    last_http_error = None

    def fail(reason):
        # Read only a bounded diagnostic tail: never request build-status through
        # a compiler/lock-taking CLI while the dev process may still be building.
        status_path = project / ".engine/build-status-dev.json"
        try:
            with status_path.open("rb") as status_file:
                status_file.seek(0, os.SEEK_END)
                size = status_file.tell()
                status_file.seek(max(0, size - 8000))
                dev_status = status_file.read(8000).decode("utf-8", errors="replace")
        except OSError as error:
            dev_status = str(error)
        details = {
            "phase": phase,
            "reason": reason,
            "timeout_seconds": maximum,
            "elapsed_seconds": round(time.monotonic() - started, 2),
            "process_exit_code": dev.poll(),
            "last_http_status": json.dumps(last)[:8000],
            "last_http_error": last_http_error,
            "dev_profile_status_tail": dev_status,
            "dev_logs_tail": log_tail(logs),
        }
        raise AssertionError("Dev watch did not reach expected state: " + json.dumps(details))

    while time.monotonic() < deadline:
        if dev.poll() is not None:
            fail("dev process exited before readiness")
        try:
            last = fetch_status()
            if dev.poll() is not None:
                fail("dev process exited while reading readiness")
            if predicate(last):
                return last
        except (OSError, urllib.error.URLError) as error:
            last_http_error = str(error)
        time.sleep(0.5)
    fail("readiness deadline exceeded")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("--keep-build-cache", action="store_true")
    parser.add_argument("--skip-watch", action="store_true")
    args = parser.parse_args()
    engine = args.engine.resolve()
    temporary = Path(tempfile.mkdtemp(prefix="independent-engine-project-"))
    project = temporary / "game"
    checks = []
    started = time.monotonic()
    last = started
    require_build_space(temporary)

    def record(message):
        nonlocal last
        now = time.monotonic()
        checks.append(message)
        print(json.dumps({"check": message, "seconds": round(now - started, 2),
                          "phase_seconds": round(now - last, 2)}), flush=True)
        last = now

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
            # The first build compiles the engine for native and Wasm from scratch: about 25 minutes
            # on four cores.
            result = subprocess.run([str(engine), "build", "--project", str(project)], capture_output=True, text=True, timeout=2700)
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
        record("Cold release publication ready")
        with sdk_rebuild(project):
            full_suite = call("test", "--project", project)
            assert full_suite["passed"]
            inspected = call("inspect", project / "scenes/main.scene.json")
            assert "runtime_catalog" in inspected and "my_game.counter@1" in inspected["scene"]["entities"][entity]["components"]
            assert call("check", project / "scenes/main.scene.json")["valid"]
            assert call("simulate", project / "scenes/main.scene.json", "--ticks", 1)["snapshot"]["tick"] == 1
            compare_wasm(first, request, 0.99)
            record("Fresh independent game manifest, custom component/system/action, native+Wasm build, scene preview and identical runtime snapshots")

            spec = importlib.util.spec_from_file_location("agent_acceptance", ROOT / "scripts/verify/check-agent-workflow.py")
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            with tempfile.TemporaryFile(mode="w+") as stderr:
                client = module.Client(engine, project, Path(first["web"]), stderr)
                try:
                    client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "project-workflow", "version": "1"}})
                    client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
                    assert "my_game.counter@1" in client.tool("engine_schema")["schema"]["components"]
                    assert client.tool("engine_build_status")["build_id"] == first["build_id"]
                    compact_suite = client.tool("engine_test", {"compact": True})
                    assert compact_suite["passed"] and compact_suite["rust_tests"] == "passed"
                    assert compact_suite["suite_id"] == full_suite["suite_id"]
                    assert [c["path"] for c in compact_suite["tests"]] == [c["path"] for c in full_suite["tests"]]
                    for full, compact in zip(full_suite["tests"], compact_suite["tests"]):
                        result = compact["result"]
                        assert result["state_hash"] == full["result"]["state_hash"]
                        assert result["response"]["mode"] == "compact" and "snapshot" not in result
                finally:
                    client.close()
            record("Root MCP adapter discovers and tests the selected compiled application's registry")

        # Join before editing the game. Rebuilding the same cdylib+rlib with
        # the SDK's Cargo unit identity must not poison this project's cache.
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
            with tempfile.TemporaryFile(mode="w+") as logs:
                dev = subprocess.Popen([str(engine), "dev", "--project", str(project), "--port", str(port)], stdout=logs, stderr=logs, start_new_session=True)
                try:
                    def await_http(predicate, maximum=300, phase="warm watcher transition"):
                        return await_dev_http(dev, logs, project, lambda: http("/api/reload"), predicate,
                                              maximum=maximum, phase=phase)

                    # Earlier builds use Release. engine dev builds the separate,
                    # still-cold Dev native+Wasm profile before binding HTTP.
                    # Preserve that cold-start coverage with a 900s
                    # budget; incremental reload/failure/recovery stay at 300s.
                    ready = await_http(lambda status: status["status"] == "ready",
                                       maximum=900, phase="cold dev profile build and startup")
                    record("Cold dev profile built and HTTP ready")
                    third_source = changed.replace("counter.speed * 2.0", "counter.speed * 3.0")
                    game_file.write_text(third_source)
                    next_build = await_http(lambda status: status["status"] == "ready" and status["build_id"] != ready["build_id"], phase="warm Rust rebuild")
                    result = http("/api/scenario", request)
                    assert result["snapshot"]["scene"]["entities"][entity]["components"]["my_game.counter@1"]["value"] > 2.99
                    game_file.write_text(third_source + "\nfn broken( {\n")
                    failed = await_http(lambda status: status["status"] == "failed", phase="warm compiler failure")
                    assert failed["build_id"] == next_build["build_id"]
                    assert http("/api/project")["scenes"], "Last good service became unavailable"
                    game_file.write_text(third_source)
                    await_http(lambda status: status["status"] == "ready", phase="warm compiler recovery")
                    record("Live dev supervisor reloads changed Rust and keeps the last good service available through compile failure and recovery")
                except Exception:
                    print(log_tail(logs))
                    raise
                finally:
                    if dev.poll() is None:
                        os.killpg(dev.pid, signal.SIGTERM)
                    dev.wait(timeout=15)
        print(json.dumps({"ok": True, "checks": checks, "seconds": round(time.monotonic() - started, 2), "project": str(project) if args.keep else "temporary project removed"}, indent=2))
    finally:
        if args.keep:
            print(json.dumps({'storage_cleanup': finish_proof(project, keep_cache=args.keep_build_cache)}))
            print(f"Retained project: {project}")
        else:
            shutil.rmtree(temporary)


if __name__ == "__main__":
    main()
