#!/usr/bin/env python3
"""Prove a compiled game's complete prefab rollout through public operations.

The proof owns a fresh Lumen Tactics clone. Public transactions create a second
scene; public prefab operations create two linked instances and a new template
revision. Preparation derives every scene write, the complete declared suite runs
as a background job, and tested publication plus grouped undo preserve sources.
This is native orchestration evidence; no browser or performance claim is made.
"""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import time


ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location(
    "prefab_suite_helpers", ROOT / "scripts/check-change-suites.py")
suite = importlib.util.module_from_spec(spec)
spec.loader.exec_module(suite)
base = suite.base
require, save, snapshot_files = base.require, base.save, base.snapshot_files
SOURCE = "prefabs/review-marker.prefab.json"
TEMPLATE = "af000000-0000-4000-8000-000000000001"
CHILD = "af000000-0000-4000-8000-000000000002"
SCENES = ["scenes/main.scene.json", "scenes/prefab-annex.scene.json"]
INSTANCES = ["af100000-0000-4000-8000-000000000001",
             "af100000-0000-4000-8000-000000000002"]
TRANSFORM = "engine.transform3d@1"
UI = "engine.ui@1"


class PrefabHarness(suite.SuiteHarness):
    def __init__(self, args):
        super().__init__(args)
        self.report.update({
            "format": "engine-prefab-changes-proof-v1",
            "scope": "Two linked scenes with explicit overrides; public prefab rollout "
                     "preparation, complete mandatory native suite, exact publication "
                     "and retry, grouped undo, unchanged prefab source and original game",
            "status_snapshots": [],
        })
        self.children = []

    def ensure_fresh(self):
        status = self.call("build-status", "--project", self.project)
        if status.get("stale") or status.get("status") != "ready":
            build = self.call("build", "--project", self.project, "--profile", self.args.profile)
            self.report.setdefault("setup_builds", []).append({
                "build_id": build["build_id"], "invalidation": status.get("invalidation")})

    def prefab(self, operation, request):
        self.ensure_fresh()
        path = self.output / f"{self.sequence + 1:03d}-prefab.request.json"
        save(path, request)
        return self.call("prefab", operation, "--project", self.project, "--request", path)

    def make_template(self, updated):
        scene = json.loads((self.project / SCENES[0]).read_text())
        ui = copy.deepcopy(next(entity["components"][UI]
                                for entity in scene["entities"].values()
                                if UI in entity["components"]))
        ui.update({"text": "ROLLOUT / READY" if updated else "ROLLOUT / BASELINE",
                   "color": [1, 0.25, 0.5, 1] if updated else [0.25, 0.75, 1, 1],
                   "binding": None, "action": None, "kind": "text",
                   "rect": [20, 80, 300, 26], "z_index": 20})
        return {"schema_version": 1, "id": TEMPLATE, "label": "Review marker", "entities": {
            CHILD: {"label": "Updated marker" if updated else "Original marker", "parent": None,
                    "components": {UI: ui, TRANSFORM: {
                        "translation": [1, 2 if updated else 0, 0],
                        "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}}}}}

    def author_fixture(self):
        self.call("build", "--project", self.project, "--profile", self.args.profile)
        _, guards = self.observe()
        annex = json.loads((self.project / SCENES[0]).read_text())
        annex["id"] = "af200000-0000-4000-8000-000000000001"
        annex["label"] = "Private prefab rollout annex"
        reads = copy.deepcopy(guards["read_set"])
        reads[SCENES[1]] = {"document_id": annex["id"], "revision": None}
        self.report["annex_creation"] = self.request("transact", {
            "operation": "apply_content", "request_id": "create-rollout-annex",
            "validation_catalog": guards["validation_catalog"], "read_set": reads,
            "writes": {SCENES[1]: annex}, "world_roots": guards["world_roots"],
        })
        source = self.prefab("put", {"request_id": "create-marker-source", "path": SOURCE,
                                    "expected_revision": None, "template": self.make_template(False)})
        for index, scene in enumerate(SCENES):
            self.ensure_fresh()
            _, guards = self.observe()
            overrides = [{"op": "set_label", "entity": CHILD, "label": "Private marker"}]
            if index == 0:
                overrides.append({"op": "set_property", "entity": CHILD, "component": TRANSFORM,
                                  "path": "/translation/0", "value": 7})
            else:
                overrides.append({"op": "set_property", "entity": CHILD, "component": UI,
                                  "path": "/text", "value": "ANNEX / OVERRIDE"})
            placed = self.prefab("instantiate", {
                "request_id": f"place-marker-{index}", "scene": scene, "source": SOURCE,
                "expected_revision": guards["read_set"][scene]["revision"],
                "instance": {"id": INSTANCES[index], "template_id": TEMPLATE,
                             "transform": {"translation": [index * 10, 0, 0],
                                           "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                             "overrides": overrides},
            })
            self.children.append(placed["prefab"]["entity_map"][CHILD])
        self.report["source_update"] = self.prefab("put", {
            "request_id": "update-marker-source", "path": SOURCE,
            "expected_revision": source["revision"], "template": self.make_template(True),
        })
        self.ensure_fresh()

    def preview_cases(self):
        cases = []
        for index, scene in enumerate(SCENES):
            prefix = f"/scene/entities/{self.children[index]}/components"
            cases.append({"name": f"prefab/{index + 1}", "timeout_ms": 10000, "scenario": {
                "path": scene, "seed": 17, "ticks": 1, "assertions": [
                    {"path": f"{prefix}/{TRANSFORM}/translation/1", "op": "eq", "value": 2},
                    {"path": f"{prefix}/{UI}/color", "op": "eq", "value": [1, 0.25, 0.5, 1]},
                    {"path": f"{prefix}/{UI}/text", "op": "eq",
                     "value": "ROLLOUT / READY" if index == 0 else "ANNEX / OVERRIDE"},
                ]}})
        return cases

    def run_job(self, candidate):
        request = {"operation": "job_start", "candidate_id": candidate["candidate_id"],
                   "request_id": "evaluate-prefab-rollout"}
        started = self.request("change", request)
        require(self.request("change", request) == started, "Job retry must preserve admission")
        self.report["job_start"] = started
        deadline = time.monotonic() + 300
        while time.monotonic() < deadline:
            state = self.change("job_status", job_id=started["job_id"])
            self.report["status_snapshots"].append(state)
            self.report_now()
            if state["status"] == "completed" and not state["runner_active"]:
                self.report["job_status"] = state
                require(state["result"]["passed"] is True, "Every candidate case must pass")
                return state["result"]
            require(state["status"] not in ("failed", "interrupted", "cancelled"),
                    "The native rollout job did not complete normally")
            time.sleep(1)
        raise AssertionError("Prefab rollout job exceeded its explicit 300-second proof deadline")

    def run(self):
        self.author_fixture()
        build = self.call("build-status", "--project", self.project)
        self.report["build"] = build
        before = snapshot_files(self.project)
        save(self.output / "project-files-before.json", before)
        source_bytes = (self.project / SOURCE).read_bytes()
        observation, _ = self.observe()
        declared = self.discover_suite()
        self.report["suite"] = declared
        request = {"operation": "prepare_prefab_rebase", "request_id": "prepare-prefab-rollout",
                   "observation": observation, "source": SOURCE, "cases": self.preview_cases(),
                   "suite": {"suite_id": declared["suite_id"], "timeout_ms": 300000}}
        candidate = self.prepare_fixed(request)
        summary = candidate["prefab_rebase"]
        require(summary["matched_instances"] == 2 and summary["rebased_instances"] == 2
                and summary["changed_scenes"] == 2, "Both linked scenes must be in the candidate")
        require(candidate["background_jobs"] is True, "The compiled host must support watched jobs")
        self.report["candidate"] = candidate
        self.check("Read-only preparation derives both scene writes and retains explicit instance overrides")

        evaluation = self.run_job(candidate)
        require(snapshot_files(self.project) == before, "Evaluation must preserve authored sources")
        names = [case["name"] for case in declared["cases"]] + ["prefab/1", "prefab/2"]
        require([case["name"] for case in evaluation["cases"]] == names,
                "The evaluated candidate must include the entire declared suite")
        for case in evaluation["cases"]:
            require(case["candidate"]["passed"] is True, "A candidate regression failed")
            require(case["baseline"]["passed"] is case["name"].startswith("project/"),
                    "Only explicit new-value preview assertions should fail on the old instances")
        self.report["evaluation"] = evaluation
        bundle = self.change("bundle", candidate_id=candidate["candidate_id"],
                             evaluation_id=evaluation["evaluation_id"])
        self.report["bundle"] = bundle
        raw = Path(bundle["artifact"]).read_bytes()
        require(base.digest(raw) == bundle["sha256"] and len(raw) <= 128 * 1024 * 1024,
                "The immutable bundle must verify within its artifact bound")
        self.report["bundle_bytes"] = len(raw)
        full = json.loads(raw)
        evidence = []
        for index, name in enumerate(["prefab/1", "prefab/2"]):
            case = next(case for case in full["evaluation"]["evidence"]["cases"] if case["name"] == name)
            snapshot = case["candidate"]["result"]["snapshot"]["scene"]
            child = snapshot["entities"][self.children[index]]
            require(child["label"] == "Private marker", "Explicit child label must survive")
            require(child["components"][TRANSFORM]["translation"] == [7 if index == 0 else 1, 2, 0],
                    "Source position update and explicit translation override must compose")
            require(snapshot["entities"][INSTANCES[index]]["components"][TRANSFORM]["translation"]
                    == [index * 10, 0, 0], "Instance anchor placement must survive")
            evidence.append({"case": name, "generated_child": self.children[index],
                             "baseline": case["baseline"]["result"]["snapshot"]["scene"]["entities"][self.children[index]],
                             "candidate": child})
        self.report["native_prefab_evidence"] = evidence
        self.check("All mandatory native regressions pass; both previews observe source changes and preserved overrides")

        publish = {"operation": "publish", "request_id": "publish-prefab-rollout",
                   "candidate_id": candidate["candidate_id"], "evaluation_id": evaluation["evaluation_id"]}
        publication = self.request("change", publish)
        require(self.request("change", publish) == publication, "Publication retries must be exact")
        for scene in SCENES:
            expected = full["candidate"]["overlay"]["after"][scene].encode("utf-8")
            require((self.project / scene).read_bytes() == expected, "Published scene differs from tested bytes")
        require((self.project / SOURCE).read_bytes() == source_bytes, "Publication changed the prefab source")
        journal = self.request("transact", {"operation": "status", "request_id": publish["request_id"]})
        require(journal == publication["transaction"], "Rollout must use the shared group journal")
        self.report["publication"] = publication
        self.check("Both tested scenes publish together with exact retries and unchanged prefab source")

        self.report["undo"] = self.undo("undo-prefab-rollout", publication["transaction"])
        require(snapshot_files(self.project) == before, "Grouped undo must restore pre-rollout authored bytes")
        require(snapshot_files(self.source) == self.original, "The original game must remain unchanged")
        save(self.output / "project-files-after-undo.json", snapshot_files(self.project))
        self.report["original_unchanged"] = True
        self.check("Grouped undo restores both scene instances and preserves the original game")
        self.report["passed"] = True
        self.report_now()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", choices=["tactics"], default="tactics")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", type=Path, default=ROOT / "target/debug/engine")
    parser.add_argument("--cache-from", type=Path)
    parser.add_argument("--profile", choices=["dev", "release"], default="dev")
    parser.add_argument("--timeout", type=int, default=1800)
    args = parser.parse_args()
    harness = PrefabHarness(args)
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
