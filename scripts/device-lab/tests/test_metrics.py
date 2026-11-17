"""Tests of the acceptance metrics (SPK-3): report fields to spikes.md section 4 metric names, the host-viability
thresholds and their judgment.

Run: python3 -m unittest discover -s scripts/device-lab/tests -p 'test_metrics.py'
"""
import copy
import json
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import acceptance  # noqa: E402
import metrics  # noqa: E402

FIXTURES = HERE / 'fixtures'


def sample(**changes):
    report = json.loads((FIXTURES / 'report-sample.json').read_text())
    for dotted, value in changes.items():
        target = report
        *parents, leaf = dotted.split('__')
        for key in parents:
            target = target[key]
        target[leaf] = value
    return report


class SoakMetrics(unittest.TestCase):
    def test_names_and_values(self):
        report = sample()
        got = metrics.case_metrics('DL-PERF-SOAK-10', report, {})
        self.assertEqual(got['frame_p95_ms'], report['frames']['interval_ms']['p95'])
        self.assertEqual(got['stalls_over_100ms'], report['frames']['stalls_over_100ms'])
        self.assertEqual(got['ticks_completed'], 717)
        self.assertEqual(got['ticks_expected'], 717)
        self.assertEqual(got['overload_discards'], 0)
        self.assertEqual(got['memory_peak_mb'], max(m for m in report['series']['memory_mb'] if m is not None))
        self.assertEqual(got['thermal_max'], 'NONE')
        self.assertNotIn('battery_pct_per_10min', got)
        # every name is one the acceptance table knows for the case
        known = set(acceptance.HOST_VIABILITY['mid_android']['DL-PERF-SOAK-10']) | {'ticks_expected'}
        self.assertLessEqual(set(got), known)

    def test_thermal_uses_the_acceptance_vocabulary_and_the_hottest_state(self):
        android = sample(series__thermal=['none', 'moderate', 'light'])
        self.assertEqual(metrics.thermal_max(android), 'MODERATE')
        ios = sample(device__os='iOS 27.0', device__thermal_api='nsprocessinfo', series__thermal=['nominal', 'fair', 'nominal'])
        self.assertEqual(metrics.thermal_max(ios), 'fair')
        none = sample(device__thermal_api='none', series__thermal=[])
        self.assertEqual(metrics.thermal_max(none, [0, 3, 1]), 'SEVERE')
        self.assertIsNone(metrics.thermal_max(none, None))
        self.assertIsNone(metrics.thermal_max(none, [99]))

    def test_battery_is_levels_dropped_per_ten_minutes(self):
        samples = [{'t_s': 0, 'level': 80}, {'t_s': 300, 'level': 79}, {'t_s': 600, 'level': 78}]
        self.assertEqual(metrics.battery_pct_per_10min(samples), 2.0)
        self.assertEqual(metrics.case_metrics('DL-PERF-SOAK-10', sample(), {'battery': samples})['battery_pct_per_10min'], 2.0)
        self.assertIsNone(metrics.battery_pct_per_10min(samples[:1]))
        self.assertIsNone(metrics.battery_pct_per_10min([{'t_s': 5, 'level': 9}, {'t_s': 5, 'level': 8}]))
        self.assertIsNone(metrics.battery_pct_per_10min(None))


class LaunchMetrics(unittest.TestCase):
    def launch(self, ms, start=400.0):
        report = sample(clock__run_started_ms_since_process_start=start)
        report['lifecycle'] = [e for e in report['lifecycle'] if e['event'] != 'interactive'] + [{'event': 'interactive', 't_ms': ms, 'tick': 0}]
        return report

    def test_cold_start_is_the_median_of_five_from_process_start(self):
        first = self.launch(2600.0)
        five = [self.launch(ms) for ms in (1000.0, 1200.0, 900.0, 1500.0, 1100.0)]
        got = metrics.case_metrics('DL-LAUNCH', first, {'launch_reports': five})
        self.assertEqual(got, {'first_launch_s': 3.0, 'cold_start_s': 1.5})

    def test_unknown_process_start_leaves_the_metric_out(self):
        report = sample(clock__run_started_ms_since_process_start=None)
        self.assertEqual(metrics.case_metrics('DL-LAUNCH', report, {'launch_reports': [report]}), {})


class HeadlessLifeTouchMetrics(unittest.TestCase):
    def test_headless(self):
        stats = {'count': 1800, 'total_ms': 900.0, 'min_ms': 0.1, 'median_ms': 0.5, 'p95_ms': 0.9, 'max_ms': 3.0}
        report = sample(mode='headless_profile', headless={'ticks': 600, 'runs': 3, 'statistics': {'tick.total': stats}, 'state_hashes': ['a'], 'passed': True},
                        world_validation_share=0.21)
        self.assertEqual(metrics.case_metrics('DL-HEADLESS', report, {}), {'tick_p95_ms': 0.9, 'world_validation_share': 0.21})
        self.assertEqual(metrics.case_metrics('DL-HEADLESS', sample(), {}), {}, 'no headless object: nothing to report')

    def test_life_counts_background_ticks_and_faults(self):
        report = sample()
        got = metrics.case_metrics('DL-LIFE', report, {'crashes': 0, 'restore_exact': True})
        self.assertEqual(got, {'faults': 0, 'background_ticks': 0, 'crashes': 0, 'restore_exact': True})
        bad = copy.deepcopy(report)
        bad['lifecycle'] += [{'event': 'suspended', 't_ms': 20000.0, 'tick': 100}, {'event': 'resumed', 't_ms': 21000.0, 'tick': 160},
                             {'event': 'fault', 't_ms': 22000.0, 'tick': 160}]
        got = metrics.case_metrics('DL-LIFE', bad, {'crashes': 1})
        self.assertEqual((got['faults'], got['background_ticks'], got['crashes']), (1, 60, 1))
        self.assertNotIn('restore_exact', got)

    def test_touch(self):
        self.assertEqual(metrics.case_metrics('DL-TOUCH', sample(), {}), {'touch_to_tick_p95_ms': 3.05})

    def test_store_and_overlay(self):
        self.assertEqual(metrics.case_metrics('DL-STORE', sample(), {'reached_gameplay': True}), {'reached_gameplay': True})
        self.assertEqual(metrics.case_metrics('DL-OVERLAY', sample(), {'crashes': 0}),
                         {'crashes': 0, 'renders_after_dismiss': True, 'rewards_per_show': 1})

    def test_an_unknown_case_is_refused(self):
        with self.assertRaises(ValueError):
            metrics.case_metrics('DL-SIZE', sample(), {})


