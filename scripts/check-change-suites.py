#!/usr/bin/env python3
"""Prove required project regression suites through public change operations.

Freeze/build the SDK first. This extends check-change-plans.py's isolated game
copies and evidence recording. Every manifest-declared case plus one authored
preview runs against both sides. Test-file edits must invalidate publication even
when the compiled application remains fresh. Matching Wasm/browser capture is a
separate operation against the retained immutable bundle.
"""
import argparse
import copy
import importlib.util
import json
from pathlib import Path
import re


ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location(
    "change_plan_proof", ROOT / "scripts/check-change-plans.py")
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)
require, save, snapshot_files = base.require, base.save, base.snapshot_files


class SuiteHarness(base.Harness):
    def __init__(self, args):
        super().__init__(args)
        self.report.update({
            "format": "engine-change-suites-proof-v1",
            "scope": "Public discovery and mandatory exact-byte regression pins; "
                     "all declared native baseline/candidate cases, stale-source "
                     "rejection, tested publication/retry and grouped undo",
        })

    def build_still_fresh(self, name):
        status = self.call("build-status", "--project", self.project)
        require(status.get("status") == "ready" and status.get("stale") is False,
                "The test-source witness unexpectedly changed compiled inputs")
        require(status["build_id"] == self.report["build"]["build_id"],
                "The test-source witness unexpectedly changed selected builds")
        self.report.setdefault("fresh_build_witnesses", {})[name] = status
        self.report_now()

    def discover_suite(self):
        suite = self.change("suite")
        # These two fixed fixtures use a single JSON-compatible array in TOML.
        # Keep the acceptance harness runnable on the system Python (pre-3.11)
        # without replacing the engine's general TOML parser or adding a package.
        declaration = re.search(r"(?m)^tests\s*=\s*(\[[^\n]*\])\s*$",
                                (self.project / "engine.toml").read_text())
        require(declaration is not None,
                "Review fixture parsing if its manifest test declaration changes")
        declared = json.loads(declaration[1])
        require(suite["case_count"] == len(declared),
                "Discovery omitted a manifest-declared regression")
        require([case["path"] for case in suite["cases"]] == declared,
                "Suite discovery changed the declaration order or membership")
        require(suite["total_ticks"] == sum(case["ticks"] for case in suite["cases"]),
                "Suite discovery reported an inconsistent tick budget")
        require(suite["mode"] == "project", "Fixture requires a manifest suite")
        for case in suite["cases"]:
            require(case["revision"] == base.digest((self.project / case["path"]).read_bytes()),
                    "Scenario revision must hash its exact observed bytes")
        return suite

    def prepare_fixed(self, request):
        before = snapshot_files(self.project)
        result = self.request("change", request)
        require(snapshot_files(self.project) == before,
                "Preparation changed source files")
        require(self.request("change", request) == result,
                "Prepare retry must return identical candidate metadata")
        return result

    def check_prepare_guards(self, request, test_path, original_bytes, original_files):
        missing = copy.deepcopy(request)
        missing["request_id"] = "missing-suite-prepare"
        missing.pop("suite")
        self.report["missing_suite_rejection"] = self.request(
            "change", missing, failure="change_suite_required")
        try:
            test_path.write_bytes(original_bytes + b"\n")
            self.build_still_fresh("changed_test_before_prepare")
            stale = copy.deepcopy(request)
            stale["request_id"] = "stale-suite-prepare"
            self.report["stale_suite_prepare_rejection"] = self.request(
                "change", stale, failure="change_suite_conflict")
        finally:
            test_path.write_bytes(original_bytes)
        require(snapshot_files(self.project) == original_files,
                "Rejected preparations changed sources beyond the restored test witness")
        self.check("Missing and stale suite observations reject preparation while test-only edits leave the build fresh")

    def check_failing_declared_case(self, request, test_path, original_bytes, original_files):
        """One short Tactics failure proves an extra passing preview cannot veto a regression."""
        require(self.args.game == "tactics", "The negative run belongs only to Tactics")
        source = json.loads(original_bytes)
        clock = "/session_tick" if source.get("mode") == "session" else "/tick"
        source["assertions"].append({"path": clock, "op": "eq", "value": source["ticks"] + 1})
        try:
            save(test_path, source)
            self.build_still_fresh("false_declared_regression")
            failed_suite = self.discover_suite()
            negative = copy.deepcopy(request)
            negative["request_id"] = "failed-declared-prepare"
            negative["suite"]["suite_id"] = failed_suite["suite_id"]
            candidate = self.prepare_fixed(negative)
            evaluation = self.evaluate("failed-declared", candidate)
            require(evaluation["passed"] is False,
                    "A failing declared regression must fail the whole candidate")
            cases = {case["name"]: case for case in evaluation["cases"]}
            require(cases[failed_suite["cases"][0]["name"]]["candidate"]["passed"] is False,
                    "The deliberately false declared assertion did not fail")
            require(all(cases["preview"][side]["passed"] is True
                        for side in ("baseline", "candidate")),
                    "The extra preview must pass to establish mandatory regression enforcement")
            rejection = self.request("change", {
                "operation": "publish", "candidate_id": candidate["candidate_id"],
                "evaluation_id": evaluation["evaluation_id"],
                "request_id": "failed-declared-publish",
            }, failure="change_tests_failed")
            self.report["failed_declared_case"] = {
                "suite": failed_suite, "candidate": candidate,
                "evaluation": evaluation, "publication_rejection": rejection,
            }
        finally:
            test_path.write_bytes(original_bytes)
        require(snapshot_files(self.project) == original_files,
                "Rejected mandatory regression changed authored game files")
        self.check("A false declared regression blocks publication despite a passing additional preview")

    def run(self):
        build = self.call("build", "--project", self.project, "--profile", self.args.profile)
        self.report["build"] = {key: build[key] for key in
                                ("build_id", "source_hash", "identities", "native", "web")}
        original = snapshot_files(self.project)
        save(self.output / "project-files-before.json", original)
        writes, extra_cases = self.candidate()
        require([case["name"] for case in extra_cases] == ["preview"],
                "The proof adds only one preview to the complete required suite")
        observation, guards = self.observe()
        suite = self.discover_suite()
        self.report["suite"] = suite
        request = {
            "operation": "prepare", "request_id": "reviewed-suite-prepare",
            "observation": observation, "validation_catalog": guards["validation_catalog"],
            "read_set": guards["read_set"], "writes": writes,
            "world_roots": guards["world_roots"], "cases": extra_cases,
            "suite": {"suite_id": suite["suite_id"], "timeout_ms": 300000},
        }
        # These first declared cases are not included by Rust source. Other test
        # JSON (Action mission and Tactics campaign) is a compiled dependency.
        witness = suite["cases"][0]
        expected_witness = "tests/traversal.scenario.json" if self.args.game == "action" else "tests/movement.scenario.json"
        require(witness["path"] == expected_witness,
                "Review the fixture before selecting a different test-source witness")
        test_path = self.project / witness["path"]
        test_bytes = test_path.read_bytes()
        self.check_prepare_guards(request, test_path, test_bytes, original)
        if self.args.game == "tactics":
            self.check_failing_declared_case(request, test_path, test_bytes, original)

        candidate = self.prepare_fixed(request)
        expected_names = [case["name"] for case in suite["cases"]] + ["preview"]
        require([case["name"] for case in candidate["cases"]] == expected_names,
                "Preparation must include every required case before the extra preview")
        self.report["candidate"] = candidate
        evaluation = self.evaluate("reviewed-suite", candidate)
        self.report["evaluation"] = evaluation
        require(evaluation["passed"] is True,
                "All declared candidate regressions and preview must pass")
        require([case["name"] for case in evaluation["cases"]] == expected_names,
                "Evaluation omitted or reordered a mandatory regression")
        require(all(case[side]["passed"] is True for case in evaluation["cases"]
                    for side in ("baseline", "candidate")),
                "The positive proof requires every baseline and candidate case to pass")
        self.check("Every manifest regression plus the authored preview passes on both baseline and candidate")

        bundle = self.change("bundle", candidate_id=candidate["candidate_id"],
                             evaluation_id=evaluation["evaluation_id"])
        self.report["bundle"] = bundle
        raw = Path(bundle["artifact"]).read_bytes()
        require(len(raw) <= 128 * 1024 * 1024, "The full retained bundle exceeds the artifact bound")
        require(base.digest(raw) == bundle["sha256"], "The retained bundle checksum does not verify")
        self.report["bundle_bytes"] = len(raw)
        full = json.loads(raw)
        preview = next(case for case in full["evaluation"]["evidence"]["cases"] if case["name"] == "preview")
        before, after = (preview[side]["result"]["snapshot"] for side in ("baseline", "candidate"))
        before_scalar = base.pointer(before, self.runtime_pointer)
        after_scalar = base.pointer(after, self.runtime_pointer)
        require(after_scalar == self.runtime_expected and after_scalar != before_scalar,
                "The runtime did not consume the gameplay edit")
        require(before["state_hash"] != after["state_hash"],
                "The before/after authoritative state must differ")
        self.report["runtime_scalar"]["baseline"] = before_scalar
        self.report["presentation_evidence"] = base.verify_presentation(self.report, full)
        self.check("The bounded immutable bundle retains exact gameplay and native presentation evidence")

        try:
            test_path.write_bytes(test_bytes + b"\n")
            self.build_still_fresh("changed_test_before_publication")
            self.report["stale_suite_publish_rejection"] = self.request("change", {
                "operation": "publish", "candidate_id": candidate["candidate_id"],
                "evaluation_id": evaluation["evaluation_id"],
                "request_id": "changed-tests-publish",
            }, failure="change_suite_conflict")
            expected_files = {**original, witness["path"]: base.digest(test_bytes + b"\n")}
            require(snapshot_files(self.project) == expected_files,
                    "Rejected publication changed files beyond the deliberate test witness")
        finally:
            test_path.write_bytes(test_bytes)
        require(snapshot_files(self.project) == original,
                "Restoring the witness did not restore the original decision basis")
        self.check("Changed test bytes reject publication even with the same fresh compiled build")

        publication_request = {
            "operation": "publish", "candidate_id": candidate["candidate_id"],
            "evaluation_id": evaluation["evaluation_id"], "request_id": "reviewed-suite-publish",
        }
        publication = self.request("change", publication_request)
        require(self.request("change", publication_request) == publication,
                "Publication retry must return the identical durable receipt")
        self.report["publication"] = publication
        for path in writes:
            tested = full["candidate"]["overlay"]["after"][path]
            expected = tested.encode("utf-8") if isinstance(tested, str) else bytes(tested)
            require((self.project / path).read_bytes() == expected,
                    "Publication bytes differ from the tested candidate")
        status = self.request("transact", {"operation": "status", "request_id": "reviewed-suite-publish"})
        require(status == publication["transaction"], "Publication must share the durable transaction journal")
        self.check("Restoring exact test bytes permits tested publication and its exact retry")
        self.report["undo"] = self.undo("undo-reviewed-suite-change", publication["transaction"])
        require(snapshot_files(self.project) == original,
                "Grouped undo must restore every original authored byte")
        require(snapshot_files(self.source) == self.original, "The original game was modified")
        self.report["original_unchanged"] = True
        save(self.output / "project-files-after-undo.json", snapshot_files(self.project))
        self.check("Grouped undo restores the private clone; original game remains unchanged")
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
    harness = SuiteHarness(args)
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
