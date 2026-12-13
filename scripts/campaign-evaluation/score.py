#!/usr/bin/env python3
"""Run a frozen campaign evaluation or summarize a completed cohort."""
import argparse
import json
import math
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


def summarize_attempts(report):
    """Count the full scheduled cohort, including failed and timed-out work."""
    if report.get("format") != "engine-campaign-agent-results-v1" or report.get("status") != "complete":
        raise ValueError("Supply a completed campaign evaluation")
    attempts = report["attempts"]
    planned = report["denominator"]["planned"]
    if not attempts or len(attempts) != planned or len({row["id"] for row in attempts}) != planned:
        raise ValueError("Expected one distinct result for every planned attempt")
    verdicts = [row["full_prespecified_protocol_passed"] for row in attempts]
    if any(type(value) is not bool for value in verdicts):
        raise ValueError("Each attempt needs a boolean full protocol verdict")
    passed = sum(verdicts)
    if passed != report["denominator"]["full_prespecified_protocol_passed"]:
        raise ValueError("Attempt verdicts disagree with the recorded total")

    participants = [row["participant"] for row in attempts]

    def total(rows, field):
        values = [row.get(field) for row in rows]
        for value in values:
            if value is not None and (type(value) not in (float, int) or not math.isfinite(value) or value < 0):
                raise ValueError(f"Invalid participant {field}")
        return None if None in values else sum(values)

    seconds = total(participants, "seconds")
    billed = total(participants, "billed_usd")
    # Multiple usage events could be cumulative. Only aggregate unambiguous
    # records, keeping cached tokens separate from (and included in) input.
    tokens = None
    if all(len(row.get("usage") or []) == 1 for row in participants):
        usage = [row["usage"][0] for row in participants]
        tokens = {field: total(usage, field)
                  for field in ("input_tokens", "cached_input_tokens", "output_tokens")}
    return {
        "sdk_commit": report["sdk"]["commit"],
        "planned": planned,
        "verified": passed,
        "failed_attempts": [row["id"] for row in attempts if not row["full_prespecified_protocol_passed"]],
        "verified_fraction": passed / planned,
        "participant_seconds": seconds,
        "seconds_per_verified_task": seconds / passed if passed and seconds is not None else None,
        "participant_billed_usd": billed,
        "usd_per_verified_task": billed / passed if passed and billed is not None else None,
        "participant_tokens": tokens,
        "commands": total(participants, "commands"),
        "failed_commands": total(participants, "failed_commands"),
        "coordinator_followups": report["denominator"]["coordinator_followups_to_participants"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--summarize", type=Path, help="Read a completed campaign report without launching a scorer")
    inputs = ("fixture", "project", "export", "output")
    for name in inputs:
        parser.add_argument("--" + name, type=Path)
    parser.add_argument("--seconds", type=int, default=900)
    parser.add_argument("--submission-freeze", type=Path)
    args = parser.parse_args()
    if args.summarize:
        if any(getattr(args, name) for name in inputs) or args.submission_freeze:
            parser.error("--summarize takes only a completed results file")
        print(json.dumps(summarize_attempts(read(args.summarize)), indent=2))
        return
    if not all(getattr(args, name) for name in inputs):
        parser.error("scoring requires --fixture, --project, --export and --output")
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
    print(json.dumps({"automated_passed": report["automated_passed"], "report": str(output / "report.json")}))
    raise SystemExit(0 if report["automated_passed"] else 1)


if __name__ == "__main__":
    main()
