#!/usr/bin/env python3
"""Enforce Kiln's workspace `unsafe` boundary policy offline.

Policy:
1. Only explicitly allowlisted FFI / OS-syscall / concurrency-primitive crates may contain
   production `unsafe` code (`engine_parallel`, `engine_desktop`, `engine_ios_scene`,
   `engine_cli`, plus `engine_android` exclusively for Android C ABI macro expansion).
2. Every non-allowlisted workspace crate MUST:
   - contain zero production `unsafe` tokens under `src/`, and
   - declare `#![forbid(unsafe_code)]` (or `#![cfg_attr(not(test), forbid(unsafe_code))]`
     where native unit-test-only instrumentation exists) in its crate root.
"""
import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Crates explicitly permitted to contain audited production `unsafe` code.
ALLOWED_PROD_UNSAFE_CRATES = {
    "engine_parallel": "Single audited zero-dependency persistent scoped worker pool",
    "engine_desktop": "Native mobile C ABI, JNI bridge, crash unwinding, and OS asset/sysconf FFI",
    "engine_ios_scene": "iOS UIScene C ABI boundary",
    "engine_cli": "OS process/memory syscalls (getrusage and Win32 probes)",
}

# Crates that expand FFI `unsafe` via macro on a specific target OS only and forbid it elsewhere.
TARGET_GATED_FORBID_CRATES = {
    "engine_android": {
        "required_attr": '#![cfg_attr(not(target_os = "android"), forbid(unsafe_code))]',
        "reason": "Invokes engine_desktop::engine_host_exports! under cfg(target_os = \"android\")",
    },
}

# Crates that use `#![cfg_attr(not(test), forbid(unsafe_code))]` due to native test-only unsafe.
TEST_EXEMPT_FORBID_CRATES = {
    "engine_core": "Native cfg(test)-only GlobalAlloc counting allocator in entity_lifecycle::staging_bench",
}

UNSAFE_KW_RE = re.compile(r"\bunsafe\b")
FORBID_UNCONDITIONAL_RE = re.compile(r"#!\s*\[\s*forbid\s*\(\s*unsafe_code\s*\)\s*\]")
FORBID_NOT_TEST_RE = re.compile(
    r"#!\s*\[\s*cfg_attr\s*\(\s*not\s*\(\s*test\s*\)\s*,\s*forbid\s*\(\s*unsafe_code\s*\)\s*\)\s*\]"
)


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


def discover_cfg_test_external_files(crate_root: Path, rs_files: list) -> set:
    external = set()
    for rel in rs_files:
        path = crate_root / rel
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
                        cand = (crate_root / parent / path_override).resolve()
                        try:
                            external.add(cand.relative_to(crate_root.resolve()).as_posix())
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
                            if (crate_root / cand).exists():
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
            path = crate_root / rel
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
                    if (crate_root / cand).exists() and posix not in external:
                        external.add(posix)
                        changed = True
    return external


def count_prod_unsafe(src_text: str) -> list:
    stripped = strip_comments_and_strings(src_text)
    raw_lines = src_text.splitlines()
    str_lines = stripped.splitlines()
    test_lines = find_cfg_test_lines(str_lines)
    hits = []
    for idx, sl in enumerate(str_lines):
        lineno = idx + 1
        if lineno in test_lines:
            continue
        if UNSAFE_KW_RE.search(sl):
            hits.append((lineno, raw_lines[idx].strip()))
    return hits


def check_crate_root_forbid(crate_name: str, root_text: str) -> str:
    """Return an error string if the crate root lacks its required forbid(unsafe_code) attribute."""
    stripped = strip_comments_and_strings(root_text)
    if crate_name in TARGET_GATED_FORBID_CRATES:
        req = TARGET_GATED_FORBID_CRATES[crate_name]["required_attr"]
        if req in root_text or FORBID_UNCONDITIONAL_RE.search(stripped):
            return ""
        return f"{crate_name}: missing `{req}` in crate root"
    if crate_name in TEST_EXEMPT_FORBID_CRATES:
        if FORBID_UNCONDITIONAL_RE.search(stripped) or FORBID_NOT_TEST_RE.search(stripped):
            return ""
        return f"{crate_name}: missing `#![forbid(unsafe_code)]` or `#![cfg_attr(not(test), forbid(unsafe_code))]`"
    if FORBID_UNCONDITIONAL_RE.search(stripped):
        return ""
    return f"{crate_name}: missing `#![forbid(unsafe_code)]` in crate root"


