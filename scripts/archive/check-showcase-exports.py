#!/usr/bin/env python3
"""End-to-end standalone showcase export & package verification proof script.

Validates flagship Kiln showcases (`examples/sky-citadel`, `examples/neon-swarm`):
  1. Always runs `kiln --compact health --project <DIR>` verifying
     `passed: true, issue_count: 0, advisory_count: 0`.
  2. Optional `--export-web`: exports each showcase with
     `kiln export --project <DIR> --scene <SCENE> --web web --shell ship --output <TMP>`,
     verifies the exported package with `kiln verify-package --package <TMP> --target web`,
     and reports raw + gzip `.wasm` sizes from `manifest.size_summary`.
  3. Optional `--export-native`: exports a Steam-targeted native desktop package with
     `kiln export --project <DIR> --scene <SCENE> --target <host> --backend native
     --app-id <APP_ID> --steam-appid 480 --output <TMP>`, verifies it with
     `kiln verify-package --package <TMP> --require-steam --steam-appid 480`,
     and reports package & executable sizes.

Temporary export directories are always cleaned up inside `finally` blocks so the
repository stays completely clean. Zero external dependencies (Python 3 stdlib only).
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

DEFAULT_SHOWCASES = {
    "examples/sky-citadel": {
        "scene": "scenes/citadel.scene.json",
        "app_id": "com.kiln.skycitadel",
    },
    "examples/neon-swarm": {
        "scene": "scenes/arena.scene.json",
        "app_id": "com.kiln.neonswarm",
    },
}
DEFAULT_STEAM_APPID = 480


def host_desktop_target(platform_name=None):
    """Map Python sys.platform to Kiln's desktop export target name."""
    plat = (platform_name or sys.platform).lower()
    if plat.startswith("win"):
        return "windows"
    if plat == "darwin":
        return "macos"
    return "linux"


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


