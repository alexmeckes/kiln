import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location(
    "check_fast",
    Path(__file__).resolve().parents[1] / "check-fast.py",
)
check_fast = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = check_fast
SPEC.loader.exec_module(check_fast)


def _make_fake_repo(tmp: Path, *, with_sync_script: bool = False) -> Path:
    tmp.mkdir(parents=True, exist_ok=True)
    (tmp / "Cargo.toml").write_text("[workspace]\nmembers = []\n", encoding="utf-8")
    for crate in ("engine_core", "engine_render", "engine_web"):
        crate_dir = tmp / "crates" / crate
        (crate_dir / "src").mkdir(parents=True)
        (crate_dir / "src/lib.rs").touch()
        (crate_dir / "Cargo.toml").write_text(
            f'[package]\nname = "{crate}"\nversion = "0.1.0"\n',
            encoding="utf-8",
        )
    vendor_dir = tmp / "crates" / "vendor" / "patched"
    vendor_dir.mkdir(parents=True)
    (vendor_dir / "Cargo.toml").write_text('[package]\nname = "patched"\n', encoding="utf-8")

    # Two examples with Cargo.lock and one without Cargo.lock.
    for ex in ("action-game", "engine-lab"):
        ex_dir = tmp / "examples" / ex
        ex_dir.mkdir(parents=True)
        (ex_dir / "Cargo.toml").write_text(f'[package]\nname = "{ex}"\n', encoding="utf-8")
        (ex_dir / "Cargo.lock").write_text("# lock\n", encoding="utf-8")
    no_lock = tmp / "examples" / "scripted-arcade"
    no_lock.mkdir(parents=True)
    (no_lock / "Cargo.toml").write_text('[package]\nname = "scripted"\n', encoding="utf-8")

    if with_sync_script:
        scripts_dir = tmp / "scripts"
        scripts_dir.mkdir(parents=True, exist_ok=True)
        (scripts_dir / "sync-example-lockfiles.py").write_text("#!/usr/bin/env python3\n", encoding="utf-8")

    return tmp


class TestStageSelection(unittest.TestCase):
    def test_default_stage_order(self):
        self.assertEqual(
            check_fast.select_stages(),
            ["format", "policy", "lockfiles", "clippy", "rust-tests", "host-tests"],
        )

    def test_only_comma_and_repeated_preserves_canonical_order(self):
        self.assertEqual(
            check_fast.select_stages(only=["host-tests,format", "policy"]),
            ["format", "policy", "host-tests"],
        )

    def test_skip_rust_and_skip_host(self):
        self.assertEqual(
            check_fast.select_stages(skip_rust=True),
            ["format", "policy", "lockfiles", "host-tests"],
        )
        self.assertEqual(
            check_fast.select_stages(skip_host=True),
            ["format", "policy", "lockfiles", "clippy", "rust-tests"],
        )
        self.assertEqual(
            check_fast.select_stages(skip_rust=True, skip_host=True),
            ["format", "policy", "lockfiles"],
        )

    def test_unknown_stage_raises(self):
        with self.assertRaises(ValueError) as ctx:
            check_fast.select_stages(only=["format,bogus"])
        self.assertIn("bogus", str(ctx.exception))


