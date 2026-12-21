#!/usr/bin/env python3
"""Prepare draft external campaign fixtures, or inject the prespecified authored defect.

No participant launch or build occurs. Injection uses the public grouped transaction
and retains its original request before transmission; an uncertain result is not retried here.
"""
import argparse
import copy
import json
from pathlib import Path
import re
import subprocess
import uuid

from support import SDK, copy_source, pin, read, runner, write_new


def external(path):
    path = Path(path).resolve()
    if path == SDK or path.is_relative_to(SDK):
        raise ValueError("Participant fixture roots must be outside the SDK")
    return path


def relocate_dependencies(source, destination):
    for manifest in destination.rglob("Cargo.toml"):
        origin = source / manifest.relative_to(destination)

        def replace(match):
            target = (origin.parent / match.group(1)).resolve()
            if target.is_relative_to(SDK / "crates"):
                return "path = " + json.dumps(str(target))
            return match.group(0)

        manifest.write_text(re.sub(r'path\s*=\s*"([^"\n]+)"', replace, manifest.read_text()))
    manifest = destination / "engine.toml"
    # The source is the known scaffold, not arbitrary TOML. Parse only its
    # explicit JSON-compatible string fields so Python 3.9 needs no dependency.
    def string_field(text, name):
        matches = re.findall(r'^' + re.escape(name) + r'\s*=\s*("(?:[^"\\]|\\.)*")\s*$', text, re.MULTILINE)
        if len(matches) != 1:
            raise ValueError(f"Expected one scaffold string field: {name}")
        return json.loads(matches[0])

    original_sdk = (source / string_field(manifest.read_text(), "engine_path")).resolve()
    if original_sdk != SDK:
        raise ValueError("Source engine.toml does not refer to this SDK")
    rewritten, count = re.subn(
        r'^engine_path\s*=\s*"[^"\n]*"\s*$',
        lambda _match: "engine_path = " + json.dumps(str(SDK)),
        manifest.read_text(), flags=re.MULTILINE,
    )
    if count != 1:
        raise ValueError("Expected one explicit engine_path in the source manifest")
    manifest.write_text(rewritten)
    for name in ("game_crate", "entry_scene"):
        path = (destination / string_field(rewritten, name)).resolve()
        if not path.is_relative_to(destination.resolve()) or not path.exists():
            raise ValueError(f"Relocated {name} must remain inside the copied project")
    tests = re.findall(r'^tests\s*=\s*(\[[^\]]*\])\s*$', rewritten, re.MULTILINE)
    paths = json.loads(tests[0]) if len(tests) == 1 else []
    if len(tests) > 1 or any(not (destination / path).resolve().is_relative_to(destination.resolve()) for path in paths):
        raise ValueError("Relocated scenarios must remain inside the copied project")


def draft(args):
    source = args.source.resolve(strict=True)
    projects = external(args.projects)
    output = args.output.resolve()
    if output == projects or output.is_relative_to(projects):
        raise ValueError("Coordinator evidence must be outside participant roots")
    output.mkdir(parents=True, exist_ok=False)
    projects.mkdir(parents=True, exist_ok=False)
    copies = {}
    for name in ("add-mission", "repair-staging", "repaired-control"):
        destination = projects / name
        copy_source(source, destination)
        relocate_dependencies(source, destination)
        subprocess.run(["git", "init", "--quiet", str(destination)], check=True)
        copies[name] = {"path": str(destination), "source": runner.source_manifest(destination)}
    helpers = [*Path(__file__).parent.glob("*.py"), *Path(__file__).parent.glob("*.mjs")]
    manifest = {
        "format": "agent-campaign-preparation-v1", "status": "draft",
        "launch_authorized": False, "source": str(source), "projects": copies,
        "sdk_source": runner.source_manifest(SDK),
        "protocol": pin(SDK / "docs/history/agent-campaign-evaluation.md"),
        "helpers": [pin(path) for path in sorted(helpers)],
        "pending": [
            "Freeze SDK/APIs and record exact final pins",
            "Author and test independent positive Canal Loop control",
            "Build repair staging then inject via the public transaction",
            "Copy injected source to a fresh repair participant root without injection journal",
            "Retain exact briefs, current builds/exports and cache provenance",
            "Run all actual positive/negative headless and browser controls",
            "Root coordinator authorizes exact frozen plan before any participant launch",
        ],
    }
    write_new(output / "draft.json", manifest)
    print(json.dumps({"status": "draft", "manifest": str(output / "draft.json")}))


