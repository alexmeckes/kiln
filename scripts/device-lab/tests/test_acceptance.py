"""Tests of scripts/device-lab/acceptance.py (SPK-1). Run: python3 -m unittest discover -s scripts/device-lab/tests -p 'test_acceptance.py'."""
import contextlib
import copy
import io
import json
from pathlib import Path
import re
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import acceptance as A  # noqa: E402

SCHEMA = json.loads((HERE.parent / 'schemas/device-acceptance-1.json').read_text())
SHA = 'a' * 64


def build(**over):
    value = {'app_id': 'com.engine.mobilefixture', 'version': '0.1.0', 'build': 1, 'host': 'native', 'channel': 'lab',
             'simulation_identity': 'sim-1', 'binary_sha256': SHA, 'export_manifest_sha256': SHA,
             'engine_commit': '4ff6666', 'game_commit': '4ff6666'}
    value.update(over)
    return value


SOAK = {'frame_p95_ms': 15.9, 'stalls_over_100ms': 0, 'share_over_2x_target': 0.002, 'ticks_completed': 36001,
        'ticks_expected': 36000, 'overload_discards': 0, 'memory_peak_mb': 280, 'thermal_max': 'MODERATE'}
# What a non-lab record must add: the metrics a spike (host-viability) record only records.
FULL_SOAK = dict(SOAK, frame_p99_ms=20, ui_changed_p95_ms=1.5, ui_unchanged_p95_ms=0.1, render_cpu_p95_ms=2, host_overhead_p95_ms=0.5,
                 gpu_frame_p95_ms=5, battery_pct_per_10min=3.2)
LIFE = {'crashes': 0, 'faults': 0, 'background_ticks': 0, 'restore_exact': True}
PARITY = [{'name': 'background', 'input_frames': 1767, 'exact_checkpoint': True, 'exact_snapshot': True}]
# The `GLES:` line of the Android 16 emulator (hk_pixel8, Oct 27 run): 243 characters; v1 bounds no device text.
EMULATOR_GPU = ('Google (Google Inc. (Google)), Android Emulator OpenGL ES Translator (ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device '
                '(LLVM 10.0.0) (0x0000C0DE)), SwiftShader driver-5.0.0)), OpenGL ES 3.1 (OpenGL ES 3.1.0 (ANGLE 2.1.1 git hash: fbf66f49c7cc))')


def record(channel='lab', cls='mid_android', device='mid-android-1', soak=None, limitations=None):
    r = A.new_record('Gate 0 spike, W64 soak 1, native winit host', build(channel=channel),
                     {'os': 'macOS 27.0', 'xcode': 'Xcode 27.1', 'adb': 'adb 37.0.1', 'runner': 'macos-device-lab'}, date='2026-10-30',
                     limitations=limitations)
    A.add_device(r, device, cls, 'Pixel 8a', 'Android 16', 'Mali-G715', 8, 16384)
    A.add_case(r, 'DL-PERF-SOAK-10', device, 'passed', 'auto', soak or SOAK, evidence=['frames.json'])
    A.add_case(r, 'DL-LIFE', device, 'passed', 'auto', LIFE)
    A.attach_parity(r, PARITY)
    return A.finish(r)


