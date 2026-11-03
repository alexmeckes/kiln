#!/usr/bin/env python3
"""Check replay report selection; stub bindings exercise transport, not simulation."""
import ast
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    'native_replay_case_proof', Path(__file__).with_name('check-native-player.py'))
proof = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = proof
spec.loader.exec_module(proof)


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
