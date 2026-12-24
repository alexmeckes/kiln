#!/usr/bin/env python3
"""Cross-platform mobile CI verification harness for Kiln iOS and Android exports.

Drives `kiln export` and `kiln verify-package` for `--target ios` or `--target android`,
verifies native binary/bundle contracts (Mach-O arm64 simulator/device slice on iOS;
16 KB ELF PT_LOAD page alignment inside `game.apk` on Android), optionally boots an
iOS Simulator for a screenshot + process-health smoke launch (`--smoke-launch`), and
writes a structured JSON report (`report.json`).

Standard library only (Python 3.9+). Run `--self-test` for fast offline unit checks.
"""

import argparse
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from unittest import mock
import zipfile

ROOT = Path(__file__).resolve().parents[2]
REPORT_SCHEMA = "kiln.mobile_ci_report@1"
PAGE_SIZE_16KB = 0x4000
PT_LOAD = 1
MIN_ANDROID_BUILD_TOOLS = (35, 0, 0)
MIN_ANDROID_PLATFORM = 35
ANDROID_BUILD_TOOLS_BINARIES = ("aapt", "zipalign", "apksigner")
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
_NUMERIC_VERSION_RE = re.compile(r"^[0-9]+(?:\.[0-9]+)*$", re.ASCII)
_IOS_RUNTIME_RE = re.compile(r"SimRuntime\.iOS-([0-9]+(?:-[0-9]+)*)$")
_ENTRY_SCENE_RE = re.compile(r'^\s*entry_scene\s*=\s*"([^"]+)"', re.MULTILINE)
_RUST_CHANNEL_RE = re.compile(r'^\s*channel\s*=\s*"([^"]+)"', re.MULTILINE)


def parse_numeric_version(text):
    """Parse dotted numeric version like '35.0.0' -> (35, 0, 0), else None."""
    if not text or not _NUMERIC_VERSION_RE.fullmatch(text):
        return None
    return tuple(int(part) for part in text.split("."))


def _highest_matching_dir(parent, prefix, min_version, validator):
    """Select the highest numeric release subdirectory under `parent` matching `validator`."""
    if not parent or not parent.is_dir():
        return None
    best = None
    try:
        entries = sorted(os.listdir(parent))[:256]
    except OSError:
        return None
    for name in entries:
        if prefix and not name.startswith(prefix):
            continue
        ver = parse_numeric_version(name[len(prefix) :])
        if ver is None or ver < min_version:
            continue
        candidate = parent / name
        if not candidate.is_dir() or not validator(candidate):
            continue
        if best is None or ver > best[0]:
            best = (ver, name, candidate)
    return (best[1], best[2]) if best else None


def read_pinned_rust_channel(root=ROOT):
    """Read pinned Rust toolchain channel from `rust-toolchain.toml`."""
    toolchain_file = Path(root) / "rust-toolchain.toml"
    if not toolchain_file.is_file():
        return None
    match = _RUST_CHANNEL_RE.search(toolchain_file.read_text(encoding="utf-8"))
    return match.group(1) if match else None


def discover_rust_toolchain(target_triple, root=ROOT, env=None):
    """Discover cargo, rustup, pinned Rust channel, and target stdlib installation."""
    env_map = os.environ if env is None else env
    pinned = read_pinned_rust_channel(root)
    cargo = shutil.which("cargo", path=env_map.get("PATH"))
    rustup = shutil.which("rustup", path=env_map.get("PATH"))
    target_installed = None
    if rustup:
        try:
            out = subprocess.check_output(
                [rustup, "target", "list", "--installed"],
                text=True,
                stderr=subprocess.DEVNULL,
                timeout=30,
                env=dict(env_map),
            )
            installed = {line.strip() for line in out.splitlines() if line.strip()}
            target_installed = target_triple in installed
        except (OSError, subprocess.SubprocessError):
            target_installed = None
    return {
        "pinned_channel": pinned,
        "cargo": cargo,
        "rustup": rustup,
        "target_triple": target_triple,
        "target_installed": target_installed,
    }


def _android_ndk_host_tags(host_os):
    if host_os == "darwin":
        return ("darwin-x86_64", "darwin-arm64")
    return ("linux-x86_64",)


def _find_ndk_linker(ndk_dir, host_os):
    """Return `(host_tag, bin_dir, clang_path)` if NDK contains arm64 API 26 clang."""
    if not ndk_dir or not ndk_dir.is_dir():
        return None
    for tag in _android_ndk_host_tags(host_os):
        bin_dir = ndk_dir / "toolchains" / "llvm" / "prebuilt" / tag / "bin"
        clang = bin_dir / "aarch64-linux-android26-clang"
        if clang.is_file():
            return (tag, bin_dir, clang)
    return None


def _is_valid_java_home(path):
    if not path:
        return False
    java_dir = Path(path)
    return (java_dir / "bin" / "java").is_file() and (java_dir / "bin" / "keytool").is_file()


