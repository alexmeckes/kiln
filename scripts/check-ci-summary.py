#!/usr/bin/env python3
"""Decide the one summary check per CI workflow, which always reports.

`--workflow NAME` reads `EVENT_NAME` and `RESULTS` (`toJSON(needs)`) and fails
unless every required job succeeded. A pull request may also skip a job whose
`if:` condition is false for the `changes` job's outputs.

`--match-paths` is the `changes` job of the export workflows: it reads
`EVENT_NAME` and `PATHS` (one pattern per line) and writes `relevant=true|false`
to `GITHUB_OUTPUT`.

Standard library only. `--self-test` runs offline.
"""
import argparse
from datetime import datetime
import html
import json
import os
import re
import subprocess
import sys
import time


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
WINDOWS_CLI = (
    "needs.changes.outputs.run_windows_cli == 'true'",
    lambda o: _is(o, "run_windows_cli"),
)
DETERMINISM_ARM = (
    "needs.changes.outputs.run_determinism_arm == 'true'",
    lambda o: _is(o, "run_determinism_arm") or _is(o, "full_ci"),
)
RELEVANT = ("needs.changes.outputs.relevant == 'true'", lambda o: _is(o, "relevant"))

# Only this job's real failure is advisory. Cancellation, missing results and
# unexplained skips still fail closed, including on the Windows runner.
REQUIRE_WINDOWS_CLI = False
WINDOWS = "sdk-tests-cli-windows"
NEXTEST_JOBS = ("sdk-tests-core", "sdk-tests-cli", WINDOWS, "sdk-tests-heavy")


def games(outputs):
    values = json.loads(outputs.get("games_matrix") or "null")
    if not isinstance(values, list) or not values or values[0] != "action-game":
        raise ValueError("missing or malformed games_matrix")
    return values


LAB_GAME = (
    CODE[0] + " && contains(fromJSON(needs.changes.outputs.games_matrix), 'engine-lab')",
    lambda o: CODE[1](o) and "engine-lab" in games(o),
)
LAB_BUILD = (
    HEAVY[0][:-1] + " || contains(fromJSON(needs.changes.outputs.games_matrix), 'engine-lab'))",
    lambda o: HEAVY[1](o) or LAB_GAME[1](o),
)
OTHER_GAMES = (
    CODE[0] + " && needs.changes.outputs.other_games != '[]'",
    lambda o: CODE[1](o) and any(g not in ("action-game", "engine-lab") for g in games(o)),
)

