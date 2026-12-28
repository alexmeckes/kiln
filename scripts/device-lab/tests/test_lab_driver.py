"""Tests of the SPK-3 drivers that need no device: the Android readings, the tape expansion, the record writer and the
dry runs of mobile-perf.py and device-profile.py.

Run: python3 -m unittest discover -s scripts/device-lab/tests -p 'test_lab_driver.py'
"""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parent
sys.path.insert(0, str(SCRIPTS))
import acceptance as A  # noqa: E402
import lab_driver as D  # noqa: E402


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), SCRIPTS / f'{name}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


PROFILE = load('device-profile')
PERF = load('mobile-perf')
APP = 'com.engine.mobilefixture'
TAPE = {'format': 'engine.input-tape@1', 'tick_hz': 60, 'loop_ticks': 10,
        'frames': [{'tick': 2, 'input': {'actions': {'move_x': 1.0}, 'messages': []}}, {'tick': 3, 'input': {'actions': {'move_x': 1.0}, 'messages': []}},
                   {'tick': 7, 'input': {'actions': {'move_z': -1.0}}}]}


def run_main(module, argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = module.main(argv)
    return code, out.getvalue(), err.getvalue()


class Readings(unittest.TestCase):
    def test_battery_thermal_meminfo(self):
        self.assertEqual(D.parse_battery('Current Battery Service state:\n  AC powered: false\n  level: 87\n  scale: 100\n'), 87)
        self.assertIsNone(D.parse_battery('nothing'))
        self.assertEqual(D.parse_thermal_status('IsStatusOverride: false\nThermal Status: 3\nCached temperatures:'), 3)
        self.assertIsNone(D.parse_thermal_status('Service not found'))
        self.assertEqual(D.parse_meminfo_pss_mb('Applications Memory Usage (in Kilobytes):\n TOTAL PSS:   215040     TOTAL RSS:  300000'), 210.0)
        self.assertEqual(D.parse_meminfo_pss_mb('          TOTAL   102400   90000   0   0'), 100.0)
        self.assertIsNone(D.parse_meminfo_pss_mb(''))

    def test_density_window_pid_and_crashes(self):
        self.assertEqual(D.parse_density_scale('Physical density: 420\n'), 420 / 160)
        self.assertEqual(D.parse_density_scale('Physical density: 420\nOverride density: 320\n'), 2.0)
        windows = f'  Window #5 Window{{abc u0 {APP}/android.app.NativeActivity}}:\n    mAttrs=...\n    Frames: parent=[0,0][1080,2400] frame=[0,63][1080,2400] x\n  Window #6 other'
        self.assertEqual(D.parse_window_origin(windows, APP), (0, 63))
        self.assertIsNone(D.parse_window_origin('nothing', APP))
        # The template build's launcher activity (MH-04a) is found without naming it.
        engine = windows.replace('android.app.NativeActivity', 'engine.host.EngineActivity')
        self.assertEqual(D.parse_window_origin(engine, APP), (0, 63))
        self.assertEqual(D.parse_window_origin(engine, APP, 'engine.host.EngineActivity'), (0, 63))
        self.assertIsNone(D.parse_window_origin(engine, APP, 'android.app.NativeActivity'))
        self.assertEqual(D.parse_pid('1234 5678\n'), 1234)
        self.assertIsNone(D.parse_pid(''))
        log = (f'E AndroidRuntime: FATAL EXCEPTION: main\nE AndroidRuntime: Process: {APP}, PID: 9\n'
               f'F libc: Fatal signal 11 (SIGSEGV), code 1, in tid 5 (x), pid 5 ({APP})\nE AndroidRuntime: Process: other.app, PID: 3\n')
        self.assertEqual(D.count_crashes(log, APP), 2)


class Requests(unittest.TestCase):
    def test_write_request_validates_and_hashes_the_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            tape = Path(tmp) / 't.json'
            tape.write_text(json.dumps(TAPE))
            request = D.write_request(Path(tmp) / 'r.json', 'r-1', 'soak', 70, tape=(tape, 'tapes/t.json'), render_scale=0.5)
            self.assertEqual(request['trace']['path'], 'tapes/t.json')
            self.assertEqual(len(request['trace']['tape']), 64)
            self.assertEqual(json.loads((Path(tmp) / 'r.json').read_text()), request)
            with self.assertRaises(D.DriverError):
                D.write_request(Path(tmp) / 'bad.json', 'r-1', 'soak', 0)
            with self.assertRaises(D.DriverError):
                D.write_request(Path(tmp) / 'bad.json', 'r-1', 'play', 5, scenario=(tape, 'scenarios/t.json'))

    def test_prepare_out_refuses_a_used_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(D.prepare_out(Path(tmp) / 'new'), Path(tmp) / 'new')
            (Path(tmp) / 'new' / 'x').write_text('')
            with self.assertRaises(D.DriverError):
                D.prepare_out(Path(tmp) / 'new')

    @mock.patch.dict(os.environ, {'HEAVY_LOCK': 'heavy_lock.py'})
    def test_the_lock_command_is_a_device_only_run(self):
        command = D.lock_command('emulator-5554', ['adb', 'devices'], 'L', 30)
        self.assertEqual(command[2:], ['run', '--device', 'emulator-5554', '--device-only', '--label', 'L', '--wait-max', '30', '--', 'adb', 'devices'])


    def test_without_a_lock_script_the_command_runs_directly_and_says_so_once(self):
        err = io.StringIO()
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, {'HEAVY_LOCK': '', 'HL': ''}), \
                mock.patch.object(D, 'REPO', Path(tmp) / 'a' / 'b' / 'repo'), contextlib.redirect_stderr(err):
            D.warn_unlocked.cache_clear()
            for _ in range(2):
                self.assertEqual(D.lock_command('emulator-5554', ['adb', 'devices']), ['adb', 'devices'])
        self.assertEqual(err.getvalue().count('without a lock'), 1)