class Rules(unittest.TestCase):
    def test_default_tables_follow_v1(self):
        self.assertEqual(A.BUDGETS['iphone']['DL-PERF-SOAK-10']['frame_p95_ms'].value, 16.7)
        self.assertEqual(A.BUDGETS['low_android']['DL-PERF-SOAK-10']['frame_p95_ms'].value, 33.3)
        self.assertEqual(A.BUDGETS['floor_android']['DL-PERF-SOAK-10']['frame_p95_ms'].value, 50)
        self.assertEqual(A.BUDGETS['iphone_floor']['DL-PERF-SOAK-10']['memory_peak_mb'].value, 300)
        self.assertEqual(A.BUDGETS['mid_android']['DL-PERF-SOAK-10']['thermal_max'].value, 'SEVERE')
        self.assertEqual(A.BUDGETS['iphone']['DL-LAUNCH']['first_launch_s'].value, 5)

    def test_host_viability_has_exactly_the_three_spike_differences(self):
        self.assertEqual([A.HOST_VIABILITY[c]['DL-HEADLESS']['tick_p95_ms'].value for c in A.CLASSES], [4, 4, 4, 8, 8, 10])
        self.assertEqual([A.BUDGETS[c]['DL-HEADLESS']['tick_p95_ms'].value for c in A.CLASSES], [3.5, 3.5, 3.5, 7, 7, 10])
        self.assertEqual(A.HOST_VIABILITY['iphone']['DL-PERF-SOAK-10']['battery_pct_per_10min'], A.Rule('soft_max', 4))
        self.assertEqual(A.HOST_VIABILITY['iphone']['DL-PERF-SOAK-10']['frame_p99_ms'].kind, 'recorded')
        changed = []
        for cls in A.CLASSES:
            for case, metrics in A.BUDGETS[cls].items():
                for metric, rule in metrics.items():
                    if A.HOST_VIABILITY[cls][case][metric] != rule:
                        changed.append(metric)
        self.assertEqual(sorted(set(changed)), sorted(['tick_p95_ms', 'battery_pct_per_10min'] + sorted(A._RECORDED_IN_SPIKE & {m for c in A.BUDGETS['iphone'].values() for m in c})))


