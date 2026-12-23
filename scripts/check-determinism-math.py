#!/usr/bin/env python3
"""Check deterministic simulation crates for platform-dependent float transcendentals.

Inherent `f32`/`f64` transcendental methods (`.sin()`, `.cos()`, `.atan2()`, `.powf()`,
`.exp()`, `.ln()`, `.log*()`, `.cbrt()`, `.hypot()`, etc.) delegate to the host platform's
`libm` under `std`, which can differ by 1+ ULP between native CPUs and `wasm32`.
Simulation crates must route transcendental math through the pinned `libm` crate
(e.g., `libm::cosf`, `libm::sinf`, `libm::atan2f`) or `glam` with `scalar-math` + `libm`.
"""
import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

SIMULATION_CRATES = (
    "engine_parallel",
    "engine_assets",
    "engine_model",
    "engine_numeric",
    "engine_core",
    "engine_ui",
    "engine_audio",
    "engine_animation",
    "engine_navigation",
    "engine_particles",
    "engine_script",
    "engine_features",
    "engine_physics",
    "engine_physics2d",
    "engine_platform",
    "engine_runtime",
    "engine_legacy",
    "game_arena",
)

TRANSCENDENTAL_METHODS = (
    "sin",
    "cos",
    "tan",
    "acos",
    "asin",
    "atan",
    "atan2",
    "sin_cos",
    "powf",
    "exp",
    "exp2",
    "exp_m1",
    "ln",
    "ln_1p",
    "log",
    "log2",
    "log10",
    "cbrt",
    "hypot",
    "sinh",
    "cosh",
    "tanh",
    "asinh",
    "acosh",
    "atanh",
)

METHOD_RE = re.compile(
    r"(?:\.\s*(?P<method>"
    + "|".join(TRANSCENDENTAL_METHODS)
    + r")\s*\()|(?:\b(?:f32|f64)::(?P<ufcs>"
    + "|".join(TRANSCENDENTAL_METHODS)
    + r")\s*\()"
)

# Narrow allowlist for non-float domain methods that share a transcendental name.
# Keyed by (repo-relative POSIX path, method name).
NON_FLOAT_METHOD_ALLOWLIST = {
    ("crates/engine_numeric/src/transcend.rs", "log10"): "BigNum::log10 deterministic integer/table method",
}

ALLOW_MARKER_RE = re.compile(r"determinism-math:\s*allow\b")