class Tapes(unittest.TestCase):
    def test_dense_actions_equal_the_per_tick_expansion(self):
        ticks = 25

        def expand(actions):
            out = []
            for entry in actions:
                for index in range(entry.get('hold', 1)):
                    out.append({'actions': entry['actions'], 'messages': entry.get('messages', []) if index == 0 else []})
            return out

        want = []
        frames = {f['tick']: f['input'] for f in TAPE['frames']}
        for tick in range(ticks):
            frame = frames.get(tick % TAPE['loop_ticks'])
            want.append({'actions': frame['actions'] if frame else {}, 'messages': (frame or {}).get('messages', [])})
        self.assertEqual(expand(PROFILE.dense_actions(TAPE, ticks)), want)
        self.assertEqual(PROFILE.dense_actions(None, 5), [{'actions': {}, 'hold': 5}])
        once = dict(TAPE)
        del once['loop_ticks']
        self.assertEqual(PROFILE.dense_actions(once, 4), [{'actions': {}, 'hold': 2}, {'actions': {'move_x': 1.0}}, {'actions': {'move_x': 1.0}}])

    def test_load_tape_enforces_the_schema_and_the_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            def write(value):
                path = Path(tmp) / 'tape.json'
                path.write_text(json.dumps(value))
                return path
            self.assertEqual(PROFILE.load_tape(write(TAPE))['loop_ticks'], 10)
            for name, bad in [('format', dict(TAPE, format='x')), ('order', dict(TAPE, frames=TAPE['frames'][::-1])),
                              ('past the loop', dict(TAPE, loop_ticks=7)), ('unknown field', dict(TAPE, extra=1)),
                              ('no actions', dict(TAPE, frames=[{'tick': 0, 'input': {}}]))]:
                with self.assertRaises(D.DriverError, msg=name):
                    PROFILE.load_tape(write(bad))