class Validation(unittest.TestCase):
    def check(self, r, *needles):
        errors = A.validate(r)
        for needle in needles:
            self.assertTrue(any(needle in e for e in errors), (needle, errors))
        return errors

    def test_valid_record_passes_and_passed_is_computed(self):
        r = record()
        self.assertEqual(A.validate(r), [])
        self.assertTrue(r['passed'])
        r['passed'] = False
        self.check(r, 'stated False, computed True')

    def test_unknown_fields_and_bounds_are_rejected(self):
        r = record()
        r['extra'] = 1
        r['cases'][0]['extra'] = 1
        self.check(r, 'record.extra: unknown field', 'cases[0].extra: unknown field')
        r = record()
        r['devices'] = [dict(r['devices'][0], id=f'd{i}') for i in range(17)]
        self.check(r, 'at most 16 devices')
        r = record()
        r['cases'][1]['attempts'] = [{'status': 'passed'}] * 17
        self.check(r, 'at most 16 attempts')
        r = record()
        r['cases'] = [dict(r['cases'][0], id=f'DL-X{i}') for i in range(513)]
        self.check(r, 'at most 512 cases')
        r = record()
        r['limitations'] = ['x' * 513]
        self.check(r, 'limitations[0]')

    def test_thresholds_may_only_tighten(self):
        r = record()
        r['cases'][0]['thresholds']['frame_p95_ms'] = 20
        self.check(r, 'thresholds.frame_p95_ms: 20 is looser than the default 16.7')
        r = record()
        r['cases'][0]['thresholds']['frame_p95_ms'] = 12
        r['cases'][0]['metrics']['frame_p95_ms'] = 12.5
        self.check(r, 'metrics.frame_p95_ms: 12.5 exceeds 12')
        r = record()
        r['cases'][0]['thresholds']['thermal_max'] = 'CRITICAL'
        self.check(r, 'looser than the default SEVERE')
        r = record()
        r['cases'][0]['thresholds']['made_up'] = 1
        self.check(r, 'no default for mid_android DL-PERF-SOAK-10')

    def test_spike_set_applies_to_lab_records_and_budgets_to_the_rest(self):
        lab = record()
        lab['cases'] = []
        A.add_case(lab, 'DL-HEADLESS', 'mid-android-1', 'passed', 'auto', {'tick_p95_ms': 3.8})
        self.assertEqual(A.finish(lab)['cases'][0]['thresholds'], {'tick_p95_ms': 4})
        store = record(channel='internal', soak=FULL_SOAK)
        store['cases'] = []
        A.add_case(store, 'DL-HEADLESS', 'mid-android-1', 'failed', 'auto', {'tick_p95_ms': 3.8})
        self.assertEqual(store['cases'][0]['thresholds'], {'tick_p95_ms': 3.5})
        store['cases'][0]['thresholds']['tick_p95_ms'] = 4
        self.check(store, 'looser than the default 3.5')

    def test_passed_case_needs_its_judged_metrics_and_replay_evidence(self):
        r = record()
        del r['cases'][1]['metrics']['restore_exact']
        self.check(r, 'a passed DL-LIFE on mid_android needs it')
        r = record()
        A.add_case(r, 'DL-TOUCH', 'mid-android-1', 'passed', 'auto', {'touch_to_tick_p95_ms': 80})
        r['parity']['reports'] = []
        self.check(r, 'a passed DL-TOUCH needs parity.reports')

    def test_evidence_paths_stay_relative_and_inside_the_run_directory(self):
        for bad in ('/etc/passwd', '../x.json', 'a/../../x', 'a//b', 'C:\\x', 'dir/'):
            r = record()
            r['cases'][0]['evidence'] = [bad]
            self.check(r, 'must be relative' if '\\' not in bad else 'relative path')
        with tempfile.TemporaryDirectory() as run:
            self.assertTrue(any('not a file' in e for e in A.validate(record(), run)))
            (Path(run) / 'frames.json').write_text('{}')
            self.assertEqual(A.validate(record(), run), [])

    def test_blocked_never_passes_and_flakes_need_three_clean_passes(self):
        r = record()
        r['cases'][1].update(status='blocked', attempts=[{'status': 'blocked', 'reason': 'adb disconnect'}])
        r['passed'] = A.compute_passed(r)
        self.assertEqual(A.validate(r), [])
        self.assertFalse(r['passed'])
        flaky = [{'status': 'failed', 'reason': 'adb disconnect'}, {'status': 'passed'}]
        self.assertEqual(A.derived_status(flaky), 'flaky')
        self.assertEqual(A.derived_status(flaky + [{'status': 'passed'}] * 2), 'passed')
        self.assertEqual(A.derived_status([{'status': 'blocked'}, {'status': 'passed'}]), 'passed')
        r = record()
        r['cases'][1]['attempts'] = flaky
        self.check(r, "attempts give 'flaky', not 'passed'")
        r['cases'][1]['status'] = 'flaky'
        r['passed'] = False
        self.assertEqual(A.validate(r), [])

    def test_required_classes_and_every_device_need_a_passing_case(self):
        r = record()
        self.assertTrue(A.compute_passed(r))
        self.assertFalse(A.compute_passed(r, ['iphone']))
        A.add_device(r, 'low-android-1', 'low_android', 'A15', 'Android 15', 'Mali-G57', 4, 4096)
        self.assertFalse(A.compute_passed(r))

    def test_soft_battery_flag_must_be_named(self):
        soak = dict(SOAK, battery_pct_per_10min=4.6)
        with self.assertRaisesRegex(ValueError, 'soft flag DL-PERF-SOAK-10 battery_pct_per_10min'):
            record(soak=soak)
        self.assertEqual(A.validate(record(soak=soak, limitations=['battery_pct_per_10min 4.6 is above the 4% flag'])), [])

    def test_webview_metrics_apply_only_to_webview_hosts(self):
        native = record()
        self.assertNotIn('context_losses', A.applicable_rules(native, 'mid_android', 'DL-PERF-SOAK-10'))
        web = record()
        web['build']['host'] = 'capacitor'
        self.assertIn('context_losses', A.applicable_rules(web, 'mid_android', 'DL-PERF-SOAK-10'))


