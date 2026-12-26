#!/usr/bin/env python3
"""Check and synchronize Cargo.lock files for standalone example projects.

Every standalone Cargo project under examples/*/Cargo.toml maintains its own
Cargo.lock that references workspace crates via path dependencies. When a
workspace crate changes its version or dependency graph, stale example
lockfiles fail `--locked` builds deep in CI.

Modes:
  --check      Verify every example with a Cargo.lock passes
               `cargo metadata --format-version 1 --locked` cleanly.
  --sync       Update/regenerate stale example Cargo.lock files and verify each
               one passes `--locked` metadata resolution afterwards.
  --self-test  Run isolated positive/negative controls in a temporary directory.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def discover_example_manifests(
    root: Path,
    *,
    require_lockfile: bool = True,
    only: list[str] | None = None,
) -> list[Path]:
    """Return sorted examples/*/Cargo.toml paths under root."""
    examples_dir = root / "examples"
    if not examples_dir.is_dir():
        return []
    allowed = set(only) if only else None
    manifests: list[Path] = []
    for manifest in sorted(examples_dir.glob("*/Cargo.toml")):
        if not manifest.is_file():
            continue
        name = manifest.parent.name
        if allowed is not None and name not in allowed:
            continue
        if require_lockfile and not (manifest.parent / "Cargo.lock").is_file():
            continue
        manifests.append(manifest)
    return manifests


def _run_cargo(args: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["cargo", *args],
        cwd=cwd,
        capture_output=True,
        text=True,
    )


def _trim_detail(stderr: str, stdout: str = "") -> str:
    text = (stderr or stdout).strip()
    if not text:
        return ""
    lines = [line.rstrip() for line in text.splitlines() if line.strip()]
    return "\n".join(lines[-8:])


def check_manifest(manifest: Path, *, offline: bool = False) -> dict[str, object]:
    """Verify a single example manifest's Cargo.lock with `cargo metadata --locked`."""
    name = manifest.parent.name
    lockfile = manifest.parent / "Cargo.lock"
    started = time.monotonic()
    if not lockfile.is_file():
        return {
            "example": name,
            "manifest": str(manifest),
            "passed": False,
            "elapsed_seconds": round(time.monotonic() - started, 3),
            "detail": f"Missing lockfile: {lockfile}",
        }
    cmd = ["metadata", "--manifest-path", str(manifest), "--format-version", "1", "--locked"]
    if offline:
        cmd.append("--offline")
    proc = _run_cargo(cmd, cwd=manifest.parent)
    elapsed = round(time.monotonic() - started, 3)
    return {
        "example": name,
        "manifest": str(manifest),
        "passed": proc.returncode == 0,
        "elapsed_seconds": elapsed,
        "detail": "" if proc.returncode == 0 else _trim_detail(proc.stderr, proc.stdout),
    }


