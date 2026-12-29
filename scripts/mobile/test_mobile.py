"""Tests of the SPK-1 phone bring-up scripts and CONT-6's scene-seed build that need no phone, emulator, Simulator or Apple ID.

Run: python3 -m unittest discover -s scripts/mobile -p 'test_mobile.py' -v
"""
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import stat
import subprocess
import sys
import tempfile
import textwrap
import unittest
import unittest.mock

MOBILE = Path(__file__).resolve().parent
SCRIPTS = MOBILE.parent
sys.path.insert(0, str(MOBILE))
sys.path.insert(0, str(SCRIPTS))
import android_sdk  # noqa: E402
import fixture_ids  # noqa: E402
import launcher  # noqa: E402


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_').removesuffix('.py'), SCRIPTS / name)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FixtureIds(unittest.TestCase):
    def local(self, **value):
        handle = tempfile.NamedTemporaryFile('w', suffix='.json', delete=False)
        self.addCleanup(os.unlink, handle.name)
        json.dump(dict({'format': 'engine.fixture-ids@1', 'allowed': []}, **value), handle)
        handle.close()
        return handle.name

    def test_only_the_dedicated_ids_are_allowed(self):
        absent = MOBILE / 'no-such-local.json'
        self.assertEqual(fixture_ids.allowed_ids(local=absent), {'com.engine.mobilefixture', 'com.engine.w64spike'})
        self.assertEqual(fixture_ids.resolve('com.engine.w64spike', local=absent), 'com.engine.w64spike')
        for other in ('com.apple.Preferences', 'com.engine.mobilefixture.tests.xctrunner', ''):
            with self.assertRaises(ValueError):
                fixture_ids.resolve(other, local=absent)

    def test_a_personal_team_replacement_is_the_only_accepted_id(self):
        local = self.local(replaces={'com.engine.mobilefixture': 'x7k2.mobilefixture'})
        self.assertEqual(fixture_ids.allowed_ids(local=local), {'x7k2.mobilefixture', 'com.engine.w64spike'})
        self.assertEqual(fixture_ids.resolve('com.engine.mobilefixture', local=local), 'x7k2.mobilefixture')
        self.assertEqual(fixture_ids.resolve('x7k2.mobilefixture', local=local), 'x7k2.mobilefixture')

    def test_malformed_local_files_are_rejected(self):
        for bad in ({'replaces': {'com.engine.mobilefixture': 'Not An Id'}}, {'replaces': {'com.other.app': 'x7k2.app'}},
                    {'replaces': {'com.engine.mobilefixture': 'com.engine.w64spike'}}, {'unknown': 1}):
            with self.assertRaises(ValueError):
                fixture_ids.allowed_ids(local=self.local(**bad))


class AndroidSdk(unittest.TestCase):
    def install(self, sdk, tools, platforms):
        for version in tools:
            for tool in android_sdk.BUILD_TOOLS_FILES:
                (sdk / 'build-tools' / version).mkdir(parents=True, exist_ok=True)
                (sdk / 'build-tools' / version / tool).write_text('')
        for name in platforms:
            (sdk / 'platforms' / name).mkdir(parents=True, exist_ok=True)
            (sdk / 'platforms' / name / 'android.jar').write_text('')

    def test_the_highest_installed_release_wins_and_unsuitable_ones_never_do(self):
        with tempfile.TemporaryDirectory() as temp:
            sdk = Path(temp)
            self.install(sdk, ['35.0.0', '36.1.0', '34.0.0', '37.0.0-rc1'], ['android-35', 'android-36', 'android-34', 'android-VanillaIceCream'])
            (sdk / 'build-tools/38.0.0').mkdir()  # no tools inside
            self.assertEqual(android_sdk.choose(sdk, {}), {'build_tools': '36.1.0', 'platform': 'android-36', 'missing': []})
            override = android_sdk.choose(sdk, {'ENGINE_ANDROID_BUILD_TOOLS': '35.0.0', 'ENGINE_ANDROID_PLATFORM': 'android-35'})
            self.assertEqual((override['build_tools'], override['platform']), ('35.0.0', 'android-35'))
        with tempfile.TemporaryDirectory() as temp:
            empty = android_sdk.choose(Path(temp), {})
            self.assertEqual((empty['build_tools'], empty['platform'], len(empty['missing'])), (None, None, 2))


# plan/runner-env.sh of the program root (three levels above scripts/mobile in the main checkout, four in wt/<ID>).
RUNNER_ENV = next((up / 'plan/runner-env.sh' for up in (MOBILE.parents[2], MOBILE.parents[3]) if (up / 'plan/runner-env.sh').is_file()), None)


class EnvSh(unittest.TestCase):
    """env.sh sets every name and helper of plan/runner-env.sh, with the same values in a clean shell."""

    def sourced(self, shell, script):
        functions = 'declare -F | cut -d" " -f3' if shell == 'bash' else 'print -l ${(k)functions}'
        done = subprocess.run(['env', '-i', f"HOME={os.environ['HOME']}", 'PATH=/usr/bin:/bin', shell, '-c',
                               f'. "$0" >/dev/null; env; echo ---; {functions}', str(script)],
                              capture_output=True, text=True, check=True, cwd=MOBILE)
        names, _, defined = done.stdout.partition('---\n')
        exported = dict(line.split('=', 1) for line in names.splitlines() if '=' in line)
        for name in ('_', 'SHLVL', 'PWD', 'OLDPWD'):
            exported.pop(name, None)
        return exported, set(defined.split())

    @unittest.skipUnless(RUNNER_ENV, 'needs plan/runner-env.sh beside the engine checkout')
    def test_it_sets_the_runner_prelude_names_and_helpers(self):
        for shell in ('bash', 'zsh'):
            prelude, prelude_helpers = self.sourced(shell, RUNNER_ENV)
            ours, our_helpers = self.sourced(shell, MOBILE / 'env.sh')
            self.assertEqual({k: ours.get(k) for k in prelude}, prelude, shell)
            self.assertLessEqual({f for f in prelude_helpers if f.startswith('hk_')}, our_helpers, shell)


