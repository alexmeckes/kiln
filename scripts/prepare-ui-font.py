#!/usr/bin/env python3
"""Prepare an immutable embedded font and explicit UI bindings with original guards.

Writes a transaction request only. Apply it with engine transact; never refresh
its guards after a conflict without reconsidering the source scene and font.
The selected application's normal validators admit font bytes and shaped layout.
"""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import subprocess
import uuid


def invoke(binary, project, *arguments):
    result = subprocess.run([str(binary), *arguments], cwd=project,
                            capture_output=True, text=True, timeout=180)
    response = json.loads(result.stdout)
    if result.returncode or not response.get("ok"):
        raise RuntimeError(json.dumps(response))
    return response["result"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path, required=True)
    parser.add_argument("--scene", required=True)
    parser.add_argument("--font", type=Path, required=True)
    parser.add_argument("--license", type=Path, required=True)
    parser.add_argument("--font-entity", required=True)
    parser.add_argument("--text-entity", action="append", default=[])
    parser.add_argument("--direction", choices=["auto", "ltr", "rtl"], default="auto")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", type=Path, default=Path(__file__).resolve().parents[1] / "target/debug/engine")
    args = parser.parse_args()
    project = args.project.resolve()
    if str(uuid.UUID(args.font_entity)) != args.font_entity:
        raise ValueError("Font entity must be a canonical UUID")
    if args.font.stat().st_size > 2 * 1024 * 1024 or args.license.stat().st_size > 32768:
        raise ValueError("Font <=2MiB and license <=32KiB required")
    data, license_text = args.font.read_bytes(), args.license.read_text()
    if not license_text.strip():
        raise ValueError("Nonempty license/provenance required")
    observed = invoke(args.engine.resolve(), project, "inspect", args.scene, "--project", str(project), "--source-only")
    scene = observed["scene"]
    entity = scene["entities"].setdefault(args.font_entity,
        {"label": args.font.name, "parent": None, "components": {}})
    entity["components"]["engine.ui_font@1"] = {
        "sha256": hashlib.sha256(data).hexdigest(),
        "data_base64": base64.b64encode(data).decode("ascii"), "license": license_text}
    for entity_id in args.text_entity:
        components = scene["entities"][entity_id]["components"]
        if "engine.ui@1" not in components:
            raise ValueError("Text destination requires engine.ui@1")
        components.setdefault("engine.ui_text@1", {})["shaping"] = {
            "font": args.font_entity, "direction": args.direction}
    request = {"operation": "apply", "request_id": str(uuid.uuid4()),
        "validation_catalog": observed["validation_catalog"],
        "read_set": {args.scene: {"document_id": observed["document_id"],
                                  "revision": observed["document_revision"]}},
        "writes": {args.scene: scene}}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x") as destination:
        json.dump(request, destination, ensure_ascii=False, indent=2)
        destination.write("\n")
    print(json.dumps({"request": str(args.output.resolve()), "published": False,
                      "font_sha256": hashlib.sha256(data).hexdigest()}))


if __name__ == "__main__":
    main()
