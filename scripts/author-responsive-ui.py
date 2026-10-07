#!/usr/bin/env python3
"""Draft or publish responsive example HUDs with observed public guards.

Drafts/requests/receipts live in .engine/scratch. No authored source is written
outside the public transaction. A confirmed conflict requires reconsideration;
this driver never substitutes a fresh guard or retries an altered payload.
"""
import argparse
import json
from pathlib import Path
import subprocess
import uuid

from example_ui_layout import compose, lab_scene

SDK = Path(__file__).resolve().parents[1]
PROJECTS = {
    "workshop": (SDK / "examples/workshop-game", ["scenes/main.scene.json"]),
    "tactics": (SDK / "examples/tactics-game", ["scenes/main.scene.json"]),
    "signal": (SDK / "examples/action-game", ["scenes/main.scene.json", "scenes/hub.scene.json", "scenes/relay-yard.scene.json"]),
    "lab": (SDK, ["examples/ui.scene.json"]),
}


def invoke(binary, project, *args):
    result = subprocess.run([str(binary), *args], cwd=project, text=True, capture_output=True, timeout=180)
    try:
        response = json.loads(result.stdout)
    except ValueError as error:
        raise RuntimeError(f"Invalid CLI reply: {result.stderr[-4000:]}") from error
    if result.returncode or not response.get("ok"):
        raise RuntimeError(json.dumps(response))
    return response["result"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", choices=PROJECTS)
    parser.add_argument("--publish", action="store_true")
    args = parser.parse_args()
    project, paths = PROJECTS[args.project]
    scratch = project / ".engine/scratch/responsive-ui"
    scratch.mkdir(parents=True, exist_ok=True)
    binary = SDK / "target/debug/engine"
    if args.project != "lab" and args.publish:
        status = json.loads((project / ".engine/build-status.json").read_text())
        assert status["profile"] == "dev", "Migration requires the selected development factory"
        binary = Path(status["native"])
    writes, guards = {}, {}
    for path in paths:
        source = project / path
        observed = invoke(binary, project, "inspect", str(source)) if args.publish and source.exists() else None
        # Draft content and its guard must come from one observation. Reading
        # source first and inspecting later could pair an old draft with a newer
        # revision, accidentally overwriting a concurrent author's changes.
        if args.project == "lab":
            value = lab_scene()
        else:
            authored = observed["scene"] if observed else json.loads(source.read_text())
            value = compose(authored, args.project)
        writes[path] = value
        (scratch / (Path(path).stem + "-draft.json")).write_text(json.dumps(value, indent=2) + "\n")
        if args.publish:
            guards[path] = {"document_id": observed["document_id"], "revision": observed["document_revision"]} if observed else {"document_id": value["id"], "revision": None}
    if not args.publish:
        print(json.dumps({"drafts": str(scratch), "documents": paths}))
        return
    schema = invoke(binary, project, "schema")
    request = {"operation": "apply", "request_id": str(uuid.uuid4()),
               "validation_catalog": schema["validation_catalog"], "read_set": guards,
               "writes": writes, "world_roots": ["scenes/hub.scene.json"] if args.project == "signal" else []}
    request_path = scratch / (request["request_id"] + ".request.json")
    request_path.write_text(json.dumps(request, indent=2) + "\n")
    receipt = invoke(binary, project, "transact", "--project", str(project), "--request", str(request_path))
    receipt_path = scratch / (request["request_id"] + ".receipt.json")
    receipt_path.write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps({"request": str(request_path), "receipt": str(receipt_path), "result": receipt}))


if __name__ == "__main__":
    main()
