#!/usr/bin/env python3
"""Executable documentation test runner for Kiln CLI examples.

Extracts fenced shell examples (`sh`, `bash`, `shell`) from the README and
quickstart and gameplay loop guides, classifies runnable offline `kiln` commands
(skipping interactive players, servers, network/build-heavy commands), runs
them against isolated temporary sandboxes using the real `kiln` binary, and
verifies successful JSON responses, including bounded watch streams.

Zero external dependencies (Python 3 stdlib only). Supports:
  --kiln <PATH>     Path to built `kiln` binary (auto-detected if omitted)
  --docs <FILE>...  Markdown files to check (defaults to README and the two guides)
  --json            Emit structured JSON report
  --self-test       Fast unit self-test (<0.1s, no subprocesses)
"""

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_DOCS = ("README.md", "docs/guides/agent-quickstart.md", "docs/guides/gameplay-loop.md",
                "docs/guides/visual-verification.md")

# Subcommands that start servers, interactive windows, networked sessions, or heavy Cargo/Wasm builds.
SKIPPED_SUBCOMMANDS = frozenset(
    {
        "play",
        "dev",
        "serve",
        "mcp",
        "network-serve",
        "cloud-progress-serve",
        # Interactive/networked collaboration commands require a live hub or relay.
        "collab",
        "build",
        "test",
        "verify",
        "verify-package",
        "export",
        "feedback",
        "feedback-session",
        "replay-release",
        "android-gradle-warmup",
        "native-authoring",
        "profile",
    }
)

# Root flags that precede the subcommand in `kiln [FLAGS] <subcommand>`.
ROOT_FLAGS = frozenset({"--compact", "--compact-json"})

FENCE_OPEN_RE = re.compile(r"^\s*```([A-Za-z0-9_-]*)\s*$")
FENCE_CLOSE_RE = re.compile(r"^\s*```\s*$")
ASSIGN_RE = re.compile(r"^([A-Za-z_][A-Za-z0-9_]*)=(.*)$")
VAR_REF_RE = re.compile(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)")
KILN_BIN_RE = re.compile(r"(?:^|[/\\])(kiln|engine)(?:\.exe)?$")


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


def extract_shell_blocks(markdown_text):
    """Return list of `(start_line_1based, block_text)` for fenced sh/bash/shell blocks."""
    blocks = []
    in_block = False
    lang = ""
    start_line = 0
    buf = []
    for idx, line in enumerate(markdown_text.splitlines(), start=1):
        if not in_block:
            match = FENCE_OPEN_RE.match(line)
            if match:
                lang = match.group(1).strip().lower()
                in_block = True
                start_line = idx + 1
                buf = []
        else:
            if FENCE_CLOSE_RE.match(line):
                if lang in ("sh", "bash", "shell"):
                    blocks.append((start_line, "\n".join(buf)))
                in_block = False
                lang = ""
                buf = []
            else:
                buf.append(line)
    return blocks


def join_continued_lines(block_text, start_line):
    """Join trailing `\\` line continuations, yielding `(line_no, logical_line)`."""
    logical = []
    current = ""
    current_line = start_line
    for offset, raw in enumerate(block_text.splitlines()):
        stripped = raw.strip()
        if not current:
            if not stripped or stripped.startswith("#"):
                continue
            current_line = start_line + offset
        if stripped.endswith("\\") and not stripped.endswith("\\\\"):
            current += stripped[:-1] + " "
        else:
            current += stripped
            logical.append((current_line, current.strip()))
            current = ""
    if current.strip():
        logical.append((current_line, current.strip()))
    return logical


def expand_vars(text, variables):
    """Expand `$VAR` and `${VAR}` using tracked shell variables."""

    def repl(match):
        name = match.group(1) or match.group(2)
        return variables.get(name, match.group(0))

    return VAR_REF_RE.sub(repl, text)


def parse_assignment(line, variables):
    """If `line` is `NAME=VALUE` (with optional trailing comment), update `variables` and return True."""
    match = ASSIGN_RE.match(line)
    if not match:
        return False
    name = match.group(1)
    rhs = match.group(2).strip()
    try:
        tokens = shlex.split(rhs, comments=True)
    except ValueError:
        return False
    if not tokens:
        return False
    value = expand_vars(tokens[0], variables)
    variables[name] = value
    return True


