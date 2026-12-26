import importlib.util
import io
import json
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "sync_example_lockfiles",
    Path(__file__).resolve().parents[1] / "sync-example-lockfiles.py",
)
sync_mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sync_mod)


class SyncExampleLockfilesTests(unittest.TestCase):
    def test_discover_example_manifests_filters_lockfiles_and_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, has_lock in [
                ("alpha", True),
                ("beta", False),
                ("gamma", True),
            ]:
                d = root / "examples" / name
                d.mkdir(parents=True)
                (d / "Cargo.toml").write_text('[package]\nname = "x"\n', encoding="utf-8")
                if has_lock:
                    (d / "Cargo.lock").write_text("# lock\n", encoding="utf-8")
            (root / "examples" / "not-rust").mkdir(parents=True)
            (root / "examples" / "not-rust" / "README.md").write_text("# hi\n", encoding="utf-8")

            locked = [p.parent.name for p in sync_mod.discover_example_manifests(root, require_lockfile=True)]
            self.assertEqual(locked, ["alpha", "gamma"])

            all_manifests = [p.parent.name for p in sync_mod.discover_example_manifests(root, require_lockfile=False)]
            self.assertEqual(all_manifests, ["alpha", "beta", "gamma"])

            filtered = [
                p.parent.name
                for p in sync_mod.discover_example_manifests(root, require_lockfile=False, only=["beta", "gamma"])
            ]
            self.assertEqual(filtered, ["beta", "gamma"])

    def test_check_reports_failure_and_nonzero_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("good-game", "stale-game"):
                d = root / "examples" / name
                d.mkdir(parents=True)
                (d / "Cargo.toml").write_text('[package]\nname = "x"\n', encoding="utf-8")
                (d / "Cargo.lock").write_text("# lock\n", encoding="utf-8")

            def fake_run(args, cwd):
                if cwd.name == "stale-game":
                    return subprocess.CompletedProcess(
                        ["cargo", *args],
                        101,
                        stdout="",
                        stderr="error: the lock file Cargo.lock needs to be updated but --locked was passed",
                    )
                return subprocess.CompletedProcess(["cargo", *args], 0, stdout="{}", stderr="")

            with mock.patch.object(sync_mod, "_run_cargo", side_effect=fake_run):
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = sync_mod.main(["--check", "--root", str(root), "--json"])
                self.assertEqual(rc, 1)
                payload = json.loads(buf.getvalue())
                self.assertFalse(payload["passed"])
                self.assertEqual(payload["checked"], 2)
                by_name = {r["example"]: r for r in payload["results"]}
                self.assertTrue(by_name["good-game"]["passed"])
                self.assertFalse(by_name["stale-game"]["passed"])
                self.assertIn("--locked", by_name["stale-game"]["detail"])

    def test_sync_falls_back_to_unlocked_metadata_when_update_workspace_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            d = root / "examples" / "demo"
            d.mkdir(parents=True)
            manifest = d / "Cargo.toml"
            lockfile = d / "Cargo.lock"
            manifest.write_text('[package]\nname = "demo"\n', encoding="utf-8")
            lockfile.write_text("# stale\n", encoding="utf-8")

            calls = []

            def fake_run(args, cwd):
                calls.append(args[:2])
                if args[0] == "update":
                    return subprocess.CompletedProcess(["cargo", *args], 101, "", "workspace update failed")
                if args[0] == "metadata" and "--locked" not in args:
                    lockfile.write_text("# refreshed\n", encoding="utf-8")
                    return subprocess.CompletedProcess(["cargo", *args], 0, "{}", "")
                return subprocess.CompletedProcess(["cargo", *args], 0, "{}", "")

            with mock.patch.object(sync_mod, "_run_cargo", side_effect=fake_run):
                result = sync_mod.sync_manifest(manifest)

            self.assertTrue(result["passed"])
            self.assertTrue(result["updated"])
            self.assertEqual(result["action"], "metadata (unlocked)")
            self.assertEqual(calls, [["update", "--workspace"], ["metadata", "--manifest-path"], ["metadata", "--manifest-path"]])

    def test_end_to_end_self_test(self):
        result = sync_mod.self_test()
        self.assertTrue(result["passed"])
        self.assertEqual(sync_mod.main(["--self-test"]), 0)


if __name__ == "__main__":
    unittest.main()
