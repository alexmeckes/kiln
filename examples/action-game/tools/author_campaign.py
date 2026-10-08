#!/usr/bin/env python3
"""Compose the campaign using current imported art and guarded public operations.

No scene is written directly. Missing documents are created through
engine_scene_create; their observed UUIDs remain the graph identity thereafter.
Pending apply requests are retained before transmission, with original guards.
"""
import copy
from effects_content import install_effects
import json
from pathlib import Path
import tempfile
import uuid

from author_scene import ROOT, compose, entity, uid, workflow

SETTINGS = "signal.campaign@1"
EDGES = {name: f"31000000-0000-4000-8000-{number:012d}" for name, number in [
    ("district", 10), ("district_return", 11), ("yard", 12), ("yard_return", 13)
]}
PATHS = ["scenes/main.scene.json", "scenes/hub.scene.json", "scenes/relay-yard.scene.json"]


def settings(role, mission, title, extraction, required_kills, exits):
    return {"role": role, "mission": mission, "title": title, "extraction": extraction,
            "required_kills": required_kills, "exits": exits}


def exit_rule(action, edge, unlock=None):
    return {"action": action, "transition": EDGES[edge], "unlock": unlock,
            "require_complete": False}


def add_ui(entities, number, label, rect, text="", field=None, anchor="top_left", font=14,
           action=None, background=(0.02, 0.055, 0.085, 0.86)):
    entities[uid(number)] = {"label": label, "parent": None, "components": {"engine.ui@1": {
        "kind": "button" if action else "text", "text": text, "rect": rect,
        "anchor": anchor, "font_size": font, "color": [0.9, 0.98, 1, 1],
        "background": list(background), "visible": True, "z_index": number,
        "fit_viewport": True, "action": action,
        "binding": {"resource": "signal.campaign_state@1", "pointer": "/" + field,
                    "format": "{value}"} if field else None,
    }}}


def bindings(entities):
    target = entities[uid(5)]["components"]["engine.input_map@1"]["bindings"]
    additions = [("Digit1", "mission_district"), ("Digit2", "mission_yard"), ("KeyH", "return_hub")]
    for code, action in additions:
        if not any(item.get("code") == code for item in target):
            target.append({"kind": "keyboard", "code": code, "action": action, "value": 1})


def actor_entities(source, spawn):
    selected = {uid(n) for n in [1, 2, 3, 4, 5]}
    while True:
        children = {key for key, value in source["entities"].items() if value.get("parent") in selected}
        if children.issubset(selected):
            break
        selected.update(children)
    entities = {key: copy.deepcopy(value) for key, value in source["entities"].items() if key in selected}
    entities[uid(1)]["components"]["engine.transform3d@1"]["translation"] = list(spawn)
    entities[uid(2)]["components"]["engine.transform3d@1"]["translation"] = [spawn[0], spawn[1] - 0.9, spawn[2]]
    entities[uid(901)] = entity("Courier entry anchor", spawn, shape=None)
    bindings(entities)
    return entities


def add_campaign_metadata(entities, value):
    entities[uid(900)] = {"label": "Campaign settings", "parent": None, "components": {SETTINGS: value}}


def mission_ui(entities, title):
    # Source mission HUD remains recognizable; new travel/progression controls
    # occupy separate rows and explicitly say that revisits reset local state.
    entities[uid(600)]["components"]["engine.ui@1"]["text"] = title
    # Leave the Studio host sound/save/load strip clear; this is authored HUD space.
    entities[uid(605)]["components"]["engine.ui@1"]["rect"][1] = 82
    add_ui(entities, 920, "Return to dispatch", [120, 82, 146, 32], "Dispatch / H",
           anchor="top_right", font=12, action="return_hub", background=(0.06, 0.26, 0.29, 0.96))
    add_ui(entities, 921, "Persistent campaign progress", [20, 115, 560, 26], field="progress", font=12)
    add_ui(entities, 922, "Campaign travel status", [20, 146, 610, 38], field="status", font=11)


def build_main(source):
    scene = copy.deepcopy(source)
    bindings(scene["entities"])
    scene["entities"][uid(901)] = entity("District entry anchor", [0, 0.95, 12], shape=None)
    add_campaign_metadata(scene["entities"], settings("mission", "district", "01 / RELAY DISTRICT",
        [0, 0.95, -16], 0, [exit_rule("return_hub", "district_return")]))
    mission_ui(scene["entities"], "01 / RELAY DISTRICT")
    return scene


