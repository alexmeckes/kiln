#!/usr/bin/env python3
"""Prove a complete project regression suite through a detached change job.

Freeze and rebuild the SDK first. This harness owns a fresh private Lumen Tactics
copy and reuses the suite harness's guarded authoring/cache isolation helpers.
Faulted callbacks and coordinator death are separate Rust integration tests.
Recorded start/status latency is one local observation, not a performance claim.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import time


ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location(
    "change_suite_proof", ROOT / "scripts/check-change-suites.py")
suite = importlib.util.module_from_spec(spec)
spec.loader.exec_module(suite)
base = suite.base
require, save, snapshot_files = base.require, base.save, base.snapshot_files


class JobHarness(suite.SuiteHarness):
    def __init__(self, args):
        super().__init__(args)
        self.report.update({
            "format": "engine-change-jobs-proof-v1",
            "scope": "Public detached job admission, progress, exact retries and "
                     "guarded publication of every declared native regression plus preview",
            "status_snapshots": [],
            "latency_scope": "One local dev/release fixture observation, including CLI "
                             "process startup and transport; no general responsiveness "
                             "or productivity conclusion",
        })

    def wait_for_completion(self, started, expected_runs):
        deadline = time.monotonic() + self.args.job_timeout
        previous_completed = 0
        stale_checked = False
        while time.monotonic() < deadline:
            state = self.change("job_status", job_id=started["job_id"])
            self.report["status_snapshots"].append({
                "seconds_since_start": round(time.monotonic() - self.job_started, 3),
                "request_seconds": self.report["commands"][-1]["seconds"],
                "status": state,
            })
            self.report_now()
            require(state["generation"] == 1, "Progress must not change the control generation")
            require(state["progress"]["total_runs"] == expected_runs,
                    "The job must include every baseline/candidate side")
            completed = state["progress"]["completed_runs"]
            require(previous_completed <= completed <= expected_runs,
                    "Committed side progress must be monotonic")
            previous_completed = completed
            if state["runner_active"] and not stale_checked:
                self.report["stale_control_rejection"] = self.request("change", {
                    "operation": "job_resume", "job_id": started["job_id"],
                    "generation": 2, "request_id": "stale-job-control",
                }, failure="change_job_conflict")
                stale_checked = True
            if state["status"] == "completed" and not state["runner_active"]:
                return state
            require(state["status"] not in ("failed", "cancelled", "interrupted"),
                    f"The positive job did not finish: {state}")
            time.sleep(self.args.poll_interval)
        raise AssertionError("Job did not complete within the explicit harness deadline")

    def run(self):
        build = self.call("build", "--project", self.project, "--profile", self.args.profile)
        self.report["build"] = {key: build[key] for key in
                                ("build_id", "source_hash", "identities", "native", "web")}
        original = snapshot_files(self.project)
        save(self.output / "project-files-before.json", original)
        writes, extra_cases = self.candidate()
        observation, guards = self.observe()
        declared = self.discover_suite()
        self.report["suite"] = declared
        prepare = {
            "operation": "prepare", "request_id": "prepare-background-suite",
            "observation": observation, "validation_catalog": guards["validation_catalog"],
            "read_set": guards["read_set"], "writes": writes,
            "world_roots": guards["world_roots"], "cases": extra_cases,
            "suite": {"suite_id": declared["suite_id"], "timeout_ms": 300000},
        }
        candidate = self.prepare_fixed(prepare)
        require(candidate["candidate_version"] == 3 and candidate["background_jobs"] is True,
                "The rebuilt native host must attest parent-watched bootstrap support")
        names = [case["name"] for case in declared["cases"]] + ["preview"]
        require([case["name"] for case in candidate["cases"]] == names,
                "The background candidate omitted a declared regression")
        self.report["candidate"] = candidate
        self.check("The immutable candidate includes every declared regression plus preview")

        request = {"operation": "job_start", "candidate_id": candidate["candidate_id"],
                   "request_id": "start-background-suite"}
        self.job_started = time.monotonic()
        started = self.request("change", request)
        self.report["job_start"] = started
        self.report["start_request_seconds"] = self.report["commands"][-1]["seconds"]
        require(started["accepted"] is True and started["generation"] == 1,
                "Job start must return the first durable control receipt")
        require(self.request("change", request) == started,
                "Immediate start retry must return the original receipt")
        completed = self.wait_for_completion(started, len(names) * 2)
        self.report["job_status"] = completed
        require(any(item["status"]["runner_active"] for item in self.report["status_snapshots"]),
                "This fixture did not observe status while its full suite was running")
        require("stale_control_rejection" in self.report,
                "The running-job control guard was not exercised")
        expected_ticks = 2 * (declared["total_ticks"] + extra_cases[0]["scenario"]["ticks"])
        require(completed["progress"]["completed_ticks"] == expected_ticks,
                "Completed tick totals omit a declared case")
        require(completed["progress"]["failed_runs"] == 0
                and completed["progress"]["interrupted_runs"] == 0,
                "The positive suite contains failed or interrupted sides")
        evaluation = completed["result"]
        require(evaluation["passed"] is True, "The candidate must pass every fixed case")
        require([case["name"] for case in evaluation["cases"]] == names,
                "Completed evaluation changed the fixed case list")
        require(all(case[side]["passed"] for case in evaluation["cases"]
                    for side in ("baseline", "candidate")),
                "Both sides of every declared case must pass in this fixture")
        require(snapshot_files(self.project) == original,
                "Background evaluation changed authored content")
        require(self.request("change", request) == started,
                "A completed job must still return the original queued receipt")
        self.report["evaluation"] = evaluation
        latencies = [item["request_seconds"] for item in self.report["status_snapshots"]]
        self.report["status_request_seconds"] = {
            "count": len(latencies), "minimum": min(latencies), "maximum": max(latencies),
        }
        self.check("Status remains accessible during the complete suite; progress and retries preserve generation 1")

        bundle = self.change("bundle", candidate_id=candidate["candidate_id"],
                             evaluation_id=completed["evaluation_id"])
        self.report["bundle"] = bundle
        raw = Path(bundle["artifact"]).read_bytes()
        require(base.digest(raw) == bundle["sha256"] and len(raw) <= 128 * 1024 * 1024,
                "The immutable bundle must verify within its artifact bound")
        full = json.loads(raw)
        require(full["candidate"]["version"] == 3,
                "This proof requires the parent-watched candidate protocol")
        self.report["bundle_bytes"] = len(raw)
        preview = next(case for case in full["evaluation"]["evidence"]["cases"]
                       if case["name"] == "preview")
        before, after = (preview[side]["result"]["snapshot"] for side in ("baseline", "candidate"))
        before_scalar = base.pointer(before, self.runtime_pointer)
        after_scalar = base.pointer(after, self.runtime_pointer)
        require(after_scalar == self.runtime_expected and after_scalar != before_scalar,
                "The runtime did not consume the proposed gameplay edit")
        self.report["runtime_scalar"]["baseline"] = before_scalar
        self.report["presentation_evidence"] = base.verify_presentation(self.report, full)
        self.check("The completed job exposes ordinary bounded evidence and a matching immutable bundle")

        publication_request = {
            "operation": "publish", "candidate_id": candidate["candidate_id"],
            "evaluation_id": completed["evaluation_id"], "request_id": "publish-background-suite",
        }
        publication = self.request("change", publication_request)
        require(self.request("change", publication_request) == publication,
                "Publication retry must return the exact transaction receipt")
        for path in writes:
            tested = full["candidate"]["overlay"]["after"][path]
            expected = tested.encode("utf-8") if isinstance(tested, str) else bytes(tested)
            require((self.project / path).read_bytes() == expected,
                    "Publication bytes differ from the background-tested candidate")
        journal = self.request("transact", {
            "operation": "status", "request_id": publication_request["request_id"],
        })
        require(journal == publication["transaction"],
                "Background evidence publication must use the shared transaction journal")
        require(self.request("change", request) == started,
                "Recorded job admission remains retrievable after publication")
        self.report["publication"] = publication
        self.check("Exact tested bytes publish through the shared journal with stable retries")

        self.report["undo"] = self.undo("undo-background-suite", publication["transaction"])
        require(snapshot_files(self.project) == original,
                "Grouped undo must restore every original authored byte")
        require(snapshot_files(self.source) == self.original,
                "The original game must remain unchanged")
        self.report["original_unchanged"] = True
        save(self.output / "project-files-after-undo.json", snapshot_files(self.project))
        self.check("Grouped undo restores the private clone and preserves the original game")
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
    parser.add_argument("--job-timeout", type=int, default=300)
    parser.add_argument("--poll-interval", type=float, default=1)
    args = parser.parse_args()
    require(args.job_timeout > 0 and args.poll_interval >= 0.1,
            "Use a positive job timeout and a poll interval of at least 0.1 seconds")
    harness = JobHarness(args)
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