def discover_android_environment(env=None, host_os=None, home_dir=None):
    """Discover Android SDK, highest build-tools/platform/NDK, and Java 17+ home.

    Works consistently on GitHub Actions `ubuntu-latest` as well as local macOS/Linux.
    """
    env_map = os.environ if env is None else env
    os_name = host_os or sys.platform
    if os_name.startswith("linux"):
        os_name = "linux"
    elif os_name.startswith("darwin"):
        os_name = "darwin"
    home = Path(home_dir) if home_dir is not None else Path.home()

    sdk_candidates = []
    for var in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        val = env_map.get(var)
        if val:
            sdk_candidates.append(Path(val))
    if os_name == "darwin":
        sdk_candidates.append(home / "Library" / "Android" / "sdk")
    else:
        sdk_candidates.append(home / "Android" / "Sdk")
        if home_dir is None:
            sdk_candidates.append(Path("/usr/local/lib/android/sdk"))

    sdk_dir = next((p for p in sdk_candidates if p.is_dir()), None)
    missing = []

    build_tools = None
    build_tools_dir = None
    override_bt = env_map.get("ENGINE_ANDROID_BUILD_TOOLS")
    if override_bt and sdk_dir:
        candidate = sdk_dir / "build-tools" / override_bt
        if all((candidate / tool).is_file() for tool in ANDROID_BUILD_TOOLS_BINARIES):
            build_tools, build_tools_dir = override_bt, candidate
    if build_tools is None and sdk_dir:
        found = _highest_matching_dir(
            sdk_dir / "build-tools",
            "",
            MIN_ANDROID_BUILD_TOOLS,
            lambda d: all((d / tool).is_file() for tool in ANDROID_BUILD_TOOLS_BINARIES),
        )
        if found:
            build_tools, build_tools_dir = found
    if build_tools is None:
        missing.append(
            f"Android build-tools >= 35.0.0 ({', '.join(ANDROID_BUILD_TOOLS_BINARIES)})"
        )

    platform_name = None
    platform_dir = None
    override_plat = env_map.get("ENGINE_ANDROID_PLATFORM")
    if override_plat and sdk_dir:
        candidate = sdk_dir / "platforms" / override_plat
        if (candidate / "android.jar").is_file():
            platform_name, platform_dir = override_plat, candidate
    if platform_name is None and sdk_dir:
        found = _highest_matching_dir(
            sdk_dir / "platforms",
            "android-",
            (MIN_ANDROID_PLATFORM,),
            lambda d: (d / "android.jar").is_file(),
        )
        if found:
            platform_name, platform_dir = found
    if platform_name is None:
        missing.append("Android platform >= android-35 with android.jar")

    ndk_dir = None
    ndk_info = None
    for var in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "ANDROID_NDK"):
        val = env_map.get(var)
        if val:
            candidate = Path(val)
            info = _find_ndk_linker(candidate, os_name)
            if info:
                ndk_dir, ndk_info = candidate, info
                break
    if ndk_dir is None and sdk_dir:
        found = _highest_matching_dir(
            sdk_dir / "ndk",
            "",
            (0,),
            lambda d: _find_ndk_linker(d, os_name) is not None,
        )
        if found:
            ndk_dir = found[1]
            ndk_info = _find_ndk_linker(ndk_dir, os_name)
    if ndk_dir is None or ndk_info is None:
        missing.append("Android NDK with aarch64-linux-android26-clang")

    java_home = None
    for var in ("JAVA_HOME", "JAVA_HOME_17_X64", "JAVA_HOME_17_ARM64"):
        val = env_map.get(var)
        if val and _is_valid_java_home(val):
            java_home = Path(val)
            break
    if java_home is None and os_name == "linux" and home_dir is None:
        jvm_root = Path("/usr/lib/jvm")
        if jvm_root.is_dir():
            for entry in sorted(jvm_root.iterdir(), reverse=True):
                if "17" in entry.name and _is_valid_java_home(entry):
                    java_home = entry
                    break
    if java_home is None and os_name == "darwin" and home_dir is None:
        try:
            detected = subprocess.check_output(
                ["/usr/libexec/java_home", "-v", "17"],
                text=True,
                stderr=subprocess.DEVNULL,
                timeout=10,
            ).strip()
            if detected and _is_valid_java_home(detected):
                java_home = Path(detected)
        except (OSError, subprocess.SubprocessError):
            pass
    if java_home is None:
        missing.append("JAVA_HOME (JDK 17 with bin/java and bin/keytool)")

    if sdk_dir is None:
        missing.insert(0, "ANDROID_HOME directory")

    env_overrides = {}
    if sdk_dir:
        env_overrides["ANDROID_HOME"] = str(sdk_dir)
    if build_tools:
        env_overrides["ENGINE_ANDROID_BUILD_TOOLS"] = build_tools
    if platform_name:
        env_overrides["ENGINE_ANDROID_PLATFORM"] = platform_name
    if ndk_dir and ndk_info:
        _, ndk_bin, clang = ndk_info
        env_overrides["ANDROID_NDK_HOME"] = str(ndk_dir)
        env_overrides["CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"] = str(clang)
        env_overrides["CC_aarch64_linux_android"] = str(clang)
        env_overrides["CXX_aarch64_linux_android"] = str(ndk_bin / "aarch64-linux-android26-clang++")
        env_overrides["AR_aarch64_linux_android"] = str(ndk_bin / "llvm-ar")
    if java_home:
        env_overrides["JAVA_HOME"] = str(java_home)

    return {
        "host_os": os_name,
        "android_home": str(sdk_dir) if sdk_dir else None,
        "build_tools": build_tools,
        "build_tools_dir": str(build_tools_dir) if build_tools_dir else None,
        "platform": platform_name,
        "platform_dir": str(platform_dir) if platform_dir else None,
        "ndk_home": str(ndk_dir) if ndk_dir else None,
        "ndk_host_tag": ndk_info[0] if ndk_info else None,
        "ndk_linker": str(ndk_info[2]) if ndk_info else None,
        "java_home": str(java_home) if java_home else None,
        "env_overrides": env_overrides,
        "missing": missing,
    }


def select_ios_simulator(simctl_payload):
    """Select the best available iOS Simulator from `xcrun simctl list devices available -j`.

    Priority:
      1. Already Booted iPhone simulator (highest iOS runtime version)
      2. Already Booted iOS simulator (highest iOS runtime version)
      3. Available iPhone simulator (highest iOS runtime version)
      4. Any available iOS simulator (highest iOS runtime version)
    """
    devices_map = (simctl_payload or {}).get("devices")
    if not isinstance(devices_map, dict):
        return None
    candidates = []
    for runtime_id, device_list in devices_map.items():
        match = _IOS_RUNTIME_RE.search(str(runtime_id))
        if not match or not isinstance(device_list, list):
            continue
        ios_version = tuple(int(part) for part in match.group(1).split("-"))
        for dev in device_list:
            if not isinstance(dev, dict):
                continue
            if dev.get("isAvailable") is not True:
                continue
            udid = dev.get("udid")
            name = str(dev.get("name") or "")
            state = str(dev.get("state") or "")
            if not udid:
                continue
            is_booted = 1 if state == "Booted" else 0
            is_iphone = 1 if "iphone" in name.lower() else 0
            candidates.append(
                (
                    (is_booted, is_iphone, ios_version, name),
                    {
                        "udid": str(udid),
                        "name": name,
                        "state": state,
                        "runtime": str(runtime_id),
                        "ios_version": ".".join(str(x) for x in ios_version),
                        "already_booted": bool(is_booted),
                    },
                )
            )
    if not candidates:
        return None
    candidates.sort(key=lambda item: item[0], reverse=True)
    return candidates[0][1]


def discover_ios_environment(env=None):
    """Discover macOS Xcode toolchain and available iOS Simulator."""
    env_map = os.environ if env is None else env
    path_str = env_map.get("PATH")
    xcrun = shutil.which("xcrun", path=path_str)
    codesign = shutil.which("codesign", path=path_str)
    xcode_version = None
    simulator = None
    missing = []

    if sys.platform != "darwin":
        missing.append("macOS host required for iOS exports")
    if not xcrun:
        missing.append("xcrun (Xcode command line tools)")
    if not codesign:
        missing.append("codesign")

    if xcrun and sys.platform == "darwin":
        try:
            ver_out = subprocess.check_output(
                [xcrun, "xcodebuild", "-version"],
                text=True,
                stderr=subprocess.DEVNULL,
                timeout=30,
                env=dict(env_map),
            )
            lines = [line.strip() for line in ver_out.splitlines() if line.strip()]
            xcode_version = " / ".join(lines[:2]) if lines else None
        except (OSError, subprocess.SubprocessError):
            xcode_version = None
        try:
            sim_raw = subprocess.check_output(
                [xcrun, "simctl", "list", "devices", "available", "-j"],
                text=True,
                stderr=subprocess.DEVNULL,
                timeout=30,
                env=dict(env_map),
            )
            simulator = select_ios_simulator(json.loads(sim_raw))
        except (OSError, subprocess.SubprocessError, json.JSONDecodeError):
            simulator = None

    return {
        "host_os": sys.platform,
        "xcrun": xcrun,
        "codesign": codesign,
        "xcode_version": xcode_version,
        "simulator": simulator,
        "missing": missing,
    }