class TestChangedCrateMapping(unittest.TestCase):
    def test_discover_workspace_crates_excludes_vendor(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))
            crates = check_fast.discover_workspace_crates(root)
            self.assertEqual(
                crates,
                {
                    "engine_core": "engine_core",
                    "engine_render": "engine_render",
                    "engine_web": "engine_web",
                },
            )
            self.assertNotIn("vendor", crates)

    def test_maps_modified_crates(self):
        mapping = {
            "engine_core": "engine_core",
            "engine_render": "engine_render",
            "engine_web": "engine_web",
        }
        scope = check_fast.map_changed_files_to_crates(
            [
                "crates/engine_core/src/lib.rs",
                "crates/engine_render/tests/smoke.rs",
                "docs/guides/testing-and-ci.md",
            ],
            mapping,
        )
        self.assertFalse(scope.workspace_wide)
        self.assertTrue(scope.rust_touched)
        self.assertEqual(scope.crates, ("engine_core", "engine_render"))

    def test_root_cargo_change_is_workspace_wide(self):
        mapping = {"engine_core": "engine_core"}
        for path in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/config.toml", "crates/vendor/x/lib.rs"):
            scope = check_fast.map_changed_files_to_crates([path], mapping)
            self.assertTrue(scope.workspace_wide, f"expected workspace_wide for {path}")
            self.assertTrue(scope.rust_touched)

    def test_docs_only_change_skips_rust(self):
        mapping = {"engine_core": "engine_core"}
        scope = check_fast.map_changed_files_to_crates(
            ["docs/README.md", "scripts/README.md"],
            mapping,
        )
        self.assertFalse(scope.workspace_wide)
        self.assertFalse(scope.rust_touched)
        self.assertEqual(scope.crates, ())

    def test_detect_changed_files_falls_back_from_origin_main_to_main(self):
        calls = []

        def fake_git(root, args):
            calls.append(tuple(args))
            if args == ["diff", "--name-only", "--no-renames", "-z", "origin/main...HEAD"]:
                return None
            if args == ["diff", "--name-only", "--no-renames", "-z", "main...HEAD"]:
                return ["crates/engine_core/src/lib.rs"]
            if args == ["diff", "--name-only", "--no-renames", "-z", "--cached"]:
                return ["docs/README.md"]
            if args == ["diff", "--name-only", "--no-renames", "-z"]:
                return []
            if args == ["ls-files", "--others", "--exclude-standard", "-z"]:
                return ["scripts/check-fast.py"]
            return []

        files, resolved_base, ok = check_fast.detect_changed_files(
            Path("/tmp"),
            base="origin/main",
            git_runner=fake_git,
        )
        self.assertTrue(ok)
        self.assertEqual(resolved_base, "main")
        self.assertEqual(
            files,
            ["crates/engine_core/src/lib.rs", "docs/README.md", "scripts/check-fast.py"],
        )
        self.assertIn(("diff", "--name-only", "--no-renames", "-z", "origin/main...HEAD"), calls)

    def test_git_keeps_both_paths_of_a_move_and_unquoted_filenames(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))

            def git(*args):
                subprocess.run(
                    ["git", "-c", "user.email=test@example.invalid", "-c", "user.name=Test",
                     "-c", "commit.gpgsign=false", *args],
                    cwd=root, check=True, stdout=subprocess.DEVNULL,
                )

            git("init", "-q")
            git("add", "-A")
            git("commit", "-qm", "initial")
            git("mv", "crates/engine_core/src/lib.rs", "README.md")
            (root / "crates/engine_render/src/résumé.rs").touch()
            files, _, ok = check_fast.detect_changed_files(root, base="HEAD")
            self.assertTrue(ok)
            self.assertEqual(
                files,
                ["README.md", "crates/engine_core/src/lib.rs", "crates/engine_render/src/résumé.rs"],
            )

    def test_incomplete_git_results_require_workspace_coverage(self):
        def incomplete(root, args):
            return None if args[0] == "ls-files" else ["docs/guide.md"]

        _, _, ok = check_fast.detect_changed_files(Path("/tmp"), git_runner=incomplete)
        self.assertFalse(ok)