def split_pipe(line):
    """Split a shell command on an unquoted top-level `|`, returning `(left, right)` or `(None, line)`."""
    in_single = False
    in_double = False
    escaped = False
    for idx, ch in enumerate(line):
        if escaped:
            escaped = False
            continue
        if ch == "\\" and not in_single:
            escaped = True
            continue
        if ch == "'" and not in_double:
            in_single = not in_single
            continue
        if ch == '"' and not in_single:
            in_double = not in_double
            continue
        if ch == "|" and not in_single and not in_double:
            return line[:idx].strip(), line[idx + 1 :].strip()
    return None, line


def extract_stdin_from_producer(producer_line, variables):
    """Extract stdin text from a simple `printf '%s\\n' '...'` or `echo '...'` producer."""
    try:
        tokens = shlex.split(producer_line, comments=True)
    except ValueError:
        return None
    if not tokens:
        return None
    head = tokens[0]
    if head == "printf" and len(tokens) >= 3 and tokens[1] in ("%s\\n", "%s"):
        payload = expand_vars(tokens[2], variables)
        return payload + ("\n" if tokens[1].endswith("\\n") else "")
    if head == "echo" and len(tokens) >= 2:
        return expand_vars(" ".join(tokens[1:]), variables) + "\n"
    return None


def find_subcommand(tokens):
    """Return `(subcommand_index, subcommand_name)` skipping root flags."""
    for idx in range(1, len(tokens)):
        tok = tokens[idx]
        if tok in ROOT_FLAGS:
            continue
        if tok.startswith("-"):
            continue
        return idx, tok
    return None, None


def project_is_scripted(tokens, repo_root):
    """Return True if `--project <DIR>` points at a `runtime = "scripted"` project (zero-compile)."""
    for idx in range(len(tokens) - 1):
        if tokens[idx] == "--project":
            proj = Path(tokens[idx + 1])
            if not proj.is_absolute():
                proj = repo_root / proj
            manifest = proj / "engine.toml"
            if manifest.is_file():
                text = manifest.read_text(encoding="utf-8", errors="replace")
                if re.search(r'(?m)^\s*runtime\s*=\s*"scripted"\s*$', text):
                    return True
    return False


def offline_loop_example(tokens):
    """Only run read-only inline examples with a finite lifetime."""
    try:
        request = json.loads(tokens[tokens.index("--request-json") + 1])
        if not isinstance(request, dict):
            return False
        if request.get("operation") == "watch":
            return int(tokens[tokens.index("--polls") + 1]) > 0
        return request.get("operation") in ("suggest", "check")
    except (IndexError, ValueError):
        return False


def extract_runnable_examples(doc_path, markdown_text, repo_root):
    """Extract and classify all commands from fenced shell blocks in one doc file."""
    variables = {"PWD": str(repo_root)}
    runnable = []
    skipped = []

    for start_line, block_text in extract_shell_blocks(markdown_text):
        for line_no, logical in join_continued_lines(block_text, start_line):
            if parse_assignment(logical, variables):
                continue

            left, right = split_pipe(logical)
            stdin_text = None
            if left is not None:
                stdin_text = extract_stdin_from_producer(left, variables)
                if stdin_text is None:
                    skipped.append(
                        {
                            "doc": doc_path,
                            "line": line_no,
                            "command": logical,
                            "reason": "unsupported_pipe_producer",
                        }
                    )
                    continue

            try:
                raw_tokens = shlex.split(right, comments=True)
            except ValueError as exc:
                skipped.append(
                    {
                        "doc": doc_path,
                        "line": line_no,
                        "command": logical,
                        "reason": f"shell_parse_error: {exc}",
                    }
                )
                continue

            if not raw_tokens:
                continue

            tokens = [expand_vars(tok, variables) for tok in raw_tokens]
            if not KILN_BIN_RE.search(tokens[0]):
                skipped.append(
                    {
                        "doc": doc_path,
                        "line": line_no,
                        "command": logical,
                        "reason": "non_kiln_command",
                    }
                )
                continue

            # Skip illustrative placeholder commands using `/absolute/...` or `<...>` placeholders.
            if any(
                tok.startswith("/absolute/") or ("<" in tok and ">" in tok)
                for tok in tokens
            ):
                skipped.append(
                    {
                        "doc": doc_path,
                        "line": line_no,
                        "command": logical,
                        "reason": "placeholder_arguments",
                    }
                )
                continue

            _, subcommand = find_subcommand(tokens)
            if subcommand is None:
                skipped.append(
                    {
                        "doc": doc_path,
                        "line": line_no,
                        "command": logical,
                        "reason": "missing_subcommand",
                    }
                )
                continue

            skip = subcommand in SKIPPED_SUBCOMMANDS
            if subcommand == "feedback":
                skip = not project_is_scripted(tokens, repo_root)
            elif subcommand == "loop":
                skip = not offline_loop_example(tokens)
            if skip:
                skipped.append(
                    {
                        "doc": doc_path,
                        "line": line_no,
                        "command": logical,
                        "reason": f"skipped_subcommand:{subcommand}",
                    }
                )
                continue

            runnable.append(
                {
                    "doc": doc_path,
                    "line": line_no,
                    "subcommand": subcommand,
                    "raw_command": logical,
                    "args": tokens[1:],
                    "stdin": stdin_text,
                }
            )

    return runnable, skipped


