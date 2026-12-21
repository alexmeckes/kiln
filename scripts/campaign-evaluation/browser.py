#!/usr/bin/env python3
"""Protected watchdog for stock or Canal Studio checks, without builds or repairs."""
import argparse
import json
from pathlib import Path

from score import validate_fixture
from support import (
    SDK, digest, protected, read, readonly_authoring_admission, run_owned,
    verify_submission_freeze, write_new, require_selected_development,
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("fixture", "project", "export", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--scope", choices=["base", "mission"], required=True)
    parser.add_argument("--seconds", type=int, default=900)
    parser.add_argument("--submission-freeze", type=Path)
    args = parser.parse_args()
    project, exported, output = args.project.resolve(), args.export.resolve(), args.output.resolve()
    if project.is_relative_to(SDK) or output.is_relative_to(project) or exported.is_relative_to(output):
        raise ValueError("Use an external project and fresh separate evidence directory")
    if not 1 <= args.seconds <= 1800:
        raise ValueError("Browser watchdog must be 1..1800 seconds")
    output.mkdir(parents=True, exist_ok=False)
    report = {"format": "agent-campaign-browser-wrapper-v1", "scope": args.scope, "passed": False}
    before = None
    try:
        fixture = validate_fixture(args.fixture)
        report["selected_development"] = require_selected_development(project)
        readonly_authoring_admission(project, fixture["scene_paths"])
        if fixture["status"] == "frozen" and args.submission_freeze is None:
            raise ValueError("Frozen participant acceptance requires a post-task submission manifest")
        report["submission_freeze"] = verify_submission_freeze(args.submission_freeze, project, exported) if args.submission_freeze else None
        report["fixture_sha256"] = digest(args.fixture)
        before = protected(project, exported)
        write_new(output / "before.json", before)
        if args.scope == "base":
            campaign = next(item["request"] for item in fixture["scenarios"] if item["id"] == "original-campaign")
            command = [
                "node", str(SDK / "scripts/browser/check-world-browser.mjs"),
                "--project", str(project), "--export", str(exported),
                "--output", str(output / "browser"), "--backend", "all",
                "--scene", fixture["root_scene"], "--campaign", campaign["path"],
                "--build", str(project / ".engine/build-status-dev.json"),
            ]
        else:
            if fixture["kind"] != "add_mission":
                raise ValueError("Canal controls apply only to the creation task")
            command = [
                "node", str(Path(__file__).with_name("check-mission-browser.mjs")),
                "--fixture", str(args.fixture.resolve()), "--project", str(project),
                "--export", str(exported), "--output", str(output / "browser"),
            ]
        process = run_owned(command, SDK, output / "process", args.seconds)
        result_path = output / "browser/report.json"
        browser = read(result_path) if result_path.exists() else {"passed": False, "failure": "No terminal browser report"}
        report.update({"process": process, "browser": browser})
        report["passed"] = bool(
            process["exit_code"] == 0 and not process["timed_out"] and not process["interrupted"]
            and process["cleanup_passed"] and browser.get("passed") is True
        )
    except Exception as error:
        report["failure"] = f"{type(error).__name__}: {error}"
    finally:
        if before is not None:
            after = protected(project, exported)
            write_new(output / "after.json", after)
            report["protected_state_unchanged"] = before == after
            report["passed"] = report["passed"] and before == after
        report["technical_images"] = "require independent retained-image review"
        report["human_artistic_or_enjoyment_review"] = "unverified"
        report["instruction_admission"] = "requires complete transcript/journal audit"
        write_new(output / "report.json", report)
    print(json.dumps({"passed": report["passed"], "report": str(output / "report.json")}))
    raise SystemExit(0 if report["passed"] else 1)


if __name__ == "__main__":
    main()