class TestStagePlanning(unittest.TestCase):
    def test_policy_runs_five_scripts_in_parallel(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))
            plan = check_fast.build_stage_plan("policy", root, python_exe="python3")
            self.assertTrue(plan.parallel)
            self.assertEqual(
                [cmd.argv for cmd in plan.commands],
                [
                    ("python3", "scripts/check-unsafe-policy.py"),
                    ("python3", "scripts/check-determinism-math.py"),
                    ("python3", "scripts/check-architecture.py"),
                    ("python3", "scripts/check-docs.py"),
                    ("python3", "scripts/check-home-paths.py"),
                ],
            )

    def test_lockfiles_uses_sync_script_when_present_and_metadata_fallback_otherwise(self):
        with tempfile.TemporaryDirectory() as tmp:
            root_without = _make_fake_repo(Path(tmp) / "no_sync", with_sync_script=False)
            plan_fallback = check_fast.build_stage_plan("lockfiles", root_without, python_exe="python3")
            self.assertTrue(plan_fallback.parallel)
            self.assertEqual(
                [cmd.argv for cmd in plan_fallback.commands],
                [
                    ("cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", "examples/action-game/Cargo.toml"),
                    ("cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", "examples/engine-lab/Cargo.toml"),
                ],
            )
            self.assertTrue(all(cmd.quiet_stdout for cmd in plan_fallback.commands))

            root_with = _make_fake_repo(Path(tmp) / "with_sync", with_sync_script=True)
            plan_sync = check_fast.build_stage_plan("lockfiles", root_with, python_exe="python3")
            self.assertFalse(plan_sync.parallel)
            self.assertEqual(
                [cmd.argv for cmd in plan_sync.commands],
                [("python3", "scripts/sync-example-lockfiles.py", "--check")],
            )

    def test_platform_invariants_share_one_process_even_when_nextest_is_installed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))
            host = "engine_platform_host"
            crate = root / "crates" / host
            (crate / "src").mkdir(parents=True)
            (crate / "src/lib.rs").touch()
            (crate / "Cargo.toml").write_text(f'[package]\nname = "{host}"\n')

            def commands(*packages, nextest=True):
                scope = check_fast.ChangeScope("main", (), not packages, packages)
                plan = check_fast.build_stage_plan("rust-tests", root, change_scope=scope, use_nextest=nextest)
                return [" ".join(c.argv) for c in plan.commands]

            platform = f"cargo test --tests -p {host} --locked"
            self.assertEqual(commands(), [
                f"cargo nextest run --tests --workspace --exclude {host} --locked",
                platform,
                "cargo test --doc --workspace --locked",
            ])
            self.assertEqual(commands(host), [platform, f"cargo test --doc -p {host} --locked"])
            self.assertEqual(commands("engine_core", host), [
                "cargo nextest run --tests -p engine_core --locked",
                platform,
                f"cargo test --doc -p engine_core -p {host} --locked",
            ])
            self.assertEqual(commands(nextest=False), [
                "cargo test --tests --workspace --locked",
                "cargo test --doc --workspace --locked",
            ])

    def test_clippy_and_rust_tests_nextest_and_changed_scoping(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))

            # Full workspace clippy includes wasm32 engine_web.
            clippy_full = check_fast.build_stage_plan("clippy", root)
            self.assertEqual(len(clippy_full.commands), 2)
            self.assertIn("--workspace", clippy_full.commands[0].argv)
            self.assertIn("wasm32-unknown-unknown", clippy_full.commands[1].argv)

            # Changed non-web crate runs only targeted -p crate clippy.
            scope_core = check_fast.ChangeScope("main", ("crates/engine_core/src/lib.rs",), False, ("engine_core",))
            clippy_core = check_fast.build_stage_plan("clippy", root, change_scope=scope_core)
            self.assertEqual(len(clippy_core.commands), 1)
            self.assertEqual(
                clippy_core.commands[0].argv,
                ("cargo", "clippy", "-p", "engine_core", "--all-targets", "--locked", "--", "-D", "warnings"),
            )

            # Changed engine_web crate includes wasm32 clippy too.
            scope_web = check_fast.ChangeScope("main", ("crates/engine_web/src/lib.rs",), False, ("engine_web",))
            clippy_web = check_fast.build_stage_plan("clippy", root, change_scope=scope_web)
            self.assertEqual(len(clippy_web.commands), 2)

            # rust-tests nextest vs cargo test fallback.
            tests_nextest = check_fast.build_stage_plan("rust-tests", root, change_scope=scope_core, use_nextest=True)
            self.assertEqual(
                tests_nextest.commands[0].argv,
                ("cargo", "nextest", "run", "--tests", "-p", "engine_core", "--locked"),
            )
            self.assertEqual(
                tests_nextest.commands[1].argv,
                ("cargo", "test", "--doc", "-p", "engine_core", "--locked"),
            )
            tests_cargo = check_fast.build_stage_plan("rust-tests", root, change_scope=None, use_nextest=False)
            self.assertEqual(
                [cmd.argv for cmd in tests_cargo.commands],
                [("cargo", "test", "--tests", "--workspace", "--locked"),
                 ("cargo", "test", "--doc", "--workspace", "--locked")],
            )

            # Only a binary target changed. No --doc invocation is valid here.
            (root / "crates/engine_core/src/lib.rs").unlink()
            (root / "crates/engine_core/src/main.rs").touch()
            binary = check_fast.build_stage_plan("rust-tests", root, change_scope=scope_core)
            self.assertEqual(
                [cmd.argv for cmd in binary.commands],
                [("cargo", "test", "--tests", "-p", "engine_core", "--locked")],
            )

            # Docs-only change skips both clippy and rust-tests cleanly.
            scope_docs = check_fast.ChangeScope("main", ("docs/README.md",), False, ())
            self.assertIsNotNone(check_fast.build_stage_plan("clippy", root, change_scope=scope_docs).skip_reason)
            self.assertIsNotNone(check_fast.build_stage_plan("rust-tests", root, change_scope=scope_docs).skip_reason)


