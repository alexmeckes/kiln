#!/usr/bin/env python3
"""Launch one prespecified fresh campaign participant after explicit frozen admission.

No hints, follow-up interface, model overrides, build steps or retry loop. Source
identity/audit conventions are reused from run-agent-evaluation.py; the child is
supervised on timeout, coordinator interruption and ordinary completion.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil

from support import SDK, digest, read, run_owned, runner, write_new, protected

REQUIRED_CONTROLS = {
    "positive_add", "positive_repair", "browser_add", "browser_base",
    "wrong_credit", "always_unlocked", "missing_destination_or_asset",
    "scene_scoped_credit", "retained_local_state", "repeated_credit",
    "stale_publication", "false_assertion", "button_negatives", "delivery_negatives",
}
EXECUTABLE_PATHS = {
    "protocol": SDK / "docs/history/agent-campaign-evaluation.md",
    "runner": SDK / "scripts/dev/run-agent-evaluation.py",
    "launcher": Path(__file__), "support": Path(__file__).with_name("support.py"),
    "scorer": Path(__file__).with_name("evaluate.mjs"),
    "score_wrapper": Path(__file__).with_name("score.py"),
    "browser_wrapper": Path(__file__).with_name("browser.py"),
    "preparation": Path(__file__).with_name("prepare.py"),
    "specification": Path(__file__).with_name("specification.py"),
    "tape_recorder": Path(__file__).with_name("record-tapes.mjs"),
    "helper_tests": Path(__file__).with_name("test_helpers.py"),
    "browser": SDK / "scripts/browser/check-world-browser.mjs",
    "mission_browser": Path(__file__).with_name("check-mission-browser.mjs"),
    "button_admission": Path(__file__).with_name("button-admission.mjs"),
    "button_controls": Path(__file__).with_name("check-button-controls.mjs"),
    "delivery_classifier": SDK / "scripts/browser/browser-stream-evidence.mjs",
    "delivery_controls": SDK / "scripts/host/check-world-host.mjs",
    "browser_support": SDK / "scripts/browser/performance-browser.mjs",
    "runtime_identity": SDK / "scripts/browser/browser-runtime-identity.mjs",
    "observation_tests": SDK / "scripts/host/check-player-observation-contract.mjs",
    "player_contract": SDK / "scripts/browser/player-observation-contract.mjs",
    "package_lock": SDK / "package-lock.json",
}
REQUIRED_PINS = set(EXECUTABLE_PATHS)


def check_pin(value):
    path = Path(value["path"]).resolve(strict=True)
    if digest(path) != value["sha256"]:
        raise ValueError(f"Changed pin: {path}")
    return path


def admission(plan_path, authorization_path, attempt):
    plan, authorization = read(plan_path), read(authorization_path)
    if plan.get("format") != "agent-campaign-plan-v1" or plan.get("status") != "frozen":
        raise ValueError("A draft preparation cannot authorize participant work")
    if authorization.get("format") != "agent-campaign-authorization-v1" or not authorization.get("root_authorized"):
        raise ValueError("Missing explicit root coordinator authorization")
    if check_pin(authorization["plan"]) != plan_path.resolve() or attempt not in authorization["attempts"]:
        raise ValueError("Authorization does not name this exact plan/attempt")
    if not REQUIRED_PINS.issubset(plan.get("pins", {})):
        raise ValueError("Incomplete frozen execution/evaluation tool pins")
    for value in plan["pins"].values():
        check_pin(value)
    for name, expected in EXECUTABLE_PATHS.items():
        if check_pin(plan["pins"][name]) != expected.resolve():
            raise ValueError(f"Unexpected {name} execution path")
    executable_helpers = {path.resolve() for path in Path(__file__).parent.iterdir() if path.suffix in {".py", ".mjs"}}
    pinned_paths = {check_pin(value) for value in plan["pins"].values()}
    if not executable_helpers.issubset(pinned_paths):
        raise ValueError("Every campaign evaluator/helper must be pinned, including new execution files")
    controls = plan.get("controls", {})
    if set(controls) != REQUIRED_CONTROLS:
        raise ValueError("Positive and real negative controls must all be reviewed before launch")
    for name, control in controls.items():
        check_pin(control["report"])
        if control.get("expectation_verified") is not True or not control.get("reviewer"):
            raise ValueError(f"Unreviewed control outcome: {name}")
    if runner.source_manifest(SDK)["sha256"] != plan["sdk_source_sha256"]:
        raise ValueError("SDK changed after preflight freeze")
    entries = [entry for entry in plan["attempts"] if entry["id"] == attempt]
    if len(plan["attempts"]) != 2 or {entry["kind"] for entry in plan["attempts"]} != {"add_mission", "repair_credit"}:
        raise ValueError("The planned denominator is one creation and one repair attempt")
    if len(entries) != 1:
        raise ValueError("Attempt identity is missing or duplicated")
    entry = entries[0]
    expected_seconds = {"add_mission": 3600, "repair_credit": 1800}
    if entry["seconds"] != expected_seconds[entry["kind"]]:
        raise ValueError("Wall budget differs from the prespecified task")
    project = Path(entry["project"]).resolve(strict=True)
    if project.is_relative_to(SDK) or not (project / ".git").exists():
        raise ValueError("Use an independent Git-initialized external participant project")
    if runner.source_manifest(project)["sha256"] != entry["initial_source_sha256"]:
        raise ValueError("Participant source changed after initial fixture freeze")
    check_pin(entry["brief"])
    check_pin(entry["fixture"])
    initial_protected = read(check_pin(entry["initial_protected"]))
    if initial_protected != protected(project, entry.get("initial_export")):
        raise ValueError("Participant journals/publications differ from the reviewed initial fixture")
    return plan, entry, project


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--authorization", type=Path, required=True)
    parser.add_argument("--attempt", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    plan, entry, project = admission(args.plan.resolve(), args.authorization.resolve(), args.attempt)
    output = args.output.resolve()
    if output == project or output.is_relative_to(project):
        raise ValueError("Transcript evidence must be outside the participant project")
    # Root schedules these sequentially. Exclusive plan-level reservation also
    # prevents simultaneous budgets from separate launch terminals.
    reservation = args.plan.resolve().parent / ".participant-active"
    with reservation.open("x") as marker:
        marker.write(args.attempt + "\n")
    try:
        output.mkdir(parents=True, exist_ok=False)
        decision = args.plan.resolve().parent / (".attempt-" + hashlib.sha256(args.attempt.encode()).hexdigest() + ".json")
        write_new(decision, {
            "attempt": args.attempt, "output": str(output), "authorization_sha256": digest(args.authorization),
            "scope": "Durable launch admission. A retry needs a new explicitly reported attempt, not a new output directory.",
        })
        shutil.copyfile(entry["brief"]["path"], output / "brief.txt")
        initial = runner.capture_identity(project, output, "initial")
        command = [
            "codex", "exec", "--ephemeral", "--json", "--sandbox", "workspace-write",
            "-c", 'approval_policy="never"', "--cd", str(project),
            "--output-last-message", str(output / "final.txt"), "-",
        ]
        process = run_owned(command, project, output / "process", entry["seconds"], output / "brief.txt")
        final = runner.capture_identity(project, output, "final")
        transcript = output / "process/stdout.log"
        events, malformed = [], 0
        for line in transcript.read_text(errors="replace").splitlines():
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                malformed += 1
        items = [event.get("item", {}) for event in events if event.get("type") == "item.completed"]
        commands = [item for item in items if item.get("type") == "command_execution"]
        write_new(output / "run.json", {
            "format": "agent-campaign-attempt-v1", "attempt": args.attempt, "kind": entry["kind"],
            "plan_sha256": digest(args.plan), "authorization_sha256": digest(args.authorization),
            "brief_sha256": digest(output / "brief.txt"), "transcript_sha256": digest(transcript),
            "process": process, "initial_identity": initial, "final_identity": final,
            "usage": [event["usage"] for event in events if isinstance(event.get("usage"), dict)],
            "malformed_transcript_lines": malformed, "command_count": len(commands),
            "failed_commands": sum(item.get("exit_code", 0) != 0 for item in commands),
            "model": "configured default; actual resolved model only when exposed by runtime evidence",
            "coordinator_followup_messages": 0,
            "subagent_policy": "Prohibited in exact brief; verify full transcript. Not claimed technically sandboxed.",
            "functional_success": "not_scored", "compliance": "requires_full_audit",
            "planned_denominator": len(plan["attempts"]),
        })
        print(json.dumps({"attempt": args.attempt, "report": str(output / "run.json")}))
    finally:
        reservation.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