class PackageAndroid(unittest.TestCase):
    sdk = Path(os.environ.get('ANDROID_HOME', Path.home() / 'Library/Android/sdk'))

    @unittest.skipUnless((sdk / 'build-tools').is_dir() and os.environ.get('JAVA_HOME'), 'needs the Android SDK and JAVA_HOME (source scripts/mobile/env.sh)')
    def test_apk_builds_with_the_installed_tools_and_targets_sdk_35(self):
        choice = android_sdk.choose(self.sdk)
        self.assertEqual(choice['missing'], [])
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'res').mkdir()
            (root / 'out').mkdir()
            (root / 'res/desktop.json').write_text(json.dumps({'app_id': 'com.engine.mobilefixture', 'app_version': '0.1.0', 'app_name': 'Fixture'}))
            (root / 'lib.so').write_bytes(b'\0' * 2048)
            subprocess.run([sys.executable, SCRIPTS / 'package-android.py', '--resources', root / 'res', '--library', root / 'lib.so',
                            '--output', root / 'out/game.apk', '--keystore', root / 'out/dev.keystore'], check=True, capture_output=True, timeout=120,
                           env=dict(os.environ, ANDROID_HOME=str(self.sdk)), cwd=SCRIPTS)
            tools = self.sdk / 'build-tools' / choice['build_tools']
            badging = subprocess.run([tools / 'aapt', 'dump', 'badging', root / 'out/game.apk'], capture_output=True, text=True, check=True).stdout
            self.assertIn("targetSdkVersion:'35'", badging)
            self.assertIn("sdkVersion:'26'", badging)
            subprocess.run([tools / 'apksigner', 'verify', root / 'out/game.apk'], check=True, capture_output=True)
            tree = subprocess.run([tools / 'aapt', 'dump', 'xmltree', root / 'out/game.apk', 'AndroidManifest.xml'], capture_output=True, text=True, check=True).stdout
            self.assertNotIn('screenOrientation', tree)
            self.assertNotIn('android:icon', tree)

    @unittest.skipUnless((sdk / 'build-tools').is_dir() and os.environ.get('JAVA_HOME'), 'needs the Android SDK and JAVA_HOME (source scripts/mobile/env.sh)')
    def test_portrait_icon_and_full_config_changes_pass_aapt(self):
        choice = android_sdk.choose(self.sdk)
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'res').mkdir()
            (root / 'out').mkdir()
            (root / 'res/desktop.json').write_text(json.dumps({'app_id': 'com.engine.mobilefixture', 'app_version': '0.1.0', 'app_name': 'Fixture'}))
            (root / 'lib.so').write_bytes(b'\0' * 2048)
            subprocess.run([sys.executable, SCRIPTS / 'package-android.py', '--resources', root / 'res', '--library', root / 'lib.so',
                            '--output', root / 'out/game.apk', '--keystore', root / 'out/dev.keystore', '--orientation', 'portrait',
                            '--icon', SCRIPTS / 'fixtures/android-icon/icon.png'], check=True, capture_output=True, timeout=120,
                           env=dict(os.environ, ANDROID_HOME=str(self.sdk)), cwd=SCRIPTS)
            tools = self.sdk / 'build-tools' / choice['build_tools']
            tree = subprocess.run([tools / 'aapt', 'dump', 'xmltree', root / 'out/game.apk', 'AndroidManifest.xml'], capture_output=True, text=True, check=True).stdout
            # aapt prints `android:configChanges(0x0101001f)=(type 0x11)0x5000ffff`
            self.assertRegex(tree, r'configChanges\(\w+\)=\(type 0x11\)0x5000ffff')
            self.assertRegex(tree, r'screenOrientation\(\w+\)=\(type 0x10\)0x1')
            badging = subprocess.run([tools / 'aapt', 'dump', 'badging', root / 'out/game.apk'], capture_output=True, text=True, check=True).stdout
            self.assertIn("application-icon-640:'res/mipmap-xxxhdpi-v4/ic_launcher.png'", badging)


class Launcher(unittest.TestCase):
    """scripts/mobile/launcher.py (MH-04a): the activity `am start -n` names."""

    APP = 'com.engine.mobilefixture'
    BRIEF = 'priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true\n'

    def test_the_last_line_of_a_recorded_resolve_activity_answer_is_the_component(self):
        self.assertEqual(launcher.parse(self.BRIEF + self.APP + '/engine.host.EngineActivity\n', self.APP), self.APP + '/engine.host.EngineActivity')
        self.assertEqual(launcher.parse(self.BRIEF + self.APP + '/android.app.NativeActivity\n', self.APP), self.APP + '/android.app.NativeActivity')
        self.assertEqual(launcher.parse(self.BRIEF + self.APP + '/.Main\n', self.APP), self.APP + '/' + self.APP + '.Main')

    def test_an_answer_that_is_not_this_apps_component_is_unusable(self):
        for output in ('', 'No activity found\n', self.BRIEF + 'com.other/engine.host.EngineActivity\n', self.BRIEF + 'no component here\n'):
            self.assertIsNone(launcher.parse(output, self.APP), output)

    def test_component_asks_the_device_and_falls_back(self):
        def ran(stdout, code=0):
            return unittest.mock.patch('subprocess.run', return_value=subprocess.CompletedProcess([], code, stdout, ''))
        with ran(self.BRIEF + self.APP + '/engine.host.EngineActivity\n') as run:
            self.assertEqual(launcher.component('adb', 'EMU', self.APP), self.APP + '/engine.host.EngineActivity')
        command = run.call_args.args[0]
        self.assertEqual(command[:3], ['adb', '-s', 'EMU'])
        self.assertIn('resolve-activity', command)
        self.assertIn('android.intent.category.LAUNCHER', command)
        with ran('', 1):
            self.assertEqual(launcher.component('adb', 'EMU', self.APP), self.APP + '/android.app.NativeActivity')
        with unittest.mock.patch('subprocess.run', side_effect=OSError('no adb')):
            self.assertEqual(launcher.component('adb', 'EMU', self.APP), self.APP + '/android.app.NativeActivity')


class CrashMarkers(unittest.TestCase):
    def test_only_this_apps_crashes_count(self):
        player = load('check-mobile-player.py')
        app = 'com.engine.mobilefixture'
        log = textwrap.dedent(f'''\
            E AndroidRuntime: FATAL EXCEPTION: main
            E AndroidRuntime: Process: {app}, PID: 4242
            F libc    : Fatal signal 11 (SIGSEGV), code 1, fault addr 0x0 in tid 9 (engine), pid 9 ({app})
            E ActivityManager: ANR in {app} (android.app.NativeActivity)
            E AndroidRuntime: Process: com.other.app, PID: 77
            I {app}: fine
        ''')
        self.assertEqual(player.count_crashes(log, app), 3)
        self.assertEqual(player.count_crashes('I nothing wrong', app), 0)


