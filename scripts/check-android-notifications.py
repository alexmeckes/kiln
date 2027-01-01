#!/usr/bin/env python3
"""Local reminders (`notifications.local`) on an emulator, with the mobile platform fixture.

    check-android-notifications.py --output NEW_DIR --adb ADB --serial S --apk APK --app ID [--phase NAME]

APK is a lab `--package aab` export of `examples/platform-fixture-mobile` with
`hosts/modules/notifications.local/testdata/release.toml` as its release.toml. Only the allowlisted
fixture app id is installed and uninstalled; the device needs Android 13 or later and no screen lock.
A full run takes about half an hour, because every reminder is 180 seconds away.

Phases: `deny` (refused permission, then granted in settings), `kill_fire_tap` (process killed, the
reminder fires, a tap opens the game once; saves the notification shade), `force_stop` (the next
launch arms the stored plan), `warm_tap`, `in_front` (nothing is shown) and `reboot` (after
`adb install -r` and after `adb reboot`).

Writes notifications-report.json (each phase, its delay and evidence files) to NEW_DIR.
"""
import argparse
import json
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ElementTree
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / 'mobile'))
from fixture_ids import resolve  # noqa: E402
import launcher  # noqa: E402

DUE_ACTION = 'engine.notifications.DUE'
PERMISSION = 'android.permission.POST_NOTIFICATIONS'
TITLE = 'Fixture reminder'
ALERTS = 'fixture.alerts@1'
SCHEDULE = 'no_backup/engine-notifications.json'
# Button centres in UI points (scenes/main.scene.json).
ALLOW_ALERTS = (95, 300)
NOTIFY = (265, 300)
REMINDER_S = 180
LATEST_S = 420
WAIT_S = 60
NOT_DETERMINED, DENIED, AUTHORIZED = 0, 1, 2

ALARM = re.compile(r'Alarm\{([0-9a-f]+) [^}]*?\s([\w.]+)\}')
PENDING = re.compile(r'^\s*\d+ pending alarms:')
RECORD = re.compile(r'^\s*NotificationRecord\(\S+: pkg=(\S+) user=.*? id=-?\d+ tag=(\S+) ')
BOUNDS = re.compile(r'\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]')


def section(text, header):
    """The lines indented deeper than a line matching `header`, for each such line."""
    inside = None
    for line in text.splitlines():
        indent = len(line) - len(line.lstrip())
        if header.match(line):
            inside = indent
        elif inside is not None and line.strip():
            if indent > inside:
                yield line
            else:
                inside = None


def alarm_count(dumpsys, app):
    """Pending reminder alarms of `app` in `dumpsys alarm`: an `Alarm{.. app}` header whose block names the action."""
    found, current = set(), None
    for line in section(dumpsys, PENDING):
        header = ALARM.search(line)
        if header and 'operation=' not in line:
            current = header.group(1) if header.group(2) == app else None
        elif current and DUE_ACTION in line:
            found.add(current)
    return len(found)


def notification_tags(dumpsys, app):
    """The tags of `app`'s shown notifications in `dumpsys notification --noredact` (history is not a record)."""
    records = (RECORD.match(line) for line in section(dumpsys, re.compile(r'^\s*Notification List:')))
    return [m.group(2) for m in records if m and m.group(1) == app]


def node_center(dump, resource_id=None, text=None):
    """The centre of the first `uiautomator dump` node with this id suffix or this exact text, or None."""
    for node in ElementTree.fromstring(dump).iter('node'):
        if resource_id is not None and not node.get('resource-id', '').endswith(':id/' + resource_id):
            continue
        if text is not None and node.get('text') != text:
            continue
        bounds = BOUNDS.fullmatch(node.get('bounds', ''))
        if bounds:
            left, top, right, bottom = map(int, bounds.groups())
            return (left + right) // 2, (top + bottom) // 2
    return None


def opened_events(report):
    """One entry per `notifications.opened` in the input tape: True when it directly follows `host.session`."""
    if report.get('trace_truncated'):
        raise AssertionError('the input trace was truncated: delivery cannot be counted')
    found = []
    for frame in report.get('input_frames') or []:
        kinds = [m['payload'].get('kind') for m in frame.get('messages') or [] if m.get('channel') == 'engine.platform@1']
        for index, kind in enumerate(kinds):
            if kind == 'notifications.opened':
                found.append(index > 0 and kinds[index - 1] == 'host.session')
    return found


