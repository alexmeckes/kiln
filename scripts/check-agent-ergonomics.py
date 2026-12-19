#!/usr/bin/env python3
"""Measured AI agent-friendliness benchmark for Kiln's zero-compile CLI workflow.

Measures Kiln's real zero-compile agent onboarding and inspection loop against
real workspace example projects (`examples/sky-citadel`, `examples/neon-swarm`):
  1. `kiln --compact context --project <DIR>`
  2. `kiln --compact health --project <DIR>`
  3. `kiln --compact scene-tree --project <DIR>`
  4. `kiln --compact budget --project <DIR>`
  5. `kiln --compact asset-audit --project <DIR>`
  6. `kiln --compact validate-scenes --project <DIR>`
  7. `kiln --compact find --project <DIR>`
  8. `kiln --compact schema`

Enforces:
  - Exit code 0 and valid JSON `{ "ok": true, ... }` envelope across all commands
  - Compact payload size <= per-command ceiling (default 16 KiB)
  - Full onboarding loop payload <= loop ceiling (default 64 KiB) per project
  - Per-command wall-clock latency <= zero-compile latency ceiling (default 2500 ms)

Zero external dependencies (Python 3 stdlib only). Supports `--kiln <PATH>`,
`--projects`, `--budget-scale`, `--json`, and instant `--self-test` (< 0.1s).
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

DEFAULT_PROJECTS = ("examples/sky-citadel", "examples/neon-swarm")
DEFAULT_MAX_CMD_BYTES = 16 * 1024     # 16 KiB per project-scoped compact agent command
DEFAULT_MAX_SCHEMA_BYTES = 32 * 1024  # 32 KiB for the full built-in component schema catalog
DEFAULT_MAX_LOOP_BYTES = 64 * 1024    # 64 KiB full 8-command onboarding loop
DEFAULT_MAX_CMD_MS = 2500.0           # 2.5s generous zero-compile wall-clock ceiling

AGENT_LOOP_SPECS = (
    ("context", True),
    ("health", True),
    ("scene-tree", True),
    ("budget", True),
    ("asset-audit", True),
    ("validate-scenes", True),
    ("find", True),
    ("schema", False),
)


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


def build_command_args(kiln_bin, command_name, project_dir=None):
    """Build argv for one compact zero-compile agent command."""
    cmd = [str(kiln_bin), "--compact", command_name]
    if project_dir is not None:
        cmd.extend(["--project", str(project_dir)])
    return cmd


def evaluate_command_sample(
    project_label,
    command_name,
    returncode,
    stdout_text,
    elapsed_ms,
    max_cmd_bytes=DEFAULT_MAX_CMD_BYTES,
    max_cmd_ms=DEFAULT_MAX_CMD_MS,
):
    """Validate exit code, JSON envelope, payload byte budget, and latency for one command."""
    raw_bytes = len((stdout_text or "").encode("utf-8"))
    json_valid = False
    envelope_ok = False
    parse_error = None
    try:
        parsed = json.loads(stdout_text or "")
        json_valid = isinstance(parsed, dict)
        envelope_ok = bool(json_valid and parsed.get("ok") is True)
    except (ValueError, TypeError) as exc:
        parse_error = str(exc)

    exit_ok = returncode == 0
    bytes_ok = raw_bytes <= max_cmd_bytes
    latency_ok = elapsed_ms <= max_cmd_ms
    passed = exit_ok and json_valid and envelope_ok and bytes_ok and latency_ok

    failures = []
    if not exit_ok:
        failures.append(f"exit_code={returncode}")
    if not json_valid:
        failures.append(f"invalid_json={parse_error or 'not an object'}")
    elif not envelope_ok:
        failures.append("envelope.ok != true")
    if not bytes_ok:
        failures.append(f"bytes {raw_bytes} > {max_cmd_bytes}")
    if not latency_ok:
        failures.append(f"latency {elapsed_ms:.1f}ms > {max_cmd_ms:.1f}ms")

    return {
        "project": project_label,
        "command": command_name,
        "returncode": returncode,
        "json_valid": json_valid,
        "envelope_ok": envelope_ok,
        "bytes": raw_bytes,
        "max_bytes": max_cmd_bytes,
        "elapsed_ms": round(float(elapsed_ms), 2),
        "max_ms": round(float(max_cmd_ms), 2),
        "passed": passed,
        "failures": failures,
    }


def evaluate_project_loop(
    project_label,
    samples,
    max_loop_bytes=DEFAULT_MAX_LOOP_BYTES,
):
    """Aggregate per-command samples for one project and enforce the full-loop byte ceiling."""
    total_bytes = sum(int(s["bytes"]) for s in samples)
    total_ms = round(sum(float(s["elapsed_ms"]) for s in samples), 2)
    commands_passed = all(bool(s["passed"]) for s in samples)
    loop_bytes_ok = total_bytes <= max_loop_bytes
    passed = commands_passed and loop_bytes_ok and len(samples) == len(AGENT_LOOP_SPECS)
    failures = []
    if len(samples) != len(AGENT_LOOP_SPECS):
        failures.append(f"expected {len(AGENT_LOOP_SPECS)} commands, got {len(samples)}")
    if not loop_bytes_ok:
        failures.append(f"loop_bytes {total_bytes} > {max_loop_bytes}")
    for sample in samples:
        for reason in sample.get("failures", []):
            failures.append(f"{sample['command']}: {reason}")
    return {
        "project": project_label,
        "total_bytes": total_bytes,
        "max_loop_bytes": max_loop_bytes,
        "total_ms": total_ms,
        "command_count": len(samples),
        "passed": passed,
        "failures": failures,
        "commands": samples,
    }


def run_project_loop(
    kiln_bin,
    project_rel,
    max_cmd_bytes=DEFAULT_MAX_CMD_BYTES,
    max_loop_bytes=DEFAULT_MAX_LOOP_BYTES,
    max_cmd_ms=DEFAULT_MAX_CMD_MS,
):
    """Execute all 8 zero-compile compact commands against one project directory."""
    project_path = (ROOT / project_rel).resolve()
    if not project_path.is_dir():
        raise RuntimeError(f"Project directory not found: {project_path}")

    samples = []
    schema_scale = max_cmd_bytes / float(DEFAULT_MAX_CMD_BYTES)
    max_schema_bytes = max(max_cmd_bytes, int(round(DEFAULT_MAX_SCHEMA_BYTES * schema_scale)))
    for cmd_name, needs_project in AGENT_LOOP_SPECS:
        argv = build_command_args(kiln_bin, cmd_name, project_path if needs_project else None)
        started = time.monotonic()
        completed = subprocess.run(
            argv,
            cwd=str(ROOT),
            env=os.environ.copy(),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        elapsed_ms = (time.monotonic() - started) * 1000.0
        cmd_ceiling = max_schema_bytes if cmd_name == "schema" else max_cmd_bytes
        samples.append(
            evaluate_command_sample(
                project_rel,
                cmd_name,
                completed.returncode,
                completed.stdout,
                elapsed_ms,
                max_cmd_bytes=cmd_ceiling,
                max_cmd_ms=max_cmd_ms,
            )
        )
    return evaluate_project_loop(project_rel, samples, max_loop_bytes=max_loop_bytes)


def format_table(project_reports, kiln_bin, passed):
    """Render a crisp ASCII summary table for terminal output."""
    lines = [
        "Kiln Agent-Friendliness Benchmark (Zero-Compile Compact Loop)",
        f"Binary: {kiln_bin}",
        "=" * 86,
        f"{'Project':<22} {'Command':<16} {'Bytes':>10} {'Ceiling':>10} {'Time':>10} {'Status':>8}",
        "-" * 86,
    ]
    for report in project_reports:
        for sample in report["commands"]:
            status = "PASS" if sample["passed"] else "FAIL"
            lines.append(
                f"{report['project']:<22} {sample['command']:<16} "
                f"{sample['bytes']:>8} B {sample['max_bytes']:>8} B "
                f"{sample['elapsed_ms']:>7.1f} ms {status:>8}"
            )
        loop_status = "PASS" if report["passed"] else "FAIL"
        lines.append(
            f"{report['project']:<22} {'[TOTAL LOOP]':<16} "
            f"{report['total_bytes']:>8} B {report['max_loop_bytes']:>8} B "
            f"{report['total_ms']:>7.1f} ms {loop_status:>8}"
        )
        lines.append("-" * 86)
    lines.append(f"Result: {'PASS' if passed else 'FAIL'}")
    return "\n".join(lines)


def self_test():
    """Verify binary discovery, payload/latency budgets, failure paths, and table output (<0.1s)."""
    with tempfile.TemporaryDirectory(prefix="agent-ergo-test-") as td:
        root = Path(td)
        dbg = root / "target" / "debug"
        dbg.mkdir(parents=True)
        exe = "kiln.exe" if os.name == "nt" else "kiln"
        (dbg / exe).write_bytes(b"fake")
        found = resolve_kiln_binary(env={}, root=root)
        assert found == dbg / exe, f"expected debug binary, got {found}"

        rel = root / "target" / "release"
        rel.mkdir(parents=True)
        (rel / exe).write_bytes(b"fake-rel")
        found_rel = resolve_kiln_binary(env={}, root=root)
        assert found_rel == rel / exe, "release binary should be preferred over debug"

    cmd_with_proj = build_command_args("kiln", "health", "examples/sky-citadel")
    assert cmd_with_proj == ["kiln", "--compact", "health", "--project", "examples/sky-citadel"]
    cmd_schema = build_command_args("kiln", "schema", None)
    assert cmd_schema == ["kiln", "--compact", "schema"]

    ok_json = json.dumps({"ok": True, "result": {"status": "ok"}})
    healthy = [
        evaluate_command_sample("examples/sky-citadel", name, 0, ok_json, 42.5)
        for name, _ in AGENT_LOOP_SPECS
    ]
    loop_ok = evaluate_project_loop("examples/sky-citadel", healthy)
    assert loop_ok["passed"] and loop_ok["command_count"] == 8
    assert loop_ok["total_bytes"] == len(ok_json.encode("utf-8")) * 8

    # Failure cases: non-zero exit, invalid JSON, ok:false, oversized payload, slow command
    bad_exit = evaluate_command_sample("p", "health", 1, ok_json, 10.0)
    assert not bad_exit["passed"] and any("exit_code=1" in f for f in bad_exit["failures"])

    bad_json = evaluate_command_sample("p", "health", 0, "{broken", 10.0)
    assert not bad_json["passed"] and any("invalid_json" in f for f in bad_json["failures"])

    bad_env = evaluate_command_sample("p", "health", 0, '{"ok":false}', 10.0)
    assert not bad_env["passed"] and any("envelope.ok" in f for f in bad_env["failures"])

    huge_json = json.dumps({"ok": True, "result": {"blob": "x" * 20000}})
    bad_bytes = evaluate_command_sample("p", "context", 0, huge_json, 10.0, max_cmd_bytes=16384)
    assert not bad_bytes["passed"] and any("bytes" in f for f in bad_bytes["failures"])

    bad_lat = evaluate_command_sample("p", "context", 0, ok_json, 5000.0, max_cmd_ms=2500.0)
    assert not bad_lat["passed"] and any("latency" in f for f in bad_lat["failures"])

    loop_over = evaluate_project_loop("examples/sky-citadel", healthy, max_loop_bytes=10)
    assert not loop_over["passed"] and any("loop_bytes" in f for f in loop_over["failures"])

    table = format_table([loop_ok], "target/release/kiln", True)
    assert "examples/sky-citadel" in table and "[TOTAL LOOP]" in table and "Result: PASS" in table

    parsed_args = parse_args(["--json", "--budget-scale", "1.5", "--projects", "examples/sky-citadel"])
    assert parsed_args.json and parsed_args.budget_scale == 1.5
    assert parsed_args.projects == ["examples/sky-citadel"]

    print("check-agent-ergonomics self-test: PASS")
    return 0


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description="Benchmark Kiln's zero-compile AI agent CLI workflow."
    )
    parser.add_argument(
        "--kiln",
        type=str,
        default=None,
        help="Path to built kiln binary (auto-detected in target/release or target/debug).",
    )
    parser.add_argument(
        "--projects",
        type=str,
        default=",".join(DEFAULT_PROJECTS),
        help="Comma-separated project paths relative to repo root.",
    )
    parser.add_argument(
        "--max-cmd-bytes",
        type=int,
        default=DEFAULT_MAX_CMD_BYTES,
        help=f"Per-command compact payload byte ceiling (default: {DEFAULT_MAX_CMD_BYTES}).",
    )
    parser.add_argument(
        "--max-loop-bytes",
        type=int,
        default=DEFAULT_MAX_LOOP_BYTES,
        help=f"Per-project full loop payload byte ceiling (default: {DEFAULT_MAX_LOOP_BYTES}).",
    )
    parser.add_argument(
        "--max-cmd-ms",
        type=float,
        default=DEFAULT_MAX_CMD_MS,
        help=f"Per-command wall-clock latency ceiling in ms (default: {DEFAULT_MAX_CMD_MS}).",
    )
    parser.add_argument(
        "--budget-scale",
        type=float,
        default=1.0,
        help="Multiplier applied to latency ceiling (default: 1.0).",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON report on stdout.",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in unit checks without spawning subprocesses.",
    )
    args = parser.parse_args(argv)
    args.projects = [p.strip() for p in args.projects.split(",") if p.strip()]
    return args


def main(argv=None):
    args = parse_args(argv)
    if args.self_test:
        return self_test()
    if args.budget_scale <= 0:
        print("Error: --budget-scale must be > 0", file=sys.stderr)
        return 2

    kiln_bin = resolve_kiln_binary(args.kiln)
    if not kiln_bin.is_file():
        print(
            f"Error: kiln binary not found at {kiln_bin}. "
            "Build it with `cargo build -p engine_cli --bin kiln --locked -j2` "
            "or pass --kiln <PATH>.",
            file=sys.stderr,
        )
        return 1

    scaled_ms = round(args.max_cmd_ms * args.budget_scale, 2)
    reports = []
    for project_rel in args.projects:
        reports.append(
            run_project_loop(
                kiln_bin,
                project_rel,
                max_cmd_bytes=args.max_cmd_bytes,
                max_loop_bytes=args.max_loop_bytes,
                max_cmd_ms=scaled_ms,
            )
        )
    passed = all(r["passed"] for r in reports)
    if args.json:
        print(
            json.dumps(
                {
                    "passed": passed,
                    "kiln_bin": str(kiln_bin),
                    "max_cmd_bytes": args.max_cmd_bytes,
                    "max_loop_bytes": args.max_loop_bytes,
                    "max_cmd_ms": scaled_ms,
                    "projects": reports,
                },
                indent=2,
            )
        )
    else:
        print(format_table(reports, kiln_bin, passed))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