def schema_errors(value, schema, root=SCHEMA, path='$'):
    """A small evaluator for the JSON Schema keywords device-acceptance-1.json uses (the stdlib has no jsonschema)."""
    if '$ref' in schema:
        target = root
        for part in schema['$ref'][2:].split('/'):
            target = target[part]
        return schema_errors(value, target, root, path)
    errors = []
    kinds = {'object': dict, 'array': list, 'string': str, 'boolean': bool}
    kind = schema.get('type')
    if kind == 'integer' and (isinstance(value, bool) or not isinstance(value, int)):
        return [f'{path}: not an integer']
    if kind == 'number' and (isinstance(value, bool) or not isinstance(value, (int, float))):
        return [f'{path}: not a number']
    if kind in kinds and not isinstance(value, kinds[kind]) or kind in kinds and kind != 'boolean' and isinstance(value, bool):
        return [f'{path}: not {kind}']
    if 'const' in schema and value != schema['const']:
        errors.append(f'{path}: not const')
    if 'enum' in schema and (value not in schema['enum'] or isinstance(value, bool)):
        errors.append(f'{path}: not in enum')
    if 'oneOf' in schema and sum(not schema_errors(value, s, root, path) for s in schema['oneOf']) != 1:
        errors.append(f'{path}: not exactly one alternative')
    if isinstance(value, str):
        if len(value) < schema.get('minLength', 0) or len(value) > schema.get('maxLength', 10 ** 9):
            errors.append(f'{path}: length')
        if 'pattern' in schema and not re.search(schema['pattern'], value):
            errors.append(f'{path}: pattern')
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        if value < schema.get('minimum', -1e18) or value > schema.get('maximum', 1e18) or value <= schema.get('exclusiveMinimum', -1e18):
            errors.append(f'{path}: range')
    if isinstance(value, list):
        if len(value) > schema.get('maxItems', 10 ** 9):
            errors.append(f'{path}: too many items')
        for i, item in enumerate(value):
            errors += schema_errors(item, schema.get('items', {}), root, f'{path}[{i}]')
    if isinstance(value, dict):
        errors += [f'{path}.{k}: missing' for k in schema.get('required', []) if k not in value]
        if len(value) > schema.get('maxProperties', 10 ** 9):
            errors.append(f'{path}: too many properties')
        for key, item in value.items():
            if 'propertyNames' in schema and not re.search(schema['propertyNames']['pattern'], key):
                errors.append(f'{path}.{key}: name')
            if key in schema.get('properties', {}):
                errors += schema_errors(item, schema['properties'][key], root, f'{path}.{key}')
            elif schema.get('additionalProperties') is False:
                errors.append(f'{path}.{key}: unknown field')
            elif isinstance(schema.get('additionalProperties'), dict):
                errors += schema_errors(item, schema['additionalProperties'], root, f'{path}.{key}')
    return errors


class SchemaAgreement(unittest.TestCase):
    """The schema covers structure; the validator adds the semantic rules. They must agree on structure."""

    def mutated(self, edit):
        r = copy.deepcopy(record())
        edit(r)
        return r

    def test_valid_records_satisfy_both(self):
        for r in (record(), record(channel='internal', cls='iphone', device='iphone-1', soak=dict(FULL_SOAK, thermal_max='fair'))):
            self.assertEqual(schema_errors(r, SCHEMA), [])
            self.assertEqual(A.validate(r), [])

    def test_structural_faults_fail_both(self):
        edits = [
            lambda r: r.update(extra=1),
            lambda r: r.pop('parity'),
            lambda r: r['build'].update(binary_sha256='xyz'),
            lambda r: r['build'].update(host='browser'),
            lambda r: r['devices'][0].update(page_size=1000),
            lambda r: r['devices'][0].update(**{'class': 'tablet'}),
            lambda r: r['cases'][0].update(status='maybe'),
            lambda r: r['cases'][0].update(id='soak'),
            lambda r: r['cases'][0]['attempts'].append({'status': 'passed', 'extra': 1}),
            lambda r: r['cases'][0]['evidence'].append('/abs/path'),
            lambda r: r['cases'][0]['evidence'].append('a/../b'),
            lambda r: r['cases'][0]['metrics'].update(Bad_Name=1),
            lambda r: r['cases'][0]['metrics'].update(x=[1]),
            lambda r: r['parity']['reports'].append({'name': 'x', 'input_frames': 5000, 'exact_checkpoint': True, 'exact_snapshot': True}),
            lambda r: r.update(limitations=['x' * 513]),
            lambda r: r.update(date='yesterday'),
            lambda r: r.update(gate_review={'reviewer': 'x'}),
        ]
        for i, edit in enumerate(edits):
            r = self.mutated(edit)
            self.assertTrue(schema_errors(r, SCHEMA), f'schema accepted edit {i}')
            self.assertTrue(A.validate(r), f'validator accepted edit {i}')

    def test_long_device_text_satisfies_both(self):
        self.assertEqual(len(EMULATOR_GPU), 243)
        r = self.mutated(lambda r: r['devices'][0].update(gpu=EMULATOR_GPU, model='m' * 300, os='o' * 300))
        self.assertEqual(schema_errors(r, SCHEMA), [])
        self.assertEqual(A.validate(r), [])
        r = self.mutated(lambda r: r['devices'][0].update(gpu=''))
        self.assertTrue(schema_errors(r, SCHEMA))
        self.assertTrue(A.validate(r))

    def test_semantic_faults_pass_the_schema_but_fail_the_validator(self):
        r = self.mutated(lambda r: r['cases'][0]['thresholds'].update(frame_p95_ms=99))
        self.assertEqual(schema_errors(r, SCHEMA), [])
        self.assertTrue(A.validate(r))
        r = self.mutated(lambda r: r.update(passed=False))
        self.assertEqual(schema_errors(r, SCHEMA), [])
        self.assertTrue(A.validate(r))


