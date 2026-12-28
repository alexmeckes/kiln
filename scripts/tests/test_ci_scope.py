"""Exercise the PR classifier from the workflow against real Git diffs."""
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest

WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml"


class ChangeScopeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Extract the same dependency-free Python that runs on the pristine runner.
        step = WORKFLOW.read_text(encoding="utf-8").split("id: filter\n", 1)[1]
        script = step.split("python3 - <<'PY'\n", 1)[1]
        cls.classifier = textwrap.dedent(re.split(r"(?m)^\s*PY\s*$", script, 1)[0])

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = Path(directory.name)
        self.git("init", "-q")
        self.commit("code.rs")

    def git(self, *args):
        subprocess.run(
            ["git", "-c", "user.email=test@example.invalid", "-c", "user.name=Test",
             "-c", "commit.gpgsign=false", *args],
            cwd=self.repo, check=True, stdout=subprocess.DEVNULL,
        )

    def commit(self, path):
        file = self.repo / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text("content\n", encoding="utf-8")
        self.git("add", "-A")
        self.git("commit", "-qm", "test")

    def scope(self, event="pull_request", full=False):
        output = self.repo / ".git/output"
        output.write_text("", encoding="utf-8")
        subprocess.run(
            [sys.executable, "-c", self.classifier], cwd=self.repo, check=True,
            stdout=subprocess.DEVNULL,
            env={**os.environ, "GITHUB_OUTPUT": str(output), "EVENT_NAME": event,
                 "PR_FULL_CI_LABEL": str(full).lower()},
        )
        return {key: json.loads(value) for key, value in
                (line.split("=", 1) for line in output.read_text(encoding="utf-8").splitlines())}

    def test_docs_and_full_triggers(self):
        self.assertTrue(self.scope()["full_ci"])  # A missing base cannot skip checks.
        self.commit("docs/résumé.md")
        self.assertFalse(self.scope()["code"])
        for event in ("push", "schedule", "workflow_dispatch", "pull_request"):
            result = self.scope(event, full=event == "pull_request")
            self.assertTrue(result["full_ci"] and result["code"] and result["run_heavy_browser"])
            self.assertEqual(len(result["games_matrix"]), 6)

    def test_code_moved_to_docs_still_runs(self):
        (self.repo / "code.rs").unlink()
        self.commit("docs/code.md")
        self.assertTrue(self.scope()["code"])

    def test_leading_space_is_part_of_the_path(self):
        self.commit(" docs/actually-code.rs")
        self.assertTrue(self.scope()["code"])

    def test_replay_and_browser_changes(self):
        self.commit("crates/engine_cli_playtest/src/replay.rs")
        result = self.scope()
        self.assertEqual(result["games_matrix"], ["action-game", "sky-citadel"])
        self.assertFalse(result["full_ci"])
        self.commit("crates/engine_cli_sim/src/why.rs")
        self.assertIn("sky-citadel", self.scope()["games_matrix"])
        self.commit("web/app/replay.js")
        result = self.scope()
        self.assertTrue(result["run_heavy_browser"])
        self.assertIn("sky-citadel", result["games_matrix"])


class VerificationPolicyTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("bash"), "requires bash")
    def test_rust_shards_run_the_same_tests_and_doctests_with_either_runner(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        for shard in ("core", "cli", "heavy"):
            job = workflow.split(f"\n  sdk-tests-{shard}:\n", 1)[1].split("\n\n", 1)[0]
            command = textwrap.dedent(job.split("run: |\n", 1)[1].split("\n      - ", 1)[0])
            # Record actual expanded commands. Hide the host's cargo-nextest.
            stub = "PATH=''\ncargo() { echo \"cargo $*\"; }\n"
            docs = []
            for nextest in (True, False):
                with self.subTest(shard=shard, nextest=nextest):
                    setup = stub + ("cargo-nextest() { :; }\n" if nextest else "")
                    result = subprocess.check_output(["bash", "-ec", setup + command], text=True)
                    tests, doc = [line for line in result.splitlines() if line.startswith("cargo ")]
                    runner = "cargo nextest run --profile ci" if nextest else "cargo test"
                    self.assertTrue(tests.startswith(runner + " --tests "), tests)
                    self.assertIn("--locked", tests.split())
                    self.assertEqual(doc, tests.replace(runner + " --tests", "cargo test --doc", 1))
                    docs.append(doc)
            self.assertEqual(len(set(docs)), 1)
            if shard == "heavy":
                self.assertIn("-p engine_physics", command)
                self.assertNotIn("engine_platform_host", command)
                self.assertIn("cargo test --tests -p engine_platform_host --locked", job)
                self.assertIn("cargo test --doc -p engine_platform_host --locked", job)

    def test_summary_rules_match_the_workflows(self):
        path = WORKFLOW.parents[2] / "scripts/check-ci-summary.py"
        spec = importlib.util.spec_from_file_location("check_ci_summary", path)
        summary = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(summary)
        names = {"ci": "verification-summary", "desktop": "desktop-exports-summary",
                 "mobile": "mobile-exports-summary"}
        for name, rules in summary.WORKFLOWS.items():
            with self.subTest(name=name):
                workflow = WORKFLOW.with_name(name + ".yml").read_text(encoding="utf-8")
                parts = re.split(r"(?m)^  ([a-z-]+):\n", workflow.split("\njobs:\n", 1)[1])
                jobs = dict(zip(parts[1::2], parts[2::2]))
                gate = jobs.pop(names[name])
                self.assertIn(f"\n    if: always()\n", gate)
                self.assertIn(f"--workflow {name}\n", gate)
                needs = re.search(r"needs: \[([^\]]+)\]", gate).group(1).split(", ")
                self.assertEqual(set(needs), set(jobs))
                self.assertEqual(set(jobs), {"changes", *rules})
                for job, (condition, _) in rules.items():
                    found = re.search(r"(?m)^    if: (.+)$", jobs[job])
                    self.assertEqual(found and found.group(1), condition, job)

    def test_only_supersede_pr_runs(self):
        for name in ("ci", "desktop", "mobile"):
            with self.subTest(name=name):
                workflow = WORKFLOW.with_name(name + ".yml").read_text(encoding="utf-8")
                concurrency = workflow.split("\nconcurrency:\n", 1)[1].split("\njobs:", 1)[0]
                group = next(line for line in concurrency.splitlines() if "group:" in line)
                for field in ("github.workflow", "github.event_name", "github.ref"):
                    self.assertIn(field, group)
                self.assertIn(
                    "cancel-in-progress: ${{ github.event_name == 'pull_request' }}",
                    concurrency,
                )

    @unittest.skipUnless(shutil.which("bash") and shutil.which("jq"), "requires bash and jq")
    def test_summary_tracks_all_suites_even_without_history_access(self):
        jobs = WORKFLOW.read_text(encoding="utf-8").split("\njobs:\n", 1)[1]
        summary = jobs.split("\n  verification-summary:\n", 1)[1]
        needs = re.search(r"needs: \[([^\]]+)\]", summary).group(1).split(", ")
        suites = set(re.findall(r"^  ([a-z-]+):$", jobs, re.MULTILINE))
        self.assertEqual(set(needs), suites - {"verification-summary"})
        command = textwrap.dedent(summary.split("run: |\n", 1)[1])
        # Exercise the runner script with Actions API access unavailable.
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "summary.md"
            for outcome in ("success", "failure", "skipped"):
                with self.subTest(outcome=outcome):
                    results = {key: {"result": "success"} for key in needs}
                    results["games"]["result"] = outcome
                    path.write_text("", encoding="utf-8")
                    run = subprocess.run(
                        ["bash", "-eo", "pipefail", "-c", "gh() { return 1; }\n" + command],
                        cwd=WORKFLOW.parents[2],
                        env={"PATH": os.environ["PATH"], "GITHUB_SHA": "a" * 40,
                             "EVENT_NAME": "push",
                             "GITHUB_STEP_SUMMARY": str(path), "RESULTS": json.dumps(results)},
                        capture_output=True, text=True,
                    )
                    self.assertEqual(run.returncode, int(outcome != "success"), run.stderr)
                    report = path.read_text(encoding="utf-8")
                    self.assertIn("a" * 40, report)
                    self.assertIn(f"| games | {outcome} |", report)
                    self.assertIn("No previous successful main push", report)
