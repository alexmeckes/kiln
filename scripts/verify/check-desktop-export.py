#!/usr/bin/env python3
"""Build and exercise an actual desktop package on its native operating system.

Requires a built engine_cli (and web/pkg for webgl or --include-web). The default
fixture is authored through MCP. --project/--scene instead exercises a compiled
independent game. Native WebView and Rust/wgpu launches require an interactive
desktop. --backend native selects the pure-native Rust player (skipping Wasm by
default unless --include-web is also passed); webgl retains the WebView acceptance
path. --verify-only limits evidence to packaging/integrity, never rendering or
saved play.
"""
import argparse
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from build_storage import finish_proof, require_build_space
from native_desktop import require_unlocked_desktop
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import time
import uuid

ROOT = Path(__file__).resolve().parents[2]


def run_owned(command, timeout, input_text=None, **options):
    """Reap the owned window, WebView and compiler group on every exit path."""
    process_options = ({"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
                       if os.name == "nt" else {"start_new_session": True})
    if input_text is not None:
        options["stdin"] = subprocess.PIPE
    with subprocess.Popen(list(map(str, command)), cwd=ROOT,
                          **process_options, **options) as process:
        try:
            stdout, stderr = process.communicate(input=input_text, timeout=timeout)
            return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)
        finally:
            # communicate() may reap the leader while descendants still run.
            # Always signal its group, including successful launches and errors
            # other than TimeoutExpired, before releasing proof-owned storage.
            try:
                if os.name == "nt":
                    subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                                   capture_output=True, timeout=5, check=False)
                else:
                    try:
                        os.killpg(process.pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        pass
            finally:
                # A descendant can ignore SIGTERM after its leader has exited.
                # Windows taskkill is best-effort once the parent has exited;
                # the direct process is still killed and reaped below.
                if os.name != "nt":
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                if process.poll() is None:
                    process.kill()
                process.wait(timeout=5)


def run(command, log, timeout=900):
    with log.open("w", encoding="utf-8") as output:
        result = run_owned(command, timeout, stdout=output, stderr=subprocess.STDOUT)
    if result.returncode:
        raise AssertionError(
            f"Command exited {result.returncode}: {command}\n"
            + log.read_text(encoding="utf-8", errors="replace")[-6000:]
        )


def smoke_failure(path):
    """Summarize a failed phase's report without its complete state and save."""
    try:
        result = json.loads(path.read_text(encoding="utf-8"))
        summary = {key: value for key, value in result.items() if key not in ("snapshot", "save_json")}
    except (OSError, ValueError, AttributeError) as error:
        return f"Smoke report unavailable: {error}"
    return "Smoke report: " + json.dumps(summary, indent=2)[:6000]


def local_payload(package, relative):
    """Treat all manifest locations as bounded relative package paths."""
    require(isinstance(relative, str) and bool(relative), f"Invalid package path: {relative}")
    path = Path(relative)
    require(not path.is_absolute() and ".." not in path.parts and "\\" not in relative, f"Invalid package path: {relative}")
    result = (package / path).resolve(strict=True)
    require(result.is_relative_to(package.resolve()), f"Package path escapes root: {relative}")
    return result


def verify_manifest_files(package, manifest):
    """The root receipt indexes the executable/config and exact nested player."""
    payloads = manifest.get("payloads")
    require(isinstance(payloads, list) and bool(payloads), "Package has no payload inventory")
    seen = set()
    for payload in payloads:
        path = local_payload(package, payload["path"])
        require(path.is_file() and payload["path"] not in seen, f"Invalid or repeated payload: {payload}")
        seen.add(payload["path"])
        content = path.read_bytes()
        require(len(content) == payload["bytes"], f"Payload size mismatch: {payload}")
        require(hashlib.sha256(content).hexdigest() == payload["sha256"], f"Payload hash mismatch: {payload}")
    actual = {str(path.relative_to(package)).replace(os.sep, "/")
              for path in package.rglob("*") if path.is_file()}
    require(actual == seen | {"export-manifest.json"}, f"Package inventory mismatch: {actual - seen}, {seen - actual}")


def native_report(result, phase, app_id):
    assert result["passed"] is True, result
    assert result["phase"] == phase and result["app_id"] == app_id, result
    assert result.get("errors") == [], result
    assert result.get("secure_context") is True, result
    assert isinstance(result.get("origin"), str) and result["origin"].startswith("http://127.0.0.1:"), result
    assert result["canvas"]["width"] > 0 and result["canvas"]["height"] > 0, result
    assert result["backend"]["requested_backend"] == "webgl", result
    assert result["backend"]["backend"] == "Gl", result
    assert result["progress"]["frames"] >= 2 and result["progress"]["tick"] > 0, result
    snapshot = result.get("snapshot")
    assert isinstance(snapshot, dict) and snapshot.get("state_hash"), result
    active = snapshot.get("active", snapshot)
    assert active.get("tick", 0) > 0 and isinstance(active.get("scene"), dict), result
    assert active.get("fault") is None, result
    save_json = result.get("save_json")
    assert isinstance(save_json, str) and isinstance(json.loads(save_json), dict), result


def require(condition, message):
    """New native acceptance conditions remain active under Python -O."""
    if not condition:
        raise AssertionError(message)


def read_native_report(path, app_id, operations, paused):
    result = json.loads(path.read_text(encoding="utf-8"))
    require(result.get("passed") is True and result.get("error") is None,
            f"Native player failed: {result}")
    require(result.get("runtime") == "native" and result.get("app_id") == app_id,
            "Native report has the wrong runtime or application")
    require(result.get("trace_truncated") is False, "Native trace is incomplete")
    require(result.get("rejected_save_controls") == 0 and result.get("last_save_error") is None,
            "Native save/load control was rejected")
    require(result.get("paused") is paused, "Native player did not retain the requested pause state")
    require(result.get("frames", 0) >= 2 and result.get("presented_frames", 0) >= 2,
            "Native player did not present at least two GPU frames")
    renderer = result.get("renderer", {})
    require(renderer.get("requested_backend") == "native"
            and renderer.get("backend") in ("Metal", "Vulkan", "Dx12"),
            f"Unexpected native renderer: {renderer}")
    trace = result.get("trace")
    require(isinstance(trace, list) and [entry.get("operation", {}).get("op") for entry in trace] == operations,
            "Native trace does not contain exactly the requested operations")
    for entry in trace:
        state = entry.get("state", {})
        snapshot = state.get("snapshot", {})
        require(isinstance(state.get("checkpoint"), dict) and snapshot.get("state_hash"),
                "Native trace omitted the complete checkpoint/snapshot")
        require(snapshot.get("fault") is None, "Native simulation faulted")
    require(result.get("final") == trace[-1]["state"],
            "Native state changed after the last scripted operation")
    return result


def native_save_relaunch(executable, output, app_id):
    """Three real processes exercise moved package, persistent save and continuation."""
    require_unlocked_desktop()
    storage = output / "native-saves"
    storage.mkdir()
    scripts = [
        ("save", [{"op": "step"}, {"op": "step"},
                  {"op": "pause", "paused": True}, {"op": "save"}], True),
        ("restore", [{"op": "load"}], True),
        ("resume", [{"op": "load"}, {"op": "pause", "paused": False},
                    {"op": "step"}], False),
    ]
    results = []
    saved_files = None
    for phase, script, paused in scripts:
        require_unlocked_desktop()
        script_path = output / f"native-{phase}.script.json"
        result_path = output / f"native-{phase}.json"
        script_path.write_text(json.dumps(script, indent=2) + "\n", encoding="utf-8")
        run([executable, "--data-dir", storage.resolve(), "--script", script_path,
             "--report", result_path], output / f"native-{phase}.log", timeout=150)
        result = read_native_report(result_path, app_id, [entry["op"] for entry in script], paused)
        results.append(result)
        slots = {path.name: hashlib.sha256(path.read_bytes()).hexdigest()
                 for path in storage.glob("*.json")}
        require(len(slots) == 1, "Native quick save did not publish exactly one slot")
        if saved_files is None:
            saved_files = slots
        else:
            require(slots == saved_files, "Loading or resuming overwrote the original save")
    saved_state = results[0]["trace"][-1]["state"]
    require(results[0]["trace"][-2]["state"] == saved_state,
            "Saving changed the complete paused runtime state")
    require(results[1]["trace"][0]["state"] == saved_state,
            "Relaunch did not restore the complete paused saved state")
    require(results[2]["trace"][0]["state"] == saved_state,
            "The continuation process did not start at the original save")
    saved_tick = saved_state["checkpoint"]["tick"]
    resumed_tick = results[2]["trace"][-1]["state"]["checkpoint"]["tick"]
    require(saved_tick >= 2 and resumed_tick == saved_tick + 1,
            "Resume did not continue exactly one tick beyond the saved state")
    return {
        "runs": [{"phase": phase, **{key: value for key, value in result.items()
                                      if key not in ("trace", "final")}}
                 for (phase, _, _), result in zip(scripts, results)],
        "exact_complete_restore": True,
        "saved_tick": saved_tick,
        "resumed_tick": resumed_tick,
        "source_save_unchanged": True,
        "save_slots_sha256": saved_files,
        "scope": "native GPU presentation and exact same-build save/relaunch/continuation; no Wasm comparison in this check",
    }


def cli(engine, arguments, evidence, expected_error=None):
    result = run_owned(
        [engine, *arguments], 1800, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, encoding="utf-8",
    )
    evidence.with_suffix(".stdout.json").write_text(result.stdout, encoding="utf-8")
    evidence.with_suffix(".stderr.log").write_text(result.stderr, encoding="utf-8")
    envelope = json.loads(result.stdout)
    if expected_error:
        assert result.returncode and envelope.get("ok") is False, envelope
        assert envelope["error"]["code"] == expected_error, envelope
        return envelope["error"]
    assert result.returncode == 0 and envelope.get("ok") is True, envelope
    return envelope["result"]


def create_fixture(engine, project, web, output):
    """A short stdio exchange works on both Windows and Unix (no pipe selectors)."""
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "desktop-acceptance", "version": "1"},
        }},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "engine_scene_create",
            "arguments": {"path": "scenes/main.scene.json", "template": "arena"},
        }},
    ]
    result = run_owned(
        [engine, "mcp", "--project", project, "--web", web], 120,
        input_text="".join(json.dumps(value) + "\n" for value in requests),
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
    )
    (output / "fixture-mcp.log").write_text(result.stdout, encoding="utf-8")
    (output / "fixture-mcp.stderr.log").write_text(result.stderr, encoding="utf-8")
    replies = [json.loads(line) for line in result.stdout.splitlines()]
    created = next(reply for reply in replies if reply.get("id") == 2)
    assert result.returncode == 0 and "error" not in created, created
    assert created["result"]["structuredContent"]["ok"], created
    return "scenes/main.scene.json"