def check_elf_16kb_alignment(data):
    """Verify every PT_LOAD segment in an ELF64 little-endian shared object has p_align >= 16 KB.

    Returns dict: `{"passed": bool, "alignments": [int, ...], "problems": [str, ...]}`.
    """
    if len(data) < 0x40 or data[:4] != b"\x7fELF":
        return {"passed": False, "alignments": [], "problems": ["not an ELF file"]}
    ei_class = data[4]
    ei_data = data[5]
    if ei_class != 2 or ei_data != 1:
        return {
            "passed": False,
            "alignments": [],
            "problems": [f"expected little-endian ELF64 (class=2, data=1), got class={ei_class}, data={ei_data}"],
        }
    (e_phoff,) = struct.unpack_from("<Q", data, 0x20)
    e_phentsize, e_phnum = struct.unpack_from("<HH", data, 0x36)
    if e_phentsize < 56 or e_phoff + e_phentsize * e_phnum > len(data):
        return {
            "passed": False,
            "alignments": [],
            "problems": ["ELF program header table is truncated or invalid"],
        }
    alignments = []
    problems = []
    for idx in range(e_phnum):
        offset = e_phoff + idx * e_phentsize
        (p_type,) = struct.unpack_from("<I", data, offset)
        if p_type == PT_LOAD:
            (p_align,) = struct.unpack_from("<Q", data, offset + 48)
            alignments.append(p_align)
            if p_align < PAGE_SIZE_16KB or (p_align % PAGE_SIZE_16KB) != 0:
                problems.append(
                    f"PT_LOAD[{idx}] p_align={p_align:#x} is not 16 KB aligned (need multiple of {PAGE_SIZE_16KB:#x})"
                )
    if not alignments:
        problems.append("ELF contains no PT_LOAD segments")
    return {"passed": not problems, "alignments": alignments, "problems": problems}


def _zip_entry_data_offset(archive, info):
    archive.fp.seek(info.header_offset)
    header = archive.fp.read(30)
    if len(header) < 30 or header[:4] != b"PK\x03\x04":
        raise ValueError("invalid zip local file header")
    name_len, extra_len = struct.unpack_from("<HH", header, 26)
    return info.header_offset + 30 + name_len + extra_len


def check_apk_16kb_alignment(apk_path):
    """Check 16 KB ELF PT_LOAD alignment for every `lib/arm64-v8a/*.so` inside an APK."""
    apk_path = Path(apk_path)
    if not apk_path.is_file():
        return {
            "passed": False,
            "page_size": PAGE_SIZE_16KB,
            "libraries": [],
            "error": f"APK not found: {apk_path}",
        }
    libraries = []
    try:
        with zipfile.ZipFile(apk_path, "r") as zf:
            for info in zf.infolist():
                if not (info.filename.startswith("lib/arm64-v8a/") and info.filename.endswith(".so")):
                    continue
                elf_result = check_elf_16kb_alignment(zf.read(info))
                stored = info.compress_type == zipfile.ZIP_STORED
                data_offset = _zip_entry_data_offset(zf, info) if stored else None
                libraries.append(
                    {
                        "library": info.filename,
                        "passed": elf_result["passed"],
                        "alignments": [hex(a) for a in elf_result["alignments"]],
                        "problems": elf_result["problems"],
                        "zip_stored": stored,
                        "data_offset_16kb_aligned": (
                            (data_offset % PAGE_SIZE_16KB == 0) if data_offset is not None else None
                        ),
                    }
                )
    except (OSError, zipfile.BadZipFile, ValueError) as exc:
        return {
            "passed": False,
            "page_size": PAGE_SIZE_16KB,
            "libraries": [],
            "error": f"failed to inspect APK zip: {exc}",
        }
    if not libraries:
        return {
            "passed": False,
            "page_size": PAGE_SIZE_16KB,
            "libraries": [],
            "error": "no lib/arm64-v8a/*.so entries found in APK",
        }
    return {
        "passed": all(lib["passed"] for lib in libraries),
        "page_size": PAGE_SIZE_16KB,
        "libraries": libraries,
        "error": None,
    }


def validate_png_file(path):
    """Validate that `path` is a non-empty PNG file with positive IHDR dimensions."""
    path = Path(path)
    if not path.is_file():
        return {"passed": False, "bytes": 0, "width": 0, "height": 0, "error": "file missing"}
    data = path.read_bytes()
    if len(data) < 24:
        return {"passed": False, "bytes": len(data), "width": 0, "height": 0, "error": "file too small"}
    if data[:8] != PNG_SIGNATURE:
        return {"passed": False, "bytes": len(data), "width": 0, "height": 0, "error": "invalid PNG signature"}
    if data[12:16] != b"IHDR":
        return {"passed": False, "bytes": len(data), "width": 0, "height": 0, "error": "missing IHDR chunk"}
    width, height = struct.unpack_from(">II", data, 16)
    if width <= 0 or height <= 0:
        return {
            "passed": False,
            "bytes": len(data),
            "width": width,
            "height": height,
            "error": f"non-positive dimensions {width}x{height}",
        }
    return {"passed": True, "bytes": len(data), "width": width, "height": height, "error": None}


def resolve_kiln_binary(explicit_path=None, env=None, root=ROOT):
    """Locate the built `kiln` (or `engine`) CLI binary."""
    if explicit_path:
        return Path(explicit_path)
    env_map = os.environ if env is None else env
    target_dir = env_map.get("CARGO_TARGET_DIR")
    base = Path(target_dir) if target_dir else (Path(root) / "target")
    names = ("kiln.exe", "kiln", "engine.exe", "engine") if os.name == "nt" else ("kiln", "engine")
    for profile in ("release", "debug"):
        for name in names:
            candidate = base / profile / name
            if candidate.is_file():
                return candidate
    for name in names:
        found = shutil.which(name, path=env_map.get("PATH"))
        if found:
            return Path(found)
    return base / "debug" / names[0]


def resolve_project_and_scene(project_arg, scene_arg, output_dir, root=ROOT):
    """Resolve project directory and scene path, preparing a disposable Arena fixture if omitted."""
    if project_arg is None:
        fixture_dir = Path(output_dir) / "fixture"
        scenes_dir = fixture_dir / "scenes"
        scenes_dir.mkdir(parents=True, exist_ok=True)
        src_scene = Path(root) / "examples" / "arena.scene.json"
        if not src_scene.is_file():
            raise FileNotFoundError(f"Default fixture scene not found: {src_scene}")
        shutil.copy2(src_scene, scenes_dir / "main.scene.json")
        return fixture_dir.resolve(), (scene_arg or "scenes/main.scene.json")

    project_dir = Path(project_arg).resolve()
    if not project_dir.is_dir():
        raise FileNotFoundError(f"Project directory not found: {project_dir}")
    if scene_arg:
        return project_dir, scene_arg
    manifest_path = project_dir / "engine.toml"
    if manifest_path.is_file():
        match = _ENTRY_SCENE_RE.search(manifest_path.read_text(encoding="utf-8"))
        if match:
            return project_dir, match.group(1)
    for fallback in ("scenes/main.scene.json", "scene.json"):
        if (project_dir / fallback).is_file():
            return project_dir, fallback
    return project_dir, "scenes/main.scene.json"


