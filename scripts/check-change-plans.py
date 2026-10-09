#!/usr/bin/env python3
"""Prove public executable change plans against isolated copies of two real games.

Freeze/build the SDK first. Every run owns a fresh cloned game and a private Cargo
target; optional APFS warmup copies bytes with distinct inodes. Preparation,
evaluation, conflicts, publication/retry and grouped undo use public CLI operations.
Full matching-browser capture is separate: feed the retained bundle to
scripts/capture-change.mjs. Original games are checked byte-for-byte unchanged.
"""
import argparse
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import time
import uuid

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("change_fixture_helpers", ROOT / "scripts/check-asset-reimport.py")
helpers = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helpers)
require, save, snapshot_files = helpers.require, helpers.save, helpers.snapshot_files


def digest(data):
    return hashlib.sha256(data).hexdigest()


def pointer(value, path):
    for part in path.lstrip("/").split("/"):
        part = part.replace("~1", "/").replace("~0", "~")
        value = value[int(part)] if isinstance(value, list) else value[part]
    return value


def verify_presentation(report, bundle):
    """Check authored UI changes against the complete runtime scene at tick 60."""
    entity = ("30000000-0000-4000-8000-000000000605" if report["game"] == "action"
              else "20000000-0000-4000-8000-000000000301")
    tint = "background" if report["game"] == "action" else "color"
    authored = report["presentation_mutation"]["ui"]
    # Ui stores f32 colors. Convert only authored expectations through that exact
    # type contract; retain observed values without rounding or tolerance.
    expected = {"text": authored["text"], tint: [
        struct.unpack("<f", struct.pack("<f", value))[0] for value in authored[tint]]}
    preview = next(case for case in bundle["evaluation"]["evidence"]["cases"] if case["name"] == "preview")
    observed = {}
    for side in ("baseline", "candidate"):
        ui = preview[side]["result"]["snapshot"]["scene"]["entities"][entity]["components"]["engine.ui@1"]
        observed[side] = {field: ui[field] for field in expected}
    require(observed["candidate"] == expected, "Runtime UI differs from the authored text and typed tint")
    require(all(observed["baseline"][field] != expected[field] for field in expected),
            "Both the title/button text and tint must actually change in the native preview")
    return {"passed": True, "case": "preview", "tick": 60, "entity": entity,
            "expected_typed": expected, **observed,
            "scope": "Exact native snapshot UI fields; GPU pixels and layout are separate evidence"}


