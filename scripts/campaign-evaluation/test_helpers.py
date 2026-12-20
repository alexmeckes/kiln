#!/usr/bin/env python3
"""Pure/filesystem and lightweight owned-process checks; no engine, browser or agent runs."""
import copy
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import support
from prepare import credit_defect_request, relocate_dependencies
from specification import exact_brief
from score import summarize_attempts, validate_fixture
from launch import admission, EXECUTABLE_PATHS


def graph():
    return {
        "validation_catalog": "catalog-observed",
        "scenes": [
            {"path": "scenes/hub.scene.json", "scene_id": "hub", "document_revision": "h1"},
            {"path": "scenes/main.scene.json", "scene_id": "district", "document_revision": "d1"},
            {"path": "scenes/relay-yard.scene.json", "scene_id": "yard", "document_revision": "y1"},
        ],
        "bundle": {"scenes": {"yard": {
            "id": "yard", "entities": {"settings": {"components": {
                "signal.campaign@1": {"role": "mission", "mission": "relay_yard"},
            }}},
        }}},
    }


def running(pid):
    result = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True)
    status = result.stdout.strip()
    return bool(status) and not status.startswith("Z")


class HelperTests(unittest.TestCase):
    def test_attempt_costs_include_failures_and_require_complete_evidence(self):
        report = support.read(support.SDK / "docs/evidence/campaign-agent-results.json")
        first, second = report["attempts"]
        summary = summarize_attempts(report)
        self.assertEqual(summary["verified_fraction"], 0.5)
        self.assertEqual(summary["failed_attempts"], [second["id"]])
        self.assertIsNone(summary["usd_per_verified_task"])
        self.assertEqual(summary["participant_tokens"]["output_tokens"], 51730)
        self.assertEqual((summary["commands"], summary["failed_commands"]), (133, 10))
        first["participant"]["usage"] *= 2
        self.assertIsNone(summarize_attempts(report)["participant_tokens"])
        first["participant"]["billed_usd"] = 2
        self.assertIsNone(summarize_attempts(report)["usd_per_verified_task"])
        second["participant"]["billed_usd"] = 3
        self.assertEqual(summarize_attempts(report)["usd_per_verified_task"], 5)
        first["full_prespecified_protocol_passed"] = False
        report["denominator"]["full_prespecified_protocol_passed"] = 0
        self.assertIsNone(summarize_attempts(report)["usd_per_verified_task"])
        report["attempts"].pop()
        with self.assertRaises(ValueError):
            summarize_attempts(report)

    def test_defect_changes_only_credit_and_retains_full_guards(self):
        before = graph()
        original = copy.deepcopy(before)
        request = credit_defect_request(before, "stable-retry-id")
        self.assertEqual(before, original)
        self.assertEqual(request["request_id"], "stable-retry-id")
        self.assertEqual(set(request["read_set"]), {item["path"] for item in before["scenes"]})
        self.assertEqual(request["read_set"]["scenes/relay-yard.scene.json"], {"document_id": "yard", "revision": "y1"})
        expected = copy.deepcopy(original["bundle"]["scenes"]["yard"])
        expected["entities"]["settings"]["components"]["signal.campaign@1"]["mission"] = "district"
        self.assertEqual(request["writes"], {"scenes/relay-yard.scene.json": expected})
        self.assertEqual(request["world_roots"], ["scenes/hub.scene.json"])

    def test_wrong_or_already_injected_fixture_is_rejected(self):
        value = graph()
        value["bundle"]["scenes"]["yard"]["entities"]["settings"]["components"]["signal.campaign@1"]["mission"] = "district"
        with self.assertRaisesRegex(ValueError, "unmodified Yard"):
            credit_defect_request(value, "new-id-must-not-retry-an-uncertain-write")

    def test_fixture_copy_omits_runtime_history_and_does_not_replace(self):
        with tempfile.TemporaryDirectory() as directory:
            source, destination = Path(directory) / "source", Path(directory) / "copy"
            source.mkdir()
            for name in ("game/src/lib.rs", "scenes/main.scene.json", ".engine/receipts/old.json", "target/cache"):
                path = source / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name)
            support.copy_source(source, destination)
            self.assertTrue((destination / "scenes/main.scene.json").exists())
            self.assertFalse((destination / ".engine").exists())
            self.assertFalse((destination / "target").exists())
            with self.assertRaises(FileExistsError):
                support.copy_source(source, destination)

    def test_evidence_writes_never_overwrite(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "request.json"
            support.write_new(path, {"request_id": "first"})
            before = path.read_bytes()
            with self.assertRaises(FileExistsError):
                support.write_new(path, {"request_id": "replacement"})
            self.assertEqual(path.read_bytes(), before)

    def test_pending_decision_is_rejected_without_touching_partial_bytes(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory)
            (project / ".engine/transactions").mkdir(parents=True)
            (project / "scenes").mkdir()
            (project / "scenes/hub.scene.json").write_text('{"phase":"partially published"}')
            (project / ".engine/transactions/pending.json").write_text('{"decision":"retained"}')
            before = support.inventory(project)
            with self.assertRaisesRegex(ValueError, "Pending authored decision"):
                support.readonly_authoring_admission(project, ["scenes/hub.scene.json"])
            self.assertEqual(support.inventory(project), before)

    def test_unused_scene_with_pending_history_is_not_recovered_by_discovery(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory)
            history = project / "extra/.engine/scenes/history"
            history.mkdir(parents=True)
            (history / "pending.json").write_text("retained decision")
            (project / "extra/unused.scene.json").write_text("{}")
            before = support.inventory(project)
            with self.assertRaisesRegex(ValueError, "Pending authored decision"):
                support.readonly_authoring_admission(project, [])
            self.assertEqual(support.inventory(project), before)

    def test_missing_observation_metadata_is_not_created(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory)
            (project / ".engine").mkdir()
            (project / ".engine/project.lock").touch()
            (project / "unused.scene.json").write_text("{}")
            before = support.inventory(project)
            with self.assertRaisesRegex(ValueError, "Missing scene observation metadata"):
                support.readonly_authoring_admission(project, [])
            self.assertEqual(support.inventory(project), before)

    def test_selected_development_admission_never_changes_publication(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / ".engine").mkdir()
            dev = {"profile": "dev", "status": "ready", "stale": False,
                   "build_id": "dev-id", "source_hash": "dev-source", "native": "/dev/native", "web": "/dev/web"}
            support.write_new(root / ".engine/build-status-dev.json", dev)
            selected = root / ".engine/build-status.json"
            support.write_new(selected, dev)
            self.assertEqual(support.require_selected_development(root)["build_id"], "dev-id")
            for defect, message in [({**dev, "profile": "release"}, "development publication"),
                                    ({**dev, "build_id": "different"}, "differs"),
                                    ({**dev, "stale": True}, "development publication")]:
                selected.write_text(json.dumps(defect))
                before = support.inventory(root)
                with self.assertRaisesRegex(ValueError, message):
                    support.require_selected_development(root)
                self.assertEqual(support.inventory(root), before)

    def test_draft_cannot_score_or_launch(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "draft.json"
            support.write_new(path, {"format": "agent-campaign-fixture-v1", "status": "draft"})
            with self.assertRaisesRegex(ValueError, "controls/frozen"):
                validate_fixture(path)
            with self.assertRaisesRegex(ValueError, "draft"):
                admission(path, path, "add-1")

    def test_executable_helper_pin_coverage(self):
        helpers = {path.resolve() for path in Path(__file__).parent.iterdir() if path.suffix in {".py", ".mjs"}}
        self.assertTrue(helpers.issubset({path.resolve() for path in EXECUTABLE_PATHS.values()}))
        self.assertTrue(all(path.is_file() for path in EXECUTABLE_PATHS.values()))

    def test_external_fixture_relocates_engine_and_cargo_without_moving_local_inputs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, destination = root / "source", root / "copy"
            source.mkdir()
            (source / "game").mkdir()
            (source / "scenes").mkdir()
            (source / "scenes/main.scene.json").write_text("{}")
            (source / "engine.toml").write_text(
                f'engine_path = {json.dumps(str(support.SDK))}\ngame_crate = "game"\nentry_scene = "scenes/main.scene.json"\n'
            )
            relative = os.path.relpath(support.SDK / "crates/engine_core", source / "game")
            (source / "game/Cargo.toml").write_text(f'engine_core = {{ path = {json.dumps(relative)} }}\n')
            support.copy_source(source, destination)
            relocate_dependencies(source, destination)
            manifest = (destination / "engine.toml").read_text()
            self.assertIn('engine_path = ' + json.dumps(str(support.SDK)), manifest)
            self.assertIn('game_crate = "game"', manifest)
            self.assertIn('entry_scene = "scenes/main.scene.json"', manifest)
            self.assertIn(str(support.SDK / "crates/engine_core"), (destination / "game/Cargo.toml").read_text())

    def test_brief_omits_repair_solution_and_cannot_prohibit_its_own_project(self):
        text = exact_brief("repair_credit", Path("/tmp/assigned-game"), ["/tmp/private-coordinator"])
        self.assertIn("wrong completion credit", text)
        self.assertNotIn("settings.mission", text)
        self.assertNotIn("relay_yard -> district", text)
        with self.assertRaisesRegex(ValueError, "own assigned project"):
            exact_brief("add_mission", Path("/tmp/assigned-game"), ["/tmp"])

    def test_acceptance_rejects_sdk_drift_before_any_runtime_command(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.json"
            support.write_new(path, {
                "format": "agent-campaign-fixture-v1", "status": "controls",
                "pins": {name: support.pin(value) for name, value in EXECUTABLE_PATHS.items()},
                "sdk_source_sha256": "original-frozen-tree",
            })
            with mock.patch.object(support.runner, "source_manifest", return_value={"sha256": "changed-tree"}):
                with self.assertRaisesRegex(ValueError, "SDK source differs"):
                    validate_fixture(path)

    def test_owned_command_retains_stdin_streams_and_exit(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prompt = root / "brief.txt"
            prompt.write_text("fixed brief")
            result = support.run_owned([
                sys.executable, "-c", "import sys; print(sys.stdin.read()); print('diagnostic',file=sys.stderr)",
            ], root, root / "run", 5, prompt)
            self.assertEqual(result["exit_code"], 0)
            self.assertEqual((root / "run/stdout.log").read_text().strip(), "fixed brief")
            self.assertEqual((root / "run/stderr.log").read_text().strip(), "diagnostic")
            self.assertFalse(result["timed_out"])
            self.assertTrue(result["cleanup_passed"])
            self.assertEqual(result["cleanup_observation"]["surviving_observed"], {})

    def test_timeout_kills_observed_descendant_in_its_own_session(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            child_program = "import signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); time.sleep(30)"
            program = (
                "import subprocess,sys,time,pathlib; "
                f"child=subprocess.Popen([sys.executable,'-c',{child_program!r}],start_new_session=True); "
                f"pathlib.Path({str(root / 'descendant.pid')!r}).write_text(str(child.pid)); time.sleep(30)"
            )
            result = support.run_owned([sys.executable, "-c", program], root, root / "run", 1.3)
            descendant = int((root / "descendant.pid").read_text())
            self.assertTrue(result["timed_out"])
            self.assertIn(descendant, result["observed_owned_processes"])
            deadline = time.monotonic() + 2
            while running(descendant) and time.monotonic() < deadline:
                time.sleep(0.02)
            self.assertFalse(running(descendant))
            self.assertEqual(result["cleanup_errors"], [])
            self.assertTrue(result["cleanup_passed"])

    def test_normal_exit_still_cleans_observed_background_child(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            child_program = "import signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); time.sleep(30)"
            program = (
                "import subprocess,sys,time,pathlib; "
                f"child=subprocess.Popen([sys.executable,'-c',{child_program!r}],start_new_session=True); "
                f"pathlib.Path({str(root / 'descendant.pid')!r}).write_text(str(child.pid)); "
                f"ack=pathlib.Path({str(root / 'observed.ack')!r}); deadline=time.monotonic()+10; "
                "\nwhile not ack.exists() and time.monotonic()<deadline: time.sleep(.02)\n"
                "assert ack.exists(), 'Supervisor never observed the separate-session child'"
            )
            original_observe = support.observe_descendants
            def acknowledge_observation(child, owned):
                original_observe(child, owned)
                pidfile = root / "descendant.pid"
                if pidfile.exists() and int(pidfile.read_text()) in owned:
                    (root / "observed.ack").touch()
            # Prove cleanup after the *observed* child's leader exits, without
            # assuming an OS scheduling delay will run the polling loop in time.
            with mock.patch.object(support, "observe_descendants", side_effect=acknowledge_observation):
                result = support.run_owned([sys.executable, "-c", program], root, root / "run", 15)
            descendant = int((root / "descendant.pid").read_text())
            self.assertEqual(result["exit_code"], 0)
            self.assertFalse(result["timed_out"])
            self.assertIn(descendant, result["observed_owned_processes"])
            deadline = time.monotonic() + 2
            while running(descendant) and time.monotonic() < deadline:
                time.sleep(0.02)
            self.assertFalse(running(descendant))
            self.assertTrue(result["cleanup_passed"])

    def test_sigterm_to_coordinator_retains_report_and_kills_owned_descendant(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            child_program = "import signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); time.sleep(30)"
            leader_program = (
                "import subprocess,sys,time,pathlib; "
                f"child=subprocess.Popen([sys.executable,'-c',{child_program!r}],start_new_session=True); "
                f"pathlib.Path({str(root / 'descendant.pid')!r}).write_text(str(child.pid)); time.sleep(30)"
            )
            coordinator_program = (
                f"import sys; sys.path.insert(0,{str(Path(__file__).parent)!r}); "
                "from pathlib import Path; import support; "
                f"support.run_owned([sys.executable,'-c',{leader_program!r}],Path({str(root)!r}),Path({str(root / 'run')!r}),30)"
            )
            coordinator = subprocess.Popen([sys.executable, "-c", coordinator_program], start_new_session=True)
            descendant = None
            try:
                deadline = time.monotonic() + 5
                while not (root / "descendant.pid").exists() and time.monotonic() < deadline:
                    time.sleep(0.02)
                descendant = int((root / "descendant.pid").read_text())
                time.sleep(0.7)  # Allow one documented ownership-observation interval.
                coordinator.send_signal(signal.SIGTERM)
                coordinator.wait(timeout=8)
                result = support.read(root / "run/process.json")
                self.assertTrue(result["interrupted"])
                self.assertTrue(result["cleanup_passed"])
                self.assertIn(str(descendant), result["observed_owned_processes"])
                self.assertEqual(result["cleanup_observation"]["surviving_observed"], {})
                self.assertFalse(running(descendant))
            finally:
                if coordinator.poll() is None:
                    coordinator.kill()
                    coordinator.wait()
                if descendant and running(descendant):
                    os.kill(descendant, signal.SIGKILL)


if __name__ == "__main__":
    unittest.main(verbosity=2)
