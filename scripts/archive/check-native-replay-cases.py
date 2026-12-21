#!/usr/bin/env python3
"""Check native replay and CPU admission using stub bindings and player replies."""
import ast
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

def load_helper(name):
    spec = importlib.util.spec_from_file_location(
        name.replace('-', '_'), Path(__file__).with_name(name + '.py'))
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


proof = load_helper('check-native-player')
resources = load_helper('check-resource-loading')


class ResourceAdmission(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='resource-admission-')
        self.addCleanup(temporary.cleanup)
        self.output = Path(temporary.name)
        self.package = self.output / 'resources'
        (self.package / 'player').mkdir(parents=True)
        resources.write(self.package / 'player/world.json', {'scenes': {'a': {}, 'b': {}, 'c': {}}})
        self.result = {'verified': True, 'app_id': 'com.engine.resource-fixture', 'runtime': 'native',
                       'content_admission': 'passed', 'device_admission': 'not_run', 'catalog_hash': 'a' * 64}

    def reply(self, **changes):
        # The real player emits one line. Other diagnostics can precede it.
        response = {'ok': True, 'result': {**self.result, **changes}}
        (self.output / 'verify.log').write_text('diagnostic\n' + json.dumps(response) + '\n')

    def test_content_only_uses_bundled_fixture_and_stops_before_devices(self):
        self.reply()
        report = {}
        with patch.object(resources, 'require_build_space'), \
                patch.object(resources, 'require_unlocked_desktop', side_effect=RuntimeError('locked')), \
                patch.object(resources.helper, 'artifact_identity', return_value={}), \
                patch.object(resources, 'run', return_value=0) as run:
            resources.execute(self.output, False, report, content_only=True)
            self.assertTrue(report['passed'])
            self.assertEqual(report['content'], self.result)
            commands = {call.args[2]: call.args[1] for call in run.call_args_list}
            self.assertEqual(list(commands), ['build-native', 'build-fixture', 'prepare', 'verify'])
            fixture = commands['build-fixture']
            self.assertEqual(fixture[fixture.index('--features') + 1], 'bundled-arena')
            self.assertIn('--verify', commands['verify'])
            with self.assertRaisesRegex(RuntimeError, 'locked'):
                resources.execute(self.output, True, {})
            self.assertEqual(run.call_count, 4)

    def test_exit_zero_is_insufficient_and_errors_include_the_player_reason(self):
        with patch.object(resources, 'run', return_value=0) as run:
            for change in ({'verified': False}, {'device_admission': 'passed'},
                           {'content_admission': 'failed'}, {'catalog_hash': ''},
                           {'runtime': 'web'}, {'app_id': 'another.game'}):
                self.reply(**change)
                with self.subTest(change=change), self.assertRaises(AssertionError):
                    resources.verify_content(self.output, 'player', self.package)
            run.return_value = 1
            (self.output / 'verify.log').write_text('{"ok":false,"error":{"message":"wrong catalog"}}')
            with self.assertRaisesRegex(RuntimeError, 'wrong catalog'):
                resources.verify_content(self.output, 'player', self.package)


class ReplayCases(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='native-replay-cases-')
        self.addCleanup(self.temporary.cleanup)
        self.output = Path(self.temporary.name)
        (self.output / 'resources/player').mkdir(parents=True)
        (self.output / 'resources/player/scene.json').write_text('{}')
        (self.output / 'saved-envelope.json').write_text('{}')
        (self.output / 'pkg').mkdir()
        (self.output / 'pkg/package.json').write_text('{"type":"commonjs"}')
        (self.output / 'pkg/native_player.js').write_text(
            'const replay = () => JSON.stringify({passed:true,states:[]});\n'
            'exports.replay_native_player = replay;\n'
            'exports.replay_native_player_from_save = replay;\n')
        self.report('native.json')
        self.report('relaunch.json')

    def report(self, name, passed=True):
        (self.output / name).write_text(json.dumps(
            {'passed': passed, 'trace_truncated': False, 'trace': []}))

    def test_audio_cases_are_explicit_and_default_still_requires_five(self):
        result = proof.compare_wasm(self.output, ('native.json', 'relaunch.json'))
        self.assertEqual([v['file'] for v in result['reports']],
                         ['native.json', 'relaunch.json'])
        with self.assertRaises(AssertionError):
            proof.compare_wasm(self.output)
        self.assertIn('modal.json', (self.output / 'parity.log').read_text())
        for name in ('modal.json', 'drag.json', 'collection.json'):
            self.report(name)
        self.assertEqual(len(proof.compare_wasm(self.output)['reports']), 5)

    def test_missing_or_failed_declared_case_cannot_pass(self):
        self.report('relaunch.json', passed=False)
        with self.assertRaises(AssertionError):
            proof.compare_wasm(self.output, ('native.json', 'relaunch.json'))
        (self.output / 'relaunch.json').unlink()
        with self.assertRaises(AssertionError):
            proof.compare_wasm(self.output, ('native.json', 'relaunch.json'))
        self.assertIn('ENOENT', (self.output / 'parity.log').read_text())

    def test_invalid_case_sets_fail_before_running_node(self):
        for cases in ((), ('native.json', 'native.json'), ('../native.json',), ('unknown.json',)):
            with self.subTest(cases=cases), self.assertRaises(AssertionError):
                proof.compare_wasm(self.output, cases)
        self.assertFalse((self.output / 'check-parity.mjs').exists())

    def test_ui_vfx_declares_only_the_cases_it_replays(self):
        # check-ui-vfx.py scripts one native session and one relaunch; it never writes
        # modal.json, drag.json or collection.json, so the default five-case set would
        # always fail with ENOENT (EI-343).
        tree = ast.parse(Path(__file__).with_name('check-ui-vfx.py').read_text())
        calls = [node for node in ast.walk(tree) if isinstance(node, ast.Call)
                 and getattr(node.func, 'attr', '') == 'compare_wasm']
        self.assertEqual(len(calls), 1)
        self.assertEqual([ast.literal_eval(arg) for arg in calls[0].args[1:]],
                         [('native.json', 'relaunch.json')])


if __name__ == '__main__':
    unittest.main()
