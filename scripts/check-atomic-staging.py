#!/usr/bin/env python3
"""Measure the native staging matrix using the shared SDK release test binary."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import statistics
import subprocess

ROOT = Path(__file__).resolve().parents[1]
BENCHMARK_SOURCE = ROOT / "crates/engine_core/src/entity_lifecycle/staging_bench.rs"
TEST = "entity_lifecycle::staging_bench::atomic_staging_matrix"
ARMS = ("whole_entity", "typed_component")
STAGES = ("capture", "admission", "complete_step")
METRICS = ("elapsed_ns", "allocation_calls", "requested_allocation_bytes")
PHASES = {
    "scene_encoding", "model_validation", "world_default_resource_setup",
    "entity_decoding", "hierarchy_setup", "prepare_entity_batch_inclusive",
    "commit_inclusive", "candidate_reference_validation", "replacement_comparison",
}
COUNTERS = (*METRICS, "reallocation_calls", "deallocation_calls")


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


def run(command, log, env):
    with log.open("w") as stream:
        subprocess.run(command, cwd=ROOT, env=env, stdout=stream,
                       stderr=subprocess.STDOUT, check=True, timeout=900)


def build(output, env):
    artifact_log = output / "build.jsonl"
    with artifact_log.open("w") as stream, (output / "build.log").open("w") as errors:
        subprocess.run(
            ["cargo", "test", "-p", "engine_core", "--release", "--lib",
             "--no-run", "--locked", "--message-format=json"], cwd=ROOT, env=env,
            stdout=stream, stderr=errors, check=True, timeout=900,
        )
    artifacts = [json.loads(line) for line in artifact_log.read_text().splitlines()
                 if line.startswith("{")]
    executables = {item["executable"] for item in artifacts
                   if item.get("reason") == "compiler-artifact"
                   and item.get("executable")
                   and item["target"]["name"] == "engine_core"
                   and item["profile"]["test"]}
    if len(executables) != 1:
        raise ValueError(f"Expected one engine_core libtest, got {executables}")
    return Path(executables.pop()).resolve()


def require(condition, message):
    # Evidence checks must also run under python -O; assertions are not validation.
    if not condition:
        raise ValueError(message)


def validate_counts(measurement, names, location):
    for name in names:
        value = measurement[name]
        require(type(value) is int and value >= 0,
                f"{location}.{name}: expected a nonnegative integer, got {value!r}")


def validate_pair(pair, key):
    location = f"entities={key[0]}, edits={key[1]}, trial={key[2]}, sample={key[3]}"
    require(pair["complete_checkpoint_equal"] is True, f"{location}: checkpoints differ")
    expected_first = "typed_component" if (key[2] + key[3]) % 2 else "whole_entity"
    require(pair["first_arm"] == expected_first, f"{location}: expected {expected_first} first")
    left, right = (pair[arm]["checkpoint_sha256"] for arm in ARMS)
    require(isinstance(left, str) and re.fullmatch(r"[0-9a-f]{64}", left) and left == right,
            f"{location}: expected matching lowercase SHA256 checkpoint hashes")
    for arm in ARMS:
        sample = pair[arm]
        expected_restore = key[2:] == (0, 0)
        require(sample["pending_save_continuation_verified"] is expected_restore,
                f"{location}, {arm}: unexpected pending-save verification flag")
        for stage in STAGES:
            measure = sample[stage]
            path = f"{location}, {arm}.{stage}"
            validate_counts(measure, COUNTERS, path)
            require(set(measure["phases"]) == PHASES, f"{path}: expected all nine staging phases")
            for name, phase in measure["phases"].items():
                validate_counts(phase, (*COUNTERS, "calls"), f"{path}.{name}")
    return left


def validate(report):
    """Check a complete matrix and return its per-sample checkpoint oracle."""
    configuration = {
        "passed": True, "format": 1, "entity_counts": [32, 256, 1024, 4096],
        "edit_counts": [1, 8, 32], "trials_per_cell": 3,
        "samples_per_trial": 2, "warmup_pairs_per_cell": 2,
    }
    try:
        for field, expected in configuration.items():
            require(type(report[field]) is type(expected) and report[field] == expected,
                    f"{field}: expected {expected!r}, got {report[field]!r}")
        expected_keys = {
            (count, edits, trial, sample)
            for count in report["entity_counts"] for edits in report["edit_counts"]
            for trial in range(3) for sample in range(2)
        }
        hashes = {}
        for trial in report["trials"]:
            for pair in trial["samples"]:
                key = (trial["entities"], trial["edited_entities"], trial["trial"], pair["round"])
                require(all(type(value) is int for value in key),
                        f"{key}: expected integer sample coordinates")
                require(key in expected_keys, f"Unexpected benchmark sample {key}")
                require(key not in hashes, f"Duplicate benchmark sample {key}")
                hashes[key] = validate_pair(pair, key)
        missing = sorted(expected_keys - hashes.keys())
        require(not missing, f"Incomplete benchmark matrix; missing samples: {missing}")
        return hashes
    except KeyError as error:
        raise ValueError(f"Missing benchmark field: {error.args[0]}") from error


def trial_metric(trials, arm, stage, metric, phase=None):
    """Give each trial equal weight, then take the median across trial means."""
    means = []
    for trial in trials:
        values = []
        for pair in trial["samples"]:
            measurement = pair[arm][stage]
            if phase is not None:
                measurement = measurement["phases"][phase]
            values.append(measurement[metric])
        means.append(statistics.mean(values))
    return statistics.median(means)


def summarize(reports):
    """Keep the report schema stable; phase durations remain inclusive."""
    summary = []
    for count in reports[0]["entity_counts"]:
        for edits in reports[0]["edit_counts"]:
            trials = [trial for report in reports for trial in report["trials"]
                      if trial["entities"] == count and trial["edited_entities"] == edits]
            arms = {}
            for arm in ARMS:
                stages = {}
                for stage in STAGES:
                    metrics = {metric: trial_metric(trials, arm, stage, metric) for metric in METRICS}
                    phases = trials[0]["samples"][0][arm][stage]["phases"]
                    metrics["phases"] = {
                        phase: {metric: trial_metric(trials, arm, stage, metric, phase)
                                for metric in METRICS}
                        for phase in phases
                    }
                    stages[stage] = metrics
                arms[arm] = stages
            summary.append({"entities": count, "edited_entities": edits, "arms": arms})
    return summary


def collect_runs(executables, runs, output, env):
    """Alternate executable order and reject changed state or methodology."""
    collected = {name: [] for name in executables}
    expected_hashes = None
    methodology = None
    order = []
    for index in range(runs):
        names = ["baseline", "candidate"] if "baseline" in executables else ["candidate"]
        if index % 2:
            names.reverse()
        for name in names:
            print(f"Run {index + 1}/{runs}: {name}", flush=True)
            filename = f"{name}-{index + 1}.json"
            run([str(executables[name]), TEST, "--ignored", "--exact", "--test-threads=1"],
                output / f"{name}-{index + 1}.log",
                {**env, "ENGINE_STAGING_BENCH_OUTPUT": str(output / filename)})
            raw = json.loads((output / filename).read_text())
            try:
                hashes = validate(raw)
                if expected_hashes is None:
                    expected_hashes, methodology = hashes, raw["methodology"]
                require(hashes == expected_hashes, "Complete checkpoint oracle changed across runs/builds")
                require(raw["methodology"] == methodology, "Benchmark methodology differs")
            except (ValueError, KeyError) as error:
                raise ValueError(f"{filename}: {error}") from error
            collected[name].append(raw)
            order.append(filename)
    return collected, order, methodology


def compare_summaries(baseline, candidate):
    comparisons = []
    for old, new in zip(baseline, candidate):
        reductions = {}
        for stage in STAGES:
            reductions[stage] = {}
            for metric in METRICS:
                before = old["arms"]["typed_component"][stage][metric]
                after = new["arms"]["typed_component"][stage][metric]
                require(before > 0, f"Cannot compute percentage: baseline {stage}.{metric} is zero")
                reductions[stage][metric] = 100 * (1 - after / before)
        comparisons.append({
            "entities": old["entities"], "edited_entities": old["edited_entities"],
            "typed_component_reduction_percent": reductions,
        })
    return comparisons


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path, help="Fresh evidence directory")
    parser.add_argument("--runs", type=int, default=3, choices=range(1, 6))
    parser.add_argument("--candidate-executable", type=Path,
                        help="Use a prebuilt benchmark libtest instead of compiling")
    parser.add_argument("--baseline-executable", type=Path,
                        help="Preserved benchmark libtest from before the optimization")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=False, exist_ok=False)
    report = {
        "passed": False,
        "scope": "Native release CPU fixture with test-only instrumentation; no game FPS/device claim.",
    }
    try:
        if shutil.disk_usage(ROOT).free < 12 * 1024 ** 3:
            raise RuntimeError("At least 12 GiB free required")
        env = {**os.environ, "CARGO_BUILD_JOBS": "2", "CARGO_TARGET_DIR": str(ROOT / "target")}
        candidate = args.candidate_executable.resolve() if args.candidate_executable else build(output, env)
        executables = {"candidate": candidate}
        if args.baseline_executable:
            executables["baseline"] = args.baseline_executable.resolve()
        for executable in executables.values():
            if not executable.is_file() or not os.access(executable, os.X_OK):
                raise ValueError(f"Not an executable file: {executable}")
        report["executables"] = {name: {"path": str(path), "sha256": digest(path)}
                                 for name, path in executables.items()}
        report["benchmark_source_sha256"] = digest(BENCHMARK_SOURCE)
        collected, order, methodology = collect_runs(executables, args.runs, output, env)
        for name, executable in executables.items():
            require(digest(executable) == report["executables"][name]["sha256"],
                    f"{name} executable changed during measurement")
        require(digest(BENCHMARK_SOURCE) == report["benchmark_source_sha256"],
                "Benchmark source changed during measurement")
        report.update(
            runs_per_executable=args.runs, run_order=order, methodology=methodology,
            complete_checkpoint_hashes_equal=True, measured_pairs_per_executable=args.runs * 72,
            summaries={name: summarize(values) for name, values in collected.items()},
        )
        if "baseline" in collected:
            report["comparison"] = compare_summaries(
                report["summaries"]["baseline"], report["summaries"]["candidate"])
        report["passed"] = True
    except Exception as error:
        report["error"] = repr(error)
        raise
    finally:
        (output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"passed": True, "report": str(output / "report.json")}))


if __name__ == "__main__":
    main()
