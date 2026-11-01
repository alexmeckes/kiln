#!/usr/bin/env python3
"""Check actual production dependency graphs for generic and bundled players.

Locked/offline Cargo inspection only: no compilation, startup or devices.
Dev dependencies are excluded deliberately; arena fixtures may opt in in tests.
"""
import argparse
import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def observe(text):
    arena = False
    schema = False
    for line in text.splitlines():
        package, _, features = line.partition("|")
        arena |= package.startswith("game_arena ")
        if package.startswith("engine_legacy "):
            schema |= "arena-schema" in features.replace(" (*)", "").split(",")
    return arena, schema


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        assert observe("engine_legacy v0.1 (/path)|default\n") == (False, False)
        assert observe("game_arena v0.1 (/path)|\nengine_legacy v0.1 (/path)|arena-schema,default (*)") == (True, True)
        assert observe("some_game_arena v0.1|arena-schema\n") == (False, False)
        result = {"passed": True, "self_test_cases": 3}
    else:
        cases = [
            ("runtime", "engine_runtime", [], None, False),
            ("native-authoring", "engine_cli", [], None, False),
            ("web-player", "engine_web", ["webgpu", "webgl"], "wasm32-unknown-unknown", False),
            ("native-player", "engine_desktop", ["native"], None, False),
            ("android-player", "engine_desktop", ["mobile"], "aarch64-linux-android", False),
            ("ios-player", "engine_desktop", ["mobile"], "aarch64-apple-ios", False),
            ("ios-scene-player", "engine_ios_scene", ["bind-factory"], "aarch64-apple-ios", False),
            ("bundled-runtime", "engine_runtime", ["bundled-arena"], None, True),
            ("bundled-cli", "engine_cli", [], None, True),
            ("bundled-web", "engine_web", ["webgpu", "webgl"], "wasm32-unknown-unknown", True),
            ("bundled-native", "engine_desktop", ["native"], None, True),
            ("bundled-android", "engine_android", [], "aarch64-linux-android", True),
            ("bundled-ios", "engine_ios", [], "aarch64-apple-ios", True),
            ("bundled-ios-scene", "engine_ios_scene", [], "aarch64-apple-ios", True),
        ]
        reports = []
        for name, package, features, target, expected in cases:
            command = ["cargo", "tree", "--locked", "--offline",
                       "-p", package, "--edges", "normal,build", "--prefix", "none", "--format", "{p}|{f}"]
            # The runtime itself must be generic with its real default features.
            # Hosts opt out explicitly, as independent game wrappers do.
            if not expected and package != "engine_runtime":
                command += ["--no-default-features"]
            if features:
                command += ["--features", ",".join(features)]
            if target:
                command += ["--target", target]
            completed = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
            arena, schema = observe(completed.stdout)
            reports.append({"case": name, "passed": completed.returncode == 0 and arena == expected and schema == expected,
                            "arena_dependency": arena, "arena_schema": schema,
                            "expected_compatibility": expected,
                            "error": completed.stderr.strip() if completed.returncode else None})
        result = {"passed": all(r["passed"] for r in reports), "cases": reports,
                  "scope": "Resolved normal/build dependencies only; no execution or device claim"}
    print(json.dumps(result, indent=2) if args.json else (
        "Arena isolation: " + ("PASS" if result["passed"] else "FAIL\n" + json.dumps(result, indent=2))))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