class UpgradeRehearsal(unittest.TestCase):
    """check-mobile-upgrade.py: the two harness defects of the first rehearsal (EI-714, EI-715)."""

    def test_launch_drops_the_dead_runs_report_before_starting(self):
        upgrade = load('check-mobile-upgrade.py')
        device = upgrade.Device('adb', 'EMU', 'com.engine.mobilefixture', Path('.'))
        device.activity = 'com.engine.mobilefixture/.Main'
        with unittest.mock.patch.object(upgrade.Device, 'run') as run:
            device.launch()
        self.assertEqual([call.args[1:3] for call in run.call_args_list], [('run-as', device.app), ('am', 'start')])
        self.assertEqual(run.call_args_list[0].args[3:], ('rm', '-f', 'files/mobile-report.json'))

    def test_preparation_is_checked_against_the_apk_profile_and_identity(self):
        upgrade = load('check-mobile-upgrade.py')
        calls = []

        def cli(*arguments, **_):
            calls.append(arguments)
            if arguments[0] == 'export':
                return {'manifest': {'build': {'simulation_identity': 'apk'}}}
            if arguments[0] == 'build':
                return {'identities': {'simulation': 'cli'}}
            raise AssertionError(arguments)

        with unittest.mock.patch.object(upgrade, 'cli', cli):
            apk, identity = upgrade.export(Path('p'), 's', Path('out'), 'b', 'app')
            self.assertEqual((apk.name, identity), ('game.apk', 'apk'))
            self.assertEqual(upgrade.prepared_identity_mismatch(Path('p'), Path('out'), identity), ('cli', 'apk'))
        self.assertEqual(calls[1][calls[1].index('--profile') + 1], 'release')

    def test_kill_stops_the_app_before_reading_the_tick_or_copying_saves(self):
        upgrade = load('check-mobile-upgrade.py')
        order = []
        device = unittest.mock.Mock()
        device.stop.side_effect = lambda: order.append('stop')
        device.report.side_effect = lambda: order.append('report') or {'tick': 1500}
        device.saves_copy.side_effect = lambda _: order.append('copy')
        device.launch.side_effect = lambda: order.append('launch')
        device.wait.return_value = {'saves': {'restored_tick': 1400, 'path': 'exact'}}
        with unittest.mock.patch.object(upgrade.time, 'sleep'), tempfile.TemporaryDirectory() as out:
            upgrade.kill_phase(device, Path(out))
        self.assertEqual(order, ['stop', 'report', 'copy', 'launch'])


class SignIosDev(unittest.TestCase):
    CERT = b'development-certificate-der'

    def profile(self, **over):
        import datetime
        value = {'TeamIdentifier': ['TEAM123456'], 'Entitlements': {'application-identifier': 'TEAM123456.com.engine.mobilefixture'},
                 'ExpirationDate': datetime.datetime(2026, 11, 2), 'DeveloperCertificates': [self.CERT],
                 'ProvisionedDevices': ['00008140-001234567890001C']}
        value.update(over)
        return value

    def test_a_matching_profile_has_no_problems_and_each_mismatch_is_named(self):
        import datetime
        import hashlib
        sign = load('sign-ios-dev.py')
        now = datetime.datetime(2026, 10, 27)
        sha1 = hashlib.sha1(self.CERT).hexdigest()
        self.assertEqual(sign.profile_problems(self.profile(), 'com.engine.mobilefixture', sha1, '00008140-001234567890001c', now), [])
        self.assertEqual(sign.profile_problems(self.profile(), 'com.engine.mobilefixture', sha1, None, now), [])
        wildcard = self.profile(Entitlements={'application-identifier': 'TEAM123456.*'})
        self.assertEqual(sign.profile_problems(wildcard, 'com.engine.mobilefixture', sha1, None, now), [])
        problems = ' | '.join(sign.profile_problems(self.profile(), 'com.engine.w64spike', 'F' * 40, 'OTHER-UDID', datetime.datetime(2026, 11, 3)))
        for needle in ('does not match TEAM123456.com.engine.w64spike', 'expired', 'is not one of the profile certificates', 'does not provision device OTHER-UDID'):
            self.assertIn(needle, problems)
        other_team = self.profile(Entitlements={'application-identifier': 'OTHERTEAM.*'})
        self.assertTrue(sign.profile_problems(other_team, 'com.engine.mobilefixture', sha1, None, now))

    def test_it_refuses_to_choose_for_the_developer(self):
        done = subprocess.run([sys.executable, SCRIPTS / 'dev' / 'sign-ios-dev.py', '--app', 'Game.app'], capture_output=True, text=True)
        self.assertEqual(done.returncode, 2)
        self.assertIn('never chooses', done.stderr)