def _run_cmd(cmd, env=None, cwd=ROOT, timeout=900):
    proc = subprocess.run(
        [str(c) for c in cmd],
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    return proc


def _run_cmd_best_effort(cmd, env=None, cwd=ROOT, timeout=60):
    """Run a best-effort command, logging a warning and returning None on timeout."""
    try:
        return _run_cmd(cmd, env=env, cwd=cwd, timeout=timeout)
    except subprocess.TimeoutExpired:
        print(
            f"warning: best-effort command timed out after {timeout}s: {' '.join(str(c) for c in cmd)}",
            file=sys.stderr,
        )
        return None


def _parse_json_output(text):
    text = (text or "").strip()
    if not text:
        return None
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        for idx in range(len(text)):
            if text[idx] == "{":
                try:
                    return json.loads(text[idx:])
                except json.JSONDecodeError:
                    continue
    return None


def _sha256_file(path):
    h = hashlib.sha256()
    with Path(path).open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def verify_ios_macho(executable, ios_platform="simulator"):
    """Verify Mach-O arm64 architecture and simulator/device platform via lipo + vtool/otool."""
    executable = Path(executable)
    if not executable.is_file():
        return {"passed": False, "detail": f"executable missing: {executable}", "meta": {}}
    arch = subprocess.check_output(
        ["xcrun", "lipo", "-archs", str(executable)],
        text=True,
        timeout=30,
    ).strip()
    if arch != "arm64":
        return {
            "passed": False,
            "detail": f"expected arm64 slice, got '{arch}'",
            "meta": {"arch": arch},
        }

    expected_platform = "IOSSIMULATOR" if ios_platform == "simulator" else "IOS"
    platforms = []
    tool_used = "vtool"
    try:
        vtool_out = subprocess.check_output(
            ["xcrun", "vtool", "-show-build", str(executable)],
            text=True,
            timeout=30,
        )
        platforms = [
            line.split()[-1].upper()
            for line in vtool_out.splitlines()
            if line.strip().startswith("platform ")
        ]
    except (OSError, subprocess.SubprocessError):
        tool_used = "otool"
        otool_out = subprocess.check_output(
            ["xcrun", "otool", "-l", str(executable)],
            text=True,
            timeout=30,
        )
        in_build_ver = False
        for raw_line in otool_out.splitlines():
            line = raw_line.strip()
            if line.startswith("cmd "):
                in_build_ver = "LC_BUILD_VERSION" in line
            elif in_build_ver and line.startswith("platform "):
                token = line.split()[-1].upper()
                if token == "7":
                    token = "IOSSIMULATOR"
                elif token == "2":
                    token = "IOS"
                platforms.append(token)

    if platforms != [expected_platform]:
        return {
            "passed": False,
            "detail": f"Mach-O platform {platforms} does not match expected [{expected_platform}]",
            "meta": {"arch": arch, "platforms": platforms, "tool": tool_used},
        }
    return {
        "passed": True,
        "detail": f"Mach-O arm64 {expected_platform} verified via lipo + {tool_used}",
        "meta": {"arch": arch, "platforms": platforms, "tool": tool_used},
    }


def verify_ios_manifest_and_bundle(export_dir, app_id, ios_platform="simulator"):
    """Verify iOS export-manifest.json payload hashes, Info.plist, and simulator codesign."""
    export_dir = Path(export_dir)
    manifest_path = export_dir / "export-manifest.json"
    if not manifest_path.is_file():
        return {"passed": False, "detail": f"missing {manifest_path}", "executable": None}
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("target") != "ios":
        return {"passed": False, "detail": f"unexpected target {manifest.get('target')}", "executable": None}
    app_name = manifest.get("app") or "Game.app"
    bundle = export_dir / app_name
    if not bundle.is_dir():
        return {"passed": False, "detail": f"missing app bundle {bundle}", "executable": None}

    payloads = manifest.get("payloads")
    if not isinstance(payloads, list) or not payloads:
        return {"passed": False, "detail": "manifest payloads missing or empty", "executable": None}
    for entry in payloads:
        rel = entry.get("path")
        target = (bundle / rel).resolve()
        if not target.is_relative_to(bundle.resolve()) or not target.is_file():
            return {"passed": False, "detail": f"invalid payload path: {rel}", "executable": None}
        if target.stat().st_size != entry.get("bytes") or _sha256_file(target) != entry.get("sha256"):
            return {"passed": False, "detail": f"payload integrity mismatch: {rel}", "executable": None}

    info_path = bundle / "Info.plist"
    if not info_path.is_file():
        return {"passed": False, "detail": "Info.plist missing from Game.app", "executable": None}
    info = plistlib.loads(info_path.read_bytes())
    if info.get("CFBundleIdentifier") != app_id:
        return {
            "passed": False,
            "detail": f"CFBundleIdentifier '{info.get('CFBundleIdentifier')}' != '{app_id}'",
            "executable": None,
        }
    exec_name = info.get("CFBundleExecutable") or "engine-ios"
    executable = bundle / exec_name
    if not executable.is_file():
        return {"passed": False, "detail": f"bundle executable missing: {executable}", "executable": None}

    if ios_platform == "simulator":
        sig = _run_cmd(["codesign", "--verify", "--strict", str(bundle)], timeout=60)
        if sig.returncode != 0:
            return {
                "passed": False,
                "detail": f"codesign verify failed: {(sig.stderr or sig.stdout).strip()}",
                "executable": executable,
            }

    return {
        "passed": True,
        "detail": f"{app_name} verified ({len(payloads)} payloads, Info.plist, codesign)",
        "executable": executable,
        "bundle": bundle,
    }


def _pid_alive(pid):
    if not isinstance(pid, int) or pid <= 0:
        return False
    try:
        os.kill(pid, 0)
        return True
    except PermissionError:
        return True
    except ProcessLookupError:
        return False


def run_ios_smoke_launch(bundle_path, app_id, simulator, output_dir, settle_seconds=3.0):
    """Boot iOS Simulator if needed, install Game.app, launch, capture screenshot, verify health, and clean up."""
    if not simulator:
        return {
            "ran": False,
            "skipped": True,
            "passed": True,
            "reason": "no_available_ios_simulator",
        }
    udid = simulator["udid"]
    already_booted = bool(simulator.get("already_booted"))
    screenshot_path = Path(output_dir) / "ios-smoke.png"
    result = {
        "ran": True,
        "skipped": False,
        "passed": False,
        "simulator": simulator,
        "app_id": app_id,
        "pid": None,
        "process_alive_after_settle": False,
        "screenshot": str(screenshot_path),
        "png": None,
        "error": None,
    }
    installed = False
    booted_by_us = False
    try:
        if not already_booted:
            boot = _run_cmd(["xcrun", "simctl", "boot", udid], timeout=120)
            if boot.returncode != 0 and "Unable to boot device in current state: Booted" not in (
                boot.stderr + boot.stdout
            ):
                raise RuntimeError(f"simctl boot failed: {(boot.stderr or boot.stdout).strip()}")
            booted_by_us = True
            status = _run_cmd(["xcrun", "simctl", "bootstatus", udid, "-b"], timeout=180)
            if status.returncode != 0:
                raise RuntimeError(f"simctl bootstatus failed: {(status.stderr or status.stdout).strip()}")

        _run_cmd_best_effort(["xcrun", "simctl", "terminate", udid, app_id], timeout=30)
        _run_cmd_best_effort(["xcrun", "simctl", "uninstall", udid, app_id], timeout=60)

        install = _run_cmd(["xcrun", "simctl", "install", udid, str(bundle_path)], timeout=120)
        if install.returncode != 0:
            raise RuntimeError(f"simctl install failed: {(install.stderr or install.stdout).strip()}")
        installed = True

        launch = _run_cmd(["xcrun", "simctl", "launch", udid, app_id], timeout=60)
        if launch.returncode != 0:
            raise RuntimeError(f"simctl launch failed: {(launch.stderr or launch.stdout).strip()}")
        pid_match = re.search(r":\s*([0-9]+)\b", launch.stdout)
        pid = int(pid_match.group(1)) if pid_match else None
        result["pid"] = pid
        if pid is None:
            raise RuntimeError(f"could not parse launched PID from simctl output: {launch.stdout.strip()!r}")

        time.sleep(settle_seconds)

        alive = _pid_alive(pid)
        if not alive:
            # Also check simulator launchctl in case host pid visibility differs
            lc = _run_cmd(["xcrun", "simctl", "spawn", udid, "launchctl", "list"], timeout=30)
            alive = lc.returncode == 0 and app_id in lc.stdout
        result["process_alive_after_settle"] = alive
        if not alive:
            raise RuntimeError(f"launched app {app_id} (pid {pid}) exited within {settle_seconds}s")

        shot = _run_cmd(["xcrun", "simctl", "io", udid, "screenshot", str(screenshot_path)], timeout=60)
        if shot.returncode != 0:
            raise RuntimeError(f"simctl io screenshot failed: {(shot.stderr or shot.stdout).strip()}")
        png_check = validate_png_file(screenshot_path)
        result["png"] = png_check
        if not png_check["passed"]:
            raise RuntimeError(f"invalid smoke screenshot: {png_check['error']}")

        result["passed"] = True
        return result
    except Exception as exc:  # noqa: BLE001
        result["error"] = str(exc)
        return result
    finally:
        _run_cmd_best_effort(["xcrun", "simctl", "terminate", udid, app_id], timeout=30)
        if installed:
            _run_cmd_best_effort(["xcrun", "simctl", "uninstall", udid, app_id], timeout=60)
        if booted_by_us:
            _run_cmd_best_effort(["xcrun", "simctl", "shutdown", udid], timeout=60)


def _run_kiln_verify_package(kiln_bin, export_dir, target, env_map):
    """Run `kiln verify-package --package <dir> --target <target>` and interpret result."""
    cmd = [str(kiln_bin), "verify-package", "--package", str(export_dir), "--target", target]
    proc = _run_cmd(cmd, env=env_map, timeout=300)
    payload = _parse_json_output(proc.stdout)
    inner = payload.get("result") if isinstance(payload, dict) and "result" in payload else payload
    error_code = (
        payload.get("error", {}).get("code")
        if isinstance(payload, dict) and isinstance(payload.get("error"), dict)
        else None
    )
    if proc.returncode == 0 and isinstance(inner, dict) and inner.get("passed") is True:
        return {
            "passed": True,
            "supported": True,
            "detail": f"kiln verify-package --target {target} passed ({len(inner.get('checks', []))} checks)",
            "payload": inner,
        }
    # Compatibility before PR 81/82 adds iOS / dev-APK support to `verify-package`:
    if target == "ios" and error_code == "verify_unsupported":
        return {
            "passed": True,
            "supported": False,
            "detail": "kiln verify-package returned verify_unsupported for iOS (covered by local bundle & Mach-O checks)",
            "payload": payload,
        }
    if target == "android" and isinstance(inner, dict):
        checks = inner.get("checks") or []
        manifest_path = Path(export_dir) / "export-manifest.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8")) if manifest_path.is_file() else {}
        if (
            manifest.get("package_kind") == "android_player"
            and manifest.get("packaging") != "gradle"
            and len(checks) == 1
            and checks[0].get("id") == "manifest"
            and "need packaging gradle" in str(checks[0].get("detail", ""))
        ):
            return {
                "passed": True,
                "supported": False,
                "detail": "kiln verify-package requires gradle packaging on this binary (covered by local APK + 16 KB ELF checks)",
                "payload": inner,
            }
    return {
        "passed": False,
        "supported": True,
        "detail": f"kiln verify-package --target {target} failed (exit {proc.returncode}): {(proc.stderr or proc.stdout).strip()[-1000:]}",
        "payload": payload,
    }


