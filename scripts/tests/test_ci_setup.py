"""Offline checks for the setup actions and scripts/ci-nextest-report.py."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import textwrap
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
ACTIONS = {name: (ROOT / f".github/actions/{name}/action.yml").read_text(encoding="utf-8")
           for name in ("setup-rust", "setup-web", "save-compile-cache")}

spec = importlib.util.spec_from_file_location("report", ROOT / "scripts/ci-nextest-report.py")
report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(report)

# Element shapes follow nextest 0.9.154 reporter/aggregator/junit.rs.
JUNIT = """<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run"><testsuite name="engine_cli::it">
<testcase name="watch::passes" classname="engine_cli::it"/>
<testcase name="watch::retried" classname="engine_cli::it">
  <flakyFailure type="test failure with exit code 101">boom</flakyFailure>
  <system-out>ok</system-out></testcase>
<testcase name="spawn_retried" classname="engine_cli"><flakyError type="execution failure"/></testcase>
<testcase name="always_fails" classname="engine_cli">
  <failure type="test failure with exit code 101"/><rerunFailure type="test abort"/></testcase>
<testcase name="flaky_result_fail" classname="engine_cli">
  <failure type="flaky failure"/><flakyFailure type="test timeout"/></testcase>
<testcase name="cannot_start" classname="engine_cli"><error type="execution failure"/></testcase>
</testsuite></testsuites>
"""


def steps(action):
    return {block.split("\n", 1)[0]: block
            for block in re.split(r"(?m)^    - name: ", ACTIONS[action])[1:]}


class ReportTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = Path(directory.name)

    def run_report(self, content):
        junit = self.dir / "junit.xml"
        if content is not None:
            junit.write_text(content, encoding="utf-8")
        output, summary = self.dir / "output", self.dir / "summary"
        for stale in (output, summary):
            stale.unlink(missing_ok=True)
        log = io.StringIO()
        env = {"GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary)}
        with mock.patch.dict(os.environ, env), contextlib.redirect_stdout(log):
            code = report.main(["--job", "sdk-tests-cli", "--junit", str(junit)])
        self.assertEqual(code, 0)
        lines = output.read_text(encoding="utf-8").splitlines()
        outputs = dict(line.split("=", 1) for line in lines)
        self.assertEqual(len(lines), 2)
        return json.loads(outputs["flaky"]), outputs["report"], log.getvalue(), \
            summary.read_text(encoding="utf-8") if summary.exists() else ""

    def test_retry_passes_are_distinct_from_terminal_failures(self):
        flaky, status, log, summary = self.run_report(JUNIT)
        self.assertEqual(status, "ok")
        self.assertEqual(flaky, ["engine_cli::it watch::retried", "engine_cli spawn_retried"])
        for name in ("always_fails", "flaky_result_fail", "cannot_start"):
            self.assertIn(f"FAILED: engine_cli {name}", log)
        self.assertIn("FLAKY: engine_cli::it watch::retried", log)
        self.assertIn("-p engine_cli -E 'binary_id(=engine_cli::it) & test(=watch::retried)'", log)
        self.assertIn("3 failed test(s)", summary)
        self.assertIn("2 flaky test(s)", summary)
        self.assertNotIn("watch::passes", summary)

    def test_clean_run(self):
        flaky, status, _, summary = self.run_report('<testsuites><testsuite name="a">'
                                                    '<testcase name="t" classname="a"/>'
                                                    '</testsuite></testsuites>')
        self.assertEqual((flaky, status, summary), ([], "ok", ""))

    def test_invalid_retry_and_outcome_evidence_is_unknown(self):
        case = '<testcase name="x" classname="pkg"/>'
        invalid = [case + tag for tag in ("<flakyFailure/>", "<error/>", "<skipped/>")]
        invalid.extend(f'<testcase name="x" classname="pkg">{tags}</testcase>' for tags in (
            '<system-out><flakyError/></system-out>',
            '<failure><rerunError/></failure>',
            '<rerunFailure/>', '<rerunError/>',
            '<failure/><error/>', '<skipped/><failure/>',
            '<skipped/><flakyFailure/>', '<skipped/><rerunError/>',
            '<failure/><flakyError/><rerunFailure/>',
        ))
        for contents in invalid:
            with self.subTest(contents=contents):
                flaky, status, log, summary = self.run_report(
                    f'<testsuites tests="1"><testsuite tests="1">{contents}</testsuite></testsuites>')
                self.assertEqual((flaky, status), ([], "invalid"))
                self.assertIn("flaky tests unknown", log)
                self.assertIn("no usable nextest report", summary)

    def test_blank_or_repeated_test_identities_are_unknown(self):
        for cases in ('<testcase classname=" " name=" "/>',
                      '<testcase classname="pkg" name="x"><flakyFailure/></testcase>'
                      '<testcase classname="pkg" name="x"><failure/></testcase>'):
            with self.subTest(cases=cases):
                flaky, status, log, _ = self.run_report(
                    f'<testsuites><testsuite>{cases}</testsuite></testsuites>')
                self.assertEqual((flaky, status), ([], "invalid"))
                self.assertIn("flaky tests unknown", log)

    def test_declared_counts_include_skipped_and_failed_cases(self):
        _, status, _, _ = self.run_report(
            '<testsuites tests="3" failures="1" errors="0"><testsuite name="a" tests="3" '
            'failures="1" errors="0" disabled="1"><testcase name="t" classname="a"/>'
            '<testcase name="f" classname="a"><failure/></testcase>'
            '<testcase name="s" classname="a"><skipped/></testcase></testsuite></testsuites>')
        self.assertEqual(status, "ok")

    def test_unusable_reports_are_visible_and_do_not_change_the_exit_code(self):
        case = '<testcase name="t" classname="a"/>'
        skipped = '<testcase name="t" classname="a"><skipped/></testcase>'
        cases = {f'<testsuites tests="2"><testsuite name="a" tests="2">{case}'
                 '</testsuite></testsuites>': "invalid",
                 f'<testsuites><testsuite name="a">{skipped}</testsuite></testsuites>': "invalid",
                 f'<testsuites tests="2"><testsuite name="a">{case}</testsuite></testsuites>':
                     "invalid",
                 f'<testsuites><testsuite name="a" failures="1">{case}</testsuite></testsuites>':
                     "invalid",
                 f'<testsuites><testsuite name="a" tests="x">{case}</testsuite></testsuites>':
                     "invalid",
                 f"<testsuites>{case}</testsuites>": "invalid",
                 None: "missing","<testsuites><testsuite>": "invalid", "": "invalid",
                 "<other/>": "invalid", '<!DOCTYPE x><testsuites/>': "invalid",
                 "<testsuites><testcase/></testsuites>": "invalid",
                 "<testsuites/>": "invalid", "<testsuites><testsuite/></testsuites>": "invalid",
                 '<?xml version="1.0" encoding="not-an-encoding"?><testsuites/>': "invalid"}
        for content, expected in cases.items():
            with self.subTest(content=content):
                (self.dir / "junit.xml").unlink(missing_ok=True)
                flaky, status, log, summary = self.run_report(content)
                self.assertEqual((flaky, status), ([], expected))
                self.assertIn("::warning::", log)
                self.assertIn("no usable nextest report", summary)

    def test_hostile_and_oversized_names_stay_bounded_single_lines(self):
        cases = "".join(
            f'<testcase name="t{n}&#10;::error::x&lt;b&gt;{"y" * 600}" classname="a">'
            '<flakyFailure type="f"/></testcase>' for n in range(300))
        flaky, _, log, summary = self.run_report(
            f'<testsuites><testsuite name="a">{cases}</testsuite></testsuites>')
        self.assertLessEqual(len(json.dumps(flaky, separators=(",", ":"))), report.MAX_OUTPUT_CHARS)
        self.assertRegex(flaky[-1], r"^\.\.\.and \d+ more")
        self.assertTrue(all("\n" not in name for name in flaky))
        self.assertNotIn("\n::error::", log)
        self.assertNotIn("<b>", summary)
        self.assertIn("...and 200 more", summary)
        self.assertLess(len(summary.encode()), 1024 * 1024)

    def test_nextest_ci_profile_writes_the_report_and_keeps_its_policy(self):
        config = (ROOT / ".config/nextest.toml").read_text(encoding="utf-8")
        ci = config.split("[profile.ci]\n", 1)[1]
        for line in ("retries = 1", "fail-fast = false", 'status-level = "fail"',
                     'final-status-level = "flaky"',
                     'slow-timeout = { period = "60s", terminate-after = 3 }'):
            self.assertIn(line, ci)
        self.assertIn('[profile.ci.junit]\npath = "junit.xml"', ci)


class ActionTests(unittest.TestCase):
    def test_budget_matches_setup_and_guide(self):
        guide = (ROOT / "docs/guides/testing-and-ci.md").read_text(encoding="utf-8")
        budget = guide.split("### Cache budget\n", 1)[1].split("\n### ", 1)[0]
        amounts = ["1.2", "0.45", "0.35", "0.1", "7.5", "0.4"]
        self.assertEqual(re.findall(r"(?m)^#   .+? ([\d.]+) GB$", ACTIONS["setup-rust"]), amounts)
        self.assertEqual(re.findall(r"(?m)^\| .+? \| ([\d.]+) \|$", budget), amounts)
        self.assertIn("../setup-rust/action.yml", ACTIONS["setup-web"])

    def test_every_external_action_is_pinned(self):
        for text in ACTIONS.values():
            for use in re.findall(r"uses: (\S+)", text):
                self.assertRegex(use, r"@[0-9a-f]{40}$")
            self.assertNotIn("continue-on-error", text)
            self.assertNotRegex(text, r"(?m)^\s*cache: npm")

    def test_only_successful_main_pushes_save(self):
        for action, text in ACTIONS.items():
            self.assertNotIn("uses: actions/cache@", text)  # it saves on any ref it runs on
            if action == "save-compile-cache":
                continue  # covered by the compile archive tests
            saves = [s for s in steps(action).values() if "uses: actions/cache/save@" in s]
            self.assertTrue(saves)
            for step in saves:
                condition = " ".join(step.split("uses:", 1)[0].split())
                for part in ("success()", "github.event_name == 'push'",
                             "github.ref == 'refs/heads/main'", "cache-hit != 'true'"):
                    self.assertIn(part, condition)
                self.assertNotIn("||", condition)
                self.assertIn("outputs.cache-primary-key }}", step)

    def test_saves_follow_population_and_match_restore_paths(self):
        def paths(step):
            block = step.split("        path:", 1)[1].split("        key:", 1)[0]
            return [line.strip() for line in block.split("\n") if line.strip() not in ("", "|")]

        for action in ("setup-rust", "setup-web"):
            found = steps(action)
            names = list(found)
            restores = {re.search(r"id: (\S+)", s).group(1): (n, s) for n, s in found.items()
                        if "uses: actions/cache/restore@" in s and "id: " in s}
            for name, step in found.items():
                if "uses: actions/cache/save@" not in step:
                    continue
                restore_id = re.search(r"steps\.([\w-]+)\.outputs\.cache-primary-key", step).group(1)
                restore_name, restore = restores[restore_id]
                self.assertEqual(paths(step), paths(restore), name)
                self.assertGreater(names.index(name), names.index(restore_name) + 1, name)

    def test_cargo_cache_holds_downloads_only(self):
        step = steps("setup-rust")["Restore shared Cargo downloads cache"]
        self.assertIn("~/.cargo/git/db\n", step)
        for unpacked in ("registry/src", "git/checkouts", "~/.cargo/registry\n", "target"):
            self.assertNotIn(unpacked, step.split("path:", 1)[1].split("key:", 1)[0])

    def test_pull_requests_never_save_compile_archives(self):
        found = steps("setup-rust")
        allow = found["Allow this job to save its compile cache"]
        condition = " ".join(allow.split("shell:", 1)[0].split())
        self.assertIn("startsWith(steps.compile-cache.outputs.group, github.job) && "
                      "steps.compile-archive.outputs.cache-hit != 'true' && "
                      "(github.event_name == 'push' && github.ref == 'refs/heads/main' "
                      "|| github.event_name == 'schedule' "
                      "|| github.event_name == 'workflow_dispatch')", condition)
        self.assertEqual(ACTIONS["setup-rust"].count("COMPILE_CACHE_KEY="), 1)
        self.assertIn("COMPILE_CACHE_KEY=", allow)
        saving = steps("save-compile-cache")
        self.assertEqual(len(saving), 2)
        for step in saving.values():
            self.assertIn("if: success() && env.COMPILE_CACHE_KEY != ''", step)
        names = list(found)
        order = ("Choose the compile cache", "Restore the compile cache",
                 "Allow this job to save its compile cache", "Configure sccache",
                 "Fetch Cargo dependencies")
        self.assertEqual(sorted(order, key=names.index), list(order))

    def test_every_compile_archive_has_one_owner_that_saves_it_last(self):
        owners, readers = set(), set()
        for workflow in ("ci", "desktop", "mobile"):
            text = (ROOT / f".github/workflows/{workflow}.yml").read_text(encoding="utf-8")
            self.assertNotIn("SCCACHE_GHA_ENABLED", text)
            for job in re.split(r"(?m)^  (?=[a-z][\w-]*:$)", text.split("\njobs:\n", 1)[1]):
                name = job.split(":", 1)[0]
                setup = re.search(r"uses: \./\.github/actions/setup-rust\n(?:        with:\n((?:          .*\n)+))?", job)
                group = re.search(r"cache-group: (.+)", setup.group(1) or "") if setup else None
                if group:
                    literals = re.findall(r"'([\w-]+)'", group.group(1)) or [group.group(1)]
                    readers.update(set(literals) - {"none", "export", "test", "Windows", "engine-lab", "neon-swarm", "sky-citadel",
                                                    "physics", "physics2d"})
                if "actions/save-compile-cache" in job:
                    self.assertRegex(job, r"uses: \./\.github/actions/save-compile-cache\s*(#.*\s*)*\Z", name)
                    self.assertTrue(group is None or "github.job" in group.group(1)
                                    or f"'{name}'" in group.group(1), name)
                    owners.add(name)
                elif setup and "&producer-rust" not in job:
                    self.assertTrue(group, f"{name} restores an archive that nothing saves")
        # These run the steps of action-release and games.
        owners.update({"lab-release", "games-other-neon-swarm", "games-other-sky-citadel"})
        self.assertLessEqual(readers, owners)
        guide = (ROOT / "docs/guides/testing-and-ci.md").read_text(encoding="utf-8")
        table = guide.split("| Archive owner |", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(set(re.findall(r"(?m)^\| `([\w-]+)`", table)), owners)


def find_bash():
    if os.name == "nt":  # PATH may offer the WSL launcher first
        git = shutil.which("git")
        for parent in Path(git).parents if git else []:
            if (parent / "bin/bash.exe").is_file():
                return str(parent / "bin/bash.exe")
        return None
    return shutil.which("bash")


@unittest.skipUnless(find_bash(), "bash is required")
class WindowsNextestInstallTests(unittest.TestCase):
    """Runs the action's own Windows script with a fake download."""

    ARCHIVE = "cargo-nextest-0.9.154-x86_64-pc-windows-msvc.tar.gz"
    DIGEST = "f87b8ed439cdcee1a9d623a9535babf964ab02854904c8a25380d8bded267b40"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = Path(directory.name)
        step = steps("setup-rust")["Install verified cargo-nextest (0.9.154, Windows)"]
        self.script = textwrap.dedent(step.split("      run: |\n", 1)[1].split("\n    - name:")[0])
        self.assertIn(self.DIGEST, self.script)
        self.stub("cygpath", 'echo "$2"')
        self.stub("curl", '[ -f served ] || exit 22\nwhile [ "$1" != -o ]; do shift; done\n'
                          'cp served "$2"')

    def stub(self, name, body):
        file = self.dir / "stubs" / name
        file.parent.mkdir(exist_ok=True)
        file.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8", newline="\n")
        file.chmod(0o755)

    def archive(self, version):
        data = f"#!/bin/sh\necho 'cargo-nextest {version} (test)'\n".encode()
        with tarfile.open(self.dir / "served", "w:gz") as tar:
            entry = tarfile.TarInfo("cargo-nextest.exe")
            entry.size, entry.mode = len(data), 0o755
            tar.addfile(entry, io.BytesIO(data))
        return hashlib.sha256((self.dir / "served").read_bytes()).hexdigest()

    def install(self, digest=DIGEST, arch="X64"):
        script = 'export PATH="$PWD/stubs:$PATH"\n' + self.script.replace(self.DIGEST, digest)
        (self.dir / "step.sh").write_text(script, encoding="utf-8", newline="\n")
        return subprocess.run(
            [find_bash(), "--noprofile", "--norc", "-eo", "pipefail", "step.sh"],
            cwd=self.dir, capture_output=True, text=True,
            env={**os.environ, "RUNNER_ARCH": arch, "GITHUB_PATH": "github_path"})

    def assert_failed(self, result, message):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(f"::error::{message}", result.stdout)
        self.assertFalse((self.dir / "github_path").exists())

    def test_verified_download_and_cache_hit_are_put_on_path(self):
        digest = self.archive("0.9.154")
        first = self.install(digest)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.assertIn(".tools/bin", (self.dir / "github_path").read_text())
        (self.dir / "served").unlink()  # a cache hit needs no download
        second = self.install(digest)
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)

    def test_wrong_download_is_never_extracted(self):
        self.archive("0.9.154")
        self.assert_failed(self.install(), "SHA-256 mismatch")
        self.assertFalse((self.dir / ".tools/bin/cargo-nextest.exe").exists())
        self.assertFalse((self.dir / ".tools/cache" / self.ARCHIVE).exists())

    def test_corrupt_cache_hit_is_rejected(self):
        cached = self.dir / ".tools/cache" / self.ARCHIVE
        cached.parent.mkdir(parents=True)
        cached.write_bytes(b"corrupt")
        result = self.install()
        self.assertIn("failed its SHA-256 check", result.stdout)
        self.assert_failed(result, "Download failed")

    def test_wrong_version_and_architecture_fail(self):
        self.assert_failed(self.install(self.archive("0.9.1540")), "Expected cargo-nextest")
        self.assert_failed(self.install(arch="ARM64"), "No pinned Windows cargo-nextest")


@unittest.skipUnless(find_bash(), "bash is required")
class SaveCompileCacheTests(unittest.TestCase):
    def test_only_crates_used_by_this_job_are_kept(self):
        step = steps("save-compile-cache")["Drop crates this job did not use"]
        script = textwrap.dedent(step.split("      run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as directory:
            cache = Path(directory) / "cache/a/b"
            cache.mkdir(parents=True)
            for name, age in (("unused", 50), (".job-started", 30), ("reused", 10), ("new", 0)):
                file = (cache.parents[1] if name.startswith(".") else cache) / name
                file.write_text(name)
                stamp = file.stat().st_mtime - age
                os.utime(file, (stamp, stamp))
            script = "sccache() { echo \"sccache $*\"; }\n" + script
            result = subprocess.run(
                [find_bash(), "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
                cwd=directory, capture_output=True, text=True,
                env={**os.environ, "SCCACHE_DIR": "cache"})
            self.assertEqual(result.returncode, 0, result.stderr)
            left = {p.name for p in (Path(directory) / "cache").rglob("*") if p.is_file()}
            self.assertEqual(left, {"reused", "new"})


if __name__ == "__main__":
    unittest.main()
