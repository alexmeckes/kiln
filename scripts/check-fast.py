#!/usr/bin/env python3
"""One-command local fast pre-PR check mirroring Kiln's fast PR CI gate.

Zero external Python dependencies (standard library only, Python 3.9+).
Run from anywhere inside the repository:

    python3 scripts/check-fast.py
    python3 scripts/check-fast.py --changed
    python3 scripts/check-fast.py --only format,policy,lockfiles
    python3 scripts/check-fast.py --dry-run
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, field
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import time
from typing import Callable, Iterable, Optional, Sequence

ROOT = Path(__file__).resolve().parent.parent

STAGE_ORDER: tuple[str, ...] = (
    "format",
    "policy",
    "lockfiles",
    "clippy",
    "rust-tests",
    "host-tests",
)

# `cargo fmt --all` exceeds the Windows command line limit in this workspace.
FORMAT_CHECK: tuple[str, ...] = (
    ("node", "scripts/format-rust.mjs", "--check")
    if sys.platform == "win32"
    else ("cargo", "fmt", "--all", "--", "--check")
)

STAGE_DESCRIPTIONS: dict[str, str] = {
    "format": "Check Rust formatting (`cargo fmt --all -- --check`, batched on Windows)",
    "policy": "Run unsafe, determinism-math, architecture, docs, and home-path policy checks in parallel",
    "lockfiles": "Verify standalone `examples/*/Cargo.lock` files are in sync (`--locked`)",
    "clippy": "Run Clippy with `-D warnings` (workspace + `engine_web` wasm32, or `--changed` crates)",
    "rust-tests": "Run Rust tests and doctests, using nextest when available except for shared platform fixtures",
    "host-tests": "Run parallel Node host harnesses (`npm run test:host`)",
}

RUST_BUILD_STAGES: tuple[str, ...] = ("clippy", "rust-tests")

POLICY_SCRIPTS: tuple[tuple[str, str], ...] = (
    ("unsafe-policy", "scripts/check-unsafe-policy.py"),
    ("determinism-math", "scripts/check-determinism-math.py"),
    ("architecture", "scripts/check-architecture.py"),
    ("docs", "scripts/check-docs.py"),
    ("home-paths", "scripts/check-home-paths.py"),
)

WORKSPACE_WIDE_FILES: frozenset[str] = frozenset(
    {
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
    }
)

WORKSPACE_WIDE_PREFIXES: tuple[str, ...] = (
    ".cargo/",
    "crates/vendor/",
)

PACKAGE_NAME_RE = re.compile(r'^\s*name\s*=\s*"([^"]+)"\s*$', re.MULTILINE)


@dataclass(frozen=True)
class CommandSpec:
    label: str
    argv: tuple[str, ...]
    quiet_stdout: bool = False


@dataclass(frozen=True)
class StagePlan:
    stage: str
    commands: tuple[CommandSpec, ...]
    parallel: bool = False
    skip_reason: Optional[str] = None
    note: str = ""


@dataclass(frozen=True)
class ChangeScope:
    base_ref: str
    changed_files: tuple[str, ...]
    workspace_wide: bool
    crates: tuple[str, ...]

    @property
    def rust_touched(self) -> bool:
        return self.workspace_wide or bool(self.crates)


@dataclass
class CommandOutcome:
    label: str
    argv: tuple[str, ...]
    returncode: int
    elapsed_s: float
    stdout: str = ""
    stderr: str = ""


@dataclass
class StageResult:
    stage: str
    status: str  # "PASS", "FAIL", "SKIP", "DRY-RUN"
    elapsed_s: float
    detail: str = ""
    failures: list[CommandOutcome] = field(default_factory=list)


def _supports_color(no_color: bool) -> bool:
    if no_color or os.environ.get("NO_COLOR") is not None:
        return False
    return bool(sys.stdout.isatty())


def _style(text: str, code: str, use_color: bool) -> str:
    if not use_color:
        return text
    return f"\033[{code}m{text}\033[0m"


def format_cmd(argv: Sequence[str]) -> str:
    return " ".join(shlex.quote(arg) for arg in argv)


def discover_workspace_crates(root: Path) -> dict[str, str]:
    """Map directory name under `crates/` to Cargo package name, excluding `crates/vendor`."""
    crates_dir = root / "crates"
    mapping: dict[str, str] = {}
    if not crates_dir.is_dir():
        return mapping
    for entry in sorted(crates_dir.iterdir()):
        if not entry.is_dir() or entry.name == "vendor":
            continue
        manifest = entry / "Cargo.toml"
        if not manifest.is_file():
            continue
        text = manifest.read_text(encoding="utf-8")
        # Extract `[package]` section name before any subsequent table header.
        package_section = text
        pkg_idx = text.find("[package]")
        if pkg_idx != -1:
            after_pkg = text[pkg_idx + len("[package]") :]
            next_table = re.search(r"^\s*\[", after_pkg, re.MULTILINE)
            package_section = after_pkg[: next_table.start()] if next_table else after_pkg
        match = PACKAGE_NAME_RE.search(package_section)
        mapping[entry.name] = match.group(1) if match else entry.name
    return mapping


def _normalize_repo_path(path: str) -> str:
    rel = path.replace("\\", "/")
    while rel.startswith("./"):
        rel = rel[2:]
    return rel.lstrip("/")


def map_changed_files_to_crates(
    changed_files: Iterable[str],
    workspace_crates: dict[str, str],
    base_ref: str = "origin/main",
) -> ChangeScope:
    """Classify changed repo-relative paths into workspace-wide or crate-scoped changes."""
    normalized = sorted({_normalize_repo_path(path) for path in changed_files if path.strip()})
    workspace_wide = False
    crates: set[str] = set()

    for rel in normalized:
        if rel in WORKSPACE_WIDE_FILES or any(rel.startswith(prefix) for prefix in WORKSPACE_WIDE_PREFIXES):
            workspace_wide = True
            continue
        if rel.startswith("crates/"):
            parts = rel.split("/")
            if len(parts) >= 2:
                crate_dir = parts[1]
                if crate_dir in workspace_crates:
                    crates.add(workspace_crates[crate_dir])
                elif crate_dir != "vendor":
                    # Newly added crate directory not yet in map: fall back safely.
                    workspace_wide = True

    return ChangeScope(
        base_ref=base_ref,
        changed_files=tuple(normalized),
        workspace_wide=workspace_wide,
        crates=tuple(sorted(crates)),
    )


def _git_paths(root: Path, args: Sequence[str]) -> Optional[list[str]]:
    proc = subprocess.run(
        ["git", *args],
        cwd=root,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        return None
    return [os.fsdecode(path) for path in proc.stdout.split(b"\0") if path]


def detect_changed_files(
    root: Path,
    base: str = "origin/main",
    git_runner: Callable[[Path, Sequence[str]], Optional[list[str]]] = _git_paths,
) -> tuple[list[str], str, bool]:
    """Return `(changed_files, resolved_base, ok)` from git diff against base + working tree.

    Tries `<base>...HEAD` first; if `base == "origin/main"` is missing locally, falls back
    to `main...HEAD`. Also includes staged and unstaged working-tree edits so developers can
    run `--changed` before committing.
    """
    candidates = [base]
    if base == "origin/main":
        candidates.append("main")

    resolved_base: Optional[str] = None
    committed: list[str] = []
    # Match CI. A rename out of a crate must still test the original crate.
    paths = ["diff", "--name-only", "--no-renames", "-z"]
    for ref in candidates:
        diff = git_runner(root, [*paths, f"{ref}...HEAD"])
        if diff is not None:
            resolved_base = ref
            committed = diff
            break

    if resolved_base is None:
        return [], base, False

    staged = git_runner(root, [*paths, "--cached"])
    unstaged = git_runner(root, paths)
    untracked = git_runner(root, ["ls-files", "--others", "--exclude-standard", "-z"])
    if staged is None or unstaged is None or untracked is None:
        return [], resolved_base, False
    merged = sorted({*committed, *staged, *unstaged, *untracked})
    return merged, resolved_base, True


def discover_example_lockfiles(root: Path) -> list[Path]:
    """Return sorted `examples/*/Cargo.toml` manifests that have a sibling `Cargo.lock`."""
    examples_dir = root / "examples"
    if not examples_dir.is_dir():
        return []
    manifests: list[Path] = []
    for entry in sorted(examples_dir.iterdir()):
        if not entry.is_dir():
            continue
        manifest = entry / "Cargo.toml"
        lockfile = entry / "Cargo.lock"
        if manifest.is_file() and lockfile.is_file():
            manifests.append(manifest)
    return manifests


def find_cargo_nextest(
    root: Path,
    which_fn: Callable[[str], Optional[str]] = shutil.which,
) -> Optional[Path]:
    """Locate `cargo-nextest` on PATH or in `<root>/.tools/bin/cargo-nextest`."""
    on_path = which_fn("cargo-nextest")
    if on_path:
        return Path(on_path)
    for name in ("cargo-nextest", "cargo-nextest.exe"):
        local_bin = root / ".tools" / "bin" / name
        if local_bin.is_file() and os.access(local_bin, os.X_OK):
            return local_bin
    return None


def select_stages(
    only: Optional[Sequence[str]] = None,
    skip_rust: bool = False,
    skip_host: bool = False,
) -> list[str]:
    """Resolve and validate the ordered list of stages to run."""
    valid = set(STAGE_ORDER)
    if only:
        requested: list[str] = []
        unknown: list[str] = []
        for raw in only:
            for item in raw.split(","):
                name = item.strip()
                if not name:
                    continue
                if name not in valid:
                    unknown.append(name)
                elif name not in requested:
                    requested.append(name)
        if unknown:
            raise ValueError(
                f"Unknown stage(s): {', '.join(unknown)}. Valid stages: {', '.join(STAGE_ORDER)}"
            )
        selected = [stage for stage in STAGE_ORDER if stage in requested]
    else:
        selected = list(STAGE_ORDER)

    if skip_rust:
        selected = [stage for stage in selected if stage not in RUST_BUILD_STAGES]
    if skip_host:
        selected = [stage for stage in selected if stage != "host-tests"]
    return selected


def build_stage_plan(
    stage: str,
    root: Path,
    change_scope: Optional[ChangeScope] = None,
    use_nextest: bool = False,
    python_exe: str = sys.executable,
) -> StagePlan:
    """Build the command plan for a single stage."""
    if stage == "format":
        return StagePlan(
            stage=stage,
            commands=(CommandSpec("cargo-fmt", FORMAT_CHECK),),
        )

    if stage == "policy":
        commands = tuple(
            CommandSpec(label, (python_exe, script))
            for label, script in POLICY_SCRIPTS
        )
        return StagePlan(stage=stage, commands=commands, parallel=True)

    if stage == "lockfiles":
        sync_script = root / "scripts" / "sync-example-lockfiles.py"
        if sync_script.is_file():
            return StagePlan(
                stage=stage,
                commands=(
                    CommandSpec(
                        "sync-example-lockfiles",
                        (python_exe, "scripts/sync-example-lockfiles.py", "--check"),
                    ),
                ),
            )
        manifests = discover_example_lockfiles(root)
        if not manifests:
            return StagePlan(
                stage=stage,
                commands=(),
                skip_reason="no examples/*/Cargo.lock files found",
            )
        commands = tuple(
            CommandSpec(
                label=manifest.parent.name,
                argv=(
                    "cargo",
                    "metadata",
                    "--format-version",
                    "1",
                    "--locked",
                    "--manifest-path",
                    manifest.relative_to(root).as_posix(),
                ),
                quiet_stdout=True,
            )
            for manifest in manifests
        )
        return StagePlan(
            stage=stage,
            commands=commands,
            parallel=True,
            note=f"{len(commands)} example lockfiles",
        )

    if stage == "clippy":
        wasm_cmd = CommandSpec(
            "clippy-wasm32",
            (
                "cargo",
                "clippy",
                "-p",
                "engine_web",
                "--target",
                "wasm32-unknown-unknown",
                "--features",
                "webgl",
                "--locked",
                "--",
                "-D",
                "warnings",
            ),
        )
        if change_scope is not None:
            if not change_scope.rust_touched:
                return StagePlan(
                    stage=stage,
                    commands=(),
                    skip_reason="no Rust crate changes",
                )
            if not change_scope.workspace_wide:
                pkg_args: list[str] = []
                for crate in change_scope.crates:
                    pkg_args.extend(["-p", crate])
                cmds = [
                    CommandSpec(
                        "clippy-changed",
                        ("cargo", "clippy", *pkg_args, "--all-targets", "--locked", "--", "-D", "warnings"),
                    )
                ]
                if "engine_web" in change_scope.crates:
                    cmds.append(wasm_cmd)
                return StagePlan(
                    stage=stage,
                    commands=tuple(cmds),
                    note=f"changed: {', '.join(change_scope.crates)}",
                )

        workspace_cmd = CommandSpec(
            "clippy-workspace",
            ("cargo", "clippy", "--workspace", "--all-targets", "--locked", "--", "-D", "warnings"),
        )
        return StagePlan(
            stage=stage,
            commands=(workspace_cmd, wasm_cmd),
            note="workspace + engine_web wasm32",
        )

    if stage == "rust-tests":
        if change_scope is not None and not change_scope.rust_touched:
            return StagePlan(stage=stage, commands=(), skip_reason="no Rust crate changes")

        packages = change_scope.crates if change_scope and not change_scope.workspace_wide else ()
        scope = "changed" if packages else "workspace"
        def package_args(names: Iterable[str]) -> tuple[str, ...]:
            return tuple(arg for name in names for arg in ("-p", name))

        selection = package_args(packages) or ("--workspace",)
        args = (*selection, "--locked")
        # Five platform assertions share 1,000 device schedules through a
        # OnceLock. A process per test would run the same schedules five times.
        host = "engine_platform_host"
        shared = use_nextest and (
            host in packages if packages else (root / "crates" / host / "Cargo.toml").is_file()
        )
        primary = selection
        if shared:
            if packages:
                primary = package_args(name for name in packages if name != host)
            else:
                primary = ("--workspace", "--exclude", host)
        # Both runners otherwise link unrelated example binaries. --tests
        # includes library, binary and integration tests.
        if use_nextest and primary:
            runner, command = "cargo-nextest", ("cargo", "nextest", "run")
        else:
            runner, command = "cargo-test", ("cargo", "test")
        commands = []
        if primary:
            commands.append(CommandSpec(f"{runner}-{scope}", (*command, "--tests", *primary, "--locked")))
        if shared:
            commands.append(CommandSpec("cargo-test-platform", ("cargo", "test", "--tests", "-p", host, "--locked")))
            if primary:
                runner += " + cargo-test"

        # Neither nextest nor --tests runs doctests. Cargo rejects --doc
        # when every changed package is binary-only (e.g. engine_ios).
        if not packages or any(
            name in packages and (
                (root / "crates" / directory / "src/lib.rs").is_file()
                or "[lib]" in (root / "crates" / directory / "Cargo.toml").read_text(encoding="utf-8")
            )
            for directory, name in discover_workspace_crates(root).items()
        ):
            commands.append(CommandSpec(f"cargo-doc-{scope}", ("cargo", "test", "--doc", *args)))
        detail = f"changed: {', '.join(packages)}" if packages else "workspace"
        return StagePlan(stage=stage, commands=tuple(commands), note=f"{runner}, {detail}")

    if stage == "host-tests":
        return StagePlan(
            stage=stage,
            commands=(CommandSpec("host-tests", ("npm", "run", "test:host")),),
        )

    raise ValueError(f"Unknown stage: {stage}")


def _default_command_runner(
    spec: CommandSpec,
    root: Path,
    env: dict[str, str],
    capture: bool,
) -> CommandOutcome:
    start = time.monotonic()
    try:
        if capture or spec.quiet_stdout:
            proc = subprocess.run(
                list(spec.argv),
                cwd=root,
                env=env,
                stdout=subprocess.DEVNULL if spec.quiet_stdout and not capture else subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                check=False,
            )
            stdout = "" if spec.quiet_stdout else (proc.stdout or "")
            stderr = proc.stderr or ""
            return CommandOutcome(
                label=spec.label,
                argv=spec.argv,
                returncode=proc.returncode,
                elapsed_s=time.monotonic() - start,
                stdout=stdout,
                stderr=stderr,
            )
        proc = subprocess.run(
            list(spec.argv),
            cwd=root,
            env=env,
            check=False,
        )
        return CommandOutcome(
            label=spec.label,
            argv=spec.argv,
            returncode=proc.returncode,
            elapsed_s=time.monotonic() - start,
        )
    except FileNotFoundError as exc:
        return CommandOutcome(
            label=spec.label,
            argv=spec.argv,
            returncode=127,
            elapsed_s=time.monotonic() - start,
            stderr=f"Command not found: {exc}",
        )


def run_stage(
    plan: StagePlan,
    root: Path,
    *,
    dry_run: bool = False,
    max_workers: int = 4,
    use_color: bool = False,
    env: Optional[dict[str, str]] = None,
    command_runner: Callable[[CommandSpec, Path, dict[str, str], bool], CommandOutcome] = _default_command_runner,
    stream=None,
) -> StageResult:
    """Execute (or dry-run) a single `StagePlan` and return its timed `StageResult`."""
    out = stream if stream is not None else sys.stdout
    run_env = env if env is not None else os.environ.copy()

    if plan.skip_reason:
        header = _style(f"==> [{plan.stage}] SKIP ({plan.skip_reason})", "33", use_color)
        print(header, file=out)
        return StageResult(
            stage=plan.stage,
            status="SKIP",
            elapsed_s=0.0,
            detail=plan.skip_reason,
        )

    suffix = f" ({plan.note})" if plan.note else ""
    mode_tag = " [parallel]" if plan.parallel and len(plan.commands) > 1 else ""
    print(
        _style(f"==> [{plan.stage}]{suffix}{mode_tag}", "1;36", use_color),
        file=out,
        flush=True,
    )

    if dry_run:
        for spec in plan.commands:
            print(f"    $ {format_cmd(spec.argv)}", file=out)
        return StageResult(
            stage=plan.stage,
            status="DRY-RUN",
            elapsed_s=0.0,
            detail=plan.note or f"{len(plan.commands)} command(s)",
        )

    stage_start = time.monotonic()
    outcomes: list[CommandOutcome] = []

    if plan.parallel and len(plan.commands) > 1:
        workers = max(1, min(max_workers, len(plan.commands)))
        with ThreadPoolExecutor(max_workers=workers) as pool:
            future_map = {
                pool.submit(command_runner, spec, root, run_env, True): spec
                for spec in plan.commands
            }
            by_label: dict[str, CommandOutcome] = {}
            for future in as_completed(future_map):
                outcome = future.result()
                by_label[outcome.label] = outcome
            for spec in plan.commands:
                outcome = by_label[spec.label]
                outcomes.append(outcome)
                badge = (
                    _style("ok", "32", use_color)
                    if outcome.returncode == 0
                    else _style(f"FAIL (exit {outcome.returncode})", "31", use_color)
                )
                print(
                    f"    [{badge}] {outcome.label} ({outcome.elapsed_s:.2f}s)",
                    file=out,
                    flush=True,
                )
                if outcome.returncode != 0:
                    combined = "\n".join(
                        part.strip() for part in (outcome.stdout, outcome.stderr) if part.strip()
                    )
                    if combined:
                        for line in combined.splitlines():
                            print(f"      | {line}", file=out)
    else:
        for spec in plan.commands:
            print(f"    $ {format_cmd(spec.argv)}", file=out, flush=True)
            outcome = command_runner(spec, root, run_env, False)
            outcomes.append(outcome)
            if outcome.returncode != 0:
                if outcome.stderr.strip():
                    print(outcome.stderr.rstrip(), file=out)
                break

    elapsed_s = time.monotonic() - stage_start
    failures = [o for o in outcomes if o.returncode != 0]
    if failures:
        failed_labels = ", ".join(f"{o.label} (exit {o.returncode})" for o in failures)
        return StageResult(
            stage=plan.stage,
            status="FAIL",
            elapsed_s=elapsed_s,
            detail=failed_labels,
            failures=failures,
        )

    detail = plan.note or f"{len(outcomes)} check(s) ok"
    return StageResult(
        stage=plan.stage,
        status="PASS",
        elapsed_s=elapsed_s,
        detail=detail,
    )


def format_summary_table(
    results: Sequence[StageResult],
    total_s: float,
    use_color: bool = False,
) -> str:
    """Render a crisp aligned summary table of stage statuses and timings."""
    stage_width = max([len("Stage"), *(len(r.stage) for r in results)])
    status_width = max([len("Status"), *(len(r.status) for r in results)])
    time_width = max([len("Time"), *(len(f"{r.elapsed_s:.2f}s") for r in results), len(f"{total_s:.2f}s")])

    divider = f"+-{'-' * stage_width}-+-{'-' * status_width}-+-{'-' * time_width}-+-"
    lines = [
        "",
        "Fast pre-PR check summary:",
        divider + "-" * 32,
        f"| {'Stage':<{stage_width}} | {'Status':<{status_width}} | {'Time':>{time_width}} | Details",
        divider + "-" * 32,
    ]
    for res in results:
        raw_status = f"{res.status:<{status_width}}"
        if res.status == "PASS":
            colored_status = _style(raw_status, "1;32", use_color)
        elif res.status == "FAIL":
            colored_status = _style(raw_status, "1;31", use_color)
        elif res.status == "SKIP":
            colored_status = _style(raw_status, "33", use_color)
        else:
            colored_status = _style(raw_status, "36", use_color)
        time_str = f"{res.elapsed_s:.2f}s"
        lines.append(
            f"| {res.stage:<{stage_width}} | {colored_status} | {time_str:>{time_width}} | {res.detail}"
        )

    lines.append(divider + "-" * 32)
    failed_count = sum(1 for r in results if r.status == "FAIL")
    overall_raw = "FAIL" if failed_count else ("DRY-RUN" if all(r.status in {"DRY-RUN", "SKIP"} for r in results) else "PASS")
    overall_padded = f"{overall_raw:<{status_width}}"
    overall_styled = _style(
        overall_padded,
        "1;31" if overall_raw == "FAIL" else ("1;32" if overall_raw == "PASS" else "36"),
        use_color,
    )
    total_str = f"{total_s:.2f}s"
    summary_note = (
        f"{failed_count} stage(s) failed"
        if failed_count
        else f"{len(results)} stage(s) complete"
    )
    lines.append(
        f"| {'TOTAL':<{stage_width}} | {overall_styled} | {total_str:>{time_width}} | {summary_note}"
    )
    lines.append(divider + "-" * 32)
    return "\n".join(lines)


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="check-fast.py",
        description=(
            "Run Kiln's local fast pre-PR checks in clear, timed stages mirroring "
            "the fast PR CI gate."
        ),
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="List available stages and exit.",
    )
    parser.add_argument(
        "--only",
        action="append",
        metavar="STAGE[,STAGE...]",
        help=f"Run only the named stage(s). Valid: {', '.join(STAGE_ORDER)}.",
    )
    parser.add_argument(
        "--skip-rust",
        action="store_true",
        help="Skip Rust compile/test stages (`clippy`, `rust-tests`).",
    )
    parser.add_argument(
        "--skip-host",
        action="store_true",
        help="Skip Node host tests (`host-tests`).",
    )
    parser.add_argument(
        "--changed",
        action="store_true",
        help=(
            "Scope `clippy` and `rust-tests` to crates modified relative to `--base` "
            "(plus local working-tree edits)."
        ),
    )
    parser.add_argument(
        "--base",
        default="origin/main",
        help="Git base ref used with `--changed` (default: origin/main, fallback: main).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print resolved commands without executing them.",
    )
    parser.add_argument(
        "--fail-fast",
        action="store_true",
        help="Stop immediately after the first failing stage.",
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=4,
        help="Max parallel subprocesses for parallel stages (default: 4).",
    )
    parser.add_argument(
        "--no-color",
        action="store_true",
        help="Disable ANSI color output.",
    )
    return parser.parse_args(argv)


def main(
    argv: Optional[Sequence[str]] = None,
    *,
    root: Path = ROOT,
    command_runner: Callable[[CommandSpec, Path, dict[str, str], bool], CommandOutcome] = _default_command_runner,
    git_runner: Callable[[Path, Sequence[str]], Optional[list[str]]] = _git_paths,
    which_fn: Callable[[str], Optional[str]] = shutil.which,
    stream=None,
) -> int:
    out = stream if stream is not None else sys.stdout
    args = parse_args(argv)

    if args.list:
        print("Available stages (in execution order):", file=out)
        for index, stage in enumerate(STAGE_ORDER, start=1):
            print(f"  {index}. {stage:<11} {STAGE_DESCRIPTIONS[stage]}", file=out)
        return 0

    try:
        stages = select_stages(
            only=args.only,
            skip_rust=args.skip_rust,
            skip_host=args.skip_host,
        )
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if not stages:
        print("No stages selected.", file=out)
        return 0

    use_color = _supports_color(args.no_color) if stream is None else False

    change_scope: Optional[ChangeScope] = None
    if args.changed:
        changed_files, resolved_base, ok = detect_changed_files(
            root,
            base=args.base,
            git_runner=git_runner,
        )
        if not ok:
            print(
                f"note: could not determine all changes relative to `{args.base}`. Running workspace-wide Rust checks.",
                file=out,
            )
        else:
            workspace_crates = discover_workspace_crates(root)
            change_scope = map_changed_files_to_crates(
                changed_files,
                workspace_crates,
                base_ref=resolved_base,
            )
            if change_scope.workspace_wide:
                scope_desc = "workspace-wide (root Cargo/toolchain/vendor changed)"
            elif change_scope.crates:
                scope_desc = f"{len(change_scope.crates)} crate(s): {', '.join(change_scope.crates)}"
            else:
                scope_desc = "no Rust crate files changed"
            print(
                f"Changed-crate scope ({resolved_base}...HEAD + working tree): {scope_desc}",
                file=out,
            )

    nextest_path = find_cargo_nextest(root, which_fn=which_fn)
    use_nextest = nextest_path is not None

    run_env = os.environ.copy()
    if nextest_path is not None:
        nextest_dir = str(nextest_path.parent)
        current_path = run_env.get("PATH", "")
        if nextest_dir not in current_path.split(os.pathsep):
            run_env["PATH"] = f"{nextest_dir}{os.pathsep}{current_path}" if current_path else nextest_dir

    total_start = time.monotonic()
    results: list[StageResult] = []
    for stage in stages:
        plan = build_stage_plan(
            stage,
            root,
            change_scope=change_scope,
            use_nextest=use_nextest,
        )
        result = run_stage(
            plan,
            root,
            dry_run=args.dry_run,
            max_workers=args.jobs,
            use_color=use_color,
            env=run_env,
            command_runner=command_runner,
            stream=out,
        )
        results.append(result)
        if args.fail_fast and result.status == "FAIL":
            break

    total_s = time.monotonic() - total_start
    print(format_summary_table(results, total_s, use_color=use_color), file=out)
    return 1 if any(r.status == "FAIL" for r in results) else 0


if __name__ == "__main__":
    raise SystemExit(main())
