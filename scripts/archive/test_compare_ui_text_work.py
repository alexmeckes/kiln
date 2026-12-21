"""Allocation gate negative controls; no builds or retained artifacts."""
import copy
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location(
    'compare_ui_text_work', Path(__file__).with_name('compare-ui-text-work.py'))
compare = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compare)


class AllocationGateTests(unittest.TestCase):
    def setUp(self):
        self.before = {stage: {'allocation_calls': 10, 'requested_bytes': 100}
                       for stage in ('validation', 'layout', 'tick')}
        self.after = copy.deepcopy(self.before)
        self.after['layout'] = {'allocation_calls': 9, 'requested_bytes': 90}

    def test_selected_stage_can_improve_with_other_work_unchanged(self):
        compare.check_allocations(self.before, self.after, ['layout'])

    def test_selected_stage_must_improve_both_metrics(self):
        for metric in ('allocation_calls', 'requested_bytes'):
            with self.subTest(metric=metric):
                candidate = copy.deepcopy(self.after)
                candidate['layout'][metric] = self.before['layout'][metric]
                with self.assertRaisesRegex(AssertionError, 'did not improve'):
                    compare.check_allocations(self.before, candidate, ['layout'])

    def test_unselected_stage_cannot_regress(self):
        for stage in ('validation', 'tick'):
            for metric in ('allocation_calls', 'requested_bytes'):
                with self.subTest(stage=stage, metric=metric):
                    candidate = copy.deepcopy(self.after)
                    candidate[stage][metric] += 1
                    with self.assertRaisesRegex(AssertionError, 'regressed'):
                        compare.check_allocations(self.before, candidate, ['layout'])

    def test_all_stage_gate_remains_strict(self):
        with self.assertRaisesRegex(AssertionError, 'did not improve'):
            compare.check_allocations(self.before, self.after, self.before.keys())


if __name__ == '__main__':
    unittest.main()
