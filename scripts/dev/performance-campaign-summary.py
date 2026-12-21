#!/usr/bin/env python3
"""Summarize retained observations into a new file without rescoring or rewriting evidence."""
import argparse
import hashlib
import json
import math
from pathlib import Path


PHASE_FIELDS = (
    "simulation_ms",
    "host_query_ms",
    "host_update_ms",
    "render_submit_ms",
    "total_cpu_ms",
)
CLOCK_FIELDS = (
    "wall_accepted_seconds",
    "simulated_ticks",
    "consumed_seconds",
    "clamp_discarded_seconds",
    "overload_discarded_seconds",
    "reset_discarded_seconds",
)
SEGMENT_FIELDS = (
    "elapsed_ms",
    "start_ticks",
    "end_ticks",
    "observed_ticks",
    "expected_ticks",
    "error_ticks",
)
LEGACY_GATE_SCOPE = (
    "Recorded legacy field: active pacing/clock checks only; "
    "it does not establish workload validity or memory acceptance."
)


def finite_number(value):
    return (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and math.isfinite(value)
    )


def distribution(values):
    values = sorted(values)
    if not values:
        return {"count": 0}
    return {
        "count": len(values),
        "min": values[0],
        "max": values[-1],
        **{
            name: values[math.ceil(len(values) * quantile) - 1]
            for name, quantile in (("p50", 0.5), ("p95", 0.95), ("p99", 0.99))
        },
    }


def clock_coverage(run):
    """Describe available observations, independently of whether their gates passed."""
    clock = run.get("clock")
    if not clock:
        return "unavailable"
    delta = clock.get("delta") or {}
    conservation = clock.get("conservation") or {}
    endpoints = [conservation.get(name) or {} for name in ("start", "end")]
    segments = clock.get("independent_segments") or []
    if (
        all(finite_number(delta.get(key)) for key in CLOCK_FIELDS)
        and all(
            finite_number(endpoint.get(key))
            for endpoint in endpoints
            for key in ("residual_seconds", "reported_residual_seconds")
        )
        and bool(segments)
        and all(
            finite_number(segment.get(key))
            for segment in segments
            for key in SEGMENT_FIELDS
        )
    ):
        return "complete_ledger_and_segments"
    return "partial"


def progress_proxy(run, frames):
    clock = run.get("clock") or {}
    coverage = clock_coverage(run)
    if "global_boundary_proxy_error_ticks" in clock:
        return {
            "kind": "recorded_global_boundary_proxy",
            "observed_ticks": clock.get("observed_ticks"),
            "expected_ticks": clock.get("independent_expected_ticks"),
            "difference": clock["global_boundary_proxy_error_ticks"],
            "scope": clock.get("global_boundary_proxy_scope"),
            "clock_coverage": coverage,
            "acceptance_use": "Diagnostic only; use the separately recorded ledger and matched-segment checks.",
        }
    # This legacy diagnostic is not the modern global endpoint proxy. Keep its
    # corresponding adjacent-frame tick/elapsed pairs together and label the domain.
    pairs = [
        (before, after)
        for before, after in zip(frames, frames[1:])
        if after["active"]
    ]
    ticks = sum(
        after["completed_ticks"] - before["completed_ticks"]
        for before, after in pairs
    )
    expected = sum(after["interval_ms"] for _, after in pairs) * 0.06
    return {
        "kind": "adjacent_active_frame_proxy",
        "observed_ticks": ticks,
        "expected_ticks": expected,
        "difference": ticks - expected,
        "clock_coverage": coverage,
        "scope": "Adjacent active-frame intervals only; boundary intervals may be excluded.",
        "acceptance_use": (
            "Diagnostic only; no complete ledger/segment evidence is available. Reset loss cannot be certified here."
            if coverage != "complete_ledger_and_segments"
            else "Diagnostic only; reset loss is recorded separately in the complete clock ledger."
        ),
    }


