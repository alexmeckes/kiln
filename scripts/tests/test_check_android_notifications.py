import importlib.util
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location('check_android_notifications',
                                              Path(__file__).resolve().parents[1] / 'check-android-notifications.py')
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)

APP = 'com.engine.mobilefixture'

ALARMS = f'''Current Alarm Manager state:
  2 pending alarms:
    RTC_WAKEUP #1: Alarm{{1a2b3c type 0 origWhen 1800000000000 whenElapsed 900000 {APP}}}
      tag=*walarm*:engine.notifications.DUE
      type=RTC_WAKEUP origWhen=+2m59s
      operation=PendingIntent{{44: PendingIntentRecord{{55 {APP} broadcastIntent}}}}
    ELAPSED #0: Alarm{{9f9f9f type 3 origWhen 5 whenElapsed 5 com.other.app}}
      tag=*alarm*:engine.notifications.DUE

  Past-due alarms:
    RTC_WAKEUP #0: Alarm{{ffffff type 0 origWhen 1 whenElapsed 1 {APP}}}
      tag=*walarm*:engine.notifications.DUE
'''

NOTIFICATIONS = f'''Current Notification Manager state:
  Notification List:
    NotificationRecord(0x0abc: pkg={APP} user=UserHandle{{0}} id=0 tag=engine.{APP}.fixture_reminder importance=3 key=0|x|0|y|10)
      flags=0x10
    NotificationRecord(0x0abd: pkg=com.other.app user=UserHandle{{0}} id=1 tag=null importance=3 key=0|z|1|null|11)

  mArchive=Archive (1 notifications)
    NotificationRecord(0x0abe: pkg={APP} user=UserHandle{{0}} id=0 tag=old importance=3 key=0|x|0|old|10)
'''

DIALOG = '''<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<hierarchy rotation="0">
  <node resource-id="com.android.permissioncontroller:id/permission_allow_button" text="Allow" bounds="[100,200][300,260]" />
  <node resource-id="com.android.permissioncontroller:id/permission_deny_button" text="Don’t allow" bounds="[100,280][300,340]" />
</hierarchy>'''


def message(kind, channel='engine.platform@1'):
    return {'channel': channel, 'payload': {'kind': kind}}


class ParsingTest(unittest.TestCase):
    def test_alarms_are_this_apps_pending_ones(self):
        self.assertEqual(check.alarm_count(ALARMS, APP), 1)
        self.assertEqual(check.alarm_count(ALARMS.replace('engine.notifications.DUE', 'other'), APP), 0)

    def test_notifications_are_active_records_only(self):
        self.assertEqual(check.notification_tags(NOTIFICATIONS, APP), [f'engine.{APP}.fixture_reminder'])

    def test_dialog_bounds(self):
        self.assertEqual(check.node_center(DIALOG, resource_id='permission_allow_button'), (200, 230))
        self.assertEqual(check.node_center(DIALOG, resource_id='permission_deny_button'), (200, 310))
        self.assertEqual(check.node_center(DIALOG, text='Allow'), (200, 230))
        self.assertIsNone(check.node_center(DIALOG, text='Fixture reminder'))

    def test_opened_events_know_whether_they_follow_the_session(self):
        report = {'input_frames': [
            {'messages': [message('host.session'), message('notifications.opened'), message('host.ready')]},
            {'messages': [message('input', 'other'), message('notifications.opened')]},
        ]}
        self.assertEqual(check.opened_events(report), [True, False])


if __name__ == '__main__':
    unittest.main()
