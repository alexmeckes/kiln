#!/usr/bin/env python3
"""Unified parallel runner for Kiln's Python verification scripts under scripts/verify/."""
from __future__ import annotations

import argparse
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import time
from typing import Callable, Iterable, List, Optional, Sequence, TextIO

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_JOBS = max(1, min(4, os.cpu_count() or 1))


@dataclass(frozen=True)
class VerifyCheck:
    id: str
    script: str
    tier: str
    description: str
    args: tuple[str, ...] = ()

    @property
    def path(self) -> Path:
        return REPO_ROOT / self.script


@dataclass
class CheckResult:
    check: VerifyCheck
    passed: bool
    returncode: int
    elapsed_s: float
    stdout: str
    stderr: str
    timed_out: bool = False
    error: Optional[str] = None


VERIFY_CHECKS: tuple[VerifyCheck, ...] = (
    VerifyCheck(
        id="verify-game",
        script="scripts/verify/check-verify-game.py",
        tier="fast",
        description="Game verification orchestration failure paths (no compiler/browser)",
    ),
    VerifyCheck(
        id="build-storage",
        script="scripts/verify/check-build-storage.py",
        tier="fast",
        description="Generated artifact cleanup, retention, and deletion guards (no compilation)",
    ),
    VerifyCheck(
        id="performance-campaign-summary",
        script="scripts/verify/check-performance-campaign-summary.py",
        tier="fast",
        description="Performance campaign summary regression checks (pure Python)",
    ),
    VerifyCheck(
        id="debug-workflow",
        script="scripts/verify/check-debug-workflow.py",
        tier="full",
        description="Black-box debug workflow acceptance (requires debug_faults example)",
    ),
    VerifyCheck(
        id="debug-world-workflow",
        script="scripts/verify/check-debug-world-workflow.py",
        tier="full",
        description="Campaign debugger world acceptance (requires debug_faults example)",
    ),
    VerifyCheck(
        id="agent-workflow",
        script="scripts/verify/check-agent-workflow.py",
        tier="full",
        description="Agent discovery, authorship, and export via MCP (requires engine_cli + web/pkg)",
    ),
    VerifyCheck(
        id="project-workflow",
        script="scripts/verify/check-project-workflow.py",
        tier="full",
        description="Independent generated project and cache isolation (requires engine_cli)",
    ),
    VerifyCheck(
        id="agent-ergonomics",
        script="scripts/verify/check-agent-ergonomics.py",
        tier="full",
        description="Zero-compile AI agent ergonomics benchmark (requires engine_cli)",
    ),
)


def positive_int(raw: str) -> int:
    try:
        value = int(raw)
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"expected positive integer, got {raw!r}") from exc
    if value < 1:
        raise argparse.ArgumentTypeError(f"expected integer >= 1, got {value}")
    return value


def positive_float(raw: str) -> float:
    try:
        value = float(raw)
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"expected positive number, got {raw!r}") from exc
    if value <= 0:
        raise argparse.ArgumentTypeError(f"expected number > 0, got {value}")
    return value


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Run Kiln Python verification scripts in parallel with buffered output and timing summaries.",
    )
    parser.add_argument(
        "--tier",
        choices=("fast", "full"),
        default="fast",
        help="Suite tier: fast (zero-compile pure Python checks) or full (fast + built-CLI checks). Default: fast.",
    )
    parser.add_argument(
        "--jobs",
        "-j",
        type=positive_int,
        default=DEFAULT_JOBS,
        help=f"Maximum concurrent verification scripts (default: {DEFAULT_JOBS}).",
    )
    parser.add_argument(
        "--filter",
        action="append",
        default=[],
        metavar="SUBSTR",
        help="Only run checks matching SUBSTR in id, script, or description (repeatable or comma-separated).",
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="Print selected checks and exit without running them.",
    )
    parser.add_argument(
        "--fail-fast",
        action="store_true",
        help="Stop scheduling remaining checks after the first failure.",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="Print buffered stdout/stderr for passing checks as well as failures.",
    )
    parser.add_argument(
        "--timeout",
        type=positive_float,
        default=None,
        metavar="SECONDS",
        help="Optional per-script timeout in seconds.",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        metavar="PATH",
        help="Optional file path to write a machine-readable JSON timing/result summary.",
    )
    return parser


def normalize_filters(raw_filters: Iterable[str]) -> List[str]:
    result: List[str] = []
    for raw in raw_filters:
        for part in raw.split(","):
            cleaned = part.strip()
            if cleaned:
                result.append(cleaned)
    return result