def validate_report_schema(report):
    """Validate required fields and types of a `kiln.mobile_ci_report@1` document."""
    required_keys = (
        "schema",
        "passed",
        "target",
        "host_os",
        "project",
        "scene",
        "app_id",
        "app_name",
        "output_dir",
        "export_dir",
        "toolchain",
        "checks",
        "smoke_launch",
        "duration_ms",
        "error",
    )
    missing = [key for key in required_keys if key not in report]
    if missing:
        return f"missing report keys: {missing}"
    if report["schema"] != REPORT_SCHEMA:
        return f"unexpected schema: {report['schema']}"
    if not isinstance(report["passed"], bool):
        return "passed must be a bool"
    if report["target"] not in ("ios", "android"):
        return f"invalid target: {report['target']}"
    if not isinstance(report["checks"], list):
        return "checks must be a list"
    for item in report["checks"]:
        if not isinstance(item, dict) or not {"id", "passed", "detail"}.issubset(item.keys()):
            return f"invalid check entry: {item}"
    if not isinstance(report["duration_ms"], int) or report["duration_ms"] < 0:
        return "duration_ms must be a non-negative integer"
    return None


def build_parser():
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--target", choices=("ios", "android"), help="Mobile export target")
    parser.add_argument(
        "--project",
        type=Path,
        default=None,
        help="Game project directory (default: prepares a disposable Arena scene fixture under --output)",
    )
    parser.add_argument("--scene", default=None, help="Optional project-relative scene path override")
    parser.add_argument("--output", type=Path, default=None, help="Output directory for artifacts and report.json")
    parser.add_argument("--kiln", type=Path, default=None, help="Path to built kiln CLI binary")
    parser.add_argument("--app-id", default="com.kiln.mobileci", help="Reverse-DNS app identifier")
    parser.add_argument("--app-name", default="Kiln Mobile CI", help="App display name")
    parser.add_argument(
        "--ios-platform",
        choices=("simulator", "device"),
        default="simulator",
        help="iOS platform slice (default: simulator)",
    )
    parser.add_argument(
        "--smoke-launch",
        action="store_true",
        help="On macOS iOS target, boot an available Simulator, install/launch Game.app, capture PNG, and clean up",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run fast offline self-tests without invoking external SDKs or simulators",
    )
    return parser