def inclusive_stalls(frames, operations):
    stalls = []
    for frame in frames:
        if not frame["measured"] or frame["interval_ms"] < 100:
            continue
        start = frame["now_ms"] - frame["interval_ms"]
        end = frame["now_ms"]
        overlapping = [
            operation["kind"]
            for operation in operations
            if operation["start_ms"] <= end
            and (
                operation["end_ms"]
                if finite_number(operation.get("end_ms"))
                else end
            ) >= start
        ]
        stalls.append(
            {
                "start_ms": start,
                "end_ms": end,
                "interval_ms": frame["interval_ms"],
                "active": frame["active"],
                "operations_overlapping": overlapping,
                "attribution_limit": "Temporal overlap, not isolated process CPU cost.",
            }
        )
    return stalls


def resource_retention(resources, operations):
    # A fixed tape length cannot identify restarts: the host may retain a bounded
    # neutral-input overshoot, and saved state can change the local tick count.
    restart_ends = [
        operation["end_ms"]
        for operation in operations or []
        if operation["kind"] == "campaign_restart"
        and finite_number(operation.get("end_ms"))
    ]
    groups = {}
    for resource in resources:
        scene = (resource.get("session") or {}).get("active_scene") or "unknown"
        at_ms = resource.get("at_ms")
        repetition = (
            str(sum(end <= at_ms for end in restart_ends))
            if operations is not None and finite_number(at_ms)
            else "unknown"
        )
        series = groups.setdefault(scene, {}).setdefault(repetition, {})
        renderer = resource.get("renderer") or {}
        counters = {
            "mesh_count": renderer.get("cached_meshes"),
            "texture_count": renderer.get("cached_textures"),
            "wasm_bytes": resource.get("wasm_linear_memory_bytes"),
            **(resource.get("devices") or {}),
        }
        for key, value in counters.items():
            if finite_number(value):
                series.setdefault(key, []).append(value)
    return {
        "scope": "Resource snapshots grouped by observed completed UI-restart timestamps, not inferred tape lengths.",
        "restart_history": (
            "unavailable" if operations is None
            else "completed_restarts_observed" if restart_ends
            else "no_completed_restarts_observed"
        ),
        "observed_completed_restarts": len(restart_ends),
        "scenes": {
            scene: {
                repetition: {
                    key: {"min": min(values), "max": max(values)}
                    for key, values in series.items()
                }
                for repetition, series in repetitions.items()
            }
            for scene, repetitions in groups.items()
        },
    }


def resource_peaks(resources):
    peaks = {}
    missing = {}
    for key in (
        "wasm_bytes",
        "mesh_resident_bytes",
        "texture_resident_bytes",
        "scene_color_bytes",
    ):
        values = [
            resource.get("wasm_linear_memory_bytes")
            if key == "wasm_bytes"
            else (resource.get("renderer") or {}).get(key)
            for resource in resources
        ]
        valid = [
            value for value in values
            if finite_number(value) and (value > 0 if key == "wasm_bytes" else value >= 0)
        ]
        missing[key] = len(values) - len(valid)
        peaks[key] = max(valid) if valid and missing[key] == 0 else None
    return {
        "samples": len(resources),
        "peaks": peaks,
        "missing_or_invalid_samples": missing,
        "scope": "Observed samples only. Missing data is unknown, never zero; no between-sample peak claim.",
    }


def legacy_phases(player):
    if not player:
        return None
    samples = [sample for sample in player.get("samples", []) if sample["frame"] >= 120]
    return {
        "coverage": "Legacy retained frame samples with the first 120 frames removed; not whole-run phase quantiles.",
        "total_player_frames": player.get("frames"),
        "sample_capacity": player.get("sample_capacity", 7200),
        "sample_frames": len(samples),
        "phase_ms": {
            key: distribution([sample[key] for sample in samples])
            for key in PHASE_FIELDS
        },
    }