class Canary(unittest.TestCase):
    def test_outcome_is_judged_on_the_newest_xcode_27_run(self):
        canary = load('ios-canary.py')

        def run(major, version, sim, device=None):
            return {'xcode_major': major, 'xcode_version': version, 'simulator': sim, 'device': device}
        ok, fail_check, fail_build = (canary.stage(True, 'check'), canary.stage(False, 'check', 'x'), canary.stage(False, 'export', 'x'))
        self.assertEqual(canary.decide([run(27, (27, 1), ok)]), 'winit_ok')
        self.assertEqual(canary.decide([run(27, (27, 1), ok, fail_check)]), 'winit_fails')
        self.assertEqual(canary.decide([run(27, (27, 1), fail_check)]), 'winit_fails')
        self.assertEqual(canary.decide([run(27, (27, 1), fail_build)]), 'inconclusive')
        self.assertEqual(canary.decide([run(26, (26, 4), ok)]), 'inconclusive')
        self.assertEqual(canary.decide([run(26, (26, 4), fail_check), run(27, (27, 1), ok)]), 'winit_ok')
        self.assertEqual(canary.decide([]), 'inconclusive')

    def test_a_developer_dir_adds_to_the_selected_xcode(self):
        canary = load('ios-canary.py')
        with tempfile.TemporaryDirectory() as tmp:
            selected, other = Path(tmp) / 'Xcode-27/Developer', Path(tmp) / 'Xcode-26/Developer'
            for directory in (selected, other):
                directory.mkdir(parents=True)
            link = Path(tmp) / 'selected-link'
            link.symlink_to(selected)
            self.assertEqual(canary.developer_directories([], str(selected)), [str(selected)])
            self.assertEqual(canary.developer_directories([str(other)], str(selected)), [str(selected), str(other)])
            self.assertEqual(canary.developer_directories([str(other), str(link), str(other)], str(selected)), [str(selected), str(other)])
            self.assertEqual(canary.developer_directories([str(other)], ''), ['', str(other)])

    def test_the_uiscene_warning_is_recognised(self):
        canary = load('ios-canary.py')
        self.assertTrue(canary.uiscene_warning('Game[1] UIScene lifecycle will soon be required. Failure to adopt will result in an assert'))
        self.assertFalse(canary.uiscene_warning('Game[1] unrelated line about scenes'))

    def test_the_ios_27_launch_failure_is_a_cause_that_rules_out_the_driver(self):
        canary = load('ios-canary.py')
        # Verbatim from the iOS 27.0 Simulator log of the Xcode 27.1 run (Oct 27): UIKit kills an app without a scene delegate.
        line = ('2026-10-27 11:52:04.528 E  engine-ios[13954:2283f4c] (UIKitCore) failure in void '
                '_UIApplicationEvaluateRuntimeIssueForNoSceneLifecycleAdoption(void)_block_invoke (UIApplication_RuntimeIssues.m:106) : '
                'Application failed to launch: UIScene life cycle is required for apps built with this SDK. See "Transitioning to the '
                'UIKit scene-based life cycle" in the UIKit documentation for more information on migration.')
        self.assertTrue(canary.uiscene_warning(line))
        self.assertTrue(canary.uiscene_launch_failure(line))
        self.assertFalse(canary.uiscene_launch_failure('Game[1] UIScene lifecycle will soon be required. Failure to adopt will result in an assert'))

        def run(xcode_major, **sim):
            return {'xcode_major': xcode_major, 'xcode_version': (xcode_major, 1),
                    'simulator': dict(canary.stage(False, 'check', 'x'), **sim), 'device': None}
        trapped, timed_out = run(27, uiscene_launch_failure=True), run(27, uiscene_launch_failure=False)
        self.assertEqual(canary.cause([trapped]), 'uiscene_required')
        self.assertIsNone(canary.cause([timed_out]))
        self.assertIsNone(canary.cause([run(26, uiscene_launch_failure=True)]))
        # A failing iPhone leg without its own evidence keeps the cause unnamed.
        self.assertIsNone(canary.cause([dict(trapped, device=canary.stage(False, 'check', 'x'))]))
        self.assertEqual(canary.exit_status('winit_ok', None), 0)
        self.assertEqual(canary.exit_status('winit_fails', 'uiscene_required'), 0)
        self.assertEqual(canary.exit_status('winit_fails', None), 1)
        self.assertEqual(canary.exit_status('inconclusive', None), 1)

    def test_the_log_filter_names_the_executable_not_the_bundle(self):
        canary = load('ios-canary.py')
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / 'Info.plist').write_bytes(plistlib.dumps({'CFBundleExecutable': 'engine-ios', 'CFBundleIdentifier': 'com.engine.mobilefixture'}))
            self.assertEqual(canary.log_predicate(Path(tmp)), 'process == "engine-ios"')


FAKE_XCRUN = r'''#!/usr/bin/env python3
"""A phone: just enough of `xcrun devicectl` for check-ios-device.py. State lives in $FAKE_STATE."""
import json, os, sys
path = os.environ['FAKE_STATE']
state = json.load(open(path))
args = sys.argv[1:]
assert args[0] == 'devicectl', args
a = args[1:]
out = None
if '--json-output' in a:
    i = a.index('--json-output'); out = a[i + 1]; del a[i:i + 2]
cmd = ' '.join(a[:3])
app = 'com.engine.mobilefixture'
result = {}
def fail(message):
    sys.stderr.write(message + '\n'); sys.exit(1)
def option(name):
    return a[a.index(name) + 1]
if os.environ.get('FAKE_UNPLUG_AT') and os.environ['FAKE_UNPLUG_AT'] in cmd:
    state['gone'] = True   # the cable is pulled while this command runs
if state.get('gone'):
    json.dump(state, open(path, 'w')); fail('ERROR: The specified device was not found. (com.apple.dt.CoreDeviceError error 1000)')
if os.environ.get('FAKE_LOCKED') and cmd == 'device process launch':
    fail('ERROR: Unable to launch com.engine.mobilefixture because the device was not, or could not be, unlocked. (BSErrorCodeDescription = Locked)')
if cmd == 'device info details':
    result = {'hardwareProperties': {'marketingName': 'iPhone 15', 'productType': 'iPhone15,4'}, 'deviceProperties': {'osVersionNumber': '27.0'}}
elif cmd == 'device info apps':
    result = {'apps': [{'bundleIdentifier': app}] if state['installed'] else []}
elif cmd == 'device uninstall app':
    state.update(installed=False, saved=None, running=False)
elif cmd == 'device install app':
    assert a[-1].endswith('Game.app'), a
    state['installed'] = True
elif cmd == 'device process terminate':
    assert int(option('--pid')) == state['pid'], 'terminated a process this script did not launch'
    state.update(running=False, focused=False)
elif cmd == 'device info processes':
    result = {'runningProcesses': [{'processIdentifier': state['pid']}] if state['running'] else []}
elif cmd == 'device process launch':
    bundle = a[-1]
    if bundle == 'com.apple.Preferences':
        if os.environ.get('FAKE_REFUSE_SETTINGS'):
            state['leave_after'] = 2; json.dump(state, open(path, 'w')); fail('The request was denied by the system')
        state.update(focused=False, budget=0)
    else:
        assert bundle == app, bundle
        if state['running'] and '--terminate-existing' in a:
            state['running'] = False
        if not state['running']:
            state.update(running=True, focused=True, pid=state['pid'] + 1, resumes=0, tick=0, budget=0 if state['saved'] else 3)
            state['loaded'] = state['saved'] is not None
        elif not state['focused']:
            state.update(focused=True, resumes=state['resumes'] + 1)
        result = {'process': {'processIdentifier': state['pid']}}
elif cmd == 'device copy from':
    assert option('--domain-identifier') == app and option('--domain-type') == 'appDataContainer'
    assert option('--source') == 'Library/Application Support/engine/mobile-report.json'
    if not state['running']:
        fail('no such file')
    if state.get('leave_after'):
        state['leave_after'] -= 1
        if state['leave_after'] == 0:
            state.update(focused=False, budget=0)
    if state['focused']:
        state['tick'] += 6
        if state['budget'] > 0:
            state['budget'] -= 1; state['touches'] += 1
    elif state['focused'] is False:
        state['saved'] = 'h%d' % state['tick']
    report = {'runtime': 'ios-native', 'error': None, 'frames': state['tick'], 'presented_frames': 10 if state['focused'] else None,
              'touch_events': state['touches'], 'resumes': state['resumes'], 'loaded_save': state['loaded'],
              'restored_checkpoint_hash': state['saved'] if state['loaded'] else None, 'checkpoint_hash': 'h%d' % state['tick'],
              'action_samples': state['touches'] * 3, 'focused': state['focused'], 'tick': state['tick'],
              'effective_state': 'active' if state['focused'] else 'background',
              'renderer': {'backend': 'Metal', 'adapter': 'Apple A16 GPU'} if state['focused'] else None,
              'initial_checkpoint': {}, 'input_frames': [{}] * state['tick'], 'trace_truncated': False, 'state': {}}
    open(option('--destination'), 'w').write(json.dumps(report))
else:
    fail('unsupported ' + cmd)
json.dump(state, open(path, 'w'))
if out:
    json.dump({'info': {'outcome': 'success'}, 'result': result}, open(out, 'w'))
'''