def credit_defect_request(graph, request_id):
    """Valid authored Mission enum, wrong domain attribution after Yard completes."""
    observation = next(scene for scene in graph["scenes"] if scene["path"] == "scenes/relay-yard.scene.json")
    scene = copy.deepcopy(graph["bundle"]["scenes"][observation["scene_id"]])
    candidates = [
        entity["components"]["signal.campaign@1"] for entity in scene["entities"].values()
        if "signal.campaign@1" in entity["components"]
    ]
    if len(candidates) != 1 or candidates[0]["mission"] != "relay_yard":
        raise ValueError("Repair fixture is not the expected unmodified Yard")
    candidates[0]["mission"] = "district"
    return {
        "operation": "apply", "request_id": request_id,
        "validation_catalog": graph["validation_catalog"],
        "read_set": {
            item["path"]: {"document_id": item["scene_id"], "revision": item["document_revision"]}
            for item in graph["scenes"]
        },
        "writes": {observation["path"]: scene}, "world_roots": ["scenes/hub.scene.json"],
    }


def inject(args):
    project = external(args.project).resolve(strict=True)
    output = args.output.resolve()
    if output == project or output.is_relative_to(project):
        raise ValueError("Keep the defect request/receipt outside the participant project")
    output.mkdir(parents=True, exist_ok=False)
    selected = read(project / ".engine/build-status.json")
    native = Path(selected["native"]).resolve(strict=True)
    if not native.is_relative_to(project / ".engine/builds"):
        raise ValueError("Selected native executable must be a retained project publication")

    def call(name, arguments):
        result = subprocess.run([str(native), *arguments], cwd=project, capture_output=True, timeout=120)
        (output / f"{name}.stdout.json").write_bytes(result.stdout)
        (output / f"{name}.stderr.log").write_bytes(result.stderr)
        result.check_returncode()
        envelope = json.loads(result.stdout)
        if envelope.get("ok") is not True:
            raise ValueError(envelope)
        return envelope["result"]

    status = call("build-status", ["build-status", "--project", str(project)])
    if status.get("stale") is not False or status.get("build_id") != selected.get("build_id"):
        raise ValueError("Build explicitly before injection; preparation must not ensure a build")
    world_request = output / "world.request.json"
    write_new(world_request, {"path": "scenes/hub.scene.json", "op": "bundle"})
    graph = call("before-world", ["world", "--project", str(project), "--request", str(world_request)])
    request = credit_defect_request(graph, str(uuid.uuid4()))
    request_path = output / "injection.request.json"
    write_new(request_path, request)
    receipt = call("injection", ["transact", "--project", str(project), "--request", str(request_path)])
    after = call("after-world", ["world", "--project", str(project), "--request", str(world_request)])
    write_new(output / "injection.json", {
        "format": "agent-campaign-defect-v1", "request": pin(request_path), "receipt": receipt,
        "before_world_revision": graph["world_revision"], "after_world_revision": after["world_revision"],
        "structurally_valid": after.get("valid") is True,
        "semantic_change": "Relay Yard campaign settings mission: relay_yard -> district",
        "participant_copy": "Not created. Copy only source into a new root; never expose this journal.",
    })
    print(json.dumps({"injection": str(output / "injection.json"), "launch_authorized": False}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    preparation = commands.add_parser("draft")
    preparation.add_argument("--source", type=Path, default=SDK / "examples/action-game")
    preparation.add_argument("--projects", type=Path, required=True)
    preparation.add_argument("--output", type=Path, required=True)
    preparation.set_defaults(run=draft)
    injection = commands.add_parser("inject-repair")
    injection.add_argument("--project", type=Path, required=True)
    injection.add_argument("--output", type=Path, required=True)
    injection.set_defaults(run=inject)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
