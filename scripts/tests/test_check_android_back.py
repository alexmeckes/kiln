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


FIXTURES = Path(__file__).resolve().parents[1] / 'fixtures/android-back'
APP = 'com.engine.mobilefixture'


def records(name):
    return back.app_records((FIXTURES / f'{name}.activities.txt').read_text(), APP)


class RecordsTest(unittest.TestCase):
    def test_kept_record_after_to_back(self):
        found = records('to-back-kept')
        self.assertEqual(len(found), 1)
        self.assertEqual((found[0]['token'], found[0]['task'], found[0]['state'], found[0]['finishing']), ('128655745', 17, 'STOPPED', False))

    def test_finished_activity_has_no_live_record(self):
        self.assertEqual(records('close-gone'), [])
        found = records('close-destroying')
        self.assertEqual(len(found), 1)
        self.assertEqual((found[0]['token'], found[0]['task'], found[0]['state'], found[0]['finishing']), ('235080760', 18, 'DESTROYING', True))

    def test_lines_outside_hist_do_not_count(self):
        dump = '\n'.join([
            f'  mLastPausedActivity: ActivityRecord{{111 u0 {APP}/engine.host.EngineActivity t3}}',
            f'      topResumedActivity=ActivityRecord{{111 u0 {APP}/engine.host.EngineActivity t3}}',
            f'  ResumedActivity: ActivityRecord{{111 u0 {APP}/engine.host.EngineActivity t3}}',
        ])
        self.assertEqual(back.app_records(dump, APP), [])
        self.assertEqual(back.resumed_token(dump), '111')


class VerdictTest(unittest.TestCase):
    def test_finished_activity_fails(self):
        before = [{'token': '235080760', 'task': 18, 'state': 'RESUMED', 'finishing': False}]
        for after, before_records in ((records('close-destroying'), before), (records('close-gone'), [dict(before[0], task=16)])):
            passed, error = back.verdict(False, [], False, before_records, after, 'CLOSE')
            self.assertFalse(passed)
            self.assertTrue(error.startswith('Back finished the activity'), error)
            # images that log no transition rely on the record check alone
            passed, error = back.verdict(False, [], False, before_records, after, None)
            self.assertFalse(passed)
            self.assertTrue(error.startswith('Back finished the activity'), error)

    def test_kept_activity_passes(self):
        kept = records('to-back-kept')
        self.assertEqual(back.verdict(False, [], False, kept, kept, 'TO_BACK'), (True, None))
        self.assertFalse(back.verdict(False, [], False, kept, kept, 'CLOSE')[0])
        self.assertFalse(back.verdict(False, [True], False, kept, kept, 'TO_BACK')[0])
        self.assertFalse(back.verdict(False, [], True, kept, kept, 'TO_BACK')[0])

    def test_consumed_case(self):
        kept = records('to-back-kept')
        self.assertTrue(back.verdict(True, [True], True, kept, kept, None)[0])
        self.assertFalse(back.verdict(True, [], True, kept, kept, None)[0])


class LogTest(unittest.TestCase):
    def test_transition_and_home_lines(self):
        def line(kind, task):
            return f'WindowManagerShell: Transition requested (#1): TransitionRequestInfo {{ type = {kind}, triggerTask = TaskInfo{{userId=0 taskId={task} displayId=0}} }}'
        logcat = '\n'.join([line('OPEN', 18), line('CLOSE', 18), line('TO_BACK', 99),
                            'EngineActivity: engine back home moved=true', 'EngineActivity: engine back home moved=false'])
        self.assertEqual(back.last_transition(logcat, 18), 'CLOSE')
        self.assertEqual(back.last_transition(logcat, 99), 'TO_BACK')
        for task in (5, 1, 9):
            self.assertIsNone(back.last_transition(logcat, task))
        self.assertEqual(back.home_lines(logcat), [True, False])


class RelaunchTest(unittest.TestCase):
    def test_same_activity_and_pid(self):
        kept = records('to-back-kept')
        token = kept[0]['token']
        self.assertTrue(back.relaunch_verdict(kept, token, kept, '42', '42')[0])
        self.assertFalse(back.relaunch_verdict(kept, '999', kept, '42', '42')[0])
        self.assertFalse(back.relaunch_verdict(kept, token, kept, '42', '43')[0])


class RelaunchFailureTest(unittest.TestCase):
    def test_failed_relaunch_never_reports_passed(self):
        import json
        import subprocess
        import sys
        import tempfile
        from unittest import mock

        kept = (FIXTURES / 'to-back-kept.activities.txt').read_text()
        logcat = 'engine back home moved=true\n' + ('WindowManagerShell: Transition requested (#1): TransitionRequestInfo { type = TO_BACK, '
                                                   'triggerTask = TaskInfo{userId=0 taskId=%d} }' % back.app_records(kept, APP)[0]['task'])
        state = {'back': False}

        def fake(cmd, **kwargs):
            parts = cmd[3:]
            if parts[:2] == ['shell', 'date']:
                return '1000'
            if parts[:2] == ['shell', 'getprop']:
                return '36'
            if parts[:2] == ['shell', 'input'] and 'KEYCODE_BACK' in parts:
                state['back'] = True
            if parts[:3] == ['shell', 'dumpsys', 'activity']:
                return kept
            if parts[:2] == ['shell', 'pidof']:
                return '42'
            if parts[:2] == ['logcat', '-d']:
                return logcat
            if 'cat' in parts:
                if not state['back']:
                    return json.dumps({'presented_frames': 1, 'focused': True, 'effective_state': 'active', 'renderer': 'x'})
                if state.get('relaunched'):
                    raise subprocess.CalledProcessError(1, cmd)
                return json.dumps({'focused': False, 'effective_state': 'background', 'renderer': None})
            if parts[:3] == ['shell', 'am', 'start'] and state['back']:
                state['relaunched'] = True
            return ''

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / 'out'
            argv = ['check-android-back.py', '--output', str(out), '--adb', 'adb', '--serial', 's', '--app', APP, '--relaunch']
            with mock.patch.object(sys, 'argv', argv), mock.patch.object(back.subprocess, 'check_output', fake), \
                    mock.patch.object(back.time, 'sleep', lambda _s: None), mock.patch.object(back, 'WAIT_S', 0.05), \
                    mock.patch.object(back.launcher, 'component', lambda *a: 'x/y'), mock.patch.object(back, 'remove_stale_report', lambda *a: None):
                with self.assertRaises(TimeoutError):
                    back.main()
            report = json.loads((out / 'back-report.json').read_text())
            self.assertIs(report['passed'], False)
            self.assertIn('relaunch', report['error'])


if __name__ == '__main__':
    unittest.main()