FAKE_ADB = r"""#!/usr/bin/env python3
\"\"\"An Android phone: just enough of adb for check-mobile-player.py. State lives in $FAKE_STATE.\"\"\"
import json, os, sys
path = os.environ['FAKE_STATE']
state = json.load(open(path))
a = sys.argv[1:]
assert a[:2] == ['-s', 'PHONE123'], a
a = a[2:]
app = 'com.engine.mobilefixture'
state['clock'] = state.get('clock', 1000) + 1   # the device clock: one second per adb call
def save():
    json.dump(state, open(path, 'w'))
def say(text=''):
    sys.stdout.write(text); save(); sys.exit(0)
if os.environ.get('FAKE_UNPLUG_AT') and os.environ['FAKE_UNPLUG_AT'] in ' '.join(a):
    state['gone'] = True   # the cable is pulled while this command runs
if state.get('gone'):
    save(); sys.stderr.write("error: device 'PHONE123' not found\n"); sys.exit(1)
if a[0] == 'get-state':
    say('device\n')
if a[:3] == ['shell', 'date', '+%s']:
    say('%d\n' % state['clock'])
if a[0] == 'shell' and a[1] == 'getprop':
    say({'ro.product.model': 'Pixel 8a', 'ro.product.manufacturer': 'Google', 'ro.build.version.release': '16',
         'ro.build.version.sdk': '36', 'ro.kernel.qemu': ''}[a[2]] + '\n')
if a[:3] == ['shell', 'getconf', 'PAGE_SIZE']:
    say('16384\n')
if a[:3] == ['shell', 'dumpsys', 'SurfaceFlinger']:
    say('Build configuration: [sf]\nGLES: ARM, Mali-G715, OpenGL ES 3.2\nother\n')
if a[:3] == ['shell', 'dumpsys', 'window']:
    say('  Window #0 x\n  Window #1 Window{1 u0 %s/%s}:\n    Frames: parent=[0,0][1080,2400] frame=[0,48][1080,2400]\n  Window #2 y\n' % (app, os.environ.get('FAKE_ACTIVITY', 'android.app.NativeActivity')))
if a[:5] == ['shell', 'cmd', 'package', 'resolve-activity', '--brief'] and os.environ.get('FAKE_ACTIVITY'):
    say('priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true\n%s/%s\n' % (app, os.environ['FAKE_ACTIVITY']))
if a[:3] == ['shell', 'pm', 'list']:
    say('package:%s\n' % app if state['installed'] else '')
if a[0] == 'uninstall':
    state['installed'] = False; say('Success\n')
if a[0] == 'install':
    state['installed'] = True; say('Success\n')
if a[:3] == ['shell', 'pm', 'clear']:
    state.update(saved=None, host_gen=0); say('Success\n')
if a[:3] == ['shell', 'am', 'get-started-user-state']:
    say(os.environ.get('FAKE_USER_STATE', 'RUNNING_UNLOCKED') + '\n')
if a[:2] == ['shell', 'am'] and a[2] == 'start':
    state['components'] = state.get('components', []) + [a[4]]
    if not state['running']:
        state.update(running=True, focused=True, tick=0, resumes=0, loaded=state['saved'] is not None)
    elif not state['focused']:
        state.update(focused=True, resumes=state['resumes'] + 1)
    say()
if a[:2] == ['shell', 'am'] and a[2] == 'force-stop':
    state.update(running=False, focused=False); say()
if a[:3] == ['shell', 'run-as', app] and a[-1] == 'files/saves/mobile-host.json':
    # MH-07: the engine's host-state file. Leaving ACTIVE writes it with `background_saved`; the generation counts those saves.
    if not state.get('host_gen'):
        sys.stderr.write('cat: files/saves/mobile-host.json: No such file or directory\n'); sys.exit(1)
    say(json.dumps({'schema': 'engine.mobile-host@1', 'generations': {'exact': state['host_gen'], 'progress': state['host_gen']},
                    'run_generation': 1, 'last_exit': 'background_saved'}))
if a[:3] == ['shell', 'run-as', app]:
    if not state['running']:
        sys.stderr.write('no such file\n'); sys.exit(1)
    if state['focused']:
        state['tick'] += 6
    report = {'error': None, 'frames': state['tick'], 'presented_frames': 10 if state['focused'] else None, 'touch_events': state['touches'],
              'resumes': state['resumes'], 'loaded_save': state['loaded'], 'restored_checkpoint_hash': state['saved'] if state['loaded'] else None,
              'checkpoint_hash': 'h%d' % state['tick'], 'action_samples': state['samples'], 'focused': state['focused'], 'tick': state['tick'],
              'effective_state': 'active' if state['focused'] else 'background',
              'viewport': {'scale': 2.0, 'content_rect': [0, 66, 1080, 2304]}, 'renderer': {'backend': 'Vulkan'} if state['focused'] else None, 'initial_checkpoint': {},
              'input_frames': [{}] * (4097 if os.environ.get('FAKE_TRUNCATE') else state['tick']), 'trace_truncated': bool(os.environ.get('FAKE_TRUNCATE')), 'state': {}}
    say(json.dumps(report))
if a[:2] == ['shell', 'input']:
    if a[2] in ('swipe', 'tap'):
        state['touches'] += 2; state['samples'] += 3; state['events'] = state.get('events', []) + [a[2]]
        state['points'] = state.get('points', []) + [[int(a[3]), int(a[4])]]
    if a[2] == 'keyevent' and a[3] == 'KEYCODE_HOME':
        state['saved'] = 'h%d' % state['tick']; state.update(focused=False)
        state['host_gen'] = state.get('host_gen', 0) + 1
    say()
if a[:2] == ['shell', 'wm']:
    say()
if a[0] == 'exec-out':
    sys.stdout.buffer.write(b'\x89PNG'); save(); sys.exit(0)
if a[0] == 'logcat':
    assert '-d' in a and '-c' not in a and '-t' not in a, 'logcat must dump with -d, never clear (-c) or cut to a line count (-t): %r' % a
    if os.environ.get('FAKE_LOGCAT_FAILS'):
        sys.stderr.write('logcat: Unable to open log device\n'); sys.exit(1)
    since = float(a[a.index('-T') + 1])   # epoch seconds, the format that needs no time zone
    say(''.join(line + '\n' for at, line in json.loads(os.environ.get('FAKE_LOGCAT', '[]')) if at >= since))
sys.stderr.write('unsupported %r\n' % a); sys.exit(1)
"""