def rewrite_sandbox_args(example, sandbox_dir, repo_root, new_counter):
    """Rewrite relative scratch paths like `../my-game` or `modified.scene.json` into `sandbox_dir`."""
    rewritten = []
    subcommand = example["subcommand"]
    my_game_dir = sandbox_dir / "my-game"
    my_scripted_dir = sandbox_dir / "my-scripted-game"
    modified_scene = sandbox_dir / "modified.scene.json"

    for tok in example["args"]:
        if tok == "../my-game":
            if subcommand == "new":
                if my_game_dir.exists():
                    new_counter[0] += 1
                    rewritten.append(str(sandbox_dir / f"my-game-{new_counter[0]}"))
                else:
                    rewritten.append(str(my_game_dir))
            else:
                rewritten.append(str(my_game_dir))
        elif tok.startswith("../my-game/"):
            rel = tok[len("../my-game/") :]
            rewritten.append(str(my_game_dir / rel))
        elif tok == "../my-scripted-game":
            if subcommand == "new" and my_scripted_dir.exists():
                new_counter[0] += 1
                rewritten.append(str(sandbox_dir / f"my-scripted-game-{new_counter[0]}"))
            else:
                rewritten.append(str(my_scripted_dir))
        elif tok.startswith("../my-scripted-game/"):
            rel = tok[len("../my-scripted-game/") :]
            rewritten.append(str(my_scripted_dir / rel))
        elif tok == "modified.scene.json":
            if not modified_scene.exists():
                baseline = repo_root / "examples/physics.scene.json"
                if baseline.is_file():
                    shutil.copyfile(baseline, modified_scene)
            rewritten.append(str(modified_scene))
        else:
            rewritten.append(tok)

    # Scripted controls come from the entry scene. Only unbuilt Rust games
    # need the SDK fallback for offline operation-schema examples.
    if subcommand == "discover" and not project_is_scripted(rewritten, repo_root):
        for idx in range(len(rewritten) - 1):
            if rewritten[idx] == "--project":
                proj = Path(rewritten[idx + 1])
                if (proj / "engine.toml").is_file() and not (proj / ".engine/builds").is_dir():
                    rewritten[idx + 1] = str(repo_root)

    # Ensure non-scripted `kiln new` in a temp dir outside the checkout receives `--sdk-path` pointing at repo_root.
    if (
        subcommand == "new"
        and "--scripted" not in rewritten
        and "--sdk-path" not in rewritten
        and "--sdk-git" not in rewritten
    ):
        rewritten.extend(["--sdk-path", str(repo_root)])

    return rewritten


def evaluate_execution(example, returncode, stdout_text, stderr_text, elapsed_ms):
    """Check exit code 0 and valid JSON `{"ok": true, ...}` stdout.

    For diagnostic `doctor` checks against an unbuilt project/target, exit code 1 with
    a valid `{"ok": true, "result": {"findings": [...]}}` envelope is accepted.
    """
    json_valid = False
    envelope_ok = False
    has_doctor_findings = False
    parse_error = None
    try:
        if example["subcommand"] == "loop" and "--polls" in example["args"]:
            events = [json.loads(line) for line in stdout_text.splitlines()]
            if len(events) < 2:
                raise ValueError("incomplete watch stream")
            for index, event in enumerate(events):
                expected = "stopped" if index == len(events) - 1 else "verification"
                result = event.get("result") if isinstance(event, dict) else None
                if not (
                    isinstance(result, dict)
                    and event.get("ok") is True
                    and result.get("event") == expected
                    and result.get("passed") is True
                ):
                    raise ValueError(f"expected successful {expected} event on line {index + 1}")
            parsed = events[-1]
        else:
            parsed = json.loads(stdout_text or "")
        json_valid = isinstance(parsed, dict)
        envelope_ok = bool(json_valid and parsed.get("ok") is True)
        if envelope_ok and isinstance(parsed.get("result"), dict):
            has_doctor_findings = isinstance(parsed["result"].get("findings"), list)
    except (ValueError, TypeError) as exc:
        parse_error = str(exc)

    failures = []
    if example["subcommand"] == "doctor":
        if returncode not in (0, 1):
            failures.append(f"exit_code={returncode}")
        if not json_valid:
            failures.append(f"invalid_json={parse_error or 'not a JSON object'}")
        elif not envelope_ok or not has_doctor_findings:
            failures.append("invalid_doctor_envelope")
    else:
        if returncode != 0:
            failures.append(f"exit_code={returncode}")
        if not json_valid:
            failures.append(f"invalid_json={parse_error or 'not a JSON object'}")
        elif not envelope_ok:
            failures.append("envelope.ok != true")
        elif example["subcommand"] == "loop" and (
            not isinstance(parsed.get("result"), dict) or parsed["result"].get("passed") is not True
        ):
            failures.append("result.passed != true")

    return {
        "doc": example["doc"],
        "line": example["line"],
        "subcommand": example["subcommand"],
        "command": example["raw_command"],
        "returncode": returncode,
        "json_valid": json_valid,
        "envelope_ok": envelope_ok,
        "bytes": len((stdout_text or "").encode("utf-8")),
        "elapsed_ms": round(float(elapsed_ms), 2),
        "passed": not failures,
        "failures": failures,
        "stderr_tail": (stderr_text or "").strip()[-240:],
    }


