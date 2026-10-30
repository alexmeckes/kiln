#!/usr/bin/env python3
"""Evidence retention guards and budget preflight; no engine compilation."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

import build_storage
import evidence_storage as storage


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.parent = Path(temporary.name).resolve()
        self.root = self.parent / 'test-results'
        self.run = self.root / 'old-run'
        self.run.mkdir(parents=True)
        self.now = time.time() + 8 * 86400
        self.binary = self.payload('package/player_bg.wasm')
        self.native = self.payload('fixture/.engine/builds/build/engine_project', b'\xcf\xfa\xed\xfe')
        self.canaries = []
        for relative in ('report.json', 'scene.scene.json', 'saves/slot.json', 'screenshots/frame.png',
                         'fixture/game/src/lib.rs', 'package/assets/texture.png'):
            path = self.run / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'preserve exactly')
            self.canaries.append(path)

    def payload(self, relative, magic=b'\x00asm\x01\x00\x00\x00'):
        path = self.run / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(magic + b'x' * 1024 ** 2)
        return path

    def retire(self, **kwargs):
        return storage.retire(self.root, now=self.now, **kwargs)

    def test_dry_run_then_retirement_preserves_evidence_and_records_hashes(self):
        original = self.binary.read_bytes()
        plan = self.retire()
        self.assertFalse(plan['apply'])
        self.assertEqual(len(plan['runs'][0]['artifacts']), 2)
        self.assertTrue(self.binary.exists())
        with patch.object(storage, 'require_idle'):
            result = self.retire(apply=True)
        self.assertEqual(result['removed_files'], 2)
        self.assertFalse(self.binary.exists())
        for path in self.canaries:
            self.assertEqual(path.read_bytes(), b'preserve exactly')
        receipt = json.loads((self.run / storage.RECEIPT).read_text())
        row = next(row for row in receipt['artifacts'] if row['path'] == 'package/player_bg.wasm')
        self.assertEqual(row['sha256'], hashlib.sha256(original).hexdigest())
        self.assertEqual(row['status'], 'removed')
        self.assertEqual(self.retire()['runs'], [])

    def test_recent_activity_anywhere_protects_whole_run(self):
        os.utime(self.canaries[0], (self.now, self.now))
        self.assertEqual(self.retire()['runs'], [])
        self.assertEqual(self.retire()['retained_runs'][0]['reason'], 'recent activity')

    def test_ctime_protects_newly_copied_old_timestamp_payload(self):
        os.utime(self.binary, (0, 0))
        result = storage.plan(self.root, now=time.time())
        self.assertEqual(result['runs'], [])

    def test_explicit_and_historical_pins(self):
        for relative in ('.keep', 'fixture/.engine/debug', 'fixture/.engine/changes'):
            with self.subTest(relative=relative):
                pin = self.run / relative
                pin.parent.mkdir(parents=True, exist_ok=True)
                pin.touch()
                self.assertEqual(self.retire()['runs'], [])
                pin.unlink()

    def test_symlinks_hardlinks_assets_and_unknown_large_files_stay(self):
        external = self.parent / 'external'
        external.mkdir()
        precious = external / 'precious.wasm'
        precious.write_bytes(self.binary.read_bytes())
        (self.root / 'linked-run').symlink_to(external, target_is_directory=True)
        (self.run / 'linked-directory').symlink_to(external, target_is_directory=True)
        (self.run / 'linked-file.wasm').symlink_to(precious)
        hardlink = self.run / 'hardlink.wasm'
        os.link(precious, hardlink)
        protected = [self.payload('assets/module.wasm'), self.payload('saves/save.bin'),
                     self.payload('unknown.bin', b'not-code'),
                     self.payload('Java.class', b'\xca\xfe\xba\xbe\x00\x00\x00\x34')]
        with patch.object(storage, 'require_idle'):
            self.retire(apply=True)
        for path in [precious, hardlink, *protected]:
            self.assertTrue(path.exists())

    def test_symlink_root_mount_and_malformed_receipt_refuse(self):
        link = self.parent / 'linked'
        link.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(ValueError):
            storage.retire(link, apply=True)
        with patch.object(Path, 'is_mount', lambda path: path == self.binary.parent):
            self.assertEqual(self.retire()['runs'], [])
        (self.run / storage.RECEIPT).write_text('{broken')
        with self.assertRaises(ValueError):
            self.retire(apply=True)
        self.assertTrue(self.binary.exists())

    def test_busy_run_and_concurrent_maintenance_refuse(self):
        with patch.object(storage, 'require_idle', side_effect=RuntimeError('busy')):
            with self.assertRaisesRegex(RuntimeError, 'busy'):
                self.retire(apply=True)
        with storage.maintenance_lock(self.root):
            with self.assertRaises(BlockingIOError):
                self.retire(apply=True)
        self.assertTrue(self.binary.exists())

    def test_new_write_after_plan_refuses_before_unlink(self):
        def new_activity(_):
            path = self.run / 'new-log'
            path.touch()
            os.utime(path, (self.now, self.now))
        with patch.object(storage, 'require_idle', side_effect=new_activity):
            with self.assertRaisesRegex(RuntimeError, 'run changed'):
                self.retire(apply=True)
        self.assertTrue(self.binary.exists())
        self.assertTrue(self.native.exists())

    def test_failed_receipt_publication_cannot_remove_payload(self):
        with patch.object(storage, 'require_idle'), \
                patch.object(storage, 'write_receipt', side_effect=OSError('full')):
            with self.assertRaisesRegex(OSError, 'full'):
                self.retire(apply=True)
        self.assertTrue(self.binary.exists())
        self.assertTrue(self.native.exists())

    def test_directory_replaced_by_symlink_after_plan_refuses(self):
        moved = self.parent / 'moved-package'
        def replaced(_):
            self.binary.parent.rename(moved)
            self.binary.parent.symlink_to(moved, target_is_directory=True)
        with patch.object(storage, 'require_idle', side_effect=replaced):
            with self.assertRaises(ValueError):
                self.retire(apply=True)
        self.assertTrue((moved / self.binary.name).exists())
        self.assertTrue(self.native.exists())

    def test_interrupted_unlink_leaves_durable_pending_receipt(self):
        unlink = Path.unlink
        def fail(path, *args, **kwargs):
            if path == self.native:
                raise OSError('interrupted')
            return unlink(path, *args, **kwargs)
        with patch.object(storage, 'require_idle'), patch.object(Path, 'unlink', fail):
            with self.assertRaisesRegex(OSError, 'interrupted'):
                self.retire(apply=True)
        receipt = json.loads((self.run / storage.RECEIPT).read_text())
        self.assertTrue(any(row['status'] == 'pending' for row in receipt['artifacts']))
        self.assertTrue(self.native.exists())

    def test_budget_is_enforced_by_shared_proof_preflight(self):
        with patch.object(storage, 'EVIDENCE_ROOT', self.root):
            self.assertTrue(storage.budget()['within_budget'])
            storage.require_evidence_budget()
        over = {'within_budget': False, 'allocated_bytes': 9 * 1024 ** 3}
        with patch.object(storage, 'budget', return_value=over), \
                patch.object(build_storage.shutil, 'disk_usage', return_value=type('Disk', (), {'free': 30 * 1024 ** 3})()):
            with self.assertRaisesRegex(RuntimeError, 'evidence_budget_exceeded'):
                build_storage.require_build_space(self.root)
        self.assertTrue(self.binary.exists())  # Preflight never deletes.

    def test_lsof_missing_or_failed_refuses(self):
        with patch.object(storage.shutil, 'which', return_value=None):
            with self.assertRaises(RuntimeError):
                storage.require_idle([self.run])
        with patch.object(storage.shutil, 'which', return_value='lsof'), \
                patch.object(storage.subprocess, 'run', return_value=subprocess.CompletedProcess([], 2, '', 'failed')):
            with self.assertRaises(RuntimeError):
                storage.require_idle([self.run])

    @unittest.skipUnless(shutil.which('lsof') and os.name == 'posix', 'Requires POSIX/lsof')
    def test_real_open_file_blocks_then_idle_retirement_passes(self):
        child = subprocess.Popen([sys.executable, '-u', '-c',
                                  'import sys; f=open(sys.argv[1]); print("ready"); sys.stdin.read()',
                                  str(self.binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        try:
            self.assertEqual(child.stdout.readline().strip(), 'ready')
            with self.assertRaisesRegex(RuntimeError, 'in use'):
                self.retire(apply=True)
            self.assertTrue(self.binary.exists())
        finally:
            child.communicate('', timeout=5)
        self.assertEqual(self.retire(apply=True)['removed_files'], 2)


if __name__ == '__main__':
    unittest.main()