class TestCliAndErrorPropagation(unittest.TestCase):
    def test_list_flag_exits_zero(self):
        buf = io.StringIO()
        code = check_fast.main(["--list"], stream=buf)
        self.assertEqual(code, 0)
        text = buf.getvalue()
        for stage in check_fast.STAGE_ORDER:
            self.assertIn(stage, text)

    def test_unknown_only_stage_exits_two(self):
        code = check_fast.main(["--only", "does-not-exist"], stream=io.StringIO())
        self.assertEqual(code, 2)

    def test_dry_run_does_not_invoke_runner_and_prints_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))
            invoked = []

            def fail_if_called(spec, r, env, capture):
                invoked.append(spec.label)
                return check_fast.CommandOutcome(spec.label, spec.argv, 0, 0.0)

            buf = io.StringIO()
            code = check_fast.main(
                ["--dry-run", "--no-color"],
                root=root,
                command_runner=fail_if_called,
                which_fn=lambda _: None,
                stream=buf,
            )
            self.assertEqual(code, 0)
            self.assertEqual(invoked, [])
            output = buf.getvalue()
            self.assertIn("DRY-RUN", output)
            self.assertIn(" ".join(check_fast.FORMAT_CHECK), output)
            self.assertIn("npm run test:host", output)

    def test_error_propagation_and_fail_fast(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))
            ran = []

            def fake_runner(spec, r, env, capture):
                ran.append(spec.label)
                if spec.label == "determinism-math":
                    return check_fast.CommandOutcome(spec.label, spec.argv, 1, 0.01, stderr="float sin() found")
                return check_fast.CommandOutcome(spec.label, spec.argv, 0, 0.01)

            buf = io.StringIO()
            code = check_fast.main(
                ["--only", "format,policy,host-tests", "--no-color"],
                root=root,
                command_runner=fake_runner,
                which_fn=lambda _: None,
                stream=buf,
            )
            self.assertEqual(code, 1)
            self.assertIn("host-tests", ran)
            self.assertIn("float sin() found", buf.getvalue())
            self.assertIn("FAIL", buf.getvalue())

            # With --fail-fast, host-tests must not run after policy fails.
            ran.clear()
            buf2 = io.StringIO()
            code2 = check_fast.main(
                ["--only", "format,policy,host-tests", "--fail-fast", "--no-color"],
                root=root,
                command_runner=fake_runner,
                which_fn=lambda _: None,
                stream=buf2,
            )
            self.assertEqual(code2, 1)
            self.assertNotIn("host-tests", ran)

    def test_changed_flag_end_to_end_with_docs_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))
            ran = []

            def fake_runner(spec, r, env, capture):
                ran.append(spec.label)
                return check_fast.CommandOutcome(spec.label, spec.argv, 0, 0.01)

            def fake_git(r, args):
                if args[:2] == ["diff", "--name-only"] and args[-1] == "origin/main...HEAD":
                    return ["docs/guides/testing-and-ci.md"]
                return []

            buf = io.StringIO()
            code = check_fast.main(
                ["--changed", "--only", "clippy,rust-tests", "--no-color"],
                root=root,
                command_runner=fake_runner,
                git_runner=fake_git,
                which_fn=lambda _: "/usr/local/bin/cargo-nextest",
                stream=buf,
            )
            self.assertEqual(code, 0)
            self.assertEqual(ran, [])
            self.assertIn("SKIP", buf.getvalue())

    def test_find_cargo_nextest_checks_tools_bin_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertIsNone(check_fast.find_cargo_nextest(root, which_fn=lambda _: None))
            local_bin = root / ".tools" / "bin" / "cargo-nextest"
            local_bin.parent.mkdir(parents=True)
            local_bin.write_text("#!/bin/sh\n", encoding="utf-8")
            os.chmod(local_bin, 0o755)
            self.assertEqual(check_fast.find_cargo_nextest(root, which_fn=lambda _: None), local_bin)

    def test_changed_flag_with_git_failure_falls_back_to_workspace(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = _make_fake_repo(Path(tmp))
            ran_argvs = []

            def fake_runner(spec, r, env, capture):
                ran_argvs.append(spec.argv)
                return check_fast.CommandOutcome(spec.label, spec.argv, 0, 0.01)

            buf = io.StringIO()
            code = check_fast.main(
                ["--changed", "--only", "rust-tests", "--no-color"],
                root=root,
                command_runner=fake_runner,
                git_runner=lambda r, args: None,
                which_fn=lambda _: None,
                stream=buf,
            )
            self.assertEqual(code, 0)
            self.assertEqual(
                ran_argvs,
                [("cargo", "test", "--tests", "--workspace", "--locked"),
                 ("cargo", "test", "--doc", "--workspace", "--locked")],
            )
            self.assertIn("workspace-wide", buf.getvalue())


if __name__ == "__main__":
    unittest.main()
