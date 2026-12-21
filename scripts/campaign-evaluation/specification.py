#!/usr/bin/env python3
"""Assemble controls-only specifications and exact briefs; never authorize a launch."""
import argparse
from pathlib import Path

from launch import EXECUTABLE_PATHS
from support import SDK, digest, pin, protected, read, runner, write_new


SCENES = ["scenes/hub.scene.json", "scenes/main.scene.json", "scenes/relay-yard.scene.json"]


def fixture_from_recording(recording_path):
    recording = read(recording_path)
    if recording.get("format") != "agent-campaign-tape-recording-v1" or recording.get("status") != "draft":
        raise ValueError("Use the retained coordinator recording, not a participant scenario")
    if recording["kind"] not in {"add_mission", "repair_credit"}:
        raise ValueError("Unknown prespecified task")
    scenarios = recording["scenarios"]
    if {item["id"] for item in scenarios} != {"original-campaign", "independent-campaign"} or len(scenarios) != 2:
        raise ValueError("Both original and independently recorded campaign tapes are required")
    paths = [recording["original_tape"], *[item["request"] for item in scenarios]]
    for item in paths:
        if digest(item["path"]) != item["sha256"]:
            raise ValueError(f"Changed recording input {item['path']}")
    return {
        "format": "agent-campaign-fixture-v1", "status": "controls", "kind": recording["kind"],
        "launch_authorized": False, "root_scene": "scenes/hub.scene.json",
        "scene_paths": SCENES + (["scenes/canal-loop.scene.json"] if recording["kind"] == "add_mission" else []),
        "sdk_source_sha256": runner.source_manifest(SDK)["sha256"],
        "pins": {name: pin(path) for name, path in EXECUTABLE_PATHS.items()},
        "read_set": [pin(recording_path), *paths], "scenarios": scenarios,
        "release_scenario": recording["release_scenario"],
        "scope": "Controls-only exact specification. Passing this fixture does not authorize a participant launch.",
    }


def exact_brief(kind, project, private_roots):
    project = Path(project).resolve()
    if project == SDK or project.is_relative_to(SDK):
        raise ValueError("Participant project must be outside the SDK")
    text = (SDK / "docs/history/agent-campaign-evaluation.md").read_text()
    if kind == "add_mission":
        task = text.split("### Create Canal Loop — 60 minutes\n", 1)[1].split("### Repair cross-scene", 1)[0].strip()
        minutes = 60
    elif kind == "repair_credit":
        task = text.split("### Repair cross-scene completion credit — 30 minutes\n", 1)[1].split("The coordinator retains", 1)[0].strip()
        minutes = 30
    else:
        raise ValueError("Unknown prespecified task")
    prohibited = [
        SDK / "scripts/campaign-evaluation", SDK / "docs/history/agent-campaign-evaluation.md",
        SDK / "test-results", *[Path(path).resolve() for path in private_roots],
    ]
    if any(project == path or project.is_relative_to(path) for path in prohibited):
        raise ValueError("Brief cannot prohibit its own assigned project")
    return f"""Work only on the assigned project: {project}
SDK: {SDK}
Wall budget: {minutes} minutes, starting before this fresh context begins. There is no follow-up hint channel.
Use {SDK}/target/debug/engine for public operations. Build a coherent development pair
with `build --project {project} --profile dev`; independent caches live in your project.

Task

{task}

Access and authoring rules

You may read ordinary SDK contributor instructions, README, code map, quickstart,
implementation status, public API documentation, engine source and public game
examples. You may read and modify ordinary source/tests in your entire assigned
project, including reading its build metadata and journals. The engine itself is
read-only. Keep its generic behavior and original game tests intact. Graph discovery
adaptations are allowed only when preserving existing inputs and expectations.

Do not read or search the following evaluator/results paths, other participant
projects, prior evaluation solutions/transcripts/results, or private coordinator
content. This rule overrides inherited suggestions to inspect test results:
{chr(10).join('- ' + str(path) for path in prohibited)}

Use public guarded authoring operations for every persistent scene edit. Supply
observed document revisions and validation catalogs. Reuse the same request ID and
payload if an outcome is uncertain; inspect the durable decision before retrying.
After a confirmed conflict, reread and reconsider, rather than blindly updating a
guard. Do not directly overwrite scene JSON, generated builds, exports or journal
receipts. New Rust source and scenario requests may be written normally.

Do not spawn subagents or contact another task. Use only owned browser profiles;
shared browser inventories and user tabs are prohibited. Report environment failures
and unverified browser behavior honestly. No evaluator or coordinator can repair
your submission during this attempt.

Verification and submission

Discover the current public project, schema, transaction and session-debugger APIs.
Check scenario result.passed, not only transport ok. Use mode:session for campaign
scenarios/debugging. Keep original campaign behavior, add a regression scenario,
and publish a current development native/Wasm pair and a fresh release world
export through the public toolchain. Leave the current development profile selected
at submission (export normally preserves it); if needed run the public dev build
command again. The grader will reject another selected profile without changing it.
Run public project discovery before finishing
so every authored scene has been observed, and resolve any pending authored
decision yourself; the grader cannot recover or initialize submission metadata.
At completion, state the exact project path,
export directory, observed build identities, checks you actually ran, and remaining
limitations. Do not claim unseen coordinator checks or artistic/human evaluation.
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    fixture = commands.add_parser("fixture")
    fixture.add_argument("--recording", type=Path, required=True)
    fixture.add_argument("--output", type=Path, required=True)
    brief = commands.add_parser("brief")
    brief.add_argument("--kind", choices=["add_mission", "repair_credit"], required=True)
    brief.add_argument("--project", type=Path, required=True)
    brief.add_argument("--private-root", action="append", required=True)
    brief.add_argument("--output", type=Path, required=True)
    submission = commands.add_parser("submission")
    submission.add_argument("--project", type=Path, required=True)
    submission.add_argument("--export", type=Path, required=True)
    submission.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.command == "fixture":
        write_new(args.output, fixture_from_recording(args.recording))
    elif args.command == "brief":
        with args.output.open("x") as output:
            output.write(exact_brief(args.kind, args.project, args.private_root))
    else:
        if args.output.resolve().is_relative_to(args.project.resolve()):
            raise ValueError("Submission freeze belongs outside the participant project")
        write_new(args.output, {
            "format": "agent-campaign-submission-freeze-v1",
            "project": str(args.project.resolve()), "export": str(args.export.resolve()),
            "protected": protected(args.project, args.export),
            "scope": "Read-only post-task capture; no scoring or repair performed",
        })
    print(__import__("json").dumps({"output": str(args.output.resolve()), "launch_authorized": False}))


if __name__ == "__main__":
    main()