def summarize(run):
    observation = run["observation"]
    frames = observation["frames"]
    resources = [item or {} for item in observation.get("resources", [])]
    retained_operations = observation.get("operations")
    operations = retained_operations or []
    player = observation.get("player")
    return {
        "name": run["name"],
        "valid_workload": run.get("passed"),
        "cycles": observation.get("cycles"),
        "partial_tape_ticks": observation.get("cursor"),
        "total_ticks": observation.get("completedTicks"),
        "canvas": run.get("canvas"),
        "raf_ms": run.get("timing"),
        "fraction_active_over_33_4_ms": run.get("fraction_active_over_33_4_ms"),
        "legacy_reported_clamp_discard_seconds": player.get("dropped_seconds") if player else None,
        "progress_proxy": progress_proxy(run, frames),
        "startup_ms": {
            "first_draw_submitted": observation.get("firstDraw"),
            "first_logical_input": observation.get("firstInput"),
            "legacy_marks": player.get("marks") if player else None,
        },
        "inclusive_stalls": inclusive_stalls(frames, operations),
        "operation_wall_ms": [
            {
                "kind": item["kind"],
                "complete": finite_number(item.get("end_ms")),
                "ms": item["end_ms"] - item["start_ms"]
                if finite_number(item.get("end_ms")) else None,
            }
            for item in operations
        ],
        "phases": legacy_phases(player),
        "retention": resource_retention(resources, retained_operations),
        "resource_observations": resource_peaks(resources),
        "budget": run.get("budget"),
        "active_budget_passed": run.get("active_budget_passed"),
        "clock_coverage": clock_coverage(run),
        "clock": run.get("clock"),
        "public_profile": observation.get("profile"),
        "transport_events_clean": run.get(
            "transport_events_clean", run.get("transport_clean")
        ),
        "startup_world_delivery": run.get("startup_world_delivery"),
        "transport_assessment": run.get("transport"),
        "request_failures": run.get("request_failures"),
        "console_errors": run.get("console_errors"),
    }


def summarize_report(report):
    runs = report.get("runs", [])
    coverage = [clock_coverage(run) for run in runs]
    return {
        "format": "engine-campaign-summary-v3",
        "report_started_at": report.get("started_at"),
        "report_completed_at": report.get("completed_at"),
        "measurement_scope": report.get("scope"),
        "delivery_observer_scope": report.get("delivery_observer_scope"),
        "workload_valid": report.get("passed"),
        "performance_gate_passed": report.get("performance_gate_passed"),
        "performance_gate_scope": report.get("performance_gate_scope", LEGACY_GATE_SCOPE),
        "configuration": report.get("configuration"),
        "machine": report.get("machine"),
        "export_identity": report.get("export", {}).get("manifest"),
        "measurement_accounting": {
            "runs": len(runs),
            "complete_ledger_and_segments": coverage.count("complete_ledger_and_segments"),
            "partial": coverage.count("partial"),
            "unavailable": coverage.count("unavailable"),
        },
        "scope": "Descriptive summary of recorded evidence and gate results, not independent acceptance. Use performance-campaign-acceptance.mjs to reassess acceptance.",
        "limitations": [
            "Inclusive RAF intervals are post-warmup; navigation-to-first-draw startup is reported separately.",
            "Resource snapshots cannot prove between-sample allocation peaks or long-duration retention.",
            "RAF/probe instrumentation is present in ordinary and instrumented runs.",
            "Audio is disabled; zero voices do not establish active-audio retention.",
            "JS heap includes benchmark arrays/snapshots; renderer counters are partial, not total GPU residency.",
        ],
        "runs": [
            summarize(run) for run in runs
            if run.get("observation") and run.get("timing")
        ],
        "unsuccessful_runs": [
            {"name": run["name"], "error": run.get("error")}
            for run in runs if run.get("passed") is not True
        ],
        "incomplete_runs": [
            {"name": run["name"], "error": run.get("error")}
            for run in runs
            if not (run.get("observation") or {}).get("done") or not run.get("timing")
        ],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument(
        "--output", type=Path, required=True,
        help="Fresh output path; existing files are never replaced.",
    )
    args = parser.parse_args()
    raw = args.report.read_bytes()
    summary = summarize_report(json.loads(raw))
    summary["report_sha256"] = hashlib.sha256(raw).hexdigest()
    summary["summary_script_sha256"] = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    serialized = json.dumps(summary, indent=2, allow_nan=False) + "\n"
    with args.output.open("x") as stream:
        stream.write(serialized)
    print(json.dumps(
        {
            "output": str(args.output),
            "sha256": hashlib.sha256(args.output.read_bytes()).hexdigest(),
        }
    ))


if __name__ == "__main__":
    main()