WORKFLOWS = {
    "ci": {
        "sdk-lint": ALWAYS,
        "sdk-quality": CODE,
        WINDOWS: WINDOWS_CLI,
        "sdk-tests-core": CODE,
        "sdk-tests-cli": CODE,
        "sdk-tests-heavy": CODE,
        "build-cli": CODE,
        "sdk-conformance": CODE,
        "determinism-arm": DETERMINISM_ARM,
        "sdk-browser": CODE,
        "project-workflow": HEAVY,
        "action-release": CODE,
        "lab-release": LAB_BUILD,
        "games": CODE,
        "games-lab": LAB_GAME,
        "games-other": OTHER_GAMES,
        "action-fixture": HEAVY,
        "action-browser-checks": HEAVY,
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
        if job == WINDOWS and not REQUIRE_WINDOWS_CLI and result == "failure":
            continue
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


CLI = "engine_cli engine_cli_core engine_cli_package engine_cli_toolchain engine_cli_sim " \
      "engine_cli_playtest engine_cli_network engine_cli_inspect engine_cli_export " \
      "engine_cli_authoring engine_cli_changes"
SOFTWARE = " --backend webgl --software"
BROWSER = "node scripts/browser/"
ACTION = " --project examples/action-game"
LAB = " --project examples/engine-lab"
WORLD = BROWSER + "check-world-browser.mjs" + ACTION + " --export test-results/player --output test-results/world-browser" + SOFTWARE
LAB_CHECK = BROWSER + "check-lab-browser.mjs" + LAB + " --output test-results/lab-browser" + SOFTWARE
GAME = "python3 scripts/verify/check-ci-game.py --game "
EXTRAS = {
    "animation": BROWSER + "check-animation-controller-browser.mjs --output test-results/animation-controller-browser",
    "navigation": BROWSER + "check-navigation-browser.mjs --output test-results/navigation-browser",
    "audio": BROWSER + "check-audio-export.mjs --package test-results/player --game signal --output test-results/audio-export",
    "capture": BROWSER + "performance-capture-check.mjs" + ACTION + " --mode session --scene scenes/hub.scene.json --action mission_district --ticks 8 --timeout-ms 10000 --output test-results/campaign-capture",
}
EXTRA_SHARDS = {
    "animation-audio": ("animation", "audio"),
    "navigation-capture": ("navigation", "capture"),
}
REPLAY = "python3 scripts/verify/check-determinism-replays.py --native"
WASM_REPLAY = REPLAY.replace("--native", "--wasm")
CONFORMANCE = {
    "features": ["engine_features/examples/verify_all_features"],
    "physics": ["engine_physics/examples/verify_all_physics"],
    "core-assets": ["engine_core/examples/verify_motion", "engine_assets/examples/verify_retarget"],
    "physics2d": ["engine_physics2d/examples/verify_physics2d"],
}
COMMANDS = {
    "changes": "python3 scripts/tests/test_ci_scope.py",
    "sdk-lint": "python3 scripts/check-architecture.py && python3 scripts/check-docs.py && python3 scripts/check-ci-summary.py --self-test && python3 scripts/verify/check-determinism-replays.py --self-test && python3 scripts/check-home-paths.py",
    "sdk-quality": "python3 scripts/check-fast.py && python3 -m unittest discover -s scripts/tests -v",
    "build-cli": "cargo build -p engine_cli --bin engine --locked",
    "determinism-arm": REPLAY,
    "sdk-browser": BROWSER + "run-suite.mjs --tier full" + SOFTWARE + " --jobs 2 --output-dir test-results",
    "project-workflow": "python3 scripts/verify/check-project-workflow.py",
    "action-release": GAME + "action-game --shard build",
    "lab-release": GAME + "engine-lab --shard build",
    "action-fixture": "target/debug/engine build" + ACTION + " --profile dev && target/debug/engine export" + ACTION + " --scene scenes/hub.scene.json --output test-results/player",
    "build-web": "./scripts/build-web.sh",
    "native-package": "python3 scripts/verify/check-desktop-export.py --output test-results/desktop",
    "ios-simulator": "python3 scripts/verify/check-mobile-ci.py --target ios --smoke-launch --output test-results/mobile-ios",
    "android-dev-apk": "python3 scripts/verify/check-mobile-ci.py --target android --output test-results/mobile-android",
}


def reproduce(name, outputs=None, step=""):
    """Select commands from known values only. Never execute workflow output."""
    job, _, suffix = name.partition(" (")
    shard = suffix.rstrip(")")
    if job == "native-package":
        python = "py -3" if shard.startswith("windows-") else "python3"
        replay = REPLAY.replace("python3", python)
        export = COMMANDS[job].replace("python3", python)
        if step == "Check native determinism replays":
            return [replay]
        if step == "Native app save, exit, relaunch and exact restore":
            return [export]
        if not step:
            return [export, replay]
    steps = {
        "Mobile CI harness self-test": "python3 scripts/verify/check-mobile-ci.py --self-test",
        "Check Android native host crate and build kiln CLI": "cargo check -p engine_android --target aarch64-linux-android --locked && cargo build -p engine_cli --locked",
        "Check iOS scene host crate and build kiln CLI": "cargo check -p engine_ios_scene --target aarch64-apple-ios-sim --locked && cargo build -p engine_cli --locked",
        "Package, request and persistence contracts": "cargo test -p engine_desktop --locked",
        "Compile native window and device integration": "cargo clippy -p engine_desktop --features shell --all-targets --locked -- -D warnings",
        "Export contract, transport and compatibility checks": "cargo test -p engine_cli --lib export --locked && cargo test -p engine_cli --test project_service export --locked && cargo build -p engine_cli --locked",
        "Install npm deps and check formatting": "npm ci && npm run format:check",
        "Example lockfile sync guard": "python3 scripts/sync-example-lockfiles.py --check",
        "Workspace and Wasm Clippy": "python3 scripts/check-fast.py --only clippy",
        "Executable documentation CLI examples": "python3 scripts/check-doc-examples.py --kiln target/debug/kiln",
        "Debugger workflows and change evaluation guards": "cargo build -p engine_cli --example debug_faults --locked && cargo test -p engine_cli --test it --locked -- changes_evaluation:: --ignored && python3 scripts/verify/check-debug-workflow.py && python3 scripts/verify/check-debug-world-workflow.py",
        "Check Linux native determinism replays": REPLAY,
        "Check Wasm determinism replays": WASM_REPLAY,
        "Verify bot replay, exploration and native save continuation in Wasm": "node scripts/verify/check-playtest-replay.mjs",
        "Check typed contracts, invariant traces and counterexamples across native and Wasm": "node scripts/verify/check-gameplay-contracts.mjs",
    }
    if step in steps:
        return [steps[step]]
    if job in NEXTEST_JOBS:
        if step.startswith("Report tests that passed"):
            python = "py -3" if job == WINDOWS else "python3"
            return [f"{python} scripts/ci-nextest-report.py --job {job}"]
        if step.startswith("Verify HUD"):
            return ["cargo test --locked -p engine_cli --test it -- visual_verification::renderer:: --ignored --test-threads=1"]
        packages = " ".join("-p " + p for p in CLI.split())
        if job == "sdk-tests-core":
            packages = "--workspace --exclude engine_platform_host --exclude engine_physics " + packages.replace("-p ", "--exclude ")
        if job == "sdk-tests-heavy":
            packages = "-p engine_physics"
        commands = [f"cargo nextest run --profile ci --tests {packages} --locked",
                    f"cargo test --doc {packages} --locked"]
        if job == "sdk-tests-core":
            commands.append(REPLAY)
        if job == "sdk-tests-heavy":
            commands += ["cargo test --tests -p engine_platform_host --locked", "cargo test --doc -p engine_platform_host --locked"]
        return commands
    if job == "sdk-conformance":
        return ["node crates/" + script + ".mjs" for key, scripts in CONFORMANCE.items()
                if not shard or shard == key for script in scripts]
    if job in ("games", "games-lab", "games-other"):
        game, _, phase = shard.partition(", ")
        allowed = {"games": ["action-game"], "games-lab": ["engine-lab"],
                   "games-other": ["workshop-game", "tactics-game", "sky-citadel", "neon-swarm"]}[job]
        selected = (outputs or {}).get("games_matrix", "")
        matches = [g for g in allowed if g == game or not game and g in selected] or allowed
        if game in allowed and step.startswith("Pinned debugger"):
            scene = {"neon-swarm": "arena", "sky-citadel": "citadel"}.get(game, "main")
            return [BROWSER + f"performance-capture-check.mjs --project examples/{game} "
                    f"--scene scenes/{scene}.scene.json --output test-results/capture" + SOFTWARE]
        if game in allowed and step.startswith("Standalone player"):
            return [f"node scripts/performance-player.mjs --export test-results/player --name '{game} idle (shared CI CPU, software WebGL)'"
                    + SOFTWARE + " --runs 1 --warmup 30 --frames 120 --output test-results/performance/player.json"]
        if game == "action-game" and step == "WebGPU player smoke":
            return ["node scripts/performance-player.mjs --export test-results/player --name 'action-game idle (software WebGPU)'"
                    " --backend webgpu --software --runs 1 --warmup 30 --frames 30 --output test-results/performance/player-webgpu.json"]
        if game == "tactics-game" and step.startswith("Standalone audio"):
            return [BROWSER + "check-audio-export.mjs --package test-results/player --game tactics --output test-results/audio-export" + SOFTWARE]
        if step.startswith("Non-browser native and Wasm"):
            # The parallel runner logs each exact command beside its result.
            script = {"action-game": "examples/action-game/tools/check_conformance.mjs",
                      "engine-lab": "scripts/verify/check-engine-lab.mjs",
                      "tactics-game": "examples/tactics-game/tools/check_conformance.mjs",
                      "workshop-game": "examples/workshop-game/tools/check_conformance.mjs"}.get(game)
            if script:
                return [f"node {script}"]
        return [GAME + g + (" --shard " + phase if phase in ("test", "export") else "") for g in matches]
    if job == "action-browser-checks":
        return [EXTRAS[key] + SOFTWARE for key in EXTRA_SHARDS.get(shard, EXTRAS)]
    if job == "sdk-browser" and shard in ("long", "rest"):
        suites = [COMMANDS[job] + " --shard " + shard]
        return suites + [WASM_REPLAY] if shard == "rest" else suites
    if job in ("engine-lab-browser", "action-game-browser"):
        command = LAB_CHECK if job == "engine-lab-browser" else WORLD
        return [command + (" --shard " + shard if re.fullmatch("[a-z]+", shard) else "")]
    return [COMMANDS[job]] if job in COMMANDS else []


def code(text):
    # Escape markup and table separators, even in test names and API step names.
    return "<code>" + html.escape(" ".join(str(text).split())).replace("|", "&#124;").replace("`", "&#96;") + "</code>"


def api(endpoint, paginate=False):
    flags = ["--paginate", "--slurp"] if paginate else []
    result = subprocess.run(["gh", "api", *flags, endpoint], check=True,
                            capture_output=True, text=True, timeout=20)
    return json.loads(result.stdout)


def timestamp(value):
    return datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp()


def elapsed(item):
    if item.get("started_at") and item.get("completed_at"):
        return int(timestamp(item["completed_at"]) - timestamp(item["started_at"]))
    return None


def job_details(repo, run, attempt, outputs):
    pages = api(f"repos/{repo}/actions/runs/{run}/attempts/{attempt}/jobs?per_page=100", paginate=True)
    failures, jobs, steps = [], [], []
    for page in pages:
        for job in page["jobs"]:
            if str(job.get("run_attempt", attempt)) != attempt:
                continue
            name = job["name"]
            link = f"[{code(name)}](https://github.com/{repo}/actions/runs/{run}/job/{int(job['id'])})"
            duration = elapsed(job)
            if duration is not None:
                jobs.append((duration, link))
            failed = []
            cargo_fallback = False
            for step in job.get("steps") or []:
                if step.get("name") == "Record Cargo fallback" and step.get("conclusion") == "success":
                    cargo_fallback = True
                duration = elapsed(step)
                if duration is not None:
                    steps.append((duration, link + " / " + code(step["name"])))
                if step.get("conclusion") in ("failure", "cancelled", "timed_out"):
                    failed.append(step["name"])
            if failed or job.get("conclusion") in ("failure", "cancelled", "timed_out", "startup_failure"):
                failures.append(f"- {link} {code(job.get('conclusion'))} " + ", ".join(map(code, failed)))
                for cmd in reproduce(name, outputs, failed[0] if failed else ""):
                    if cargo_fallback and name != WINDOWS:
                        cmd = cmd.replace("cargo nextest run --profile ci", "cargo test")
                    failures.append("  - " + code(cmd))
    lines = ["### Failed or cancelled jobs", *failures] if failures else []
    for label, items in (("jobs", jobs), ("steps", steps)):
        if items:
            lines.append(f"### Slowest {label} in attempt {attempt}")
            lines.extend(f"- {seconds}s {label}" for seconds, label in sorted(items, reverse=True)[:5])
    return lines


def optional_details(workflow, outputs):
    repo = os.getenv("GITHUB_REPOSITORY", "")
    run = os.getenv("GITHUB_RUN_ID", "")
    attempt = os.getenv("GITHUB_RUN_ATTEMPT", "")
    unavailable = "Job and step details unavailable. See individual job logs and the commands above."
    history = "No previous successful main push was available."
    if not (os.getenv("GH_TOKEN") and re.fullmatch(r"[\w.-]+/[\w.-]+", repo)
            and run.isdigit() and attempt.isdigit()):
        return [unavailable, history] if workflow == "ci" else [unavailable]
    lines = []
    # Independent lookups. API errors, missing fields and partial reruns never
    # participate in the required decision, which uses only needs.
    try:
        lines.extend(job_details(repo, run, attempt, outputs))
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, AttributeError):
        lines.append(unavailable)
    if workflow == "ci":
        if attempt == "1" and outputs.get("started"):
            try:
                created = api(f"repos/{repo}/actions/runs/{run}")["created_at"]
                seconds = int(outputs["started"]) - int(timestamp(created))
                lines.append(f"Time to first check was {seconds} seconds.")
            except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, AttributeError):
                pass
        try:
            previous = api(f"repos/{repo}/actions/workflows/ci.yml/runs?branch=main&event=push&status=success&per_page=1")["workflow_runs"][0]
            minutes = int((time.time() - timestamp(previous["updated_at"])) // 60)
            url = f"https://github.com/{repo}/actions/runs/{int(previous['id'])}"
            history = f"[Last successful main push]({url}) completed {minutes} minutes ago."
        except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, AttributeError, IndexError):
            pass
        lines.append(history)
    return lines