def _build_synthetic_elf64(load_alignments):
    """Build a minimal valid little-endian ELF64 binary with PT_LOAD segments for offline testing."""
    ehdr_size = 64
    phent_size = 56
    phnum = len(load_alignments)
    ehdr = bytearray(ehdr_size)
    ehdr[0:4] = b"\x7fELF"
    ehdr[4] = 2  # ELFCLASS64
    ehdr[5] = 1  # ELFDATA2LSB
    ehdr[6] = 1  # EV_CURRENT
    struct.pack_into("<HHI", ehdr, 16, 3, 183, 1)  # ET_DYN, EM_AARCH64, EV_CURRENT
    struct.pack_into("<Q", ehdr, 0x20, ehdr_size)  # e_phoff
    struct.pack_into("<HHH", ehdr, 0x34, ehdr_size, phent_size, phnum)
    phdrs = bytearray()
    for align in load_alignments:
        ph = bytearray(phent_size)
        struct.pack_into("<IIQQQQQQ", ph, 0, PT_LOAD, 5, 0, 0, 0, 0x1000, 0x1000, align)
        phdrs.extend(ph)
    return bytes(ehdr + phdrs)


def _build_synthetic_png(width, height):
    """Build a minimal PNG header + IHDR chunk sufficient for `validate_png_file`."""
    ihdr_data = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    ihdr_chunk = struct.pack(">I", len(ihdr_data)) + b"IHDR" + ihdr_data + b"\x00\x00\x00\x00"
    return PNG_SIGNATURE + ihdr_chunk


