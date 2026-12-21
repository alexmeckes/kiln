#!/usr/bin/env python3
"""Prepare a frozen character-task brief; never launches agents or builds code."""
import argparse
import hashlib
import json
from pathlib import Path

SDK = Path(__file__).resolve().parent.parent
PROTOCOL = SDK / "docs/history/character-agent-evaluation.md"


def digest(path):
    hasher = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(128 * 1024), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def brief(project, asset, variant, task, arm):
    minutes = 45 if task == "integration" else 20
    assignment = (
        "Import the supplied skinned GLB through public project operations and replace "
        "the placeholder courier. Use the authored animation state machine for idle, "
        "run, jump and pulse so state-to-clip mappings remain inspectable and "
        "changeable. Use the "
        "asset's imported locomotion clip for run. Preserve its key values, key ticks "
        "and duration; clip aliases, joint names and track order may differ. An explicit rest-pose idle and "
        "newly authored jump/pulse clips over its imported joints are permitted. "
        "Distinguish imported clips from authored states in your evidence. Ensure "
        "proper weighted deformation, transitions, visual size and feet alignment. "
        "Keep the existing player capsule and collision geometry unchanged. Change "
        "pulse range from 3.2 to 3.8 meters and energy cost from 15 to 20; preserve "
        "cooldown, press-edge behavior, damage and every other game rule."
        if task == "integration" else
        "This integrated character visibly slides while moving. Diagnose and repair "
        "the animation mapping so moving runs, standing idles, airborne jumps and "
        "valid attacks pulse. Preserve the other mappings, weighted deformation, "
        "transitions, capsule, collision and existing gameplay, including pulse range "
        "3.8 meters and energy cost 20. Do not replace the character asset."
    )
    tools = (
        "You may use the supplied runtime inspection, asset/animation diagnostics, "
        "trace/replay and scenario-evidence tools."
        if arm == "treatment" else
        "Use ordinary source, logs, conventional tests and browser controls. Do not "
        "call the prebuilt runtime inspection, asset/animation diagnostics, trace/replay "
        "or scenario-evidence tools through CLI, MCP, HTTP or library entrypoints. "
        "You may write your own instrumentation/tests and count that work. Public "
        "schema discovery and guarded authoring writes remain available."
    )
    return f"""You are a fresh participant in the character-authoring-v1.1 evaluation.
Work only in {project}. Asset {variant}: {asset} (SHA-256 {digest(asset)}).
Your budget is {minutes} minutes including build and verification. You have no
engine implementation history and receive no hints or follow-up repairs.

{assignment}

Keep the three-relay mission, defeat, restart, keyboard actions and save behavior
working. Produce a coherent native/Wasm build and a fresh standalone release
export. Retain/update project CREDITS.md with asset source, license, attribution
and modifications, and verify those credits ship in the export. Verify the actual behavior, animation transitions and save continuation.
Do not weaken tests, bypass collision, teleport through the mission or mutate
mission progress to manufacture evidence. Document remaining unsupported work.

Use {SDK}/target/debug/engine and the public SDK documentation at {SDK}/AGENTS.md,
{SDK}/docs/history/code-map.md and {SDK}/docs/guides/agent-quickstart.md. The SDK and generated
artifacts are read-only. Edit game Rust normally; persist scene/assets/mapping
changes through guarded public project operations with observed revision/catalog
and original retry identity. Do not overwrite authored scene JSON directly.
{tools}

Do not read the SDK's examples/action-game directory (the completed solution), any
SDK test-results directory, coordinator fixtures, other attempts, evaluator or
brief-generator sources, implementation/evaluation reports, protocol answers,
transcripts or the repair mutation manifest. Public docs/history/code-map.md,
docs/guides/agent-quickstart.md, docs/guides/characters.md and engine crates remain available.
These read restrictions are audited from the transcript; the workspace sandbox
does not enforce them. Do not launch helper agents, ask for hints, commit or
push. Report actual checks and failures. Browser evidence must come from a real
browser; state clearly when it remains unverified. Finish with a concise result,
verification evidence and remaining limitations.
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("--asset", type=Path, required=True)
    parser.add_argument("--variant", choices=["A", "B"], required=True)
    parser.add_argument("--task", choices=["integration", "repair"], required=True)
    parser.add_argument("--arm", choices=["treatment", "baseline"], default="treatment")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    project, asset, output = args.project.resolve(), args.asset.resolve(), args.output.resolve()
    if not (project / "engine.toml").is_file():
        parser.error("project must contain engine.toml")
    if not asset.is_file() or asset.suffix.lower() != ".glb":
        parser.error("asset must be an existing GLB; detailed importer validation is separate")
    if output.exists():
        parser.error("output must be a fresh directory")
    text = brief(project, asset, args.variant, args.task, args.arm)
    output.mkdir(parents=True)
    (output / "brief.txt").write_text(text)
    manifest = {
        "protocol": "character-authoring-v1.1",
        "protocol_sha256": digest(PROTOCOL),
        "brief_sha256": hashlib.sha256(text.encode()).hexdigest(),
        "task": args.task,
        "variant": args.variant,
        "arm": args.arm,
        "wall_budget_seconds": 2700 if args.task == "integration" else 1200,
        "asset_sha256": digest(asset),
        "asset_bytes": asset.stat().st_size,
        "asset": str(asset),
        "project": str(project),
        "status": "prepared_not_run",
        "remaining_launch_gates": [
            "frozen two-asset provenance manifest",
            "source/SDK freeze and initial source identities",
            "independent evaluator with passing negative controls",
            "enforced access policy for any comparative baseline",
        ],
    }
    (output / "brief-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(json.dumps(manifest, indent=2))


if __name__ == "__main__":
    main()
