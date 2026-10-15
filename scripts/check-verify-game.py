#!/usr/bin/env python3
"""Failure-path tests for the orchestration caller; no compiler or browser needed."""
import importlib.util
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("workflow", Path(__file__).with_name("verify-game.py"))
workflow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workflow)


class FakeRunner(workflow.Runner):
    def __init__(self, args, fault=None):
        super().__init__(args)
        self.calls, self.fault = [], fault
        self.paths = ["test.json"]

    def engine(self, stage, *command):
        self.calls.append(stage)
        self.stage = stage
        status = {"build_id": "dev", "status": "ready", "stale": False,
                  "retained_profiles": {"release": {"build_id": "release", "stale": False}}}
        if stage in ["suite", "suite-after-build"]:
            assert command == ("test-suite",)
            return {"suite_id": "changed" if self.fault == "suite_edit" and stage == "suite-after-build" else "suite", "case_count": 0 if self.fault == "empty_suite" else len(self.paths)}
        if stage == "discovery":
            return {"manifest": {"entry_scene": "scene.json", "tests": self.paths}, "scenes": [{"path":"scene.json"}]}
        if stage == "test":
            if self.fault == "source_edit":
                (self.args.project / "test.json").write_text('{"changed":true}')
            return {"passed": self.fault != "assertion", "build_id": "other" if self.fault == "test_build" else "dev",
                    "rust_tests": "passed", "tests": [{"path": path, "result": {"passed": self.fault != "assertion"}} for path in (self.paths[:-1] if self.fault == "test_incomplete" else self.paths)]}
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
        output = self.args.output / "browser"
        output.mkdir()
        (output / "report.json").write_text(json.dumps({"passed": self.fault != "browser", "build_id": "wrong" if self.fault == "browser_build" else "release"}))
        if self.fault == "package_edit":
            (self.args.output / "player/pkg/game.wasm").write_bytes(b"changed")


class WorkflowTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name)
        self.project, self.output = root / "project", root / "evidence"
        self.project.mkdir()
        self.output.mkdir()
        (self.project / "test.json").write_text('{}')
        self.args = SimpleNamespace(project=self.project, output=self.output, engine=Path('/unused'),
                                    mode='full', ui_policy={}, config_guard=None, node='node', backend='both', browser_timeout=1, browser_check=None, timeout=1)

    def test_success_orders_commands_and_preserves_dev_selection(self):
        runner = FakeRunner(self.args)
        runner.run()
        self.assertTrue(runner.report['passed'])
        self.assertTrue(runner.summary()['full_acceptance'])
        self.assertEqual(set(runner.summary()['coverage'].values()), {'passed'})
        self.assertEqual(runner.calls, ['preflight', 'ui-policy', 'suite', 'build', 'discovery', 'suite-after-build', 'test', 'before-ui', 'ui', 'before-simulation', 'simulation', 'before-export', 'export', 'after-export', 'browser', 'final-status'])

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
            'development_build': 'passed', 'declared_tests': 'passed',
            'authored_ui': 'passed', 'simulation_parity_and_saves': 'passed',
            'release_export': 'skipped', 'browser': 'skipped', 'final_freshness': 'passed'})
        self.assertIsNone(result['browser_backend'])
        self.assertIsNone(result['export'])
        self.assertFalse((self.output / 'player').exists())
        self.assertFalse((self.output / 'browser').exists())
        self.assertEqual(runner.calls, ['preflight', 'ui-policy', 'suite', 'build', 'discovery', 'suite-after-build', 'test', 'before-ui', 'ui', 'before-simulation', 'simulation', 'final-status'])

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

    def test_nonzero_false_envelope_and_non_json_are_failures(self):
        runner = workflow.Runner(self.args)
        for script in ["print('not JSON')", "print('{\"ok\":false,\"error\":{\"code\":\"broken\"}}')", "print('{\"ok\":true,\"result\":{}}'); raise SystemExit(1)"]:
            with self.assertRaises(workflow.Failure):
                runner.command('failure', [sys.executable, '-c', script])
            self.assertTrue((self.output / 'failure.json').is_file())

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
