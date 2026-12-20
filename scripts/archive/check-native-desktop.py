#!/usr/bin/env python3
"""Check lock detection without opening a device or changing the user's session."""
import plistlib
import subprocess
import unittest
from unittest.mock import patch

from native_desktop import require_unlocked_desktop


class DesktopPreflightTests(unittest.TestCase):
    def probe(self, output, returncode=0):
        return subprocess.CompletedProcess([], returncode, plistlib.dumps(output).decode(), '')

    @patch('native_desktop.sys.platform', 'darwin')
    def test_locked_session_is_rejected(self):
        for output in ({'IOConsoleLocked': True}, [{'IOConsoleLocked': True}],
            {'IOConsoleUsers': [{'kCGSSessionOnConsoleKey': True, 'CGSSessionScreenIsLocked': True}]},
        ):
            with self.subTest(output=output), patch(
                'native_desktop.subprocess.run', return_value=self.probe(output),
            ):
                with self.assertRaisesRegex(RuntimeError, 'native_desktop_locked'):
                    require_unlocked_desktop()

    @patch('native_desktop.sys.platform', 'darwin')
    def test_unlocked_or_unreported_session_reaches_device_checks(self):
        for output in ({'IOConsoleLocked': False}, {}, {'IOConsoleUsers': [
            {'kCGSSessionOnConsoleKey': False, 'CGSSessionScreenIsLocked': True},
            {'kCGSSessionOnConsoleKey': True, 'CGSSessionScreenIsLocked': False},
        ]}):
            with self.subTest(output=output), patch(
                'native_desktop.subprocess.run', return_value=self.probe(output),
            ):
                require_unlocked_desktop()

    @patch('native_desktop.sys.platform', 'darwin')
    def test_failed_probe_does_not_claim_lock(self):
        with patch('native_desktop.subprocess.run', return_value=self.probe(
            {'IOConsoleLocked': True}, returncode=1,
        )):
            require_unlocked_desktop()
        for error in (OSError('unavailable'), subprocess.TimeoutExpired('ioreg', 5)):
            with self.subTest(error=error), patch('native_desktop.subprocess.run', side_effect=error):
                require_unlocked_desktop()

    @patch('native_desktop.sys.platform', 'win32')
    def test_other_hosts_do_not_invoke_macos_probe(self):
        with patch('native_desktop.subprocess.run') as run:
            require_unlocked_desktop()
            run.assert_not_called()

    @patch('native_desktop.sys.platform', 'darwin')
    def test_malformed_probe_reaches_actual_device_checks(self):
        with patch('native_desktop.subprocess.run', return_value=subprocess.CompletedProcess(
            [], 0, 'not a property list', '',
        )):
            require_unlocked_desktop()


if __name__ == '__main__':
    unittest.main()
