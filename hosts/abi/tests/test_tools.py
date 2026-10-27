"""Host-tool fallback regression; run with python3 hosts/abi/tests/test_tools.py."""
import importlib.util
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('check_abi', Path(__file__).parents[1] / 'check_abi.py')
abi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(abi)


class ToolDiscoveryTests(unittest.TestCase):
    def test_missing_xcrun_allows_host_clang_and_absent_apple_sdks(self):
        with patch.object(abi, 'run', side_effect=FileNotFoundError('xcrun')), \
                patch.object(abi.shutil, 'which', return_value='/usr/bin/clang'):
            self.assertEqual(abi.xcrun('clang') or abi.shutil.which('clang'), '/usr/bin/clang')
            self.assertIsNone(abi.sdk_path('iphoneos'))
            self.assertIsNone(abi.xcrun('nm'))

    def test_installed_tool_and_unavailable_sdk(self):
        with patch.object(abi, 'run', return_value=subprocess.CompletedProcess([], 0, '/sdk/clang\n', '')):
            self.assertEqual(abi.xcrun('clang'), '/sdk/clang')
        with patch.object(abi, 'run', return_value=subprocess.CompletedProcess([], 1, '', 'SDK missing')):
            self.assertIsNone(abi.sdk_path('iphoneos'))


if __name__ == '__main__':
    unittest.main()