def recorded(check_dir):
    """What acceptance.py from-check would record for a check output: [(case id, status)]."""
    spec = importlib.util.spec_from_file_location('acceptance', SCRIPTS / 'device-lab/acceptance.py')
    acceptance = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(acceptance)
    return [(case['id'], case['status']) for case in acceptance.cases_from_check(check_dir)[1]]


class AndroidDeviceFlow(unittest.TestCase):
    """check-mobile-player.py against a scripted fake adb: device facts, the tap loop, trace bound and crash markers."""

    BEFORE, AFTER = 1, 10**10  # logcat timestamps (epoch seconds) before and after the fake device's clock (about 1,000 when a run starts)

    def run_flow(self, *extra, truncate=False, logcat=None, user_state=None, unplug_at=None, logcat_fails=False, broken_storage=False, activity=None):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        adb = root / 'adb'
        adb.write_text(FAKE_ADB.replace('\\"', '"'))
        adb.chmod(adb.stat().st_mode | stat.S_IXUSR)
        out = root / 'run'
        (out / 'export').mkdir(parents=True)
        (out / 'export/game.apk').write_bytes(b'apk')
        (out / 'export/export-manifest.json').write_text(json.dumps({'app_id': 'com.engine.mobilefixture', 'package_kind': 'android_player'}))
        state = root / 'state.json'
        state.write_text(json.dumps({'installed': False, 'running': False, 'focused': False, 'tick': 0, 'touches': 0, 'samples': 0,
                                     'resumes': 0, 'saved': None, 'loaded': False}))
        env = dict(os.environ, FAKE_STATE=str(state))
        if truncate:
            env['FAKE_TRUNCATE'] = '1'
        if logcat:
            env['FAKE_LOGCAT'] = json.dumps(logcat)
        if user_state:
            env['FAKE_USER_STATE'] = user_state
        if unplug_at:
            env['FAKE_UNPLUG_AT'] = unplug_at
        if logcat_fails:
            env['FAKE_LOGCAT_FAILS'] = '1'
        if activity:
            env['FAKE_ACTIVITY'] = activity
        if broken_storage:
            # build_storage.finish_proof refuses a project whose .engine is a symlink: its cleanup fails, the run's own steps do not
            (out / 'engine.toml').write_text('')
            (out / '.engine').symlink_to(root)
        done = subprocess.run([sys.executable, SCRIPTS / 'browser' / 'check-mobile-player.py', '--output', out, '--adb', adb, '--serial', 'PHONE123', *extra],
                              capture_output=True, text=True, env=env, timeout=180, cwd=SCRIPTS)
        return done, out, json.loads(state.read_text())

    def test_the_launcher_activity_is_resolved_on_the_device_and_falls_back_to_native_activity(self):
        app = 'com.engine.mobilefixture'
        done, _, state = self.run_flow(activity='engine.host.EngineActivity')
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(set(state['components']), {app + '/engine.host.EngineActivity'})
        self.assertEqual(len(state['components']), 3)
        # A device that cannot answer (or a development APK without one) keeps the old component.
        done, _, state = self.run_flow()
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(set(state['components']), {app + '/android.app.NativeActivity'})

    def test_default_run_holds_once_and_records_the_device_facts(self):
        done, out, state = self.run_flow()
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        report = json.loads((out / 'report.json').read_text())
        self.assertEqual(report, json.loads((out / 'mobile-report.json').read_text()))
        self.assertTrue(report['passed'])
        self.assertEqual((report['device_model'], report['manufacturer'], report['android_release'], report['sdk'], report['page_size'], report['gpu'], report['emulator']),
                         ('Pixel 8a', 'Google', '16', 36, 16384, 'ARM, Mali-G715, OpenGL ES 3.2', False))
        self.assertEqual((report['crashes'], report['faults'], report['background_advance_ticks'], report['restore_exact']), (0, 0, 0, True))
        self.assertEqual((report['stage'], 'blocked' in report, 'error' in report), ('relaunched', False, False))
        self.assertEqual(state['events'], ['swipe'])
        # logical (95, 200) at scale 2, offset by the surface origin (0, 48) and the content rectangle's corner (0, 66) (EI-627)
        self.assertEqual((report['surface_origin'], report['content_origin'], state['points']), ([0, 48], [0, 66], [[190, 514]]))
        for name in ('initial', 'touched', 'background', 'resumed', 'saved', 'relaunched'):
            self.assertTrue((out / f'{name}.json').is_file())
        self.assertTrue((out / 'android.png').is_file() and (out / 'logcat.txt').is_file())

    def test_a_touch_span_taps_every_half_second_and_records_the_trace_length(self):
        done, out, state = self.run_flow('--touch-span-s', '2')
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(state['events'], ['tap'] * 4)
        self.assertEqual(state['points'], [[190, 514]] * 4)
        report = json.loads((out / 'report.json').read_text())
        self.assertEqual(report['touch_span_s'], 2.0)
        self.assertEqual(report['trace_frames'], len(json.loads((out / 'background.json').read_text())['input_frames']))

    def test_a_truncated_trace_fails_the_run(self):
        done, out, _ = self.run_flow('--touch-span-s', '2', truncate=True)
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertFalse(report['passed'])
        self.assertIn('input trace truncated', report['error'])
        self.assertNotIn('blocked', report)  # the app failed, not the phone
        self.assertEqual(recorded(out), [('DL-LIFE', 'failed'), ('DL-TOUCH', 'failed')])  # it failed at the first wait: before the touch step

    def test_a_crash_marker_of_this_run_fails_it_however_long_the_log_is(self):
        crash = 'E AndroidRuntime: Process: com.engine.mobilefixture, PID: 1'
        done, out, _ = self.run_flow(logcat=[[self.AFTER, crash]] + [[self.AFTER, 'I filler']] * 2500)  # more than the old 2,000-line window
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertEqual((report['passed'], report['crashes']), (False, 1))

    def test_a_crash_from_before_the_run_is_not_counted(self):
        # The emulator's log buffer is shared: an earlier run of the same fixture may have crashed (run-1351).
        done, out, _ = self.run_flow(logcat=[[self.BEFORE, 'E AndroidRuntime: Process: com.engine.mobilefixture, PID: 1'],
                                             [self.AFTER, 'I com.engine.mobilefixture: fine']])
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        report = json.loads((out / 'report.json').read_text())
        self.assertEqual((report['passed'], report['crashes']), (True, 0))
        self.assertNotIn('Process:', (out / 'logcat.txt').read_text())

    def test_a_log_that_cannot_be_read_fails_a_run_that_passed(self):
        done, out, _ = self.run_flow(logcat_fails=True)
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertEqual(report, json.loads((out / 'mobile-report.json').read_text()))
        self.assertFalse(report['passed'])
        self.assertIn('cleanup failed', report['error'])
        self.assertIn('Unable to open log device', report['error'])
        self.assertNotIn('crashes', report)
        self.assertNotIn('blocked', report)  # the phone is still there: this is not a connection problem

    def test_a_storage_cleanup_that_fails_fails_a_run_that_passed(self):
        done, out, _ = self.run_flow(broken_storage=True)
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertIn('cleanup_failed', report['storage'])
        self.assertFalse(report['passed'])
        self.assertIn('cleanup failed', report['error'])

    def test_a_locked_device_is_named_before_anything_is_installed(self):
        done, out, state = self.run_flow(user_state='RUNNING_LOCKED')
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertFalse(report['passed'])
        self.assertIn('is locked (user 0 is RUNNING_LOCKED)', report['error'])
        self.assertEqual((report['blocked'], report['stage']), ('developer action', 'preflight'))
        self.assertEqual(recorded(out), [('DL-LIFE', 'blocked')])
        self.assertFalse(state['installed'])

    def test_a_forced_adb_disconnect_is_blocked_not_failed(self):
        done, out, _ = self.run_flow(unplug_at='dumpsys window')
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertFalse(report['passed'])
        self.assertEqual((report['blocked'], report['stage']), ('adb connection lost', 'touched'))
        self.assertIn('BLOCKED: adb connection lost', report['error'])
        self.assertIn("device 'PHONE123' not found", report['error'])  # what adb said is kept
        self.assertEqual(recorded(out), [('DL-LIFE', 'blocked')])

    def test_it_refuses_an_app_id_outside_the_allowlist(self):
        done, _, _ = self.run_flow('--app-id', 'com.android.settings')
        self.assertNotEqual(done.returncode, 0)
        self.assertIn('not an allowed fixture app id', done.stderr)


