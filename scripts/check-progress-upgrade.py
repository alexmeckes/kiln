#!/usr/bin/env python3
"""Compile schema-1 and schema-2 releases of a real game and verify durable saves.

All experiments happen in a fresh scratch project, with its own Cargo target.
Release A is an explicit test fixture, not a claim about a historical release.
The Node oracle checks exact native/Wasm captures, migrations and resumed state.
Run once with each --game. Requires freshly built engine_cli and pinned tools.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parent.parent


def main():
    # Assertions are acceptance gates, including ownership before scratch deletion.
    # Refuse optimized Python rather than silently disabling those gates.
    if not __debug__:
        raise SystemExit("Run this acceptance harness without Python -O or -OO")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", choices=["action-game", "tactics-game"], required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--reuse",
        action="store_true",
        help="Recreate this harness's marked scratch project while retaining its isolated Cargo cache",
    )
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    args = parser.parse_args()
    output = args.output.resolve()
    source = ROOT / "examples" / args.game
    project = output / "project"
    marker = output / "fixture-owner.json"
    identity = {
        "harness": "progress-upgrade-v1",
        "source": str(source.resolve()),
        "output": str(output),
    }
    if args.reuse:
        assert json.loads(marker.read_text()) == identity, "Reuse requires this harness's exact scratch ownership marker"
        assert not project.is_symlink(), "Scratch project must not be a symlink"
        for child in project.iterdir():
            if child.name == ".engine":
                continue
            if child.is_symlink() or child.is_file():
                child.unlink()
            else:
                shutil.rmtree(child)
    else:
        output.mkdir(parents=True, exist_ok=False)
        marker.write_text(json.dumps(identity))
    shutil.copytree(
        source,
        project,
        dirs_exist_ok=args.reuse,
        ignore=shutil.ignore_patterns(
            ".engine", "target", "exports", "test-results", ".DS_Store"
        ),
    )
    manifest = project / "engine.toml"
    manifest.write_text(re.sub(r'engine_path = "[^"]+"', 'engine_path = ' + json.dumps(str(ROOT)), manifest.read_text()))
    for cargo in project.rglob("Cargo.toml"):
        text = cargo.read_text()
        text = re.sub(r'path = "../../../crates/([^"]+)"', lambda match: 'path = ' + json.dumps(str(ROOT / "crates" / match[1])), text)
        cargo.write_text(text)
    progress_source = project / "game/src/progress.rs"
    version_two = progress_source.read_text()
    fixture = "signal" if args.game == "action-game" else "tactics"
    version_one = version_two.split("pub fn register(builder:")[0] + (ROOT / f"scripts/fixtures/progress/{fixture}-v1.rs").read_text()
    progress_source.write_text(version_one)
    scenario = json.loads((project / "tests/campaign.scenario.json").read_text())
    scene_path = scenario["path"]
    checks = []
    started = time.monotonic()
    sequence = 0

    def record(message):
        checks.append(message)
        print(json.dumps({"check": message, "seconds": round(time.monotonic() - started, 2)}), flush=True)

    def call(*arguments, failure=None):
        nonlocal sequence
        sequence += 1
        result = subprocess.run(
            [str(args.engine.resolve()), *map(str, arguments)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=1800,
        )
        (output / f"{sequence:02d}-{arguments[0]}.json").write_text(result.stdout)
        (output / f"{sequence:02d}-{arguments[0]}.log").write_text(result.stderr)
        try:
            envelope = json.loads(result.stdout)
        except ValueError as error:
            raise AssertionError(result.stderr[-6000:] + result.stdout[-6000:]) from error
        if failure:
            assert result.returncode != 0 and envelope["ok"] is False, envelope
            assert envelope["error"]["code"] == failure, envelope
            return envelope["error"]
        assert result.returncode == 0 and envelope["ok"] is True, envelope
        return envelope["result"]

    def request(command, value, failure=None):
        path = output / "request.json"
        path.write_text(json.dumps(value))
        return call(command, "--project", project, "--request", path, failure=failure)

    def progress(action, **fields):
        return request("progress", {"action": action, "path": scene_path, **fields})

    def runtime_source():
        if scenario.get("mode") == "session":
            return request("world", {"path": scene_path, "op": "bundle"})["bundle"]
        return json.loads((project / scene_path).read_text())

    def browser_oracle(mode, build, source_value, **fields):
        config = output / f"oracle-{mode}.json"
        config.write_text(json.dumps({
            "mode": mode,
            "web": build["web"],
            "source": source_value,
            "scenario": scenario,
            "output": str(output),
            **fields,
        }))
        run = subprocess.run(
            ["node", str(ROOT / "scripts/check-progress-upgrade.mjs"), str(config)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=600,
        )
        (output / f"oracle-{mode}.log").write_text(run.stdout + run.stderr)
        assert run.returncode == 0, run.stdout + run.stderr
        return json.loads(run.stdout)

    release_a = call("build", "--project", project, "--profile", "dev")
    observation_a = progress("catalog")
    assert observation_a["catalog"]["schema_version"] == 1, observation_a
    completed = request("scenario", scenario)
    assert completed["passed"] is True, completed.get("assertions")
    capture = progress(
        "capture",
        guards=observation_a["guards"],
        ticks=scenario["ticks"],
        actions=scenario["actions"],
        seed=scenario["seed"],
        label="Upgrade fixture",
    )
    save_json = capture["capture"]["save_json"]
    save_path = output / "release-a-progress.json"
    save_path.write_text(save_json)
    original_bytes = save_path.read_bytes()
    browser_oracle("capture", release_a, runtime_source(), native=capture["capture"])
    record("Release A compiled native/Wasm, completed the game scenario and captured identical schema-1 progress")

    progress_source.write_text(version_two)
    release_b = call("build", "--project", project, "--profile", "dev")
    assert release_a["source_hash"] != release_b["source_hash"]
    observation_b = progress("catalog")
    assert observation_b["catalog"]["schema_version"] == 2
    request("progress", {
        "action": "prepare",
        "path": scene_path,
        "guards": observation_a["guards"],
        "save_json": save_json,
    }, failure="progress_conflict")
    inspected = progress("inspect", save_json=save_json)
    assert inspected["save"]["compatibility"]["status"] == "migration_requires_preparation"
    prepared = progress("prepare", guards=observation_b["guards"], save_json=save_json)
    preparation = prepared["preparation"]
    assert [(step["from_version"], step["to_version"]) for step in preparation["steps"]] == [(1, 2)]
    assert preparation["changes"]
    request("progress", {
        "action": "verify",
        "path": scene_path,
        "guards": observation_b["guards"],
        "save_json": save_json,
        "preparation_hash": "0" * 64,
    }, failure="progress_preparation_conflict")
    verified = progress(
        "verify",
        guards=observation_b["guards"],
        save_json=save_json,
        preparation_hash=preparation["preparation_hash"],
        ticks=12,
    )
    assert verified["verification"]["passed"] is True
    assert json.loads(verified["verification"]["save_json"])["data"] == preparation["data"]
    oracle = browser_oracle(
        "verify", release_b, runtime_source(),
        save_json=save_json,
        preparation=preparation,
        native=verified["verification"],
    )
    record("Release B rejects stale guards, migrates with exact native/Wasm parity, reconstructs a fresh entry through 12 idle ticks and rejects release-A full checkpoints")
    assert save_path.read_bytes() == original_bytes, "Migration overwrote the original save"

    # The oracle tests a missing game checkpoint on an isolated source copy. It
    # cannot publish authored changes, mutate a slot or replace the live owner.
    record("Failed checksum, wrong preparation and missing checkpoint preserve the active runtime and original save")
    report = {
        "passed": True,
        "game": args.game,
        "fixture_releases": True,
        "release_a": {
            "build_id": release_a["build_id"],
            "source_hash": release_a["source_hash"],
        },
        "release_b": {
            "build_id": release_b["build_id"],
            "source_hash": release_b["source_hash"],
        },
        "source_save_sha256": hashlib.sha256(original_bytes).hexdigest(),
        "steps": preparation["steps"],
        "data": preparation["data"],
        "checks": checks,
        "wasm": oracle,
        "seconds": round(time.monotonic() - started, 2),
    }
    (output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2), flush=True)


if __name__ == "__main__":
    main()
