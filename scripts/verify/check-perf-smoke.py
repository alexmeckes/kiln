#!/usr/bin/env python3
"""Release performance regression smoke gate for core CPU and numeric hot paths.

Runs three fast [profile.release] microbenchmarks with --locked:
  1. horde_bench (--mode entities --counts 500,4000)
  2. runtime_hotpaths_bench (1, 100, 1000 flat, 1000 16-deep hierarchy)
  3. bignum_bench (checked_add, checked_mul, checked_div, checked_powi, pow_f64)

Timing budgets are intentionally generous (roughly 2x-8x above quiet-CPU Wave 8
medians) so normal host jitter does not flake while 2x-5x+ regressions fail
loudly. Deterministic structural gates (matching full vs periodic state hashes,
zero unrequested presentation modifiers, zero full presentation rebuilds) are
checked exactly.

Optional --check-wasm-size inspects the [profile.wasm-release] engine_web.wasm
artifact (when present under CARGO_TARGET_DIR or <repo>/target) and checks its
raw and gzip -9 sizes.

Optional Wave 16-23 regression gates:
  - --check-neon-swarm runs the Neon Swarm vertical-slice test suite
    (`examples/neon-swarm/game`: 2,048-unit swarm, parallel ECS waves, WGSL shaders).
  - --check-sky-citadel runs the release Sky Citadel 3D vertical-slice test suite
    (`examples/sky-citadel/game`: 3D atmosphere validation, 60-tick Script VM
    execution, bit-exact Checkpoint parity) with a test-execution timing budget.
  - --check-all-showcases is a convenience shorthand enabling both
    --check-neon-swarm and --check-sky-citadel together.
  - --check-image-diff exercises `engine image-diff` on synthetic PNGs (identical,
    1-pixel delta, tight `changed_bounds`, and heatmap PNG output).

Optional Wave 42 deep performance gates:
  - --check-script-vm runs `script_vm_bench` (64 scripted entities in a
    2,000-entity world + pure evaluator loop) and enforces step/eval/cache/
    determinism ceilings (gracefully skipping if the example is absent).
  - --check-canonical-hash runs `canonical_hash_bench` (both default oracle
    allocation comparisons and `--scene-digest` 256-actor replay digest checks).

Optional Wave 44 agent-ergonomics gate:
  - --check-agent-ergonomics runs `scripts/verify/check-agent-ergonomics.py --json`
    against `examples/sky-citadel` and `examples/neon-swarm` (auto-detecting
    `kiln` or skipping gracefully unless `--require-kiln` is set).

Zero external dependencies (Python 3 stdlib only). Works on Windows, macOS, and
Linux, inheriting CARGO_TARGET_DIR and RUSTFLAGS from the caller's environment.
"""
import argparse
import gzip
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# Generous CI-safe timing ceilings (calibrated against Wave 8 quiet-CPU medians).
DEFAULT_BUDGETS = {
    "horde.500.full.tick_ms": ("ms", 1.00),
    "horde.500.periodic_300.tick_ms": ("ms", 0.60),
    "horde.4000.full.tick_ms": ("ms", 6.00),
    "horde.4000.periodic_300.tick_ms": ("ms", 3.00),
    "horde.4000.periodic_300.presentation_ms": ("ms", 1.50),
    "runtime.1000.complete_tick_ms": ("ms", 0.50),
    "runtime.1000.world_validation_ms": ("ms", 0.25),
    "runtime.1000_hierarchy.complete_tick_ms": ("ms", 2.50),
    "bignum.checked_add_ns": ("ns", 60.0),
    "bignum.checked_mul_ns": ("ns", 60.0),
    "bignum.checked_div_ns": ("ns", 150.0),
    "bignum.checked_powi_ns": ("ns", 250.0),
    "bignum.pow_f64_ns": ("ns", 450.0),
}

DEFAULT_WASM_MAX_RAW_BYTES = 35 * 1024 * 1024   # 35 MiB raw ceiling
DEFAULT_WASM_MAX_GZIP_BYTES = 10 * 1024 * 1024  # 10 MiB gzip -9 ceiling
DEFAULT_SKY_CITADEL_TEST_BUDGET_S = 10.0        # Release 60-tick 3D + Script VM test budget
DEFAULT_SCRIPT_VM_STEP_BUDGET_MS = 2.0          # 64 scripted entities / 2,000-entity world
DEFAULT_SCRIPT_VM_EVAL_BUDGET_US = 250.0        # Pure Script VM evaluator loop median
DEFAULT_SCRIPT_VM_MAX_CACHE_MISSES = 64         # Initial compile misses only (0 steady-state)
_CANONICAL_HASH_REQUIRED_CASES = ("empty", "scalar", "small", "nested", "reverse")
_CANONICAL_HASH_REDUCTION_CASES = ("small", "nested", "reverse")
_CANONICAL_HASH_REQUIRED_PHASES = ("initial", "edited", "stepped")
_CARGO_TEST_RESULT_RE = re.compile(
    r"test result:\s+(?P<outcome>ok|FAILED)\.\s+"
    r"(?P<passed>\d+)\s+passed;\s+(?P<failed>\d+)\s+failed;.*?"
    r"finished in\s+(?P<seconds>\d+(?:\.\d+)?)s"
)