def run_kiln_json(cmd, cwd=ROOT):
    """Execute a `kiln` CLI command and parse its JSON stdout payload."""
    started = time.monotonic()
    completed = subprocess.run(
        cmd,
        cwd=str(cwd),
        env=os.environ.copy(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed_ms = round((time.monotonic() - started) * 1000.0, 2)
    parsed = None
    parse_error = None
    try:
        parsed = json.loads((completed.stdout or "").strip() or "{}")
    except ValueError as exc:
        parse_error = str(exc)
    return completed.returncode, parsed, parse_error, elapsed_ms


def evaluate_health_envelope(returncode, envelope, parse_error=None):
    """Validate `kiln --compact health` returns passed=true, issue_count=0, advisory_count=0."""
    failures = []
    if returncode != 0:
        failures.append(f"exit_code={returncode}")
    if parse_error:
        failures.append(f"invalid_json={parse_error}")
    result = envelope.get("result") if isinstance(envelope, dict) else None
    if not isinstance(envelope, dict) or envelope.get("ok") is not True or not isinstance(result, dict):
        failures.append("envelope.ok != true")
        result = {}
    passed_flag = result.get("passed") is True
    issue_count = int(result.get("issue_count", len(result.get("issues", [])) if isinstance(result.get("issues"), list) else -1))
    advisory_count = int(result.get("advisory_count", -1))
    if not passed_flag:
        failures.append("health.passed != true")
    if issue_count != 0:
        failures.append(f"issue_count={issue_count}")
    if advisory_count != 0:
        failures.append(f"advisory_count={advisory_count}")
    ok = len(failures) == 0
    return {
        "status": "passed" if ok else "failed",
        "passed": ok,
        "issue_count": issue_count,
        "advisory_count": advisory_count,
        "failures": failures,
    }


def read_export_manifest(export_dir):
    """Load `export-manifest.json` or `manifest.json` from an exported package directory."""
    base = Path(export_dir)
    for name in ("export-manifest.json", "manifest.json"):
        candidate = base / name
        if candidate.is_file():
            return json.loads(candidate.read_text(encoding="utf-8")), candidate
    return None, None


def compute_dir_size_bytes(directory):
    """Return total file bytes inside a directory tree."""
    total = 0
    for root_dir, _, files in os.walk(directory):
        for fname in files:
            fpath = Path(root_dir) / fname
            try:
                total += fpath.stat().st_size
            except OSError:
                pass
    return total


def evaluate_web_export(export_rc, export_env, verify_rc, verify_env, manifest):
    """Evaluate a web export + `verify-package --target web` run and extract Wasm sizes."""
    failures = []
    if export_rc != 0 or not isinstance(export_env, dict) or export_env.get("ok") is not True:
        failures.append(f"export failed (rc={export_rc})")
    if verify_rc != 0 or not isinstance(verify_env, dict) or verify_env.get("ok") is not True:
        failures.append(f"verify-package --target web failed (rc={verify_rc})")
    else:
        verify_res = verify_env.get("result", {})
        if isinstance(verify_res, dict) and verify_res.get("passed") is False:
            failures.append("verify-package reported passed=false")

    size_summary = None
    if isinstance(manifest, dict) and isinstance(manifest.get("size_summary"), dict):
        size_summary = manifest["size_summary"]
    elif isinstance(export_env, dict) and isinstance(export_env.get("result", {}).get("size_summary"), dict):
        size_summary = export_env["result"]["size_summary"]

    wasm_raw_bytes = 0
    wasm_gzip_bytes = 0
    total_bytes = 0
    if size_summary is None:
        failures.append("manifest.size_summary missing")
    else:
        wasm_raw_bytes = int(size_summary.get("wasm_raw_bytes", size_summary.get("wasm_bytes", 0)))
        wasm_gzip_bytes = int(size_summary.get("wasm_gzip_bytes", 0))
        total_bytes = int(size_summary.get("total_bytes", 0))
        if wasm_raw_bytes <= 0:
            failures.append("wasm_raw_bytes <= 0")
        if wasm_gzip_bytes <= 0:
            failures.append("wasm_gzip_bytes <= 0")

    ok = len(failures) == 0
    return {
        "status": "passed" if ok else "failed",
        "passed": ok,
        "wasm_raw_bytes": wasm_raw_bytes,
        "wasm_gzip_bytes": wasm_gzip_bytes,
        "total_bytes": total_bytes,
        "failures": failures,
    }


def evaluate_native_export(
    export_rc,
    export_env,
    verify_rc,
    verify_env,
    manifest,
    expected_steam_appid,
    steam_appid_text=None,
    package_bytes=0,
    executable_bytes=0,
):
    """Evaluate a Steam-targeted native desktop export + `verify-package --require-steam` run."""
    failures = []
    if export_rc != 0 or not isinstance(export_env, dict) or export_env.get("ok") is not True:
        failures.append(f"native export failed (rc={export_rc})")
    if verify_rc != 0 or not isinstance(verify_env, dict) or verify_env.get("ok") is not True:
        failures.append(f"verify-package --require-steam failed (rc={verify_rc})")
    else:
        verify_res = verify_env.get("result", {})
        if isinstance(verify_res, dict) and verify_res.get("passed") is False:
            failures.append("verify-package reported passed=false")

    recorded_appid = None
    if isinstance(manifest, dict) and manifest.get("steam_appid") is not None:
        recorded_appid = int(manifest["steam_appid"])
    elif isinstance(export_env, dict) and export_env.get("result", {}).get("steam_appid") is not None:
        recorded_appid = int(export_env["result"]["steam_appid"])
    if recorded_appid != expected_steam_appid:
        failures.append(f"manifest steam_appid={recorded_appid} != {expected_steam_appid}")

    if steam_appid_text is None:
        failures.append("steam_appid.txt missing")
    elif steam_appid_text.strip() != str(expected_steam_appid):
        failures.append(
            f"steam_appid.txt={steam_appid_text.strip()!r} != {str(expected_steam_appid)!r}"
        )

    ok = len(failures) == 0
    return {
        "status": "passed" if ok else "failed",
        "passed": ok,
        "steam_appid": expected_steam_appid,
        "package_bytes": int(package_bytes),
        "executable_bytes": int(executable_bytes),
        "failures": failures,
    }


def build_web_export_cmd(kiln_bin, project_dir, scene_rel, output_dir):
    return [
        str(kiln_bin),
        "--compact",
        "export",
        "--project",
        str(project_dir),
        "--scene",
        scene_rel,
        "--web",
        str(ROOT / "web"),
        "--shell",
        "ship",
        "--output",
        str(output_dir),
    ]


def build_native_export_cmd(kiln_bin, project_dir, scene_rel, target, app_id, steam_appid, output_dir):
    return [
        str(kiln_bin),
        "--compact",
        "export",
        "--project",
        str(project_dir),
        "--scene",
        scene_rel,
        "--target",
        target,
        "--backend",
        "native",
        "--app-id",
        app_id,
        "--steam-appid",
        str(steam_appid),
        "--output",
        str(output_dir),
    ]


def check_showcase(
    kiln_bin,
    project_rel,
    scene_rel,
    app_id,
    export_web=False,
    export_native=False,
    steam_appid=DEFAULT_STEAM_APPID,
    target=None,
):
    """Run health and optional web/native Steam export+verify checks for one showcase."""
    project_dir = (ROOT / project_rel).resolve()
    if not project_dir.is_dir():
        raise RuntimeError(f"Showcase directory not found: {project_dir}")

    health_cmd = [str(kiln_bin), "--compact", "health", "--project", str(project_dir)]
    h_rc, h_env, h_err, h_ms = run_kiln_json(health_cmd, ROOT)
    health_rep = evaluate_health_envelope(h_rc, h_env, h_err)
    health_rep["elapsed_ms"] = h_ms

    web_rep = None
    if export_web:
        tmp_dir = Path(tempfile.mkdtemp(prefix="kiln-export-web-"))
        try:
            out_dir = tmp_dir / "pkg"
            exp_cmd = build_web_export_cmd(kiln_bin, project_dir, scene_rel, out_dir)
            e_rc, e_env, _, e_ms = run_kiln_json(exp_cmd, ROOT)
            ver_cmd = [
                str(kiln_bin),
                "--compact",
                "verify-package",
                "--package",
                str(out_dir),
                "--target",
                "web",
            ]
            v_rc, v_env, _, v_ms = run_kiln_json(ver_cmd, ROOT)
            manifest, _ = read_export_manifest(out_dir)
            web_rep = evaluate_web_export(e_rc, e_env, v_rc, v_env, manifest)
            web_rep["elapsed_ms"] = round(e_ms + v_ms, 2)
        finally:
            shutil.rmtree(tmp_dir, ignore_errors=True)

    native_rep = None
    if export_native:
        desktop_target = target or host_desktop_target()
        tmp_dir = Path(tempfile.mkdtemp(prefix="kiln-export-native-"))
        try:
            out_dir = tmp_dir / "pkg"
            exp_cmd = build_native_export_cmd(
                kiln_bin, project_dir, scene_rel, desktop_target, app_id, steam_appid, out_dir
            )
            e_rc, e_env, _, e_ms = run_kiln_json(exp_cmd, ROOT)
            ver_cmd = [
                str(kiln_bin),
                "--compact",
                "verify-package",
                "--package",
                str(out_dir),
                "--require-steam",
                "--steam-appid",
                str(steam_appid),
            ]
            v_rc, v_env, _, v_ms = run_kiln_json(ver_cmd, ROOT)
            manifest, _ = read_export_manifest(out_dir)
            appid_file = out_dir / "steam_appid.txt"
            appid_text = appid_file.read_text(encoding="utf-8") if appid_file.is_file() else None
            pkg_bytes = compute_dir_size_bytes(out_dir) if out_dir.is_dir() else 0
            exe_bytes = 0
            if isinstance(manifest, dict) and isinstance(manifest.get("executable"), str):
                exe_path = out_dir / manifest["executable"]
                if exe_path.is_file():
                    exe_bytes = exe_path.stat().st_size
            native_rep = evaluate_native_export(
                e_rc,
                e_env,
                v_rc,
                v_env,
                manifest,
                expected_steam_appid=steam_appid,
                steam_appid_text=appid_text,
                package_bytes=pkg_bytes,
                executable_bytes=exe_bytes,
            )
            native_rep["target"] = desktop_target
            native_rep["elapsed_ms"] = round(e_ms + v_ms, 2)
        finally:
            shutil.rmtree(tmp_dir, ignore_errors=True)

    passed = health_rep["passed"]
    if web_rep is not None and not web_rep["passed"]:
        passed = False
    if native_rep is not None and not native_rep["passed"]:
        passed = False

    return {
        "project": project_rel,
        "scene": scene_rel,
        "passed": passed,
        "health": health_rep,
        "web_export": web_rep,
        "native_export": native_rep,
    }


def format_mib(num_bytes):
    return f"{num_bytes / (1024 * 1024):.2f} MiB"


def format_table(reports, kiln_bin, passed):
    lines = [
        "Kiln Showcase Export & Package Verification",
        f"Binary: {kiln_bin}",
        "=" * 88,
        f"{'Showcase':<24} {'Stage':<16} {'Details':<38} {'Status':>8}",
        "-" * 88,
    ]
    for rep in reports:
        h = rep["health"]
        h_detail = f"issues={h['issue_count']}, advisories={h['advisory_count']}"
        lines.append(
            f"{rep['project']:<24} {'health':<16} {h_detail:<38} "
            f"{'PASS' if h['passed'] else 'FAIL':>8}"
        )
        if rep["web_export"] is not None:
            w = rep["web_export"]
            w_detail = (
                f"wasm={format_mib(w['wasm_raw_bytes'])} / gz={format_mib(w['wasm_gzip_bytes'])}"
            )
            lines.append(
                f"{rep['project']:<24} {'export-web':<16} {w_detail:<38} "
                f"{'PASS' if w['passed'] else 'FAIL':>8}"
            )
        if rep["native_export"] is not None:
            n = rep["native_export"]
            n_detail = (
                f"pkg={format_mib(n['package_bytes'])}, steam={n['steam_appid']}"
            )
            lines.append(
                f"{rep['project']:<24} {'export-native':<16} {n_detail:<38} "
                f"{'PASS' if n['passed'] else 'FAIL':>8}"
            )
    lines.append("=" * 88)
    lines.append(f"Result: {'PASS' if passed else 'FAIL'}")
    return "\n".join(lines)


def self_test():
    """Verify health, web/native export evaluation, Steam roundtrip, and formatting (<0.1s)."""
    assert host_desktop_target("win32") == "windows"
    assert host_desktop_target("darwin") == "macos"
    assert host_desktop_target("linux") == "linux"

    # Health envelope checks
    h_ok = evaluate_health_envelope(
        0, {"ok": True, "result": {"passed": True, "issue_count": 0, "advisory_count": 0}}
    )
    assert h_ok["passed"] and h_ok["status"] == "passed"
    h_adv = evaluate_health_envelope(
        0, {"ok": True, "result": {"passed": True, "issue_count": 0, "advisory_count": 2}}
    )
    assert not h_adv["passed"] and any("advisory_count=2" in f for f in h_adv["failures"])
    h_bad = evaluate_health_envelope(1, {"ok": False}, "syntax")
    assert not h_bad["passed"] and any("exit_code=1" in f for f in h_bad["failures"])

    # Web export + verify-package size_summary checks
    web_ok = evaluate_web_export(
        0,
        {"ok": True, "result": {"output": "/tmp/pkg"}},
        0,
        {"ok": True, "result": {"passed": True}},
        {"size_summary": {"wasm_raw_bytes": 4_200_000, "wasm_gzip_bytes": 1_350_000, "total_bytes": 5_000_000}},
    )
    assert web_ok["passed"] and web_ok["wasm_raw_bytes"] == 4_200_000
    web_missing = evaluate_web_export(
        0, {"ok": True, "result": {}}, 0, {"ok": True, "result": {"passed": True}}, {}
    )
    assert not web_missing["passed"] and any("size_summary" in f for f in web_missing["failures"])
    web_fail_ver = evaluate_web_export(
        0,
        {"ok": True, "result": {}},
        1,
        {"ok": False},
        {"size_summary": {"wasm_raw_bytes": 100, "wasm_gzip_bytes": 50}},
    )
    assert not web_fail_ver["passed"]

    # Native Steam export + verify-package roundtrip checks
    nat_ok = evaluate_native_export(
        0,
        {"ok": True, "result": {"steam_appid": 480}},
        0,
        {"ok": True, "result": {"passed": True}},
        {"steam_appid": 480},
        expected_steam_appid=480,
        steam_appid_text="480\n",
        package_bytes=18_500_000,
        executable_bytes=12_000_000,
    )
    assert nat_ok["passed"] and nat_ok["steam_appid"] == 480
    nat_mismatch = evaluate_native_export(
        0,
        {"ok": True, "result": {"steam_appid": 480}},
        0,
        {"ok": True, "result": {"passed": True}},
        {"steam_appid": 480},
        expected_steam_appid=480,
        steam_appid_text="999\n",
    )
    assert not nat_mismatch["passed"] and any("steam_appid.txt" in f for f in nat_mismatch["failures"])
    nat_missing_file = evaluate_native_export(
        0,
        {"ok": True, "result": {"steam_appid": 480}},
        0,
        {"ok": True, "result": {"passed": True}},
        {"steam_appid": 480},
        expected_steam_appid=480,
        steam_appid_text=None,
    )
    assert not nat_missing_file["passed"]

    # Command builders & manifest reader
    w_cmd = build_web_export_cmd("kiln", "examples/sky-citadel", "scenes/citadel.scene.json", "/tmp/out")
    assert "--shell" in w_cmd and "ship" in w_cmd and "--scene" in w_cmd
    n_cmd = build_native_export_cmd(
        "kiln", "examples/sky-citadel", "scenes/citadel.scene.json", "windows", "com.kiln.skycitadel", 480, "/tmp/out"
    )
    assert "--steam-appid" in n_cmd and "480" in n_cmd and "--backend" in n_cmd and "native" in n_cmd

    with tempfile.TemporaryDirectory(prefix="showcase-exp-test-") as td:
        p = Path(td)
        (p / "export-manifest.json").write_text(json.dumps({"steam_appid": 480}), encoding="utf-8")
        loaded, path = read_export_manifest(p)
        assert loaded == {"steam_appid": 480} and path.name == "export-manifest.json"
        assert compute_dir_size_bytes(p) > 0

    sample_reports = [
        {
            "project": "examples/sky-citadel",
            "scene": "scenes/citadel.scene.json",
            "passed": True,
            "health": h_ok,
            "web_export": web_ok,
            "native_export": nat_ok,
        }
    ]
    table = format_table(sample_reports, "target/release/kiln", True)
    assert "examples/sky-citadel" in table and "export-web" in table and "export-native" in table
    assert "Result: PASS" in table

    parsed = parse_args(["--export-web", "--export-native", "--steam-appid", "480", "--json"])
    assert parsed.export_web and parsed.export_native and parsed.steam_appid == 480 and parsed.json

    print("check-showcase-exports self-test: PASS")
    return 0


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description="End-to-end showcase health, web export, and native Steam export verifier."
    )
    parser.add_argument(
        "--kiln",
        type=str,
        default=None,
        help="Path to built kiln binary (auto-detected under target/release or target/debug).",
    )
    parser.add_argument(
        "--projects",
        type=str,
        default=",".join(DEFAULT_SHOWCASES.keys()),
        help="Comma-separated showcase project paths relative to repo root.",
    )
    parser.add_argument(
        "--export-web",
        action="store_true",
        help="Run standalone ship web export + `kiln verify-package --target web` in temp dir.",
    )
    parser.add_argument(
        "--export-native",
        action="store_true",
        help="Run Steam-targeted native desktop export + `kiln verify-package --require-steam` in temp dir.",
    )
    parser.add_argument(
        "--steam-appid",
        type=int,
        default=DEFAULT_STEAM_APPID,
        help=f"Steam AppID used for --export-native verification (default: {DEFAULT_STEAM_APPID}).",
    )
    parser.add_argument(
        "--target",
        type=str,
        default=None,
        choices=["windows", "macos", "linux"],
        help="Override desktop target for --export-native (defaults to current host OS).",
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
    if args.steam_appid <= 0:
        print("Error: --steam-appid must be a positive integer", file=sys.stderr)
        return 2

    kiln_bin = resolve_kiln_binary(args.kiln)
    if not kiln_bin.is_file():
        print(
            f"Error: kiln binary not found at {kiln_bin}. "
            "Build it with `cargo build -p engine_cli --bin kiln --locked -j2` or pass --kiln <PATH>.",
            file=sys.stderr,
        )
        return 1

    reports = []
    for proj_rel in args.projects:
        meta = DEFAULT_SHOWCASES.get(proj_rel)
        if meta is None:
            meta = {"scene": "scenes/main.scene.json", "app_id": "com.kiln.showcase"}
        reports.append(
            check_showcase(
                kiln_bin,
                proj_rel,
                meta["scene"],
                meta["app_id"],
                export_web=args.export_web,
                export_native=args.export_native,
                steam_appid=args.steam_appid,
                target=args.target,
            )
        )
    passed = all(r["passed"] for r in reports)
    if args.json:
        print(json.dumps({"passed": passed, "kiln_bin": str(kiln_bin), "showcases": reports}, indent=2))
    else:
        print(format_table(reports, kiln_bin, passed))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
