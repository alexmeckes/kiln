#!/usr/bin/env python3
"""Negative controls for staging benchmark evidence; no builds or devices."""
import copy
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location(
    "staging", Path(__file__).with_name("check-atomic-staging.py"))
staging = importlib.util.module_from_spec(spec)
spec.loader.exec_module(staging)


def fixture():
    report = dict(passed=True, format=1, entity_counts=[32, 256, 1024, 4096],
                  edit_counts=[1, 8, 32], trials_per_cell=3, samples_per_trial=2,
                  warmup_pairs_per_cell=2, trials=[])
    for count in report["entity_counts"]:
        for edits in report["edit_counts"]:
            for trial in range(3):
                samples = []
                for index in range(2):
                    sample = dict(checkpoint_sha256="a" * 64,
                                  pending_save_continuation_verified=(trial, index) == (0, 0))
                    for stage in staging.STAGES:
                        sample[stage] = dict.fromkeys(staging.COUNTERS, 0)
                        sample[stage]["phases"] = {
                            phase: dict.fromkeys((*staging.COUNTERS, "calls"), 0)
                            for phase in staging.PHASES}
                    samples.append(dict(round=index, complete_checkpoint_equal=True,
                        first_arm="typed_component" if (trial + index) % 2 else "whole_entity",
                        whole_entity=copy.deepcopy(sample), typed_component=copy.deepcopy(sample)))
                report["trials"].append(dict(entities=count, edited_entities=edits,
                                            trial=trial, samples=samples))
    return report


class EvidenceTests(unittest.TestCase):
    def test_trial_aggregation_uses_median_of_means(self):
        trials = []
        for values in ((0, 100), (6, 6), (8, 8)):
            trials.append({"samples": [
                {"typed_component": {"admission": {"elapsed_ns": value}}}
                for value in values
            ]})
        self.assertEqual(staging.trial_metric(
            trials, "typed_component", "admission", "elapsed_ns"), 8)

    def test_missing_fields_and_phase_errors_identify_the_problem(self):
        report = fixture()
        del report["trials"][0]["samples"][0]["first_arm"]
        with self.assertRaisesRegex(ValueError, "Missing benchmark field: first_arm"):
            staging.validate(report)
        report = fixture()
        report["trials"][0]["samples"][0]["typed_component"]["admission"]["phases"][
            "model_validation"]["elapsed_ns"] = -1
        with self.assertRaisesRegex(
                ValueError, r"entities=32.*typed_component.admission.model_validation.elapsed_ns"):
            staging.validate(report)

    def test_complete_matrix_passes(self):
        self.assertEqual(len(staging.validate(fixture())), 72)

    def test_missing_duplicate_or_mismatched_samples_fail(self):
        for mutation in (lambda r: r["trials"].pop(),
                         lambda r: r["trials"].append(copy.deepcopy(r["trials"][0])),
                         lambda r: r["trials"][0]["samples"][0]["typed_component"].update(
                             checkpoint_sha256="b" * 64)):
            report = fixture()
            mutation(report)
            with self.assertRaises(ValueError):
                staging.validate(report)

    def test_corrupt_attribution_configuration_or_oracle_fails(self):
        for case in ("phases", "warmup", "order", "hash", "negative", "nan", "restore"):
            with self.subTest(case=case):
                report = fixture()
                pair = report["trials"][0]["samples"][0]
                sample = pair["typed_component"]
                if case == "phases":
                    sample["admission"]["phases"] = {}
                elif case == "warmup":
                    report["warmup_pairs_per_cell"] = 0
                elif case == "order":
                    pair["first_arm"] = "invalid"
                elif case == "hash":
                    sample["checkpoint_sha256"] = pair["whole_entity"]["checkpoint_sha256"] = "z" * 64
                elif case == "restore":
                    sample["pending_save_continuation_verified"] = False
                else:
                    sample["admission"]["phases"]["model_validation"]["elapsed_ns"] = (
                        -1 if case == "negative" else float("nan"))
                with self.assertRaises(ValueError):
                    staging.validate(report)


if __name__ == "__main__":
    unittest.main()
