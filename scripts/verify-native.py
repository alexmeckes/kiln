#!/usr/bin/env python3
"""Check an existing native macOS export; never build or alter project sources.

Uses the desktop acceptance checks for payload integrity and three-process GPU,
pause/save/load/resume evidence. Scripted controls are not physical input evidence.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import platform
import signal
import sys

spec = importlib.util.spec_from_file_location(
    "desktop_acceptance", Path(__file__).resolve().parent / "verify" / "check-desktop-export.py"
)
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def verify(package, output, report):
    desktop.require(platform.system() == "Darwin", "Native macOS verification requires macOS")
    manifest = json.loads((package / "export-manifest.json").read_text())
    desktop.require(manifest.get("target") == "macos" and manifest.get("backend") == "native"
                    and manifest.get("package_kind") == "desktop_player", "Expected a native macOS package")
    report.update(build_id=manifest["application_build"]["build_id"], app_id=manifest["app_id"])
    desktop.verify_manifest_files(package, manifest)
    desktop.require(not any(Path(p["path"]).suffix in (".js", ".wasm") for p in manifest["payloads"]),
                    "Native package contains browser executable payloads")
    executable = desktop.local_payload(package, manifest["executable"])
    desktop.run([executable, "--verify"], output / "integrity.log", timeout=120)
    verified = json.loads((output / "integrity.log").read_text())
    desktop.require(verified.get("ok") is True and verified.get("result", {}).get("verified") is True
                    and verified["result"].get("runtime") == "native"
                    and verified["result"].get("app_id") == manifest["app_id"],
                    "Native content verification did not match this package")
    report["coverage"]["package_integrity"] = "passed"
    report["stage"] = "native_runtime_and_saves"
    report["native"] = desktop.native_save_relaunch(executable, output, manifest["app_id"])
    desktop.verify_manifest_files(package, manifest)
    report["coverage"]["native_runtime_and_saves"] = "passed"
    report["passed"] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export", dest="package", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {"passed": False, "target": "macos", "backend": "native", "stage": "package_integrity",
              "coverage": {"package_integrity": "not_completed", "native_runtime_and_saves": "not_completed"},
              "not_checked": ["physical keyboard/mouse input", "audible speaker output", "game-specific playability",
                              "signing/notarization", "other operating systems"]}
    # The outer verifier can cancel this child. Raising through run_owned's
    # finally block reaps its separately owned player process group first.
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt("Native verification cancelled")
    signal.signal(signal.SIGTERM, interrupted)
    try:
        verify(args.package.resolve(), output, report)
    except (Exception, KeyboardInterrupt) as error:
        report["coverage"][report["stage"]] = "failed"
        report["error"] = {"code": "native_check_failed", "stage": report["stage"], "message": str(error)[-6000:]}
    finally:
        (output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"passed": report["passed"], "report": str(output / "report.json")}))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