def run_doc_examples(kiln_bin, doc_paths, repo_root=ROOT):
    """Extract and execute all runnable `kiln` CLI examples across `doc_paths`."""
    all_runnable = []
    all_skipped = []
    for rel_doc in doc_paths:
        path = Path(rel_doc)
        if not path.is_absolute():
            path = repo_root / path
        if not path.is_file():
            raise FileNotFoundError(f"Documentation file not found: {path}")
        runnable, skipped = extract_runnable_examples(
            str(rel_doc), path.read_text(encoding="utf-8"), repo_root
        )
        all_runnable.extend(runnable)
        all_skipped.extend(skipped)

    results = []
    with tempfile.TemporaryDirectory(prefix="kiln-doc-examples-") as tmp_dir:
        sandbox_dir = Path(tmp_dir)
        new_counter = [0]
        # With wasm-bindgen available, editing an unbuilt game project starts a cold release
        # build that outlasts any sensible timeout. Hide it so the gate matches the CI runner.
        env = {**os.environ, "WASM_BINDGEN": str(sandbox_dir / "no-wasm-bindgen")}
        for example in all_runnable:
            args = rewrite_sandbox_args(example, sandbox_dir, repo_root, new_counter)
            argv = [str(kiln_bin)] + args
            started = time.monotonic()
            proc = subprocess.run(
                argv,
                cwd=str(repo_root),
                env=env,
                input=example["stdin"],
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
            elapsed_ms = (time.monotonic() - started) * 1000.0
            results.append(
                evaluate_execution(
                    example, proc.returncode, proc.stdout, proc.stderr, elapsed_ms
                )
            )

    passed_count = sum(1 for r in results if r["passed"])
    failed_count = len(results) - passed_count
    passed = len(results) > 0 and failed_count == 0
    return {
        "passed": passed,
        "kiln": str(kiln_bin),
        "docs": list(doc_paths),
        "executed": len(results),
        "passed_count": passed_count,
        "failed_count": failed_count,
        "skipped_count": len(all_skipped),
        "results": results,
        "skipped": all_skipped,
    }


def run_self_test():
    """Fast stdlib-only self-test of extraction, variable expansion, pipe parsing, and evaluation."""
    sample_md = """# Sample
```sh
KILN="$PWD/target/debug/kiln"
PROJECT="$PWD/examples/workshop-game"
SCENE=scenes/main.scene.json
"$KILN" context --project "$PROJECT" --compact
printf '%s\\n' '{"operation":"list","kind":"component"}' | \\
  "$KILN" --compact discover --project "$PROJECT" --request -
target/debug/kiln new ../my-game --template 3d-action # comment
target/debug/kiln play --project ../my-game --hot-reload
target/debug/kiln loop --request-json '{"operation":"watch"}'
target/debug/kiln loop --request-json '{"operation":"repair","publish":{}}'
target/debug/kiln collab status --url http://127.0.0.1:4242
/absolute/kiln/target/debug/kiln mcp --project /absolute/my-game
git clone https://example.com/repo.git
```
"""
    runnable, skipped = extract_runnable_examples("sample.md", sample_md, Path("/repo"))
    assert len(runnable) == 3, f"expected 3 runnable, got {runnable}"
    assert runnable[0]["subcommand"] == "context"
    assert runnable[0]["args"] == ["context", "--project", "/repo/examples/workshop-game", "--compact"]
    assert runnable[1]["subcommand"] == "discover"
    assert runnable[1]["stdin"] == '{"operation":"list","kind":"component"}\n'
    assert runnable[2]["subcommand"] == "new"
    assert runnable[2]["args"] == ["new", "../my-game", "--template", "3d-action"]

    reasons = {s["reason"] for s in skipped}
    assert "skipped_subcommand:play" in reasons
    assert "skipped_subcommand:collab" in reasons
    assert "placeholder_arguments" in reasons
    assert "non_kiln_command" in reasons

    ok_res = evaluate_execution(runnable[0], 0, '{"ok":true,"result":{}}', "", 5.2)
    assert ok_res["passed"] is True
    bad_res = evaluate_execution(runnable[0], 1, '{"ok":false,"error":{}}', "err", 4.1)
    assert bad_res["passed"] is False
    assert "exit_code=1" in bad_res["failures"]
    assert "envelope.ok != true" in bad_res["failures"]
    invalid_json_res = evaluate_execution(runnable[0], 0, "not-json", "", 1.0)
    assert invalid_json_res["passed"] is False
    assert any(f.startswith("invalid_json=") for f in invalid_json_res["failures"])

    assert sum(s["reason"] == "skipped_subcommand:loop" for s in skipped) == 2
    watch = dict(runnable[0], subcommand="loop", args=["loop", "--polls", "2"])
    verification = '{"ok":true,"result":{"event":"verification","passed":true}}\n'
    stopped = '{"ok":true,"result":{"event":"stopped","passed":true}}\n'
    stream = verification + stopped
    assert evaluate_execution(watch, 0, stream, "", 5)["passed"]
    assert not evaluate_execution(runnable[0], 0, stream, "", 5)["passed"]
    check = dict(runnable[0], subcommand="loop", args=["loop"])
    assert not evaluate_execution(check, 0, '{"ok":true,"result":{"passed":false}}', "", 5)["passed"]
    for broken in (
        verification,
        stopped,
        verification + "oops\n" + stopped,
        stream.replace('"passed":true', '"passed":false', 1),
        stream + verification,
    ):
        assert not evaluate_execution(watch, 0, broken, "", 5)["passed"]

    # Verify default repo docs actually yield runnable examples.
    total_repo_runnable = 0
    for rel in DEFAULT_DOCS:
        doc_file = ROOT / rel
        assert doc_file.is_file(), f"missing {doc_file}"
        doc_runnable, _ = extract_runnable_examples(
            rel, doc_file.read_text(encoding="utf-8"), ROOT
        )
        total_repo_runnable += len(doc_runnable)
    assert total_repo_runnable >= 10, f"expected >= 10 runnable doc examples, got {total_repo_runnable}"
    print(f"check-doc-examples self-test passed ({total_repo_runnable} runnable examples indexed)")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kiln", type=Path, default=None, help="Path to built kiln binary")
    parser.add_argument(
        "--docs",
        nargs="+",
        default=list(DEFAULT_DOCS),
        help="Markdown files to extract and test",
    )
    parser.add_argument("--json", action="store_true", help="Print structured JSON report")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run fast unit self-test without invoking kiln",
    )
    args = parser.parse_args()

    if args.self_test:
        return run_self_test()

    kiln_bin = resolve_kiln_binary(args.kiln)
    if not kiln_bin.is_file():
        msg = f"kiln binary not found at {kiln_bin}; build with `cargo build -p engine_cli --locked` or pass --kiln PATH"
        if args.json:
            print(json.dumps({"passed": False, "error": msg}, indent=2))
        else:
            print(f"ERROR: {msg}", file=sys.stderr)
        return 2

    report = run_doc_examples(kiln_bin, args.docs)
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        for item in report["results"]:
            status = "PASS" if item["passed"] else "FAIL"
            print(
                f"[{status}] {item['doc']}:{item['line']} ({item['subcommand']}, "
                f"{item['elapsed_ms']:.1f}ms, {item['bytes']} B): {item['command']}"
            )
            if not item["passed"]:
                print(f"       failures: {', '.join(item['failures'])}")
                if item["stderr_tail"]:
                    print(f"       stderr:   {item['stderr_tail']}")
        print(
            f"Doc examples: {report['passed_count']}/{report['executed']} passed "
            f"({report['skipped_count']} skipped interactive/build/non-kiln commands)"
        )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