def cargo_run_json(cmd, cwd):
    """Run a cargo benchmark command and parse its stdout JSON payload."""
    started = time.monotonic()
    completed = subprocess.run(
        cmd,
        cwd=str(cwd),
        env=os.environ.copy(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed_s = round(time.monotonic() - started, 3)
    if completed.returncode != 0:
        raise RuntimeError(
            f"Command failed (exit {completed.returncode}): {' '.join(cmd)}\n"
            f"--- stderr ---\n{completed.stderr.strip()}\n"
            f"--- stdout ---\n{completed.stdout.strip()}"
        )
    text = completed.stdout.strip()
    if not text:
        return None, elapsed_s
    try:
        return json.loads(text), elapsed_s
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"Failed to parse JSON stdout from {' '.join(cmd)}: {exc}\n"
            f"--- stdout ---\n{text[:1000]}"
        ) from exc


def extract_horde_metrics(report):
    """Extract timing metrics and deterministic structural assertions from horde_bench."""
    metrics = {}
    invariants = []
    passed_flag = bool(report.get("passed"))
    invariants.append({
        "name": "horde.hashes_matched",
        "passed": passed_flag,
        "detail": f"passed={passed_flag}",
    })
    by_key = {}
    for case in report.get("cases", []):
        key = (int(case["entities"]), str(case["policy_label"]))
        by_key[key] = case
        receipt = case.get("presentation_receipt", {})
        modifiers = int(receipt.get("modifiers_run_last_step", -1))
        rebuilt = int(receipt.get("full_rebuilt_last_step", -1))
        matched = bool(case.get("matches_full_state", False))
        invariants.append({
            "name": f"horde.{key[0]}.{key[1]}.structural",
            "passed": matched and modifiers == 0 and rebuilt == 0,
            "detail": (
                f"matches_full_state={matched}, "
                f"modifiers_run={modifiers}, full_rebuilt={rebuilt}"
            ),
        })

    required = [
        ((500, "full"), "horde.500.full.tick_ms", ("tick_ms", "median_ms")),
        ((500, "periodic_300"), "horde.500.periodic_300.tick_ms", ("tick_ms", "median_ms")),
        ((4000, "full"), "horde.4000.full.tick_ms", ("tick_ms", "median_ms")),
        ((4000, "periodic_300"), "horde.4000.periodic_300.tick_ms", ("tick_ms", "median_ms")),
        (
            (4000, "periodic_300"),
            "horde.4000.periodic_300.presentation_ms",
            ("phases_ms", "presentation", "median_ms"),
        ),
    ]
    for case_key, metric_name, path in required:
        if case_key not in by_key:
            raise RuntimeError(f"Missing horde_bench case {case_key}")
        node = by_key[case_key]
        for segment in path:
            node = node[segment]
        metrics[metric_name] = float(node)
    return metrics, invariants


def extract_runtime_metrics(report):
    """Extract timing metrics from runtime_hotpaths_bench report.json."""
    results = report.get("results", {})
    flat = results.get("1000")
    hier = results.get("1000_hierarchy")
    if flat is None or hier is None:
        raise RuntimeError("runtime_hotpaths_bench report missing '1000' or '1000_hierarchy'")
    return {
        "runtime.1000.complete_tick_ms": float(flat["complete_tick"]["median_ms"]),
        "runtime.1000.world_validation_ms": float(
            flat["profiled_phases"]["world_validation"]["median_ms"]
        ),
        "runtime.1000_hierarchy.complete_tick_ms": float(hier["complete_tick"]["median_ms"]),
    }


def extract_bignum_metrics(report):
    """Extract ns/op medians from bignum_bench stdout JSON."""
    mapping = {
        "checked_add": "bignum.checked_add_ns",
        "checked_mul": "bignum.checked_mul_ns",
        "checked_div": "bignum.checked_div_ns",
        "checked_powi": "bignum.checked_powi_ns",
        "pow_f64": "bignum.pow_f64_ns",
    }
    metrics = {}
    for src, dst in mapping.items():
        if src not in report:
            raise RuntimeError(f"bignum_bench output missing key '{src}'")
        metrics[dst] = float(report[src])
    return metrics


def evaluate_checks(metrics, invariants, budget_scale=1.0, budgets=None):
    """Evaluate all timing metrics against scaled budgets and merge structural checks."""
    active_budgets = budgets if budgets is not None else DEFAULT_BUDGETS
    rows = []
    all_passed = True
    for name, (unit, base_budget) in active_budgets.items():
        if name not in metrics:
            raise RuntimeError(f"Missing required metric '{name}'")
        measured = metrics[name]
        ceiling = round(base_budget * budget_scale, 4)
        ok = measured <= ceiling
        if not ok:
            all_passed = False
        rows.append({
            "metric": name,
            "measured": round(measured, 4),
            "budget": ceiling,
            "unit": unit,
            "headroom_x": round(ceiling / measured, 2) if measured > 0 else None,
            "passed": ok,
        })
    for inv in invariants:
        if not inv["passed"]:
            all_passed = False
    return rows, all_passed


def resolve_wasm_path(explicit_path=None):
    """Locate engine_web.wasm under an explicit path, CARGO_TARGET_DIR, or repo target."""
    if explicit_path:
        return Path(explicit_path)
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    base = Path(target_dir) if target_dir else (ROOT / "target")
    return base / "wasm32-unknown-unknown" / "wasm-release" / "engine_web.wasm"


def inspect_wasm_size(wasm_path, max_raw_bytes, max_gzip_bytes, require_wasm=False):
    """Inspect raw and gzip -9 sizes of engine_web.wasm if present."""
    path = Path(wasm_path)
    if not path.is_file():
        return {
            "status": "failed" if require_wasm else "skipped",
            "passed": not require_wasm,
            "path": str(path),
            "reason": (
                "engine_web.wasm not found; build with: "
                "RUSTFLAGS=\"\" cargo build --profile wasm-release "
                "--target wasm32-unknown-unknown -p engine_web --locked -j2"
            ),
        }
    data = path.read_bytes()
    raw_bytes = len(data)
    gzip_bytes = len(gzip.compress(data, compresslevel=9))
    raw_ok = raw_bytes <= max_raw_bytes
    gzip_ok = gzip_bytes <= max_gzip_bytes
    passed = raw_ok and gzip_ok
    return {
        "status": "passed" if passed else "failed",
        "passed": passed,
        "path": str(path),
        "raw_bytes": raw_bytes,
        "raw_mib": round(raw_bytes / (1024 * 1024), 2),
        "raw_budget_bytes": max_raw_bytes,
        "gzip9_bytes": gzip_bytes,
        "gzip9_mib": round(gzip_bytes / (1024 * 1024), 2),
        "gzip9_budget_bytes": max_gzip_bytes,
    }


def make_rgba_png(width, height, rgba_bytes):
    """Encode an 8-bit RGBA image as a standard PNG using Python stdlib only."""
    expected = width * height * 4
    if len(rgba_bytes) != expected:
        raise ValueError(f"Expected {expected} RGBA bytes, got {len(rgba_bytes)}")
    stride = width * 4
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        raw.extend(rgba_bytes[y * stride : (y + 1) * stride])

    def chunk(kind, payload):
        crc = zlib.crc32(kind + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=6)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def run_neon_swarm_check(jobs):
    """Run the Neon Swarm vertical-slice Cargo test suite offline."""
    manifest = ROOT / "examples" / "neon-swarm" / "game" / "Cargo.toml"
    if not manifest.is_file():
        return {
            "status": "failed",
            "passed": False,
            "elapsed_s": 0.0,
            "reason": f"Neon Swarm manifest not found at {manifest}",
        }
    cmd = [
        "cargo",
        "test",
        "--manifest-path",
        str(manifest),
        "--offline",
        "--locked",
        f"-j{jobs}",
    ]
    started = time.monotonic()
    completed = subprocess.run(
        cmd,
        cwd=str(ROOT),
        env=os.environ.copy(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed_s = round(time.monotonic() - started, 3)
    passed = completed.returncode == 0
    return {
        "status": "passed" if passed else "failed",
        "passed": passed,
        "elapsed_s": elapsed_s,
        "manifest": str(manifest),
        "detail": (
            "Neon Swarm tests passed"
            if passed
            else (completed.stderr.strip() or completed.stdout.strip())[-500:]
        ),
    }


def parse_cargo_test_summary(stdout_text):
    """Parse test counts and execution time from `cargo test` stdout."""
    passed = 0
    failed = 0
    seconds = 0.0
    matched = False
    for match in _CARGO_TEST_RESULT_RE.finditer(stdout_text or ""):
        matched = True
        passed += int(match.group("passed"))
        failed += int(match.group("failed"))
        seconds += float(match.group("seconds"))
    return {
        "matched": matched,
        "tests_passed": passed,
        "tests_failed": failed,
        "test_elapsed_s": round(seconds, 4),
    }


def run_sky_citadel_check(jobs, budget_scale=1.0, max_test_s=DEFAULT_SKY_CITADEL_TEST_BUDGET_S):
    """Run the release Sky Citadel 3D + Script VM vertical-slice test suite offline."""
    manifest = ROOT / "examples" / "sky-citadel" / "game" / "Cargo.toml"
    budget_s = round(max_test_s * budget_scale, 4)
    if not manifest.is_file():
        return {
            "status": "failed",
            "passed": False,
            "profile": "release",
            "elapsed_s": 0.0,
            "test_elapsed_s": None,
            "test_budget_s": budget_s,
            "tests_passed": 0,
            "tests_failed": 0,
            "manifest": str(manifest),
            "reason": f"Sky Citadel manifest not found at {manifest}",
        }
    cmd = [
        "cargo",
        "test",
        "--release",
        "--manifest-path",
        str(manifest),
        "--offline",
        "--locked",
        f"-j{jobs}",
    ]
    started = time.monotonic()
    completed = subprocess.run(
        cmd,
        cwd=str(ROOT),
        env=os.environ.copy(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed_s = round(time.monotonic() - started, 3)
    summary = parse_cargo_test_summary(completed.stdout)
    within_budget = summary["matched"] and summary["test_elapsed_s"] <= budget_s
    passed = (
        completed.returncode == 0
        and summary["matched"]
        and summary["tests_failed"] == 0
        and summary["tests_passed"] >= 2
        and within_budget
    )
    if passed:
        detail = (
            f"Sky Citadel release tests passed ({summary['tests_passed']} passed in "
            f"{summary['test_elapsed_s']:.3f}s <= {budget_s:.2f}s budget)"
        )
    elif completed.returncode == 0 and not within_budget:
        detail = (
            f"Sky Citadel test execution exceeded budget: "
            f"{summary['test_elapsed_s']:.3f}s > {budget_s:.2f}s"
        )
    else:
        detail = (completed.stderr.strip() or completed.stdout.strip())[-500:]
    return {
        "status": "passed" if passed else "failed",
        "passed": passed,
        "profile": "release",
        "elapsed_s": elapsed_s,
        "test_elapsed_s": summary["test_elapsed_s"] if summary["matched"] else None,
        "test_budget_s": budget_s,
        "tests_passed": summary["tests_passed"],
        "tests_failed": summary["tests_failed"],
        "manifest": str(manifest),
        "detail": detail,
    }


def run_image_diff_check(jobs, engine_bin=None):
    """Verify `engine image-diff` on identical, 1-pixel delta, and heatmap PNG cases."""
    started = time.monotonic()
    base_cmd = (
        [str(engine_bin)]
        if engine_bin
        else [
            "cargo",
            "run",
            "--release",
            "-p",
            "engine_cli",
            "--bin",
            "engine",
            "--locked",
            f"-j{jobs}",
            "--",
        ]
    )
    with tempfile.TemporaryDirectory(prefix="perf-smoke-imagediff-") as td:
        tmp = Path(td)
        w, h = 4, 4
        base_rgba = bytearray([40, 80, 120, 255] * (w * h))
        mut_rgba = bytearray(base_rgba)
        idx = (1 * w + 2) * 4
        mut_rgba[idx : idx + 4] = bytes([240, 80, 120, 255])

        from_png = tmp / "from.png"
        to_same = tmp / "same.png"
        to_diff = tmp / "diff.png"
        heatmap = tmp / "heatmap.png"
        from_png.write_bytes(make_rgba_png(w, h, base_rgba))
        to_same.write_bytes(make_rgba_png(w, h, base_rgba))
        to_diff.write_bytes(make_rgba_png(w, h, mut_rgba))

        same_res, _ = cargo_run_json(
            base_cmd
            + [
                "image-diff",
                "--from",
                str(from_png),
                "--to",
                str(to_same),
                "--compact",
            ],
            ROOT,
        )
        diff_res, _ = cargo_run_json(
            base_cmd
            + [
                "image-diff",
                "--from",
                str(from_png),
                "--to",
                str(to_diff),
                "--heatmap",
                str(heatmap),
                "--compact",
            ],
            ROOT,
        )
        hm_ok = heatmap.is_file() and heatmap.read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
        same_ok = bool(same_res and same_res.get("ok") and same_res["result"]["matched"] is True)
        diff_body = diff_res["result"] if (diff_res and diff_res.get("ok")) else {}
        diff_ok = (
            diff_body.get("matched") is False
            and diff_body.get("changed_pixels") == 1
            and diff_body.get("changed_bounds") == {"x": 2, "y": 1, "width": 1, "height": 1}
            and hm_ok
        )
        passed = same_ok and diff_ok
        elapsed_s = round(time.monotonic() - started, 3)
        return {
            "status": "passed" if passed else "failed",
            "passed": passed,
            "elapsed_s": elapsed_s,
            "same_ok": same_ok,
            "diff_ok": diff_ok,
            "heatmap_ok": hm_ok,
        }


def evaluate_script_vm_report(
    report,
    budget_scale=1.0,
    max_step_ms=DEFAULT_SCRIPT_VM_STEP_BUDGET_MS,
    max_eval_us=DEFAULT_SCRIPT_VM_EVAL_BUDGET_US,
    max_cache_misses=DEFAULT_SCRIPT_VM_MAX_CACHE_MISSES,
):
    """Evaluate `script_vm_bench` JSON output against Wave 42 performance and determinism ceilings."""
    if not isinstance(report, dict):
        raise RuntimeError("script_vm_bench did not emit a JSON object")
    required_keys = (
        "step_scripts_ms_median",
        "eval_loop_us_median",
        "cache_misses",
        "deterministic_match",
    )
    missing = [k for k in required_keys if k not in report]
    if missing:
        raise RuntimeError(f"script_vm_bench output missing keys: {', '.join(missing)}")

    step_ms = float(report["step_scripts_ms_median"])
    eval_us = float(report["eval_loop_us_median"])
    cache_misses = int(report["cache_misses"])
    det_match = report["deterministic_match"] is True

    step_budget = round(max_step_ms * budget_scale, 4)
    eval_budget = round(max_eval_us * budget_scale, 4)
    step_ok = step_ms <= step_budget
    eval_ok = eval_us <= eval_budget
    cache_ok = cache_misses <= max_cache_misses
    passed = step_ok and eval_ok and cache_ok and det_match

    failures = []
    if not step_ok:
        failures.append(f"step_scripts_ms_median {step_ms:.4f} > {step_budget:.4f} ms")
    if not eval_ok:
        failures.append(f"eval_loop_us_median {eval_us:.2f} > {eval_budget:.2f} us")
    if not cache_ok:
        failures.append(f"cache_misses {cache_misses} > {max_cache_misses}")
    if not det_match:
        failures.append("deterministic_match != true")

    return {
        "status": "passed" if passed else "failed",
        "passed": passed,
        "step_scripts_ms_median": round(step_ms, 4),
        "step_budget_ms": step_budget,
        "eval_loop_us_median": round(eval_us, 2),
        "eval_budget_us": eval_budget,
        "cache_misses": cache_misses,
        "max_cache_misses": max_cache_misses,
        "cache_hits": int(report.get("cache_hits", 0)),
        "deterministic_match": det_match,
        "failures": failures,
    }


def run_script_vm_check(jobs, budget_scale=1.0, example_path=None):
    """Run release `script_vm_bench` when present, gracefully skipping if absent."""
    target = (
        Path(example_path)
        if example_path is not None
        else ROOT / "crates" / "engine_features" / "examples" / "script_vm_bench.rs"
    )
    if not target.is_file():
        return {
            "status": "skipped",
            "passed": True,
            "elapsed_s": 0.0,
            "reason": f"script_vm_bench example not found at {target}; skipping --check-script-vm",
        }
    cmd = [
        "cargo",
        "run",
        "--release",
        "-p",
        "engine_features",
        "--example",
        "script_vm_bench",
        "--locked",
        f"-j{jobs}",
    ]
    report, elapsed_s = cargo_run_json(cmd, ROOT)
    evaluated = evaluate_script_vm_report(report, budget_scale=budget_scale)
    evaluated["elapsed_s"] = elapsed_s
    return evaluated


def evaluate_canonical_hash_reports(hash_report, scene_digest_report):
    """Evaluate default and `--scene-digest` JSON outputs from `canonical_hash_bench`."""
    failures = []
    if not isinstance(hash_report, dict):
        failures.append("canonical_hash_bench default output is not a JSON object")
        cases_by_name = {}
    else:
        if hash_report.get("passed") is not True:
            failures.append("canonical_hash_bench reported passed != true")
        cases_by_name = {
            str(case.get("name")): case
            for case in hash_report.get("cases", [])
            if isinstance(case, dict)
        }
        for name in _CANONICAL_HASH_REQUIRED_CASES:
            case = cases_by_name.get(name)
            if case is None:
                failures.append(f"canonical_hash_bench missing case '{name}'")
                continue
            if not isinstance(case.get("digest"), str) or not case["digest"]:
                failures.append(f"canonical_hash_bench case '{name}' missing digest")
            samples = case.get("samples", [])
            if not samples:
                failures.append(f"canonical_hash_bench case '{name}' missing samples")
                continue
            by_pair = {}
            for sample in samples:
                pair = sample.get("pair")
                by_pair.setdefault(pair, {})[bool(sample.get("candidate"))] = sample
            for pair, entries in by_pair.items():
                if False not in entries or True not in entries:
                    failures.append(f"canonical_hash_bench case '{name}' incomplete pair {pair}")
                    continue
                base = entries[False]
                cand = entries[True]
                if int(cand["calls"]) > int(base["calls"]) or int(cand["bytes"]) > int(base["bytes"]):
                    failures.append(f"allocation regression in case '{name}' pair {pair}")
                if name in _CANONICAL_HASH_REDUCTION_CASES and int(cand["bytes"]) >= int(base["bytes"]):
                    failures.append(f"no byte reduction in case '{name}' pair {pair}")

    max_scene_calls = 0
    max_scene_bytes = 0
    entity_count = 0
    if not isinstance(scene_digest_report, dict):
        failures.append("canonical_hash_bench --scene-digest output is not a JSON object")
    else:
        if scene_digest_report.get("passed") is not True:
            failures.append("canonical_hash_bench --scene-digest reported passed != true")
        entity_count = int(scene_digest_report.get("entity_count", 0))
        if entity_count <= 0:
            failures.append("canonical_hash_bench --scene-digest entity_count must be > 0")
        rows_by_phase = {
            str(row.get("phase")): row
            for row in scene_digest_report.get("rows", [])
            if isinstance(row, dict)
        }
        for phase in _CANONICAL_HASH_REQUIRED_PHASES:
            row = rows_by_phase.get(phase)
            if row is None:
                failures.append(f"canonical_hash_bench --scene-digest missing phase '{phase}'")
                continue
            calls = int(row.get("calls", entity_count))
            nbytes = int(row.get("bytes", entity_count * 128))
            max_scene_calls = max(max_scene_calls, calls)
            max_scene_bytes = max(max_scene_bytes, nbytes)
            if entity_count > 0 and calls >= entity_count:
                failures.append(f"scene-digest phase '{phase}' calls {calls} >= {entity_count}")
            if entity_count > 0 and nbytes >= entity_count * 128:
                failures.append(
                    f"scene-digest phase '{phase}' bytes {nbytes} >= {entity_count * 128}"
                )
        if "initial" in rows_by_phase and "edited" in rows_by_phase:
            if rows_by_phase["initial"].get("hash") == rows_by_phase["edited"].get("hash"):
                failures.append("scene-digest initial and edited hashes unexpectedly matched")

    passed = len(failures) == 0
    return {
        "status": "passed" if passed else "failed",
        "passed": passed,
        "cases_count": len(cases_by_name),
        "scene_entities": entity_count,
        "max_scene_calls": max_scene_calls,
        "max_scene_bytes": max_scene_bytes,
        "failures": failures,
    }


def run_canonical_hash_check(jobs):
    """Run release `canonical_hash_bench` (default + `--scene-digest`) and verify allocations."""
    base_cmd = [
        "cargo",
        "run",
        "--release",
        "-p",
        "engine_core",
        "--example",
        "canonical_hash_bench",
        "--locked",
        f"-j{jobs}",
    ]
    hash_report, t1 = cargo_run_json(base_cmd, ROOT)
    scene_report, t2 = cargo_run_json(base_cmd + ["--", "--scene-digest"], ROOT)
    evaluated = evaluate_canonical_hash_reports(hash_report, scene_report)
    evaluated["elapsed_s"] = round(t1 + t2, 3)
    return evaluated


def resolve_kiln_binary(explicit_path=None, env=None, root=ROOT):
    """Auto-detect a built `kiln` binary under explicit path, CARGO_TARGET_DIR, or <repo>/target."""
    if explicit_path:
        return Path(explicit_path)
    env_map = env if env is not None else os.environ
    target_dir = env_map.get("CARGO_TARGET_DIR")
    base = Path(target_dir) if target_dir else (Path(root) / "target")
    exe_names = ("kiln.exe", "kiln") if os.name == "nt" else ("kiln", "kiln.exe")
    for profile in ("release", "debug"):
        for name in exe_names:
            candidate = base / profile / name
            if candidate.is_file():
                return candidate
    return base / "debug" / exe_names[0]


def evaluate_agent_ergonomics_report(report):
    """Evaluate `scripts/verify/check-agent-ergonomics.py --json` output into a concise smoke summary."""
    if not isinstance(report, dict):
        return {
            "status": "failed",
            "passed": False,
            "project_count": 0,
            "max_loop_bytes": 0,
            "projects_summary": [],
            "failures": ["agent-ergonomics output is not a JSON object"],
        }
    projects = report.get("projects", [])
    if not isinstance(projects, list) or not projects:
        return {
            "status": "failed",
            "passed": False,
            "project_count": 0,
            "max_loop_bytes": 0,
            "projects_summary": [],
            "failures": ["agent-ergonomics report contains no projects"],
        }
    failures = []
    projects_summary = []
    max_loop_bytes = 0
    all_projects_ok = True
    for proj in projects:
        if not isinstance(proj, dict):
            all_projects_ok = False
            failures.append("malformed project entry")
            continue
        name = str(proj.get("project", "unknown"))
        total_bytes = int(proj.get("total_bytes", 0))
        total_ms = round(float(proj.get("total_ms", 0.0)), 1)
        proj_ok = proj.get("passed") is True
        max_loop_bytes = max(max_loop_bytes, total_bytes)
        projects_summary.append({
            "project": name,
            "total_bytes": total_bytes,
            "total_ms": total_ms,
            "passed": proj_ok,
        })
        if not proj_ok:
            all_projects_ok = False
            for reason in proj.get("failures", []) or ["project loop failed"]:
                failures.append(f"{name}: {reason}")
    passed = report.get("passed") is True and all_projects_ok and len(failures) == 0
    return {
        "status": "passed" if passed else "failed",
        "passed": passed,
        "project_count": len(projects_summary),
        "max_loop_bytes": max_loop_bytes,
        "projects_summary": projects_summary,
        "failures": failures,
    }


def run_agent_ergonomics_check(
    budget_scale=1.0,
    kiln_bin=None,
    require_kiln=False,
    script_path=None,
):
    """Run `scripts/verify/check-agent-ergonomics.py --json`, skipping gracefully if no `kiln` binary exists."""
    script = (
        Path(script_path)
        if script_path is not None
        else ROOT / "scripts" / "verify" / "check-agent-ergonomics.py"
    )
    if not script.is_file():
        return {
            "status": "failed" if require_kiln else "skipped",
            "passed": not require_kiln,
            "elapsed_s": 0.0,
            "reason": f"check-agent-ergonomics.py not found at {script}",
        }
    resolved_kiln = resolve_kiln_binary(kiln_bin)
    if not resolved_kiln.is_file():
        return {
            "status": "failed" if require_kiln else "skipped",
            "passed": not require_kiln,
            "elapsed_s": 0.0,
            "kiln_bin": str(resolved_kiln),
            "reason": (
                f"kiln binary not found at {resolved_kiln}; build with "
                "`cargo build -p engine_cli --bin kiln --locked -j2` or pass --kiln-bin"
            ),
        }
    cmd = [
        sys.executable,
        str(script),
        "--kiln",
        str(resolved_kiln),
        "--budget-scale",
        str(budget_scale),
        "--json",
    ]
    started = time.monotonic()
    completed = subprocess.run(
        cmd,
        cwd=str(ROOT),
        env=os.environ.copy(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed_s = round(time.monotonic() - started, 3)
    try:
        raw_report = json.loads(completed.stdout.strip() or "{}")
    except json.JSONDecodeError as exc:
        return {
            "status": "failed",
            "passed": False,
            "elapsed_s": elapsed_s,
            "kiln_bin": str(resolved_kiln),
            "project_count": 0,
            "max_loop_bytes": 0,
            "projects_summary": [],
            "failures": [f"invalid JSON from check-agent-ergonomics.py: {exc}"],
        }
    evaluated = evaluate_agent_ergonomics_report(raw_report)
    if completed.returncode != 0 and evaluated["passed"]:
        evaluated["passed"] = False
        evaluated["status"] = "failed"
        evaluated["failures"].append(f"check-agent-ergonomics.py exited {completed.returncode}")
    evaluated["elapsed_s"] = elapsed_s
    evaluated["kiln_bin"] = str(resolved_kiln)
    return evaluated


def format_table(
    rows,
    invariants,
    wasm_report,
    timings_s,
    passed,
    neon_swarm_report=None,
    image_diff_report=None,
    sky_citadel_report=None,
    script_vm_report=None,
    canonical_hash_report=None,
    agent_ergonomics_report=None,
):
    """Render a concise ASCII summary table for terminal output."""
    lines = []
    lines.append("Release Performance Smoke Gate")
    lines.append("=" * 84)
    lines.append(
        f"{'Metric':<42} {'Measured':>12} {'Budget':>12} {'Headroom':>10} {'Status':>6}"
    )
    lines.append("-" * 84)
    for row in rows:
        unit = row["unit"]
        meas_str = f"{row['measured']:.4f} {unit}" if unit == "ms" else f"{row['measured']:.1f} {unit}"
        bud_str = f"{row['budget']:.2f} {unit}" if unit == "ms" else f"{row['budget']:.1f} {unit}"
        headroom = f"{row['headroom_x']:.2f}x" if row["headroom_x"] is not None else "inf"
        status = "PASS" if row["passed"] else "FAIL"
        lines.append(
            f"{row['metric']:<42} {meas_str:>12} {bud_str:>12} {headroom:>10} {status:>6}"
        )
    lines.append("-" * 84)
    for inv in invariants:
        status = "PASS" if inv["passed"] else "FAIL"
        lines.append(f"[invariant] {inv['name']:<32} {inv['detail']:<33} {status:>6}")
    if wasm_report is not None:
        lines.append("-" * 84)
        if wasm_report["status"] == "skipped":
            lines.append(f"[wasm-size] SKIP ({wasm_report['path']} not found)")
        elif "raw_bytes" in wasm_report:
            status = "PASS" if wasm_report["passed"] else "FAIL"
            raw_mib = wasm_report["raw_mib"]
            gz_mib = wasm_report["gzip9_mib"]
            raw_lim = wasm_report["raw_budget_bytes"] / (1024 * 1024)
            gz_lim = wasm_report["gzip9_budget_bytes"] / (1024 * 1024)
            lines.append(
                f"[wasm-size] raw={wasm_report['raw_bytes']:,} B ({raw_mib:.2f} / {raw_lim:.1f} MiB), "
                f"gzip-9={wasm_report['gzip9_bytes']:,} B ({gz_mib:.2f} / {gz_lim:.1f} MiB)  {status}"
            )
        else:
            lines.append(f"[wasm-size] FAIL ({wasm_report.get('reason', 'missing')})")
    if neon_swarm_report is not None:
        status = "PASS" if neon_swarm_report["passed"] else "FAIL"
        lines.append(
            f"[neon-swarm] {neon_swarm_report['status'].upper()} "
            f"({neon_swarm_report['elapsed_s']:.1f}s)  {status}"
        )
    if sky_citadel_report is not None:
        status = "PASS" if sky_citadel_report["passed"] else "FAIL"
        test_s = sky_citadel_report.get("test_elapsed_s")
        budget_s = sky_citadel_report.get("test_budget_s", DEFAULT_SKY_CITADEL_TEST_BUDGET_S)
        test_str = f"{test_s:.3f}s/{budget_s:.2f}s" if test_s is not None else "n/a"
        lines.append(
            f"[sky-citadel] {sky_citadel_report['status'].upper()} "
            f"(tests={sky_citadel_report.get('tests_passed', 0)} passed, "
            f"exec={test_str}, total={sky_citadel_report['elapsed_s']:.1f}s)  {status}"
        )
    if image_diff_report is not None:
        status = "PASS" if image_diff_report["passed"] else "FAIL"
        lines.append(
            f"[image-diff] {image_diff_report['status'].upper()} "
            f"(same={image_diff_report['same_ok']}, diff={image_diff_report['diff_ok']}, "
            f"heatmap={image_diff_report['heatmap_ok']})  {status}"
        )
    if script_vm_report is not None:
        if script_vm_report["status"] == "skipped":
            lines.append(f"[script-vm] SKIP ({script_vm_report.get('reason', 'absent')})")
        else:
            status = "PASS" if script_vm_report["passed"] else "FAIL"
            lines.append(
                f"[script-vm] step={script_vm_report['step_scripts_ms_median']:.4f}/"
                f"{script_vm_report['step_budget_ms']:.2f} ms, "
                f"eval={script_vm_report['eval_loop_us_median']:.1f}/"
                f"{script_vm_report['eval_budget_us']:.1f} us, "
                f"misses={script_vm_report['cache_misses']}/"
                f"{script_vm_report['max_cache_misses']}, "
                f"det={script_vm_report['deterministic_match']}  {status}"
            )
    if canonical_hash_report is not None:
        status = "PASS" if canonical_hash_report["passed"] else "FAIL"
        lines.append(
            f"[canonical-hash] cases={canonical_hash_report['cases_count']}, "
            f"scene={canonical_hash_report['scene_entities']} entities "
            f"(max {canonical_hash_report['max_scene_calls']} calls / "
            f"{canonical_hash_report['max_scene_bytes']} B)  {status}"
        )
    if agent_ergonomics_report is not None:
        if agent_ergonomics_report["status"] == "skipped":
            lines.append(
                f"[agent-ergonomics] SKIP ({agent_ergonomics_report.get('reason', 'kiln absent')})"
            )
        else:
            status = "PASS" if agent_ergonomics_report["passed"] else "FAIL"
            proj_parts = ", ".join(
                f"{p['project']}={p['total_bytes'] / 1024.0:.1f} KiB"
                for p in agent_ergonomics_report.get("projects_summary", [])
            )
            lines.append(
                f"[agent-ergonomics] projects={agent_ergonomics_report['project_count']} "
                f"({proj_parts or 'none'})  {status}"
            )
    lines.append("=" * 84)
    timing_parts = ", ".join(f"{k}={v:.1f}s" for k, v in timings_s.items())
    overall = "PASS" if passed else "FAIL"
    lines.append(f"Result: {overall} ({timing_parts})")
    return "\n".join(lines)


def run_benchmarks(jobs):
    """Execute the three release microbenchmarks and collect parsed metrics."""
    timings_s = {}

    horde_cmd = [
        "cargo", "run", "--release", "-p", "engine_features",
        "--example", "horde_bench", "--locked", f"-j{jobs}",
        "--", "--mode", "entities", "--counts", "500,4000",
    ]
    horde_json, timings_s["horde_bench"] = cargo_run_json(horde_cmd, ROOT)
    horde_metrics, invariants = extract_horde_metrics(horde_json)

    with tempfile.TemporaryDirectory(prefix="perf-smoke-runtime-") as tmp_root:
        out_dir = Path(tmp_root) / "report"
        runtime_cmd = [
            "cargo", "run", "--release", "-p", "engine_features",
            "--example", "runtime_hotpaths_bench", "--locked", f"-j{jobs}",
            "--", "--output", str(out_dir),
        ]
        _, timings_s["runtime_hotpaths_bench"] = cargo_run_json(runtime_cmd, ROOT)
        runtime_report_path = out_dir / "report.json"
        if not runtime_report_path.is_file():
            raise RuntimeError(f"Expected runtime report at {runtime_report_path}")
        runtime_json = json.loads(runtime_report_path.read_text(encoding="utf-8"))
        runtime_metrics = extract_runtime_metrics(runtime_json)

    bignum_cmd = [
        "cargo", "run", "--release", "-p", "engine_numeric",
        "--example", "bignum_bench", "--locked", f"-j{jobs}",
    ]
    bignum_json, timings_s["bignum_bench"] = cargo_run_json(bignum_cmd, ROOT)
    bignum_metrics = extract_bignum_metrics(bignum_json)

    metrics = {}
    metrics.update(horde_metrics)
    metrics.update(runtime_metrics)
    metrics.update(bignum_metrics)
    return metrics, invariants, timings_s


def self_test():
    """Verify parsers, budget checks, and Wasm size inspection without invoking Cargo."""
    sample_horde = {
        "passed": True,
        "cases": [
            {
                "entities": 500,
                "policy_label": "full",
                "tick_ms": {"median_ms": 0.15},
                "phases_ms": {"presentation": {"median_ms": 0.027}},
                "presentation_receipt": {"modifiers_run_last_step": 0, "full_rebuilt_last_step": 0},
                "matches_full_state": True,
            },
            {
                "entities": 500,
                "policy_label": "periodic_300",
                "tick_ms": {"median_ms": 0.082},
                "phases_ms": {"presentation": {"median_ms": 0.020}},
                "presentation_receipt": {"modifiers_run_last_step": 0, "full_rebuilt_last_step": 0},
                "matches_full_state": True,
            },
            {
                "entities": 4000,
                "policy_label": "full",
                "tick_ms": {"median_ms": 1.631},
                "phases_ms": {"presentation": {"median_ms": 0.345}},
                "presentation_receipt": {"modifiers_run_last_step": 0, "full_rebuilt_last_step": 0},
                "matches_full_state": True,
            },
            {
                "entities": 4000,
                "policy_label": "periodic_300",
                "tick_ms": {"median_ms": 0.687},
                "phases_ms": {"presentation": {"median_ms": 0.204}},
                "presentation_receipt": {"modifiers_run_last_step": 0, "full_rebuilt_last_step": 0},
                "matches_full_state": True,
            },
        ],
    }
    sample_runtime = {
        "results": {
            "1000": {
                "complete_tick": {"median_ms": 0.0983},
                "profiled_phases": {"world_validation": {"median_ms": 0.0316}},
            },
            "1000_hierarchy": {
                "complete_tick": {"median_ms": 0.5539},
            },
        }
    }
    sample_bignum = {
        "checked_add": 14.5,
        "checked_mul": 7.8,
        "checked_div": 17.5,
        "checked_powi": 48.2,
        "pow_f64": 227.3,
    }
    h_metrics, invariants = extract_horde_metrics(sample_horde)
    metrics = {
        **h_metrics,
        **extract_runtime_metrics(sample_runtime),
        **extract_bignum_metrics(sample_bignum),
    }
    rows, ok = evaluate_checks(metrics, invariants)
    assert ok and len(rows) == len(DEFAULT_BUDGETS), "Healthy sample must pass"

    regressed = dict(metrics)
    regressed["horde.4000.periodic_300.tick_ms"] = 4.5
    _, ok_bad = evaluate_checks(regressed, invariants)
    assert not ok_bad, "Regressed horde metric must fail"

    with tempfile.TemporaryDirectory() as td:
        missing = inspect_wasm_size(Path(td) / "missing.wasm", 1024, 1024, require_wasm=False)
        assert missing["status"] == "skipped" and missing["passed"]
        missing_req = inspect_wasm_size(Path(td) / "missing.wasm", 1024, 1024, require_wasm=True)
        assert missing_req["status"] == "failed" and not missing_req["passed"]
        fake = Path(td) / "engine_web.wasm"
        fake.write_bytes(b"\x00asm\x01\x00\x00\x00" + b"A" * 2048)
        present = inspect_wasm_size(fake, 4096, 512, require_wasm=True)
        assert present["passed"] and present["raw_bytes"] == 2056
        over = inspect_wasm_size(fake, 100, 512, require_wasm=True)
        assert not over["passed"]

    png_bytes = make_rgba_png(2, 2, bytes([10, 20, 30, 255] * 4))
    assert png_bytes.startswith(b"\x89PNG\r\n\x1a\n")
    assert png_bytes.endswith(b"\x00\x00\x00\x00IEND\xaeB`\x82")
    parsed_ok = parse_cargo_test_summary(
        "running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; "
        "0 filtered out; finished in 0.04s\n"
    )
    assert parsed_ok["matched"] and parsed_ok["tests_passed"] == 2 and parsed_ok["tests_failed"] == 0
    assert abs(parsed_ok["test_elapsed_s"] - 0.04) < 1e-6

    table = format_table(
        rows,
        invariants,
        None,
        {"horde_bench": 1.0},
        True,
        neon_swarm_report={"status": "passed", "passed": True, "elapsed_s": 0.5},
        sky_citadel_report={
            "status": "passed",
            "passed": True,
            "elapsed_s": 1.2,
            "test_elapsed_s": 0.04,
            "test_budget_s": DEFAULT_SKY_CITADEL_TEST_BUDGET_S,
            "tests_passed": 2,
            "tests_failed": 0,
        },
        image_diff_report={
            "status": "passed",
            "passed": True,
            "elapsed_s": 0.2,
            "same_ok": True,
            "diff_ok": True,
            "heatmap_ok": True,
        },
        script_vm_report={
            "status": "passed",
            "passed": True,
            "step_scripts_ms_median": 0.42,
            "step_budget_ms": 2.0,
            "eval_loop_us_median": 48.5,
            "eval_budget_us": 250.0,
            "cache_misses": 64,
            "max_cache_misses": 64,
            "deterministic_match": True,
        },
        canonical_hash_report={
            "status": "passed",
            "passed": True,
            "cases_count": 5,
            "scene_entities": 256,
            "max_scene_calls": 12,
            "max_scene_bytes": 4096,
        },
        agent_ergonomics_report={
            "status": "passed",
            "passed": True,
            "project_count": 2,
            "max_loop_bytes": 36147,
            "projects_summary": [
                {"project": "examples/sky-citadel", "total_bytes": 36147, "total_ms": 620.0, "passed": True},
                {"project": "examples/neon-swarm", "total_bytes": 34406, "total_ms": 590.0, "passed": True},
            ],
        },
    )
    assert "[neon-swarm]" in table and "[sky-citadel]" in table and "[image-diff]" in table
    assert "[script-vm]" in table and "[canonical-hash]" in table and "[agent-ergonomics]" in table

    # Wave 42 self-tests: Script VM benchmark & canonical_hash_bench evaluation
    svm_ok = evaluate_script_vm_report(
        {
            "step_scripts_ms_median": 0.45,
            "eval_loop_us_median": 52.0,
            "cache_hits": 1280,
            "cache_misses": 64,
            "deterministic_match": True,
        }
    )
    assert svm_ok["passed"] and svm_ok["status"] == "passed" and not svm_ok["failures"]

    svm_slow_step = evaluate_script_vm_report(
        {
            "step_scripts_ms_median": 2.5,
            "eval_loop_us_median": 50.0,
            "cache_misses": 64,
            "deterministic_match": True,
        }
    )
    assert not svm_slow_step["passed"] and any("step_scripts_ms_median" in f for f in svm_slow_step["failures"])

    svm_slow_eval = evaluate_script_vm_report(
        {
            "step_scripts_ms_median": 0.5,
            "eval_loop_us_median": 300.0,
            "cache_misses": 64,
            "deterministic_match": True,
        }
    )
    assert not svm_slow_eval["passed"] and any("eval_loop_us_median" in f for f in svm_slow_eval["failures"])

    svm_bad_cache = evaluate_script_vm_report(
        {
            "step_scripts_ms_median": 0.5,
            "eval_loop_us_median": 50.0,
            "cache_misses": 128,
            "deterministic_match": True,
        }
    )
    assert not svm_bad_cache["passed"] and any("cache_misses" in f for f in svm_bad_cache["failures"])

    svm_nondet = evaluate_script_vm_report(
        {
            "step_scripts_ms_median": 0.5,
            "eval_loop_us_median": 50.0,
            "cache_misses": 64,
            "deterministic_match": False,
        }
    )
    assert not svm_nondet["passed"] and any("deterministic_match" in f for f in svm_nondet["failures"])

    with tempfile.TemporaryDirectory() as td:
        svm_skip = run_script_vm_check(1, example_path=Path(td) / "absent.rs")
        assert svm_skip["status"] == "skipped" and svm_skip["passed"]

    sample_ch_default = {
        "passed": True,
        "cases": [
            {
                "name": name,
                "digest": f"hash-{name}",
                "samples": [
                    {"pair": 0, "candidate": False, "calls": 10, "bytes": 1024, "elapsed_ms": [0.1]},
                    {
                        "pair": 0,
                        "candidate": True,
                        "calls": 2,
                        "bytes": 256 if name in _CANONICAL_HASH_REDUCTION_CASES else 1024,
                        "elapsed_ms": [0.05],
                    },
                ],
            }
            for name in _CANONICAL_HASH_REQUIRED_CASES
        ],
    }
    sample_ch_scene = {
        "passed": True,
        "entity_count": 256,
        "rows": [
            {"phase": "initial", "tick": 0, "hash": "h0", "calls": 8, "bytes": 2048},
            {"phase": "edited", "tick": 0, "hash": "h1", "calls": 8, "bytes": 2048},
            {"phase": "stepped", "tick": 1, "hash": "h2", "calls": 10, "bytes": 2560},
        ],
    }
    ch_ok = evaluate_canonical_hash_reports(sample_ch_default, sample_ch_scene)
    assert ch_ok["passed"] and ch_ok["cases_count"] == 5 and ch_ok["max_scene_calls"] == 10

    bad_scene = dict(sample_ch_scene)
    bad_scene["rows"] = [
        {"phase": "initial", "tick": 0, "hash": "h0", "calls": 300, "bytes": 2048},
        {"phase": "edited", "tick": 0, "hash": "h1", "calls": 8, "bytes": 2048},
        {"phase": "stepped", "tick": 1, "hash": "h2", "calls": 10, "bytes": 2560},
    ]
    ch_regressed = evaluate_canonical_hash_reports(sample_ch_default, bad_scene)
    assert not ch_regressed["passed"] and any("calls" in f for f in ch_regressed["failures"])

    # Wave 44 self-tests: Agent ergonomics integration
    ae_ok = evaluate_agent_ergonomics_report(
        {
            "passed": True,
            "projects": [
                {
                    "project": "examples/sky-citadel",
                    "total_bytes": 36147,
                    "total_ms": 610.0,
                    "passed": True,
                    "failures": [],
                },
                {
                    "project": "examples/neon-swarm",
                    "total_bytes": 34406,
                    "total_ms": 580.0,
                    "passed": True,
                    "failures": [],
                },
            ],
        }
    )
    assert ae_ok["passed"] and ae_ok["project_count"] == 2 and ae_ok["max_loop_bytes"] == 36147

    ae_fail = evaluate_agent_ergonomics_report(
        {
            "passed": False,
            "projects": [
                {
                    "project": "examples/sky-citadel",
                    "total_bytes": 70000,
                    "total_ms": 610.0,
                    "passed": False,
                    "failures": ["loop_bytes 70000 > 65536"],
                }
            ],
        }
    )
    assert not ae_fail["passed"] and any("loop_bytes" in f for f in ae_fail["failures"])

    with tempfile.TemporaryDirectory() as td:
        ae_skip = run_agent_ergonomics_check(
            kiln_bin=Path(td) / "missing-kiln", require_kiln=False
        )
        assert ae_skip["status"] == "skipped" and ae_skip["passed"]
        ae_req_fail = run_agent_ergonomics_check(
            kiln_bin=Path(td) / "missing-kiln", require_kiln=True
        )
        assert ae_req_fail["status"] == "failed" and not ae_req_fail["passed"]

    parsed_all = parse_args(
        [
            "--check-all-showcases",
            "--check-script-vm",
            "--check-canonical-hash",
            "--check-agent-ergonomics",
            "--require-kiln",
        ]
    )
    assert parsed_all.check_all_showcases
    assert parsed_all.check_neon_swarm and parsed_all.check_sky_citadel
    assert parsed_all.check_script_vm and parsed_all.check_canonical_hash
    assert parsed_all.check_agent_ergonomics and parsed_all.require_kiln

    print("check-perf-smoke self-test: PASS")
    return 0


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description="Run release microbenchmark regression smoke gate."
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON report on stdout instead of a table.",
    )
    parser.add_argument(
        "--check-wasm-size",
        action="store_true",
        help="Report and check raw + gzip -9 size of engine_web.wasm if present.",
    )
    parser.add_argument(
        "--require-wasm",
        action="store_true",
        help="With --check-wasm-size, fail if engine_web.wasm has not been built.",
    )
    parser.add_argument(
        "--wasm-path",
        type=str,
        default=None,
        help="Explicit path to engine_web.wasm for --check-wasm-size.",
    )
    parser.add_argument(
        "--wasm-max-raw-bytes",
        type=int,
        default=DEFAULT_WASM_MAX_RAW_BYTES,
        help=f"Maximum raw Wasm size in bytes (default: {DEFAULT_WASM_MAX_RAW_BYTES}).",
    )
    parser.add_argument(
        "--wasm-max-gzip-bytes",
        type=int,
        default=DEFAULT_WASM_MAX_GZIP_BYTES,
        help=f"Maximum gzip -9 Wasm size in bytes (default: {DEFAULT_WASM_MAX_GZIP_BYTES}).",
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=2,
        help="Cargo -j parallelism passed to release builds (default: 2).",
    )
    parser.add_argument(
        "--budget-scale",
        type=float,
        default=1.0,
        help="Multiplier applied to all timing budgets (default: 1.0).",
    )
    parser.add_argument(
        "--check-neon-swarm",
        action="store_true",
        help="Run examples/neon-swarm/game deterministic swarm, parallel ECS, and WGSL shader tests.",
    )
    parser.add_argument(
        "--check-sky-citadel",
        action="store_true",
        help="Run release examples/sky-citadel/game 3D atmosphere, Script VM, and checkpoint tests.",
    )
    parser.add_argument(
        "--check-all-showcases",
        action="store_true",
        help="Shorthand for --check-neon-swarm --check-sky-citadel.",
    )
    parser.add_argument(
        "--sky-citadel-max-test-s",
        type=float,
        default=DEFAULT_SKY_CITADEL_TEST_BUDGET_S,
        help=(
            "Maximum release test execution time in seconds for --check-sky-citadel "
            f"(default: {DEFAULT_SKY_CITADEL_TEST_BUDGET_S})."
        ),
    )
    parser.add_argument(
        "--check-image-diff",
        action="store_true",
        help="Run engine image-diff regression self-check on synthetic PNG captures.",
    )
    parser.add_argument(
        "--engine-bin",
        type=str,
        default=None,
        help="Optional prebuilt engine CLI binary path for --check-image-diff.",
    )
    parser.add_argument(
        "--check-script-vm",
        action="store_true",
        help="Run release engine_features script_vm_bench and check step/eval/cache/determinism ceilings.",
    )
    parser.add_argument(
        "--check-canonical-hash",
        action="store_true",
        help="Run release engine_core canonical_hash_bench (default + --scene-digest) allocation checks.",
    )
    parser.add_argument(
        "--check-agent-ergonomics",
        action="store_true",
        help="Run scripts/verify/check-agent-ergonomics.py --json against workspace examples.",
    )
    parser.add_argument(
        "--kiln-bin",
        type=str,
        default=None,
        help="Optional prebuilt kiln binary path for --check-agent-ergonomics.",
    )
    parser.add_argument(
        "--require-kiln",
        action="store_true",
        help="With --check-agent-ergonomics, fail if no built kiln binary is found.",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in parser/budget unit checks without running Cargo.",
    )
    args = parser.parse_args(argv)
    if args.check_all_showcases:
        args.check_neon_swarm = True
        args.check_sky_citadel = True
    return args


def main(argv=None):
    args = parse_args(argv)
    if args.self_test:
        return self_test()
    if args.jobs < 1:
        print("Error: --jobs must be >= 1", file=sys.stderr)
        return 2
    if args.budget_scale <= 0:
        print("Error: --budget-scale must be > 0", file=sys.stderr)
        return 2

    try:
        metrics, invariants, timings_s = run_benchmarks(args.jobs)
        rows, passed = evaluate_checks(metrics, invariants, budget_scale=args.budget_scale)
    except Exception as exc:
        print(f"check-perf-smoke error: {exc}", file=sys.stderr)
        return 1

    wasm_report = None
    if args.check_wasm_size:
        wasm_path = resolve_wasm_path(args.wasm_path)
        wasm_report = inspect_wasm_size(
            wasm_path,
            max_raw_bytes=args.wasm_max_raw_bytes,
            max_gzip_bytes=args.wasm_max_gzip_bytes,
            require_wasm=args.require_wasm,
        )
        if not wasm_report["passed"]:
            passed = False

    neon_swarm_report = None
    if args.check_neon_swarm:
        neon_swarm_report = run_neon_swarm_check(args.jobs)
        timings_s["neon_swarm"] = neon_swarm_report["elapsed_s"]
        if not neon_swarm_report["passed"]:
            passed = False

    sky_citadel_report = None
    if args.check_sky_citadel:
        sky_citadel_report = run_sky_citadel_check(
            args.jobs,
            budget_scale=args.budget_scale,
            max_test_s=args.sky_citadel_max_test_s,
        )
        timings_s["sky_citadel"] = sky_citadel_report["elapsed_s"]
        if not sky_citadel_report["passed"]:
            passed = False

    image_diff_report = None
    if args.check_image_diff:
        try:
            image_diff_report = run_image_diff_check(args.jobs, engine_bin=args.engine_bin)
        except Exception as exc:
            image_diff_report = {
                "status": "failed",
                "passed": False,
                "elapsed_s": 0.0,
                "same_ok": False,
                "diff_ok": False,
                "heatmap_ok": False,
                "error": str(exc),
            }
        timings_s["image_diff"] = image_diff_report["elapsed_s"]
        if not image_diff_report["passed"]:
            passed = False

    script_vm_report = None
    if args.check_script_vm:
        try:
            script_vm_report = run_script_vm_check(args.jobs, budget_scale=args.budget_scale)
        except Exception as exc:
            script_vm_report = {
                "status": "failed",
                "passed": False,
                "elapsed_s": 0.0,
                "step_scripts_ms_median": 0.0,
                "step_budget_ms": round(DEFAULT_SCRIPT_VM_STEP_BUDGET_MS * args.budget_scale, 4),
                "eval_loop_us_median": 0.0,
                "eval_budget_us": round(DEFAULT_SCRIPT_VM_EVAL_BUDGET_US * args.budget_scale, 4),
                "cache_misses": 0,
                "max_cache_misses": DEFAULT_SCRIPT_VM_MAX_CACHE_MISSES,
                "deterministic_match": False,
                "error": str(exc),
            }
        timings_s["script_vm"] = script_vm_report["elapsed_s"]
        if not script_vm_report["passed"]:
            passed = False

    canonical_hash_report = None
    if args.check_canonical_hash:
        try:
            canonical_hash_report = run_canonical_hash_check(args.jobs)
        except Exception as exc:
            canonical_hash_report = {
                "status": "failed",
                "passed": False,
                "elapsed_s": 0.0,
                "cases_count": 0,
                "scene_entities": 0,
                "max_scene_calls": 0,
                "max_scene_bytes": 0,
                "error": str(exc),
            }
        timings_s["canonical_hash"] = canonical_hash_report["elapsed_s"]
        if not canonical_hash_report["passed"]:
            passed = False

    agent_ergonomics_report = None
    if args.check_agent_ergonomics:
        try:
            agent_ergonomics_report = run_agent_ergonomics_check(
                budget_scale=args.budget_scale,
                kiln_bin=args.kiln_bin or args.engine_bin,
                require_kiln=args.require_kiln,
            )
        except Exception as exc:
            agent_ergonomics_report = {
                "status": "failed",
                "passed": False,
                "elapsed_s": 0.0,
                "project_count": 0,
                "max_loop_bytes": 0,
                "projects_summary": [],
                "error": str(exc),
            }
        timings_s["agent_ergonomics"] = agent_ergonomics_report["elapsed_s"]
        if not agent_ergonomics_report["passed"]:
            passed = False

    if args.json:
        payload = {
            "passed": passed,
            "profile": "release",
            "budget_scale": args.budget_scale,
            "checks": rows,
            "invariants": invariants,
            "timings_s": timings_s,
        }
        if wasm_report is not None:
            payload["wasm_size"] = wasm_report
        if neon_swarm_report is not None:
            payload["neon_swarm"] = neon_swarm_report
        if sky_citadel_report is not None:
            payload["sky_citadel"] = sky_citadel_report
        if image_diff_report is not None:
            payload["image_diff"] = image_diff_report
        if script_vm_report is not None:
            payload["script_vm"] = script_vm_report
        if canonical_hash_report is not None:
            payload["canonical_hash"] = canonical_hash_report
        if agent_ergonomics_report is not None:
            payload["agent_ergonomics"] = agent_ergonomics_report
        print(json.dumps(payload, indent=2))
    else:
        print(
            format_table(
                rows,
                invariants,
                wasm_report,
                timings_s,
                passed,
                neon_swarm_report=neon_swarm_report,
                image_diff_report=image_diff_report,
                sky_citadel_report=sky_citadel_report,
                script_vm_report=script_vm_report,
                canonical_hash_report=canonical_hash_report,
                agent_ergonomics_report=agent_ergonomics_report,
            )
        )

    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
