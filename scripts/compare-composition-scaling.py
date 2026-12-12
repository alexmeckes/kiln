#!/usr/bin/env python3
"""Alternate retained release executables; reject changed complete runtime state."""
import argparse
import gzip
import hashlib
import json
import math
from pathlib import Path
import platform
import re
import statistics
import subprocess

ROOT = Path(__file__).resolve().parents[1]
COUNTS = (8, 32, 64)
MODES = {"elapsed", "allocation", "profile"}
STAGES = ("spawn", "all_actors", "queue_destruction", "destruction", "survivors")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


def stage(tick):
    if tick == 1:
        return "spawn"
    if tick <= 32:
        return "all_actors"
    if tick == 33:
        return "queue_destruction"
    if tick == 34:
        return "destruction"
    return "survivors"


def finite(value):
    return type(value) in (int, float) and math.isfinite(value) and value >= 0


def validate(report):
    require(report.get("passed") is True, "Benchmark failed")
    require(report.get("profile") == "release", "Release executable required")
    require(report.get("ticks") == 72, "Unexpected workload horizon")
    trials = report["trials"]
    require([trial["actors"] for trial in trials] == list(COUNTS), "Incomplete actor matrix")
    oracle = []
    for trial in trials:
        hashes = trial["oracle_hashes"]
        require(len(hashes) == 72 and all(
            isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value)
            for value in hashes), "Complete per-tick hashes required")
        require(len(trial["runs"]) == 1, "Each process must supply one measured round")
        require(trial["runs"][0]["round"] == 0, "Unexpected measured round")
        require(isinstance(trial.get("oracle"), dict) and all(
            isinstance(trial["oracle"].get(key), dict) for key in ("snapshot", "checkpoint")),
            "Complete final snapshot and checkpoint required")
        measurements = trial["runs"][0]["measurements"]
        require(len(measurements) == 3 and {m["mode"] for m in measurements} == MODES,
                "Separate elapsed/allocation/profile executions required")
        for measurement in measurements:
            require(measurement["final_hash"] == hashes[-1], "Final state hash differs")
            assertions = measurement["assertions"]
            count = trial["actors"]
            require(assertions["spawned"] == count and assertions["destroyed"] == count // 2
                    and assertions["pulse_firings"] == count // 2 * 7,
                    "Incomplete lifecycle/timer assertions")
            for key in ("arrived_samples", "moved_samples", "animation_samples"):
                require(type(assertions[key]) is int and assertions[key] >= count,
                        f"Missing composed behavior: {key}")
            for name in ("startup_ms", "checkpoint_ms", "restore_ms"):
                require(finite(measurement[name]), f"Invalid {name}")
            ticks = measurement["ticks"]
            require([tick["tick"] for tick in ticks] == list(range(1, 73)),
                    "Incomplete or unordered tick samples")
            for tick in ticks:
                number = tick["tick"]
                require(tick["stage"] == stage(number), "Incorrect lifecycle stage")
                expected = trial["actors"] if number < 34 else trial["actors"] // 2
                require(tick["active_actors"] == expected, "Incorrect active actor count")
                value = tick["measurement"]
                if measurement["mode"] == "elapsed":
                    require(finite(value["elapsed_ms"]), "Invalid tick duration")
                elif measurement["mode"] == "allocation":
                    for name in ("allocation_calls", "requested_allocation_bytes"):
                        require(type(value[name]) is int and value[name] >= 0,
                                f"Invalid allocation counter {name}")
                else:
                    profile = value["profile"]
                    require(profile["clock_valid"] is True and profile["fault"] is None,
                            "Invalid clock or faulted profile")
                    require(profile["tick_after"] == number and
                            profile["tick_before"] == number - 1, "Wrong profile boundary")
                    require(finite(profile["total_ms"]), "Invalid profiled duration")
                    for kind in ("phases", "systems"):
                        names = [item["name"] for item in profile[kind]]
                        require(names and len(names) == len(set(names)),
                                f"Missing or duplicate {kind}")
                    require({"input_admission", "deferred_commands", "time_domains",
                             "world_validation", "restore_validation", "presentation"}
                            <= {p["name"] for p in profile["phases"]}, "Incomplete phase attribution")
                    require({"fixture.composition", "features.sprite_animation", "navigation2d.follow",
                             "physics2d.step", "navigation2d.complete"}
                            <= {p["name"] for p in profile["systems"]}, "Incomplete system attribution")
                    for item in profile["phases"] + profile["systems"]:
                        require(finite(item["duration_ms"]), "Invalid phase duration")
        oracle.append({"actors": trial["actors"], "hashes": hashes,
                       "final": trial["oracle"],
                       "assertions": [m["assertions"] for m in sorted(
                           measurements, key=lambda item: item["mode"])]})
    return oracle