class Records(unittest.TestCase):
    def record_file(self, tmp):
        record = A.new_record('Gate 0 spike', {'app_id': APP, 'version': '0.1.0', 'build': 1, 'host': 'native', 'channel': 'lab', 'simulation_identity': 's',
                                               'binary_sha256': 'a' * 64, 'export_manifest_sha256': 'a' * 64, 'engine_commit': '4ff6666', 'game_commit': '4ff6666'},
                              {'os': 'macOS', 'xcode': 'x', 'adb': 'a', 'runner': 'r'}, date='2026-11-07')
        A.add_device(record, 'mid-android-1', 'mid_android', 'Pixel 8a', 'Android 16', 'Mali', 8, 16384)
        path = Path(tmp) / 'records' / 'rec.json'
        path.parent.mkdir()
        path.write_text(json.dumps(record))
        return path

    def test_a_case_is_added_with_its_default_thresholds_and_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self.record_file(tmp)
            run = Path(tmp) / 'run'
            (run / 'headless').mkdir(parents=True)
            (run / 'headless' / 'headless.json').write_text('{}')
            evidence = D.relative_evidence([run / 'headless' / 'headless.json'], run)
            self.assertEqual(evidence, ['headless/headless.json'])
            record = D.record_case(path, 'mid-android-1', 'DL-HEADLESS', 'passed', 'auto', {'tick_p95_ms': 2.5, 'world_validation_share': 0.2}, evidence, run)
            case = record['cases'][0]
            self.assertEqual((case['id'], case['status'], case['thresholds']), ('DL-HEADLESS', 'passed', {'tick_p95_ms': 4}))
            self.assertEqual(json.loads(path.read_text())['cases'][0]['metrics']['tick_p95_ms'], 2.5)
            # a second attempt keeps the first: a failure then a pass is flaky, never passed
            D.record_case(path, 'mid-android-1', 'DL-HEADLESS', 'failed', 'auto', {'tick_p95_ms': 9}, evidence, run, reason='slow')
            again = D.record_case(path, 'mid-android-1', 'DL-HEADLESS', 'passed', 'auto', {'tick_p95_ms': 2.5}, evidence, run)
            self.assertEqual((again['cases'][0]['status'], len(again['cases'][0]['attempts'])), ('flaky', 3))
            with self.assertRaises(D.DriverError):
                D.relative_evidence([Path(tmp) / 'elsewhere.json'], run)
            with self.assertRaises(D.DriverError):
                D.record_case(path, 'unknown-device', 'DL-HEADLESS', 'passed', 'auto', {}, [], run)

    def test_an_invalid_record_is_not_written(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = self.record_file(tmp)
            before = path.read_text()
            with self.assertRaises(D.DriverError):
                D.record_case(path, 'mid-android-1', 'DL-HEADLESS', 'passed', 'auto', {'tick_p95_ms': 2.5}, ['missing.json'], Path(tmp))
            self.assertEqual(path.read_text(), before)

    def test_emulators_and_simulators_are_refused(self):
        class Args:
            record = 'rec.json'
            device_id = 'mid-android-1'
        for platform, device in [('android', 'emulator-5554'), ('ios-sim', '61C164D3-4E15-4F30-B277-E87E5E5BE7FE')]:
            with self.assertRaises(D.DriverError) as raised:
                D.refuse_record_for(D.Device(platform, device, APP), Args)
            self.assertIn('never become acceptance records', str(raised.exception))

        class NoId:
            record, device_id = 'rec.json', None
        with self.assertRaises(D.DriverError):
            D.refuse_record_for(D.Device('ios-device', 'UDID', APP), NoId)


class DryRuns(unittest.TestCase):
    def write_tape(self, tmp):
        path = Path(tmp) / 'soak.json'
        path.write_text(json.dumps(TAPE))
        return path

    @mock.patch.dict(os.environ, {'HEAVY_LOCK': 'heavy_lock.py'})
    def test_mobile_perf_prints_the_launch_commands_and_touches_no_device(self):
        with tempfile.TemporaryDirectory() as tmp:
            tape = self.write_tape(tmp)
            for case, extra in [('soak', ['--tape', str(tape), '--duration-s', '70']), ('launch', []), ('lifecycle', ['--cycles', '3']), ('touch', [])]:
                out = Path(tmp) / case
                code, stdout, stderr = run_main(PERF, ['--case', case, '--platform', 'android', '--device', 'emulator-5554', '--app', APP, '--out', str(out),
                                                       '--dry-run', *extra])
                self.assertEqual(code, 0, stderr)
                self.assertIn('--es engine.lab', stdout)
                self.assertIn('heavy_lock.py', stdout)
                request = json.loads((out / 'request.json').read_text())
                self.assertEqual(request['mode'], 'soak' if case == 'soak' else 'play')
            soak = json.loads((Path(tmp) / 'soak' / 'request.json').read_text())
            self.assertEqual((soak['duration_s'], soak['trace']['path']), (70, 'tapes/soak.json'))
            self.assertIn('tapes/soak.json', run_main(PERF, ['--case', 'soak', '--platform', 'android', '--device', 'emulator-5554', '--app', APP,
                                                             '--out', str(Path(tmp) / 'again'), '--tape', str(tape), '--dry-run'])[1])

    def test_mobile_perf_soak_pins_pacing_active(self):
        # EN-34: a DL-PERF soak holds the pacer Active by default; `--pacing auto` is recorded, never judged.
        with tempfile.TemporaryDirectory() as tmp:
            base = ['--platform', 'android', '--device', 'emulator-5554', '--app', APP, '--duration-s', '80', '--dry-run']
            out = Path(tmp) / 'active'
            self.assertEqual(run_main(PERF, ['--case', 'soak', '--out', str(out), *base])[0], 0)
            self.assertEqual(json.loads((out / 'request.json').read_text())['pacing'], 'active')
            self.assertIn('"pacing":"active"', (out / 'request.json').read_text())
            out = Path(tmp) / 'auto'
            self.assertEqual(run_main(PERF, ['--case', 'soak', '--out', str(out), '--pacing', 'auto', *base])[0], 0)
            self.assertNotIn('pacing', json.loads((out / 'request.json').read_text()))
            for argv in (['--case', 'soak', '--pacing', 'auto', '--judge'], ['--case', 'touch', '--pacing', 'auto']):
                with self.assertRaises(SystemExit) as raised:
                    run_main(PERF, [*argv, '--out', str(Path(tmp) / 'refused'), *base])
                self.assertEqual(raised.exception.code, 2, argv)
                self.assertFalse((Path(tmp) / 'refused').exists())

    def test_mobile_perf_refuses_a_used_output_an_unknown_app_and_a_bad_range(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / 'used').mkdir()
            (Path(tmp) / 'used' / 'x').write_text('')
            base = ['--case', 'launch', '--platform', 'android', '--device', 'emulator-5554', '--dry-run']
            self.assertEqual(run_main(PERF, base + ['--app', APP, '--out', str(Path(tmp) / 'used')])[0], 2)
            code, _, stderr = run_main(PERF, base + ['--app', 'com.example.other', '--out', str(Path(tmp) / 'new')])
            self.assertEqual(code, 2)
            self.assertIn('not an allowed', stderr)
            with self.assertRaises(SystemExit):
                run_main(PERF, base + ['--app', APP, '--out', str(Path(tmp) / 'new2'), '--duration-s', '7201'])

    def test_device_profile_writes_the_scenario_and_prints_the_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
            tape = self.write_tape(tmp)
            out = Path(tmp) / 'out'
            code, stdout, stderr = run_main(PROFILE, ['--platform', 'android', '--device', 'emulator-5554', '--app', APP, '--project', tmp, '--scene',
                                                      'scenes/main.scene.json', '--ticks', '600', '--seed', '17', '--tape', str(tape), '--out', str(out), '--dry-run'])
            self.assertEqual(code, 0, stderr)
            scenario = json.loads((out / 'scenarios' / 'headless-600-17.json').read_text())
            self.assertEqual((scenario['ticks'], scenario['seed'], scenario['tape']['path']), (600, 17, 'tapes/soak.json'))
            self.assertEqual(scenario['expected'], {'tick': 600, 'state_hash': '0' * 64})
            request = json.loads((out / 'request.json').read_text())
            self.assertEqual((request['mode'], request['scenario']['path']), ('headless_profile', 'scenarios/headless-600-17.json'))
            profile = json.loads((out / 'profile-request.json').read_text())['scenario']
            self.assertEqual((profile['ticks'], profile['seed'], profile['assertions'][0]['value']), (600, 17, 600))
            self.assertIn('tapes/soak.json', stdout)
            self.assertIn('scenarios/headless-600-17.json', stdout)

    def test_device_profile_needs_one_of_the_two_forms(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = ['--platform', 'android', '--device', 'emulator-5554', '--app', APP, '--project', tmp, '--out', str(Path(tmp) / 'o'), '--dry-run']
            with self.assertRaises(SystemExit):
                run_main(PROFILE, base)
            with self.assertRaises(SystemExit):
                run_main(PROFILE, base + ['--scene', 's.json', '--ticks', '5', '--request', 'r.json', '--scenario', 'x.json'])


if __name__ == '__main__':
    unittest.main()