def write_report(lines):
    path = os.getenv("GITHUB_STEP_SUMMARY")
    if path:
        with open(path, "a", encoding="utf-8") as report:
            print(*lines, sep="\n", file=report)


def retry_note(job, outputs):
    if job != WINDOWS and outputs.get("runner") == "cargo":
        return f"- {code(job)} used Cargo fallback without nextest retries."
    status = outputs.get("report") or "missing"
    if outputs.get("runner") == "nextest" and status == "ok":
        try:
            names = json.loads(outputs.get("flaky", ""))
        except (ValueError, TypeError):
            names = None
        if isinstance(names, list) and all(isinstance(name, str) and name.strip() for name in names):
            if names:
                return f"- **Flaky on retry** {code(job)} {code(outputs['flaky'])}"
            return f"- {code(job)} reported no flaky tests."
        status = "invalid flaky output"
    return f"- {code(job)} **Flaky tests unknown** (runner {code(outputs.get('runner') or 'unknown')}, report {code(status)})."


def summarize(workflow):
    needs = json.loads(os.environ["RESULTS"])
    event = os.environ["EVENT_NAME"]
    found = problems(workflow, event, needs)
    outputs = needs.get("changes", {}).get("outputs") or {}
    lines = ["## Verification of " + code(os.getenv("GITHUB_SHA", "unknown")), "",
             "| Suite | Result | Policy |", "| --- | --- | --- |"]
    notes = []
    for job, value in needs.items():
        result = value.get("result")
        advisory = job == WINDOWS and not REQUIRE_WINDOWS_CLI
        label = "advisory" if advisory else "required"
        print(f"{job}: {result} ({label})")
        lines.append(f"| {job} | {result} | {label} |")
        job_outputs = value.get("outputs") or {}
        cargo_fallback = job != WINDOWS and job_outputs.get("runner") == "cargo"
        if job in NEXTEST_JOBS and result != "skipped":
            notes.append(retry_note(job, job_outputs))
        if advisory and result == "failure":
            print(f"::warning::{WINDOWS} failed (advisory). See Windows CLI logs.")
            notes.append(f"- **Advisory failure** {code(job)} requires cargo-nextest 0.9.154 "
                         "and <code>RUST_MIN_STACK=8388608</code> on Windows.")
        if result in ("failure", "cancelled") or any(issue.startswith(job + ":") for issue in found):
            for cmd in reproduce(job, outputs):
                if cargo_fallback:
                    cmd = cmd.replace("cargo nextest run --profile ci", "cargo test")
                print(f"{job} reproduce: {cmd}")
                notes.append(f"- {code(job)} {code(cmd)}")
    lines += ["", *notes, ""]
    for problem in found:
        print(f"::error::{problem}")
        lines.append("- **Required check** " + code(problem))
    write_report(lines)
    try:
        details = optional_details(workflow, outputs)
    except Exception as error:
        # A malformed response or unavailable client must not alter the gate.
        details = ["Optional Actions details unavailable (" + type(error).__name__ + ")."]
    write_report(["", *details])
    return 1 if found else 0


