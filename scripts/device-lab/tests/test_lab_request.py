"""Tests of the lab request/report tooling (SPK-2).

Run: python3 -m unittest discover -s scripts/device-lab/tests -p 'test_lab_request.py'

Covers lab_request.py (schema checker, build, launch plans), pull_report.py (against a fake adb) and
scripts/check-lab-report.py (against the report and frames.bin that crates/engine_desktop's
`lab_core` golden test writes, so the Rust writer and these checkers are tied together).
"""
import contextlib
import copy
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parent
sys.path.insert(0, str(SCRIPTS))
import lab_request as L  # noqa: E402
import pull_report  # noqa: E402

FIXTURES = HERE / 'fixtures'
CHECK = SCRIPTS.parent / 'check-lab-report.py'
SHA = 'a' * 64
# The request `build --mode play --duration-s 45 --run-id spk2-emu-play` writes; the Rust parser's test
# (lab_core::tests::python_built_request_parses) reads the same string.
PLAY_B64 = 'eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InNwazItZW11LXBsYXkiLCJtb2RlIjoicGxheSIsImR1cmF0aW9uX3MiOjQ1fQ'
FAULT_B64 = 'eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InNwazItZW11LWZhdWx0IiwibW9kZSI6ImZhdWx0IiwiZHVyYXRpb25fcyI6NjAsImZhdWx0Ijp7InBhbmljX2FmdGVyX3MiOjV9fQ'


def request(**extra):
    value = {'format': 'engine.lab-request@1', 'run_id': 'r-1', 'mode': 'soak', 'duration_s': 600}
    value.update(extra)
    return value


