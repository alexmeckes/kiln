import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest

RUNNER_PATH = Path(__file__).resolve().parents[1] / "verify" / "run-verify-suite.py"
SPEC = importlib.util.spec_from_file_location("run_verify_suite", RUNNER_PATH)
runner = importlib.util.module_from_spec(SPEC)
import sys
sys.modules[SPEC.name] = runner
SPEC.loader.exec_module(runner)


class VerifySuiteRunnerTests(unittest.TestCase):
    def test_catalog_scripts_exist(self):
        self.assertGreaterEqual(len(runner.VERIFY_CHECKS), 3)
        ids = [item.id for item in runner.VERIFY_CHECKS]
        self.assertEqual(len(ids), len(set(ids)), "Check IDs must be unique")
        for item in runner.VERIFY_CHECKS:
            self.assertIn(item.tier, ("fast", "full"))
            self.assertTrue(item.path.is_file(), f"Missing verify script: {item.path}")

    def test_select_checks_tiers_and_filters(self):
        fast = runner.select_checks(runner.VERIFY_CHECKS, tier="fast")
        full = runner.select_checks(runner.VERIFY_CHECKS, tier="full")
        self.assertTrue(fast)
        self.assertTrue(all(item.tier == "fast" for item in fast))
        self.assertGreater(len(full), len(fast))

        filtered = runner.select_checks(
            runner.VERIFY_CHECKS,
            tier="full",
            filters=["BUILD-STORAGE,debug-world"],
        )
        self.assertEqual([item.id for item in filtered], ["build-storage", "debug-world-workflow"])

        missing = runner.select_checks(runner.VERIFY_CHECKS, tier="fast", filters=["nonexistent"])
        self.assertEqual(missing, [])

    def test_list_mode_and_empty_filter_exit_codes(self):
        out = io.StringIO()
        err = io.StringIO()
        code = runner.main(["--tier", "fast", "--list"], stdout_stream=out, stderr_stream=err)
        self.assertEqual(code, 0)
        self.assertEqual(err.getvalue(), "")
        lines = [line for line in out.getvalue().splitlines() if line.strip()]
        self.assertEqual(len(lines), len(runner.select_checks(runner.VERIFY_CHECKS, tier="fast")))
        self.assertIn("verify-game", out.getvalue())

        out2 = io.StringIO()
        err2 = io.StringIO()
        code2 = runner.main(
            ["--tier", "fast", "--filter", "definitely-no-match"],
            stdout_stream=out2,
            stderr_stream=err2,
        )
        self.assertEqual(code2, 2)
        self.assertIn("No verification checks matched", err2.getvalue())

    def test_parallel_execution_runs_concurrently_and_writes_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            checks = []
            for idx in range(4):
                script = root / f"ok_{idx}.py"
                script.write_text(
                    "import time\ntime.sleep(0.15)\nprint('ok', flush=True)\n",
                    encoding="utf-8",
                )
                checks.append(
                    runner.VerifyCheck(
                        id=f"ok-{idx}",
                        script=str(script),
                        tier="fast",
                        description=f"Synthetic check {idx}",
                    )
                )

            json_out = root / "summary.json"
            out = io.StringIO()
            err = io.StringIO()
            rc = runner.main(
                ["--tier", "fast", "--jobs", "4", "--json-out", str(json_out)],
                checks=checks,
                cwd=root,
                stdout_stream=out,
                stderr_stream=err,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(err.getvalue(), "")
            payload = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(payload["passed"], 4)
            self.assertEqual(payload["failed"], 0)
            self.assertEqual(payload["executed"], 4)
            # 4 x 0.15s = 0.60s serial; running in parallel should beat cumulative significantly.
            self.assertLess(payload["wall_elapsed_s"], payload["cumulative_elapsed_s"])

    def test_failure_buffers_stdout_and_stderr_and_returns_nonzero(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ok_script = root / "pass_one.py"
            ok_script.write_text("print('hidden unless verbose')\n", encoding="utf-8")
            bad_script = root / "fail_one.py"
            bad_script.write_text(
                "import sys\nprint('diagnostic-out')\nprint('diagnostic-err', file=sys.stderr)\nsys.exit(3)\n",
                encoding="utf-8",
            )
            checks = [
                runner.VerifyCheck("pass-one", str(ok_script), "fast", "passes"),
                runner.VerifyCheck("fail-one", str(bad_script), "fast", "fails"),
            ]
            out = io.StringIO()
            err = io.StringIO()
            rc = runner.main(
                ["--tier", "fast", "--jobs", "2"],
                checks=checks,
                cwd=root,
                stdout_stream=out,
                stderr_stream=err,
            )
            self.assertEqual(rc, 3)
            self.assertIn("[PASS]", out.getvalue())
            self.assertNotIn("hidden unless verbose", out.getvalue())
            self.assertIn("[FAIL (exit 3)]", err.getvalue())
            self.assertIn("diagnostic-out", err.getvalue())
            self.assertIn("diagnostic-err", err.getvalue())

    def test_fail_fast_stops_remaining_checks_when_serial(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            first = root / "first.py"
            first.write_text("import sys\nsys.exit(1)\n", encoding="utf-8")
            marker = root / "should_not_run.txt"
            second = root / "second.py"
            second.write_text(
                f"from pathlib import Path\nPath({str(marker)!r}).write_text('ran')\n",
                encoding="utf-8",
            )
            checks = [
                runner.VerifyCheck("first", str(first), "fast", "fails first"),
                runner.VerifyCheck("second", str(second), "fast", "skipped by fail-fast"),
            ]
            out = io.StringIO()
            err = io.StringIO()
            rc = runner.main(
                ["--tier", "fast", "--jobs", "1", "--fail-fast"],
                checks=checks,
                cwd=root,
                stdout_stream=out,
                stderr_stream=err,
            )
            self.assertEqual(rc, 1)
            self.assertFalse(marker.exists(), "Second check should not have started under --fail-fast")

    def test_timeout_marks_check_failed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            slow = root / "slow.py"
            slow.write_text("import time\ntime.sleep(5)\n", encoding="utf-8")
            checks = [runner.VerifyCheck("slow", str(slow), "fast", "sleeps")]
            out = io.StringIO()
            err = io.StringIO()
            rc = runner.main(
                ["--tier", "fast", "--jobs", "1", "--timeout", "0.1"],
                checks=checks,
                cwd=root,
                stdout_stream=out,
                stderr_stream=err,
            )
            self.assertEqual(rc, 124)
            self.assertIn("[TIMEOUT]", err.getvalue())
            self.assertIn("timed out", err.getvalue())


if __name__ == "__main__":
    unittest.main()