def write_check(root, emulator, kind='android', passed=True, touch_span=40, simulator=False, gpu='ARM, Mali-G715', stage='background',
                blocked=None):
    """A check-mobile-player.py style output directory. A failing one stopped at `stage` (blocked: the device, not the app, failed)."""
    root.mkdir(parents=True)
    (root / 'export').mkdir()
    manifest = {'package_kind': 'android_player' if kind == 'android' else 'ios_player', 'app_id': 'com.engine.mobilefixture',
                'platform': 'simulator' if simulator else 'device'}
    (root / 'export/export-manifest.json').write_text(json.dumps(manifest))
    report = {'passed': passed, 'app_id': 'com.engine.mobilefixture', 'device_model': 'Pixel 8a', 'manufacturer': 'Google',
              'android_release': '16', 'sdk': 36, 'page_size': 16384, 'gpu': gpu, 'emulator': emulator,
              'touch_events': 240, 'action_samples': 119, 'trace_frames': 1767 if touch_span > 1 else 70, 'crashes': 0, 'faults': 0,
              'background_advance_ticks': 0, 'restore_exact': True}
    if passed:
        report['stage'] = 'relaunched'
    else:
        report.update(error=f'{stage}: timeout', restore_exact=None, stage=stage)
        if blocked:
            report['blocked'] = blocked
    (root / 'report.json').write_text(json.dumps(report))
    for name in ('initial', 'touched', 'background', 'resumed', 'saved', 'relaunched'):
        (root / f'{name}.json').write_text('{}')
    (root / 'android.png').write_bytes(b'png')
    (root / 'parity.json').write_text(json.dumps({'passed': True, 'reports': PARITY}))