def strip_comments_and_strings(code: str) -> str:
    """Strip Rust comments and string/char literals while preserving line numbers."""
    out = []
    i = 0
    n = len(code)
    while i < n:
        c = code[i]
        if c == "/" and i + 1 < n and code[i + 1] == "/":
            while i < n and code[i] != "\n":
                i += 1
            continue
        if c == "/" and i + 1 < n and code[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if code[i] == "/" and i + 1 < n and code[i + 1] == "*":
                    depth += 1
                    i += 2
                elif code[i] == "*" and i + 1 < n and code[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if code[i] == "\n":
                        out.append("\n")
                    i += 1
            continue
        if (
            (c == "r" or (c == "b" and i + 1 < n and code[i + 1] == "r"))
            and (i == 0 or not (code[i - 1].isalnum() or code[i - 1] == "_"))
        ):
            j = i + (2 if c == "b" else 1)
            hashes = 0
            while j < n and code[j] == "#":
                hashes += 1
                j += 1
            if j < n and code[j] == '"':
                j += 1
                out.append('""')
                end_seq = '"' + "#" * hashes
                while j < n:
                    if code.startswith(end_seq, j):
                        j += len(end_seq)
                        break
                    if code[j] == "\n":
                        out.append("\n")
                    j += 1
                i = j
                continue
        if c == '"':
            out.append('""')
            i += 1
            while i < n:
                if code[i] == "\\" and i + 1 < n:
                    if code[i + 1] == "\n":
                        out.append("\n")
                    i += 2
                elif code[i] == '"':
                    i += 1
                    break
                else:
                    if code[i] == "\n":
                        out.append("\n")
                    i += 1
            continue
        if c == "'" and i + 1 < n:
            if code[i + 1] == "\\":
                j = i + 2
                while j < n and code[j] != "'" and code[j] != "\n":
                    j += 1
                if j < n and code[j] == "'":
                    out.append("''")
                    i = j + 1
                    continue
            elif i + 2 < n and code[i + 2] == "'":
                out.append("''")
                i += 3
                continue
        out.append(c)
        i += 1
    return "".join(out)


def is_test_only_cfg_line(line: str) -> bool:
    match = re.search(r"#\s*\[\s*cfg\s*\((.*)\)\s*\]", line)
    if not match:
        return False
    inner = match.group(1).strip()
    if inner == "test":
        return True
    if inner.startswith("all(") and re.search(r"(?<!not\()\btest\b", inner):
        if "not(test)" in inner.replace(" ", ""):
            return False
        return True
    return False


def find_cfg_test_lines(lines: list) -> set:
    test_lines = set()
    n = len(lines)
    i = 0
    while i < n:
        if is_test_only_cfg_line(lines[i]):
            test_lines.add(i + 1)
            j = i + 1
            brace_depth = 0
            found_brace = False
            while j < n:
                test_lines.add(j + 1)
                opens = lines[j].count("{")
                closes = lines[j].count("}")
                if opens > 0:
                    found_brace = True
                brace_depth += opens - closes
                if found_brace and brace_depth <= 0:
                    break
                if not found_brace and ";" in lines[j] and not lines[j].strip().startswith("#"):
                    break
                j += 1
            i = j + 1
        else:
            i += 1
    return test_lines


def discover_cfg_test_external_files(root: Path, rs_files: list) -> set:
    external = set()
    for rel in rs_files:
        path = root / rel
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        parent = Path(rel).parent
        stem = Path(rel).stem
        for i, line in enumerate(lines):
            if not is_test_only_cfg_line(line):
                continue
            path_override = None
            for k in range(i, min(i + 5, len(lines))):
                pm = re.search(r'#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]', lines[k])
                if pm:
                    path_override = pm.group(1)
                mm = re.search(r"\bmod\s+([a-zA-Z0-9_]+)\s*;", lines[k])
                if mm:
                    if path_override:
                        cand = (root / parent / path_override).resolve()
                        try:
                            external.add(cand.relative_to(root.resolve()).as_posix())
                        except ValueError:
                            pass
                    else:
                        modname = mm.group(1)
                        for cand in (
                            parent / f"{modname}.rs",
                            parent / modname / "mod.rs",
                            parent / stem / f"{modname}.rs",
                            parent / stem / modname / "mod.rs",
                        ):
                            if (root / cand).exists():
                                external.add(cand.as_posix())
                                if cand.name == "mod.rs":
                                    prefix = cand.parent.as_posix() + "/"
                                    for other in rs_files:
                                        if other.startswith(prefix):
                                            external.add(other)
                    break

    changed = True
    while changed:
        changed = False
        for rel in list(external):
            path = root / rel
            if not path.exists():
                continue
            text = path.read_text(encoding="utf-8", errors="replace")
            parent = Path(rel).parent
            stem = Path(rel).stem
            for mm in re.finditer(r"(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-zA-Z0-9_]+)\s*;", text):
                modname = mm.group(1)
                for cand in (
                    parent / f"{modname}.rs",
                    parent / modname / "mod.rs",
                    parent / stem / f"{modname}.rs",
                    parent / stem / modname / "mod.rs",
                ):
                    posix = cand.as_posix()
                    if (root / cand).exists() and posix not in external:
                        external.add(posix)
                        changed = True
    return external


def scan_source(rel: str, raw: str, allowlist: dict = None) -> list:
    allowlist = NON_FLOAT_METHOD_ALLOWLIST if allowlist is None else allowlist
    stripped = strip_comments_and_strings(raw)
    raw_lines = raw.splitlines()
    str_lines = stripped.splitlines()
    test_lines = find_cfg_test_lines(str_lines)
    diagnostics = []
    for idx, sl in enumerate(str_lines):
        lineno = idx + 1
        if lineno in test_lines:
            continue
        raw_line = raw_lines[idx]
        if ALLOW_MARKER_RE.search(raw_line):
            continue
        for match in METHOD_RE.finditer(sl):
            fn_name = match.group("method") or match.group("ufcs")
            if (rel, fn_name) in allowlist:
                continue
            diagnostics.append(
                {
                    "code": "platform_transcendental",
                    "file": rel,
                    "line": lineno,
                    "method": fn_name,
                    "message": (
                        f"{rel}:{lineno}: inherent float transcendental `{fn_name}` in "
                        "deterministic simulation code; use pinned `libm` instead"
                    ),
                    "snippet": raw_line.strip(),
                }
            )
    return diagnostics


def check_repo(root: Path, crates: tuple = SIMULATION_CRATES) -> dict:
    rs_files = []
    for crate in crates:
        src_dir = root / "crates" / crate / "src"
        if not src_dir.is_dir():
            continue
        for path in sorted(src_dir.rglob("*.rs")):
            rs_files.append(path.relative_to(root).as_posix())

    external_tests = discover_cfg_test_external_files(root, rs_files)
    diagnostics = []
    scanned_files = 0
    for rel in rs_files:
        name = Path(rel).name
        if (
            rel in external_tests
            or name == "tests.rs"
            or name.endswith("_test.rs")
            or name.endswith("_tests.rs")
        ):
            continue
        scanned_files += 1
        raw = (root / rel).read_text(encoding="utf-8", errors="replace")
        diagnostics.extend(scan_source(rel, raw))

    return {
        "passed": not diagnostics,
        "crates_checked": list(crates),
        "files_scanned": scanned_files,
        "diagnostics": diagnostics,
    }


def self_test() -> dict:
    cases = 0

    def expect_pass(rel: str, src: str):
        nonlocal cases
        diags = scan_source(rel, src)
        assert not diags, f"Expected pass for {rel}, got {diags}"
        cases += 1

    def expect_fail(rel: str, src: str, method: str):
        nonlocal cases
        diags = scan_source(rel, src)
        assert any(d["method"] == method for d in diags), f"Expected {method} failure, got {diags}"
        cases += 1

    # Positive controls (safe deterministic patterns & ignored contexts)
    expect_pass("crates/engine_physics2d/src/a.rs", "let y = libm::cosf(angle);\n")
    expect_pass("crates/engine_physics2d/src/a.rs", "// angle.cos() in comment\nlet s = \"x.sin()\";\n")
    expect_pass("crates/engine_physics2d/src/a.rs", "/* x.tan() /* nested y.exp() */ */\nlet z = 1.0;\n")
    expect_pass(
        "crates/engine_physics2d/src/a.rs",
        "#[cfg(test)]\nmod tests {\n    fn t(x: f32) -> f32 { x.cos() }\n}\n",
    )
    expect_pass(
        "crates/engine_physics2d/src/a.rs",
        "#[cfg(all(test, feature = \"foo\"))]\nfn t(x: f32) -> f32 { x.sin() }\n",
    )
    expect_pass(
        "crates/engine_numeric/src/transcend.rs",
        "fn f(x: &BigNum) { let _ = x.log10(); }\n",
    )
    expect_pass(
        "crates/engine_core/src/custom.rs",
        "let _ = custom.log(); // determinism-math: allow (Logger::log)\n",
    )

    # Negative controls (must fail)
    expect_fail("crates/engine_physics2d/src/a.rs", "let y = angle.cos();\n", "cos")
    expect_fail("crates/engine_core/src/a.rs", "let y = f32::sin(angle);\n", "sin")
    expect_fail("crates/engine_features/src/a.rs", "let y = f64::atan2(a, b);\n", "atan2")
    expect_fail("crates/engine_runtime/src/a.rs", "let y = x.powf(2.5);\n", "powf")
    expect_fail("crates/engine_model/src/a.rs", "let (s, c) = x.sin_cos();\n", "sin_cos")

    return {"passed": True, "self_test_cases": cases}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true", help="Emit structured JSON diagnostics")
    parser.add_argument("--self-test", action="store_true", help="Run positive/negative self-tests")
    args = parser.parse_args(argv)

    result = self_test() if args.self_test else check_repo(ROOT)
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        status = "PASS" if result["passed"] else "FAIL"
        if args.self_test:
            print(f"Determinism math self-test: {status} ({result['self_test_cases']} cases)")
        else:
            print(
                f"Determinism math check: {status} "
                f"({len(result['crates_checked'])} crates, {result['files_scanned']} prod files)"
            )
            for diag in result.get("diagnostics", []):
                print(diag["message"])
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
