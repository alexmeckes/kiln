#!/usr/bin/env python3
"""Run one example's ordered CI phases. Keep build and test on the same runner
for warm Cargo intermediates. Never run phases concurrently in one checkout.

For a separate consumer, archive examples/NAME/.engine/{build-status.json,
build-status-release.json,builds/<release-id>/} including inputs.json,
provenance.json, executable engine_project and the entire web/ tree. Preserve
modes (tar), checkout path, revision, OS/arch and setup-rust environment:
status contains absolute paths and build-status fingerprints SDK and compiler
inputs. Never rewrite status to relocate a publication. The target and Cargo
cache directories are unnecessary. Transfer test-results/player/ intact after
export. World browser fixtures additionally need the dev status and publication,
with dev selected by the producer instead of this runner's release selection.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib

ROOT = Path(__file__).resolve().parents[2]
PHASES = ("build", "test", "export")


def invoke(*args):
    command = [str(ROOT / "target/debug/engine"), *map(str, args)]
    process = subprocess.run(command, stdout=subprocess.PIPE, text=True)
    print(process.stdout, flush=True)
    process.check_returncode()
    envelope = json.loads(process.stdout)
    if envelope["ok"] is not True:
        raise RuntimeError(f"{args[0]} failed: {envelope.get('error')}")
    return envelope["result"]


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def selected_release(project):
    # build-status is read-only. test and export can otherwise silently rebuild.
    status = invoke("build-status", "--project", project)
    release = status["retained_profiles"]["release"]
    for item in (status, release):
        if (item["status"] != "ready" or item["stale"] is not False
                or item["profile"] != "release" or item.get("native_only")
                or not item["source_hash"] or item["source_hash"] != item["current_source_hash"]
                or not item["identities"] or item["identities"] != item["current_identities"]):
            raise RuntimeError("Expected a current, selected native + Wasm release")
    build_id = status["build_id"]
    if not re.fullmatch(r"[0-9a-f]{64}", build_id):
        raise ValueError("Invalid release build ID")
    for field in ("build_id", "source_hash", "identities", "provenance", "native", "web"):
        if status[field] != release[field]:
            raise RuntimeError(f"Selected and retained release disagree on {field}")

    base = project / ".engine/builds" / build_id
    native = base / ("engine_project.exe" if os.name == "nt" else "engine_project")
    web = base / "web"
    if (Path(status["native"]).resolve() != native or Path(status["web"]).resolve() != web
            or not native.is_file() or not os.access(native, os.X_OK)):
        raise RuntimeError("Release publication missing, relocated or not executable")
    provenance = status["provenance"]
    if (provenance != json.loads((base / "provenance.json").read_bytes())
            or provenance.get("native_only")
            or any(provenance[key] != status[key] for key in ("build_id", "source_hash", "profile", "identities"))
            or digest(base / "inputs.json") != provenance["input_hash"]):
        raise RuntimeError("Release provenance or input index mismatch")
    # Match publication::observe_web's sorted, compact path -> digest map.
    files = {p.relative_to(web).as_posix(): digest(p) for p in web.rglob("*") if p.is_file()}
    tree = json.dumps(files, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    payloads = provenance["payloads"]
    if ("pkg/engine_web.js" not in files or digest(native) != payloads["native"]
            or files["pkg/engine_web_bg.wasm"] != payloads["wasm"]
            or hashlib.sha256(tree.encode()).hexdigest() != payloads["web"]):
        raise RuntimeError("Release payloads differ from provenance")
    return status


def run(game, phases):
    project = ROOT / "examples" / game
    player = ROOT / "test-results/player"
    manifest = tomllib.loads((project / "engine.toml").read_text(encoding="utf-8"))
    scene = manifest["entry_scene"]
    build_id = None
    for phase in phases:
        started = time.monotonic()
        passed = False
        try:
            if phase == "build":
                built = invoke("build", "--project", project, "--profile", "release")
                if built["status"] != "ready" or built["stale"] is not False or built["profile"] != "release":
                    raise RuntimeError("Release build did not complete")
                build_id = built["build_id"]
            release = selected_release(project)
            if build_id is not None and release["build_id"] != build_id:
                raise RuntimeError("Selected release changed between phases")
            build_id = release["build_id"]
            if phase == "test":
                suite = invoke("test", "--project", project)
                if (suite["passed"] is not True or suite["rust_tests"] != "passed"
                        or suite["build_id"] != build_id or not suite["tests"]
                        or [case["path"] for case in suite["tests"]] != manifest["tests"]
                        or any(case["result"]["passed"] is not True for case in suite["tests"])):
                    raise RuntimeError("Full Rust and declared scenario suite did not pass on this release")
            elif phase == "export":
                receipt = invoke("export", "--project", project, "--scene", scene, "--output", player)
                package = json.loads((player / "export-manifest.json").read_bytes())
                application = package["application_build"]
                if (package != receipt["manifest"] or package["source_scene"] != scene
                        or any(application[key] != release[key] for key in
                               ("build_id", "source_hash", "identities", "provenance"))):
                    raise RuntimeError("Export does not match the requested scene and release")
            elif phase != "build":
                raise ValueError(f"No implementation for phase {phase}")
            passed = True
        finally:
            elapsed = time.monotonic() - started
            print(f"{game}/{phase} {'PASS' if passed else 'FAIL'} ({elapsed:.1f}s)", file=sys.stderr)
            if not passed:
                print(f"Reproduce: python3 scripts/verify/check-ci-game.py --game {game} "
                      f"--shard {phase} (run --shard build first for downstream phases)", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--game")
    parser.add_argument("--shard", choices=PHASES, action="append")
    parser.add_argument("--list-shards", action="count")
    args = parser.parse_args()
    if args.list_shards:
        if args.shard or args.list_shards != 1:
            parser.error("Use --list-shards once without --shard")
        print(json.dumps(PHASES))
        return
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]*", args.game or ""):
        parser.error("Supply --game NAME for an example")
    if args.shard and len(args.shard) != 1:
        parser.error("Specify --shard only once")
    run(args.game, args.shard or PHASES)


if __name__ == "__main__":
    main()