def select_checks(
    checks: Sequence[VerifyCheck],
    *,
    tier: str = "fast",
    filters: Sequence[str] = (),
) -> List[VerifyCheck]:
    if tier == "fast":
        selected = [item for item in checks if item.tier == "fast"]
    elif tier == "full":
        selected = list(checks)
    else:
        raise ValueError(f"Unsupported tier: {tier!r}")
    needles = [needle.lower() for needle in normalize_filters(filters)]
    if not needles:
        return selected
    matched: List[VerifyCheck] = []
    for item in selected:
        haystack = f"{item.id} {item.script} {item.description}".lower()
        if any(needle in haystack for needle in needles):
            matched.append(item)
    return matched


def run_one_check(
    check: VerifyCheck,
    *,
    cwd: Path = REPO_ROOT,
    python_executable: str = sys.executable,
    timeout: Optional[float] = None,
) -> CheckResult:
    script_path = Path(check.script)
    if not script_path.is_absolute():
        script_path = cwd / script_path
    cmd = [python_executable, str(script_path), *check.args]
    started = time.monotonic()
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd),
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        elapsed = time.monotonic() - started
        return CheckResult(
            check=check,
            passed=proc.returncode == 0,
            returncode=proc.returncode,
            elapsed_s=elapsed,
            stdout=proc.stdout or "",
            stderr=proc.stderr or "",
        )
    except subprocess.TimeoutExpired as exc:
        elapsed = time.monotonic() - started
        out = exc.stdout.decode("utf-8", errors="replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        err = exc.stderr.decode("utf-8", errors="replace") if isinstance(exc.stderr, bytes) else (exc.stderr or "")
        return CheckResult(
            check=check,
            passed=False,
            returncode=124,
            elapsed_s=elapsed,
            stdout=out,
            stderr=err,
            timed_out=True,
            error=f"timed out after {timeout:.1f}s" if timeout is not None else "timed out",
        )
    except OSError as exc:
        elapsed = time.monotonic() - started
        return CheckResult(
            check=check,
            passed=False,
            returncode=1,
            elapsed_s=elapsed,
            stdout="",
            stderr="",
            error=str(exc),
        )


def _emit_buffered_output(result: CheckResult, stdout_stream: TextIO, stderr_stream: TextIO) -> None:
    out = result.stdout.rstrip()
    err = result.stderr.rstrip()
    if out:
        print(out, file=stdout_stream, flush=True)
    if err:
        print(err, file=stderr_stream, flush=True)


def run_suite(
    checks: Sequence[VerifyCheck],
    *,
    jobs: int = DEFAULT_JOBS,
    fail_fast: bool = False,
    verbose: bool = False,
    timeout: Optional[float] = None,
    cwd: Path = REPO_ROOT,
    python_executable: str = sys.executable,
    runner: Optional[Callable[[VerifyCheck], CheckResult]] = None,
    stdout_stream: TextIO = sys.stdout,
    stderr_stream: TextIO = sys.stderr,
) -> tuple[List[CheckResult], float]:
    total = len(checks)
    concurrency = max(1, min(jobs, total))
    execute = runner or (
        lambda item: run_one_check(
            item,
            cwd=cwd,
            python_executable=python_executable,
            timeout=timeout,
        )
    )
    io_lock = threading.Lock()
    results: List[CheckResult] = []
    started = time.monotonic()

    pending_iter = iter(checks)
    stop_scheduling = False
    completed = 0

    with ThreadPoolExecutor(max_workers=concurrency) as pool:
        in_flight = {}

        def submit_next() -> bool:
            if stop_scheduling:
                return False
            try:
                item = next(pending_iter)
            except StopIteration:
                return False
            in_flight[pool.submit(execute, item)] = item
            return True

        for _ in range(concurrency):
            if not submit_next():
                break

        while in_flight:
            done, _ = wait(in_flight.keys(), return_when=FIRST_COMPLETED)
            for future in done:
                in_flight.pop(future)
                result = future.result()
                results.append(result)
                completed += 1
                if result.passed:
                    status = "PASS"
                elif result.timed_out:
                    status = "TIMEOUT"
                else:
                    status = f"FAIL (exit {result.returncode})"
                line = f"[{status}] ({completed}/{total}) {result.check.id} ({result.elapsed_s:.2f}s)"
                with io_lock:
                    if result.passed:
                        print(line, file=stdout_stream, flush=True)
                        if verbose:
                            _emit_buffered_output(result, stdout_stream, stderr_stream)
                    else:
                        print(line, file=stderr_stream, flush=True)
                        if result.error:
                            print(f"  error: {result.error}", file=stderr_stream, flush=True)
                        _emit_buffered_output(result, stderr_stream, stderr_stream)
                if not result.passed and fail_fast:
                    stop_scheduling = True
                if not stop_scheduling:
                    submit_next()

    return results, time.monotonic() - started


def format_summary_payload(
    results: Sequence[CheckResult],
    *,
    selected_count: int,
    wall_elapsed_s: float,
    jobs: int,
    tier: str,
) -> dict:
    passed = [r for r in results if r.passed]
    failed = [r for r in results if not r.passed]
    cumulative_s = sum(r.elapsed_s for r in results)
    return {
        "tier": tier,
        "jobs": jobs,
        "selected": selected_count,
        "executed": len(results),
        "passed": len(passed),
        "failed": len(failed),
        "wall_elapsed_s": round(wall_elapsed_s, 3),
        "cumulative_elapsed_s": round(cumulative_s, 3),
        "results": [
            {
                "id": r.check.id,
                "script": r.check.script,
                "tier": r.check.tier,
                "passed": r.passed,
                "returncode": r.returncode,
                "elapsed_s": round(r.elapsed_s, 3),
                "timed_out": r.timed_out,
                "error": r.error,
            }
            for r in results
        ],
    }


def main(
    argv: Optional[Sequence[str]] = None,
    *,
    checks: Sequence[VerifyCheck] = VERIFY_CHECKS,
    cwd: Path = REPO_ROOT,
    stdout_stream: TextIO = sys.stdout,
    stderr_stream: TextIO = sys.stderr,
) -> int:
    parser = build_parser()
    try:
        args = parser.parse_args(argv)
    except SystemExit as exc:
        return int(exc.code) if isinstance(exc.code, int) else 2

    selected = select_checks(checks, tier=args.tier, filters=args.filter)
    if not selected:
        filters_label = ", ".join(repr(item) for item in normalize_filters(args.filter))
        print(
            f"No verification checks matched tier={args.tier} filter(s): {filters_label}",
            file=stderr_stream,
            flush=True,
        )
        return 2

    if args.list:
        for item in selected:
            print(
                f"{item.id:30s} [{item.tier:4s}] {item.script}",
                file=stdout_stream,
                flush=True,
            )
        return 0

    concurrency = min(args.jobs, len(selected))
    print(
        f"Running {len(selected)} verification checks [tier={args.tier}, jobs={concurrency}]...",
        file=stdout_stream,
        flush=True,
    )

    results, wall_elapsed_s = run_suite(
        selected,
        jobs=concurrency,
        fail_fast=args.fail_fast,
        verbose=args.verbose,
        timeout=args.timeout,
        cwd=cwd,
        stdout_stream=stdout_stream,
        stderr_stream=stderr_stream,
    )

    passed = [r for r in results if r.passed]
    failed = [r for r in results if not r.passed]
    cumulative_s = sum(r.elapsed_s for r in results)
    speedup = (cumulative_s / wall_elapsed_s) if wall_elapsed_s > 0 else 1.0
    slowest = sorted(results, key=lambda r: r.elapsed_s, reverse=True)[:5]

    print("\n--- Verify suite summary ---", file=stdout_stream, flush=True)
    print(
        f"Result: {len(passed)} passed, {len(failed)} failed ({len(results)}/{len(selected)} executed)",
        file=stdout_stream,
        flush=True,
    )
    print(
        f"Timing: {wall_elapsed_s:.2f}s wall-clock ({cumulative_s:.2f}s cumulative, {speedup:.2f}x parallelism, {concurrency} workers)",
        file=stdout_stream,
        flush=True,
    )
    print("Slowest checks:", file=stdout_stream, flush=True)
    for item in slowest:
        print(f"  {item.elapsed_s:6.2f}s  {item.check.id}", file=stdout_stream, flush=True)

    if args.json_out is not None:
        payload = format_summary_payload(
            results,
            selected_count=len(selected),
            wall_elapsed_s=wall_elapsed_s,
            jobs=concurrency,
            tier=args.tier,
        )
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")

    if failed:
        print("\nFailed verification checks:", file=stderr_stream, flush=True)
        for item in failed:
            reason = item.error if item.error else f"exit {item.returncode}"
            print(
                f"  - {item.check.id} ({reason}, {item.elapsed_s:.2f}s)",
                file=stderr_stream,
                flush=True,
            )
        return failed[0].returncode or 1

    print(f"\nAll {len(passed)} verification checks passed.", file=stdout_stream, flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
