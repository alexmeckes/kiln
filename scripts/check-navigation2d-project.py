#!/usr/bin/env python3
"""Verify Navigation2D in a freshly scaffolded, independently compiled game.

Requires a fresh target/debug/engine, Node, and the pinned Rust/Wasm/bindgen
toolchains. Creates one private project, builds native and Wasm once through the
public CLI, and authors only through guarded public operations. Evidence always
uses a new directory. --keep retains the project after success; failures retain
it for diagnosis. No service, browser, GPU or audio device is started.
"""

import argparse
import copy
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import shutil
from build_storage import finish_proof, require_build_space
import subprocess
import time
import uuid


ROOT = Path(__file__).resolve().parent.parent
SCENE = "scenes/main.scene.json"
GRID = "97000000-0000-4000-8000-000000000001"
ACTOR = "97000000-0000-4000-8000-000000000002"
WALL = "97000000-0000-4000-8000-000000000003"
START = [1.5, 2.5]
GOAL = [6.5, 2.5]
PROFILE = {"radius": 0.2, "skin_width": 0.02}
ACTIVE_TICK = 30
FINAL_TICK = 240


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def guards(observed):
    return {key: observed[key] for key in ("document_revision", "validation_catalog")}


def apply_request(observed, operations, request_id):
    return {
        "protocol_version": "1.0",
        "request_id": request_id,
        "method": "project.apply",
        "params": {
            "documents": {observed["document_id"]: observed["document_revision"]},
            "validation_catalog": observed["validation_catalog"],
            "operations": operations,
        },
    }


def create_entity(document_id, entity_id, label, components):
    return {
        "op": "entity.create",
        "document_id": document_id,
        "entity_id": entity_id,
        "entity": {"label": label, "parent": None, "components": components},
    }


def physical_components(position, scale, *, circle):
    return {
        "engine.transform3d@1": {
            "translation": position,
            "rotation": [0, 0, 0, 1],
            "scale": scale,
        },
        "engine.rigid_body2d@1": {
            "kind": "kinematic" if circle else "fixed",
            "lock_rotation": True,
        },
        "engine.collider2d@1": {"shape": "circle" if circle else "box"},
    }


def movement_behavior():
    return {
        "initial": "moving",
        "states": [
            {
                "name": "moving",
                "enter": [{
                    "capability": "navigation2d.move_to",
                    "arguments": {
                        axis: {"kind": "literal", "value": {"type": "number", "value": value}}
                        for axis, value in zip(("x", "y"), GOAL)
                    },
                }],
                "transitions": [
                    {"to": "arrived", "trigger": {"kind": "always"},
                     "conditions": [{"capability": "navigation2d.arrived"}]},
                    {"to": "failed", "trigger": {"kind": "always"},
                     "conditions": [{"capability": "navigation2d.failed"}]},
                ],
            },
            {"name": "arrived"},
            {"name": "failed"},
        ],
    }


def scenario_request(ticks, status, behavior):
    components = f"/scene/entities/{ACTOR}/components"
    return {
        "path": SCENE,
        "ticks": ticks,
        "seed": 19,
        "actions": [],
        "assertions": [
            {"path": "/tick", "op": "eq", "value": ticks},
            {"path": "/fault", "op": "eq", "value": None},
            {"path": components + "/engine.navigation_agent_state2d@1/status",
             "op": "eq", "value": status},
            {"path": components + "/engine.navigation_agent_state2d@1/request/revision",
             "op": "eq", "value": 1},
            {"path": components + "/engine.behavior_state@1/state",
             "op": "eq", "value": behavior},
            {"path": components + "/engine.top_down_motor2d@1/desired_velocity",
             "op": "eq", "value": [0, 0]},
            {"path": components + "/engine.top_down_motor2d@1/intent_mode",
             "op": "eq", "value": "held"},
        ],
    }


