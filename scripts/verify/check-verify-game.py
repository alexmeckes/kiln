#!/usr/bin/env python3
"""Failure-path tests for the orchestration caller; no compiler or browser needed."""
import importlib.util
import contextlib
import io
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("workflow", Path(__file__).resolve().parents[1] / "verify-game.py")
workflow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workflow)


class FakeRunner(workflow.Runner):
    def __init__(self, args, fault=None):
        super().__init__(args)
        self.calls, self.fault = [], fault
        self.paths = ["test.json"]

    def initialize_receipts(self):
        # These workflow-order tests stub commands; resume has real-process tests.
        pass

    def engine(self, stage, *command):
        self.calls.append(stage)
        self.stage = stage
        status = {"build_id": "dev", "status": "ready", "stale": False,
                  "source_hash": "source", "current_source_hash": "source",
                  "retained_profiles": {"release": {"build_id": "release", "stale": False}}}
        if stage == "doctor":
            return {"passed": self.fault != "doctor", "findings": []}
        if stage in ["suite", "suite-after-native", "suite-after-build"]:
            assert command == ("test-suite",)
            return {"suite_id": "changed" if self.fault == "suite_edit" and stage == "suite-after-build" else "suite", "case_count": 0 if self.fault == "empty_suite" else len(self.paths), "cases": [{"path": p} for p in self.paths]}
        if stage == "discovery":
            return {"manifest": {"entry_scene": "scene.json", "tests": self.paths}, "scenes": [{"path":"scene.json"}]}
        if stage == "before-simulation" and self.fault == "sdk_edit":
            status["stale"] = True
        if stage == "export":
            package = self.args.output / "player"
            (package / "pkg").mkdir(parents=True)
            (package / "pkg/game.wasm").write_bytes(b"wasm")
            (package / "export-manifest.json").write_text(json.dumps({"application_build": {"build_id": "release"}}))
        if stage == "final-status" and self.fault == "release_edit":
            status["retained_profiles"]["release"]["stale"] = True
        if stage == "final-status" and self.fault == "final_sdk_edit":
            status["stale"] = True
        return status

    def command(self, name, command, **kwargs):
        self.calls.append(name)
        self.stage = name
        if name == "test":
            result = {"passed": True}
            if self.fault == "test_report_digest":
                result["executed_evidence_sha256"] = "0" * 64
            (self.args.output / "test.json").write_text(json.dumps(result))
            if self.fault == "runner_log":
                log = self.args.project / "test-results" / "proof" / "verify.log"
                log.parent.mkdir(parents=True, exist_ok=True)
                log.write_text("line\n")
                with log.open("a") as handle:
                    handle.write("more\n")
            if self.fault == "source_edit":
                (self.args.project / "test.json").write_text('{"changed":true}')
            output = self.args.output / "test"
            output.mkdir(exist_ok=True)
            (output / "report.json").write_text(json.dumps({"passed": self.fault != "assertion", "suite_id": "suite",
                "build_id": "other" if self.fault == "test_build" else "dev", "rust_tests": "passed",
                "tests": [{"path": p, "result": {"passed": self.fault != "assertion"}} for p in
                          (self.paths[:-1] if self.fault == "test_incomplete" else self.paths)]}))
            return
        if name == "native-feedback":
            output = self.args.output / "native-feedback"
            output.mkdir(exist_ok=True)
            if self.fault == "native_early":
                raise workflow.Failure("native_feedback_failed", "Native assertion failed")
            (output / "report.json").write_text(json.dumps({"passed": True, "acceptance": False, "evidence_sha256": "a" * 64,
                "source_hash": "changed" if self.fault == "native_sdk" else "source",
                "suite_id": "suite", "case_count": len(self.paths), "cases": [{"path": p, "outcome": "passed",
                    "result": {"passed": self.fault != "native_result"}} for p in
                    (self.paths[:-1] if self.fault == "native_incomplete" else self.paths)]}))
            if self.fault == "native_edit":
                (self.args.project / "test.json").write_text('{"changed":true}')
            return
        if name == "ui-policy":
            (self.args.output / "ui-policy.json").write_text('{"viewports":[[1280,720]],"allow":[]}')
            return
        if name == "ui":
            output = self.args.output / "ui"
            output.mkdir(exist_ok=True)
            (output / "report.json").write_text(json.dumps({"passed": self.fault != "ui", "policy":{"viewports":[[1280,720]]}, "cases": [] if self.fault == "ui_incomplete" else [{"scene":"scene.json", "viewport":[1280,720], "passed":True}]}))
            return
        if name == "simulation":
            output = self.args.output / "simulation"
            output.mkdir(exist_ok=True)
            (output / "report.json").write_text(json.dumps({"passed": self.fault != "simulation", "build_id": "wrong" if self.fault == "simulation_build" else "dev", "suite_id":"suite", "cases": [] if self.fault == "simulation_incomplete" else [{"path":path, "passed":True} for path in self.paths]}))
            if self.fault == "final_source_edit":
                (self.args.project / "test.json").write_text('{"changed":true}')
            return
        if name == "native":
            output = self.args.output / "native"
            output.mkdir()
            (output / "report.json").write_text(json.dumps({
                "passed": self.fault != "native", "target": "macos", "backend": "native",
                "build_id": "wrong" if self.fault == "native_build" else "release",
                "coverage": {"package_integrity": "passed", "native_runtime_and_saves": "failed" if self.fault == "native" else "passed"}}))
            if self.fault == "package_edit":
                (self.args.output / "player/pkg/game.wasm").write_bytes(b"changed")
            if self.fault == "native":
                raise workflow.Failure("native_check_failed", "Device did not present")
            return
        output = self.args.output / "browser"
        output.mkdir()
        (output / "report.json").write_text(json.dumps({"passed": self.fault != "browser", "build_id": "wrong" if self.fault == "browser_build" else "release"}))
        if self.fault == "package_edit":
            (self.args.output / "player/pkg/game.wasm").write_bytes(b"changed")


class WorkflowTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name).resolve()
        self.project, self.output = root / "project", root / "evidence"
        self.project.mkdir()
        self.output.mkdir()
        (self.project / "test.json").write_text('{}')
        self.args = SimpleNamespace(project=self.project, output=self.output, engine=Path('/unused'),
                                    mode='full', target='web', ui_policy={}, config_guard=None, node='node', backend='both', browser_timeout=1, browser_check=None, timeout=1)

    def test_native_failure_and_incomplete_evidence_stop_before_paired_build(self):
        for fault in ['native_early', 'native_incomplete', 'native_edit', 'native_result', 'native_sdk']:
            (self.project / 'test.json').write_text('{}')
            runner = FakeRunner(self.args, fault)
            with self.assertRaises(workflow.Failure):
                runner.run()
            self.assertNotIn('build', runner.calls)
            self.assertNotIn('test', runner.calls)
            self.assertNotIn('simulation', runner.calls)

    def test_native_rerun_uses_discovered_paths_and_keeps_arguments_separate(self):
        case = 'tests/shop counter $(trial).json'
        (self.project / 'tests').mkdir()
        (self.project / case).write_text('{}')
        runner = FakeRunner(self.args, 'native_early')
        runner.paths = [case, 'test.json']
        with self.assertRaisesRegex(workflow.Failure, 'Native assertion failed'):
            runner.run()
        runner.stage = 'native-feedback'
        runner.record_failure({'code': 'failed', 'message': 'scenario failed', 'causes': [
            {'scenario': 'undeclared.json'}, {'scenario': 'test.json', 'scenario_truncated': True},
            {'scenario': case, 'command': ['untrusted']}, {'scenario': case}, {'scenario': 'test.json'}]})
        reruns = runner.summary()['findings'][-1]['remediation']['reruns']
        self.assertEqual(reruns, [{'scenario': name, 'command': [str(self.args.engine), 'feedback',
            '--project', str(self.project), '--request', str(self.project / name), '--timeout-ms', '1000']}
            for name in (case, 'test.json')])
        # A report cannot select another file by substituting a symlink after discovery.
        (self.project / case).unlink()
        (self.project / case).symlink_to(self.project / 'test.json')
        evidence = {'causes': [{'scenario': case}]}
        self.assertNotIn('reruns', runner.failure_remediation(evidence))
        (self.project / case).unlink()
        self.assertNotIn('reruns', runner.failure_remediation(evidence))
        (self.project / case).write_text('{}')
        runner.stage = 'simulation'
        self.assertNotIn('reruns', runner.failure_remediation(evidence))

    def test_native_rerun_deadline_follows_scenario_ticks(self):
        runner = FakeRunner(self.args)
        runner.stage = 'native-feedback'
        runner.paths = ['test.json']
        runner.declared_scenarios = {'test.json'}
        self.args.timeout = 1800
        evidence = {'causes': [{'scenario': 'test.json'}]}
        (self.project / 'test.json').write_text('{"ticks": 10000}')
        command = runner.failure_remediation(evidence)['reruns'][0]['command']
        self.assertEqual(command[-2:], ['--timeout-ms', '250000'])
        # Valid JSON that is not a scenario object, or non-integer ticks, gets no rerun.
        for raw in ('{"ticks": "x"}', 'null', '[1]', '7'):
            with self.subTest(raw=raw):
                (self.project / 'test.json').write_text(raw)
                self.assertNotIn('reruns', runner.failure_remediation(evidence))

    def test_visual_policy_requires_current_evidence_for_both_modes(self):
        (self.project / "checks").mkdir()
        (self.project / "checks/visual.json").write_text('{"cases":[]}')
        for mode in ['iteration', 'full']:
            self.args.mode = mode
            self.args.output = self.output / mode
            self.args.output.mkdir()
            runner = FakeRunner(self.args)
            with self.assertRaises(workflow.Failure) as error:
                runner.run()
            self.assertEqual(error.exception.evidence["code"], "visual_evidence_invalid")
            self.assertIn("visual", runner.calls)
            self.assertNotIn("export", runner.calls)
            self.assertFalse(runner.summary()["full_acceptance"])

    def test_visual_evidence_is_retained_even_on_rule_failure(self):
        import hashlib
        root = self.project / ".engine/evidence/visual"
        root.mkdir(parents=True)
        def artifact(data, extension):
            identifier = hashlib.sha256(data).hexdigest()
            (root / (identifier + extension)).write_bytes(data)
            return identifier
        record = artifact(b"{}", ".json")
        image = workflow.ROOT / "test-assets/particles/atlas.png"
        frame = artifact(image.read_bytes(), ".png")
        case = {"schema":"kiln.visual.check@1", "passed":False,
                "evidence_id":record, "frames":[{"png_sha256":frame,"state_unchanged":True}]}
        report = {"schema":"kiln.loop.check@1", "suite_id":"suite", "passed":False,
                  "visual":{"cases":1,"status":"failed"}, "cases":[{"id":"visual/test","result":case}]}
        with self.assertRaises(workflow.Failure) as error:
            workflow.retain_frames(self.project, self.output, report, "suite")
        self.assertEqual(error.exception.evidence["code"], "visual_check_failed")
        self.assertTrue((self.output / "visual" / (frame + ".png")).is_file())
        report["passed"] = case["passed"] = True
        report["visual"]["status"] = "passed"
        result = workflow.retain_frames(self.project, self.output / "visual", report, "suite")
        self.assertEqual(result["frames"], 1)
        (root / (frame + ".png")).write_bytes(b"changed")
        with self.assertRaises(workflow.Failure) as error:
            workflow.retain_frames(self.project, Path(result["directory"]), report, "suite")
        self.assertEqual(error.exception.evidence["code"], "visual_evidence_invalid")

    def test_success_orders_commands_and_preserves_dev_selection(self):
        runner = FakeRunner(self.args)
        runner.run()
        self.assertTrue(runner.report['passed'])
        self.assertTrue(runner.summary()['full_acceptance'])
        self.assertEqual(set(runner.summary()['coverage'].values()), {'passed'})
        self.assertEqual(runner.calls, ['preflight', 'ui-policy', 'suite', 'native-feedback', 'suite-after-native', 'build', 'doctor', 'discovery', 'suite-after-build', 'test', 'before-ui', 'ui', 'before-simulation', 'simulation', 'before-export', 'export', 'after-export', 'browser', 'final-status'])

    def test_native_routes_existing_checks_and_rejects_failed_or_mismatched_evidence(self):
        import shutil
        self.args.target, self.args.backend = 'macos', 'native'
        for fault in [None, 'native', 'native_build', 'package_edit', 'release_edit', 'doctor']:
            with self.subTest(fault=fault), patch.object(workflow.platform, 'system', return_value='Darwin'):
                runner = FakeRunner(self.args, fault)
                if fault:
                    with self.assertRaises(workflow.Failure) as error:
                        runner.run()
                    runner.record_failure(error.exception.evidence)
                    self.assertFalse(runner.summary()['full_acceptance'])
                    self.assertTrue(runner.summary()['findings'])
                    if fault == 'native':
                        self.assertEqual(runner.report['coverage']['package_integrity'], 'passed')
                        self.assertEqual(runner.report['coverage']['native_runtime_and_saves'], 'failed')
                else:
                    runner.run()
                    self.assertTrue(runner.summary()['full_acceptance'])
                    self.assertEqual(set(runner.report['coverage'].values()), {'passed'})
                    self.assertIsNone(runner.summary()['browser_backend'])
                self.assertNotIn('browser', runner.calls)
                for directory in ['player', 'native']:
                    shutil.rmtree(self.output / directory, ignore_errors=True)

    def test_native_iteration_and_unavailable_host_do_not_launch_devices(self):
        self.args.target, self.args.backend, self.args.mode = 'macos', 'native', 'iteration'
        runner = FakeRunner(self.args)
        with patch.object(workflow.platform, 'system', return_value='Linux'):
            with self.assertRaises(workflow.Failure) as error:
                runner.run()
        self.assertEqual(error.exception.evidence['code'], 'verification_target_unavailable')
        self.assertEqual(runner.calls, [])
        with patch.object(workflow.platform, 'system', return_value='Darwin'):
            runner.run()
        self.assertTrue(runner.report['passed'])
        self.assertFalse(runner.report['full_acceptance'])
        self.assertEqual(runner.report['coverage']['native_runtime_and_saves'], 'skipped')
        self.assertNotIn('export', runner.calls)
        self.assertNotIn('native', runner.calls)

    def test_all_thirteen_declared_cases_are_required(self):
        self.args.mode = 'iteration'
        for fault in [None, 'test_incomplete', 'simulation_incomplete']:
            runner = FakeRunner(self.args, fault)
            runner.paths = [f'test-{i}.json' for i in range(13)]
            if fault:
                with self.assertRaises(workflow.Failure):
                    runner.run()
                self.assertFalse(runner.report['passed'])
            else:
                runner.run()
                self.assertTrue(runner.report['passed'])
                self.assertEqual(len(runner.report['tests']['scenarios']), 13)
                self.assertEqual(runner.report['scenario_count'], 13)

    def test_iteration_runs_all_dev_checks_and_final_guard_without_release_or_browser(self):
        self.args.mode = 'iteration'
        # A stale release is irrelevant to iteration, and a configured hook must
        # remain unexecuted. Node is still used for authored UI and Wasm checks.
        self.args.browser_check = self.project / 'never-execute.mjs'
        runner = FakeRunner(self.args, 'release_edit')
        runner.run()
        result = runner.summary()
        self.assertTrue(result['passed'])
        self.assertFalse(result['full_acceptance'])
        self.assertEqual(result['mode'], 'iteration')
        self.assertEqual(result['coverage'], {
            'native_gameplay': 'passed', 'development_build': 'passed', 'project_diagnostics': 'passed', 'declared_tests': 'passed',
            'authored_ui': 'passed', 'simulation_parity_and_saves': 'passed',
            'release_export': 'skipped', 'browser': 'skipped', 'final_freshness': 'passed'})
        self.assertIsNone(result['browser_backend'])
        self.assertIsNone(result['export'])
        self.assertFalse((self.output / 'player').exists())
        self.assertFalse((self.output / 'browser').exists())
        self.assertEqual(runner.calls, ['preflight', 'ui-policy', 'suite', 'native-feedback', 'suite-after-native', 'build', 'doctor', 'discovery', 'suite-after-build', 'test', 'before-ui', 'ui', 'before-simulation', 'simulation', 'final-status'])

    def test_logs_under_test_results_are_not_source_inputs(self):
        self.args.mode = 'iteration'
        runner = FakeRunner(self.args, 'runner_log')
        runner.run()
        self.assertTrue(runner.summary()['passed'])
        self.assertTrue((self.project / 'test-results' / 'proof' / 'verify.log').is_file())
        guard = json.loads((self.output / 'source-guard.json').read_text())
        self.assertFalse(any(key.startswith('test-results') for key in guard))

    def test_inventory_skips_test_results_but_keeps_bounds_and_symlink_refusal(self):
        root = Path(self.temp.name) / 'inv'
        (root / 'test-results' / 'kstages').mkdir(parents=True)
        (root / 'main.json').write_text('{}')
        for i in range(10001):
            (root / 'test-results' / 'kstages' / f's{i}.json').write_text('{}')
        self.assertEqual(list(workflow.inventory(root)), ['main.json'])
        (root / 'test-results' / 'link').symlink_to(root / 'main.json')
        self.assertEqual(list(workflow.inventory(root)), ['main.json'])
        (root / 'authored').mkdir()
        (root / 'authored' / 'link').symlink_to(root / 'main.json')
        with self.assertRaises(workflow.Failure) as raised:
            workflow.inventory(root)
        self.assertEqual(raised.exception.evidence['code'], 'source_symlink')
        many = Path(self.temp.name) / 'many'
        many.mkdir()
        for i in range(10001):
            (many / f'a{i}.json').write_text('{}')
        with self.assertRaises(workflow.Failure) as raised:
            workflow.inventory(many)
        self.assertEqual(raised.exception.evidence['code'], 'source_limit')

    def test_changed_standalone_test_report_fails_before_parity(self):
        runner = FakeRunner(self.args, "test_report_digest")
        with self.assertRaises(workflow.Failure) as caught:
            runner.run()
        self.assertEqual(caught.exception.evidence["code"], "test_evidence_invalid")
        self.assertNotIn("simulation", runner.calls)

    def test_iteration_rejects_failures_including_edits_during_simulation(self):
        self.args.mode = 'iteration'
        for fault in ['assertion', 'source_edit', 'test_build', 'sdk_edit', 'empty_suite', 'suite_edit', 'test_incomplete',
                      'ui', 'ui_incomplete', 'simulation', 'simulation_build',
                      'simulation_incomplete', 'final_source_edit', 'final_sdk_edit']:
            with self.subTest(fault=fault):
                (self.project / 'test.json').write_text('{}')
                runner = FakeRunner(self.args, fault)
                with self.assertRaises(workflow.Failure):
                    runner.run()
                result = runner.summary()
                self.assertFalse(result['passed'])
                self.assertFalse(result['full_acceptance'])
                self.assertEqual(result['coverage']['final_freshness'], 'not_completed')
                self.assertNotIn('export', runner.calls)
                self.assertNotIn('browser', runner.calls)

    def test_narrowed_browser_success_is_not_full_acceptance(self):
        self.args.backend = 'webgpu'
        runner = FakeRunner(self.args)
        runner.run()
        self.assertTrue(runner.summary()['passed'])
        self.assertFalse(runner.summary()['full_acceptance'])
        self.assertEqual(runner.summary()['browser_backend'], 'webgpu')

    def test_entry_point_defaults_to_full_and_retains_mode_in_report_and_stdout(self):
        for mode in ['full', 'iteration']:
            with self.subTest(mode=mode):
                output = self.output / mode
                arguments = ['verify-game.py', '--project', str(self.project), '--output', str(output)]
                if mode == 'iteration':
                    arguments.extend(['--mode', mode])
                captured = io.StringIO()
                with patch.object(sys, 'argv', arguments), patch.object(workflow, 'Runner', FakeRunner), contextlib.redirect_stdout(captured):
                    self.assertEqual(workflow.main(), 0)
                result = json.loads(captured.getvalue())
                report = json.loads((output / 'report.json').read_text())
                for value in [result, report]:
                    self.assertEqual(value['mode'], mode)
                    self.assertEqual(value['full_acceptance'], mode == 'full')
                    self.assertEqual(value['coverage']['browser'], 'passed' if mode == 'full' else 'skipped')

    def test_native_entry_point_defaults_backend_and_keeps_configured_browser_hook_unexecuted(self):
        hook = self.project / 'check.mjs'
        hook.write_text('throw new Error("must not run in native verification")')
        (self.project / 'verification.json').write_text(json.dumps({'browser_check': 'check.mjs'}))
        output = self.output / 'native-entry'
        argv = ['verify-game.py', '--project', str(self.project), '--output', str(output), '--target', 'macos']
        captured = io.StringIO()
        with patch.object(sys, 'argv', argv), patch.object(workflow, 'Runner', FakeRunner), patch.object(workflow.platform, 'system', return_value='Darwin'), contextlib.redirect_stdout(captured):
            self.assertEqual(workflow.main(), 0)
        result = json.loads(captured.getvalue())
        self.assertEqual(result['backend'], 'native')
        self.assertTrue(result['full_acceptance'])
        report = json.loads((output / 'report.json').read_text())
        self.assertIn('configured browser hook (web target only)', report['not_checked'])
        self.assertFalse((output / 'browser').exists())

    def test_entry_point_failure_retains_mode_and_never_claims_acceptance(self):
        for mode in ['full', 'iteration']:
            with self.subTest(mode=mode):
                output = self.output / mode
                arguments = ['verify-game.py', '--project', str(self.project), '--output', str(output), '--mode', mode]
                captured = io.StringIO()
                with patch.object(sys, 'argv', arguments), patch.object(workflow, 'Runner', lambda args: FakeRunner(args, 'final_sdk_edit')), contextlib.redirect_stdout(captured):
                    self.assertEqual(workflow.main(), 1)
                result = json.loads(captured.getvalue())
                report = json.loads((output / 'report.json').read_text())
                for value in [result, report]:
                    self.assertFalse(value['passed'])
                    self.assertFalse(value['full_acceptance'])
                    self.assertEqual(value['mode'], mode)
                    self.assertEqual(value['error']['code'], 'build_changed')
                    self.assertEqual(value['coverage']['final_freshness'], 'not_completed')

    def test_failed_assertions_or_edits_never_reach_export(self):
        for fault in ['assertion', 'source_edit', 'test_build', 'sdk_edit', 'empty_suite', 'suite_edit', 'test_incomplete', 'simulation', 'simulation_build', 'simulation_incomplete', 'ui', 'ui_incomplete']:
            with self.subTest(fault=fault):
                runner = FakeRunner(self.args, fault)
                (self.project / 'test.json').write_text('{}')
                with self.assertRaises(workflow.Failure):
                    runner.run()
                self.assertNotIn('export', runner.calls)

    def test_bad_browser_evidence_or_changed_wasm_never_pass(self):
        import shutil
        for fault in ['browser', 'browser_build', 'package_edit', 'release_edit']:
            with self.subTest(fault=fault):
                runner = FakeRunner(self.args, fault)
                with self.assertRaises(workflow.Failure):
                    runner.run()
                self.assertFalse(runner.report['passed'])
                shutil.rmtree(self.output / 'player')
                shutil.rmtree(self.output / 'browser')

    def test_doctor_failure_preserves_source_diagnostics_even_on_nonzero_exit(self):
        finding = {'code': 'native_ui_unsupported', 'severity': 'error', 'stage': 'target',
                   'scene': 'scene.json', 'entity': 'actor', 'component': 'engine.ui@1',
                   'pointer': '/entities/actor', 'message': 'Unsupported widget',
                   'remediation': {'summary': 'Choose a supported widget'}}
        envelope = {'ok': True, 'result': {'passed': False, 'findings': [finding]}}
        runner = workflow.Runner(self.args)
        with self.assertRaises(workflow.Failure) as error:
            runner.command('doctor', [sys.executable, '-c', 'print(' + repr(json.dumps(envelope)) + '); raise SystemExit(1)'])
        runner.record_failure(error.exception.evidence)
        self.assertEqual(runner.report['findings'][0], finding)
        self.assertEqual(runner.report['coverage']['project_diagnostics'], 'failed')
        self.assertFalse(runner.report['full_acceptance'])

    def test_nonzero_false_envelope_and_non_json_are_failures(self):
        runner = workflow.Runner(self.args)
        for script in ["print('not JSON')", "print('{\"ok\":false,\"error\":{\"code\":\"broken\"}}')", "print('{\"ok\":true,\"result\":{}}'); raise SystemExit(1)"]:
            with self.assertRaises(workflow.Failure):
                runner.command('failure', [sys.executable, '-c', script])
            self.assertTrue((self.output / 'failure.json').is_file())

    def test_child_failure_surfaces_report_cause_even_with_empty_stderr(self):
        for stage, child_error in [
            ('browser', 'Error: listen EPERM: operation not permitted 127.0.0.1'),
            ('native', {'code': 'native_check_failed', 'stage': 'native_runtime_and_saves',
                        'message': 'Device did not present frames'}),
        ]:
            with self.subTest(stage=stage):
                folder = self.output / stage
                folder.mkdir()
                report = folder / 'report.json'
                report.write_text(json.dumps({'passed': False, 'error': child_error}))
                runner = workflow.Runner(self.args)
                with self.assertRaises(workflow.Failure) as error:
                    runner.command(stage, [sys.executable, '-c', 'raise SystemExit(1)'], envelope=False)
                runner.record_failure(error.exception.evidence)
                summary = runner.summary()
                finding = summary['findings'][0]
                message = child_error if isinstance(child_error, str) else child_error['message']
                self.assertIn(message, finding['message'])
                self.assertEqual(finding['details']['causes'][0]['message'], message)
                self.assertEqual(finding['details']['stage_report'], str(report))
                self.assertEqual(finding['details']['stage_report_status'], 'read')
                self.assertEqual(finding['details']['exit_code'], 1)
                self.assertFalse(summary['passed'])
                self.assertFalse(summary['full_acceptance'])
                if stage == 'browser':
                    self.assertEqual(summary['coverage']['browser'], 'failed')
                self.assertEqual(summary['coverage']['final_freshness'], 'not_completed')

    def test_parity_failure_reaches_compact_findings(self):
        folder = self.output / 'simulation'
        folder.mkdir()
        diagnostic = {'code': 'exact_snapshot_mismatch', 'comparison': 'native-wasm-final',
                      'path': '/resources/wallet/coins', 'scenario': 'tests/reward.json',
                      'stage': 'wasm_parity_and_saves',
                      'expected': {'exists': True, 'type': 'number', 'value': 1},
                      'actual': {'exists': False}}
        (folder / 'report.json').write_text(json.dumps({
            'passed': False, 'error': 'Human-readable mismatch', 'diagnostic': diagnostic}))
        runner = workflow.Runner(self.args)
        with self.assertRaises(workflow.Failure) as error:
            runner.command('simulation', [sys.executable, '-c', 'raise SystemExit(1)'], envelope=False)
        runner.record_failure(error.exception.evidence)
        summary = runner.summary()
        causes = summary['findings'][0]['details']['causes']
        self.assertEqual(len(causes), 1)
        self.assertEqual(causes[0]['code'], 'exact_snapshot_mismatch')
        self.assertEqual(causes[0]['path'], diagnostic['path'])
        self.assertEqual(causes[0]['expected']['value'], 1)
        self.assertEqual(causes[0]['actual'], {'exists': False})
        self.assertFalse(summary['passed'])
        self.assertFalse(summary['full_acceptance'])

    def run_failed_native_case(self, scenario_result, source=None, timeout=30):
        import hashlib
        source = source or {'path': 'scene.json', 'ticks': 2,
                            'assertions': [{'path': '/tick', 'op': 'eq', 'value': -1}]}
        raw = json.dumps(source)
        (self.project / 'test.json').write_text(raw)
        suite = self.output / 'suite.json'
        suite.write_text(json.dumps({'result': {'suite_id': 'suite', 'manifest_revision': 'manifest',
            'case_count': 1, 'cases': [{'path': 'test.json', 'revision': hashlib.sha256(raw.encode()).hexdigest()}]}}))
        failed = {'scope': 'native_feedback_batch', 'acceptance': False, 'passed': False,
                  'case_count': 1, 'source_hash': 'source', 'native_sha256': 'native',
                  'cases': [{'id': '0', 'outcome': 'failed', 'result': scenario_result}]}
        # A real subprocess emits the same wire result as the native worker.
        # This tests report transport only; no compiler or simulated game is needed.
        engine = self.project / 'fake-engine'
        engine.write_text(f'#!{sys.executable}\nimport json\nprint(json.dumps({{"ok": True, "result": {failed!r}}}))\n')
        engine.chmod(0o755)
        self.args.timeout = timeout
        runner = workflow.Runner(self.args)
        with self.assertRaises(workflow.Failure) as error:
            runner.command('native-feedback', [sys.executable,
                str(Path(__file__).with_name('verify-native-feedback.py')), '--project', str(self.project),
                '--engine', str(engine), '--suite', str(suite), '--timeout', str(timeout),
                '--output', str(self.output / 'native-feedback')], envelope=False)
        runner.record_failure(error.exception.evidence)
        summary = runner.summary()
        details = summary['findings'][0]['details']
        self.assertIn('test.json', summary['error']['message'])
        self.assertEqual(summary['coverage']['native_gameplay'], 'failed')
        self.assertEqual(summary['coverage']['simulation_parity_and_saves'], 'not_completed')
        self.assertFalse(summary['passed'])
        self.assertFalse(summary['full_acceptance'])
        self.assertEqual([s['stage'] for s in runner.report['stages']], ['native-feedback'])
        report = json.loads((self.output / 'native-feedback/report.json').read_text())
        self.assertEqual(report['diagnostics'], details['causes'])
        self.assertFalse((self.output / 'native-feedback/evidence.json').exists())
        retained = json.loads((self.output / 'native-feedback/batch-0.json').read_text())
        self.assertEqual(retained['result'], failed)

        return details

    def test_native_gate_requests_the_batch_deadline(self):
        # Asserts on the retained request file and the report's batch summary.
        source = {'path': 'scene.json', 'ticks': 10000,
                  'assertions': [{'path': '/tick', 'op': 'eq', 'value': -1}]}
        for timeout, expected in ((1800, 250000), (1, 1000)):
            with self.subTest(timeout=timeout):
                shutil.rmtree(self.output / 'native-feedback', ignore_errors=True)
                self.run_failed_native_case({'passed': False, 'assertions': [
                    {'path': '/tick', 'op': 'eq', 'expected': -1, 'actual': 2,
                     'actual_exists': True, 'passed': False}]}, source=source, timeout=timeout)
                native = self.output / 'native-feedback'
                request = json.loads((native / 'batch-0.request.json').read_text())
                self.assertEqual(request['timeout_ms'], expected)
                report = json.loads((native / 'report.json').read_text())
                self.assertEqual([b['timeout_ms'] for b in report['batches']], [expected])

    def test_native_gate_halves_a_batch_the_worker_output_limit_rejects(self):
        import hashlib
        # Four short cases plan as batch 0; the last case's ticks fill batch 1 alone.
        raws = [json.dumps({'path': 'scene.json', 'ticks': 2})] * 4 + [json.dumps({'path': 'scene.json', 'ticks': 72000})]
        names = [f'test{i}.json' for i in range(5)]
        for name, raw in zip(names, raws):
            (self.project / name).write_text(raw)
        suite = self.output / 'suite.json'
        suite.write_text(json.dumps({'result': {'suite_id': 'suite', 'manifest_revision': 'manifest',
            'case_count': 5, 'cases': [{'path': n, 'revision': hashlib.sha256(raw.encode()).hexdigest()}
                                       for n, raw in zip(names, raws)]}}))
        # The fake engine publishes a live progress row for every case it runs, then
        # rejects any request of more than two cases with the worker's output-limit
        # error and passes smaller ones.
        engine = self.project / 'fake-engine'
        engine.write_text(f'#!{sys.executable}\nimport json, os, sys\n'
            'cases = json.load(open(sys.argv[sys.argv.index("--request") + 1]))["cases"]\n'
            'live = os.environ["ENGINE_VERIFY_CASE_PROGRESS_DIR"]\n'
            'for i, c in enumerate(cases):\n'
            '    open(os.path.join(live, "partial"), "w").write(json.dumps({"id": c["id"], "outcome": "passed"}))\n'
            '    os.rename(os.path.join(live, "partial"), os.path.join(live, f"{i}.json"))\n'
            'if len(cases) > 2:\n'
            '    print(json.dumps({"ok": False, "error": {"code": "debug_worker_output_limit", "details": {},'
            ' "message": "Worker output exceeded its byte limit"}})); sys.exit(1)\n'
            'print(json.dumps({"ok": True, "result": {"scope": "native_feedback_batch", "acceptance": False,'
            ' "passed": True, "case_count": len(cases), "source_hash": "s", "native_sha256": "n",'
            ' "cases": [{"id": c["id"], "outcome": "passed", "result": {"passed": True}} for c in cases]}}))\n')
        engine.chmod(0o755)
        native = self.output / 'native-feedback'
        completed = subprocess.run([sys.executable, str(Path(__file__).with_name('verify-native-feedback.py')),
            '--project', str(self.project), '--engine', str(engine), '--suite', str(suite),
            '--output', str(native)], capture_output=True, text=True)
        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = json.loads((native / 'report.json').read_text())
        self.assertTrue(report['passed'])
        self.assertEqual([c['id'] for c in report['cases']], ['0', '1', '2', '3', '4'])
        # Both halves name planned batch 0, so the tick plan stays auditable after a split.
        self.assertEqual([b['planned_batch'] for b in report['batches']], [0, 0, 1])
        self.assertEqual([b['timeout_ms'] for b in report['batches']], [120000, 120000, 1800000])
        evidence = json.loads((native / 'evidence.json').read_text())
        self.assertEqual([b['request'] for b in evidence['batches']],
                         ['batch-0.request.json', 'batch-1.request.json', 'batch-2.request.json'])
        self.assertEqual([[c['id'] for c in json.loads((native / b['request']).read_text())['cases']]
                          for b in evidence['batches']], [['0', '1'], ['2', '3'], ['4']])
        # The rejected attempt announced cases 0-3; their reruns are not announced again.
        notices = [json.loads(line) for line in completed.stderr.splitlines() if '"native_scenario"' in line]
        self.assertEqual([n['id'] for n in notices], ['0', '1', '2', '3', '4'])

    def test_native_assertion_process_reaches_compact_findings_before_build(self):
        details = self.run_failed_native_case({'passed': False,
            'assertions': [{'path': '/tick', 'op': 'eq', 'expected': -1, 'actual': 2,
                            'actual_exists': True, 'passed': False} for _ in range(10)],
            'continuation': {'passed': True, 'save': 'x' * 300000}})
        self.assertEqual(len(details['causes']), 8)
        self.assertTrue(details['causes_truncated'])
        cause = details['causes'][0]
        self.assertEqual(cause['code'], 'scenario_assertion_failed')
        self.assertEqual(cause['scenario'], 'test.json')
        self.assertEqual(cause['path'], '/tick')
        self.assertEqual(cause['op'], 'eq')
        self.assertEqual(cause['expected']['value'], -1)
        self.assertEqual(cause['actual']['value'], 2)

    def test_restored_ui_failure_reaches_compact_findings_before_build(self):
        details = self.run_failed_native_case({'passed': False, 'assertions': [],
            'ui_observations': [], 'continuation': {'passed': False, 'save': 'x' * 300000,
                'restored_ui_observations': [{'index': 0, 'at': 12, 'tick': 3, 'passed': False,
                    'layout': {'viewport': [390.5, 844]}, 'assertions': [
                        {'path': '/elements/button', 'op': 'exists', 'expected': True,
                         'actual': None, 'actual_exists': False, 'passed': False}]}]}},
            source={'path': 'scene.json', 'ticks': 12, 'checkpoint_at': 12,
                    'assertions': [{'path': '/fault', 'op': 'eq', 'value': None}],
                    'ui_observations': [{'at': 12, 'viewport': [390.5, 844],
                                         'assertions': [{'path': '/elements/button', 'op': 'exists'}]}]})
        cause = details['causes'][0]
        self.assertEqual(cause['code'], 'scenario_ui_assertion_failed')
        self.assertEqual(cause['scenario'], 'test.json')
        self.assertEqual(cause['run'], 'restored')
        self.assertEqual(cause['observation_index'], 0)
        self.assertEqual(cause['input_boundary'], 12)
        self.assertEqual(cause['tick'], 3)
        self.assertEqual(cause['viewport'], [390.5, 844])
        self.assertEqual(cause['expected']['value'], True)
        self.assertEqual(cause['actual'], {'exists': False})
        self.assertEqual(cause['path'], '/elements/button')
        self.assertEqual(cause['op'], 'exists')

    def test_invalid_native_diagnostics_fall_back_to_original_error(self):
        report = self.output / 'report.json'
        for diagnostics in [None, {}, [{'code': 'scenario_assertion_failed'}]]:
            with self.subTest(diagnostics=diagnostics):
                report.write_text(json.dumps({'error': 'original native failure', 'diagnostics': diagnostics}))
                cause = workflow.child_failure(report, self.output / 'missing.log')['causes'][0]
                self.assertEqual(cause['message'], 'original native failure')
                self.assertEqual(cause['code'], 'child_check_failed')

    def test_playtest_divergence_reaches_findings_on_both_routes(self):
        fault = {'code': 'playtest_divergence', 'input_boundary': 1, 'tick': 0,
                 'expected': '0' * 64, 'actual': 'f' * 64}
        details = self.run_failed_native_case({'passed': False, 'fault': fault})
        cause = details['causes'][0]
        self.assertEqual({k: cause[k] for k in fault}, fault)
        self.assertEqual(cause['runtime'], 'native')
        report = self.output / 'wasm-report.json'
        report.write_text(json.dumps({'diagnostic': {**fault, 'message': 'Replay diverged',
            'scenario': 'test.json', 'stage': 'wasm_parity_and_saves', 'runtime': 'wasm'}}))
        cause, = workflow.child_failure(report, self.output / 'missing.log')['causes']
        self.assertEqual({k: cause[k] for k in fault}, fault)
        self.assertEqual(cause['runtime'], 'wasm')

    def test_save_and_ui_differences_reach_compact_findings(self):
        original_ui = [{'index': 0, 'at': 2, 'layout': {'width': 99}},
                       {'index': 1, 'at': 12, 'layout': {'width': 10}}]
        restored_ui = [{'index': 1, 'at': 12, 'layout': {'width': 11}}]
        details = self.run_failed_native_case({'passed': False, 'snapshot': {'coins': 1},
            'ui_observations': original_ui, 'continuation': {'passed': False, 'checkpoint_at': 12,
                'restored_snapshot': {'coins': 2}, 'ui_observations_match': False,
                'restored_ui_observations': restored_ui}},
            source={'path': 'scene.json', 'ticks': 12, 'checkpoint_at': 12,
                    'assertions': [{'path': '/fault', 'op': 'eq', 'value': None}]})
        ui, snapshot = details['causes']
        self.assertEqual(ui['code'], 'scenario_ui_continuation_mismatch')
        self.assertEqual(ui['difference']['comparison'], 'ui_observations')
        self.assertEqual(ui['difference']['path'], '/0/layout/width')
        self.assertEqual(ui['difference']['expected']['value'], 10)
        self.assertEqual(ui['difference']['actual']['value'], 11)
        self.assertEqual(snapshot['code'], 'scenario_continuation_failed')
        self.assertEqual(snapshot['difference']['comparison'], 'snapshot')
        self.assertEqual(snapshot['difference']['path'], '/coins')
        self.assertEqual(snapshot['difference']['expected']['value'], 1)
        self.assertEqual(snapshot['difference']['actual']['value'], 2)

    def test_parity_diagnostic_is_bounded_and_malformed_data_falls_back(self):
        report = self.output / 'report.json'
        stderr = self.output / 'stderr.log'
        diagnostic = {'code': 'exact_snapshot_mismatch', 'comparison': 'x' * 300,
                      'path': '/' + 'x' * 2000, 'scenario': 'x' * 2000, 'stage': 'simulation',
                      'expected': {'exists': True, 'type': 'string', 'value': 'x' * 10000},
                      'actual': {'exists': True, 'type': 'null', 'value': None}}
        report.write_text(json.dumps({'error': 'fallback', 'diagnostic': diagnostic}))
        cause = workflow.child_failure(report, stderr)['causes'][0]
        self.assertEqual(len(cause['comparison']), 128)
        self.assertEqual(len(cause['path']), 1024)
        self.assertEqual(len(cause['scenario']), 1024)
        self.assertEqual(len(cause['expected']['value']), 256)
        self.assertTrue(cause['path_truncated'])
        self.assertTrue(cause['expected']['truncated'])
        self.assertEqual(cause['actual']['value'], None)
        for invalid in [[], {'exists': 'yes'}, {'exists': True, 'type': 'number', 'value': True},
                        {'exists': True, 'type': 'number', 'value': 10 ** 400},
                        {'exists': True, 'type': 'object', 'size': -1},
                        {'exists': True, 'type': 'null'}]:
            with self.subTest(invalid=invalid):
                diagnostic['actual'] = invalid
                report.write_text(json.dumps({'error': 'fallback', 'diagnostic': diagnostic}))
                cause = workflow.child_failure(report, stderr)['causes'][0]
                self.assertEqual(cause['message'], 'fallback')
                self.assertEqual(cause['code'], 'child_check_failed')

    def test_ui_failures_retain_entity_scene_and_viewport_with_empty_stderr(self):
        folder = self.output / 'ui'
        folder.mkdir()
        report = folder / 'report.json'
        report.write_text(json.dumps({'passed': False, 'cases': [{
            'scene': 'scene.json', 'viewport': [844, 390], 'passed': False,
            'failures': [{'code': 'ui_clipped', 'entity': 'counter',
                          'message': 'Element is clipped by its ancestor'}],
        }]}))
        runner = workflow.Runner(self.args)
        with self.assertRaises(workflow.Failure) as error:
            runner.command('ui', [sys.executable, '-c', 'raise SystemExit(1)'], envelope=False)
        runner.record_failure(error.exception.evidence)
        summary = runner.summary()
        cause = summary['findings'][0]['details']['causes'][0]
        self.assertEqual(cause, {'code': 'ui_clipped', 'entity': 'counter',
            'scene': 'scene.json', 'viewport': [844, 390],
            'message': 'Element is clipped by its ancestor', 'message_truncated': False})
        self.assertEqual(summary['coverage']['authored_ui'], 'failed')
        self.assertEqual(summary['coverage']['release_export'], 'not_completed')
        self.assertFalse(summary['passed'])
        self.assertFalse(summary['full_acceptance'])

    def test_ui_causes_are_bounded_and_malformed_cases_do_not_mask_failure(self):
        report, stderr = self.output / 'child-report.json', self.output / 'empty.stderr'
        stderr.write_text('')
        failure = {'code': 'ui_clipped', 'entity': 'e' * 400, 'message': 'x' * 3000}
        payload = {'cases': [None, {'failures': 'wrong'}, {'scene': 's' * 400,
            'viewport': [844, 390], 'failures': [None, {'message': {}}, *([failure] * 10)]}]}
        report.write_text(json.dumps(payload))
        original = report.read_bytes()
        evidence = workflow.child_failure(report, stderr)
        self.assertEqual(len(evidence['causes']), 8)
        self.assertTrue(evidence['causes_truncated'])
        for cause in evidence['causes']:
            self.assertEqual(len(cause['message']), 2000)
            self.assertTrue(cause['message_truncated'])
            self.assertEqual(len(cause['entity']), 256)
            self.assertEqual(len(cause['scene']), 256)
            self.assertTrue(cause['context_truncated'])
        self.assertEqual(report.read_bytes(), original)
        for cases in [None, 'wrong', {'failures': []}, [None, {'failures': [None, {}]}]]:
            report.write_text(json.dumps({'cases': cases}))
            self.assertEqual(workflow.child_failure(report, stderr)['causes'], [])

    def test_bad_child_reports_fall_back_to_bounded_stderr_without_masking_exit(self):
        folder = self.output / 'browser'
        folder.mkdir()
        report = folder / 'report.json'
        for contents, status in [(None, 'missing'), ('not json', 'invalid_json'), ('[]', 'invalid_json'),
                                 ('x' * (256 * 1024 + 1), 'too_large'),
                                 ('{"passed":true}', 'read')]:
            with self.subTest(status=status, missing=contents is None):
                if contents is None:
                    report.unlink(missing_ok=True)
                else:
                    report.write_text(contents)
                runner = workflow.Runner(self.args)
                with self.assertRaises(workflow.Failure) as error:
                    runner.command('browser', [sys.executable, '-c',
                        'import sys; sys.stderr.write("x" * 3000 + " END"); raise SystemExit(7)'], envelope=False)
                runner.record_failure(error.exception.evidence)
                details = runner.summary()['findings'][0]['details']
                self.assertEqual(details['exit_code'], 7)
                self.assertEqual(details['stage_report_status'], status)
                cause = details['causes'][0]
                self.assertTrue(cause['message_truncated'])
                self.assertLessEqual(len(cause['message']), 2000)
                self.assertTrue(cause['message'].endswith(' END'))
                self.assertFalse(runner.summary()['full_acceptance'])

    def test_long_child_cause_is_explicitly_truncated_and_no_cause_is_valid(self):
        report, stderr = self.output / 'child-report.json', self.output / 'child.stderr'
        stderr.write_text('')
        report.write_text(json.dumps({'error': 'x' * 4000}))
        evidence = workflow.child_failure(report, stderr)
        self.assertEqual(len(evidence['causes'][0]['message']), 2000)
        self.assertTrue(evidence['causes'][0]['message_truncated'])
        report.write_text('{}')
        self.assertEqual(workflow.child_failure(report, stderr)['causes'], [])

    def test_deadline_retains_logs_and_fails(self):
        self.args.timeout = 0.05
        with self.assertRaises(workflow.Failure) as error:
            workflow.Runner(self.args).command('timeout', [sys.executable, '-c', 'import time; time.sleep(10)'])
        self.assertEqual(error.exception.evidence['code'], 'command_interrupted')
        self.assertTrue((self.output / 'timeout.stderr.log').is_file())

    def test_progress_forwards_phases_and_heartbeats_without_changing_stdout(self):
        self.args.timeout = 3
        captured = io.StringIO()
        script = """import json, sys, time
print(json.dumps({'engine_progress':True,'phase':'native_build','status':'started'}), file=sys.stderr, flush=True)
time.sleep(1.2)
print(json.dumps({'ok':True,'result':{'passed':True}}))
"""
        with contextlib.redirect_stderr(captured), patch.object(workflow, 'HEARTBEAT_SECONDS', 0.01):
            value = workflow.Runner(self.args).command('progress', [sys.executable, '-c', script])
        self.assertTrue(value['passed'])
        events = [json.loads(line) for line in captured.getvalue().splitlines()]
        self.assertTrue(any(event.get('child', {}).get('phase') == 'native_build' for event in events))
        self.assertTrue(any(event.get('status') == 'running' and event['seconds'] > 0 for event in events))
        self.assertEqual(events[-1]['status'], 'finished')
        self.assertEqual(events[-1]['exit_code'], 0)

    def test_progress_bounds_noisy_logs_and_retains_partial_records(self):
        path = self.output / 'child.log'
        path.write_bytes(b'x' * 100000 + b'\n{"engine_progress":true,"phase":"wasm_build"')
        reader = workflow.ChildProgress(path, 'build')
        captured = io.StringIO()
        with contextlib.redirect_stderr(captured):
            reader.poll()
            self.assertEqual(captured.getvalue(), '')
            with path.open('ab') as stream:
                stream.write(b'}\n')
            reader.poll()
        self.assertLessEqual(len(reader.pending), 8192)
        self.assertEqual(json.loads(captured.getvalue())['child']['phase'], 'wasm_build')


if __name__ == '__main__':
    unittest.main()