def run(main, argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = main(argv)
    return code, out.getvalue(), err.getvalue()


class RequestSchema(unittest.TestCase):
    def test_bounds_unknown_fields_and_cross_field_rules(self):
        self.assertEqual(L.request_problems(request()), [])
        self.assertEqual(L.request_problems(request(report_interval_ms=2000, host={'render_scale': 0.5}, trace={'tape': SHA, 'path': 'tapes/w64-soak.json'})), [])
        bad = [
            request(surprise=1), request(host={'render_scale': 0.5, 'x': 1}), request(format='engine.lab-request@2'),
            request(run_id=''), request(run_id='x' * 65), request(run_id='a b'), request(mode='idle'),
            request(duration_s=0), request(duration_s=7201), request(duration_s=True), request(report_interval_ms=999), request(report_interval_ms=60001),
            request(host={'render_scale': 0.75}), request(trace={'tape': SHA.upper(), 'path': 'tapes/a.json'}), request(trace={'tape': SHA, 'path': 'tapes/../a.json'}),
            request(scenario={'sha256': SHA, 'path': 'scenarios/a.json'}),      # scenario outside headless_profile
            request(fault={'panic_after_s': 5}),                                 # fault outside fault mode
            request(mode='fault'), request(mode='fault', fault={'panic_after_s': 5, 'abort_after_s': 5}), request(mode='fault', fault={}),
            request(mode='fault', fault={'panic_after_s': 0}), request(mode='fault', fault={'abort_after_s': 3601}),
            request(mode='headless_profile'), request(mode='headless_profile', scenario={'sha256': SHA, 'path': 'scenarios/a.json'}, trace={'tape': SHA, 'path': 'tapes/a.json'}),
        ]
        for value in bad:
            self.assertNotEqual(L.request_problems(value), [], json.dumps(value))
        self.assertEqual(L.request_problems(request(mode='fault', fault={'abort_after_s': 7})), [])
        self.assertEqual(L.request_problems(request(mode='headless_profile', scenario={'sha256': SHA, 'path': 'scenarios/a.json'})), [])
        value = request()
        del value['mode']
        self.assertIn('$: missing "mode"', L.request_problems(value))

    def test_checker_keeps_json_types_apart(self):
        schema = {'type': 'object', 'properties': {'flag': {'const': True}, 'scale': {'enum': [0.5, 1.0]}, 'n': {'type': 'integer'}}}
        self.assertEqual(L.validate({'flag': True, 'scale': 1, 'n': 3}, schema), [])
        self.assertTrue(L.validate({'flag': 1}, schema))
        self.assertTrue(L.validate({'n': True}, schema))
        self.assertTrue(L.validate({'n': 1.5}, schema))
        self.assertTrue(L.validate({'scale': True}, schema))


class BuildAndLaunch(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.dir = Path(self.temp.name)

    def build(self, *argv):
        return run(L.main, ['build', *argv])

    def test_build_writes_the_bytes_it_prints(self):
        out = self.dir / 'req-play.json'
        code, printed, _ = self.build('--mode', 'play', '--duration-s', '45', '--run-id', 'spk2-emu-play', '--out', str(out))
        self.assertEqual(code, 0)
        self.assertEqual(printed.strip(), PLAY_B64)
        self.assertEqual(L.encode_request(out.read_bytes()), PLAY_B64)
        self.assertEqual(L.decode_request(PLAY_B64), out.read_bytes())
        code, printed, _ = self.build('--mode', 'fault', '--duration-s', '60', '--fault-panic-after-s', '5', '--run-id', 'spk2-emu-fault', '--out', str(self.dir / 'f.json'))
        self.assertEqual((code, printed.strip()), (0, FAULT_B64))

    def test_build_hashes_tapes_and_refuses_invalid_requests(self):
        tape = self.dir / 'w64-soak.json'
        tape.write_text('{"format":"engine.input-tape@1"}')
        out = self.dir / 'r.json'
        code, _, _ = self.build('--mode', 'soak', '--duration-s', '600', '--run-id', 'soak1', '--trace', str(tape), '--render-scale', '0.5', '--out', str(out))
        self.assertEqual(code, 0)
        built = json.loads(out.read_text())
        self.assertEqual(built['trace'], {'tape': L.sha256_file(tape), 'path': 'tapes/w64-soak.json'})
        self.assertEqual(built['host'], {'render_scale': 0.5})
        for argv in (['--mode', 'play', '--duration-s', '0'], ['--mode', 'fault', '--duration-s', '60'], ['--mode', 'play', '--duration-s', '60', '--fault-abort-after-s', '3'],
                     ['--mode', 'play', '--duration-s', '60', '--scenario', str(tape)]):
            code, _, err = self.build('--run-id', 'x', '--out', str(self.dir / 'bad.json'), *argv)
            self.assertEqual(code, 1, argv)
            self.assertIn('lab_request:', err)
        self.assertFalse((self.dir / 'bad.json').exists())

    def launch(self, platform, device, app='com.engine.mobilefixture', request_file=None, push=()):
        argv = ['launch', '--platform', platform, '--device', device, '--app', app, '--request', str(request_file or self.request_file()), '--dry-run']
        for item in push:
            argv += ['--push', str(item)]
        return run(L.main, argv)

    def request_file(self, **extra):
        path = self.dir / 'request.json'
        path.write_bytes(json.dumps(request(mode='play', duration_s=45, **extra), separators=(',', ':')).encode())
        return path

    def test_launch_commands(self):
        os.environ['ADB'] = '/sdk/adb'
        self.addCleanup(os.environ.pop, 'ADB')
        path = self.request_file()
        b64 = L.encode_request(path.read_bytes())
        code, out, _ = self.launch('android', 'emulator-5554')
        self.assertEqual(code, 0)
        self.assertIn(f'/sdk/adb -s emulator-5554 shell am start -n com.engine.mobilefixture/android.app.NativeActivity --es engine.lab {b64}', out)
        self.assertLess(out.index('force-stop'), out.index('am start'))
        code, out, _ = self.launch('ios-device', 'UDID-1')
        self.assertIn(f'xcrun devicectl device process launch --device UDID-1 --terminate-existing --environment-variables {json.dumps({"ENGINE_LAB": b64})} com.engine.mobilefixture', out)
        code, out, _ = self.launch('ios-sim', 'UDID-2')
        self.assertIn(f'SIMCTL_CHILD_ENGINE_LAB={b64} xcrun simctl launch --terminate-running-process UDID-2 com.engine.mobilefixture', out)

    def test_tapes_are_pushed_by_hash_and_other_files_refused(self):
        tape = self.dir / 'w64-soak.json'
        tape.write_text('tape')
        other = self.dir / 'other.json'
        other.write_text('not named by the request')
        path = self.request_file(trace={'tape': L.sha256_file(tape), 'path': 'tapes/w64-soak.json'})
        code, out, _ = self.launch('android', 'emulator-5554', request_file=path, push=[tape])
        self.assertEqual(code, 0)
        self.assertIn('push tapes/w64-soak.json', out)
        self.assertIn('/sdcard/Android/data/com.engine.mobilefixture/files/engine-lab/tapes/w64-soak.json', out)
        code, out, _ = self.launch('ios-sim', 'U', request_file=path, push=[tape])
        self.assertIn('cp ', out)
        self.assertIn('Documents/engine-lab/tapes/w64-soak.json', out)
        code, _, err = self.launch('android', 'emulator-5554', request_file=path, push=[other])
        self.assertEqual(code, 1)
        self.assertIn('neither the request', err)

    def test_only_allowlisted_apps_and_valid_request_files(self):
        code, _, err = self.launch('android', 'emulator-5554', app='com.example.bank')
        self.assertEqual(code, 1)
        self.assertIn('not an allowed', err)
        bad = self.dir / 'bad.json'
        bad.write_text(json.dumps(request(mode='fault')))
        code, _, err = self.launch('android', 'emulator-5554', request_file=bad)
        self.assertEqual(code, 1)
        self.assertIn('invalid lab request', err)


class FakeAdb(unittest.TestCase):
    """pull_report.py against a fake `adb` whose device is a directory."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.dir = Path(self.temp.name)
        self.device = self.dir / 'device'
        self.device.mkdir()
        adb = self.dir / 'adb'
        adb.write_text('#!/usr/bin/env python3\n'
                       'import os, shutil, sys\n'
                       'root = os.environ["FAKE_DEVICE"]\n'
                       'a = sys.argv[1:]\n'
                       'assert a[:2] == ["-s", "emulator-5554"], a\n'
                       'if a[2:4] == ["shell", "cat"]:\n'
                       '    path = os.path.join(root, a[4].rsplit("/", 1)[1])\n'
                       '    if not os.path.exists(path): sys.exit(1)\n'
                       '    sys.stdout.write(open(path).read())\n'
                       'elif a[2] == "pull":\n'
                       '    shutil.copytree(root, os.path.join(a[4], "engine-lab"))\n'
                       'else: sys.exit(2)\n')
        adb.chmod(0o755)
        for key, value in (('ADB', str(adb)), ('FAKE_DEVICE', str(self.device))):
            os.environ[key] = value
            self.addCleanup(os.environ.pop, key)

    def pull(self, *extra, out='out'):
        return run(pull_report.main, ['--platform', 'android', '--device', 'emulator-5554', '--app', 'com.engine.mobilefixture', '--out', str(self.dir / out), *extra])

    def test_pulls_the_directory_and_validates_the_report(self):
        shutil.copy(FIXTURES / 'report-sample.json', self.device / 'report.json')
        shutil.copy(FIXTURES / 'frames-sample.bin', self.device / 'frames.bin')
        code, out, err = self.pull('--wait-complete', '3')
        self.assertEqual(code, 0, err)
        self.assertEqual(sorted(p.name for p in (self.dir / 'out').iterdir()), ['frames.bin', 'report.json'])
        self.assertIn('complete=True', out)
        code, _, err = self.pull(out='out')
        self.assertEqual(code, 1, 'the output directory must be new')
        self.assertIn('empty directory', err)

    def test_incomplete_and_invalid_reports(self):
        report = json.loads((FIXTURES / 'report-sample.json').read_text())
        report['complete'] = False
        (self.device / 'report.json').write_text(json.dumps(report))
        self.assertEqual(self.pull(out='a')[0], 0, 'without --wait-complete the report is pulled as it is')
        code, _, err = self.pull('--wait-complete', '0', out='b')
        self.assertEqual(code, 1)
        self.assertIn('not complete', err)
        self.assertTrue((self.dir / 'b/report.json').exists(), 'an incomplete report is still kept for diagnosis')
        report['surprise'] = 1
        (self.device / 'report.json').write_text(json.dumps(report))
        code, _, err = self.pull(out='c')
        self.assertEqual(code, 1)
        self.assertIn('unknown field "surprise"', err)
        code, _, err = run(pull_report.main, ['--platform', 'android', '--device', 'emulator-5554', '--app', 'com.example.bank', '--out', str(self.dir / 'd')])
        self.assertEqual(code, 1)


class CheckLabReport(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.dir = Path(self.temp.name)
        shutil.copy(FIXTURES / 'frames-sample.bin', self.dir / 'frames.bin')
        (self.dir / 'full-report.json').write_text('{}')
        self.report = json.loads((FIXTURES / 'report-sample.json').read_text())

    def check(self, report=None, *extra):
        (self.dir / 'report.json').write_text(json.dumps(self.report if report is None else report))
        result = subprocess.run([sys.executable, str(CHECK), str(self.dir), *extra], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        return result.returncode, result.stdout

    def test_the_writers_golden_report_passes_with_one_line_per_section(self):
        code, out = self.check(None, '--expect-complete', '--expect-mode', 'soak')
        self.assertEqual(code, 0, out)
        for section in ('schema:', 'frames:', 'ticks:', 'phases:', 'series:', 'lifecycle:', 'touch:', 'log:', 'frames.bin:', 'full-report:', 'result: ok'):
            self.assertIn(section, out)
        self.assertEqual(self.check(None, '--expect-mode', 'play')[0], 1)

    def test_each_cross_field_rule_fails(self):
        def drop_two_frames(report):
            counts = report['frames']['histogram_ms']['counts']
            busiest = counts.index(max(counts))
            counts[busiest] -= 2
            report['frames']['count'] -= 2

        def mutated(change):
            report = copy.deepcopy(self.report)
            change(report)
            return self.check(report)

        cases = {
            'counts add up': (lambda r: r['frames']['histogram_ms']['counts'].__setitem__(0, r['frames']['histogram_ms']['counts'][0] + 1), 'add up'),
            'percentiles ordered': (lambda r: r['frames']['interval_ms'].update(p50=999), 'not ordered'),
            'expected ticks': (lambda r: r['ticks'].update(expected=r['ticks']['expected'] + 5), 'ticks.expected'),
            'phase statistics': (lambda r: r['phases_ms']['tick.total'].update(median_ms=r['phases_ms']['tick.total']['max_ms'] + 1), 'not ordered'),
            'validation share': (lambda r: r.update(world_validation_share=0.9), 'world_validation_share'),
            'series length': (lambda r: r['series']['memory_mb'].pop(), 'differ in length'),
            'background ticks': (lambda r: [e.update(tick=e['tick'] + 3) for e in r['lifecycle'] if e['event'] == 'resumed'], 'between suspend and resume'),
            'checkpoint marks': (lambda r: r['checkpoints'][0].update(tick=601), 'multiples of 600'),
            'frame count vs frames.bin': (drop_two_frames, 'frames.bin has'),
            'unknown field': (lambda r: r.update(surprise=1), 'unknown field'),
            'process start on a native phone': (lambda r: r['clock'].update(run_started_ms_since_process_start=None), 'can always read its process start'),
        }
        for name, (change, expected) in cases.items():
            code, out = mutated(change)
            self.assertEqual(code, 1, name)
            self.assertIn(expected, out, name)

    def test_process_start_may_be_null_only_off_the_native_phone_hosts(self):
        report = copy.deepcopy(self.report)
        report['clock']['run_started_ms_since_process_start'] = None
        for kind, os_name, expected in (('native', 'iOS 27.0 (Simulator)', 1), ('webview', 'Android 16 (API 36)', 0), ('native', 'macOS 27.0', 0)):
            report['host']['kind'], report['device']['os'] = kind, os_name
            self.assertEqual(self.check(report)[0], expected, (kind, os_name))

    def test_incomplete_and_faulted_runs(self):
        report = copy.deepcopy(self.report)
        report['complete'] = False
        self.assertEqual(self.check(report, '--expect-complete')[0], 1)
        (self.dir / 'frames.bin').unlink()
        (self.dir / 'full-report.json').unlink()
        self.assertEqual(self.check(report)[0], 0, 'a run in progress needs neither frames.bin nor the full report')
        report.update(complete=True, error='fault_injected_panic')
        self.assertEqual(self.check(report)[0], 1, 'an error needs a fault event (and a finished run its frames.bin)')
        report['lifecycle'][-1].update(event='fault')
        code, out = self.check(report)
        self.assertEqual(code, 1)
        self.assertIn('frames.bin is missing', out)
        shutil.copy(FIXTURES / 'frames-sample.bin', self.dir / 'frames.bin')
        self.assertEqual(self.check(report, '--expect-mode', 'soak')[0], 0)

    def test_a_refused_request_has_no_frames_bin(self):
        refused = json.loads((FIXTURES / 'report-refused.json').read_text())
        self.assertTrue(refused['complete'] and refused['error'])
        (self.dir / 'frames.bin').unlink()
        (self.dir / 'full-report.json').unlink()
        code, out = self.check(refused, '--expect-mode', 'play')
        self.assertEqual(code, 0, out)
        self.assertIn('frames.bin: absent (refused or failed before the first frame)', out)
        self.assertEqual(self.check(refused, '--expect-complete')[0], 1, 'a refusal is still not a complete run')
        code, out = self.check(self.report)
        self.assertEqual(code, 1, 'a run that finished its frames needs its frames.bin')
        self.assertIn('frames.bin is missing', out)

    def test_frame_intervals_are_start_to_start_with_flag_bits_0_to_3(self):
        original = (self.dir / 'frames.bin').read_bytes()

        def mutated(offset, fmt, change):
            data = bytearray(original)
            value, = struct.unpack_from(fmt, data, offset)
            struct.pack_into(fmt, data, offset, change(value))
            (self.dir / 'frames.bin').write_bytes(bytes(data))
            return self.check()

        # Record 10: the lab's own work shortened its interval by 1.3 ms (the EI-196 defect).
        code, out = mutated(10 * 64 + 8, '<I', lambda value: value - 1300)
        self.assertEqual(code, 1)
        self.assertIn('1 frames.bin intervals are not start-to-start (first: record 10', out)
        code, out = mutated(10 * 64 + 14, '<H', lambda value: value | 16)
        self.assertEqual(code, 1)
        self.assertIn('flag bits above 3', out)
        (self.dir / 'frames.bin').write_bytes(original)
        self.assertEqual(self.check()[0], 0)


if __name__ == '__main__':
    unittest.main()