class Harness:
    def __init__(self, args):
        self.args = args
        self.output = args.output.resolve()
        self.source = ROOT / "examples" / f"{args.game}-game"
        self.project = self.output / "game"
        self.engine = args.engine.resolve()
        self.sequence = 0
        self.started = time.monotonic()
        self.original = snapshot_files(self.source)
        self.report = {
            "format": "engine-change-plans-proof-v1", "passed": False,
            "game": args.game, "profile": args.profile,
            "source": str(self.source), "project": str(self.project),
            "sdk": str(ROOT), "checks": [], "commands": [],
            "scope": "Public CLI preparation, supervised native baseline/candidate scenarios, conflicts, exact publication/retry and grouped undo",
            "limitations": ["Native execution only; browser/Wasm capture is separate evidence",
                            "Fixed scenario tapes do not prove untested play or game quality"],
        }

    def report_now(self):
        self.report["seconds"] = round(time.monotonic() - self.started, 3)
        save(self.output / "report.json", self.report)

    def check(self, message):
        self.report["checks"].append(message)
        self.report_now()
        print(json.dumps({"check": message, "game": self.args.game,
                          "seconds": self.report["seconds"]}), flush=True)

    def call(self, *arguments, failure=None):
        self.sequence += 1
        stem = f"{self.sequence:03d}-{arguments[0]}"
        started = time.monotonic()
        command = [str(self.engine), *map(str, arguments)]
        entry = {"sequence": self.sequence, "command": command,
                 "stdout": stem + ".stdout.json", "stderr": stem + ".stderr.log",
                 "expected_failure": failure}
        self.report["commands"].append(entry)
        self.report_now()
        try:
            result = subprocess.run(command, cwd=ROOT, capture_output=True,
                                    text=True, timeout=self.args.timeout)
        except subprocess.TimeoutExpired as error:
            (self.output / entry["stdout"]).write_bytes(error.stdout or b"")
            (self.output / entry["stderr"]).write_bytes(error.stderr or b"")
            entry["timed_out"] = True
            raise
        finally:
            entry["seconds"] = round(time.monotonic() - started, 3)
            self.report_now()
        (self.output / entry["stdout"]).write_text(result.stdout)
        (self.output / entry["stderr"]).write_text(result.stderr)
        entry["exit_code"] = result.returncode
        entry["stdout_bytes"] = len(result.stdout.encode())
        self.report_now()
        try:
            envelope = json.loads(result.stdout)
        except ValueError as error:
            raise AssertionError(result.stderr[-6000:] + result.stdout[-6000:]) from error
        if failure:
            require(result.returncode != 0 and envelope.get("ok") is False,
                    f"Expected rejection {failure}: {envelope}")
            require(envelope["error"]["code"] == failure, str(envelope)[:6000])
            return envelope["error"]
        require(result.returncode == 0 and envelope.get("ok") is True, str(envelope)[:6000])
        return envelope["result"]

    def request(self, command, value, failure=None):
        path = self.output / f"{self.sequence + 1:03d}-{command}.request.json"
        save(path, value)
        return self.call(command, "--project", self.project, "--request", path, failure=failure)

    def change(self, operation, **fields):
        return self.request("change", {"operation": operation, **fields})

    def clone(self):
        require(not self.output.exists(), "Choose a new output directory; old evidence is never overwritten")
        require(self.source not in self.output.parents and self.output not in self.source.parents,
                "Evidence must not be inside or replace the original game")
        self.output.mkdir(parents=True)
        save(self.output / "fixture-owner.json", {"format": self.report["format"],
                                                 "source": str(self.source), "project": str(self.project)})
        save(self.output / "source-files.json", self.original)
        shutil.copytree(self.source, self.project, ignore=shutil.ignore_patterns(*helpers.IGNORED))
        manifest = self.project / "engine.toml"
        text, count = re.subn(r'engine_path\s*=\s*"[^"]+"',
                             "engine_path = " + json.dumps(str(ROOT)), manifest.read_text())
        require(count == 1, "Expected one engine_path")
        manifest.write_text(text)
        for cargo in self.project.rglob("Cargo.toml"):
            cargo.write_text(re.sub(r'path\s*=\s*"../../../crates/([^"]+)"',
                lambda match: "path = " + json.dumps(str(ROOT / "crates" / match[1])), cargo.read_text()))
        if self.args.cache_from:
            source = self.args.cache_from.resolve()
            if source.name != "target":
                source = source / ".engine" / "target"
            require(source.is_dir() and not source.is_symlink(), "Warmup source must be a real private Cargo target")
            target = self.project / ".engine" / "target"
            target.parent.mkdir(exist_ok=True)
            require(sys.platform == "darwin", "APFS cache warmup is currently macOS-only; omit --cache-from elsewhere")
            subprocess.run(["cp", "-cR", str(source), str(target)], check=True)
            witness = next(path for path in source.rglob("*.rlib") if path.is_file() and not path.is_symlink())
            copied = target / witness.relative_to(source)
            require(witness.stat().st_ino != copied.stat().st_ino,
                    "Warmup must use distinct inodes, never a shared Cargo target or hard links")
            self.report["cache_warmup"] = {"source": str(source), "target": str(target),
                "separate_inodes": True, "witness": str(witness.relative_to(source)),
                "scope": "Cargo compilation cache only; no old build selection or provenance copied"}
        self.report_now()

    def observe(self):
        component = "signal.drone_navigation@1" if self.args.game == "action" else "tactics.campaign@1"
        query = self.request("query", {"operation": "entities", "filter": {
            "paths": ["scenes/main.scene.json"], "components": [component]},
            "fields": [f"/components/{component}"], "limit": 100})
        require(query["rows"] and query["next_cursor"] is None, "Fixture discovery must fit one bounded page")
        guards = self.request("query", {"operation": "guards", "observation": query["observation"]})
        return query["observation"], guards

    def candidate(self):
        source = self.call("inspect", self.project / "scenes/main.scene.json")["scene"]
        scene = copy.deepcopy(source)
        entities = scene["entities"]
        mutations = []
        if self.args.game == "action":
            drone = next(entity_id for entity_id, entity in entities.items()
                         if "signal.drone_navigation@1" in entity["components"])
            navigation = entities[drone]["components"]["signal.drone_navigation@1"]
            before = navigation["patrol_speed"]
            navigation["patrol_speed"] = 1.25
            mutations.append({"entity": drone, "component": "signal.drone_navigation@1",
                              "field": "patrol_speed", "before": before, "after": 1.25})
            ui = entities["30000000-0000-4000-8000-000000000605"]["components"]["engine.ui@1"]
            ui["text"] = "Retry / R"
            ui["background"] = [0.35, 0.12, 0.26, 0.96]
            self.runtime_pointer = f"/scene/entities/{drone}/components/engine.navigation_agent@1/speed"
            self.runtime_expected = 1.25
            short = "traversal"
        else:
            controller = next(entity_id for entity_id, entity in entities.items()
                              if "tactics.campaign@1" in entity["components"])
            campaign = entities[controller]["components"]["tactics.campaign@1"]
            row = campaign["levels"][0]["rows"][0]
            require(row[0] == ".", "Expected a walkable unit-cost corner")
            campaign["levels"][0]["rows"][0] = "~" + row[1:]
            mutations.append({"entity": controller, "component": "tactics.campaign@1",
                              "field": "levels[0].rows[0][0]", "before": ".", "after": "~",
                              "meaning": "Corner traversal cost changes from 1 to 2"})
            ui = entities["20000000-0000-4000-8000-000000000301"]["components"]["engine.ui@1"]
            ui["text"] = "LUMEN / FIELD TEST"
            ui["color"] = [0.94, 0.68, 0.28, 1]
            self.runtime_pointer = "/scene/entities/20000000-0000-4000-8000-000000000002/components/engine.grid_map@1/costs/0"
            self.runtime_expected = 2
            short = "movement"
        self.report["gameplay_mutations"] = mutations
        self.report["presentation_mutation"] = {"text": ui["text"], "ui": ui}
        self.report["runtime_scalar"] = {"pointer": self.runtime_pointer, "candidate": self.runtime_expected}
        cases = []
        for name in ["campaign", short]:
            scenario = json.loads((self.project / "tests" / f"{name}.scenario.json").read_text())
            # Signal Run's complete dev-profile campaign records a checkpoint
            # and snapshot every tick. Keep its full tape and assertions, and
            # explicitly budget the supervised run instead of weakening coverage.
            cases.append({"name": name, "scenario": scenario,
                          "timeout_ms": 300000 if name == "campaign" else 10000})
        cases.append({"name": "preview", "scenario": {"path": "scenes/main.scene.json", "ticks": 60,
            "seed": 17, "assertions": [{"path": "/tick", "op": "eq", "value": 60}]},
            "invariants": [{"path": "/fault", "op": "eq", "value": None}], "timeout_ms": 10000})
        return {"scenes/main.scene.json": scene}, cases

    def prepare(self, name, writes, cases):
        observation, guards = self.observe()
        request = {"operation": "prepare", "request_id": f"{name}-prepare", "observation": observation,
                   "validation_catalog": guards["validation_catalog"], "read_set": guards["read_set"],
                   "writes": writes, "world_roots": guards["world_roots"], "cases": cases}
        before = snapshot_files(self.project)
        result = self.request("change", request)
        require(snapshot_files(self.project) == before, "Preparation changed authored files")
        retry = self.request("change", request)
        require(retry == result, "Prepare retry must return identical candidate metadata")
        return result, guards

    def evaluate(self, name, candidate):
        before = snapshot_files(self.project)
        request = {"operation": "evaluate", "candidate_id": candidate["candidate_id"], "request_id": f"{name}-evaluate"}
        result = self.request("change", request)
        require(snapshot_files(self.project) == before, "Evaluation changed authored files")
        require(self.request("change", request) == result, "Evaluation retry must return exact recorded evidence")
        return result

    def undo(self, name, transaction):
        # Some games embed authored scenes in Rust (including cfg(test) inputs).
        # Conservative dependency promotion can stale the build after publication.
        # Undo is a new reviewed operation, so explicitly rebuild before obtaining
        # its own fresh guards. Never refresh the tested candidate's original guards.
        status = self.call("build-status", "--project", self.project)
        if status.get("stale") or status.get("status") != "ready":
            rebuilt = self.call("build", "--project", self.project, "--profile", self.args.profile)
            self.report.setdefault("undo_builds", []).append({"operation": name,
                "invalidation": status.get("invalidation"), "build_id": rebuilt["build_id"]})
        _, guards = self.observe()
        return self.request("transact", {"operation": "undo", "request_id": name,
            "transaction_id": transaction["transaction_id"], "validation_catalog": guards["validation_catalog"],
            "read_set": guards["read_set"], "world_roots": guards["world_roots"]})

    def run(self):
        build = self.call("build", "--project", self.project, "--profile", self.args.profile)
        self.report["build"] = {key: build[key] for key in ("build_id", "source_hash", "identities", "native", "web")}
        original = snapshot_files(self.project)
        save(self.output / "project-files-before.json", original)
        writes, cases = self.candidate()
        bad_cases = [copy.deepcopy(cases[-1])]
        bad_cases[0]["scenario"]["assertions"][0]["value"] = 61
        bad, _ = self.prepare("rejected", writes, bad_cases)
        failed = self.evaluate("rejected", bad)
        require(failed["passed"] is False, "Intentionally false assertion must fail")
        self.request("change", {"operation": "publish", "candidate_id": bad["candidate_id"],
            "evaluation_id": failed["evaluation_id"], "request_id": "rejected-publish"}, failure="change_tests_failed")
        require(snapshot_files(self.project) == original, "Rejected candidate changed authored content")
        self.report["failed_candidate"] = {"candidate": bad, "evaluation": failed}
        self.check("Failed endpoint assertion cannot publish and leaves every authored file unchanged")

        stale, guards = self.prepare("stale", writes, [cases[-1]])
        stale_evaluation = self.evaluate("stale", stale)
        require(stale_evaluation["passed"] is True, "Stale-publication witness needs passing evidence")
        witness_path = "scenes/change-witness.scene.json"
        witness = {"schema_version": 1, "id": str(uuid.uuid4()), "label": "Concurrent change witness", "entities": {}}
        reads = copy.deepcopy(guards["read_set"])
        reads[witness_path] = {"document_id": witness["id"], "revision": None}
        concurrent = self.request("transact", {"operation": "apply_content", "request_id": "create-concurrent-document",
            "validation_catalog": guards["validation_catalog"], "read_set": reads, "writes": {witness_path: witness},
            "world_roots": guards["world_roots"]})
        self.request("change", {"operation": "publish", "candidate_id": stale["candidate_id"],
            "evaluation_id": stale_evaluation["evaluation_id"], "request_id": "stale-publish"}, failure="stale_query_observation")
        # A genuinely new evaluation still uses the exact retained inputs after the source change.
        reproduced = self.evaluate("stale-reproduction", stale)
        require(reproduced["passed"] is True, "Changed sources must not replace pinned experiment inputs")
        self.undo("undo-concurrent-document", concurrent)
        require(snapshot_files(self.project) == original, "Witness undo must restore exact original bytes")
        self.report["stale_candidate"] = {"candidate_id": stale["candidate_id"], "evaluation_id": stale_evaluation["evaluation_id"]}
        self.check("New nonmatching authored document rejects publication; retained experiment reproduces; grouped undo restores sources")

        candidate, _ = self.prepare("reviewed", writes, cases)
        evaluation = self.evaluate("reviewed", candidate)
        self.report["candidate"] = candidate
        self.report["evaluation"] = evaluation
        require(evaluation["passed"] is True, "Campaign/short/preview candidate cases must all pass; inspect retained report")
        require(all(case["baseline"]["passed"] is True for case in evaluation["cases"]),
                "Original campaign/short/preview baseline cases must pass")
        bundle = self.change("bundle", candidate_id=candidate["candidate_id"], evaluation_id=evaluation["evaluation_id"])
        self.report["bundle"] = bundle
        raw = Path(bundle["artifact"]).read_bytes()
        require(digest(raw) == bundle["sha256"], "Bundle checksum must verify")
        full = json.loads(raw)
        preview = next(case for case in full["evaluation"]["evidence"]["cases"] if case["name"] == "preview")
        before = preview["baseline"]["result"]["snapshot"]
        after = preview["candidate"]["result"]["snapshot"]
        before_scalar, after_scalar = pointer(before, self.runtime_pointer), pointer(after, self.runtime_pointer)
        require(after_scalar == self.runtime_expected and after_scalar != before_scalar,
                f"Runtime did not consume gameplay edit: {before_scalar} -> {after_scalar}")
        require(before["state_hash"] != after["state_hash"], "Baseline/candidate authoritative state must differ")
        self.report["runtime_scalar"]["baseline"] = before_scalar
        self.report["presentation_evidence"] = verify_presentation(self.report, full)
        self.check("Full campaign and short cases pass on both sides; native preview consumes changed gameplay value and presentation")

        publication_request = {"operation": "publish", "candidate_id": candidate["candidate_id"],
            "evaluation_id": evaluation["evaluation_id"], "request_id": "reviewed-publish"}
        publication = self.request("change", publication_request)
        require(self.request("change", publication_request) == publication, "Publication retry must return exact original receipt")
        self.report["publication"] = publication
        for path in writes:
            expected = bytes(full["candidate"]["overlay"]["after"][path])
            require((self.project / path).read_bytes() == expected, "Publication bytes differ from tested candidate")
        status = self.request("transact", {"operation": "status", "request_id": "reviewed-publish"})
        require(status == publication["transaction"], "Shared journal status must match the publication receipt")
        self.check("Publication and exact retry use tested scene bytes and the shared durable journal")
        self.report["undo"] = self.undo("undo-reviewed-change", publication["transaction"])
        require(snapshot_files(self.project) == original, "Grouped undo must restore every original authored byte")
        require(snapshot_files(self.source) == self.original, "Harness modified the original game")
        self.report["original_unchanged"] = True
        save(self.output / "project-files-after-undo.json", snapshot_files(self.project))
        self.check("Grouped undo restores exact authored bytes; original game remains unchanged; immutable capture bundle retained")
        self.report["passed"] = True
        self.report_now()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", choices=["action", "tactics"], required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--cache-from", type=Path)
    parser.add_argument("--profile", choices=["dev", "release"], default="dev")
    parser.add_argument("--timeout", type=int, default=1800)
    args = parser.parse_args()
    harness = Harness(args)
    try:
        harness.clone()
        harness.run()
    except Exception as error:
        if harness.output.exists():
            harness.report["error"] = f"{type(error).__name__}: {error}"
            harness.report["original_unchanged"] = snapshot_files(harness.source) == harness.original
            harness.report_now()
        raise


if __name__ == "__main__":
    main()