class IosDeviceFlow(unittest.TestCase):
    """check-ios-device.py against a scripted fake of `xcrun devicectl`: the flow, the report files and the safety rules."""

    def run_flow(self, refuse_settings=False, unplug_at=None, locked=False, broken_storage=False):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        bin_dir = root / 'bin'
        bin_dir.mkdir()
        for name, body in (('xcrun', FAKE_XCRUN), ('codesign', '#!/bin/sh\nexit 0\n')):
            (bin_dir / name).write_text(body)
            (bin_dir / name).chmod((bin_dir / name).stat().st_mode | stat.S_IXUSR)
        out = root / 'run'
        (out / 'export/Game.app').mkdir(parents=True)
        (out / 'export/export-manifest.json').write_text(json.dumps(
            {'app_id': 'com.engine.mobilefixture', 'package_kind': 'ios_player', 'platform': 'device', 'app': 'Game.app', 'payloads': []}))
        (out / 'signed/Game.app').mkdir(parents=True)
        (out / 'signed/Game.app/Info.plist').write_bytes(plistlib.dumps({'CFBundleIdentifier': 'com.engine.mobilefixture'}))
        (out / 'signed/Game.app/embedded.mobileprovision').write_bytes(b'profile')
        state = root / 'state.json'
        state.write_text(json.dumps({'installed': True, 'running': False, 'focused': False, 'pid': 100, 'tick': 0, 'touches': 0, 'resumes': 0,
                                     'saved': None, 'loaded': False, 'budget': 0}))
        env = dict(os.environ, PATH=f'{bin_dir}:{os.environ["PATH"]}', FAKE_STATE=str(state), ENGINE_DEVICE_POLL_S='0.01')
        if refuse_settings:
            env['FAKE_REFUSE_SETTINGS'] = '1'
        if unplug_at:
            env['FAKE_UNPLUG_AT'] = unplug_at
        if locked:
            env['FAKE_LOCKED'] = '1'
        if broken_storage:
            (out / 'engine.toml').write_text('')
            (out / '.engine').symlink_to(root)  # build_storage.finish_proof refuses it: the cleanup fails, the run's steps do not
        done = subprocess.run([sys.executable, SCRIPTS / 'verify' / 'check-ios-device.py', '--output', out, '--device', '00008140-001234567890001C'],
                              capture_output=True, text=True, env=env, timeout=120, cwd=SCRIPTS)
        return done, out, json.loads(state.read_text())

    def test_scripted_background_writes_the_same_reports_as_the_android_check(self):
        done, out, state = self.run_flow(refuse_settings=False)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        report = json.loads((out / 'report.json').read_text())
        self.assertTrue(report['passed'])
        self.assertEqual({k: v['automation'] for k, v in report['steps'].items()},
                         {'install': 'scripted', 'launch': 'scripted', 'touched': 'assisted', 'background': 'scripted',
                          'resumed': 'scripted', 'saved': 'scripted', 'relaunched': 'scripted'})
        self.assertEqual((report['crashes'], report['faults'], report['background_advance_ticks'], report['restore_exact']), (0, 0, 0, True))
        self.assertEqual((report['stage'], 'blocked' in report), ('relaunched', False))
        self.assertEqual((report['device_model'], report['os'], report['gpu'], report['page_size']), ('iPhone 15', '27.0', 'Apple A16 GPU', 16384))
        for name in ('initial', 'touched', 'background', 'resumed', 'saved', 'relaunched'):
            self.assertIn('input_frames', json.loads((out / f'{name}.json').read_text()))
        self.assertEqual(json.loads((out / 'relaunched.json').read_text())['restored_checkpoint_hash'], json.loads((out / 'saved.json').read_text())['checkpoint_hash'])
        self.assertIn('tap the left touch control twice', done.stdout)

    def test_when_devicectl_refuses_settings_the_person_leaves_the_app_and_the_step_is_assisted(self):
        done, out, state = self.run_flow(refuse_settings=True)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        steps = json.loads((out / 'report.json').read_text())['steps']
        self.assertEqual((steps['background']['automation'], steps['saved']['automation']), ('assisted', 'assisted'))
        self.assertIn('press Home or swipe up', done.stdout)

    def test_a_lost_devicectl_connection_is_blocked_not_failed(self):
        done, out, _ = self.run_flow(unplug_at='device install app')
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertFalse(report['passed'])
        self.assertEqual((report['blocked'], report['stage']), ('devicectl connection lost', 'install'))
        self.assertIn('BLOCKED: devicectl connection lost', report['error'])
        self.assertEqual(recorded(out), [('DL-LIFE', 'blocked')])

    def test_a_locked_phone_is_blocked_as_a_developer_action(self):
        done, out, _ = self.run_flow(locked=True)
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertEqual((report['passed'], report['blocked'], report['stage']), (False, 'developer action', 'initial'))
        self.assertEqual(recorded(out), [('DL-LIFE', 'blocked')])

    def test_a_storage_cleanup_that_fails_fails_a_run_that_passed(self):
        done, out, _ = self.run_flow(broken_storage=True)
        self.assertNotEqual(done.returncode, 0)
        report = json.loads((out / 'report.json').read_text())
        self.assertIn('cleanup_failed', report['storage'])
        self.assertFalse(report['passed'])
        self.assertIn('cleanup failed', report['error'])

    def test_it_refuses_an_app_id_outside_the_allowlist(self):
        done = subprocess.run([sys.executable, SCRIPTS / 'verify' / 'check-ios-device.py', '--output', '/nonexistent', '--device', 'x', '--app-id', 'com.apple.Preferences'],
                              capture_output=True, text=True, cwd=SCRIPTS)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn('not an allowed fixture app id', done.stderr)


