#!/usr/bin/env python3
"""Build and exercise an actual desktop package on its native operating system.

Requires a built engine_cli and web/pkg. The default fixture is authored through
MCP. --project/--scene instead exercises a compiled independent game. Native
WebView smoke launches require an interactive desktop; --verify-only explicitly
limits evidence to packaging/integrity, never claims rendering or saved play.
"""
import argparse
from build_storage import finish_proof, require_build_space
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

ROOT = Path(__file__).resolve().parent.parent


def run_owned(command, timeout, input_text=None, **options):
    """Timeouts reap the owned native window, WebView and compiler descendants."""
    process_options = ({"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
                       if os.name == "nt" else {"start_new_session": True})
    if input_text is not None:
        options["stdin"] = subprocess.PIPE
    with subprocess.Popen(list(map(str, command)), cwd=ROOT,
                          **process_options, **options) as process:
        try:
            stdout, stderr = process.communicate(input=input_text, timeout=timeout)
        except subprocess.TimeoutExpired:
            if os.name == "nt":
                subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                               capture_output=True, timeout=15, check=False)
            else:
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                if os.name == "nt":
                    process.kill()
                else:
                    os.killpg(process.pid, signal.SIGKILL)
                process.communicate(timeout=5)
            raise
        return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def run(command, log, timeout=900):
    with log.open("w", encoding="utf-8") as output:
        result = run_owned(command, timeout, stdout=output, stderr=subprocess.STDOUT)
    if result.returncode:
        raise AssertionError(
            f"Command exited {result.returncode}: {command}\n"
            + log.read_text(encoding="utf-8", errors="replace")[-6000:]
        )


def local_payload(package, relative):
    """Treat all manifest locations as bounded relative package paths."""
    assert isinstance(relative, str) and relative, relative
    path = Path(relative)
    assert not path.is_absolute() and ".." not in path.parts and "\\" not in relative, relative
    result = (package / path).resolve(strict=True)
    assert result.is_relative_to(package.resolve()), relative
    return result


def verify_manifest_files(package, manifest):
    """The root receipt indexes the executable/config and exact nested player."""
    payloads = manifest.get("payloads")
    assert isinstance(payloads, list) and payloads, manifest
    seen = set()
    for payload in payloads:
        path = local_payload(package, payload["path"])
        assert path.is_file() and payload["path"] not in seen, payload
        seen.add(payload["path"])
        content = path.read_bytes()
        assert len(content) == payload["bytes"], payload
        assert hashlib.sha256(content).hexdigest() == payload["sha256"], payload
    actual = {str(path.relative_to(package)).replace(os.sep, "/")
              for path in package.rglob("*") if path.is_file()}
    assert actual == seen | {"export-manifest.json"}, (actual - seen, seen - actual)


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
    parser.add_argument("--verify-only", action="store_true")
    parser.add_argument("--keep-build-cache", action="store_true")
    args = parser.parse_args()
    target = {"Darwin": "macos", "Windows": "windows"}.get(platform.system())
    assert target, "Native desktop acceptance requires macOS or Windows"
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    engine, web = args.engine.resolve(), args.web.resolve()
    checks = []
    report = {
        "passed": False, "target": target, "architecture": platform.machine(),
        "scope": "package-verification-only" if args.verify_only else "native-webview-save-relaunch",
        "checks": checks, "started_at": time.time(),
        "limitations": [
            "No signing/notarization or installer distribution claim",
            "Scripted native controls do not establish physical input, audible output or human playability",
        ],
    }
    try:
        require_build_space(output)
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
            "--app-version", "1.0.0", "--backend", "webgl", "--output", package,
        ]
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
        checks.append("receipt hashes account for every delivered file")
        cli(engine, arguments, output / "collision", expected_error="output_exists")
        checks.append("existing output is never replaced")

        # Relative resource lookup must keep working after the user moves a game.
        moved = output / "moved game package"
        package.rename(moved)
        executable = moved / launch
        run([executable, "--verify"], output / "verify.log", timeout=120)
        checks.append("moved application verifies all packaged content")
        report["executable_sha256"] = hashlib.sha256(executable.read_bytes()).hexdigest()

        if not args.verify_only:
            storage = output / "native-saves"
            storage.mkdir()
            snapshots = []
            for phase in ["save", "restore"]:
                result_path = output / f"native-{phase}.json"
                run([
                    executable, "--data-dir", storage.resolve(),
                    "--smoke-report", result_path, "--smoke-phase", phase,
                ], output / f"native-{phase}.log", timeout=150)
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
        assert failure["error"]["code"] == "desktop_startup", failure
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
