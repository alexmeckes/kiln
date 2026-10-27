#!/usr/bin/env python3
"""Check the Engine Embedding ABI v1 header (docs/mobile-hosts.md, rules A1-A12, W4-W5).

Without arguments it proves the header itself:

  1. the functions declared in engine_host.h equal abi_symbols.txt;
  2. tests/abi_test.c compiles as strict C11 and C++17 and runs against
     tests/abi_stub.c on this Mac (call sequence and argument cases);
  3. the LP64 layout the C compiler computes equals layout.json, which
     MobileCore's Rust layout test also reads (MH-02a);
  4. the header compiles for arm64 iOS, the iOS Simulator and Android API 26
     (NDK clang), imports as the clang module EngineCore, and type-checks from
     Swift exactly as the iOS shell will call it.

With --library it checks a built artifact instead: the defined engine_host_*
symbols of a staticlib (.a) or cdylib (.so) must equal abi_symbols.txt, plus
JNI_OnLoad for Android (rule W5). MH-02a, MH-03a, MH-04a and export use this.

Python 3.9 standard library only. Build products go to a fresh directory under
test-results/abi/ that is removed on success unless --keep is given.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
HEADER = HERE / "engine_host.h"
SYMBOLS = HERE / "abi_symbols.txt"
LAYOUT = HERE / "layout.json"
TESTS = HERE / "tests"
STRICT = ["-Wall", "-Wextra", "-Werror", "-pedantic"]
NDK_VERSION = "29.0.14206865"


def run(command, **kwargs):
    return subprocess.run(command, capture_output=True, text=True, **kwargs)


def tail(result):
    text = (result.stderr or result.stdout or "").strip().splitlines()
    return " | ".join(text[-4:])


def expected_symbols(platform=None):
    names = set()
    for line in SYMBOLS.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("android:"):
            if platform == "android":
                names.add(line.split(":", 1)[1])
            continue
        names.add(line)
    return names


def declared_functions():
    text = re.sub(r"/\*.*?\*/", "", HEADER.read_text(), flags=re.S)
    return set(re.findall(r"\b(engine_host_[a-z_]+)\s*\(", text))


def xcrun(tool):
    try:
        result = run(["xcrun", "--find", tool])
    except FileNotFoundError:
        return None
    return result.stdout.strip() if result.returncode == 0 else None


def sdk_path(sdk):
    try:
        result = run(["xcrun", "--show-sdk-path", "--sdk", sdk])
    except FileNotFoundError:
        return None
    return result.stdout.strip() if result.returncode == 0 else None


def ndk_clang():
    roots = [os.environ.get("ANDROID_NDK_HOME")]
    home = os.environ.get("ANDROID_HOME") or str(Path.home() / "Library/Android/sdk")
    roots.append(str(Path(home) / "ndk" / NDK_VERSION))
    for root in filter(None, roots):
        for host in ("darwin-x86_64", "linux-x86_64"):
            clang = Path(root) / "toolchains/llvm/prebuilt" / host / "bin/clang"
            if clang.is_file():
                return str(clang)
    return None


class Report:
    def __init__(self):
        self.failed = 0

    def line(self, status, step, detail=""):
        if status == "FAIL":
            self.failed += 1
        print(f"{status} {step}" + (f": {detail}" if detail else ""))


def check_header(report, out, write_layout):
    declared, listed = declared_functions(), expected_symbols()
    if declared == listed:
        report.line("PASS", "symbols", f"{len(declared)} functions match abi_symbols.txt")
    else:
        report.line("FAIL", "symbols", f"header only {sorted(declared - listed)}, list only {sorted(listed - declared)}")

    clang = xcrun("clang") or shutil.which("clang")
    if not clang:
        report.line("FAIL", "host-c11", "clang not found")
        return
    binary = out / "abi_test"
    result = run([clang, "-std=c11", *STRICT, "-I", str(HERE), str(TESTS / "abi_test.c"),
                  str(TESTS / "abi_stub.c"), "-o", str(binary)])
    if result.returncode != 0:
        report.line("FAIL", "host-c11", tail(result))
        return
    result = run([str(binary)])
    report.line("PASS" if result.returncode == 0 else "FAIL", "host-c11-run", tail(result))

    result = run([str(binary), "--layout"])
    if result.returncode != 0:
        report.line("FAIL", "layout", tail(result))
    else:
        computed = json.loads(result.stdout)
        if write_layout:
            LAYOUT.write_text(json.dumps(computed, indent=2, sort_keys=True) + "\n")
            report.line("PASS", "layout", f"wrote {LAYOUT.name}")
        elif not LAYOUT.is_file():
            report.line("FAIL", "layout", "layout.json missing; run with --write-layout")
        elif json.loads(LAYOUT.read_text()) != computed:
            report.line("FAIL", "layout", "computed layout differs from layout.json")
        else:
            report.line("PASS", "layout", "matches layout.json")

    result = run([clang, "-x", "c++", "-std=c++17", *STRICT, "-fsyntax-only", "-I", str(HERE),
                  str(TESTS / "abi_test.c")])
    report.line("PASS" if result.returncode == 0 else "FAIL", "host-c++17", tail(result))

    stub = out / "abi_stub.o"
    result = run([clang, "-std=c11", *STRICT, "-c", "-I", str(HERE), str(TESTS / "abi_stub.c"), "-o", str(stub)])
    if result.returncode == 0:
        missing, extra = library_symbols(stub, None)
        detail = "stub defines exactly the listed symbols" if not (missing or extra) else f"missing {missing}, extra {extra}"
        report.line("FAIL" if (missing or extra) else "PASS", "stub-symbols", detail)
    else:
        report.line("FAIL", "stub-symbols", tail(result))

    for step, sdk, target in (("ios-device", "iphoneos", "arm64-apple-ios16.0"),
                              ("ios-simulator", "iphonesimulator", "arm64-apple-ios16.0-simulator")):
        root = sdk_path(sdk)
        if not root:
            report.line("SKIP", step, f"no {sdk} SDK")
            continue
        result = run([clang, "-std=c11", *STRICT, "-fsyntax-only", "-target", target, "-isysroot", root,
                      "-I", str(HERE), str(TESTS / "abi_test.c")])
        report.line("PASS" if result.returncode == 0 else "FAIL", step, tail(result))

    android = ndk_clang()
    if android:
        result = run([android, "--target=aarch64-linux-android26", "-std=c11", *STRICT, "-fsyntax-only",
                      "-I", str(HERE), str(TESTS / "abi_test.c")])
        report.line("PASS" if result.returncode == 0 else "FAIL", "android-api26", tail(result))
    else:
        report.line("SKIP", "android-api26", f"NDK {NDK_VERSION} not found")

    root = sdk_path("iphoneos")
    if root:
        result = run([clang, "-fmodules", f"-fmodules-cache-path={out / 'clang-modules'}", "-fsyntax-only",
                      *STRICT, "-target", "arm64-apple-ios16.0", "-isysroot", root, "-I", str(HERE),
                      str(TESTS / "abi_module.m")])
        report.line("PASS" if result.returncode == 0 else "FAIL", "clang-module", tail(result))
        swiftc = xcrun("swiftc")
        if swiftc:
            result = run([swiftc, "-typecheck", "-target", "arm64-apple-ios16.0", "-sdk", root, "-I", str(HERE),
                          "-module-cache-path", str(out / "swift-modules"), str(TESTS / "abi_swift_check.swift")])
            report.line("PASS" if result.returncode == 0 else "FAIL", "swift-import", tail(result))
        else:
            report.line("SKIP", "swift-import", "swiftc not found")
    else:
        report.line("SKIP", "clang-module", "no iphoneos SDK")
        report.line("SKIP", "swift-import", "no iphoneos SDK")


def library_symbols(path, platform):
    """Return (missing, extra) between the artifact's defined ABI symbols and the list."""
    path = Path(path)
    if path.suffix == ".so":
        nm = ndk_clang()
        nm = str(Path(nm).with_name("llvm-nm")) if nm else (shutil.which("llvm-nm") or "nm")
        result = run([nm, "-D", "--defined-only", str(path)])
    else:
        result = run([xcrun("nm") or "nm", "-g", "-U", str(path)])
    if result.returncode != 0:
        raise SystemExit(f"FAIL nm: {tail(result)}")
    defined = set()
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) >= 3 and parts[-2] in ("T", "t"):
            name = parts[-1].lstrip("_") if parts[-1].startswith("_engine_host_") or parts[-1] == "_JNI_OnLoad" else parts[-1]
            if name.startswith("engine_host_") or name == "JNI_OnLoad":
                defined.add(name)
    expected = expected_symbols(platform)
    return sorted(expected - defined), sorted(defined - expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--library", help="built staticlib (.a) or cdylib (.so) to check instead of the header")
    parser.add_argument("--platform", choices=["ios", "android"], help="platform of --library")
    parser.add_argument("--write-layout", action="store_true", help="rewrite layout.json from the C compiler")
    parser.add_argument("--keep", action="store_true", help="keep the build directory")
    args = parser.parse_args()
    report = Report()
    if args.library:
        platform = args.platform or ("android" if args.library.endswith(".so") else "ios")
        missing, extra = library_symbols(args.library, platform)
        ok = not (missing or extra)
        report.line("PASS" if ok else "FAIL", "library-symbols",
                    "exports exactly the ABI v1 symbols" if ok else f"missing {missing}, extra {extra}")
        return 1 if report.failed else 0
    base = Path.cwd() / "test-results" / "abi"
    base.mkdir(parents=True, exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="check-abi-", dir=base))
    try:
        check_header(report, out, args.write_layout)
    finally:
        if args.keep or report.failed:
            print(f"build directory kept: {out}")
        else:
            shutil.rmtree(out, ignore_errors=True)
            if not any(base.iterdir()):
                base.rmdir()
    print("check_abi: " + ("FAILED" if report.failed else "ok"))
    return 1 if report.failed else 0


if __name__ == "__main__":
    sys.exit(main())