def check_workspace(root: Path, metadata: dict) -> dict:
    members = set(metadata["workspace_members"])
    packages = {p["name"]: p for p in metadata["packages"] if p["id"] in members}
    diagnostics = []
    prod_unsafe_summary = {}

    for name in sorted(ALLOWED_PROD_UNSAFE_CRATES.keys() - packages.keys()):
        diagnostics.append(
            {
                "code": "stale_allowlist_crate",
                "crate": name,
                "message": f"Allowlisted crate `{name}` is absent from workspace",
            }
        )

    for name in sorted(packages.keys()):
        pkg = packages[name]
        crate_dir = Path(pkg["manifest_path"]).parent
        src_dir = crate_dir / "src"
        if not src_dir.is_dir():
            continue

        rs_files = [p.relative_to(crate_dir).as_posix() for p in sorted(src_dir.rglob("*.rs"))]
        external_tests = discover_cfg_test_external_files(crate_dir, rs_files)
        prod_hits = []
        for rel in rs_files:
            fname = Path(rel).name
            if (
                rel in external_tests
                or fname == "tests.rs"
                or fname.endswith("_test.rs")
                or fname.endswith("_tests.rs")
            ):
                continue
            raw = (crate_dir / rel).read_text(encoding="utf-8", errors="replace")
            for lineno, snippet in count_prod_unsafe(raw):
                prod_hits.append((rel, lineno, snippet))

        if prod_hits:
            prod_unsafe_summary[name] = len(prod_hits)

        if name in ALLOWED_PROD_UNSAFE_CRATES:
            continue

        # Must have zero prod unsafe
        for rel, lineno, snippet in prod_hits:
            diagnostics.append(
                {
                    "code": "forbidden_prod_unsafe",
                    "crate": name,
                    "file": f"crates/{name}/{rel}",
                    "line": lineno,
                    "message": (
                        f"{name} ({rel}:{lineno}): production `unsafe` outside allowlisted "
                        f"FFI/OS/pool crates: {snippet}"
                    ),
                }
            )

        # Must declare forbid(unsafe_code) in crate root (`src/lib.rs` or `src/main.rs`)
        root_file = src_dir / "lib.rs"
        if not root_file.exists():
            root_file = src_dir / "main.rs"
        if root_file.exists():
            err = check_crate_root_forbid(name, root_file.read_text(encoding="utf-8", errors="replace"))
            if err:
                diagnostics.append(
                    {
                        "code": "missing_forbid_unsafe",
                        "crate": name,
                        "file": root_file.relative_to(root).as_posix(),
                        "message": err,
                    }
                )

    return {
        "passed": not diagnostics,
        "workspace_crates": len(packages),
        "allowlisted_crates": sorted(ALLOWED_PROD_UNSAFE_CRATES.keys()),
        "prod_unsafe_lines_by_crate": prod_unsafe_summary,
        "diagnostics": diagnostics,
    }


def self_test() -> dict:
    cases = 0

    # 1. Prod unsafe detection ignores comments, strings, and #[cfg(test)]
    assert not count_prod_unsafe("// unsafe {}\nlet s = \"unsafe\";\n")
    cases += 1
    assert not count_prod_unsafe("#[cfg(test)]\nmod t { fn f() { unsafe {} } }\n")
    cases += 1
    assert not count_prod_unsafe("#[cfg(all(test, not(target_arch = \"wasm32\")))]\nunsafe impl A for B {}\n")
    cases += 1
    assert len(count_prod_unsafe("pub fn f() { unsafe { g() } }\n")) == 1
    cases += 1
    assert len(count_prod_unsafe("#[unsafe(no_mangle)]\npub extern \"C\" fn f() {}\n")) == 1
    cases += 1

    # 2. Crate root attribute enforcement
    assert check_crate_root_forbid("engine_model", "#![forbid(unsafe_code)]\npub fn f() {}\n") == ""
    cases += 1
    assert check_crate_root_forbid("engine_model", "// #![forbid(unsafe_code)]\npub fn f() {}\n") != ""
    cases += 1
    assert check_crate_root_forbid(
        "engine_core", "#![cfg_attr(not(test), forbid(unsafe_code))]\n"
    ) == ""
    cases += 1
    assert check_crate_root_forbid(
        "engine_model", "#![cfg_attr(not(test), forbid(unsafe_code))]\n"
    ) != ""
    cases += 1
    assert check_crate_root_forbid(
        "engine_android", '#![cfg_attr(not(target_os = "android"), forbid(unsafe_code))]\n'
    ) == ""
    cases += 1

    return {"passed": True, "self_test_cases": cases}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", action="store_true", help="Emit structured JSON diagnostics")
    parser.add_argument("--self-test", action="store_true", help="Run positive/negative self-tests")
    args = parser.parse_args(argv)

    try:
        if args.self_test:
            result = self_test()
        else:
            output = subprocess.run(
                ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked", "--offline"],
                cwd=ROOT,
                capture_output=True,
                text=True,
                check=True,
            )
            result = check_workspace(ROOT, json.loads(output.stdout))
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        detail = error.stderr if isinstance(error, subprocess.CalledProcessError) else str(error)
        result = {"passed": False, "diagnostics": [{"code": "check_failed", "message": detail}]}

    if args.json:
        print(json.dumps(result, indent=2))
    else:
        status = "PASS" if result["passed"] else "FAIL"
        if args.self_test:
            print(f"Unsafe policy self-test: {status} ({result['self_test_cases']} cases)")
        else:
            print(
                f"Unsafe policy check: {status} "
                f"({result.get('workspace_crates', 0)} workspace crates, "
                f"{len(result.get('allowlisted_crates', []))} allowlisted)"
            )
            for diag in result.get("diagnostics", []):
                print(f"{diag['code']}: {diag['message']}")
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