def alerts(report):
    return report['state']['checkpoint']['resources'].get(ALERTS) or {}


class Device:
    def __init__(self, args, app, out):
        self.args, self.app, self.out = args, app, out
        self.evidence = []

    def adb(self, *parts, binary=False, timeout=90):
        return subprocess.check_output([str(self.args.adb), '-s', self.args.serial, *map(str, parts)], stderr=subprocess.PIPE,
                                       timeout=timeout, text=not binary, errors=None if binary else 'replace')

    def keep(self, name, content):
        path = self.out / name
        path.write_bytes(content) if isinstance(content, bytes) else path.write_text(content)
        self.evidence.append(name)

    def pid(self):
        try:
            return self.adb('shell', 'pidof', self.app).strip()
        except subprocess.CalledProcessError:
            return ''

    def now(self):
        return int(self.adb('shell', 'date', '+%s').strip())

    def until(self, probe, what, limit=WAIT_S, every=0.5):
        deadline = time.monotonic() + limit
        while True:
            value = probe()
            if value:
                return value
            if time.monotonic() > deadline:
                raise AssertionError(f'{what}: not within {limit} s')
            time.sleep(every)

    def report(self):
        try:
            value = json.loads(self.adb('shell', 'run-as', self.app, 'cat', 'files/mobile-report.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return None
        if value.get('error'):
            raise AssertionError(value['error'])
        return value

    def wait_report(self, predicate, what, limit=WAIT_S):
        def probe():
            report = self.report()
            return report if report and predicate(report) else None
        return self.until(probe, what, limit)

    def running(self, what):
        return self.wait_report(lambda r: (r.get('presented_frames') or 0) >= 1 and r.get('focused') and r.get('state'), what)

    def forget_report(self):
        self.adb('shell', 'run-as', self.app, 'rm', '-f', 'files/mobile-report.json')

    def alarms(self, name=None):
        dump = self.adb('shell', 'dumpsys', 'alarm')
        if name:
            self.keep(name, dump)
        return alarm_count(dump, self.app)

    def wait_alarms(self, count, what, limit=WAIT_S):
        self.until(lambda: self.alarms() == count, f'{what}: expected {count} alarm(s)', limit, every=2)

    def tags(self, name=None):
        dump = self.adb('shell', 'dumpsys', 'notification', '--noredact')
        if name:
            self.keep(name, dump)
        return notification_tags(dump, self.app)

    def ui_dump(self):
        try:
            self.adb('shell', 'uiautomator', 'dump', '/sdcard/window_dump.xml')
            return self.adb('exec-out', 'cat', '/sdcard/window_dump.xml')
        except subprocess.CalledProcessError:
            return None

    def tap_node(self, what, **match):
        def probe():
            dump = self.ui_dump()
            return dump and node_center(dump, **match)
        x, y = self.until(probe, what)
        self.adb('shell', 'input', 'tap', x, y)

    def install(self):
        if ('package:' + self.app) in self.adb('shell', 'pm', 'list', 'packages', self.app).splitlines():
            self.adb('uninstall', self.app)
        self.adb('install', self.args.apk, timeout=180)

    def launch(self, *extras):
        self.forget_report()
        self.adb('shell', 'am', 'start', '-n', launcher.component(self.args.adb, self.args.serial, self.app), *extras)
        return self.running('launch')

    def kill_in_front(self):
        """Kill the process without its exit save."""
        pid = self.pid()
        self.adb('shell', 'run-as', self.app, 'kill', '-9', pid)
        self.until(lambda: self.pid() != pid, 'the kill in front')

    def press(self, point):
        """Press a fixture button: UI points to screen pixels, as check-mobile-player.py does."""
        report = self.running('press')
        activity = launcher.component(self.args.adb, self.args.serial, self.app)
        windows = self.adb('shell', 'dumpsys', 'window', 'windows')
        frame = re.search(r'Frames:.*? frame=\[(-?\d+),(-?\d+)\]', windows.split(activity + '}:', 1)[1].split('\n  Window #', 1)[0])
        if frame is None:
            raise AssertionError('cannot locate the app surface')
        scale, rect = report['viewport']['scale'], report['viewport']['content_rect']
        x = round(point[0] * scale + int(frame.group(1)) + rect[0])
        y = round(point[1] * scale + int(frame.group(2)) + rect[1])
        self.adb('shell', 'input', 'swipe', x, y, x, y, 150)

    def home(self):
        self.adb('shell', 'input', 'keyevent', 'KEYCODE_HOME')
        self.wait_report(lambda r: not r.get('focused') and r.get('effective_state') == 'background', 'home')

    def wait_auth(self, value, what):
        self.wait_report(lambda r: r.get('state') and alerts(r).get('auth') == value, what)

    def answer(self, button):
        """Ask for the permission and answer the system dialog."""
        self.press(ALLOW_ALERTS)
        self.tap_node('permission dialog', resource_id=button)
        self.running('after the dialog')

    def fresh_allowed(self):
        self.install()
        self.launch()
        self.wait_auth(NOT_DETERMINED, 'before the first ask')
        if self.alarms():
            raise AssertionError('an alarm exists before the permission was asked for')
        self.answer('permission_allow_button')
        self.wait_auth(AUTHORIZED, 'after allowing')

    def notify(self):
        """Plan the reminder; returns the device time of the press."""
        pressed = self.now()
        self.press(NOTIFY)
        self.wait_alarms(1, 'after Notify')
        return pressed

    def wait_posted(self, pressed, phase):
        """Wait for the one notification; returns the delay in seconds."""
        tag = f'engine.{self.app}.fixture_reminder'
        self.until(lambda: self.tags(), 'the reminder was not shown', LATEST_S + 30 - (self.now() - pressed), every=5)
        delay = self.now() - pressed
        tags = self.tags(f'{phase}-notifications.txt')
        if tags != [tag]:
            raise AssertionError(f'expected one notification {tag}, saw {tags}')
        # A few seconds of slack: the poll sees it after it was posted, and the press is timed before the tap lands.
        if not REMINDER_S <= delay <= LATEST_S:
            raise AssertionError(f'shown {delay} s after Notify, expected {REMINDER_S} to {LATEST_S}')
        self.wait_alarms(0, 'after the reminder')
        return delay

    def tap_reminder(self, shade=None):
        self.adb('shell', 'cmd', 'statusbar', 'expand-notifications')
        if shade:
            time.sleep(2)
            self.keep(shade, self.adb('exec-out', 'screencap', '-p', binary=True))
        self.tap_node('the reminder in the shade', text=TITLE)

    def opened_once(self, phase, before):
        """The tap reached the game once: `Opened` is one more than `before`."""
        report = self.wait_report(lambda r: r.get('focused') and r.get('state') and alerts(r).get('opened') == before + 1, 'tap')
        time.sleep(3)
        report = self.wait_report(lambda r: r.get('focused') and r.get('state'), 'tap, later')
        self.keep(f'{phase}-report.json', json.dumps(report, indent=2) + '\n')
        events = opened_events(report)
        if len(events) != 1 or alerts(report).get('opened') != before + 1:
            raise AssertionError(f'expected one notifications.opened, saw {len(events)}, Opened {alerts(report).get("opened")}')
        return events[0]


def deny(device, result):
    device.install()
    device.launch()
    device.wait_auth(NOT_DETERMINED, 'before the first ask')
    device.answer('permission_deny_button')
    device.wait_auth(DENIED, 'after denying')
    device.press(NOTIFY)
    time.sleep(3)
    if device.alarms('deny-alarms-denied.txt'):
        raise AssertionError('an alarm exists although the permission was denied')
    device.adb('shell', 'pm', 'grant', device.app, PERMISSION)
    device.home()
    device.adb('shell', 'am', 'start', '-n', launcher.component(device.args.adb, device.args.serial, device.app))
    device.wait_auth(AUTHORIZED, 'after granting in settings')
    device.wait_alarms(1, 'after granting in settings')


def kill_fire_tap(device, result):
    device.fresh_allowed()
    pressed = device.notify()
    device.home()

    def saved():
        try:
            state = json.loads(device.adb('shell', 'run-as', device.app, 'cat', 'files/saves/mobile-host.json'))
        except (subprocess.CalledProcessError, json.JSONDecodeError):
            return False
        return state.get('last_exit') == 'background_saved'

    device.until(saved, 'the exit save')
    device.adb('shell', 'am', 'kill', device.app)
    device.until(lambda: not device.pid(), 'am kill')
    # Only a process with the activity writes a report, so none may appear while the reminder fires.
    device.forget_report()
    result['delay_s'] = device.wait_posted(pressed, 'kill_fire_tap')
    if device.report() is not None:
        raise AssertionError('the alarm started the game')
    device.tap_reminder(shade='kill_fire_tap-shade.png')
    if not device.opened_once('kill_fire_tap', 0):
        raise AssertionError('notifications.opened did not directly follow host.session')
    device.home()
    device.launch()
    time.sleep(3)
    # The same process, so its tape still holds the one event.
    if len(opened_events(device.running('reopened'))) != 1:
        raise AssertionError('the tap was delivered again when the game was reopened')
    # Killed in front, nothing is saved, and a launcher may start the task again with the tap's intent: give a new
    # process that intent. One posted a millisecond later is another reminder, so it must arrive.
    state = json.loads(device.adb('shell', 'run-as', device.app, 'cat', SCHEDULE))
    if len(state['taps']) != 1 or not state['taps'][0].startswith('fixture_reminder@'):
        raise AssertionError(f'expected one taken tap, saw {state["taps"]}')
    posted = int(state['taps'][0].split('@')[1])
    for later_ms, expected in ((0, 0), (1, 1)):
        device.kill_in_front()
        device.launch('-a', 'engine.notifications.OPENED', '-d', 'engine-notification:fixture_reminder', '--es', 'key',
                      'fixture_reminder', '--el', 'plan_revision', 1, '--el', 'posted_ms', posted + later_ms)
        time.sleep(3)
        found = len(opened_events(device.running('reopened after a kill in front')))
        if found != expected:
            raise AssertionError(f'a tap posted {later_ms} ms after the taken one arrived {found} times')


def force_stop(device, result):
    device.fresh_allowed()
    pressed = device.notify()
    device.home()
    device.adb('shell', 'am', 'force-stop', device.app)
    device.wait_alarms(0, 'after force-stop')
    device.launch()
    device.wait_alarms(1, 'after the next launch')
    result['rearmed_s'] = device.now() - pressed
    if result['rearmed_s'] >= REMINDER_S:
        raise AssertionError(f'inconclusive: the launch came {result["rearmed_s"]} s after Notify')
    time.sleep(3)
    if opened_events(device.running('after force-stop')):
        raise AssertionError('a notifications.opened event without a tap')


def warm_tap(device, result):
    device.fresh_allowed()
    pid = device.pid()
    pressed = device.notify()
    device.home()
    result['delay_s'] = device.wait_posted(pressed, 'warm_tap')
    device.tap_reminder()
    device.opened_once('warm_tap', 0)
    if device.pid() != pid:
        raise AssertionError(f'the process changed: {pid} -> {device.pid()}')


def in_front(device, result):
    device.fresh_allowed()
    pressed = device.notify()
    device.wait_alarms(0, 'the alarm in front', LATEST_S)
    result['delay_s'] = device.now() - pressed
    # An alarm gone before its time was cancelled, not delivered to a game in front.
    if result['delay_s'] < REMINDER_S:
        raise AssertionError(f'the alarm was gone {result["delay_s"]} s after Notify, expected at least {REMINDER_S}')
    time.sleep(3)
    if not device.running('still in front'):
        raise AssertionError('the game left the front')
    if device.tags('in_front-notifications.txt'):
        raise AssertionError('a notification was shown while the game was in front')


def reboot(device, result):
    device.fresh_allowed()
    device.notify()
    device.adb('install', '-r', device.args.apk, timeout=180)
    device.wait_alarms(1, 'after adb install -r')
    device.launch()
    # The new process has no reminder of its own: this one replaces the stored plan.
    pressed = device.notify()
    device.home()
    device.adb('reboot')
    device.adb('wait-for-device', timeout=240)

    def booted():
        try:
            return device.adb('shell', 'getprop', 'sys.boot_completed').strip() == '1'
        except subprocess.CalledProcessError:
            return False

    device.until(booted, 'boot', 240, every=5)
    result['boot_s'] = device.now() - pressed
    if result['boot_s'] >= REMINDER_S:
        raise AssertionError(f'inconclusive: boot finished {result["boot_s"]} s after Notify; run this phase again')
    device.wait_alarms(1, 'after boot', REMINDER_S - result['boot_s'])
    result['delay_s'] = device.wait_posted(pressed, 'reboot')


PHASES = {'deny': deny, 'kill_fire_tap': kill_fire_tap, 'force_stop': force_stop, 'warm_tap': warm_tap,
          'in_front': in_front, 'reboot': reboot}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--adb', type=Path, required=True)
    parser.add_argument('--serial', required=True)
    parser.add_argument('--apk', type=Path, required=True)
    parser.add_argument('--app', default='com.engine.mobilefixture')
    parser.add_argument('--phase', choices=PHASES)
    args = parser.parse_args()
    app = resolve(args.app)  # refuses any id that is not an allowlisted fixture
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'device': args.serial, 'app_id': app, 'phases': {}}
    device = Device(args, app, out)
    stay_on = None
    try:
        report['sdk'] = int(device.adb('shell', 'getprop', 'ro.build.version.sdk').strip())
        if report['sdk'] < 33:
            raise AssertionError('the permission dialog needs Android 13 or later')
        stay_on = device.adb('shell', 'settings', 'get', 'global', 'stay_on_while_plugged_in').strip()
        device.adb('shell', 'svc', 'power', 'stayon', 'true')  # `in_front` waits with the screen on
        for name in [args.phase] if args.phase else PHASES:
            result = report['phases'][name] = {'passed': False}
            device.evidence = []
            started = device.now()
            try:
                device.adb('shell', 'input', 'keyevent', 'KEYCODE_WAKEUP')
                device.adb('shell', 'wm', 'dismiss-keyguard')
                PHASES[name](device, result)
                result['passed'] = True
            except (AssertionError, subprocess.SubprocessError, ElementTree.ParseError) as error:
                result['error'] = f"{error} {getattr(error, 'stderr', None) or ''}".strip()
                for keep in (lambda: device.alarms(f'{name}-failed-alarms.txt'), lambda: device.tags(f'{name}-failed-notifications.txt'),
                             lambda: device.keep(f'{name}-failed.png', device.adb('exec-out', 'screencap', '-p', binary=True))):
                    try:
                        keep()
                    except (subprocess.SubprocessError, OSError):
                        pass
            finally:
                try:
                    logcat = device.adb('logcat', '-d', '-T', f'{started}.000')
                    device.keep(f'{name}-logcat.txt', logcat)
                    if f'Process: {app},' in logcat:
                        result.update(passed=False, error=result.get('error') or 'the app crashed, see the logcat')
                except subprocess.SubprocessError as error:
                    result['logcat_error'] = str(error)
                result['evidence'] = device.evidence
                print(f'{name}: {"passed" if result["passed"] else "FAILED " + result.get("error", "")}', flush=True)
        report['passed'] = all(phase['passed'] for phase in report['phases'].values())
    except BaseException as error:
        report['error'] = str(error)
        raise
    finally:
        try:
            if stay_on is not None:
                device.adb('shell', 'settings', 'put', 'global', 'stay_on_while_plugged_in', stay_on if stay_on.isdigit() else '0')
            if ('package:' + app) in device.adb('shell', 'pm', 'list', 'packages', app).splitlines():
                device.adb('uninstall', app)
        except (subprocess.SubprocessError, OSError) as error:
            report['cleanup_error'] = str(error)
        (out / 'notifications-report.json').write_text(json.dumps(report, indent=2) + '\n')
    if not report['passed']:
        raise SystemExit('notification check failed')


if __name__ == '__main__':
    main()
