#!/usr/bin/env python3
"""Fast failure-path tests for verification receipts, locks and cache retention."""
import importlib.util
import contextlib
import io
import json
import os
import subprocess
from pathlib import Path
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import build_storage
from verify_resume import Receipts, ResumeError, atomic_json, copy_authored_fixture, run_lock

spec = importlib.util.spec_from_file_location('workflow', Path(__file__).with_name('verify-game.py'))
workflow = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workflow)


class ResumeTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.project = self.root / 'project'
        self.project.mkdir()
        (self.project / 'engine.toml').write_text('fixture')
        (self.project / 'Cargo.toml').write_text('fixture')
        (self.project / 'game').mkdir()
        (self.project / 'game/Cargo.toml').write_text('fixture')
        self.sdk = self.root / 'sdk'
        (self.sdk / 'scripts').mkdir(parents=True)
        (self.sdk / 'scripts/verify-game.py').write_text('verifier')
        publication = self.project / '.engine/builds' / ('a' * 64)
        (publication / 'web/pkg').mkdir(parents=True)
        (publication / 'native').write_bytes(b'executable')
        (publication / 'web/pkg/game.wasm').write_bytes(b'wasm')
        self.status = {'build_id': 'a' * 64, 'current_source_hash': 'source', 'stale': False,
                       'native': str(publication / 'native'), 'web': str(publication / 'web')}
        self.args = self.arguments('first')
        self.sources = workflow.inventory(self.project)
        self.receipts = Receipts(self.args, self.sdk, self.sources)
        self.receipts.observe(self.status)
        atomic_json(self.args.output / 'build.json', {'ok': True, 'result': self.status})
        self.receipts.accepted('build', ['engine', 'build'], self.status)
        atomic_json(self.args.output / 'test.json', {'ok': True, 'result': {'passed': True}})
        (self.args.output / 'test').mkdir()
        atomic_json(self.args.output / 'test/report.json', {'passed': True})
        self.receipts.accepted('test', ['engine', 'test'])
        atomic_json(self.args.output / 'report.json', {'passed': False, 'stages': []})

    def arguments(self, name, **extra):
        output = self.root / name
        output.mkdir()
        values = dict(project=self.project, output=output, engine=Path(sys.executable), node=sys.executable,
                      mode='iteration', target='web', backend='both', ui_policy={}, browser_check=None,
                      owned_fixture=False, cache_retention_hours=1, resume=None, timeout=1)
        values.update(extra)
        return SimpleNamespace(**values)

    def resumed(self, **extra):
        args = self.arguments('resume', resume=self.args.output / 'report.json', **extra)
        return Receipts(args, self.sdk, workflow.inventory(self.project))

    def test_completed_stages_reuse_but_missing_stage_executes(self):
        resumed = self.resumed()
        resumed.observe(self.status)
        self.assertTrue(resumed.reuse('build', ['engine', 'build']))
        self.assertTrue(resumed.reuse('test', ['engine', 'test']))
        self.assertFalse(resumed.reuse('ui', ['node', 'ui']))
        self.assertFalse(resumed.reuse('simulation', ['node', 'simulation']))

    def test_source_edit_rejected_before_reuse(self):
        (self.project / 'game/rule.rs').write_text('changed')
        with self.assertRaisesRegex(ResumeError, 'sources'):
            self.resumed()

    def test_partial_native_gate_requires_a_completed_build_witness(self):
        self.receipts.state.pop('build')
        self.receipts.state['stages']['native-feedback'] = {'command': ['native'], 'files': {}}
        self.receipts.save()
        resumed = self.resumed()
        resumed.observe(self.status)
        self.assertFalse(resumed.reuse('native-feedback', ['native']))

    def test_verifier_change_rejected(self):
        (self.sdk / 'scripts/verify-game.py').write_text('new verifier')
        with self.assertRaisesRegex(ResumeError, 'guarded tool file') as mismatch:
            self.resumed()
        self.assertEqual(mismatch.exception.tool_changes, {
            'changed_file_count': 1, 'removed_file_count': 0, 'current_files': ['verify-game.py'],
            'environment_changed': False})

    def test_environment_change_rejected_without_recording_values(self):
        with patch.dict(os.environ, {'GAME_CUSTOM_SETTING': '--some-option'}):
            with self.assertRaisesRegex(ResumeError, 'process environment') as mismatch:
                self.resumed()
        self.assertEqual(mismatch.exception.tool_changes, {
            'changed_file_count': 0, 'removed_file_count': 0, 'current_files': [],
            'environment_changed': True})
        for secret in ('GAME_CUSTOM_SETTING', '--some-option'):
            self.assertNotIn(secret, self.receipts.path.read_text())
            self.assertNotIn(secret, str(mismatch.exception.tool_changes))

    def test_added_and_removed_tools_and_environment_have_bounded_diagnostics(self):
        (self.sdk / 'scripts/verify-game.py').unlink()
        for i in range(10):
            (self.sdk / f'scripts/added-{i}.py').write_text('new tool')
        with patch.dict(os.environ, {'PRIVATE_GAME_VAR': 'private-value'}):
            with self.assertRaisesRegex(ResumeError, '11 guarded tool files and process environment') as mismatch:
                self.receipts.recheck_tools()
        self.assertEqual(mismatch.exception.tool_changes, {
            'changed_file_count': 11, 'removed_file_count': 1,
            'current_files': [f'added-{i}.py' for i in range(8)], 'environment_changed': True})

    def test_malformed_tools_receipt_still_rejects_before_admission(self):
        metadata = json.loads(self.receipts.path.read_text())
        metadata['tools'] = {'files': [], 'environment': 'private-value'}
        atomic_json(self.receipts.path, metadata)
        with self.assertRaisesRegex(ResumeError, 'Malformed verification tools receipt') as error:
            self.resumed()
        self.assertIsNone(error.exception.tool_changes)
        self.assertNotIn('private-value', str(error.exception))

    def test_mode_change_rejected(self):
        with self.assertRaisesRegex(ResumeError, 'options'):
            self.resumed(mode='full')

    def test_malformed_history_rejected(self):
        atomic_json(self.args.output / 'report.json', {'stages': None})
        with self.assertRaisesRegex(ResumeError, 'stage history'):
            self.resumed()

    def test_sdk_identity_change_rejected(self):
        resumed = self.resumed()
        with self.assertRaisesRegex(ResumeError, 'build inputs changed'):
            resumed.observe({**self.status, 'current_source_hash': 'new'})

    def test_native_and_wasm_artifacts_are_rehashed(self):
        resumed = self.resumed()
        Path(self.status['web'], 'pkg/game.wasm').write_bytes(b'changed')
        with self.assertRaisesRegex(ResumeError, 'artifact bytes changed'):
            resumed.observe(self.status)

    def test_tampered_stage_result_rejected(self):
        resumed = self.resumed()
        (self.args.output / 'test.json').write_text('{"ok":true,"result":{"passed":false}}')
        with self.assertRaisesRegex(ResumeError, 'evidence changed'):
            resumed.reuse('test', ['engine', 'test'])

    def test_unaccepted_success_envelope_is_not_reused(self):
        atomic_json(self.args.output / 'ui.json', {'ok': True})
        resumed = self.resumed()
        self.assertFalse(resumed.reuse('ui', ['node', 'ui']))

    def test_receipt_path_escape_rejected(self):
        self.receipts.state['stages']['test']['files'] = {'../outside': 'hash'}
        self.receipts.save()
        resumed = self.resumed()
        with self.assertRaisesRegex(ResumeError, 'outside its stage'):
            resumed.reuse('test', ['engine', 'test'])

    def test_changed_deadline_does_not_invalidate_completed_result(self):
        a = Receipts.normalize(['node', 'ui', '--timeout-ms', '1000'], self.args.output)
        b = Receipts.normalize(['node', 'ui', '--timeout-ms', '5000'], self.args.output)
        self.assertEqual(a, b)

    def test_copy_includes_prefabs_and_excludes_build_cache(self):
        (self.project / 'prefabs').mkdir()
        (self.project / 'prefabs/item.json').write_text('{}')
        copy_authored_fixture(self.project, self.root / 'copy')
        self.assertTrue((self.root / 'copy/prefabs/item.json').is_file())
        self.assertFalse((self.root / 'copy/.engine').exists())

    def test_missing_fixture_input_fails_before_destination_creation(self):
        (self.project / 'game/Cargo.toml').unlink()
        with self.assertRaisesRegex(ResumeError, 'Missing fixture input'):
            copy_authored_fixture(self.project, self.root / 'copy')
        self.assertFalse((self.root / 'copy').exists())

    def test_output_alias_is_rejected_before_truncation(self):
        runner = workflow.Runner(self.args)
        original = (self.args.output / 'test.json').read_bytes()
        with self.assertRaisesRegex(workflow.Failure, 'overwritten'):
            runner.command('test', [sys.executable, str(self.args.output / 'test.json')])
        self.assertEqual((self.args.output / 'test.json').read_bytes(), original)

    @unittest.skipUnless(os.name == 'posix', 'POSIX lock test')
    def test_run_lock_excludes_second_verifier_and_cleanup(self):
        with run_lock(self.project):
            with self.assertRaisesRegex(ResumeError, 'owns this project'):
                with run_lock(self.project):
                    pass
            with self.assertRaisesRegex(RuntimeError, 'Project busy'):
                with build_storage.project_locks(self.project):
                    pass

    def test_cache_retention_expires_and_success_releases(self):
        self.receipts.state['owned_fixture'] = True
        self.receipts.lease()
        target = self.project / '.engine/target'
        target.mkdir()
        (target / 'cache').write_text('generated')
        # Publication provenance is outside this test's concern.
        with patch.object(build_storage, 'selected_ids', return_value=set()):
            (Path(self.status['native']).parent / 'provenance.json').write_text(json.dumps(
                {'build_id': 'a' * 64, 'profile': 'dev'}))
            current = build_storage.plan_cleanup(self.project)
            self.assertNotIn('.engine/target', [r['path'] for r in current['remove']])
            with patch.object(build_storage.time, 'time', return_value=time.time() + 7200):
                expired = build_storage.plan_cleanup(self.project)
            self.assertIn('.engine/target', [r['path'] for r in expired['remove']])
        self.receipts.release_lease()
        self.assertFalse((self.project / '.engine/verification-cache-lease.json').exists())

    def test_real_interrupted_child_does_not_leave_a_reusable_result(self):
        runner = workflow.Runner(self.args)
        with self.assertRaises(workflow.Failure):
            runner.command('simulation', [sys.executable, '-c', 'import time;time.sleep(30)'])
        self.assertNotIn('simulation', self.receipts.state['stages'])
        self.assertNotIn('exit_code', runner.report['stages'][-1])
        resumed = self.resumed()
        resumed.observe(self.status)
        self.assertTrue(resumed.reuse('build', ['engine', 'build']))
        self.assertFalse(resumed.reuse('simulation', ['node', 'simulation']))

    def test_fresh_attempt_adopts_cache_without_extending_deadline(self):
        self.receipts.state['owned_fixture'] = True
        self.receipts.lease()
        deadline = self.receipts.state['lease_expires_at']
        args = self.arguments('fresh', owned_fixture=True, cache_retention_hours=2)
        fresh = Receipts(args, self.sdk, self.sources)
        fresh.lease()
        self.assertEqual(fresh.state['created'], self.receipts.state['created'])
        self.assertEqual(fresh.state['lease_expires_at'], deadline)
        atomic_json(args.output / 'report.json', {'stages': []})
        retry = self.arguments('fresh-resumed', owned_fixture=True, cache_retention_hours=2,
                               resume=args.output / 'report.json')
        resumed = Receipts(retry, self.sdk, self.sources)
        resumed.lease()
        self.assertEqual(resumed.state['lease_expires_at'], deadline)

    def test_report_write_failure_reaps_started_child(self):
        runner = workflow.Runner(self.args)
        children = []
        original_popen = subprocess.Popen

        def spawn(*args, **kwargs):
            child = original_popen(*args, **kwargs)
            children.append(child)
            return child

        def checkpoint():
            if children:
                raise OSError('simulated report write failure')

        with patch.object(runner, 'checkpoint', side_effect=checkpoint), \
                patch.object(workflow.subprocess, 'Popen', side_effect=spawn):
            with self.assertRaisesRegex(OSError, 'report write failure'):
                runner.command('simulation', [sys.executable, '-c', 'import time;time.sleep(30)'])
        self.assertEqual(len(children), 1)
        self.assertIsNotNone(children[0].poll())


