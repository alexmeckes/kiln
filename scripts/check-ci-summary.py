#!/usr/bin/env python3
"""Decide the one summary check per CI workflow, which always reports.

`--workflow NAME` reads `EVENT_NAME` and `RESULTS` (`toJSON(needs)`) and fails
unless every needed job succeeded. A pull request may also skip a job whose
`if:` condition is false for the `changes` job's outputs.

`--match-paths` is the `changes` job of the export workflows: it reads
`EVENT_NAME` and `PATHS` (one pattern per line) and writes `relevant=true|false`
to `GITHUB_OUTPUT`.

Standard library only. `--self-test` runs offline.
"""
import argparse
import json
import os
import re
import subprocess
import sys


def _is(outputs, name):
    value = outputs.get(name)
    if value not in ("true", "false"):
        raise ValueError(f"changes output {name!r} is {value!r}, not 'true' or 'false'")
    return value == "true"


# Each entry is a job's `if:` text and the same condition over the outputs of
# `changes`. scripts/tests/test_ci_scope.py keeps the text equal to the workflow.
ALWAYS = (None, lambda o: True)
CODE = ("needs.changes.outputs.code == 'true'", lambda o: _is(o, "code"))
HEAVY = (
    "needs.changes.outputs.code == 'true' && (needs.changes.outputs.full_ci == 'true' "
    "|| needs.changes.outputs.run_heavy_browser == 'true')",
    lambda o: _is(o, "code") and (_is(o, "full_ci") or _is(o, "run_heavy_browser")),
)
RELEVANT = ("needs.changes.outputs.relevant == 'true'", lambda o: _is(o, "relevant"))

WORKFLOWS = {
    "ci": {
        "sdk-lint": ALWAYS,
        "sdk-tests-core": CODE,
        "sdk-tests-cli": CODE,
        "sdk-tests-heavy": CODE,
        "build-cli": CODE,
        "sdk-conformance": CODE,
        "sdk-browser": CODE,
        "project-workflow": HEAVY,
        "games": CODE,
        "action-game-browser": HEAVY,
        "engine-lab-browser": HEAVY,
    },
    "desktop": {"build-web": RELEVANT, "native-package": RELEVANT},
    "mobile": {"ios-simulator": RELEVANT, "android-dev-apk": RELEVANT},
}


def problems(workflow, event, needs):
    """Return why this run must not pass; an empty list means it may."""
    rules = WORKFLOWS[workflow]
    expected = {"changes", *rules}
    if set(needs) != expected:
        return [f"needed jobs differ from the rules: {sorted(set(needs) ^ expected)}"]
    results = {job: needs[job].get("result") for job in needs}
    if results["changes"] != "success":
        return [f"changes: {results['changes']}"]
    outputs = needs["changes"].get("outputs") or {}
    found = []
    for job, (_, runs) in rules.items():
        result = results[job]
        if result == "success":
            continue
        if result == "skipped" and event == "pull_request":
            try:
                if not runs(outputs):
                    continue
            except ValueError as error:
                found.append(f"{job}: skipped, and {error}")
                continue
        found.append(f"{job}: {result}")
    return found


def pattern_regex(pattern):
    """Translate the subset of GitHub path filters used here: `**`, `*`, literals."""
    if any(char in pattern for char in "?+[]!"):
        raise ValueError(f"unsupported path pattern: {pattern!r}")
    parts = re.split(r"(\*\*|\*)", pattern)
    wildcards = {"**": ".*", "*": "[^/]*"}
    return re.compile("".join(wildcards.get(p, re.escape(p)) for p in parts), re.DOTALL)


def relevant(patterns, changed):
    regexes = [pattern_regex(pattern) for pattern in patterns]
    return any(regex.fullmatch(path) for path in changed for regex in regexes)


