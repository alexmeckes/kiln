"""Exercise the PR classifier from the workflow against real Git diffs."""
import importlib.util
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from unittest.mock import patch

WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml"
ROOT = WORKFLOW.parents[2]
SIMULATION = runpy.run_path(str(ROOT / "scripts/check-determinism-math.py"))["SIMULATION_CRATES"]
SUMMARY_PATH = ROOT / "scripts/check-ci-summary.py"
SPEC = importlib.util.spec_from_file_location("check_ci_summary", SUMMARY_PATH)
summary = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(summary)
PARTS = re.split(r"(?m)^  ([a-z-]+):\n", WORKFLOW.read_text(encoding="utf-8").split("\njobs:\n", 1)[1])
JOBS = dict(zip(PARTS[1::2], PARTS[2::2]))
BASH = shutil.which("bash")
if os.name == "nt" and shutil.which("git"):
    git_bash = Path(shutil.which("git")).parents[1] / "bin/bash.exe"
    if git_bash.is_file():
        BASH = str(git_bash)


def matrix(job):
    return re.search(r"^        shard: \[([^\]]+)\]", JOBS[job], re.M).group(1).split(", ")


class ChangeScopeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Extract the same dependency-free Python that runs on the pristine runner.
        step = WORKFLOW.read_text(encoding="utf-8").split("id: filter\n", 1)[1]
        script = step.split("python3 - <<'PY'\n", 1)[1]
        cls.classifier = textwrap.dedent(re.split(r"(?m)^\s*PY\s*$", script, maxsplit=1)[0])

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
        self.assertTrue(self.scope()["run_determinism_arm"])
        self.git("commit", "--allow-empty", "-qm", "empty")
        self.assertTrue(self.scope()["run_determinism_arm"])
        self.commit("docs/résumé.md")
        self.assertFalse(self.scope()["code"])
        self.assertFalse(self.scope()["run_determinism_arm"])
        for event in ("push", "schedule", "workflow_dispatch", "pull_request"):
            result = self.scope(event, full=event == "pull_request")
            self.assertTrue(result["full_ci"] and result["code"] and result["run_heavy_browser"]
                            and result["run_windows_cli"] and result["run_determinism_arm"])
            self.assertEqual(len(result["games_matrix"]), 6)
            self.assertCountEqual(["action-game", "engine-lab", *result["other_games"]],
                                  result["games_matrix"])

    def test_arm_simulation_inputs_and_renames(self):
        for path in (
            *(f"crates/{crate}/src/lib.rs" for crate in SIMULATION),
            "crates/engine_model/Cargo.toml", "crates/engine_features/tests/fixtures/game.json",
            "crates/engine_ui/build.rs", "crates/engine_features/assets/fonts/Roboto.ttf",
            "crates/engine_runtime/examples/determinism_replays.rs",
            "crates/engine_runtime/examples/support/determinism_physics.rs",
            "crates/engine_runtime/examples/support/determinism_expected.json",
            "crates/vendor/rapier3d-0.36.0/src/lib.rs", "crates/vendor/rapier2d-0.36.0/Cargo.toml",
            "crates/vendor/parry3d-0.31.1/src/lib.rs", "crates/vendor/mold-runtime-0.1.0/src/lib.rs",
            "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/config.toml",
            "scripts/node-fixture-bindings.mjs", "scripts/verify/check-determinism-replays.py",
            "scripts/verify/run-determinism-replays.mjs",
        ):
            self.commit(path)
            self.assertTrue(self.scope()["run_determinism_arm"], path)
        for path in ("web/app/edit.js", "crates/engine_render/src/lib.rs",
                     "crates/engine_cli/src/lib.rs", "crates/engine_web/Cargo.toml",
                     "crates/engine_assets/examples/bench.rs", "crates/engine_core/tests/it.rs",
                     "crates/engine_core/Cargo.toml.bak", "crates/engine_core/build.rs.txt",
                     "crates/vendor/tiny_http-0.12.0/src/lib.rs", "crates/engine_core/README.md",
                     "scripts/check-docs.py", "docs/ci.md"):
            self.commit(path)
            self.assertFalse(self.scope()["run_determinism_arm"], path)
        source = self.repo / "crates/engine_model/src/lib.rs"
        moved = self.repo / "docs/part one.md"
        for old, new in ((source, moved), (moved, source)):
            old.rename(new)
            self.git("add", "-A")
            self.git("commit", "-qm", "rename")
            self.assertTrue(self.scope()["run_determinism_arm"])

    def test_arm_tracks_external_replay_inputs(self):
        source = self.repo / "crates/engine_runtime/examples/support/determinism_animation.rs"
        source.parent.mkdir(parents=True)
        source.write_text('include_str!(\n    "../../../../examples/rig.scene.json"\n);\n'
                          'include_bytes!("../../../../test-assets/rig.bin");\n')
        self.git("add", "-A")
        self.git("commit", "-qm", "reuse external fixture")
        self.assertTrue(self.scope()["run_determinism_arm"])
        self.commit("examples/rig.scene.json")
        self.assertTrue(self.scope()["run_determinism_arm"])
        self.commit("test-assets/rig.bin")
        self.assertTrue(self.scope()["run_determinism_arm"])
        self.commit("examples/unrelated.scene.json")
        self.assertFalse(self.scope()["run_determinism_arm"])

    def test_lab_scope(self):
        self.commit("web/app/edit.js")
        result = self.scope()
        self.assertTrue(result["run_heavy_browser"])
        self.assertEqual(result["games_matrix"], ["action-game"])
        self.assertEqual(result["other_games"], [])
        self.commit("examples/engine-lab/src/lib.rs")
        result = self.scope()
        self.assertFalse(result["run_heavy_browser"])
        self.assertEqual(result["games_matrix"], ["action-game", "engine-lab"])
        self.assertEqual(result["other_games"], [])

    def test_classifier_to_summary_and_disjoint_game_rows(self):
        all_games = ["action-game", "workshop-game", "tactics-game", "engine-lab",
                     "neon-swarm", "sky-citadel"]
        for path, selected, heavy, windows in (
            ("README.md", [], False, False),
            ("crates/core.rs", ["action-game"], False, False),
            ("crates/engine_render/src/lib.rs", ["action-game"], False, False),
            ("crates/engine_web/src/lib.rs", ["action-game"], True, False),
            ("crates/engine_cli/src/lib.rs", ["action-game"], False, True),
            ("crates/engine_cli_core/src/fs.rs", ["action-game"], False, True),
            ("scripts/format-rust.mjs", ["action-game"], False, True),
            ("scripts/browser/run-suite.mjs", ["action-game"], True, True),
            ("Cargo.lock", ["action-game"], False, True),
            ("rust-toolchain.toml", ["action-game"], False, True),
            (".config/nextest.toml", ["action-game"], False, True),
            ("examples/engine-lab/game/test.rs", ["action-game", "engine-lab"], False, False),
            ("examples/tactics-game/game/test.rs", ["action-game", "tactics-game"], False, False),
            ("web/app/replay.js", ["action-game", "sky-citadel"], True, False),
            (".github/workflows/ci.yml", ["action-game"], True, True),
            ("docs/full.md", all_games, True, True),
        ):
            self.commit(path)
            result = self.scope(full=selected == all_games)
            outputs = {k: json.dumps(v, separators=(",", ":")) for k, v in result.items()}
            rules = summary.WORKFLOWS["ci"]
            active = {job for job, (_, runs) in rules.items() if runs(outputs)}
            self.assertEqual("action-fixture" in active, heavy)
            self.assertEqual("lab-release" in active, heavy or "engine-lab" in selected)
            self.assertEqual("project-workflow" in active, heavy)
            self.assertEqual(summary.WINDOWS in active, windows)
            self.assertEqual("sdk-browser" in active, result["code"])
            rows = (["action-game"] if "games" in active else [])
            if "games-lab" in active:
                rows.append("engine-lab")
            if "games-other" in active:
                rows.extend(result["other_games"])
            self.assertCountEqual(rows, selected)
            needs = {job: {"result": "success" if job in active else "skipped"} for job in rules}
            needs["changes"] = {"result": "success", "outputs": outputs}
            self.assertEqual(summary.problems("ci", "pull_request", needs), [])
            for job in active:
                dependencies = re.search(r"needs: \[([^\]]+)\]", JOBS[job]).group(1).split(", ")
                self.assertLessEqual(set(dependencies), active | {"changes"}, job)
                with patch.dict(needs[job], result="skipped"):
                    self.assertTrue(summary.problems("ci", "pull_request", needs), job)

    def test_every_code_pr_runs_the_whole_sdk_browser_suite(self):
        # Renderer-only PRs skip the campaign and Lab checks because of this.
        job = JOBS["sdk-browser"]
        self.assertEqual(job.count("scripts/browser/run-suite.mjs --tier full"), 1)
        self.assertNotIn("--filter", job)
        self.assertIn("--shard ${{ matrix.shard }}\n", job)
        self.assertIn("fail-fast: false", job)

        def listed(*args):
            output = subprocess.check_output(
                ["node", "scripts/browser/run-suite.mjs", "--tier", "full", "--list", *args],
                cwd=ROOT, text=True, timeout=20)
            return [line.split()[0] for line in output.splitlines()]

        shards = matrix("sdk-browser")
        halves = [listed("--shard", shard) for shard in shards]
        self.assertTrue(all(halves))
        self.assertCountEqual(sum(halves, []), listed())
        for shard in shards:
            command = summary.reproduce(f"sdk-browser ({shard})")[0]
            self.assertTrue(command.endswith(f" --shard {shard}"), command)
            self.assertIn(command.removesuffix(shard), job)
        bad = subprocess.run(["node", "scripts/browser/run-suite.mjs", "--list", "--shard", "other"],
                             cwd=ROOT, capture_output=True, text=True, timeout=20)
        self.assertEqual(bad.returncode, 2)

    def test_the_sdk_browser_half_that_compiles_rust_saves_the_archive(self):
        steps = JOBS["sdk-browser"].split("\n      - ")[1:]
        rest = [step for step in steps if "if: matrix.shard == 'rest'\n" in step]
        for text in ("check-conformance.mjs", "check-gameplay-contracts.mjs",
                     "actions/save-compile-cache"):
            self.assertEqual(sum(text in step for step in rest), 1, text)
        self.assertTrue(any("build-web.sh" in step for step in steps if step not in rest))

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
    @unittest.skipUnless(BASH, "requires bash")
    def test_rust_shards_run_the_same_tests_and_doctests_with_either_runner(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        for shard in ("core", "cli", "heavy", "cli-windows"):
            job = workflow.split(f"\n  sdk-tests-{shard}:\n", 1)[1].split("\n\n", 1)[0]
            command = textwrap.dedent(job.split("run: |\n", 1)[1].split("\n      - ", 1)[0])
            # Record actual expanded commands. Hide the host's cargo-nextest.
            stub = "GITHUB_OUTPUT=/dev/null\nPATH=''\ncargo() { echo \"cargo $*\"; }\n"
            docs = []
            for nextest in (True, False):
                with self.subTest(shard=shard, nextest=nextest):
                    setup = stub + ("cargo-nextest() { :; }\n" if nextest else "")
                    if shard == "cli-windows" and not nextest:
                        missing = subprocess.run(
                            [BASH, "-ec", setup + 'cargo() { [[ "$1" != nextest ]] || return 127; }\n' + command],
                            capture_output=True, text=True)
                        self.assertEqual(missing.returncode, 127, missing.stderr)
                        continue
                    result = subprocess.check_output([BASH, "-ec", setup + command], text=True)
                    tests, doc = [line for line in result.splitlines() if line.startswith("cargo ")]
                    runner = "cargo nextest run --profile ci" if nextest else "cargo test"
                    self.assertTrue(tests.startswith(runner + " --tests "), tests)
                    self.assertIn("--locked", tests.split())
                    self.assertEqual(doc, tests.replace(runner + " --tests", "cargo test --doc", 1))
                    expected = summary.reproduce(f"sdk-tests-{shard}")[:2]
                    self.assertEqual([tests, doc], [cmd.replace("cargo nextest run --profile ci", runner)
                                                    for cmd in expected])
                    docs.append(doc)
                    failed = subprocess.run(
                        [BASH, "-ec", setup + "cargo() { return 17; }\n" + command],
                        capture_output=True, text=True)
                    self.assertEqual(failed.returncode, 17, failed.stderr)
            self.assertEqual(len(set(docs)), 1)
            if shard == "heavy":
                self.assertIn("-p engine_physics", command)
                self.assertNotIn("engine_platform_host", command)
                self.assertIn("cargo test --tests -p engine_platform_host --locked", job)
                self.assertIn("cargo test --doc -p engine_platform_host --locked", job)

    def test_summary_rules_match_the_workflows(self):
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
                self.assertIn("actions: read", gate)
                self.assertEqual(workflow.count("actions: read"), 1)
                self.assertIn("GH_TOKEN:", gate)
                self.assertNotIn("continue-on-error", workflow)
                for ref in re.findall(r"uses: [^@\s]+@([^\s]+)", workflow):
                    self.assertRegex(ref, r"^[0-9a-f]{40}$")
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
                self.assertIn("github.event_name == 'pull_request' && github.ref || github.run_id", group)
                for field in ("github.workflow", "github.event_name", "github.ref"):
                    self.assertIn(field, group)
                self.assertIn(
                    "cancel-in-progress: ${{ github.event_name == 'pull_request' }}",
                    concurrency,
                )

    def test_summary_tracks_all_suites_even_without_history_access(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "summary.md"
            for workflow, rules in summary.WORKFLOWS.items():
                for outcome in ("success", "failure", "skipped", "cancelled"):
                    with self.subTest(workflow=workflow, outcome=outcome):
                        job = {"ci": "games", "desktop": "native-package",
                               "mobile": "ios-simulator"}[workflow]
                        results = {key: {"result": "success"} for key in ("changes", *rules)}
                        results[job]["result"] = outcome
                        if workflow == "ci":
                            results[summary.WINDOWS]["result"] = "failure"
                            results["sdk-tests-heavy"]["outputs"] = {"runner": "cargo"}
                            results["sdk-tests-core"]["outputs"] = {
                                "runner": "nextest", "report": "ok", "flaky": '["test_x<expr>|y"]'}
                        path.write_text("", encoding="utf-8")
                        run = subprocess.run(
                            [sys.executable, str(SUMMARY_PATH), "--workflow", workflow],
                            env={**os.environ, "GH_TOKEN": "", "GITHUB_SHA": "a" * 40,
                                 "EVENT_NAME": "push", "GITHUB_STEP_SUMMARY": str(path),
                                 "RESULTS": json.dumps(results)},
                            capture_output=True, text=True,
                        )
                        blocked = outcome != "success" or (workflow == "ci" and summary.REQUIRE_WINDOWS_CLI)
                        self.assertEqual(run.returncode, int(blocked), run.stderr)
                        report = path.read_text(encoding="utf-8")
                        self.assertIn("a" * 40, report)
                        self.assertIn(f"| {job} | {outcome} |", report)
                        if outcome != "success":
                            self.assertIn(summary.reproduce(job)[0], report)
                        if workflow == "ci":
                            self.assertIn("No previous successful main push", report)
                            self.assertIn("Flaky on retry", report)
                            self.assertIn("Cargo fallback", report)
                            self.assertIn("test_x&lt;expr&gt;&#124;y", report)
                            self.assertIn("| sdk-tests-cli-windows | failure |", report)
                            self.assertIn("Flaky tests unknown", report)
                            self.assertIn("Advisory failure", report)
                            self.assertIn("0.9.154", report)
                            self.assertIn("::warning::sdk-tests-cli-windows failed", run.stdout)
                            for command in summary.reproduce(summary.WINDOWS):
                                self.assertIn(command, report)
                                self.assertIn(command, run.stdout)

    def test_missing_or_broken_retry_data_is_never_clean(self):
        valid = dict(runner="nextest", report="ok", flaky="[]")
        for job in summary.NEXTEST_JOBS:
            self.assertIn("no flaky tests", summary.retry_note(job, valid))
            for bad in ({}, {"runner": "nextest"}, dict(valid, report="missing"),
                        dict(valid, report="invalid"), dict(valid, runner=""),
                        *(dict(valid, flaky=v) for v in ("", "bad", "null", "{}", "[0]", '[""]'))):
                self.assertIn("Flaky tests unknown", summary.retry_note(job, bad))

    def test_attempt_pagination_retries_and_timing(self):
        times = {"started_at": "2026-01-01T00:00:00Z", "completed_at": "2026-01-01T00:03:00Z"}
        failed = {"id": 31, "run_attempt": 2, "name": "engine-lab-browser (movement)",
                  "conclusion": "failure", **times,
                  "steps": [dict(times, name="Lab <failure>", conclusion="failure")]}
        pages = [{"jobs": [dict(failed, name="old-attempt", run_attempt=1)]}, {"jobs": [failed]}]
        with patch.object(summary, "api", return_value=pages) as api:
            text = "\n".join(summary.job_details("owner/repo", "14", "2", {}))
            api.assert_called_once_with("repos/owner/repo/actions/runs/14/attempts/2/jobs?per_page=100",
                                        paginate=True)
        self.assertNotIn("old-attempt", text)
        for value in ("movement", "Lab &lt;failure&gt;", "--shard movement", "/job/31",
                      "Slowest jobs", "Slowest steps", "180s"):
            self.assertIn(value, text)
        with patch.dict(os.environ, GH_TOKEN="offline", GITHUB_REPOSITORY="owner/repo",
                        GITHUB_RUN_ID="14", GITHUB_RUN_ATTEMPT="1"):
            with patch.object(summary, "api", side_effect=[
                    OSError(), {"created_at": "1970-01-01T00:00:01Z"},
                    {"workflow_runs": [{"id": 42, "updated_at": times["completed_at"]}]}]):
                text = "\n".join(summary.optional_details("ci", {"started": "44"}))
            self.assertIn("43 seconds", text)
            self.assertIn("Last successful main push", text)
            self.assertIn("unavailable", text)
            with patch.object(summary, "api", side_effect=OSError()):
                self.assertIn("No previous", "\n".join(summary.optional_details("ci", {})))

    def test_runners_and_windows_setup(self):
        self.assertCountEqual([key for key, job in JOBS.items() if "cargo nextest run" in job],
                              summary.NEXTEST_JOBS)
        for shard in ("core", "cli", "heavy", "cli-windows"):
            job_id = f"sdk-tests-{shard}"
            job = JOBS[job_id]
            self.assertIn("with-nextest: 'true'", job)
            self.assertIn("flaky: ${{ steps.report.outputs.flaky }}", job)
            self.assertIn("report: ${{ steps.report.outputs.report }}", job)
            self.assertIn("runner: ${{ steps.tests.outputs.runner }}", job)
            self.assertIn("always() && steps.tests.outputs.runner == 'nextest'", job)
            self.assertEqual(job.count("cargo nextest run"), 1)
            self.assertEqual(job.count(f"scripts/ci-nextest-report.py --job {job_id}\n"), 1)
            self.assertLess(job.index("cargo nextest run"), job.index("id: report"))
            if job_id == summary.WINDOWS:
                for text in ("runner=cargo", "command -v", "cargo test --tests", "Record Cargo fallback"):
                    self.assertNotIn(text, job)
            else:
                self.assertIn("always() && steps.tests.outputs.runner == 'cargo'", job)
            self.assertNotIn("continue-on-error", job)
        windows = JOBS[summary.WINDOWS]
        self.assertIn("windows-2025", windows)
        self.assertIn("RUST_MIN_STACK: '8388608'", windows)
        self.assertIn("shell: bash", windows)
        for job in (windows, JOBS["sdk-tests-cli"]):
            self.assertEqual(re.findall(r"^            -p (\w+)$", job, re.M), summary.CLI.split())
            self.assertEqual(len(summary.CLI.split()), 11)

    def test_setup_action_windows_checksum_and_junit(self):
        setup = (ROOT / ".github/actions/setup-rust/action.yml").read_text(encoding="utf-8")
        self.assertTrue("x86_64-pc-windows-msvc" in setup, "Missing Windows nextest archive")
        self.assertIn("cargo-nextest.exe", setup)
        self.assertRegex(setup, r"(?is)windows.{0,700}[0-9a-f]{64}")
        self.assertIn("sha256sum -c", setup)
        self.assertIn("junit.xml", (ROOT / ".config/nextest.toml").read_text(encoding="utf-8"))
        self.assertTrue((ROOT / "scripts/ci-nextest-report.py").is_file())

    def test_game_partition_and_fixture_dependencies(self):
        self.assertIn("needs: [changes, build-cli, lab-release]", JOBS["engine-lab-browser"])
        self.assertIn("steps: *release-steps", JOBS["lab-release"])
        self.assertIn("GAME: engine-lab", JOBS["lab-release"])
        self.assertIn("GAME: action-game", JOBS["action-release"])
        self.assertIn("build-status-release.json,builds", JOBS["action-release"])
        self.assertIn("build-status-dev.json,build-status-release.json,builds} test-results/player",
                      JOBS["action-fixture"])
        self.assertIn("verifySelectedBuild(project, item)", JOBS["action-release"])
        self.assertIn("await verify(release)", JOBS["action-release"])
        for job in ("action-game-browser", "action-browser-checks"):
            self.assertIn("needs: [changes, build-cli, action-fixture]", JOBS[job])
        for job in ("games", "games-lab", "games-other", "action-game-browser",
                    "action-browser-checks", "engine-lab-browser", "sdk-conformance"):
            self.assertIn("fail-fast: false", JOBS[job])
        self.assertIn("game: [action-game]", JOBS["games"])
        self.assertIn("game: [engine-lab]", JOBS["games-lab"])
        self.assertIn("fromJSON(needs.changes.outputs.other_games)", JOBS["games-other"])
        for job in ("games", "games-lab"):
            self.assertIn("phase: [test, export]", JOBS[job])
        self.assertIn("phase: [all]", JOBS["games-other"])
        for phase in ("build", "test", "export"):
            self.assertEqual(WORKFLOW.read_text(encoding="utf-8").count(
                f'check-ci-game.py --game "$GAME" --shard {phase}\n'), 1)
        self.assertIn("run: python3 scripts/verify/check-project-workflow.py\n", JOBS["project-workflow"])
        self.assertTrue((ROOT / "scripts/verify/check-ci-game.py").is_file())

    @unittest.skipUnless(BASH, "requires bash")
    def test_shared_artifact_paths_and_executable_modes(self):
        producer = JOBS["action-release"]
        self.assertIn("name: engine-cli-linux-x86_64\n          path: target/debug/engine", JOBS["build-cli"])
        for job in ("action-release", "sdk-browser", "project-workflow"):
            self.assertIn("name: engine-cli-linux-x86_64\n          path: target/debug\n", JOBS[job])
        for job in ("games", "action-fixture", "action-game-browser", "action-browser-checks",
                    "engine-lab-browser"):
            steps = JOBS[job]
            order = ["*download-cli", "*prepare-cli", "tar -xf fixture.tar", "*verify-publication"]
            self.assertEqual(sorted(order, key=steps.index), order)
        for job in ("games-lab", "games-other"):
            self.assertIn("steps: *game-steps", JOBS[job])
        self.assertIn("name: fixture-${{ env.GAME }}-release", producer)
        self.assertIn("name: fixture-${{ env.GAME }}-release", JOBS["games"])
        self.assertIn("name: fixture-action-game-release", JOBS["action-fixture"])
        self.assertIn("name: fixture-action-game-campaign", JOBS["action-fixture"])
        self.assertIn("name: fixture-${{ env.GAME }}-${{ env.FIXTURE }}", JOBS["action-game-browser"])
        desktop = WORKFLOW.with_name("desktop.yml").read_text(encoding="utf-8")
        self.assertEqual(desktop.count("name: desktop-web-pkg\n          path: web/pkg"), 2)
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            root = Path(tmp)
            cli = root / "target/debug/engine"
            cli.parent.mkdir(parents=True)
            cli.write_bytes(b"#!/bin/sh\nexit 0\n")
            for job in ("action-release", "sdk-browser", "project-workflow"):
                prepare = JOBS[job].split("Prepare shared engine_cli executables\n", 1)[1]
                script = textwrap.dedent(prepare.split("run: |\n", 1)[1].split("      - ", 1)[0])
                subprocess.run([BASH, "-ec", script], cwd=root, check=True)
                self.assertTrue(cli.samefile(cli.with_name("kiln")))
                cli.with_name("kiln").unlink()
            for job in ("action-release", "action-fixture"):
                pack = re.search(r"tar -cf fixture.tar .+", JOBS[job]).group()
                base = "examples/action-game/.engine/"
                files = [base + name for name in ("build-status.json", "build-status-release.json")]
                for profile in (["release", "dev"] if job == "action-fixture" else ["release"]):
                    files.extend(base + f"builds/{profile}/" + name for name in (
                        "inputs.json", "provenance.json", "engine_project", "web/pkg/engine_web_bg.wasm"))
                if job == "action-fixture":
                    files.extend([base + "build-status-dev.json", "test-results/player/export-manifest.json"])
                for name in files:
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(name)
                    path.chmod(0o755)
                target = root / job
                target.mkdir()
                subprocess.run([BASH, "-ec", "GAME=action-game\n" + pack], cwd=root, check=True)
                (root / "fixture.tar").rename(target / "fixture.tar")
                subprocess.run([BASH, "-ec", "tar -xf fixture.tar"], cwd=target, check=True)
                for name in files:
                    self.assertEqual((target / name).read_text(), name)
                    if name.endswith("/engine_project"):
                        self.assertTrue(os.access(target / name, os.X_OK))

    def test_conformance_shards(self):
        job = JOBS["sdk-conformance"]
        self.assertCountEqual(matrix("sdk-conformance"), summary.CONFORMANCE)
        for shard, scripts in summary.CONFORMANCE.items():
            for script in scripts:
                command = "node crates/" + script + ".mjs"
                self.assertEqual(job.count(command), 1)
                step = job.split(command)[0].rsplit("      - name:", 1)[1]
                self.assertIn(f"matrix.shard == '{shard}'", step)
        for crate, example in (("core", "motion_plugin"), ("assets", "retarget_character"),
                               ("physics2d", "physics2d_demo")):
            build = f"cargo build --locked -p engine_{crate} --example {example}"
            self.assertIn(build + (" --release" if crate == "physics2d" else "") + "\n", job)
            self.assertIn(build + " --release --target wasm32-unknown-unknown\n", job)
        self.assertIn("target/*conformance.json", job)

    def test_all_jobs_have_offline_commands(self):
        for rules in summary.WORKFLOWS.values():
            for job in ("changes", *rules):
                self.assertTrue(summary.reproduce(job), job)
        self.assertIn("--shard test", summary.reproduce("games (action-game, test)")[0])
        self.assertIn("verify_retarget", summary.reproduce("sdk-conformance (core-assets)")[1])
        self.assertIn("cargo check", summary.reproduce(
            "ios-simulator", step="Check iOS scene host crate and build kiln CLI")[0])

    def test_replay_jobs_reports_and_reproduction(self):
        runner = "scripts/verify/check-determinism-replays.py --native"
        self.assertIn("run_determinism_arm: ${{ steps.filter.outputs.run_determinism_arm }}",
                      JOBS["changes"])
        arm = JOBS["determinism-arm"]
        self.assertIn("needs: [changes]", arm)
        self.assertIn("runs-on: ubuntu-24.04-arm", arm)
        self.assertIn("cache-group: none", arm)
        self.assertNotIn("save-compile-cache", arm)
        self.assertIn("python3 " + runner + "\n", arm)
        self.assertEqual(summary.reproduce("determinism-arm"), ["python3 " + runner])
        # Each replay runs in a job that has already compiled the same packages.
        core, browser = JOBS["sdk-tests-core"], JOBS["sdk-browser"]
        self.assertEqual(core.count(runner), 1)
        self.assertIn(runner + " -- ${{ steps.tests.outputs.packages }}\n", core)
        self.assertIn('echo "packages=${ARGS[*]/--locked/}" >> "$GITHUB_OUTPUT"\n', core)
        wasm = runner.replace("--native", "--wasm")
        self.assertEqual(browser.count(wasm), 1)
        self.assertIn("if: matrix.shard == 'rest'\n        run: python3 " + wasm
                      + " -- -p engine_runtime -p engine_web --features engine_web/webgl\n", browser)
        for name, step, command in (
                ("sdk-tests-core", "Check Linux native determinism replays", runner),
                ("sdk-browser (rest)", "Check Wasm determinism replays", wasm)):
            self.assertIn("- name: " + step + "\n", JOBS[name.split()[0]])
            self.assertIn("python3 " + command, summary.reproduce(name))
            self.assertEqual(summary.reproduce(name, step=step), ["python3 " + command])
        self.assertNotIn("python3 " + wasm, summary.reproduce("sdk-browser (long)"))
        for shard in summary.CONFORMANCE:
            commands = summary.reproduce(f"sdk-conformance ({shard})")
            for script in summary.CONFORMANCE[shard]:
                self.assertIn(f"node crates/{script}.mjs", commands)
        desktop = WORKFLOW.with_name("desktop.yml").read_text(encoding="utf-8")
        package = desktop.split("\n  native-package:", 1)[1].split("\n  desktop-exports-summary:", 1)[0]
        self.assertEqual(package.count(runner), 1)
        self.assertIn("${{ matrix.python }} " + runner + "\n", package)
        self.assertIn("test-results/desktop/", package)
        for row, python in (("windows-2025", "py -3"), ("macos-15", "python3")):
            name = f"native-package ({row})"
            self.assertEqual(summary.reproduce(name, step="Check native determinism replays"),
                             [python + " " + runner])
            self.assertIn("check-desktop-export.py", summary.reproduce(name)[0])
            self.assertIn(python + " " + runner, summary.reproduce(name))
        for job in (package, arm):
            self.assertIn("scripts/check-ci-summary.py --diagnose", job)
        for job, path in ((package, "test-results/determinism-replays/"), (browser, "test-results/"),
                          (core, "test-results/determinism-replays/"),
                          (arm, "test-results/determinism-replays/")):
            upload = job.split("uses: actions/upload-artifact@", 1)[1]
            self.assertIn("if: always()", upload)
            self.assertIn(path, upload)

    def test_webgpu_player_runs_on_every_code_pr(self):
        # The heavy browser jobs skip renderer-only PRs, so this step must not move there.
        job = JOBS["games"]
        self.assertIn("    if: needs.changes.outputs.code == 'true'\n", job)
        step = job.split("- name: WebGPU player smoke\n", 1)[1].split("\n      - ", 1)[0]
        command, = summary.reproduce("games (action-game, export)", step="WebGPU player smoke")
        self.assertIn("--backend webgpu --software", command)
        self.assertIn(command, " ".join(step.split()))

    def test_other_campaign_commands_exactly_once(self):
        job = JOBS["action-browser-checks"]
        self.assertCountEqual(matrix("action-browser-checks"), summary.EXTRA_SHARDS)
        self.assertCountEqual([key for pair in summary.EXTRA_SHARDS.values() for key in pair],
                              ["animation", "navigation", "audio", "capture"])
        self.assertIn("max-parallel: 2", job)
        self.assertIn("id: publication", JOBS["action-release"])
        for shard, pair in summary.EXTRA_SHARDS.items():
            expected = [summary.EXTRAS[name] + summary.SOFTWARE for name in pair]
            self.assertEqual(summary.reproduce(f"action-browser-checks ({shard})"), expected)
            for index, command in enumerate(expected):
                self.assertEqual(job.count(command.split()[1]), 1)
                step = next(s for s in job.split("      - ") if command.split()[1] in s)
                self.assertIn(f"matrix.shard == '{shard}'", step)
                self.assertIn(command, " ".join(step.split()))
                if index:
                    self.assertIn("!cancelled() && steps.publication.outcome == 'success'", step)

    def test_browser_partitions_match_live_manifests(self):
        for job, script, expected in (
            ("engine-lab-browser", "lab", ["physics", "animation", "movement", "characters",
                                            "locomotion", "collision"]),
            ("action-game-browser", "world", ["studio", "player"]),
        ):
            with self.subTest(job=job):
                shards = matrix(job)
                self.assertCountEqual(shards, expected)
                self.assertIn("--backend webgl --software --shard ${{ matrix.shard }}", JOBS[job])
                output = subprocess.run(
                    ["node", f"scripts/browser/check-{script}-browser.mjs", "--list-shards"],
                    cwd=ROOT, capture_output=True, text=True, timeout=20,
                )
                self.assertEqual(output.returncode, 0, output.stderr[:600])
                manifest = json.loads(output.stdout)
                listed = manifest["shards"] if isinstance(manifest, dict) else manifest
                if isinstance(listed, dict):
                    listed = list(listed)
                names = [item.get("name", item.get("id")) if isinstance(item, dict) else item
                         for item in listed]
                self.assertCountEqual(shards, names)
                if isinstance(manifest, dict) and "scenarios" in manifest and isinstance(manifest["scenarios"], list):
                    groups = manifest["shards"]
                    if isinstance(groups, dict):
                        groups = list(groups.values())
                    if all(isinstance(g, (dict, list)) for g in groups):
                        assigned = [case for group in groups
                                    for case in (group["scenarios"] if isinstance(group, dict) else group)]
                        self.assertCountEqual(assigned, manifest["scenarios"])


if __name__ == "__main__":
    # Direct invocation is the offline CI acceptance gate. During ordinary
    # discovery unittest loads the sibling guards itself, exactly once.
    def load_tests(loader, tests, pattern):
        directory = Path(__file__).parent
        for path in sorted(directory.glob("test_*.py")):
            if path.name != Path(__file__).name and re.search(
                r"^test_ci_|shard|nextest|setup_|project_workflow|ci_game|browser|ci_runner", path.stem
            ):
                tests.addTests(loader.loadTestsFromName(path.stem))
        return tests

    unittest.main()