def build_hub(source, scene_id, scene_ids):
    entities = actor_entities(source, [0, 0.95, 5])
    entities[uid(10)] = entity("Dispatch concourse", [0, -0.5, 0], [18, 1, 18], physical=True)
    for number, (x, z, sx, sz) in enumerate([[-9, 0, 0.4, 18], [9, 0, 0.4, 18], [0, -9, 18, 0.4], [0, 9, 18, 0.4]], 20):
        entities[uid(number)] = entity("Concourse perimeter", [x, 0.55, z], [sx, 1.1, sz], [0.08, 0.18, 0.24], physical=True)
    for index, (x, color) in enumerate([(-4, [0.1, 0.85, 0.78]), (4, [1, 0.58, 0.2])]):
        base = 40 + index * 10
        entities[uid(base)] = entity("Sector uplink pedestal", [x, 0.15, -2], [3.8, 0.3, 3], color)
        for offset in [-1.6, 1.6]:
            entities[uid(base + (1 if offset < 0 else 2))] = entity("Uplink mast", [x + offset, 1.7, -2], [0.22, 3.4, 0.22], color, physical=True)
        entities[uid(base + 3)] = entity("Uplink canopy", [x, 3.4, -2], [3.5, 0.2, 0.3], color)
    for number, z in enumerate([4, 2, 0, -2, -4], 70):
        entities[uid(number)] = entity("Concourse guide strip", [0, 0.018, z], [0.14, 0.025, 0.8], [0.15, 0.8, 0.8])
    add_campaign_metadata(entities, settings("hub", None, "SIGNAL / DISPATCH", [0, 0.95, 5], 0,
        [exit_rule("mission_district", "district"), exit_rule("mission_yard", "yard", "district")]))
    entities[uid(900)]["components"]["engine.world@1"] = {
        "entry_scene": scene_id,
        "scenes": {scene_ids[path]: {"path": path} for path in PATHS},
        "transitions": {
            EDGES["district"]: {"label": "Deploy to District", "from": scene_id, "to": scene_ids[PATHS[0]], "entry_anchor": uid(901)},
            EDGES["district_return"]: {"label": "Return from District", "from": scene_ids[PATHS[0]], "to": scene_id, "entry_anchor": uid(901)},
            EDGES["yard"]: {"label": "Deploy to Relay Yard", "from": scene_id, "to": scene_ids[PATHS[2]], "entry_anchor": uid(901)},
            EDGES["yard_return"]: {"label": "Return from Relay Yard", "from": scene_ids[PATHS[2]], "to": scene_id, "entry_anchor": uid(901)},
        },
    }
    add_ui(entities, 600, "Dispatch title", [24, 20, 470, 42], field="heading", font=27)
    add_ui(entities, 601, "Dispatch subtitle", [24, 67, 520, 27], "TWO SECTORS. ONE NETWORK.", font=13)
    add_ui(entities, 602, "Campaign progress", [24, 104, 560, 30], field="progress", font=14)
    add_ui(entities, 603, "Dispatch status", [24, 142, 630, 44], field="status", font=13)
    add_ui(entities, 604, "Deploy District", [24, 120, 340, 62], "01 / DISTRICT · [1]\nRestore three relay checkpoints", anchor="bottom_left", font=14, action="mission_district", background=(0.055, 0.32, 0.33, 0.98))
    add_ui(entities, 605, "Deploy Relay Yard", [24, 48, 340, 62], "02 / RELAY YARD · [2]\nFour sentinels · requires District clear", anchor="bottom_left", font=13, action="mission_yard", background=(0.37, 0.22, 0.085, 0.98))
    add_ui(entities, 606, "Hub controls", [24, 18, 620, 25], "WASD explore · Q/E orbit · Select a mission below · Save retains campaign progress", font=11, anchor="bottom_right")
    return {"schema_version": 1, "id": scene_id, "label": "Signal Run · dispatch hub", "entities": entities}


