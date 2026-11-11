import importlib.util
import io
import struct
import tempfile
import unittest
import zipfile
from pathlib import Path

spec = importlib.util.spec_from_file_location('check_16kb', Path(__file__).resolve().parents[1] / 'check-16kb.py')
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


def elf(*aligns):
    """A minimal ELF64 little-endian image with one PT_LOAD program header per alignment."""
    header = bytearray(0x40)
    header[:6] = b'\x7fELF\x02\x01'
    struct.pack_into('<Q', header, 0x20, 0x40)
    struct.pack_into('<HH', header, 0x36, 56, len(aligns))
    body = b''.join(struct.pack('<IIQQQQQQ', 1, 5, 0, 0, 0, 0, 0, a) for a in aligns)
    return bytes(header) + body


def archive(path, entries):
    """entries: (name, data, compress_type, pad) where pad bytes of extra field precede the data."""
    with zipfile.ZipFile(path, 'w') as z:
        for name, data, method, pad in entries:
            info = zipfile.ZipInfo(name)
            info.compress_type = method
            info.extra = b'\xff\xff' + struct.pack('<H', pad - 4) + bytes(pad - 4) if pad else b''
            z.writestr(info, data)


class Check16kb(unittest.TestCase):
    def test_elf_alignment(self):
        self.assertIsNone(check.elf_problem(elf(0x4000, 0x10000)))
        self.assertIn('0x1000', check.elf_problem(elf(0x4000, 0x1000)))
        self.assertIn('not an ELF', check.elf_problem(b'nope'))

    def test_apk_entries_must_be_stored_and_aligned(self):
        good = elf(0x4000)
        with tempfile.TemporaryDirectory() as tmp:
            apk = Path(tmp) / 'a.apk'
            # Local header 30 + name length + extra pad: choose the pad so the data lands on 16384.
            name = 'lib/arm64-v8a/libx.so'
            pad = 0x4000 - 30 - len(name)
            archive(apk, [(name, good, zipfile.ZIP_STORED, pad)])
            self.assertTrue(check.check_archive(apk, 'apk')[0]['passed'])
            archive(apk, [(name, good, zipfile.ZIP_STORED, 0)])
            self.assertIn('not a multiple', check.check_archive(apk, 'apk')[0]['problems'][0])
            archive(apk, [(name, good * 8, zipfile.ZIP_DEFLATED, 0)])
            self.assertIn('compressed', check.check_archive(apk, 'apk')[0]['problems'][0])

    def test_aab_checks_only_the_elf(self):
        with tempfile.TemporaryDirectory() as tmp:
            aab = Path(tmp) / 'a.aab'
            archive(aab, [('base/lib/arm64-v8a/libx.so', elf(0x4000), zipfile.ZIP_DEFLATED, 0)])
            self.assertTrue(check.check_archive(aab, 'aab')[0]['passed'])
            archive(aab, [('base/lib/arm64-v8a/libx.so', elf(0x1000), zipfile.ZIP_DEFLATED, 0)])
            self.assertFalse(check.check_archive(aab, 'aab')[0]['passed'])

    def test_exit_codes(self):
        with tempfile.TemporaryDirectory() as tmp:
            so = Path(tmp) / 'x.so'
            so.write_bytes(elf(0x4000))
            self.assertEqual(check.main(['--so', str(so)]), 0)
            so.write_bytes(elf(0x1000))
            self.assertEqual(check.main(['--so', str(so)]), 1)


if __name__ == '__main__':
    unittest.main()