class Thresholds(unittest.TestCase):
    def test_they_are_the_host_viability_defaults(self):
        mid = metrics.thresholds_for('mid_android', 'DL-HEADLESS')
        self.assertEqual(mid, {'tick_p95_ms': 4})
        self.assertEqual(metrics.thresholds_for('low_android', 'DL-HEADLESS'), {'tick_p95_ms': 8})
        self.assertEqual(metrics.thresholds_for('iphone', 'DL-HEADLESS'), {'tick_p95_ms': 4})
        soak = metrics.thresholds_for('mid_android', 'DL-PERF-SOAK-10')
        self.assertEqual(soak['battery_pct_per_10min'], 4, 'a soft flag stays in the table')
        self.assertNotIn('frame_p99_ms', soak, 'recorded, not judged in a spike')
        self.assertNotIn('context_losses', soak, 'WebView hosts only')
        self.assertEqual(soak['thermal_max'], 'SEVERE')
        self.assertEqual(metrics.thresholds_for('iphone', 'DL-PERF-SOAK-10')['thermal_max'], 'serious')
        self.assertEqual(metrics.thresholds_for('iphone', 'DL-LAUNCH'), {'cold_start_s': 3, 'first_launch_s': 5})
        self.assertIn('context_losses', metrics.thresholds_for('iphone', 'DL-PERF-SOAK-10', host='webview'))
        with self.assertRaises(ValueError):
            metrics.thresholds_for('tablet', 'DL-LAUNCH')

    def test_they_agree_with_what_add_case_defaults_to(self):
        record = acceptance.new_record('s', {'host': 'native', 'channel': 'lab'}, {})
        acceptance.add_device(record, 'd1', 'mid_android', 'm', 'Android 16', 'g', 8, 4096)
        case = acceptance.add_case(record, 'DL-PERF-SOAK-10', 'd1', 'passed', 'auto',
                                   {'frame_p95_ms': 16, 'thermal_max': 'NONE', 'battery_pct_per_10min': 1, 'frame_p99_ms': 30})
        self.assertEqual(case['thresholds'], {k: v for k, v in metrics.thresholds_for('mid_android', 'DL-PERF-SOAK-10').items() if k in case['metrics']})

    def test_evaluate_judges_each_threshold(self):
        t = metrics.thresholds_for('mid_android', 'DL-HEADLESS')
        self.assertEqual(metrics.evaluate('DL-HEADLESS', {'tick_p95_ms': 3.9}, t), 'passed')
        self.assertEqual(metrics.evaluate('DL-HEADLESS', {'tick_p95_ms': 4.1}, t), 'failed')
        self.assertEqual(metrics.evaluate('DL-HEADLESS', {}, t), 'failed', 'a judged metric without a value cannot pass')
        low = metrics.thresholds_for('low_android', 'DL-HEADLESS')
        self.assertEqual(metrics.evaluate('DL-HEADLESS', {'tick_p95_ms': 7}, low), 'passed')

    def test_evaluate_covers_within_below_true_and_soft_limits(self):
        t = metrics.thresholds_for('mid_android', 'DL-PERF-SOAK-10')
        good = {'frame_p95_ms': 16.0, 'stalls_over_100ms': 0, 'share_over_2x_target': 0.0, 'ticks_completed': 7000, 'ticks_expected': 7001,
                'overload_discards': 0, 'memory_peak_mb': 200, 'thermal_max': 'MODERATE', 'battery_pct_per_10min': 9}
        self.assertEqual(metrics.problems('DL-PERF-SOAK-10', good, t), [], 'battery above 4 is flagged, never failed')
        self.assertEqual(metrics.evaluate('DL-PERF-SOAK-10', dict(good, ticks_completed=6990), t), 'failed')
        self.assertEqual(metrics.evaluate('DL-PERF-SOAK-10', dict(good, thermal_max='SEVERE'), t), 'failed')
        self.assertEqual(metrics.evaluate('DL-PERF-SOAK-10', dict(good, frame_p95_ms=16.8), t), 'failed')
        life = metrics.thresholds_for('iphone', 'DL-LIFE')
        self.assertEqual(metrics.evaluate('DL-LIFE', {'crashes': 0, 'faults': 0, 'background_ticks': 0, 'restore_exact': True}, life), 'passed')
        self.assertEqual(metrics.evaluate('DL-LIFE', {'crashes': 0, 'faults': 0, 'background_ticks': 0, 'restore_exact': False}, life), 'failed')
        ios = metrics.thresholds_for('iphone', 'DL-PERF-SOAK-10')
        self.assertTrue(any(p.startswith('thermal_max') for p in metrics.problems('DL-PERF-SOAK-10', dict(good, thermal_max='serious'), ios)))


if __name__ == '__main__':
    unittest.main()
