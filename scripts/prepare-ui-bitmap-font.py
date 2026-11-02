#!/usr/bin/env python3
"""Prepare a bitmap atlas and guarded UI font transaction without applying the scene.

Observe the scene before preparation/import. Preserve original guards even if
another author edits during rasterization. Output must be a new project folder.
"""
import argparse
import json
from pathlib import Path
import uuid
import importlib.util

spec = importlib.util.spec_from_file_location("prepare_ui_font", Path(__file__).with_name("prepare-ui-font.py"))
font_helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(font_helper)
invoke = font_helper.invoke


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path, required=True)
    parser.add_argument("--scene", required=True)
    parser.add_argument("--font", type=Path, required=True)
    parser.add_argument("--license", type=Path, required=True)
    parser.add_argument("--pixel-size", type=int, required=True)
    parser.add_argument("--chars", default="latin1")
    parser.add_argument("--font-entity", required=True)
    parser.add_argument("--text-entity", action="append", default=[])
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", type=Path, default=Path(__file__).resolve().parents[1] / "target/debug/engine")
    args = parser.parse_args()
    project, binary, output = args.project.resolve(), args.engine.resolve(), args.output.resolve()
    output.relative_to(project)
    if str(uuid.UUID(args.font_entity)) != args.font_entity:
        raise ValueError("Font entity must be a canonical UUID")
    observed = invoke(binary, project, "inspect", args.scene, "--project", str(project), "--source-only")
    result = invoke(binary, project, "ui-bitmap-font", "--font", str(args.font.resolve()),
                    "--license", str(args.license.resolve()), "--pixel-size", str(args.pixel_size),
                    "--chars", args.chars, "--output", str(output))
    asset = invoke(binary, project, "asset-import", "--project", str(project),
                   "--path", str((output / "atlas.png").relative_to(project)))
    font = json.loads((output / "bitmap-font.json").read_text())
    font["texture"] = asset["asset_id"]
    scene = observed["scene"]
    entity = scene["entities"].setdefault(args.font_entity, {"label": "Bitmap font", "parent": None, "components": {}})
    entity["components"]["engine.ui_bitmap_font@1"] = font
    for entity_id in args.text_entity:
        components = scene["entities"][entity_id]["components"]
        if "engine.ui@1" not in components:
            raise ValueError("Text destination requires engine.ui@1")
        text = components.setdefault("engine.ui_text@1", {})
        text.pop("shaping", None)
        text["bitmap"] = {"font": args.font_entity, "scale": 1}
    request = {"operation": "apply", "request_id": str(uuid.uuid4()),
               "validation_catalog": observed["validation_catalog"],
               "read_set": {args.scene: {"document_id": observed["document_id"], "revision": observed["document_revision"]}},
               "writes": {args.scene: scene}}
    path = output / "request.json"
    with path.open("x") as stream:
        json.dump(request, stream, ensure_ascii=False, indent=2)
        stream.write("\n")
    print(json.dumps({"request": str(path), "published": False, "warnings": result["warnings"]}))


if __name__ == "__main__":
    main()
