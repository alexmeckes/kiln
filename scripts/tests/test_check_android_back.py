import importlib.util
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location('check_android_back', Path(__file__).resolve().parents[1] / 'check-android-back.py')
back = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(back)


class StaleReportTest(unittest.TestCase):
    def test_removes_the_report_in_the_app_sandbox(self):
        calls = []
        back.remove_stale_report(lambda *parts: calls.append(parts) or '', 'com.engine.mobilefixture')
        self.assertEqual(calls, [('shell', 'run-as', 'com.engine.mobilefixture', 'rm', '-f', 'files/mobile-report.json')])

    def test_launch_removes_before_starting(self):
        source = (Path(back.__file__)).read_text()
        self.assertLess(source.index('remove_stale_report(adb, app)'), source.index("'am', 'start'"))


if __name__ == '__main__':
    unittest.main()
