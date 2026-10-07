#!/usr/bin/env python3
"""Watchdog and protected-state envelope for the frozen campaign headless evaluator."""
import argparse
from pathlib import Path

from launch import EXECUTABLE_PATHS
from support import SDK, digest, protected, read, run_owned, runner, write_new, readonly_authoring_admission, verify_submission_freeze, require_selected_development


def validate_fixture(path):
    fixture = read(path)
    if fixture.get("format") != "agent-campaign-fixture-v1" or fixture.get("status") not in {"controls", "frozen"}:
        raise ValueError("Only pinned controls/frozen fixtures may be scored; preparation is not acceptance")
    required = set(EXECUTABLE_PATHS)
    if not required.issubset(fixture.get("pins", {})):
        raise ValueError("Fixture is missing required tool/protocol pins")
    for name, expected in EXECUTABLE_PATHS.items():
        if Path(fixture["pins"][name]["path"]).resolve() != expected.resolve():
            raise ValueError(f"Unexpected {name} path")
    pins = [*fixture["pins"].values(), *fixture.get("read_set", [])]
    for item in pins:
        if digest(item["path"]) != item["sha256"]:
            raise ValueError(f"Changed frozen pin: {item['path']}")
    if runner.source_manifest(SDK)["sha256"] != fixture.get("sdk_source_sha256"):
        raise ValueError("SDK source differs from the acceptance fixture freeze")
    return fixture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("fixture", "project", "export", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--seconds", type=int, default=900)
    parser.add_argument("--submission-freeze", type=Path)
    args = parser.parse_args()
    project, exported, output = args.project.resolve(), args.export.resolve(), args.output.resolve()
    if project.is_relative_to(SDK) or output.is_relative_to(project) or exported.is_relative_to(output):
        raise ValueError("Use an external project and a fresh separate evidence directory")
    if not 1 <= args.seconds <= 1800:
        raise ValueError("Evaluator deadline must be 1..1800 seconds")
    output.mkdir(parents=True, exist_ok=False)
    report = {
        "format": "agent-campaign-score-wrapper-v1", "automated_passed": False,
        "browser": "not_run", "instruction_admission": "requires_full_transcript_audit",
        "public_authoring": "requires_transcript_and_journal_audit", "full_protocol_passed": False,
    }
    before = None
    try:
        fixture = validate_fixture(args.fixture)
        report["selected_development"] = require_selected_development(project)
        readonly_authoring_admission(project, fixture["scene_paths"])
        if fixture["status"] == "frozen" and args.submission_freeze is None:
            raise ValueError("Frozen participant scoring requires a retained post-task submission manifest")
        report["submission_freeze"] = verify_submission_freeze(args.submission_freeze, project, exported) if args.submission_freeze else None
        report["fixture_kind"] = fixture["kind"]
        report["fixture_sha256"] = digest(args.fixture)
        before = protected(project, exported)
        write_new(output / "before.json", before)
        command = [
            "node", str(Path(__file__).with_name("evaluate.mjs")),
            "--fixture", str(args.fixture.resolve()), "--project", str(project),
            "--export", str(exported), "--output", str(output / "headless"),
        ]
        outcome = run_owned(command, SDK, output / "process", args.seconds)
        headless_path = output / "headless/report.json"
        headless = read(headless_path) if headless_path.exists() else {"automated_passed": False, "failure": "No terminal report"}
        report.update({"process": outcome, "headless": headless})
        report["automated_passed"] = bool(
            outcome.get("exit_code") == 0 and not outcome["timed_out"] and not outcome["interrupted"]
            and outcome["cleanup_passed"] and headless.get("automated_passed") is True
        )
    except Exception as error:
        report["failure"] = f"{type(error).__name__}: {error}"
    finally:
        if before is not None:
            after = protected(project, exported)
            write_new(output / "after.json", after)
            report["protected_state_unchanged"] = before == after
            report["automated_passed"] = report["automated_passed"] and before == after
        write_new(output / "report.json", report)
    print(__import__("json").dumps({"automated_passed": report["automated_passed"], "report": str(output / "report.json")}))
    raise SystemExit(0 if report["automated_passed"] else 1)


if __name__ == "__main__":
    main()