def changed_paths():
    """Paths of the checked-out pull request merge commit, or None if unknown."""
    base = subprocess.run(
        ["git", "rev-parse", "--verify", "HEAD^1"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    if base.returncode != 0:
        return None
    # Both sides of a rename, NUL separated so unusual names stay intact.
    diff = subprocess.check_output(
        ["git", "diff", "--no-renames", "--name-only", "-z", "HEAD^1", "HEAD"]
    )
    return [os.fsdecode(path) for path in diff.split(b"\0") if path] or None


def match_paths():
    patterns = os.environ["PATHS"].split()
    if not patterns:
        raise SystemExit("PATHS is empty")
    run = True
    if os.environ["EVENT_NAME"] == "pull_request":
        changed = changed_paths()
        # An unreadable or empty diff runs the jobs rather than skipping them.
        run = changed is None or relevant(patterns, changed)
    value = "true" if run else "false"
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        out.write(f"relevant={value}\n")
    print(f"relevant={value}")


def summarize(workflow):
    needs = json.loads(os.environ["RESULTS"])
    for job, value in needs.items():
        print(f"{job}: {value.get('result')}")
    found = problems(workflow, os.environ["EVENT_NAME"], needs)
    for problem in found:
        print(f"::error::{problem}")
    return 1 if found else 0


def self_test():
    import unittest

    def needs(workflow, outputs, **results):
        jobs = {job: {"result": "success"} for job in ("changes", *WORKFLOWS[workflow])}
        jobs["changes"]["outputs"] = outputs
        for job, result in results.items():
            jobs[job.replace("_", "-")]["result"] = result
        return jobs

    full = {"code": "true", "full_ci": "true", "run_heavy_browser": "true"}
    fast = {"code": "true", "full_ci": "false", "run_heavy_browser": "false"}
    docs = {"code": "false", "full_ci": "false", "run_heavy_browser": "false"}
    heavy_skips = dict.fromkeys(
        ("project_workflow", "action_game_browser", "engine_lab_browser"), "skipped"
    )
    code_skips = {
        job.replace("-", "_"): "skipped"
        for job, rule in WORKFLOWS["ci"].items()
        if rule is not ALWAYS
    }

    class Decisions(unittest.TestCase):
        def test_success(self):
            for event in ("pull_request", "push"):
                self.assertEqual(problems("ci", event, needs("ci", full)), [])

        def test_failure_and_cancelled(self):
            for result in ("failure", "cancelled"):
                for job in ("changes", "sdk_lint", "games"):
                    with self.subTest(result=result, job=job):
                        run = needs("ci", full, **{job: result})
                        self.assertTrue(problems("ci", "pull_request", run))
                # Even a job the outputs would let a pull request skip.
                run = needs("ci", fast, project_workflow=result)
                self.assertTrue(problems("ci", "pull_request", run))

        def test_explained_skips(self):
            run = needs("ci", fast, **heavy_skips)
            self.assertEqual(problems("ci", "pull_request", run), [])
            for name in ("desktop", "mobile"):
                skips = {job.replace("-", "_"): "skipped" for job in WORKFLOWS[name]}
                run = needs(name, {"relevant": "false"}, **skips)
                self.assertEqual(problems(name, "pull_request", run), [])

        def test_unexplained_skips(self):
            for job in ("sdk_lint", "games"):
                run = needs("ci", fast, **{job: "skipped"})
                self.assertTrue(problems("ci", "pull_request", run))
            heavy = dict(fast, run_heavy_browser="true")
            run = needs("ci", heavy, project_workflow="skipped")
            self.assertTrue(problems("ci", "pull_request", run))
            run = needs("mobile", {"relevant": "true"}, android_dev_apk="skipped")
            self.assertTrue(problems("mobile", "pull_request", run))
            self.assertTrue(problems("ci", "pull_request", needs("ci", {}, games="skipped")))

        def test_docs_only_pull_request(self):
            run = needs("ci", docs, **code_skips)
            self.assertEqual(problems("ci", "pull_request", run), [])
            run = needs("ci", docs, sdk_lint="skipped", **code_skips)
            self.assertTrue(problems("ci", "pull_request", run))

        def test_full_ci_allows_no_skips(self):
            for job in code_skips:
                with self.subTest(job=job):
                    run = needs("ci", full, **{job: "skipped"})
                    self.assertTrue(problems("ci", "pull_request", run))

        def test_other_events_require_success(self):
            for event in ("push", "schedule", "workflow_dispatch"):
                self.assertTrue(problems("ci", event, needs("ci", docs, **heavy_skips)))

        def test_needs_must_match_rules(self):
            run = needs("ci", full)
            del run["games"]
            self.assertTrue(problems("ci", "pull_request", run))

        def test_path_patterns(self):
            patterns = ["web/**", "Cargo.toml", "scripts/verify/check-desktop*"]
            for path in ("web/a/b.js", "Cargo.toml", "scripts/verify/check-desktop-x.py"):
                self.assertTrue(relevant(patterns, ["docs/a.md", path]), path)
            for path in ("webby/a.js", "crates/x/Cargo.toml", "scripts/verify/check-desktop/x"):
                self.assertFalse(relevant(patterns, [path]), path)
            with self.assertRaises(ValueError):
                relevant(["!web/**"], [])

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(Decisions)
    return 0 if unittest.TextTestRunner().run(suite).wasSuccessful() else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--workflow", choices=sorted(WORKFLOWS))
    mode.add_argument("--match-paths", action="store_true")
    mode.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if args.match_paths:
        match_paths()
        return 0
    return summarize(args.workflow)


if __name__ == "__main__":
    sys.exit(main())
