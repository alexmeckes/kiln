#!/usr/bin/env python3
"""Summarize retained campaign observations without changing measurement evidence."""
import argparse
import hashlib
import json
import math
from pathlib import Path


def distribution(values):
    values = sorted(values)
    if not values:
        return {"count": 0}
    return {
        "count": len(values), "min": values[0], "max": values[-1],
        **{name: values[math.ceil(len(values) * q) - 1]
           for name, q in [("p50", .5), ("p95", .95), ("p99", .99)]},
    }


def summarize(run):
    observation = run["observation"]
    frames = observation["frames"]
    resources = [item for item in observation["resources"] if item]
    operations = observation["operations"]
    stalls = []
    for frame in frames:
        if not frame["measured"] or frame["interval_ms"] < 100:
            continue
        start = frame["now_ms"] - frame["interval_ms"]
        end = frame["now_ms"]
        stalls.append({
            "start_ms": start, "end_ms": end,
            "interval_ms": frame["interval_ms"], "active_proxy": frame["active"],
            "operations_overlapping": [operation["kind"] for operation in operations
                                       if operation["start_ms"] <= end and operation["end_ms"] >= start],
            "attribution_limit": "Temporal overlap, not measured phase CPU cost",
        })
    retention = {}
    for resource in resources:
        scene = resource["session"].get("active_scene")
        repetition = str(resource["completed_ticks"] // 1813)
        series = retention.setdefault(scene, {}).setdefault(repetition, {})
        counters = {
            "mesh_count": resource["renderer"]["cached_meshes"],
            "texture_count": resource["renderer"]["cached_textures"],
            "wasm_bytes": resource["wasm_linear_memory_bytes"],
            **resource["devices"],
        }
        for key, value in counters.items():
            if value is not None:
                series.setdefault(key, []).append(value)
    for scene in retention.values():
        for repetition in scene.values():
            for key, values in repetition.items():
                repetition[key] = {"min": min(values), "max": max(values)}
    player = observation.get("player")
    phases = None
    if player:
        samples = [sample for sample in player["samples"] if sample["frame"] >= 120]
        phases = {
            "coverage": "Legacy first7200frames; first120 removed. Not whole120s CPUquantiles.",
            "total_player_frames": player["frames"],
            "sample_frames": len(samples),
            "phase_ms": {key: distribution([sample[key] for sample in samples]) for key in
                         ["simulation_ms", "host_query_ms", "host_update_ms", "render_submit_ms", "total_cpu_ms"]},
        }
    ticks = sum(frames[index]["completed_ticks"] - frames[index - 1]["completed_ticks"]
                for index in range(1, len(frames)) if frames[index]["active"])
    expected = sum(frame["interval_ms"] for frame in frames if frame["active"]) * .06
    return {
        "name": run["name"], "valid_workload": run["passed"],
        "cycles": observation["cycles"], "partial_tape_ticks": observation["cursor"],
        "total_ticks": observation["completedTicks"], "canvas": run["canvas"],
        "raf_ms": run["timing"],
        "fraction_active_over_33_4_ms": run["fraction_active_over_33_4_ms"],
        "legacy_reported_clamp_discard_seconds": player["dropped_seconds"] if player else None,
        "progress_proxy": {
            "observed_ticks": ticks, "expected_ticks": expected, "difference": ticks - expected,
            "limitation": "RAF endpoint state misses short admission spans; reset loss is unmeasured. Does not pass progress gate.",
        },
        "startup_ms": {"first_draw_submitted": observation["firstDraw"],
                       "first_logical_input": observation["firstInput"],
                       "legacy_marks": player["marks"] if player else None},
        "inclusive_stalls": stalls,
        "operation_wall_ms": [{"kind": item["kind"], "ms": item["end_ms"] - item["start_ms"]}
                              for item in operations],
        "phases": phases, "retention": retention,
        "budget": run.get("budget"),
        "active_budget_passed": run.get("active_budget_passed"),
        "clock": run.get("clock"),
        "public_profile": observation.get("profile"),
        "transport_events_clean": run.get("transport_events_clean", run.get("transport_clean")),
        "startup_world_delivery": run.get("startup_world_delivery"),
        "transport_assessment": run.get("transport"),
        "request_failures": run.get("request_failures"),
        "console_errors": run.get("console_errors"),
        "resource_peaks": {
            "wasm_bytes": max(item["wasm_linear_memory_bytes"] or 0 for item in resources),
            **{key: max(item["renderer"][key] for item in resources)
               for key in ["mesh_resident_bytes", "texture_resident_bytes", "scene_color_bytes"]},
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    raw = args.report.read_bytes()
    report = json.loads(raw)
    has_accounting = all(run.get("clock") for run in report["runs"])
    summary = {
        "format": "engine-campaign-summary-v2",
        "workload_valid": report.get("passed"),
        "performance_gate_passed": report.get("performance_gate_passed"),
        "configuration": report["configuration"],
        "machine": report["machine"],
        "export_identity": report["export"]["manifest"],
        "measurement_accounting": "Explicit ledger and segment gates" if has_accounting else "Legacy incomplete clock coverage",
        "scope": "Observed contended desktop diagnostic; no complete performance-gate claim",
        "report_sha256": hashlib.sha256(raw).hexdigest(),
        "summary_script_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "limitations": [
            "Retention samples are 1Hz snapshots, not a proof of between-sample allocation peaks.",
            "Raw RAF/probe instrumentation is present in ordinary and instrumented runs.",
            "Audio disabled; zero voices is not audio-active retention evidence.",
            "JS heap includes benchmark arrays/snapshots; GPU counters are partial, not total residency.",
        ],
        "runs": [summarize(run) for run in report["runs"] if run.get("observation") and run.get("timing")],
        "incomplete_runs": [{"name": run["name"], "error": run.get("error")}
                            for run in report["runs"] if not run.get("passed")],
    }
    with args.output.open("x") as stream:
        json.dump(summary, stream, indent=2)
        stream.write("\n")
    print(json.dumps({"output": str(args.output), "sha256": hashlib.sha256(args.output.read_bytes()).hexdigest()}))


if __name__ == "__main__":
    main()