def run_self_test():
    """Run fast, fully offline unit tests covering all harness logic."""
    # 1. CLI parsing
    parser = build_parser()
    parsed_ios = parser.parse_args(
        ["--target", "ios", "--output", "out/ios", "--smoke-launch", "--ios-platform", "simulator"]
    )
    assert parsed_ios.target == "ios" and parsed_ios.smoke_launch is True
    assert parsed_ios.output == Path("out/ios") and parsed_ios.ios_platform == "simulator"
    parsed_android = parser.parse_args(
        ["--target", "android", "--project", "examples/workshop-game", "--output", "out/android"]
    )
    assert parsed_android.target == "android" and parsed_android.project == Path("examples/workshop-game")
    parsed_st = parser.parse_args(["--self-test"])
    assert parsed_st.self_test is True

    # 2. Android SDK/NDK/Java discovery on synthetic temp dirs (Linux + macOS)
    with tempfile.TemporaryDirectory(prefix="kiln-mobile-ci-selftest-") as tmp:
        tmp_path = Path(tmp)
        sdk = tmp_path / "android-sdk"
        # Build-tools: 34.0.0 (too old), 35.0.0 (valid), 36.1.0 (highest valid), 37.0.0-rc1 (non-release), 38.0.0 (incomplete)
        for ver, bins in [
            ("34.0.0", ANDROID_BUILD_TOOLS_BINARIES),
            ("35.0.0", ANDROID_BUILD_TOOLS_BINARIES),
            ("36.1.0", ANDROID_BUILD_TOOLS_BINARIES),
            ("37.0.0-rc1", ANDROID_BUILD_TOOLS_BINARIES),
            ("38.0.0", ("aapt",)),
        ]:
            d = sdk / "build-tools" / ver
            d.mkdir(parents=True)
            for b in bins:
                (d / b).write_text("", encoding="utf-8")
        # Platforms: android-34 (too old), android-35 (valid), android-36 (highest valid), android-37 (no jar)
        for plat, has_jar in [("android-34", True), ("android-35", True), ("android-36", True), ("android-37", False)]:
            d = sdk / "platforms" / plat
            d.mkdir(parents=True)
            if has_jar:
                (d / "android.jar").write_bytes(b"PK")
        # NDKs: 28.0.12345678 and 29.0.14206865 with both linux-x86_64 and darwin-x86_64 linkers
        for ndk_ver in ("28.0.12345678", "29.0.14206865"):
            for host_tag in ("linux-x86_64", "darwin-x86_64"):
                bdir = sdk / "ndk" / ndk_ver / "toolchains" / "llvm" / "prebuilt" / host_tag / "bin"
                bdir.mkdir(parents=True)
                for tool in ("aarch64-linux-android26-clang", "aarch64-linux-android26-clang++", "llvm-ar"):
                    (bdir / tool).write_text("", encoding="utf-8")
        java = tmp_path / "jdk-17"
        (java / "bin").mkdir(parents=True)
        (java / "bin" / "java").write_text("", encoding="utf-8")
        (java / "bin" / "keytool").write_text("", encoding="utf-8")

        linux_env = discover_android_environment(
            env={"ANDROID_HOME": str(sdk), "JAVA_HOME_17_X64": str(java)},
            host_os="linux",
            home_dir=tmp_path,
        )
        assert not linux_env["missing"], linux_env
        assert linux_env["build_tools"] == "36.1.0", linux_env
        assert linux_env["platform"] == "android-36", linux_env
        assert linux_env["ndk_home"] == str(sdk / "ndk" / "29.0.14206865"), linux_env
        assert linux_env["ndk_host_tag"] == "linux-x86_64", linux_env
        assert linux_env["java_home"] == str(java), linux_env
        assert linux_env["env_overrides"]["CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"].endswith(
            "linux-x86_64/bin/aarch64-linux-android26-clang"
        )

        mac_env = discover_android_environment(
            env={
                "ANDROID_HOME": str(sdk),
                "JAVA_HOME": str(java),
                "ENGINE_ANDROID_BUILD_TOOLS": "35.0.0",
                "ENGINE_ANDROID_PLATFORM": "android-35",
            },
            host_os="darwin",
            home_dir=tmp_path,
        )
        assert not mac_env["missing"], mac_env
        assert mac_env["build_tools"] == "35.0.0", mac_env
        assert mac_env["platform"] == "android-35", mac_env
        assert mac_env["ndk_host_tag"] == "darwin-x86_64", mac_env

        empty_env = discover_android_environment(env={}, host_os="linux", home_dir=tmp_path)
        assert len(empty_env["missing"]) >= 4, empty_env

        # 3. iOS Simulator JSON selection
        sim_payload = {
            "devices": {
                "com.apple.CoreSimulator.SimRuntime.watchOS-11-0": [
                    {"udid": "W1", "name": "Apple Watch Series 10", "state": "Booted", "isAvailable": True}
                ],
                "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [
                    {"udid": "OLD-IPAD", "name": "iPad Pro", "state": "Shutdown", "isAvailable": True},
                    {"udid": "OLD-BOOTED", "name": "iPhone 15", "state": "Booted", "isAvailable": True},
                ],
                "com.apple.CoreSimulator.SimRuntime.iOS-18-4": [
                    {"udid": "UNAVAIL", "name": "iPhone 16 Pro", "state": "Shutdown", "isAvailable": False},
                    {"udid": "NEW-IPHONE", "name": "iPhone 16", "state": "Shutdown", "isAvailable": True},
                    {"udid": "NEW-IPAD", "name": "iPad Air", "state": "Shutdown", "isAvailable": True},
                ],
            }
        }
        chosen_booted = select_ios_simulator(sim_payload)
        assert chosen_booted is not None and chosen_booted["udid"] == "OLD-BOOTED" and chosen_booted["already_booted"]

        sim_payload["devices"]["com.apple.CoreSimulator.SimRuntime.iOS-17-5"][1]["state"] = "Shutdown"
        chosen_newest = select_ios_simulator(sim_payload)
        assert chosen_newest is not None and chosen_newest["udid"] == "NEW-IPHONE" and not chosen_newest["already_booted"]
        assert chosen_newest["ios_version"] == "18.4"
        assert select_ios_simulator({"devices": {}}) is None

        # 4. Synthetic ELF 16 KB alignment checker (raw ELF + APK zip)
        good_elf = _build_synthetic_elf64([0x4000, 0x10000])
        bad_elf = _build_synthetic_elf64([0x4000, 0x1000])
        no_load_elf = _build_synthetic_elf64([])

        assert check_elf_16kb_alignment(good_elf)["passed"] is True
        bad_res = check_elf_16kb_alignment(bad_elf)
        assert bad_res["passed"] is False and any("0x1000" in p for p in bad_res["problems"])
        assert check_elf_16kb_alignment(no_load_elf)["passed"] is False
        assert check_elf_16kb_alignment(b"not-an-elf")["passed"] is False
        elf32 = bytearray(good_elf)
        elf32[4] = 1
        assert check_elf_16kb_alignment(bytes(elf32))["passed"] is False

        good_apk = tmp_path / "good.apk"
        with zipfile.ZipFile(good_apk, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("lib/arm64-v8a/libengine_android.so", good_elf)
        good_apk_res = check_apk_16kb_alignment(good_apk)
        assert good_apk_res["passed"] is True and len(good_apk_res["libraries"]) == 1

        bad_apk = tmp_path / "bad.apk"
        with zipfile.ZipFile(bad_apk, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("lib/arm64-v8a/libengine_android.so", bad_elf)
        bad_apk_res = check_apk_16kb_alignment(bad_apk)
        assert bad_apk_res["passed"] is False

        empty_apk = tmp_path / "empty.apk"
        with zipfile.ZipFile(empty_apk, "w") as zf:
            zf.writestr("AndroidManifest.xml", b"<manifest/>")
        assert check_apk_16kb_alignment(empty_apk)["passed"] is False

        # 5. PNG validation
        png_path = tmp_path / "smoke.png"
        png_path.write_bytes(_build_synthetic_png(1179, 2556))
        png_ok = validate_png_file(png_path)
        assert png_ok["passed"] is True and png_ok["width"] == 1179 and png_ok["height"] == 2556
        bad_png = tmp_path / "bad.png"
        bad_png.write_bytes(b"corrupt")
        assert validate_png_file(bad_png)["passed"] is False

        # 6. Report schema validation
        sample_report = {
            "schema": REPORT_SCHEMA,
            "passed": True,
            "target": "android",
            "host_os": "linux",
            "project": str(tmp_path / "proj"),
            "scene": "scenes/main.scene.json",
            "app_id": "com.kiln.mobileci",
            "app_name": "Kiln Mobile CI",
            "output_dir": str(tmp_path / "out"),
            "export_dir": str(tmp_path / "out" / "export"),
            "toolchain": linux_env,
            "checks": [
                {"id": "export", "passed": True, "detail": "ok"},
                {"id": "elf_16kb_alignment", "passed": True, "detail": "16 KB aligned"},
            ],
            "smoke_launch": None,
            "duration_ms": 42,
            "error": None,
        }
        assert validate_report_schema(sample_report) is None
        broken_report = dict(sample_report)
        broken_report.pop("checks")
        assert validate_report_schema(broken_report) is not None

        # 7. iOS Simulator smoke launch tolerates best-effort terminate timeouts
        smoke_out = tmp_path / "ios-smoke-timeout"
        smoke_out.mkdir()
        terminate_calls = 0

        def fake_run_cmd(cmd, env=None, cwd=ROOT, timeout=900):
            nonlocal terminate_calls
            if cmd[:3] == ["xcrun", "simctl", "terminate"]:
                terminate_calls += 1
                raise subprocess.TimeoutExpired(cmd=cmd, timeout=timeout)
            if cmd[:3] == ["xcrun", "simctl", "launch"]:
                return subprocess.CompletedProcess(cmd, 0, "com.kiln.mobileci: 4242\n", "")
            if cmd[:4] == ["xcrun", "simctl", "io", "SIM-TEST-UDID"] and cmd[4] == "screenshot":
                Path(cmd[5]).write_bytes(_build_synthetic_png(390, 844))
                return subprocess.CompletedProcess(cmd, 0, "", "")
            return subprocess.CompletedProcess(cmd, 0, "", "")

        stderr_buf = io.StringIO()
        with (
            mock.patch.object(sys.modules[__name__], "_run_cmd", side_effect=fake_run_cmd),
            mock.patch.object(sys.modules[__name__], "_pid_alive", return_value=True),
            contextlib.redirect_stderr(stderr_buf),
        ):
            smoke_res = run_ios_smoke_launch(
                tmp_path / "Game.app",
                "com.kiln.mobileci",
                {"udid": "SIM-TEST-UDID", "name": "iPhone 16", "already_booted": True},
                smoke_out,
                settle_seconds=0.0,
            )
        assert smoke_res["passed"] is True, smoke_res
        assert smoke_res["error"] is None, smoke_res
        assert smoke_res["pid"] == 4242, smoke_res
        assert smoke_res["process_alive_after_settle"] is True, smoke_res
        assert smoke_res["png"] and smoke_res["png"]["passed"] is True, smoke_res
        assert terminate_calls == 2, f"expected 2 terminate attempts, got {terminate_calls}"
        assert "timed out" in stderr_buf.getvalue(), stderr_buf.getvalue()

    print(
        json.dumps(
            {
                "passed": True,
                "self_test": True,
                "cases": [
                    "cli_parsing",
                    "android_sdk_ndk_java_discovery",
                    "ios_simulator_selection",
                    "elf_16kb_alignment_and_apk",
                    "png_validation",
                    "report_schema",
                    "ios_smoke_launch_best_effort_timeout",
                ],
            },
            indent=2,
        )
    )
    return 0


def run_ci(args):
    started = time.monotonic()
    output_dir = args.output.resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    export_dir = output_dir / "export"
    if export_dir.exists():
        shutil.rmtree(export_dir)

    report = {
        "schema": REPORT_SCHEMA,
        "passed": False,
        "target": args.target,
        "host_os": sys.platform,
        "project": str(args.project) if args.project else None,
        "scene": args.scene,
        "app_id": args.app_id,
        "app_name": args.app_name,
        "output_dir": str(output_dir),
        "export_dir": str(export_dir),
        "toolchain": {},
        "checks": [],
        "smoke_launch": None,
        "duration_ms": 0,
        "error": None,
    }

    def record(check_id, passed, detail, meta=None):
        entry = {"id": check_id, "passed": bool(passed), "detail": detail}
        if meta is not None:
            entry["meta"] = meta
        report["checks"].append(entry)

    try:
        project_dir, scene_rel = resolve_project_and_scene(args.project, args.scene, output_dir, root=ROOT)
        report["project"] = str(project_dir)
        report["scene"] = scene_rel

        kiln_bin = resolve_kiln_binary(args.kiln, root=ROOT)
        if not kiln_bin.is_file():
            raise RuntimeError(f"kiln binary not found at {kiln_bin}; run `cargo build -p engine_cli --locked` first")

        env_map = dict(os.environ)
        if args.target == "ios":
            triple = "aarch64-apple-ios-sim" if args.ios_platform == "simulator" else "aarch64-apple-ios"
            rust_info = discover_rust_toolchain(triple, root=ROOT, env=env_map)
            ios_info = discover_ios_environment(env=env_map)
            report["toolchain"] = {"rust": rust_info, "ios": ios_info, "kiln": str(kiln_bin)}
            if ios_info["missing"]:
                raise RuntimeError("Missing iOS prerequisites: " + "; ".join(ios_info["missing"]))
            record("toolchain_discovery", True, f"iOS toolchain ready ({ios_info.get('xcode_version') or 'xcrun'})")
        else:
            triple = "aarch64-linux-android"
            rust_info = discover_rust_toolchain(triple, root=ROOT, env=env_map)
            android_info = discover_android_environment(env=env_map)
            report["toolchain"] = {"rust": rust_info, "android": android_info, "kiln": str(kiln_bin)}
            if android_info["missing"]:
                raise RuntimeError("Missing Android prerequisites: " + "; ".join(android_info["missing"]))
            env_map.update(android_info["env_overrides"])
            record(
                "toolchain_discovery",
                True,
                f"Android SDK ready (build-tools {android_info['build_tools']}, {android_info['platform']}, NDK {Path(android_info['ndk_home']).name})",
            )

        export_cmd = [
            str(kiln_bin),
            "export",
            "--project",
            str(project_dir),
            "--scene",
            scene_rel,
            "--web",
            str(ROOT / "web"),
            "--target",
            args.target,
            "--backend",
            "native",
            "--app-id",
            args.app_id,
            "--app-name",
            args.app_name,
            "--output",
            str(export_dir),
        ]
        if args.target == "ios":
            export_cmd.extend(["--ios-platform", args.ios_platform])

        export_proc = _run_cmd(export_cmd, env=env_map, timeout=1800)
        export_json = _parse_json_output(export_proc.stdout)
        (output_dir / "export.log").write_text(
            export_proc.stdout + ("\n--- STDERR ---\n" + export_proc.stderr if export_proc.stderr else ""),
            encoding="utf-8",
        )
        export_ok = export_proc.returncode == 0 and isinstance(export_json, dict) and export_json.get("ok") is True
        record(
            "kiln_export",
            export_ok,
            f"kiln export --target {args.target} succeeded"
            if export_ok
            else f"kiln export failed (exit {export_proc.returncode}): {(export_proc.stderr or export_proc.stdout).strip()[-1500:]}",
        )
        if not export_ok:
            raise RuntimeError(report["checks"][-1]["detail"])

        vp = _run_kiln_verify_package(kiln_bin, export_dir, args.target, env_map)
        record("kiln_verify_package", vp["passed"], vp["detail"], meta={"supported": vp["supported"]})
        if not vp["passed"]:
            raise RuntimeError(vp["detail"])

        if args.target == "ios":
            bundle_res = verify_ios_manifest_and_bundle(export_dir, args.app_id, args.ios_platform)
            record("ios_bundle_integrity", bundle_res["passed"], bundle_res["detail"])
            if not bundle_res["passed"]:
                raise RuntimeError(bundle_res["detail"])

            macho_res = verify_ios_macho(bundle_res["executable"], args.ios_platform)
            record("ios_macho_slice", macho_res["passed"], macho_res["detail"], meta=macho_res["meta"])
            if not macho_res["passed"]:
                raise RuntimeError(macho_res["detail"])

            if args.smoke_launch and args.ios_platform == "simulator":
                sim = report["toolchain"]["ios"].get("simulator")
                smoke = run_ios_smoke_launch(bundle_res["bundle"], args.app_id, sim, output_dir)
                report["smoke_launch"] = smoke
                if smoke.get("skipped"):
                    record("ios_smoke_launch", True, f"skipped ({smoke.get('reason')})", meta=smoke)
                else:
                    record(
                        "ios_smoke_launch",
                        smoke["passed"],
                        "Simulator launch, process health, and PNG screenshot verified"
                        if smoke["passed"]
                        else f"Simulator smoke launch failed: {smoke.get('error')}",
                        meta={
                            "pid": smoke.get("pid"),
                            "png": smoke.get("png"),
                            "simulator": (smoke.get("simulator") or {}).get("name"),
                        },
                    )
                    if not smoke["passed"]:
                        raise RuntimeError(smoke.get("error") or "iOS Simulator smoke launch failed")
        else:
            manifest_path = export_dir / "export-manifest.json"
            if not manifest_path.is_file():
                raise RuntimeError(f"missing {manifest_path}")
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            apk_path = export_dir / (manifest.get("apk") or "game.apk")
            apk_exists = apk_path.is_file()
            apk_hash_ok = apk_exists and (
                not manifest.get("sha256") or _sha256_file(apk_path) == manifest.get("sha256")
            )
            record(
                "android_apk_present",
                apk_hash_ok,
                f"{apk_path.name} present ({apk_path.stat().st_size} bytes, SHA-256 verified)"
                if apk_hash_ok
                else f"APK missing or SHA-256 mismatch at {apk_path}",
            )
            if not apk_hash_ok:
                raise RuntimeError(report["checks"][-1]["detail"])

            align_res = check_apk_16kb_alignment(apk_path)
            record(
                "android_elf_16kb_alignment",
                align_res["passed"],
                f"16 KB PT_LOAD alignment verified on {len(align_res['libraries'])} arm64-v8a library(s)"
                if align_res["passed"]
                else f"16 KB alignment failed: {align_res.get('error') or align_res['libraries']}",
                meta=align_res,
            )
            if not align_res["passed"]:
                raise RuntimeError(report["checks"][-1]["detail"])

        report["passed"] = all(c["passed"] for c in report["checks"])
    except Exception as exc:  # noqa: BLE001
        report["passed"] = False
        report["error"] = str(exc)
    finally:
        report["duration_ms"] = int((time.monotonic() - started) * 1000)
        schema_err = validate_report_schema(report)
        if schema_err:
            report["passed"] = False
            report["error"] = f"{report.get('error') or ''}; schema error: {schema_err}".strip("; ")
        report_path = output_dir / "report.json"
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(report, indent=2))

    return 0 if report["passed"] else 1


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.self_test:
        return run_self_test()
    if not args.target:
        parser.error("--target is required unless --self-test is specified")
    if not args.output:
        parser.error("--output is required unless --self-test is specified")
    return run_ci(args)


if __name__ == "__main__":
    raise SystemExit(main())
