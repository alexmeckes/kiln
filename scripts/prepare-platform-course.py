#!/usr/bin/env python3
"""Draft the Engine Lab platform course; publish with an original project observation.

Drafts, requests and receipts stay under .engine/scratch. Authored scene bytes
are written only by the public transaction. --replace explicitly regenerates an
existing course; this script never refreshes rejected guards or retries an edit.
"""
import argparse
import json
from pathlib import Path
import subprocess
import uuid

SDK = Path(__file__).resolve().parents[1]
PROJECT = SDK / "examples/engine-lab"
SCENE_PATH = "scenes/platforms.scene.json"
BOX = "62c0427f7d57063a367052730c50cfa33e9c9001d38fa7146a708640b656d05c"
CAPSULE = "9725284e2143436e252d1833b0afbd2c2a19965c0ae74a36df4704c9954cfa4f"
STATE = "lab.platform_course@1"


def identity(number):
    return f"8a000000-0000-4000-8000-{number:012d}"


def course():
    entities = {}

    def entity(number, label, position=None, size=(1, 1), **components):
        if position is not None:
            components["engine.transform3d@1"] = {
                "translation": [*position[:2], position[2] if len(position) > 2 else 0],
                "rotation": [0, 0, 0, 1], "scale": [*size, 1],
            }
        entities[identity(number)] = {"label": label, "parent": None, "components": components}

    def rectangle(number, label, position, size, color):
        entity(number, label, position, size,
               **{"engine.sprite@1": {"texture": BOX, "tint": color}})

    def platform(number, label, position, size, color, motion=None, one_way=True):
        rectangle(number, label, position, size, color)
        components = entities[identity(number)]["components"]
        components.update({
            "engine.collider2d@1": {"shape": "box"},
            "engine.rigid_body2d@1": {
                "kind": "kinematic" if motion else "fixed", "lock_rotation": True,
            },
            "engine.character_platform2d@1": {"one_way": one_way},
        })
        if motion:
            components["lab.platform_motion@1"] = motion

    # Decoration is deliberately nonphysical. Rails explain the two path axes.
    rectangle(100, "Horizontal ferry rail", (-7.5, 0.9, -1), (10, 0.06), [0.12, 0.3, 0.4, 1])
    rectangle(101, "Vertical lift rail", (1, 3.25, -1), (0.06, 6), [0.12, 0.36, 0.32, 1])
    for index in range(18):
        rectangle(110 + index, "Distance marker", (-16 + index * 1.9, -0.35, -1),
                  (0.035, 0.3), [0.22, 0.27, 0.35, 1])
    rectangle(1, "Safety floor", (0, -1), (34, 1), [0.15, 0.2, 0.3, 1])
    entities[identity(1)]["components"].update({
        "engine.collider2d@1": {"shape": "box"},
        "engine.rigid_body2d@1": {"kind": "fixed"},
    })
    platform(10, "Ferry / horizontal carry", (-11, 1), (3, 0.4), [0.12, 0.7, 0.95, 1],
             {"axis": "horizontal", "minimum": -11, "maximum": -4, "speed": 2.4})
    platform(11, "Boarding ledge", (-13.7, 0.6), (2.4, 0.35), [0.2, 0.4, 0.65, 1])
    platform(12, "Transfer ledge", (-3.2, 2.3), (2.5, 0.35), [0.28, 0.5, 0.8, 1])
    platform(20, "Lift / vertical carry", (1, 1), (3, 0.4), [0.14, 0.8, 0.65, 1],
             {"axis": "vertical", "minimum": 1, "maximum": 5.5, "speed": 1.7})
    platform(30, "One-way ledge / lower", (5, 5), (3, 0.35), [0.46, 0.42, 0.95, 1])
    platform(31, "One-way ledge / upper", (8.3, 6.8), (3.5, 0.35), [0.62, 0.4, 0.95, 1])
    platform(40, "Summit", (12, 8.6), (4, 0.35), [1, 0.7, 0.18, 1])
    rectangle(140, "Summit beacon stem", (13.3, 9.6), (0.08, 1.7), [1, 0.85, 0.4, 1])
    rectangle(141, "Summit beacon", (13.7, 10.2), (0.85, 0.5), [1, 0.7, 0.18, 1])
    # Initial support is the ferry; restart returns to a fixed boarding ledge so
    # the player cannot respawn inside a ferry that has moved since the start.
    entity(2, "Rider", (-11, 1.98, 1), (0.7, 1.5), **{
        "engine.sprite@1": {"texture": CAPSULE, "tint": [1, 0.45, 0.18, 1]},
        "engine.collider2d@1": {"shape": "capsule"},
        "engine.rigid_body2d@1": {"kind": "kinematic", "lock_rotation": True},
        "engine.character_controller2d@1": {
            "max_speed": 5.5, "jump_speed": 9.8, "gravity": 22, "step_height": 0,
        },
        "engine.character_motor2d@1": {},
        "lab.platform_rider@1": {"spawn": [-13.7, 1.55]},
    })
    bindings = []
    for codes, action, value in [
        (["ArrowLeft", "KeyA"], "move", -1), (["ArrowRight", "KeyD"], "move", 1),
        (["Space", "KeyW", "ArrowUp"], "jump", 1),
        (["ArrowDown", "KeyS"], "drop", 1), (["KeyR"], "restart", 1),
    ]:
        bindings.extend({"kind": "keyboard", "code": code,
                         "action": f"lab.platform_{action}", "value": value} for code in codes)
    entity(90, "Platform camera and controls", (0, 4.7), **{
        "engine.camera2d@1": {
            "height": 18, "minimum_width": 35, "viewport_insets": [120, 0, 126, 0],
        },
        "engine.input_map@1": {"bindings": bindings},
    })

    def text(number, label, content, rect, font=14, anchor="top_left", binding=None):
        ui = {"text": content, "rect": rect, "font_size": font, "anchor": anchor,
              "fit_viewport": True, "color": [0.9, 0.95, 1, 1],
              "background": [0.025, 0.04, 0.075, 0.88]}
        if binding:
            ui["binding"] = {"resource": STATE, "pointer": f"/{binding}", "format": "{value}"}
        entity(number, label, **{"engine.ui@1": ui})

    text(200, "Course title", "2D / PLATFORM COURSE", [18, 16, 720, 34], 23)
    text(201, "Keyboard instructions", "A/D or arrows: move  /  Space: jump  /  S or down: drop  /  R: restart",
         [18, 54, 720, 30])
    text(202, "Course progress", "", [18, 90, 720, 28], binding="instruction")
    text(203, "Support receipt", "", [18, 96, 800, 28], anchor="bottom_left", binding="support")
    text(204, "Carry receipt", "", [18, 64, 800, 28], anchor="bottom_left", binding="carry")
    for number, label, action, value, x, anchor in [
        (210, "LEFT", "move", -1, 18, "bottom_left"),
        (211, "RIGHT", "move", 1, 100, "bottom_left"),
        (212, "JUMP", "jump", 1, 18, "bottom_right"),
        (213, "DROP", "drop", 1, 100, "bottom_right"),
    ]:
        entity(number, label, **{
            "engine.ui@1": {"kind": "button", "text": label, "rect": [x, 12, 74, 42],
                            "anchor": anchor, "fit_viewport": True, "font_size": 14,
                            "background": [0.1, 0.19, 0.29, 0.95]},
            "engine.ui_control@1": {"kind": "hold", "action": f"lab.platform_{action}", "value": value},
        })
    return {"schema_version": 1, "id": identity(999), "label": "12 · Moving platforms and one-way ledges",
            "entities": entities}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--publish", action="store_true")
    parser.add_argument("--replace", action="store_true", help="Explicitly regenerate an existing course")
    args = parser.parse_args()
    scratch = PROJECT / ".engine/scratch/platform-course" / str(uuid.uuid4())
    scratch.mkdir(parents=True)
    scene = course()
    (scratch / "draft.scene.json").write_text(json.dumps(scene, indent=2) + "\n")
    if not args.publish:
        print(json.dumps({"draft": str(scratch / "draft.scene.json"), "published": False}))
        return
    if (PROJECT / SCENE_PATH).exists() and not args.replace:
        raise RuntimeError("Course already exists. Review the draft and use --replace to regenerate it.")

    def invoke(name, request):
        request_path = scratch / f"{name}.request.json"
        request_path.write_text(json.dumps(request, indent=2) + "\n")
        result = subprocess.run([str(SDK / "target/debug/engine"), name.split("-")[0],
                                 "--project", str(PROJECT), "--request", str(request_path)],
                                text=True, capture_output=True, timeout=180)
        (scratch / f"{name}.stdout.json").write_text(result.stdout)
        (scratch / f"{name}.stderr.txt").write_text(result.stderr)
        reply = json.loads(result.stdout)
        if result.returncode or not reply.get("ok"):
            raise RuntimeError(f"Operation failed; original request and response retained at {scratch}: {reply}")
        return reply["result"]

    observed = invoke("query-observe", {"operation": "entities", "limit": 1})["observation"]
    guards = invoke("query-guards", {"operation": "guards", "observation": observed})
    read_set = guards["read_set"]
    if SCENE_PATH in read_set and read_set[SCENE_PATH]["document_id"] != scene["id"]:
        raise RuntimeError("Destination belongs to a different document; refusing regeneration")
    read_set.setdefault(SCENE_PATH, {"document_id": scene["id"], "revision": None})
    receipt = invoke("transact", {
        "operation": "apply_content", "request_id": str(uuid.uuid4()),
        "validation_catalog": guards["validation_catalog"], "read_set": read_set,
        "query_observation": observed, "world_roots": guards["world_roots"],
        "writes": {SCENE_PATH: scene},
    })
    print(json.dumps({"evidence": str(scratch), "published": True, "receipt": receipt}))


if __name__ == "__main__":
    main()
