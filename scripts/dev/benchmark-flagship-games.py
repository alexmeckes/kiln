#!/usr/bin/env python3
"""Release full-stack benchmark wrapper & budget guardrail for Kiln flagship games.

Builds and runs `engine_cli_sim`'s `flagship_fullstack_bench` example in `--release`,
formats a Markdown summary table, supports saving/comparing JSON baselines for
regression detection, and enforces release performance budgets.

Zero external dependencies (Python 3 stdlib only).
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent.parent

DEFAULT_TICKS = 240
DEFAULT_WARMUP = 30
DEFAULT_MAX_REGRESSION_PCT = 15.0

# Conservative, machine-portable release performance budgets for flagship games
# (under the shipping release validation policy `periodic:300`).
# Each metric is an upper bound (except `min_ticks_per_sec`).
DEFAULT_BUDGETS: dict[str, float] = {
    "max_cold_load_ms": 250.0,
    "max_step_p50_ms": 2.0,
    "max_step_p95_ms": 6.0,
    "max_fast_state_hash_us": 5000.0,
    "max_fast_snapshot_us": 2000.0,
    "max_fast_restore_us": 2000.0,
    "min_ticks_per_sec": 300.0,
}

# (metric_key, noise_floor_abs) for baseline regression detection.
REGRESSION_METRICS: tuple[tuple[str, float], ...] = (
    ("step_p50_ms", 0.005),
    ("step_p95_ms", 0.010),
    ("step_mean_ms", 0.005),
    ("cold_load_ms", 0.25),
    ("allocs_per_tick", 2.0),
    ("fast_state_hash_us", 15.0),
    ("fast_snapshot_us", 15.0),
    ("fast_restore_us", 15.0),
)


def format_markdown_table(report: dict[str, Any]) -> str:
    """Format a flagship benchmark JSON report as a GitHub-Flavored Markdown table."""
    games = report.get("games", [])
    headers = [
        "Game",
        "Mode",
        "Entities",
        "Cold Load (ms)",
        "Step P50 (ms)",
        "Step P95 (ms)",
        "Ticks/s",
        "Allocs/tick",
        "Bytes/tick",
        "Fast Hash (µs)",
        "Full Hash (µs)",
        "Hash Speedup",
        "Snapshot (µs)",
        "Restore (µs)",
        "Deterministic",
    ]
    lines = [
        "| " + " | ".join(headers) + " |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |",
    ]
    for g in games:
        det = "PASS" if g.get("deterministic_verified") else "FAIL"
        row = [
            f"`{g['game']}`",
            str(g.get("mode", "")),
            f"{int(g.get('entity_count', 0))}",
            f"{float(g.get('cold_load_ms', 0.0)):.3f}",
            f"{float(g.get('step_p50_ms', 0.0)):.4f}",
            f"{float(g.get('step_p95_ms', 0.0)):.4f}",
            f"{float(g.get('ticks_per_sec', 0.0)):,.1f}",
            f"{float(g.get('allocs_per_tick', 0.0)):.2f}",
            f"{float(g.get('bytes_per_tick', 0.0)):,.1f}",
            f"{float(g.get('fast_state_hash_us', 0.0)):.2f}",
            f"{float(g.get('state_hash_us', 0.0)):.2f}",
            f"{float(g.get('fast_state_hash_speedup', 0.0)):.2f}x",
            f"{float(g.get('fast_snapshot_us', 0.0)):.2f}",
            f"{float(g.get('fast_restore_us', 0.0)):.2f}",
            det,
        ]
        lines.append("| " + " | ".join(row) + " |")
    return "\n".join(lines)


def compare_reports(
    current: dict[str, Any],
    baseline: dict[str, Any],
    max_regression_pct: float = DEFAULT_MAX_REGRESSION_PCT,
) -> list[dict[str, Any]]:
    """Return structured regression findings comparing `current` against `baseline`."""
    base_by_game = {g["game"]: g for g in baseline.get("games", [])}
    findings: list[dict[str, Any]] = []
    for cur in current.get("games", []):
        game_id = cur["game"]
        if not cur.get("deterministic_verified", False):
            findings.append(
                {
                    "game": game_id,
                    "metric": "deterministic_verified",
                    "baseline": True,
                    "current": False,
                    "pct_change": None,
                    "message": f"{game_id}: deterministic verification failed",
                }
            )
        base = base_by_game.get(game_id)
        if base is None:
            continue
        for metric, noise_floor in REGRESSION_METRICS:
            base_val = float(base.get(metric, 0.0))
            cur_val = float(cur.get(metric, 0.0))
            if base_val <= 0.0:
                continue
            delta = cur_val - base_val
            if delta <= noise_floor:
                continue
            pct = (delta / base_val) * 100.0
            if pct > max_regression_pct:
                findings.append(
                    {
                        "game": game_id,
                        "metric": metric,
                        "baseline": base_val,
                        "current": cur_val,
                        "pct_change": round(pct, 2),
                        "message": (
                            f"{game_id}: {metric} regressed +{pct:.1f}% "
                            f"({base_val} -> {cur_val}, limit +{max_regression_pct:.1f}%)"
                        ),
                    }
                )
    return findings


def check_budgets(
    report: dict[str, Any],
    budgets: dict[str, float] | None = None,
) -> list[dict[str, Any]]:
    """Check every game against absolute release performance budgets."""
    limits = dict(DEFAULT_BUDGETS)
    if budgets:
        limits.update(budgets)

    violations: list[dict[str, Any]] = []
    games = report.get("games", [])
    if not games:
        violations.append(
            {
                "game": "<suite>",
                "metric": "games",
                "message": "Benchmark report contains zero games",
            }
        )
        return violations

    for g in games:
        game_id = g["game"]
        if not g.get("deterministic_verified", False):
            violations.append(
                {
                    "game": game_id,
                    "metric": "deterministic_verified",
                    "message": f"{game_id}: deterministic reproducibility check failed",
                }
            )
        upper_checks = (
            ("cold_load_ms", "max_cold_load_ms"),
            ("step_p50_ms", "max_step_p50_ms"),
            ("step_p95_ms", "max_step_p95_ms"),
            ("fast_state_hash_us", "max_fast_state_hash_us"),
            ("fast_snapshot_us", "max_fast_snapshot_us"),
            ("fast_restore_us", "max_fast_restore_us"),
        )
        for metric, budget_key in upper_checks:
            val = float(g.get(metric, 0.0))
            limit = limits[budget_key]
            if val > limit:
                violations.append(
                    {
                        "game": game_id,
                        "metric": metric,
                        "value": val,
                        "limit": limit,
                        "message": f"{game_id}: {metric}={val:.4f} exceeded budget {limit:.4f}",
                    }
                )
        tps = float(g.get("ticks_per_sec", 0.0))
        min_tps = limits["min_ticks_per_sec"]
        if tps < min_tps:
            violations.append(
                {
                    "game": game_id,
                    "metric": "ticks_per_sec",
                    "value": tps,
                    "limit": min_tps,
                    "message": f"{game_id}: ticks_per_sec={tps:.1f} fell below minimum {min_tps:.1f}",
                }
            )
    return violations


def format_comparison_markdown(
    current: dict[str, Any], baseline: dict[str, Any]
) -> str:
    """Format a compact baseline-vs-current Markdown delta table."""
    base_by_game = {g["game"]: g for g in baseline.get("games", [])}
    lines = [
        "| Game | Step P50 Δ | Step P95 Δ | Allocs/tick Δ | Fast Hash Δ | Snapshot Δ | Restore Δ | Hash Parity |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | :---: |",
    ]

    def fmt_delta(cur_v: float, base_v: float) -> str:
        if base_v <= 0.0:
            return "n/a"
        pct = ((cur_v - base_v) / base_v) * 100.0
        sign = "+" if pct >= 0.0 else ""
        return f"{sign}{pct:.1f}%"

    for cur in current.get("games", []):
        game_id = cur["game"]
        base = base_by_game.get(game_id)
        if base is None:
            lines.append(f"| `{game_id}` | new | new | new | new | new | new | n/a |")
            continue
        same_hash = (
            cur.get("final_state_hash") == base.get("final_state_hash")
            and cur.get("final_fast_state_hash") == base.get("final_fast_state_hash")
        )
        row = [
            f"`{game_id}`",
            fmt_delta(float(cur["step_p50_ms"]), float(base["step_p50_ms"])),
            fmt_delta(float(cur["step_p95_ms"]), float(base["step_p95_ms"])),
            fmt_delta(float(cur["allocs_per_tick"]), float(base["allocs_per_tick"])),
            fmt_delta(
                float(cur["fast_state_hash_us"]), float(base["fast_state_hash_us"])
            ),
            fmt_delta(
                float(cur["fast_snapshot_us"]), float(base["fast_snapshot_us"])
            ),
            fmt_delta(float(cur["fast_restore_us"]), float(base["fast_restore_us"])),
            "EXACT" if same_hash else "CHANGED",
        ]
        lines.append("| " + " | ".join(row) + " |")
    return "\n".join(lines)


def build_release_binary(repo_root: Path, target_dir: Path | None) -> Path:
    """Compile `flagship_fullstack_bench` in `--release` with lean build hygiene."""
    env = os.environ.copy()
    env["CARGO_PROFILE_DEV_DEBUG"] = "0"
    env["CARGO_PROFILE_TEST_DEBUG"] = "0"
    env["CARGO_INCREMENTAL"] = "0"

    effective_target = (
        target_dir
        if target_dir is not None
        else Path(env.get("CARGO_TARGET_DIR", str(repo_root / "target")))
    )
    cmd = [
        "cargo",
        "build",
        "--release",
        "-p",
        "engine_cli_sim",
        "--example",
        "flagship_fullstack_bench",
        "--target-dir",
        str(effective_target),
        "--locked",
        "--offline",
    ]
    subprocess.run(cmd, cwd=repo_root, env=env, check=True)
    exe_name = (
        "flagship_fullstack_bench.exe"
        if os.name == "nt"
        else "flagship_fullstack_bench"
    )
    binary = effective_target / "release" / "examples" / exe_name
    if not binary.is_file():
        raise FileNotFoundError(f"Expected built benchmark binary at {binary}")
    return binary


def run_benchmark(
    binary: Path,
    repo_root: Path,
    ticks: int,
    warmup: int,
    games: str | None,
    validation: str = "auto",
) -> dict[str, Any]:
    """Execute `flagship_fullstack_bench` and return its parsed JSON report."""
    cmd = [
        str(binary),
        "--ticks",
        str(ticks),
        "--warmup",
        str(warmup),
        "--validation",
        validation,
        "--repo-root",
        str(repo_root),
        "--json",
        "-",
    ]
    if games:
        cmd.extend(["--games", games])
    completed = subprocess.run(
        cmd, cwd=repo_root, capture_output=True, text=True, check=False
    )
    if completed.returncode != 0:
        detail = completed.stderr.strip() or completed.stdout.strip()
        raise RuntimeError(
            f"flagship_fullstack_bench exited with status {completed.returncode}: {detail}"
        )
    return json.loads(completed.stdout)


def self_test() -> dict[str, Any]:
    """Run fast, deterministic unit tests with zero external dependencies."""
    sample_base = {
        "schema_version": 1,
        "engine_version": "generic-kernel-v3",
        "profile": "release",
        "warmup_ticks": 30,
        "measured_ticks": 240,
        "games": [
            {
                "game": "ember-vault",
                "display_name": "Ember Vault",
                "scene_path": "examples/ember-vault/scenes/main.scene.json",
                "mode": "scripted",
                "entity_count": 50,
                "engine_component_kinds": 13,
                "stripped_custom_components": [],
                "seed": 19,
                "warmup_ticks": 30,
                "measured_ticks": 240,
                "cold_load_ms": 4.2,
                "step_p50_ms": 0.1200,
                "step_p95_ms": 0.1800,
                "step_mean_ms": 0.1250,
                "ticks_per_sec": 8000.0,
                "allocs_per_tick": 12.0,
                "bytes_per_tick": 1024.0,
                "presentation_ref_entities": 44,
                "fast_state_hash_us": 25.0,
                "state_hash_us": 140.0,
                "fast_state_hash_speedup": 5.6,
                "fast_snapshot_us": 42.0,
                "fast_restore_us": 58.0,
                "final_state_hash": "a" * 64,
                "final_fast_state_hash": "b" * 64,
                "deterministic_verified": True,
            },
            {
                "game": "action-game",
                "display_name": "Signal Run (action-game)",
                "scene_path": "examples/action-game/scenes/main.scene.json",
                "mode": "engine_scene",
                "entity_count": 111,
                "engine_component_kinds": 26,
                "stripped_custom_components": ["signal.campaign@1"],
                "seed": 17,
                "warmup_ticks": 30,
                "measured_ticks": 240,
                "cold_load_ms": 11.5,
                "step_p50_ms": 0.3500,
                "step_p95_ms": 0.4800,
                "step_mean_ms": 0.3600,
                "ticks_per_sec": 2777.8,
                "allocs_per_tick": 4.0,
                "bytes_per_tick": 512.0,
                "presentation_ref_entities": 95,
                "fast_state_hash_us": 35.0,
                "state_hash_us": 280.0,
                "fast_state_hash_speedup": 8.0,
                "fast_snapshot_us": 85.0,
                "fast_restore_us": 110.0,
                "final_state_hash": "c" * 64,
                "final_fast_state_hash": "d" * 64,
                "deterministic_verified": True,
            },
        ],
    }

    cases = 0

    # 1. Markdown table formatting includes all games and key columns.
    md = format_markdown_table(sample_base)
    assert "| `ember-vault` | scripted | 50 |" in md, md
    assert "| `action-game` | engine_scene | 111 |" in md, md
    assert "5.60x" in md and "8.00x" in md, md
    assert "PASS" in md, md
    cases += 1

    # 2. Identical baseline comparison passes with zero findings.
    assert compare_reports(sample_base, sample_base, 15.0) == []
    cases += 1

    # 3. Small noise below absolute floor does not trigger false regression.
    noisy = json.loads(json.dumps(sample_base))
    noisy["games"][0]["step_p50_ms"] = 0.1240  # +0.004ms < 0.005ms noise floor
    noisy["games"][0]["allocs_per_tick"] = 13.5  # +1.5 < 2.0 noise floor
    assert compare_reports(noisy, sample_base, 1.0) == []
    cases += 1

    # 4. Real regression above threshold and noise floor is caught.
    regressed = json.loads(json.dumps(sample_base))
    regressed["games"][0]["step_p50_ms"] = 0.1800  # +50%
    regressed["games"][1]["fast_snapshot_us"] = 140.0  # +64.7%
    findings = compare_reports(regressed, sample_base, 15.0)
    assert len(findings) == 2, findings
    assert {(f["game"], f["metric"]) for f in findings} == {
        ("ember-vault", "step_p50_ms"),
        ("action-game", "fast_snapshot_us"),
    }
    cases += 1

    # 5. Comparison markdown shows percentage deltas and exact hash parity.
    delta_md = format_comparison_markdown(regressed, sample_base)
    assert "+50.0%" in delta_md and "+64.7%" in delta_md and "EXACT" in delta_md
    cases += 1

    # 6. Budget guardrails pass on healthy report and reject violations.
    assert check_budgets(sample_base) == []
    over_budget = json.loads(json.dumps(sample_base))
    over_budget["games"][0]["step_p50_ms"] = 3.5
    over_budget["games"][1]["deterministic_verified"] = False
    over_budget["games"][1]["ticks_per_sec"] = 250.0
    violations = check_budgets(over_budget)
    assert len(violations) == 3, violations
    cases += 1

    # 7. Save/load baseline round-trip via filesystem.
    with tempfile.TemporaryDirectory(prefix="kiln-flagship-bench-test-") as tmp:
        out = Path(tmp) / "baseline.json"
        out.write_text(json.dumps(sample_base, indent=2) + "\n", encoding="utf-8")
        loaded = json.loads(out.read_text(encoding="utf-8"))
        assert compare_reports(loaded, sample_base, 5.0) == []
    cases += 1

    return {"passed": True, "self_test_cases": cases}


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--games",
        default=None,
        help="Comma-separated subset of flagship games to benchmark",
    )
    parser.add_argument(
        "--ticks",
        type=int,
        default=DEFAULT_TICKS,
        help=f"Measured ticks per game (default: {DEFAULT_TICKS})",
    )
    parser.add_argument(
        "--warmup",
        type=int,
        default=DEFAULT_WARMUP,
        help=f"Warmup ticks per game (default: {DEFAULT_WARMUP})",
    )
    parser.add_argument(
        "--validation",
        default="auto",
        help="Validation policy: auto (default: for_build / periodic:300 in release), full, or periodic:N",
    )
    parser.add_argument(
        "--target-dir",
        type=Path,
        default=None,
        help="Optional Cargo target directory",
    )
    parser.add_argument(
        "--binary",
        type=Path,
        default=None,
        help="Path to pre-built flagship_fullstack_bench binary (skips cargo build)",
    )
    parser.add_argument(
        "--json",
        type=Path,
        default=None,
        help="Write structured JSON report to this path",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Write formatted Markdown summary table to this path",
    )
    parser.add_argument(
        "--save-baseline",
        type=Path,
        default=None,
        help="Save this run's JSON report as a baseline file",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        default=None,
        help="Compare this run against a saved baseline JSON report",
    )
    parser.add_argument(
        "--max-regression-pct",
        type=float,
        default=DEFAULT_MAX_REGRESSION_PCT,
        help=f"Max allowed regression percentage vs --baseline (default: {DEFAULT_MAX_REGRESSION_PCT})",
    )
    parser.add_argument(
        "--check-budgets",
        action="store_true",
        help="Fail non-zero if any game violates absolute release performance budgets",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run fast stdlib unit tests without compiling or executing Rust benchmarks",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.self_test:
        res = self_test()
        print(
            f"Flagship benchmark wrapper self-test: PASS ({res['self_test_cases']} cases)"
        )
        return 0

    binary = (
        args.binary
        if args.binary is not None
        else build_release_binary(ROOT, args.target_dir)
    )
    report = run_benchmark(
        binary=binary,
        repo_root=ROOT,
        ticks=args.ticks,
        warmup=args.warmup,
        games=args.games,
        validation=args.validation,
    )

    if args.json is not None:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.save_baseline is not None:
        args.save_baseline.parent.mkdir(parents=True, exist_ok=True)
        args.save_baseline.write_text(
            json.dumps(report, indent=2) + "\n", encoding="utf-8"
        )

    md_table = format_markdown_table(report)
    print(md_table)

    if args.markdown_out is not None:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(md_table + "\n", encoding="utf-8")

    exit_code = 0

    if args.check_budgets:
        violations = check_budgets(report)
        if violations:
            print("\nBUDGET VIOLATIONS:", file=sys.stderr)
            for v in violations:
                print(f"  - {v['message']}", file=sys.stderr)
            exit_code = 1
        else:
            print("\nBudget check: PASS (all flagship games within release budgets)")

    if args.baseline is not None:
        baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
        print("\nBaseline Delta:")
        print(format_comparison_markdown(report, baseline))
        findings = compare_reports(report, baseline, args.max_regression_pct)
        if findings:
            print("\nREGRESSIONS DETECTED:", file=sys.stderr)
            for f in findings:
                print(f"  - {f['message']}", file=sys.stderr)
            exit_code = 1
        else:
            print(
                f"\nBaseline comparison: PASS (<= +{args.max_regression_pct:.1f}% threshold)"
            )

    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
