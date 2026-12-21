#!/usr/bin/env python3
"""Pure regression checks for campaign summaries; no browser or measured files needed."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SUMMARY_SCRIPT = Path(__file__).resolve().parents[1] / "dev" / "performance-campaign-summary.py"
SPEC = importlib.util.spec_from_file_location("campaign_summary", SUMMARY_SCRIPT)
summary = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(summary)


def recorded_clock():
    return {
        "delta": {
            "wall_accepted_seconds": 1,
            "simulated_ticks": 60,
            "consumed_seconds": 1,
            "clamp_discarded_seconds": 0,
            "overload_discarded_seconds": 0,
            "reset_discarded_seconds": 0,
        },
        "observed_ticks": 60,
        "independent_expected_ticks": 57,
        "global_boundary_proxy_error_ticks": 3,
        "global_boundary_proxy_scope": "Diagnostic: whole-frame boundary exclusions.",
        "independent_segments": [
            {
                "elapsed_ms": 1000,
                "start_ticks": 10,
                "end_ticks": 70,
                "observed_ticks": 60,
                "expected_ticks": 60,
                "error_ticks": 0,
                "passed": True,
            }
        ],
        "conservation": {
            name: {
                "residual_seconds": 0,
                "reported_residual_seconds": 0,
                "passed": True,
            }
            for name in ("start", "end")
        },
    }


def recorded_resource(at_ms=0, completed_ticks=0, wasm_bytes=65536):
    return {
        "at_ms": at_ms,
        "completed_ticks": completed_ticks,
        "session": {"active_scene": "hub"},
        "renderer": {
            "cached_meshes": 1,
            "cached_textures": 0,
            "mesh_resident_bytes": 40,
            "texture_resident_bytes": 0,
            "scene_color_bytes": 80,
        },
        "wasm_linear_memory_bytes": wasm_bytes,
        "devices": {"voices": 0},
    }


def recorded_run():
    return {
        "name": "webgpu-ordinary-1",
        "passed": True,
        "active_budget_passed": True,
        "clock": recorded_clock(),
        "timing": {"active": {"count": 2, "p95": 10}},
        "observation": {
            "done": True,
            "frames": [
                {
                    "now_ms": 10,
                    "interval_ms": 10,
                    "active": True,
                    "measured": True,
                    "completed_ticks": 0,
                },
                {
                    "now_ms": 1010,
                    "interval_ms": 1000,
                    "active": True,
                    "measured": True,
                    "completed_ticks": 60,
                },
            ],
            "resources": [recorded_resource()],
            "operations": [],
        },
    }


class SummaryTests(unittest.TestCase):
    def test_recorded_gate_and_boundary_scope_are_preserved(self):
        run = recorded_run()
        # Coverage describes available evidence, even when a recorded gate fails.
        run["active_budget_passed"] = False
        report = {
            "runs": [run],
            "passed": True,
            "performance_gate_passed": False,
            "performance_gate_scope": "Recorded workload, pacing, clock and memory scope.",
        }
        result = summary.summarize_report(report)
        self.assertIs(result["performance_gate_passed"], False)
        self.assertEqual(result["performance_gate_scope"], report["performance_gate_scope"])
        self.assertEqual(result["measurement_accounting"]["complete_ledger_and_segments"], 1)
        proxy = result["runs"][0]["progress_proxy"]
        self.assertEqual(proxy["kind"], "recorded_global_boundary_proxy")
        self.assertEqual(proxy["difference"], 3)
        self.assertEqual(proxy["scope"], run["clock"]["global_boundary_proxy_scope"])
        self.assertNotIn("unmeasured", json.dumps(proxy))
        self.assertIn("Diagnostic only", proxy["acceptance_use"])
        self.assertEqual(result["runs"][0]["clock"], run["clock"])

    def test_legacy_proxy_has_corresponding_elapsed_and_tick_endpoints(self):
        run = recorded_run()
        del run["clock"]
        result = summary.summarize_report({"runs": [run]})
        proxy = result["runs"][0]["progress_proxy"]
        self.assertEqual(proxy["kind"], "adjacent_active_frame_proxy")
        self.assertEqual(proxy["observed_ticks"], 60)
        self.assertEqual(proxy["expected_ticks"], 60)
        self.assertEqual(proxy["clock_coverage"], "unavailable")
        self.assertIn("Reset loss cannot be certified", proxy["acceptance_use"])
        self.assertIn("active pacing/clock checks only", result["performance_gate_scope"])

    def test_partial_ledgers_and_segments_do_not_claim_complete_coverage(self):
        variants = []
        missing_delta = recorded_clock()
        del missing_delta["delta"]["reset_discarded_seconds"]
        variants.append(missing_delta)
        nonfinite_endpoint = recorded_clock()
        nonfinite_endpoint["conservation"]["end"]["residual_seconds"] = float("nan")
        variants.append(nonfinite_endpoint)
        missing_segment = recorded_clock()
        missing_segment["independent_segments"] = [{}]
        variants.append(missing_segment)
        no_segments = recorded_clock()
        no_segments["independent_segments"] = []
        variants.append(no_segments)
        for clock in variants:
            with self.subTest(clock=clock):
                self.assertEqual(summary.clock_coverage({"clock": clock}), "partial")

    def test_empty_report_and_missing_resources_are_unknown(self):
        empty = summary.summarize_report({"runs": []})
        self.assertEqual(empty["measurement_accounting"], {
            "runs": 0,
            "complete_ledger_and_segments": 0,
            "partial": 0,
            "unavailable": 0,
        })
        run = recorded_run()
        run["observation"]["resources"] = []
        result = summary.summarize(run)["resource_observations"]
        self.assertEqual(result["samples"], 0)
        self.assertTrue(all(value is None for value in result["peaks"].values()))
        run["observation"]["resources"] = [None]
        result = summary.summarize(run)["resource_observations"]
        self.assertEqual(result["samples"], 1)
        self.assertTrue(all(value == 1 for value in result["missing_or_invalid_samples"].values()))

    def test_missing_or_invalid_memory_counters_never_become_zero(self):
        for value in (None, 0, -1, float("nan"), float("inf"), True, "65536"):
            with self.subTest(value=value):
                result = summary.resource_peaks([
                    recorded_resource(wasm_bytes=65536),
                    recorded_resource(wasm_bytes=value),
                ])
                self.assertIsNone(result["peaks"]["wasm_bytes"])
                self.assertEqual(result["missing_or_invalid_samples"]["wasm_bytes"], 1)
                self.assertEqual(result["peaks"]["texture_resident_bytes"], 0)
        resource = recorded_resource()
        del resource["renderer"]
        result = summary.resource_peaks([resource])
        self.assertIsNone(result["peaks"]["mesh_resident_bytes"])
        self.assertEqual(result["peaks"]["wasm_bytes"], 65536)

    def test_retention_groups_by_observed_restart_not_tick_quotient(self):
        resources = [
            recorded_resource(at_ms=100, completed_ticks=1814, wasm_bytes=65536),
            recorded_resource(at_ms=200, completed_ticks=1820, wasm_bytes=131072),
            recorded_resource(at_ms=300, completed_ticks=2, wasm_bytes=196608),
            recorded_resource(at_ms=None, completed_ticks=99, wasm_bytes=262144),
        ]
        operations = [
            {"kind": "campaign_restart", "start_ms": 150, "end_ms": 200},
            {"kind": "campaign_restart", "start_ms": 350, "end_ms": None},
        ]
        retention = summary.resource_retention(resources, operations)
        self.assertEqual(retention["observed_completed_restarts"], 1)
        self.assertEqual(retention["scenes"]["hub"]["0"]["wasm_bytes"], {
            "min": 65536, "max": 65536,
        })
        self.assertEqual(retention["scenes"]["hub"]["1"]["wasm_bytes"], {
            "min": 131072, "max": 196608,
        })
        self.assertEqual(retention["scenes"]["hub"]["unknown"]["wasm_bytes"]["max"], 262144)

    def test_unfinished_operations_have_no_invented_duration(self):
        run = recorded_run()
        run["observation"]["done"] = False
        run["observation"]["operations"] = [
            {"kind": "save_restore", "start_ms": 100, "end_ms": None},
            {"kind": "campaign_restart", "start_ms": 2000},
        ]
        result = summary.summarize(run)
        self.assertEqual(result["inclusive_stalls"][0]["operations_overlapping"], ["save_restore"])
        self.assertEqual(result["operation_wall_ms"][0], {
            "kind": "save_restore", "complete": False, "ms": None,
        })

    def test_absent_restart_history_is_not_an_observed_zero(self):
        run = recorded_run()
        present = summary.summarize(run)["retention"]
        self.assertEqual(present["restart_history"], "no_completed_restarts_observed")
        self.assertIn("0", present["scenes"]["hub"])
        del run["observation"]["operations"]
        absent = summary.summarize(run)["retention"]
        self.assertEqual(absent["restart_history"], "unavailable")
        self.assertIn("unknown", absent["scenes"]["hub"])
        self.assertNotIn("0", absent["scenes"]["hub"])

    def test_failed_complete_and_interrupted_runs_remain_distinct(self):
        failed = recorded_run()
        failed.update(name="failed", passed=False, error="observed transport failure")
        interrupted = {"name": "interrupted", "passed": False, "observation": None}
        report = summary.summarize_report({"runs": [failed, interrupted]})
        self.assertEqual([run["name"] for run in report["unsuccessful_runs"]], ["failed", "interrupted"])
        self.assertEqual([run["name"] for run in report["incomplete_runs"]], ["interrupted"])
        self.assertEqual(report["runs"][0]["valid_workload"], False)

    def test_completed_attempts_do_not_invent_cohort_completion(self):
        result = summary.summarize_report({
            "started_at": "2026-10-06T20:35:35Z",
            "scope": "Observed desktop conditions.",
            "delivery_observer_scope": "Startup world reader only.",
            "runs": [recorded_run()],
        })
        self.assertIsNone(result["report_completed_at"])
        self.assertIsNone(result["workload_valid"])
        self.assertEqual(result["incomplete_runs"], [])
        self.assertEqual(result["measurement_scope"], "Observed desktop conditions.")
        self.assertEqual(result["delivery_observer_scope"], "Startup world reader only.")

    def test_summarizing_does_not_mutate_input(self):
        report = {"runs": [recorded_run()]}
        original = copy.deepcopy(report)
        summary.summarize_report(report)
        self.assertEqual(report, original)

    def test_cli_preserves_input_and_refuses_existing_output(self):
        with tempfile.TemporaryDirectory(prefix="campaign-summary-check-") as temporary:
            source = Path(temporary) / "report.json"
            output = Path(temporary) / "summary.json"
            original = json.dumps({"runs": [recorded_run()]}).encode()
            source.write_bytes(original)
            command = [sys.executable, str(SUMMARY_SCRIPT), str(source), "--output", str(output)]
            first = subprocess.run(command, capture_output=True, text=True, check=True)
            first_output = output.read_bytes()
            result = json.loads(first_output)
            self.assertEqual(result["report_sha256"], hashlib.sha256(original).hexdigest())
            self.assertEqual(result["format"], "engine-campaign-summary-v3")
            self.assertEqual(json.loads(first.stdout)["output"], str(output))
            second = subprocess.run(command, capture_output=True, text=True)
            self.assertNotEqual(second.returncode, 0)
            self.assertIn("FileExistsError", second.stderr)
            self.assertEqual(source.read_bytes(), original)
            self.assertEqual(output.read_bytes(), first_output)


if __name__ == "__main__":
    unittest.main(verbosity=2)