class SceneSeedCargoEnvironment(unittest.TestCase):
    """build-ios-scene-seed.py (CONT-6) hands cargo identity variables only when non-empty.

    A template game reads them with option_env!, which gives Some("") for an empty value,
    and the engine builder rejects that, so the Simulator app would exit at launch."""

    def cargo_sees(self, extra_env, inherited):
        seed = load('build-ios-scene-seed.py')
        with tempfile.TemporaryDirectory() as scratch:
            scratch = Path(scratch)
            fake = scratch / 'cargo'
            fake.write_text('#!/bin/sh\nenv > "$DUMP"\n')
            fake.chmod(0o755)
            environment = dict(inherited, PATH=f'{scratch}:{os.environ["PATH"]}', DUMP=str(scratch / 'env'))
            with unittest.mock.patch.dict(os.environ, environment):
                with self.assertRaises(RuntimeError):  # the fake cargo reports no staticlib
                    seed.cargo_staticlib(scratch, [], 'engine_ios_scene_game', 'aarch64-apple-ios-sim', extra_env)
            lines = (scratch / 'env').read_text().splitlines()
        # Only the variables under test, so a failure never prints the caller's whole environment.
        return {name: value for name, value in (line.split('=', 1) for line in lines if '=' in line)
                if name.startswith('ENGINE_PROJECT_') or name == 'IPHONEOS_DEPLOYMENT_TARGET'}

    def test_empty_identities_never_reach_cargo(self):
        seen = self.cargo_sees({'ENGINE_PROJECT_BUILD_ID': '', 'ENGINE_PROJECT_AUTHORING_ID': ''},
                               {'ENGINE_PROJECT_AUTHORING_ID': '', 'ENGINE_PROJECT_BUILD_ID': ''})
        self.assertNotIn('ENGINE_PROJECT_BUILD_ID', seen)
        self.assertNotIn('ENGINE_PROJECT_AUTHORING_ID', seen)
        self.assertEqual(seen['IPHONEOS_DEPLOYMENT_TARGET'], '16.0')

    def test_non_empty_identities_reach_cargo(self):
        build, authoring = '1' * 64, '2' * 64
        seen = self.cargo_sees({'ENGINE_PROJECT_BUILD_ID': build, 'ENGINE_PROJECT_AUTHORING_ID': authoring}, {})
        self.assertEqual((seen['ENGINE_PROJECT_BUILD_ID'], seen['ENGINE_PROJECT_AUTHORING_ID']), (build, authoring))


if __name__ == '__main__':
    unittest.main()