def self_test():
    import unittest

    def needs(workflow, outputs, **results):
        jobs = {job: {"result": "success"} for job in ("changes", *WORKFLOWS[workflow])}
        jobs["changes"]["outputs"] = outputs
        for job, result in results.items():
            jobs[job.replace("_", "-")]["result"] = result
        return jobs

    full = {"games_matrix": '["action-game","engine-lab","tactics-game"]', "code": "true",
            "full_ci": "true", "run_heavy_browser": "true", "run_windows_cli": "true",
            "run_determinism_arm": "true"}
    fast = {"games_matrix": '["action-game"]', "code": "true", "full_ci": "false",
            "run_heavy_browser": "false", "run_windows_cli": "false", "run_determinism_arm": "false"}
    docs = dict(fast, code="false")
    heavy_skips = dict.fromkeys(
        ("project_workflow", "action_game_browser", "engine_lab_browser", "action_fixture",
         "action_browser_checks", "lab_release", "games_lab", "games_other",
         "sdk_tests_cli_windows", "determinism_arm"), "skipped"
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

        def test_advisory_failure_only(self):
            from unittest.mock import patch
            run = needs("ci", full, sdk_tests_cli_windows="failure")
            with patch.dict(globals(), REQUIRE_WINDOWS_CLI=False):
                self.assertFalse(problems("ci", "push", run))
                run["games"]["result"] = "failure"
                self.assertTrue(problems("ci", "push", run))
                run["games"]["result"] = "success"
            with patch.dict(globals(), REQUIRE_WINDOWS_CLI=True):
                self.assertTrue(problems("ci", "push", run))
            for value in ("cancelled", "skipped", None):
                run[WINDOWS]["result"] = value
                self.assertTrue(problems("ci", "push", run))
            del run[WINDOWS]
            self.assertTrue(problems("ci", "push", run))

        def test_windows_runs_only_when_selected(self):
            skipped = {"sdk_tests_cli_windows": "skipped"}
            self.assertFalse(problems("ci", "pull_request", needs("ci", fast, **skipped)))
            for value in ("true", "", None):
                chosen = dict(fast, run_windows_cli=value)
                self.assertTrue(problems("ci", "pull_request", needs("ci", chosen, **skipped)))
            self.assertTrue(problems("ci", "push", needs("ci", fast, **skipped)))

        def test_arm_is_required_unless_explicitly_unselected(self):
            skipped = {"determinism_arm": "skipped"}
            missing = fast.copy()
            del missing["run_determinism_arm"]
            for outputs in (missing, dict(fast, run_determinism_arm=""),
                            dict(fast, run_determinism_arm="true"), dict(fast, full_ci="true")):
                self.assertTrue(problems("ci", "pull_request", needs("ci", outputs, **skipped)))
            for result in ("failure", "cancelled", None):
                self.assertTrue(problems("ci", "pull_request", needs("ci", fast, determinism_arm=result)))
            for event in ("push", "schedule", "workflow_dispatch"):
                self.assertTrue(problems("ci", event, needs("ci", fast, **skipped)))

        def test_independent_lab_selection(self):
            heavy = dict(fast, run_heavy_browser="true")
            self.assertTrue(problems("ci", "pull_request", needs("ci", heavy, lab_release="skipped")))
            self.assertFalse(problems("ci", "pull_request", needs("ci", heavy, games_lab="skipped")))
            lab = dict(fast, games_matrix='["action-game","engine-lab"]')
            for job in ("lab_release", "games_lab"):
                self.assertTrue(problems("ci", "pull_request", needs("ci", lab, **{job: "skipped"})))
            for value in ("", "{}", "null", "[]", "bad"):
                broken = dict(fast, games_matrix=value)
                self.assertTrue(problems("ci", "pull_request", needs("ci", broken, games_lab="skipped")))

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
    mode.add_argument("--diagnose", action="store_true")
    mode.add_argument("--match-paths", action="store_true")
    mode.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if args.diagnose:
        row = json.loads(os.environ["ROW"])
        values = ", ".join(str(row[key]) for key in ("game", "phase", "shard", "os") if key in row)
        name = os.environ["GITHUB_JOB"] + (f" ({values})" if values else "")
        write_report(["### Failed " + code(name), *["- " + code(cmd) for cmd in reproduce(name)]])
        return 0
    if args.match_paths:
        match_paths()
        return 0
    return summarize(args.workflow)


if __name__ == "__main__":
    sys.exit(main())
