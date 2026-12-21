#!/usr/bin/env python3
"""Deletion safety, retention and disposable-proof lifecycle checks; no compilation."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import shutil
import importlib.util
import tempfile
import unittest
from unittest.mock import Mock, call, patch

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
import build_storage as storage
import proof_process


class SdkInventoryTests(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location(
            'sdk_inventory', Path(__file__).resolve().parents[1] / 'inventory-sdk-target.py')
        self.sdk = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.sdk)
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve() / 'test sdk'
        self.source = self.root / 'crates/engine_features/src/lib.rs'
        self.source.parent.mkdir(parents=True)
        self.source.write_text('// source')
        os.utime(self.source, (3, 3))
        self.target = self.root / 'target'
        self.example = self.target / 'debug/examples/test_demo'
        self.example.parent.mkdir(parents=True)
        self.example.write_bytes(b'example')
        os.utime(self.example, (1, 1))
        self.dep = self.example.with_suffix('.d')
        prerequisite = str(self.source).replace(' ', r'\ ')
        self.dep.write_text(f'{self.example}: {prerequisite}\n')

    def test_only_older_outputs_with_their_own_source_rules_are_reported(self):
        library = self.target / 'wasm32-unknown-unknown/release/deps/libengine_features-0123456789abcdef.rlib'
        library.parent.mkdir(parents=True)
        library.write_bytes(b'library')
        os.utime(library, (1, 1))
        rule = library.with_name('engine_features-0123456789abcdef.d')
        rule.write_text(f'{library}: crates/engine_features/src/lib.rs\n')
        rows = self.sdk.inventory(self.root)
        self.assertEqual({self.root / row['path'] for row in rows}, {self.example, library})
        self.assertEqual(library.read_bytes(), b'library')
        self.assertEqual(self.example.read_bytes(), b'example')
        os.utime(library, (4, 4))
        self.dep.write_text('other_target: crates/engine_features/src/lib.rs\n')
        self.assertEqual(self.sdk.inventory(self.root), [])

    def test_pins_and_symlinks_are_excluded(self):
        for parent in (self.target, self.target / 'debug', self.example.parent):
            pin = parent / '.keep'
            pin.touch()
            self.assertEqual(self.sdk.inventory(self.root), [])
            pin.unlink()
        external = self.root / 'external'
        self.example.rename(external)
        self.example.symlink_to(external)
        self.assertEqual(self.sdk.inventory(self.root), [])
        self.assertEqual(external.read_bytes(), b'example')

    def test_unknown_or_unrelated_inputs_are_excluded(self):
        vendor = self.root / 'crates/vendor/tool/src/lib.rs'
        vendor.parent.mkdir(parents=True)
        vendor.touch()
        for source in ('crates/vendor/tool/src/lib.rs', 'crates/engine_features/src/../src/lib.rs',
                       'crates/engine_features/src/missing.rs'):
            self.dep.write_text(f'{self.example}: {source}\n')
            with self.subTest(source=source):
                self.assertEqual(self.sdk.inventory(self.root), [])

    def cargo_example_pair(self):
        self.entry = self.root / 'crates/engine_core/examples/test_demo.rs'
        self.entry.parent.mkdir(parents=True)
        self.entry.write_text('fn main() {}')
        os.utime(self.entry, (1, 1))
        entry = self.entry.relative_to(self.root)
        self.dep.write_text(self.dep.read_text().strip() + f' {entry}\n')
        suffix = '0123456789abcdef'
        self.twin = self.example.with_name(f'test_demo-{suffix}')
        shutil.copy2(self.example, self.twin)
        self.rule = self.twin.with_suffix('.d')
        self.rule.write_text(f'{self.rule}: {entry}\n\n{self.twin}: {entry}\n')
        self.marker = (self.target / 'debug/.fingerprint' / f'engine_core-{suffix}'
                       / 'example-test_demo')
        self.marker.parent.mkdir(parents=True)
        self.marker.write_text('fedcba9876543210')
        self.marker.with_suffix('.json').write_text('{"target":1234}')

    def twins(self):
        return [row for row in self.sdk.inventory(self.root, include_example_twins=True)
                if 'sibling' in row]

    def test_example_twins_are_opt_in_and_distinguish_sibling_evidence(self):
        self.cargo_example_pair()
        with patch.object(self.sdk, 'file_digest', side_effect=AssertionError('unexpected hash')):
            ordinary = self.sdk.inventory(self.root)
        self.assertEqual([self.root / row['path'] for row in ordinary], [self.example])
        rows = self.sdk.inventory(self.root, include_example_twins=True)
        self.assertEqual(rows[0], ordinary[0])
        self.assertEqual(rows[1:], [{
            'path': str(self.twin.relative_to(self.root)), 'bytes': len(b'example'),
            'dep_info': str(self.rule.relative_to(self.root)),
            'fingerprint': str(self.marker.relative_to(self.root)),
            'sha256': hashlib.sha256(b'example').hexdigest(),
            'sibling': ordinary[0]['path'], 'sibling_dep_info': ordinary[0]['dep_info'],
            'sibling_newer_source': ordinary[0]['newer_source']}])
        self.assertEqual(self.twin.read_bytes(), self.example.read_bytes())
        os.utime(self.entry, (3, 3))  # Both now have their own newer source.
        rows = self.sdk.inventory(self.root, include_example_twins=True)
        self.assertEqual(len(rows), 2)
        self.assertEqual(rows, self.sdk.inventory(self.root))

    def test_example_twins_require_exact_rules_with_one_matching_entry_and_newer_sibling_input(self):
        self.cargo_example_pair()
        entry = self.entry.relative_to(self.root)
        for path, invalid in (
            (self.rule, f'{self.rule}: {entry}\n'),
            (self.rule, f'{self.twin}: {entry}\n' * 2),
            (self.rule, f'{self.twin}: crates/engine_core/tests/test_demo.rs {entry}\n'),
            (self.rule, f'{self.twin}: crates/vendor/examples/test_demo.rs\n'),
            (self.dep, f'{self.example}: crates/engine_features/src/lib.rs\n'),
            (self.dep, self.dep.read_text().strip() + ' crates/engine_features/examples/test_demo.rs\n'),
            (self.dep, self.dep.read_text() * 2),
        ):
            with self.subTest(rule=invalid):
                original = path.read_text()
                path.write_text(invalid)
                self.assertEqual(self.twins(), [])
                path.write_text(original)
        for output in (self.example, self.twin):
            with self.subTest(current=output):
                os.utime(output, (4, 4))
                self.assertEqual(self.twins(), [])
                os.utime(output, (1, 1))

    def test_example_twins_require_a_unique_sdk_example_fingerprint(self):
        self.cargo_example_pair()
        metadata = self.marker.with_suffix('.json')
        metadata.write_bytes(b'')
        self.assertEqual(self.twins(), [])
        metadata.write_text('{"target":1234}')
        for prefix in ('test-', 'bin-'):
            with self.subTest(prefix=prefix):
                for path in (self.marker, metadata):
                    path.rename(path.with_name(prefix + path.name))
                self.assertEqual(self.twins(), [])
                for path in (self.marker, metadata):
                    path.with_name(prefix + path.name).rename(path)
        directory = self.marker.parent
        for crate in ('vendor', 'engine_features'):
            with self.subTest(crate=crate):
                other = directory.with_name(f'{crate}-0123456789abcdef')
                directory.rename(other)
                self.assertEqual(self.twins(), [])
                other.rename(directory)
        shutil.copytree(directory, directory.with_name('engine_features-0123456789abcdef'))
        self.assertEqual(self.twins(), [])

    def test_example_twins_reject_competing_hashes_for_the_same_sibling(self):
        self.cargo_example_pair()
        other = self.example.with_name('test_demo-fedcba9876543210')
        shutil.copy2(self.twin, other)
        other.with_suffix('.d').write_text(f'{other}: {self.entry.relative_to(self.root)}\n')
        directory = self.marker.parent
        shutil.copytree(directory, directory.with_name('engine_core-fedcba9876543210'))
        self.assertEqual(self.twins(), [])

    def test_example_twins_skip_links_and_pins(self):
        self.cargo_example_pair()
        for parent in (self.target, self.example.parent.parent, self.example.parent,
                       self.marker.parent.parent, self.marker.parent):
            with self.subTest(pinned=parent):
                pin = parent / '.keep'
                pin.symlink_to(self.root / 'missing')
                self.assertEqual(self.twins(), [])
                pin.unlink()
        original = self.root / 'original'
        for path in (self.example, self.dep, self.entry, self.twin, self.rule,
                     self.marker, self.marker.with_suffix('.json')):
            with self.subTest(linked=path):
                path.rename(original)
                path.symlink_to(original)
                self.assertEqual(self.twins(), [])
                path.unlink()
                os.link(original, path)
                self.assertEqual(self.twins(), [])
                original.unlink()
        self.assertEqual(len(self.twins()), 1)

    def test_example_twins_require_stable_bounded_identical_content(self):
        self.cargo_example_pair()
        with patch.object(self.sdk, 'MAX_TWIN_BYTES', 6), \
                patch.object(self.sdk, 'file_digest', side_effect=AssertionError('too large')):
            self.assertEqual(self.twins(), [])
        for content in (b'other', b'examplE'):
            with self.subTest(content=content):
                self.twin.write_bytes(content)
                os.utime(self.twin, (1, 1))
                self.assertEqual(self.twins(), [])
        shutil.copy2(self.example, self.twin)
        digest = self.sdk.file_digest

        def replace_during_hash(path, info):
            result = digest(path, info)
            if path == self.example:
                self.twin.rename(self.root / 'old')
                shutil.copy2(self.example, self.twin)
            return result

        with patch.object(self.sdk, 'file_digest', side_effect=replace_during_hash):
            self.assertEqual(self.twins(), [])

        def pin_during_hash(path, info):
            result = digest(path, info)
            (self.marker.parent / '.keep').touch()
            return result

        with patch.object(self.sdk, 'file_digest', side_effect=pin_during_hash):
            self.assertEqual(self.twins(), [])

    def cargo_test(self, profile='debug', stem='it'):
        os.utime(self.example, (4, 4))  # Keep the unrelated example current.
        folder = self.target / profile
        suffix = '0123456789abcdef'
        output = folder / 'deps' / f'{stem}-{suffix}'
        output.parent.mkdir(parents=True)
        output.write_bytes(b'test executable')
        output.chmod(0o755)
        os.utime(output, (1, 1))
        if stem == 'engine_features':
            source = self.source
            prerequisite = str(source).replace(' ', r'\ ')
            name = f'test-lib-{stem}'
        else:
            source = self.root / f'crates/engine_features/tests/{stem}.rs'
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_text('// integration test')
            os.utime(source, (3, 3))
            prerequisite = source.relative_to(self.root)
            name = f'test-integration-test-{stem}'
        rule = output.with_suffix('.d')
        rule.write_text(f'{rule}: {prerequisite}\n\n{output}: {prerequisite}\n')
        marker = folder / '.fingerprint' / f'engine_features-{suffix}' / name
        marker.parent.mkdir(parents=True)
        marker.write_text('fedcba9876543210')
        marker.with_suffix('.json').write_text('{"target":1234}')
        marker.with_name('dep-' + name).write_bytes(b'dep-info')
        marker.with_name('invoked.timestamp').touch()
        return output, source, rule, marker

    def test_host_unit_and_integration_tests_report_their_own_evidence(self):
        fixtures = [self.cargo_test('debug', 'engine_features'), self.cargo_test('release')]
        rows = {self.root / row['path']: row for row in self.sdk.inventory(self.root)}
        self.assertEqual(set(rows), {fixture[0] for fixture in fixtures})
        for output, source, rule, marker in fixtures:
            row = rows[output]
            self.assertEqual(self.root / row['newer_source'], source)
            self.assertEqual(self.root / row['dep_info'], rule)
            self.assertEqual(self.root / row['fingerprint'], marker)
            self.assertEqual(row['bytes'], len(b'test executable'))
            self.assertEqual(output.read_bytes(), b'test executable')
            os.utime(output, (4, 4))
        self.assertEqual(self.sdk.inventory(self.root), [])

    def test_host_tests_require_one_exact_rule_and_newer_input_from_the_same_crate(self):
        output, source, rule, _ = self.cargo_test()
        name = source.relative_to(self.root)
        for invalid in (f'{rule}: {name}\n', f'{output}: {name}\n' * 2,
                        f'{output}: crates/engine_features/src/lib.rs {name}\n'):
            with self.subTest(rule=invalid):
                rule.write_text(invalid)
                self.assertEqual(self.sdk.inventory(self.root), [])
        other = self.root / 'crates/engine_core/src/lib.rs'
        other.parent.mkdir(parents=True)
        other.touch()
        os.utime(source, (1, 1))
        rule.write_text(f'{output}: {name} crates/engine_core/src/lib.rs\n')
        self.assertEqual(self.sdk.inventory(self.root), [])
        rule.write_text(f'{output}: {name} crates/engine_features/src/lib.rs\n')
        self.assertEqual([r['newer_source'] for r in self.sdk.inventory(self.root)],
                         ['crates/engine_features/src/lib.rs'])

    def test_cli_non_test_binaries_and_cross_targets_are_excluded(self):
        # Even a test named engine must not put a CLI-shaped executable in the list.
        cli, _, _, _ = self.cargo_test('debug', 'engine')
        current = self.target / 'debug/engine'
        shutil.copy2(cli, current)
        self.cargo_test('wasm32-unknown-unknown/release')
        output, _, _, marker = self.cargo_test('release')
        output.chmod(0o644)
        self.assertEqual(self.sdk.inventory(self.root), [])
        output.chmod(0o755)
        for name in ('bin-it', 'test-bin-it', 'test-integration-test-other'):
            for prefix, suffix in (('', ''), ('', '.json'), ('dep-', '')):
                old = marker.with_name(prefix + marker.name + suffix)
                old.rename(marker.with_name(prefix + name + suffix))
            marker = marker.with_name(name)
            with self.subTest(marker=name):
                self.assertEqual(self.sdk.inventory(self.root), [])
        self.assertEqual(current.read_bytes(), b'test executable')

    def test_host_tests_require_a_unique_complete_fingerprint_pair(self):
        _, _, _, marker = self.cargo_test()
        for path in (marker, marker.with_suffix('.json')):
            with self.subTest(missing_or_empty=path.name):
                original = path.read_bytes()
                path.unlink()
                self.assertEqual(self.sdk.inventory(self.root), [])
                path.touch()
                self.assertEqual(self.sdk.inventory(self.root), [])
                path.write_bytes(original)
        extra = marker.with_name('bin-it')
        extra.write_text('0123456789abcdef')
        extra.with_suffix('.json').write_text('{"target":4321}')
        self.assertEqual(self.sdk.inventory(self.root), [])
        extra.unlink()
        extra.with_suffix('.json').unlink()
        shutil.copytree(marker.parent, marker.parent.with_name('engine_core-0123456789abcdef'))
        self.assertEqual(self.sdk.inventory(self.root), [])

    def test_host_tests_exclude_pinned_and_linked_files_including_fingerprints(self):
        output, source, rule, marker = self.cargo_test()
        for parent in (self.target, output.parent.parent, output.parent,
                       marker.parent.parent, marker.parent):
            with self.subTest(pinned=parent):
                pin = parent / '.keep'
                pin.touch()
                self.assertEqual(self.sdk.inventory(self.root), [])
                pin.unlink()
                pin.symlink_to(self.root / 'missing')
                self.assertEqual(self.sdk.inventory(self.root), [])
                pin.unlink()
        original = self.root / 'original'
        for parent in (output.parent, source.parent, marker.parent.parent, marker.parent):
            with self.subTest(linked_directory=parent):
                parent.rename(original)
                parent.symlink_to(original, target_is_directory=True)
                self.assertEqual(self.sdk.inventory(self.root), [])
                parent.unlink()
                original.rename(parent)
        for path in (output, source, rule, marker, marker.with_suffix('.json')):
            with self.subTest(linked=path):
                path.rename(original)
                path.symlink_to(original)
                self.assertEqual(self.sdk.inventory(self.root), [])
                path.unlink()
                os.link(original, path)
                self.assertEqual(self.sdk.inventory(self.root), [])
                original.unlink()
        self.assertEqual(len(self.sdk.inventory(self.root)), 1)


class StorageTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.project = Path(self.temp.name).resolve() / 'project'
        self.project.mkdir()
        (self.project / 'engine.toml').write_text('name = "fixture"\n')
        self.engine = self.project / '.engine'
        (self.engine / 'target/debug').mkdir(parents=True)
        (self.engine / 'target/debug/cached').write_bytes(b'cache')
        self.builds = self.engine / 'builds'
        self.builds.mkdir()
        for n in range(1, 7):
            path = self.builds / self.id(n)
            path.mkdir()
            (path / 'provenance.json').write_text(json.dumps({
                'build_id': self.id(n), 'profile': 'dev' if n < 4 else 'release'}))
            (path / 'engine_project').write_bytes(b'compiled')
            os.utime(path, (n, n))
        (self.engine / 'build-status.json').write_text(json.dumps({'build_id': self.id(1)}))
        (self.engine / 'build-status-release.json').write_text(json.dumps({'build_id': self.id(4)}))
        self.canaries = []
        for relative in ('scenes/main.json', '.engine/evidence/report.json',
                         '.engine/scratch/notes.txt', 'exports/player/index.html',
                         '.engine/saves/slot.json'):
            p = self.project / relative
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text('preserve exactly')
            self.canaries.append(p)

    @staticmethod
    def id(n):
        return f'{n:064x}'

    def test_dry_run_preserves_all_and_apply_keeps_selections_and_recent_profiles(self):
        plan = storage.cleanup_project(self.project, keep_builds=1)
        self.assertEqual(len(plan['remove']), 3)
        self.assertTrue((self.engine / 'target').exists())
        with patch.object(storage, 'require_idle'):
            result = storage.cleanup_project(self.project, keep_builds=1, apply=True)
        self.assertTrue(result['apply'])
        self.assertFalse((self.engine / 'target').exists())
        self.assertEqual({p.name for p in self.builds.iterdir()}, {self.id(n) for n in (1, 3, 4, 6)})
        for path in self.canaries:
            self.assertEqual(path.read_text(), 'preserve exactly')
        self.assertEqual(storage.cleanup_project(self.project, keep_builds=1)['remove'], [])

    def test_historical_pins_preserve_all_publications(self):
        for pin in ('debug', 'changes'):
            with self.subTest(pin=pin):
                (self.engine / pin).mkdir()
                plan = storage.plan_cleanup(self.project)
                self.assertEqual([p['path'] for p in plan['remove']], ['.engine/target'])
                (self.engine / pin).rmdir()

    def test_corrupt_metadata_or_symlink_refuses_before_any_deletion(self):
        status = self.engine / 'build-status.json'
        status.write_text('{broken')
        with self.assertRaises(ValueError):
            storage.cleanup_project(self.project, apply=True)
        self.assertTrue((self.engine / 'target').exists())
        status.unlink()
        outside = self.project.parent / 'outside'
        outside.mkdir()
        status.symlink_to(outside / 'status')
        with self.assertRaises(ValueError):
            storage.plan_cleanup(self.project)

    def test_symlinked_cache_cannot_delete_external_files(self):
        import shutil
        shutil.rmtree(self.engine / 'target')
        outside = self.project.parent / 'outside'
        outside.mkdir()
        canary = outside / 'precious'
        canary.write_text('keep')
        (self.engine / 'target').symlink_to(outside, target_is_directory=True)
        with self.assertRaises(ValueError):
            storage.cleanup_project(self.project, apply=True)
        self.assertEqual(canary.read_text(), 'keep')

    def test_nested_symlink_is_unlinked_without_following_it(self):
        canary = self.project.parent / 'precious'
        canary.write_text('keep')
        (self.engine / 'target/link').symlink_to(canary)
        with patch.object(storage, 'require_idle'):
            storage.cleanup_project(self.project, apply=True)
        self.assertEqual(canary.read_text(), 'keep')

    def test_locked_project_or_live_artifact_refuses_deletion(self):
        with storage.project_locks(self.project):
            with self.assertRaises(RuntimeError):
                storage.cleanup_project(self.project, apply=True)
        with patch.object(storage, 'require_idle', side_effect=RuntimeError('busy')):
            with self.assertRaises(RuntimeError):
                storage.cleanup_project(self.project, apply=True)
        self.assertTrue((self.engine / 'target').exists())

    def test_open_file_inventory_detects_renamed_worker_and_fails_closed(self):
        output = f'p987654\nn{self.builds / self.id(1) / "engine_project"}\n'
        with patch.object(storage.shutil, 'which', return_value='/usr/sbin/lsof'):
            with patch.object(storage.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, output, '')):
                with self.assertRaises(RuntimeError):
                    storage.require_idle(self.project)
            with patch.object(storage.subprocess, 'run', return_value=subprocess.CompletedProcess([], 2, '', 'failed')):
                with self.assertRaises(RuntimeError):
                    storage.require_idle(self.project)

    def test_proof_cleanup_retains_evidence_on_success_or_failure_and_supports_opt_out(self):
        retained = storage.finish_proof(self.project, keep_cache=True)
        self.assertIn('skipped', retained)
        self.assertTrue((self.engine / 'target').exists())
        with patch.object(storage, 'require_idle'):
            storage.finish_proof(self.project)
        self.assertFalse((self.engine / 'target').exists())
        for path in self.canaries:
            self.assertTrue(path.exists())

    def test_explicit_manifestless_desktop_fixture_cleans_only_shell_cache(self):
        legacy = self.project.parent / 'legacy'
        (legacy / 'scenes').mkdir(parents=True)
        (legacy / 'scenes/main.scene.json').write_text('{}')
        cache = legacy / '.engine/desktop-target'
        cache.mkdir(parents=True)
        (cache / 'compiled').write_bytes(b'cache')
        with self.assertRaises(ValueError):
            storage.plan_cleanup(legacy)
        plan = storage.plan_cleanup(legacy, legacy_desktop_fixture=True)
        self.assertEqual([r['path'] for r in plan['remove']], ['.engine/desktop-target'])
        (legacy / '.engine/target').mkdir()
        with self.assertRaises(ValueError):
            storage.plan_cleanup(legacy, legacy_desktop_fixture=True)
        (legacy / '.engine/target').rmdir()
        with patch.object(storage, 'require_idle'):
            result = storage.finish_proof(legacy, legacy_desktop_fixture=True)
        self.assertEqual(result['removed'], ['.engine/desktop-target'])
        self.assertEqual((legacy / 'scenes/main.scene.json').read_text(), '{}')

    def test_cleanup_failure_remains_visible(self):
        with patch.object(storage, 'require_idle', side_effect=RuntimeError('busy')):
            result = storage.finish_proof(self.project)
        self.assertEqual(result['cleanup_failed'], 'busy')
        self.assertTrue((self.engine / 'target').exists())

    def test_selected_failed_status_artifact_path_is_pinned(self):
        (self.engine / 'build-status.json').write_text(json.dumps({
            'status': 'failed', 'native': str(self.builds / self.id(2) / 'engine_project')}))
        result = storage.plan_cleanup(self.project, keep_builds=1)
        self.assertIn(self.id(2), result['retained_builds'])

    def test_low_disk_blocks_proof_before_compilation(self):
        from types import SimpleNamespace
        import evidence_storage
        with patch.object(storage.shutil, 'disk_usage', return_value=SimpleNamespace(free=6 * 1024 ** 3)):
            with self.assertRaisesRegex(RuntimeError, 'requires 12 GiB'):
                storage.require_build_space(self.project)
        with patch.object(storage.shutil, 'disk_usage', return_value=SimpleNamespace(free=20 * 1024 ** 3)), \
                patch.object(evidence_storage, 'EVIDENCE_ROOT', self.project.parent / 'evidence'):
            storage.require_build_space(self.project)

    @unittest.skipUnless(shutil.which('lsof') and os.name == 'posix', 'Live lsof check requires POSIX/lsof')
    def test_real_open_artifact_blocks_then_allows_cleanup(self):
        path = self.engine / 'target/debug/cached'
        child = subprocess.Popen([sys.executable, '-u', '-c',
                                  'import sys; f=open(sys.argv[1]); print("ready"); sys.stdin.read()',
                                  str(path)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        try:
            self.assertEqual(child.stdout.readline().strip(), 'ready')
            with self.assertRaises(RuntimeError):
                storage.cleanup_project(self.project, apply=True)
            self.assertTrue(path.exists())
        finally:
            child.communicate('', timeout=5)
        self.assertTrue(storage.cleanup_project(self.project, apply=True)['apply'])

    def test_failed_interaction_entrypoint_cleans_and_records_original_failure(self):
        from types import SimpleNamespace
        script = Path(__file__).with_name('check-interaction-project.py')
        spec = importlib.util.spec_from_file_location('interaction_storage_test', script)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        output = self.project.parent / 'evidence'
        output.mkdir()
        proof = SimpleNamespace(project=self.project, output=output, report={'passed': False},
                                started=module.time.monotonic(), run=lambda: (_ for _ in ()).throw(RuntimeError('scenario failed')))
        with patch.object(module, 'Proof', return_value=proof), patch.object(sys, 'argv', ['proof']), \
                patch.object(storage, 'require_idle'), patch('builtins.print'):
            with self.assertRaisesRegex(RuntimeError, 'scenario failed'):
                module.main()
        result = json.loads((output / 'report.json').read_text())
        self.assertFalse(result['passed'])
        self.assertIn('scenario failed', result['error'])
        self.assertFalse(result['build_cache_retained'])
        self.assertTrue(result['storage_cleanup']['apply'])

    def test_build_domain_entrypoint_stops_children_before_cleanup(self):
        from types import SimpleNamespace
        script = Path(__file__).with_name('check-build-domains.py')
        spec = importlib.util.spec_from_file_location('domain_storage_test', script)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        calls = []
        harness = SimpleNamespace(project=self.project, output=self.project.parent,
                                  report={'passed': True}, clone=lambda: None, run=lambda: None,
                                  close=lambda: calls.append('closed'), write_report=lambda: None)
        def idle(_):
            self.assertEqual(calls, ['closed'])
        with patch.object(module, 'Harness', return_value=harness), \
                patch.object(sys, 'argv', ['proof', '--output', str(self.project.parent)]), \
                patch.object(storage, 'require_idle', side_effect=idle), patch('builtins.print'):
            module.main()
        self.assertFalse((self.engine / 'target').exists())

    @unittest.skipUnless(os.name == 'posix', 'POSIX process groups')
    def test_transient_denial_during_exit_retries_the_probe_and_reaps_the_leader(self):
        child = Mock(pid=42)
        child.poll.side_effect = [None, 0, 0]
        with patch.object(proof_process.os, 'killpg', side_effect=[
                None, PermissionError(), ProcessLookupError()]) as kill, \
                patch.object(proof_process.time, 'sleep'):
            proof_process.stop_process_group(child)
        self.assertEqual(kill.call_args_list, [call(42, proof_process.signal.SIGTERM),
                                             call(42, 0), call(42, 0)])
        self.assertGreaterEqual(child.poll.call_count, 2)

    @unittest.skipUnless(os.name == 'posix', 'POSIX process groups')
    def test_persistent_denial_does_not_allow_cleanup_or_escalation(self):
        child = Mock(pid=42)
        with patch.object(proof_process.os, 'killpg', side_effect=[
                None, PermissionError(), PermissionError()]) as kill, \
                patch.object(proof_process.time, 'monotonic', side_effect=[0, 1, 5]), \
                patch.object(proof_process.time, 'sleep'), self.assertRaises(PermissionError):
            proof_process.stop_process_group(child)
        self.assertEqual(kill.call_args_list[-1], call(42, 0))

    @unittest.skipUnless(os.name == 'posix', 'POSIX process groups and file locks')
    def test_logged_proof_releases_descendant_files_after_leader_exit_or_timeout(self):
        import fcntl
        import runpy

        run_logged = runpy.run_path(str(Path(__file__).with_name('check-build-domains.py')))['run_logged']
        worker = self.project / 'worker.py'
        worker.write_text("""
import fcntl, pathlib, subprocess, sys, time
lock = pathlib.Path(sys.argv[2])
ready = lock.with_suffix('.ready')
if sys.argv[1] == 'child':
    with lock.open('w') as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        ready.touch()
        time.sleep(12)
else:
    subprocess.Popen([sys.executable, __file__, 'child', str(lock)])
    while not ready.exists():
        time.sleep(.01)
    if sys.argv[1] == 'timeout':
        time.sleep(12)
""")
        for mode in ('exit', 'timeout'):
            with self.subTest(mode=mode):
                lock = self.project / mode
                command = [sys.executable, str(worker), mode, str(lock)]
                logs = [lock.with_suffix('.out'), lock.with_suffix('.err')]
                if mode == 'exit':
                    self.assertEqual(run_logged(command, *logs, timeout=5), 0)
                else:
                    with self.assertRaises(subprocess.TimeoutExpired):
                        run_logged(command, *logs, timeout=2)
                self.assertTrue(lock.with_suffix('.ready').exists())
                with lock.open() as file:
                    fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)


if __name__ == '__main__':
    unittest.main()