def summarize(reports):
    result = []
    for count in COUNTS:
        selected = [next(t for t in r["trials"] if t["actors"] == count) for r in reports]
        for name in STAGES:
            per_run = []
            for trial in selected:
                metrics = {}
                for measured in trial["runs"][0]["measurements"]:
                    ticks = [t["measurement"] for t in measured["ticks"] if t["stage"] == name]
                    if measured["mode"] == "elapsed":
                        values = sorted(t["elapsed_ms"] for t in ticks)
                        metrics["tick_median_ms"] = statistics.median(values)
                        metrics["tick_p95_ms"] = values[math.ceil(len(values) * .95) - 1]
                    elif measured["mode"] == "allocation":
                        for field in ("allocation_calls", "requested_allocation_bytes"):
                            metrics[field] = statistics.median(t[field] for t in ticks)
                    else:
                        phases = {}
                        for tick in ticks:
                            for kind in ("phases", "systems"):
                                for item in tick["profile"][kind]:
                                    key = f'{kind}.{item["name"]}'
                                    phases.setdefault(key, []).append(item["duration_ms"])
                        metrics["profile_means_ms"] = {
                            key: statistics.mean(values) for key, values in phases.items()}
                per_run.append(metrics)
            result.append({"actors": count, "stage": name,
                           "metrics": {key: statistics.median(r[key] for r in per_run)
                                       for key in per_run[0] if key != "profile_means_ms"},
                           "profile_means_ms": {
                               key: statistics.median(r["profile_means_ms"][key] for r in per_run)
                               for key in per_run[0]["profile_means_ms"]},
                           "per_process": per_run})
    return result


def execution_order(pair, candidate_first=False):
    order = ("candidate", "baseline") if candidate_first else ("baseline", "candidate")
    return order if pair % 2 == 0 else order[::-1]


def paired_timings(summary):
    """Compare like stages in each pair before summarizing noisy process timings."""
    before, after = summary["baseline"], summary["candidate"]
    require(len(before) == len(after) > 0, "Different or empty stage lists")
    result = []
    for base, candidate in zip(before, after):
        require(all(base[key] == candidate[key] for key in ("actors", "stage")),
                "Mismatched actor count or lifecycle stage")
        left, right = base["per_process"], candidate["per_process"]
        require(len(left) == len(right) > 0, "Different or empty process counts")
        row = {"actors": base["actors"], "stage": base["stage"]}
        for field in ("tick_median_ms", "tick_p95_ms"):
            # A clock can legitimately report zero for a short step. Signed
            # differences preserve that sample without dividing by the baseline.
            deltas = [new[field] - old[field] for old, new in zip(left, right)]
            row[field] = {
                "median_delta_ms": statistics.median(deltas),
                "faster": sum(d < 0 for d in deltas),
                "slower": sum(d > 0 for d in deltas),
                "tied": deltas.count(0),
            }
        result.append(row)
    return result