class Harness:
    def __init__(self, args):
        self.args = args
        self.engine = args.engine.resolve()
        require(self.engine.is_file(), f"Build the current native CLI first: {self.engine}")
        self.output = args.output.resolve()
        self.output.parent.mkdir(parents=True, exist_ok=True)
        self.output.mkdir()  # An existing evidence directory is never overwritten.
        self.project = self.output / "project"
        self.started = time.monotonic()
        self.sequence = 0
        self.report = {
            "format": "navigation2d-independent-project-proof-v1",
            "passed": False,
            "sdk": str(ROOT),
            "engine": str(self.engine),
            "evidence": str(self.output),
            "project": str(self.project),
            "scope": "Public guarded authoring, independent native/Wasm behavior and exact saved continuation; no browser/GPU acceptance",
            "checks": [],
        }

    def record(self, message):
        self.report["checks"].append(message)
        print(json.dumps({"check": message, "seconds": round(time.monotonic() - self.started, 2)}), flush=True)

    def call(self, *arguments, failure=None):
        self.sequence += 1
        prefix = self.output / f"{self.sequence:03d}-{arguments[0]}"
        command = [str(self.engine), *map(str, arguments)]
        save(prefix.with_suffix(".command.json"), command)
        # Files preserve compiler diagnostics even if a cold private build times out.
        stdout_path = prefix.with_suffix(".stdout.json")
        stderr_path = prefix.with_suffix(".stderr.txt")
        with stdout_path.open("w") as stdout, stderr_path.open("w") as stderr:
            result = subprocess.run(command, cwd=ROOT, stdout=stdout, stderr=stderr,
                                    text=True, timeout=self.args.timeout)
        try:
            envelope = json.loads(stdout_path.read_text())
        except ValueError as error:
            raise AssertionError(f"CLI did not return JSON; inspect {stdout_path} and {stderr_path}") from error
        if failure:
            require(result.returncode != 0 and envelope.get("ok") is False,
                    f"Expected {failure}, received: {envelope}")
            require(envelope["error"]["code"] == failure, f"Wrong rejection: {envelope}")
            return envelope["error"]
        require(result.returncode == 0 and envelope.get("ok") is True,
                f"CLI failed; inspect {stderr_path}: {envelope}")
        return envelope["result"]

    def request(self, command, payload, name, *, failure=None):
        path = self.output / f"{name}.request.json"
        require(not path.exists(), f"Request evidence already exists: {path}")
        save(path, payload)
        arguments = [command]
        if command == "apply":
            arguments.append(SCENE)
        return self.call(*arguments, "--project", self.project, "--request", path, failure=failure)

    def inspect(self):
        return self.call("inspect", self.project / SCENE)

    def observation_fingerprint(self):
        # Bound this to authored sources and build selection, avoiding a walk of
        # the private Cargo target. Locks and generated runtime files are not sources.
        paths = [self.project / "engine.toml", self.project / "game/Cargo.toml"]
        for directory, pattern in [("game/src", "*.rs"), ("scenes", "*.json"), ("tests", "*.json")]:
            paths.extend((self.project / directory).rglob(pattern))
        paths.extend((self.project / ".engine").glob("build-status*.json"))
        hashes = {str(path.relative_to(self.project)): hashlib.sha256(path.read_bytes()).hexdigest()
                  for path in sorted(paths) if path.is_file()}
        builds = self.project / ".engine/builds"
        return {"files": hashes, "builds": sorted(path.name for path in builds.iterdir())}

    def readonly_request(self, command, payload, name, *, failure=None):
        before = self.observation_fingerprint()
        result = self.request(command, payload, name, failure=failure)
        require(self.observation_fingerprint() == before,
                f"{name} changed authored sources or selected builds")
        if not failure:
            require(result["read_only"] is True, f"{name} must describe a read-only observation")
        return result

    def author(self):
        observed = self.inspect()
        require(any("my_game.counter@1" in entity["components"]
                    for entity in observed["scene"]["entities"].values()),
                "Expected the untouched independent game's custom component")
        self.request("apply", apply_request(observed, [
            create_entity(observed["document_id"], GRID, "Navigation proof grid", {}),
        ], "navigation2d-create-grid"), "create-grid")

        observed = self.inspect()
        costs = [1] * (8 * 5)
        for row in range(1, 4):
            costs[row * 8 + 3] = 0
        query = {"start": START, "goal": GOAL, "profile": PROFILE,
                 "excluded_cells": [], "max_cost": 100}
        preparation = {
            "action": "prepare", "scene": SCENE, "grid": GRID, **guards(observed),
            "candidate": {"map": {"width": 8, "height": 5, "costs": costs},
                          "frame": {"origin": [0, 0], "cell_size": [1, 1]}},
            "query": query,
        }
        prepared = self.readonly_request("navigation2d", preparation, "prepare-grid")
        require(prepared["document_revision"] == observed["document_revision"]
                and prepared["validation_catalog"] == observed["validation_catalog"],
                "Preparation replaced original observation guards")
        require(prepared["route"]["status"] == "found", "Expected a route around the blocked column")
        require(any(cell[1] in (0, 4) for cell in prepared["route"]["route"]["cells"]),
                "Route must take the authored detour")
        publication = apply_request(prepared, prepared["operations"], "navigation2d-publish-grid")
        receipt = self.request("apply", publication, "publish-grid")
        require(self.request("apply", publication, "retry-grid") == receipt,
                "An identical publication retry must return the original receipt")
        self.readonly_request("navigation2d", preparation, "stale-prepare", failure="navigation2d_conflict")
        stale_apply = copy.deepcopy(publication)
        stale_apply["request_id"] = "navigation2d-stale-publication"
        before = self.observation_fingerprint()
        self.request("apply", stale_apply, "stale-apply", failure="revision_conflict")
        require(self.observation_fingerprint() == before, "Rejected stale publication changed sources/builds")
        self.record("Grid preparation is read-only; original guards publish once, retry exactly and reject stale preparation/publication")

        observed = self.inspect()
        route_request = {"action": "route", "scene": SCENE, "grid": GRID,
                         **guards(observed), "query": query}
        routed = self.readonly_request("navigation2d", route_request, "route-grid")
        require(routed["route"] == prepared["route"], "Published route differs from prepared route")
        wrong_catalog = {**route_request, "validation_catalog": "0" * 64}
        self.readonly_request("navigation2d", wrong_catalog, "stale-catalog", failure="navigation2d_conflict")

        actor = physical_components([*START, 0], [0.4, 0.4, 1], circle=True)
        actor.update({
            "engine.top_down_controller2d@1": {"max_speed": 4, "skin_width": 0.02, "max_slide_iterations": 4},
            "engine.top_down_motor2d@1": {},
            "engine.navigation_agent2d@1": {"grid": GRID, "destination": None, "speed": 4,
                                             "arrival_radius": 0.03},
            "engine.behavior@1": movement_behavior(),
        })
        self.request("apply", apply_request(observed, [
            create_entity(observed["document_id"], ACTOR, "Navigation proof actor", actor),
            create_entity(observed["document_id"], WALL, "Matching physical wall",
                          physical_components([3.5, 2.5, 0], [1, 3, 1], circle=False)),
        ], "navigation2d-create-actor"), "create-actor")
        final = self.inspect()
        save(self.output / "authored.scene.json", final["scene"])
        self.report["authored"] = {**guards(final), "grid": GRID, "actor": ACTOR,
                                   "route": routed["route"], "publication": receipt}
        self.record("Guarded public operations author the physical circle, grid detour and typed movement/arrival behavior without changing game Rust")

    def run(self):
        self.call("new", self.project, "--template", "game")
        build = self.call("build", "--project", self.project, "--profile", "dev")
        require(build["status"] == "ready" and build["stale"] is False, "Independent build is not current")
        self.report["build"] = build
        self.record("Fresh game template builds its selected native and Wasm application once in a private Cargo target")
        self.author()

        trials = []
        for name, ticks, status, behavior in [
            ("active", ACTIVE_TICK, "following", "moving"),
            ("arrived", FINAL_TICK, "arrived", "arrived"),
        ]:
            request = scenario_request(ticks, status, behavior)
            native = self.request("scenario", request, name)
            require(native["passed"] is True, f"Native {name} assertions failed: {native['assertions']}")
            save(self.output / f"{name}.native.json", native)
            trials.append({"name": name, "ticks": ticks,
                           "native": str(self.output / f"{name}.native.json")})
        self.record("Native scenarios prove an active route and a behavior transition driven by actual arrival")

        config = self.output / "wasm-config.json"
        save(config, {"web": build["web"], "scene": str(self.project / SCENE),
                      "output": str(self.output), "actor": ACTOR, "seed": 19,
                      "restore_tick": ACTIVE_TICK, "ticks": FINAL_TICK, "trials": trials})
        with (self.output / "wasm.stdout.json").open("w") as stdout, (self.output / "wasm.stderr.txt").open("w") as stderr:
            result = subprocess.run(["node", str(ROOT / "scripts/check-navigation2d-project.mjs"), str(config)],
                                    cwd=ROOT, stdout=stdout, stderr=stderr, timeout=self.args.timeout)
        require(result.returncode == 0, f"Wasm comparison failed; inspect {self.output / 'wasm.stderr.txt'}")
        self.report["conformance"] = json.loads((self.output / "wasm-report.json").read_text())
        require(self.report["conformance"]["passed"] is True, "Wasm continuation did not pass")
        self.record("Complete native/Wasm snapshots match; active saved state continues exactly against an uninterrupted reference")
        status = self.call("build-status", "--project", self.project)
        require(status["status"] == "ready" and status["stale"] is False
                and status["build_id"] == build["build_id"], "Acceptance changed the selected build")
        self.report["passed"] = True


def main():
    timestamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--output", type=Path,
                        default=ROOT / "test-results/navigation2d-project" / f"{timestamp}-{uuid.uuid4().hex[:8]}")
    parser.add_argument("--keep", action="store_true", help="Keep the isolated project after success")
    parser.add_argument("--keep-build-cache", action="store_true", help="Keep compiler caches when retaining the project")
    parser.add_argument("--timeout", type=int, default=1800, help="Maximum seconds per CLI/Node process, including the cold build")
    args = parser.parse_args()
    require(args.timeout > 0, "Timeout must be positive")
    harness = Harness(args)
    try:
        require_build_space(harness.output)
        harness.run()
    except Exception as error:
        harness.report["error"] = f"{type(error).__name__}: {error}"
        raise
    finally:
        if harness.report["passed"] and not args.keep:
            shutil.rmtree(harness.project)
        else:
            harness.report['storage_cleanup'] = finish_proof(harness.project, keep_cache=args.keep_build_cache)
        harness.report["project_retained"] = harness.project.exists()
        harness.report["seconds"] = round(time.monotonic() - harness.started, 2)
        save(harness.output / "report.json", harness.report)
        print(json.dumps(harness.report, indent=2), flush=True)


if __name__ == "__main__":
    main()