class FromCheck(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)

    def run_main(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = A.main([str(a) for a in argv])
        return code, out.getvalue(), err.getvalue()

    def test_physical_check_becomes_life_and_touch_cases(self):
        write_check(self.root / 'run', emulator=False)
        r = record()
        r['cases'] = []
        r['parity'] = {'passed': False, 'reports': []}
        A.merge_check(r, self.root / 'run', 'mid-android-1')
        A.finish(r, self.root / 'run')
        life, touch = r['cases']
        self.assertEqual((life['id'], life['status'], life['automation']), ('DL-LIFE', 'passed', 'auto'))
        self.assertEqual(life['metrics'], LIFE)
        self.assertEqual(life['thresholds'], {'crashes': 0, 'faults': 0, 'background_ticks': 0, 'restore_exact': True})
        self.assertEqual((touch['id'], touch['status']), ('DL-TOUCH', 'not_run'))
        self.assertEqual(touch['metrics']['trace_frames'], 1767)
        self.assertIn('report.json', life['evidence'])
        self.assertTrue(r['parity']['passed'])
        self.assertFalse(r['passed'])  # latency still has to come from a lab report

    def test_a_v2_template_package_reads_as_android(self):
        write_check(self.root / 'run', emulator=False)
        manifest = self.root / 'run/export/export-manifest.json'
        manifest.write_text(json.dumps({'package_kind': 'android_apk', 'format_version': 2, 'app_id': 'com.engine.mobilefixture'}))
        self.assertEqual(A.read_check(self.root / 'run')[2], 'android')

    def test_a_failed_check_is_recorded_as_failed(self):
        write_check(self.root / 'run', emulator=False, passed=False)
        r = record()
        r['cases'] = []
        A.merge_check(r, self.root / 'run', 'mid-android-1')
        self.assertEqual(A.finish(r)['cases'][0]['status'], 'failed')
        self.assertEqual(r['cases'][0]['attempts'], [{'status': 'failed', 'reason': 'background: timeout'}])

    def test_a_later_check_keeps_the_earlier_attempts(self):
        write_check(self.root / 'first', emulator=False, passed=False)
        write_check(self.root / 'second', emulator=False)
        r = record()
        r['cases'] = []
        A.merge_check(r, self.root / 'first', 'mid-android-1')
        A.merge_check(r, self.root / 'second', 'mid-android-1')
        life, touch = A.finish(r)['cases']
        self.assertEqual((life['id'], life['status']), ('DL-LIFE', 'flaky'))
        self.assertEqual([a['status'] for a in life['attempts']], ['failed', 'passed'])
        self.assertEqual(life['attempts'][0]['reason'], 'background: timeout')
        self.assertEqual(life['metrics'], LIFE)  # the newest run's metrics
        # The first run failed at 'background', after the touch step: it says nothing about DL-TOUCH, so the second run opens that case.
        self.assertEqual((touch['status'], [a['status'] for a in touch['attempts']]), ('not_run', ['not_run']))
        self.assertFalse(r['passed'])

    def test_a_failure_at_or_before_the_touch_step_fails_dl_touch_and_a_later_one_does_not(self):
        for stage, touch_cases in (('preflight', 1), ('install', 1), ('initial', 1), ('touched', 1),
                                   ('background', 0), ('resumed', 0), ('saved', 0), ('relaunched', 0)):
            with self.subTest(stage=stage):
                write_check(self.root / stage, emulator=False, passed=False, stage=stage)
                r = record()
                r['cases'] = []
                A.merge_check(r, self.root / stage, 'mid-android-1')
                self.assertEqual([(c['id'], c['status']) for c in r['cases']],
                                 [('DL-LIFE', 'failed')] + [('DL-TOUCH', 'failed')] * touch_cases)

    def test_a_device_that_failed_is_blocked_not_failed_and_a_later_pass_still_reads_passed(self):
        # A locked phone and a lost adb connection judged nothing (v1: a forced adb disconnect is recorded as blocked).
        for kind, stage in (('developer action', 'preflight'), ('adb connection lost', 'touched'), ('devicectl connection lost', 'install')):
            with self.subTest(kind=kind):
                blocked_dir, clean_dir = self.root / kind.replace(' ', '-'), self.root / ('clean-' + kind.replace(' ', '-'))
                write_check(blocked_dir, emulator=False, passed=False, stage=stage, blocked=kind)
                write_check(clean_dir, emulator=False)
                r = record()
                r['cases'] = []
                A.merge_check(r, blocked_dir, 'mid-android-1')
                self.assertEqual([(c['id'], c['status']) for c in r['cases']], [('DL-LIFE', 'blocked')])  # no DL-TOUCH attempt
                self.assertEqual(r['cases'][0]['attempts'], [{'status': 'blocked', 'reason': f'{stage}: timeout'}])
                self.assertEqual(A.finish(r)['passed'], False)  # blocked never passes
                A.merge_check(r, clean_dir, 'mid-android-1')
                life, touch = A.finish(r)['cases']
                self.assertEqual((life['status'], [a['status'] for a in life['attempts']]), ('passed', ['blocked', 'passed']))
                self.assertEqual((touch['status'], [a['status'] for a in touch['attempts']]), ('not_run', ['not_run']))

    def test_emulator_and_simulator_output_is_refused(self):
        write_check(self.root / 'emu', emulator=True)
        write_check(self.root / 'sim', emulator=False, kind='ios', simulator=True)
        for name in ('emu', 'sim'):
            with self.assertRaisesRegex(ValueError, 'never become acceptance records'):
                A.merge_check(record(), self.root / name, 'mid-android-1')
            code, _, err = self.run_main('from-check', self.root / name, '--record', self.root / 'nonexistent.json', '--device', 'x')
            self.assertEqual(code, 1)

    def test_dry_run_shows_the_cases_validates_and_writes_nothing(self):
        write_check(self.root / 'emu', emulator=True, gpu=EMULATOR_GPU)
        before = sorted(p.name for p in (self.root / 'emu').iterdir())
        code, out, err = self.run_main('from-check', self.root / 'emu', '--dry-run')
        self.assertEqual(code, 0, err)
        shown = json.loads(out)
        self.assertEqual([c['id'] for c in shown['would_write']['cases']], ['DL-LIFE', 'DL-TOUCH'])
        self.assertEqual(shown['simulated'], 'emulator: true')
        self.assertIn('--record would refuse', err)
        self.assertEqual(sorted(p.name for p in (self.root / 'emu').iterdir()), before)

    def cli_record(self, passed=True, stage='background'):
        """Steps that create a record from a physical check `run`, add its device and merge the check, plus the record path."""
        write_check(self.root / 'run', emulator=False, passed=passed, stage=stage)
        manifest = json.loads((self.root / 'run/export/export-manifest.json').read_text())
        manifest['build'] = {'simulation_identity': 'sim-1', 'sha256': SHA}
        (self.root / 'run/export/export-manifest.json').write_text(json.dumps(manifest))
        (self.root / 'run/export/resources').mkdir()
        (self.root / 'run/export/resources/desktop.json').write_text('{"app_version": "0.1.0"}')
        path = self.root / 'record.json'
        return path, [
            ['new', '--out', path, '--scope', 'SPK-1 test', '--export', self.root / 'run/export', '--lab-os', 'macOS', '--lab-xcode', 'x', '--lab-adb', 'a',
             '--engine-commit', '4ff6666'],
            ['add-device', path, '--id', 'mid-android-1', '--class', 'mid_android', '--ram-gb', '8', '--from-check', self.root / 'run'],
            ['from-check', self.root / 'run', '--record', path, '--device', 'mid-android-1'],
        ]

    def test_command_line_builds_a_record(self):
        path, steps = self.cli_record()
        steps += [
            ['add-case', path, '--id', 'DL-TOUCH', '--device', 'mid-android-1', '--status', 'passed', '--metric', 'touch_to_tick_p95_ms=82.5',
             '--replace', '--run-dir', self.root / 'run'],
            ['validate', path],
        ]
        for step in steps:
            code, out, err = self.run_main(*step)
            self.assertEqual(code, 0, (step[0], out, err))
        saved = json.loads(path.read_text())
        self.assertEqual(saved['devices'][0]['gpu'], 'ARM, Mali-G715')
        self.assertEqual([(c['id'], c['status']) for c in saved['cases']], [('DL-LIFE', 'passed'), ('DL-TOUCH', 'passed')])
        self.assertEqual([a['status'] for a in saved['cases'][1]['attempts']], ['not_run', 'passed'])
        self.assertTrue(saved['passed'])
        code, _, err = self.run_main('new', '--out', path, '--scope', 'again', '--export', self.root / 'run/export', '--engine-commit', '4ff6666')
        self.assertEqual(code, 1)
        self.assertIn('never overwritten', err)


    def test_replacing_a_failed_case_keeps_its_attempts_and_reads_flaky(self):
        path, steps = self.cli_record(passed=False, stage='touched')
        steps.append(['add-case', path, '--id', 'DL-TOUCH', '--device', 'mid-android-1', '--status', 'passed', '--metric',
                      'touch_to_tick_p95_ms=82.5', '--replace'])
        for step in steps:
            code, out, err = self.run_main(*step)
            self.assertEqual(code, 0, (step[0], out, err))
        touch = json.loads(path.read_text())['cases'][1]
        self.assertEqual(touch['id'], 'DL-TOUCH')
        self.assertEqual(touch['status'], 'flaky')
        self.assertEqual(touch['attempts'], [{'status': 'failed', 'reason': 'touched: timeout'}, {'status': 'passed'}])
        self.assertIn('flaky after 2 attempt(s)', out)


if __name__ == '__main__':
    unittest.main()