class ProcessWorkflowTests(unittest.TestCase):
    def test_timeout_resumes_without_reexecuting_accepted_commands(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            project = root / 'project'
            project.mkdir()
            (project / 'source.rs').write_text('original')
            (project / 'case.json').write_text('{"path":"scene.json","ticks":1}')
            publication = project / '.engine/builds' / ('a' * 64)
            (publication / 'web/pkg').mkdir(parents=True)
            (publication / 'native').write_text('native bytes')
            (publication / 'web/pkg/game.wasm').write_text('wasm bytes')
            (root / 'hang').touch()
            tool = root / 'fake-tool'
            tool.write_text('#!' + sys.executable + '\n' + r"""
import json,sys,time,hashlib
from pathlib import Path
root=Path(__file__).parent
project=root/'project'
a=sys.argv[1:]
command=Path(a[0]).name
with (root/'calls').open('a') as f: f.write(command+'\n')
pub=project/'.engine/builds'/('a'*64)
status={'status':'ready','stale':False,'current_source_hash':'source','source_hash':'source',
        'build_id':'a'*64,'native':str(pub/'native'),'web':str(pub/'web'),'profile':'dev'}
if command in ('build','build-status'): result=status
elif command=='test-suite': result={'suite_id':'suite','manifest_revision':'manifest','case_count':1,'cases':[{'path':'case.json','revision':hashlib.sha256((project/'case.json').read_bytes()).hexdigest()}]}
elif command=='feedback':
    assert '--batch' in a and '--request' in a
    result={'passed':True,'scope':'native_feedback_batch','acceptance':False,'case_count':1,
            'source_hash':'source','native_sha256':'native','cases':[{'id':'0','outcome':'passed','result':{'passed':True}}]}
elif command=='doctor': result={'passed':True,'findings':[]}
elif command=='project': result={'manifest':{'entry_scene':'scene.json','tests':['case.json']},'scenes':[{'path':'scene.json'}]}
elif command=='test': result={'passed':True,'build_id':'a'*64,'suite_id':'suite','rust_tests':'passed','tests':[{'path':'case.json','result':{'passed':True}}]}
elif command=='ui-checks.mjs':
    print(json.dumps({'viewports':[[1280,720]],'allow':[]}));sys.exit(0)
else:
    out=Path(a[a.index('--output')+1]);out.mkdir()
    if command=='verify-tests.mjs':
        result={'passed':True,'build_id':'a'*64,'suite_id':'suite','rust_tests':'passed','tests':[{'path':'case.json','result':{'passed':True}}]}
    elif command=='verify-ui.mjs':
        result={'passed':True,'policy':{'viewports':[[1280,720]]},'cases':[{'scene':'scene.json','viewport':[1280,720],'passed':True}]}
    elif command=='verify-simulation.mjs':
        test_report = Path(a[a.index('--test-evidence') + 1])
        assert hashlib.sha256(test_report.read_bytes()).hexdigest() == a[a.index('--test-evidence-sha256') + 1]
        if (root/'hang').exists(): time.sleep(30)
        result={'passed':True,'build_id':'a'*64,'suite_id':'suite','cases':[{'path':'case.json','passed':True}]}
    else: raise RuntimeError(command)
    if command=='verify-tests.mjs': result['evidence_inputs']={'source_hash':'source'}
    written=out/'report.json'
    written.write_text(json.dumps(result))
    if command=='verify-tests.mjs':
        print(json.dumps({'passed':True,'executed_evidence_sha256':hashlib.sha256(written.read_bytes()).hexdigest()}))
    sys.exit(0)
print(json.dumps({'ok':True,'result':result}))
""")
            tool.chmod(0o755)
            script = Path(__file__).with_name('verify-game.py')
            base = [sys.executable, str(script), '--project', str(project), '--mode', 'iteration',
                    '--engine', str(tool), '--node', str(tool)]
            first = subprocess.run(base + ['--timeout','1','--output',str(root/'first')], capture_output=True, timeout=20)
            self.assertNotEqual(first.returncode, 0, first.stdout)
            self.assertEqual(json.loads((root/'first/report.json').read_text())['error']['code'], 'command_interrupted')
            (root/'hang').unlink()
            second = subprocess.run(base + ['--timeout','5','--resume',str(root/'first/report.json'),
                                            '--output',str(root/'second')], capture_output=True, timeout=20)
            self.assertEqual(second.returncode, 0, second.stderr.decode() + second.stdout.decode())
            report = json.loads((root/'second/report.json').read_text())
            self.assertEqual(report['reused_stages'], ['native-feedback','build','test','ui'])
            calls = (root/'calls').read_text().splitlines()
            self.assertEqual(calls.count('build'), 1)
            self.assertEqual(calls.count('verify-tests.mjs'), 1)
            self.assertEqual(calls.count('feedback'), 1)
            self.assertEqual(calls.count('verify-ui.mjs'), 1)
            self.assertEqual(calls.count('verify-simulation.mjs'), 2)
            third = subprocess.run(base + ['--timeout','5','--resume',str(root/'second/report.json'),
                                           '--output',str(root/'third')], capture_output=True, timeout=20)
            self.assertEqual(third.returncode, 0, third.stderr.decode() + third.stdout.decode())
            self.assertEqual(json.loads((root/'third/report.json').read_text())['reused_stages'],
                             ['native-feedback','build','test','ui','simulation'])

            calls_before = (root/'calls').read_bytes()
            changed_env = {**os.environ, 'PRIVATE_FIXTURE_SETTING': 'private-fixture-value'}
            rejected = subprocess.run(base + ['--timeout','5','--resume',str(root/'third/report.json'),
                                               '--output',str(root/'changed-environment')],
                                      env=changed_env, capture_output=True, timeout=20)
            self.assertNotEqual(rejected.returncode, 0)
            raw = (root/'changed-environment/report.json').read_text()
            report = json.loads(raw)
            self.assertEqual(report['error']['code'], 'resume_rejected')
            details = report['findings'][0]['details']['tool_changes']
            self.assertEqual(details, {'environment_changed': True, 'changed_file_count': 0,
                                       'removed_file_count': 0, 'current_files': []})
            self.assertEqual(details, report['error']['tool_changes'])
            self.assertEqual(report['reused_stages'], [])
            self.assertEqual(calls_before, (root/'calls').read_bytes())
            for secret in ('PRIVATE_FIXTURE_SETTING', 'private-fixture-value'):
                self.assertNotIn(secret, raw)
                self.assertNotIn(secret.encode(), rejected.stdout + rejected.stderr)


class OwnedCleanupTests(unittest.TestCase):
    def test_main_finally_checks_cleanup_and_preserves_original_failure(self):
        for outcome in ('success', 'failure', 'interrupted', 'unowned'):
            for cleanup_failure in (False, True):
                with self.subTest(outcome=outcome, cleanup_failure=cleanup_failure), tempfile.TemporaryDirectory() as temp:
                    root = Path(temp).resolve()
                    project = root / 'project'
                    project.mkdir()
                    output = root / 'evidence'
                    def run(runner):
                        runner.fixture_ownership_admitted = outcome != 'unowned'
                        if outcome == 'success':
                            runner.report['passed'] = True
                        elif outcome == 'interrupted':
                            raise KeyboardInterrupt('cancelled')
                        else:
                            raise workflow.Failure('native_failed', 'original gameplay failure')
                    def cleanup(path):
                        # The verifier's run lock must be released before cleanup.
                        with run_lock(path):
                            pass
                        return {'cleanup_failed': 'cache busy'} if cleanup_failure else {'removed': []}
                    arguments = ['verify-game.py', '--project', str(project), '--output', str(output),
                                 '--engine', sys.executable, '--owned-fixture', '--mode', 'iteration']
                    with patch.object(sys, 'argv', arguments), patch.object(workflow.Runner, 'initialize_receipts'), \
                         patch.object(workflow.Runner, 'run', run), patch.object(build_storage, 'finish_proof', side_effect=cleanup) as finish, \
                         patch.object(workflow.signal, 'signal'), contextlib.redirect_stdout(io.StringIO()):
                        code = workflow.main()
                    report = json.loads((output / 'report.json').read_text())
                    self.assertEqual(finish.call_count, int(outcome != 'unowned'))
                    self.assertEqual(code, 0 if outcome == 'success' and not cleanup_failure else 1)
                    if outcome in ('failure', 'unowned'):
                        self.assertEqual(report['error']['code'], 'native_failed')
                    if outcome == 'interrupted':
                        self.assertEqual(report['error']['code'], 'workflow_error')
                    if outcome != 'unowned' and cleanup_failure:
                        self.assertEqual(report['cache_cleanup']['cleanup_failed'], 'cache busy')
                        self.assertTrue(any(row['code'] == 'cache_cleanup_failed' for row in report['findings']))


if __name__ == '__main__':
    unittest.main()