def build_yard(source, scene_id):
    entities = actor_entities(source, [0, 0.95, 8])
    # Reuse the proven HUD and imported character while authoring a separate,
    # compact combat arena: three spokes converge on a sheltered extraction bay.
    for key, value in source["entities"].items():
        if "engine.ui@1" in value["components"]:
            entities[key] = copy.deepcopy(value)
    entities[uid(10)] = entity("Sentinel yard foundation", [0, -0.5, 0], [22, 1, 22], [0.18, 0.23, 0.3], physical=True)
    for number, (x, z, sx, sz) in enumerate([[-11, 0, 0.5, 22], [11, 0, 0.5, 22], [0, -11, 22, 0.5], [0, 11, 22, 0.5]], 20):
        entities[uid(number)] = entity("Yard perimeter", [x, 0.7, z], [sx, 1.4, sz], [0.22, 0.25, 0.34], physical=True)
    for number, (x, z) in enumerate([(-2.5, 0), (2.5, 0), (-7.5, -3), (7.5, -3)], 40):
        entities[uid(number)] = entity("Sentinel cover bank", [x, 0.55, z], [1.6, 1.1, 2.5], [0.35, 0.25, 0.18], physical=True)
    for index, (x, z) in enumerate([(-6, 4), (6, 4), (0, -6)]):
        relay = entity(f"Yard relay {index + 1}", [x, 1, z], [0.5, 1.8, 0.5], [1, 0.52, 0.12])
        relay["components"]["signal.relay@1"] = {"activated": False, "index": index}
        entities[uid(100 + index)] = relay
        entities[uid(110 + index)] = entity("Yard relay pad", [x, 0.07, z], [2.5, 0.14, 2.5], [0.25, 0.45, 0.45])
    for index, (x, z) in enumerate([(-4, 1), (4, 1), (-3, -5), (3, -5)]):
        drone = copy.deepcopy(source["entities"][uid(200 + index)])
        drone["components"]["engine.transform3d@1"]["translation"] = [x, 0.6, z]
        drone["components"]["signal.drone@1"]["home"] = [x, 0.6, z]
        entities[uid(200 + index)] = drone
    entities[uid(70)] = entity("Yard extraction bay", [0, 0.075, 8], [4, 0.15, 3], [0.12, 0.8, 0.7])
    for number, x in enumerate([-2.2, 2.2], 71):
        entities[uid(number)] = entity("Extraction marker", [x, 1.4, 8], [0.25, 2.8, 0.25], [0.1, 0.85, 0.8])
    add_campaign_metadata(entities, settings("mission", "relay_yard", "02 / SENTINEL RELAY YARD",
        [0, 0.95, 8], 4, [exit_rule("return_hub", "yard_return")]))
    mission_ui(entities, "02 / SENTINEL YARD")
    return {"schema_version": 1, "id": scene_id, "label": "Signal Run · sentinel relay yard", "entities": entities}


def main():
    status = json.loads((ROOT / ".engine/build-status.json").read_text())
    with tempfile.TemporaryFile(mode="w+") as stderr:
        client = workflow.Client(Path(status["native"]), ROOT, Path(status["web"]), stderr)
        try:
            client.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "signal-campaign-author", "version": "1"}})
            client.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            schema = client.tool("engine_schema")
            observed = {}
            for path in PATHS:
                if not (ROOT / path).exists():
                    client.tool("engine_scene_create", {"path": path, "template": "empty"})
                observed[path] = client.tool("engine_inspect", {"path": path})
            source = json.loads((ROOT / PATHS[0]).read_text())
            scene_ids = {path: value["document_id"] for path, value in observed.items()}
            scenes = {PATHS[0]: build_main(source), PATHS[1]: build_hub(source, scene_ids[PATHS[1]], scene_ids), PATHS[2]: build_yard(source, scene_ids[PATHS[2]])}
            receipts = []
            for path, scene in scenes.items():
                install_effects(scene)
                scene = compose(scene, "signal")
                current = observed[path]
                request = {"protocol_version": "1.0", "request_id": str(uuid.uuid4()), "method": "project.apply", "params": {
                    "documents": {current["document_id"]: current["document_revision"]},
                    "validation_catalog": schema["validation_catalog"],
                    "operations": [{"op": "scene.replace", "document_id": current["document_id"], "value": scene}],
                }}
                pending = ROOT / ".engine" / (Path(path).stem + "-campaign-apply.json")
                pending.write_text(json.dumps(request, indent=2) + "\n")
                receipts.append({"path": path, "receipt": client.tool("engine_apply", {"path": path, "request": request})})
            print(json.dumps({"scene_ids": scene_ids, "receipts": receipts}, indent=2))
        finally:
            client.close()


if __name__ == "__main__":
    main()