def retain_samples(output, expected, compress):
    """Pack verified raw reports after the last timed process has exited."""
    sources = {stem: output / f"{stem}.json" for stem in expected}
    archives = []
    json_bytes = 0
    try:
        for stem, source in sources.items():
            raw = source.read_bytes()
            require(hashlib.sha256(raw).hexdigest() == expected[stem],
                    f"Process report changed after validation: {stem}")
            json_bytes += len(raw)
            if not compress:
                continue
            packed = output / f"{stem}.json.gz"
            with packed.open("xb") as stream:
                archives.append(packed)
                stream.write(gzip.compress(raw, compresslevel=1, mtime=0))
            require(gzip.decompress(packed.read_bytes()) == raw,
                    f"Compressed bytes differ for {stem}")
    except BaseException:
        # Never delete a pre-existing archive on an exclusive-open failure.
        for packed in archives:
            packed.unlink(missing_ok=True)
        raise
    stored_bytes = json_bytes
    if compress:
        stored_bytes = sum(packed.stat().st_size for packed in archives)
        for source in sources.values():
            source.unlink()
    return {"encoding": "gzip" if compress else "identity", "files": len(sources),
            "json_bytes": json_bytes, "stored_bytes": stored_bytes}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--pairs", type=int, default=3, choices=range(1, 6))
    parser.add_argument("--candidate-first", action="store_true",
                        help="Reverse the starting order while preserving baseline and candidate labels")
    parser.add_argument("--gzip-snapshots", action="store_true",
                        help="Compress raw process reports after successful comparison")
    args = parser.parse_args()
    executables = {name: getattr(args, name).resolve() for name in ("baseline", "candidate")}
    identities = {name: digest(path) for name, path in executables.items()}
    output = args.output.resolve()
    output.mkdir(parents=False, exist_ok=False)
    report = {"passed": False, "executable_sha256": identities, "pairs": args.pairs,
              "same_executable": identities["baseline"] == identities["candidate"],
              "sample_sha256": {},
              "platform": platform.platform(), "order": [], "scope":
              "Native release CPU fixture only. Alternating retained binaries, one warmup and "
              "one measured round per actor count/process. Each round separates wall time, "
              "allocation requests and profiler attribution. Summaries are medians of process "
              "statistics, not confidence intervals. Allocation bytes are requested, not live "
              "heap/RSS. Lifecycle spikes remain separate. No builds, GPU or device evidence. "
              "Both executables must be built from identical fixture/benchmark sources."}
    try:
        collected = {name: [] for name in executables}
        oracle = None
        for pair in range(args.pairs):
            for name in execution_order(pair, args.candidate_first):
                require(digest(executables[name]) == identities[name], "Executable changed")
                stem = f"{name}-{pair + 1}"
                print(f"Pair {pair + 1}/{args.pairs}: {name}", flush=True)
                with (output / f"{stem}.json").open("w") as stdout, \
                        (output / f"{stem}.log").open("w") as stderr:
                    subprocess.run([str(executables[name]), "--runs", "1"], cwd=ROOT,
                                   stdout=stdout, stderr=stderr, check=True, timeout=900)
                raw = (output / f"{stem}.json").read_bytes()
                current = json.loads(raw)
                actual = validate(current)
                if oracle is None:
                    oracle = actual
                require(actual == oracle, "Complete per-tick state or semantic assertions changed")
                require(digest(executables[name]) == identities[name], "Executable changed")
                report["sample_sha256"][stem] = hashlib.sha256(raw).hexdigest()
                collected[name].append(current)
                report["order"].append(stem)
        report["summary"] = {name: summarize(reports) for name, reports in collected.items()}
        report["paired_timings"] = paired_timings(report["summary"])
        report["complete_state_equal"] = True
        report["snapshot_storage"] = retain_samples(
            output, report["sample_sha256"], args.gzip_snapshots)
        report["passed"] = True
    except Exception as error:
        report["error"] = str(error)
        raise
    finally:
        (output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"passed": True, "report": str(output / "report.json")}))


if __name__ == "__main__":
    main()