def check_all(
    root: Path,
    *,
    offline: bool = False,
    only: list[str] | None = None,
    max_workers: int = 4,
) -> dict[str, object]:
    """Check all example Cargo.lock files under root."""
    manifests = discover_example_manifests(root, require_lockfile=True, only=only)
    if not manifests:
        return {"passed": True, "mode": "check", "checked": 0, "results": []}

    workers = max(1, min(max_workers, len(manifests)))
    results_by_name: dict[str, dict[str, object]] = {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        future_map = {
            pool.submit(check_manifest, manifest, offline=offline): manifest.parent.name
            for manifest in manifests
        }
        for future in concurrent.futures.as_completed(future_map):
            row = future.result()
            results_by_name[str(row["example"])] = row

    ordered = [results_by_name[m.parent.name] for m in manifests]
    return {
        "passed": all(bool(row["passed"]) for row in ordered),
        "mode": "check",
        "checked": len(ordered),
        "results": ordered,
    }


def sync_manifest(manifest: Path, *, offline: bool = False) -> dict[str, object]:
    """Update or generate Cargo.lock for a single example and verify it is locked-clean."""
    name = manifest.parent.name
    lockfile = manifest.parent / "Cargo.lock"
    started = time.monotonic()
    existed = lockfile.is_file()
    before = lockfile.read_bytes() if existed else None

    offline_flag = ["--offline"] if offline else []
    action = "generate-lockfile"
    if existed:
        action = "update --workspace"
        proc = _run_cargo(
            ["update", "--workspace", "--manifest-path", str(manifest), *offline_flag],
            cwd=manifest.parent,
        )
        if proc.returncode != 0:
            action = "metadata (unlocked)"
            proc = _run_cargo(
                ["metadata", "--manifest-path", str(manifest), "--format-version", "1", *offline_flag],
                cwd=manifest.parent,
            )
    else:
        proc = _run_cargo(
            ["generate-lockfile", "--manifest-path", str(manifest), *offline_flag],
            cwd=manifest.parent,
        )

    if proc.returncode != 0:
        return {
            "example": name,
            "manifest": str(manifest),
            "passed": False,
            "updated": False,
            "action": action,
            "elapsed_seconds": round(time.monotonic() - started, 3),
            "detail": _trim_detail(proc.stderr, proc.stdout),
        }

    verified = check_manifest(manifest, offline=offline)
    after = lockfile.read_bytes() if lockfile.is_file() else None
    return {
        "example": name,
        "manifest": str(manifest),
        "passed": bool(verified["passed"]),
        "updated": before != after,
        "action": action,
        "elapsed_seconds": round(time.monotonic() - started, 3),
        "detail": str(verified["detail"]),
    }


def sync_all(
    root: Path,
    *,
    offline: bool = False,
    only: list[str] | None = None,
) -> dict[str, object]:
    """Synchronize all example Cargo.lock files under root."""
    manifests = discover_example_manifests(root, require_lockfile=False, only=only)
    results = [sync_manifest(manifest, offline=offline) for manifest in manifests]
    return {
        "passed": all(bool(row["passed"]) for row in results),
        "mode": "sync",
        "checked": len(results),
        "updated": sum(1 for row in results if row.get("updated")),
        "results": results,
    }


def self_test() -> dict[str, object]:
    """Exercise check and sync against an isolated temporary workspace and example."""
    with tempfile.TemporaryDirectory(prefix="kiln-lockfile-sync-") as tmp:
        root = Path(tmp)
        lib_dir = root / "crates" / "demo_lib"
        (lib_dir / "src").mkdir(parents=True)
        (lib_dir / "src" / "lib.rs").write_text("pub fn answer() -> u32 { 42 }\n", encoding="utf-8")
        lib_toml = lib_dir / "Cargo.toml"
        lib_toml.write_text(
            '[package]\nname = "demo_lib"\nversion = "0.1.0"\nedition = "2021"\n',
            encoding="utf-8",
        )

        ex_dir = root / "examples" / "demo-game"
        (ex_dir / "src").mkdir(parents=True)
        (ex_dir / "src" / "lib.rs").write_text(
            "pub fn check() -> u32 { demo_lib::answer() }\n", encoding="utf-8"
        )
        (ex_dir / "Cargo.toml").write_text(
            '[package]\nname = "demo_game"\nversion = "0.1.0"\nedition = "2021"\n\n'
            '[dependencies]\ndemo_lib = { path = "../../crates/demo_lib" }\n',
            encoding="utf-8",
        )

        # 1. Generate initial lockfile via --sync and verify --check passes.
        created = sync_all(root, offline=True)
        assert created["passed"] and created["updated"] == 1, created
        clean = check_all(root, offline=True)
        assert clean["passed"] and clean["checked"] == 1, clean

        # 2. Introduce lockfile drift by bumping the path dependency version.
        lib_toml.write_text(
            '[package]\nname = "demo_lib"\nversion = "0.2.0"\nedition = "2021"\n',
            encoding="utf-8",
        )
        stale = check_all(root, offline=True)
        assert not stale["passed"], f"Expected stale lockfile detection, got: {stale}"
        assert stale["results"][0]["example"] == "demo-game", stale

        # 3. Repair drift via --sync and verify --check passes again.
        repaired = sync_all(root, offline=True)
        assert repaired["passed"] and repaired["updated"] == 1, repaired
        clean_after = check_all(root, offline=True)
        assert clean_after["passed"] and clean_after["checked"] == 1, clean_after

    return {"passed": True, "mode": "self-test", "cases": 4}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--check",
        action="store_true",
        help="Verify every example with a Cargo.lock passes `cargo metadata --locked`",
    )
    mode.add_argument(
        "--sync",
        action="store_true",
        help="Update/regenerate stale example Cargo.lock files and verify them",
    )
    mode.add_argument(
        "--self-test",
        action="store_true",
        help="Run isolated positive and negative controls in a temporary directory",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root directory containing examples/ (default: repo root)",
    )
    parser.add_argument(
        "--examples",
        nargs="*",
        help="Optional list of example directory names to check or sync",
    )
    parser.add_argument(
        "--offline",
        action="store_true",
        help="Pass --offline to cargo commands",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON output",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        result = self_test()
    elif args.check:
        result = check_all(args.root.resolve(), offline=args.offline, only=args.examples)
    else:
        result = sync_all(args.root.resolve(), offline=args.offline, only=args.examples)

    if args.json:
        print(json.dumps(result, indent=2))
    elif args.self_test:
        print(f"Example lockfile sync self-test passed ({result['cases']} cases).")
    else:
        for row in result["results"]:
            status = "PASS" if row["passed"] else "FAIL"
            extra = ""
            if args.sync:
                extra = " (updated)" if row.get("updated") else " (unchanged)"
            print(f"[{status}] examples/{row['example']}/Cargo.lock{extra} ({row['elapsed_seconds']:.2f}s)")
            if row["detail"]:
                for line in str(row["detail"]).splitlines():
                    print(f"       {line}")
        if not result["passed"] and args.check:
            print(
                "\nStale example Cargo.lock detected. Fix all example lockfiles with:\n"
                "  python3 scripts/sync-example-lockfiles.py --sync",
                file=sys.stderr,
            )

    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