def main():
    suffix = ".exe" if os.name == "nt" else ""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", type=Path, default=ROOT / f"target/debug/engine{suffix}")
    parser.add_argument("--web", type=Path, default=ROOT / "web")
    parser.add_argument("--project", type=Path)
    parser.add_argument("--scene", default="scenes/main.scene.json")
    parser.add_argument("--backend", choices=("webgl", "native"), default="webgl")
    parser.add_argument("--include-web", action="store_true")
    parser.add_argument("--verify-only", action="store_true")
    parser.add_argument("--keep-build-cache", action="store_true")
    args = parser.parse_args()
    if args.include_web and args.backend != "native":
        parser.error("--include-web requires --backend native")
    target = {"Darwin": "macos", "Windows": "windows"}.get(platform.system())
    assert target, "Native desktop acceptance requires macOS or Windows"
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    engine, web = args.engine.resolve(), args.web.resolve()
    checks = []
    report = {
        "passed": False, "target": target, "architecture": platform.machine(),
        "backend": args.backend,
        "scope": ("package-verification-only" if args.verify_only else
                  "native-rust-save-relaunch" if args.backend == "native" else "native-webview-save-relaunch"),
        "checks": checks, "started_at": time.time(),
        "limitations": [
            "No signing/notarization or installer distribution claim",
            "Scripted native controls do not establish physical input, audible output or human playability",
        ],
    }
    try:
        require_build_space(output)
        if not args.verify_only and args.backend == 'native':
            require_unlocked_desktop()
        project = args.project.resolve() if args.project else output / "project"
        if args.project:
            scene = args.scene
        else:
            project.mkdir()
            scene = create_fixture(engine, project, web, output)
        app_id = "org.engine.acceptance.a" + uuid.uuid4().hex
        package = output / "package"
        arguments = [
            "export", "--project", project, "--scene", scene, "--web", web,
            "--target", target, "--app-id", app_id, "--app-name", "Desktop Acceptance",
            "--app-version", "1.0.0", "--backend", args.backend, "--output", package,
        ]
        if args.include_web:
            arguments.append("--include-web")
        receipt = cli(engine, arguments, output / "export")
        report["export"] = receipt
        checks.append("public export produces a native package")
        manifest = receipt["manifest"]
        assert manifest["package_kind"] == "desktop_player", manifest
        launch = Path(manifest["executable"])
        assert not launch.is_absolute() and ".." not in launch.parts
        assert local_payload(package, manifest["executable"]).is_file()
        local_payload(package, manifest["launch_path"])
        assert json.loads((package / "export-manifest.json").read_text(encoding="utf-8")) == manifest
        assert manifest["target"] == target and manifest["app_id"] == app_id, manifest
        verify_manifest_files(package, manifest)
        require(manifest.get("backend") == args.backend, "Export did not retain the selected backend")
        if args.backend == "native":
            require(not any(Path(payload["path"]).suffix in (".js", ".wasm")
                            for payload in manifest["payloads"]),
                    "Native delivery unexpectedly contains browser executable payloads")
            if args.include_web:
                require(receipt.get("web_build") is None,
                        f"Expected paired web build with --include-web, got: {receipt.get('web_build')}")
            else:
                require(receipt.get("web_build") == {"status": "skipped", "reason": "native_backend_default"},
                        f"Expected pure-native default export without web build, got: {receipt.get('web_build')}")
        checks.append("receipt hashes account for every delivered file")
        cli(engine, arguments, output / "collision", expected_error="output_exists")
        checks.append("existing output is never replaced")

        # Relative resource lookup must keep working after the user moves a game.
        moved = output / "moved game package"
        package.rename(moved)
        executable = moved / launch
        run([executable, "--verify"], output / "verify.log", timeout=120)
        if args.backend == "native":
            verification = json.loads((output / "verify.log").read_text(encoding="utf-8"))
            require(verification.get("ok") is True
                    and verification.get("result", {}).get("verified") is True
                    and verification["result"].get("runtime") == "native"
                    and verification["result"].get("app_id") == app_id,
                    "Moved native package did not verify its application and content")
        checks.append("moved application verifies all packaged content")
        report["executable_sha256"] = hashlib.sha256(executable.read_bytes()).hexdigest()

        if not args.verify_only and args.backend == "native":
            report["native"] = native_save_relaunch(executable, output, app_id)
            checks.extend([
                "actual native Rust player presents the shared renderer on the OS GPU backend",
                "native quick save survives process exit and relaunch from the moved package",
                "load restores the exact complete paused checkpoint, snapshot and session",
                "a third process resumes exactly one tick without overwriting the source save",
            ])
        elif not args.verify_only:
            storage = output / "native-saves"
            storage.mkdir()
            snapshots = []
            for phase in ["save", "restore"]:
                result_path = output / f"native-{phase}.json"
                try:
                    run([
                        executable, "--data-dir", storage.resolve(),
                        "--smoke-report", result_path, "--smoke-phase", phase,
                    ], output / f"native-{phase}.log", timeout=150)
                except AssertionError as error:
                    # The app explains a failed phase in its report, not on its console.
                    raise AssertionError(f"{error}\n{smoke_failure(result_path)}") from error
                result = json.loads(result_path.read_text(encoding="utf-8"))
                native_report(result, phase, app_id)
                snapshots.append(result)
            assert snapshots[0]["origin"] != snapshots[1]["origin"], "Relaunch did not exercise a new browser origin"
            assert snapshots[0]["snapshot"] == snapshots[1]["snapshot"], "Restored complete state differs"
            assert snapshots[0]["save_json"] == snapshots[1]["save_json"], "Stored save changed on relaunch"
            report["native"] = [{key: value for key, value in result.items()
                                 if key not in ("snapshot", "save_json")} for result in snapshots]
            checks.extend([
                "actual native WebView renders and advances the packaged Wasm game",
                "native save survives process exit and relaunch on a different origin",
                "load restores the exact complete saved state",
            ])

        # Copy a private corruption fixture; retain the good package for inspection.
        broken = output / "corrupt-package"
        shutil.copytree(moved, broken)
        nested_manifest = local_payload(broken, manifest["web_manifest"])
        scene_file = nested_manifest.parent / "scene.json"
        corrupt_bytes = bytearray(scene_file.read_bytes())
        assert corrupt_bytes, "Scene fixture is unexpectedly empty"
        corrupt_bytes[0] ^= 1
        scene_file.write_bytes(corrupt_bytes)
        negative = run_owned(
            [broken / launch, "--verify"], 120, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, encoding="utf-8",
        )
        (output / "corruption.log").write_text(negative.stdout + negative.stderr, encoding="utf-8")
        assert negative.returncode != 0, "A corrupt content payload was accepted"
        failure = json.loads(negative.stderr.strip())
        expected_startup_code = "native_player" if args.backend == "native" else "desktop_startup"
        assert failure["error"]["code"] == expected_startup_code, failure
        assert "integrity failure: scene.json" in failure["error"]["message"], failure
        checks.append("corrupt packaged content is rejected before gameplay")
        report["passed"] = True
    except Exception as error:
        report["error"] = str(error)
        raise
    finally:
        if not args.project:
            report['storage_cleanup'] = finish_proof(output / 'project', keep_cache=args.keep_build_cache,
                                                      legacy_desktop_fixture=True)
        report["finished_at"] = time.time()
        (output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(json.dumps({"passed": report["passed"], "report": str(output / "report.json")}))


if __name__ == "__main__":
    main()
