"""Responsive authored HUD composition shared by generators and guarded migration.

This module only transforms an in-memory scene. Persistent scenes must be
published with the public revision-guarded project operation, not write_text.
"""
from copy import deepcopy

UI = "engine.ui@1"
LAYOUT = "engine.ui_layout@1"
CONTROL = "engine.ui_control@1"


def length(kind, value):
    return {"kind": kind, "value": value}


def compose(scene, game):
    scene = deepcopy(scene)
    entities = scene["entities"]
    prefix = {"workshop": "10000000", "tactics": "20000000", "signal": "30000000"}[game]

    def uid(number):
        return f"{prefix}-0000-4000-8000-{number:012d}"

    def group(number, label, height, *, parent=None, direction="column", anchor="top_left", width=None, maximum=8192, overflow="visible", padding=0, gap=6):
        entities[uid(number)] = {"label": label, "parent": None, "components": {
            UI: {"kind": "panel", "rect": [0, 0, 320, height], "anchor": anchor,
                 "color": [1, 1, 1, 1], "background": [0, 0, 0, 0], "visible": True,
                 "z_index": 0, "font_size": 14},
            LAYOUT: {"parent": uid(parent) if parent else None, "direction": direction,
                     "width": width or length("percent", 100), "height": length("px", height),
                     "max_size": [maximum, 32768], "padding": [padding] * 4,
                     "gap": gap, "align": "stretch", "overflow": overflow},
        }}
        return entities[uid(number)]["components"][LAYOUT]

    def item(number, parent, order, height, *, width=None, font=None):
        if uid(number) not in entities:
            return
        components = entities[uid(number)]["components"]
        ui = components[UI]
        ui.update(rect=[0, 0, ui["rect"][2], height], anchor="top_left", fit_viewport=False)
        if font:
            ui["font_size"] = font
        components[LAYOUT] = {"parent": uid(parent), "order": order,
                              "width": width or length("fill", 1), "height": length("px", height)}

    def hold(number, text, action, value=1):
        entities[uid(number)] = {"label": text, "parent": None, "components": {
            UI: {"kind": "button", "text": text, "rect": [0, 0, 72, 36],
                 "font_size": 12, "color": [0.91, 0.99, 1, 1],
                 "background": [0.04, 0.22, 0.27, 0.94], "z_index": 1000},
            CONTROL: {"kind": "hold", "action": action, "value": value},
        }}

    def measured_label(number, max_lines, align="start"):
        entities[uid(number)]["components"]["engine.ui_text@1"] = {
            "wrap": "word", "align": align, "vertical_align": "center",
            "line_height": 1.2, "max_lines": max_lines,
        }

    if game == "workshop":
        # Keep the HUD readable on short viewports without hiding instructions
        # inside a scroll area. Shared text metrics make overflow observable.
        header = group(8000, "Workshop status column", 152, maximum=470, padding=8, gap=3)
        header["height"] = length("auto", 0)
        for order, (number, height) in enumerate([(100, 28), (101, 20), (102, 24), (103, 20), (106, 32)]):
            item(number, 8000, order, height, font=13 if number != 100 else 20)
        entities[uid(106)]["components"][UI]["text"] = "A/D aim | Space launch\nGamepad: left stick + A"
        group(8001, "Workshop actions and feedback", 102, anchor="bottom_left", maximum=560, padding=8)
        item(104, 8001, 0, 36, font=13)
        group(8002, "Workshop action row", 44, parent=8001, direction="row", gap=8)
        entities[uid(8002)]["components"][LAYOUT]["order"] = 1
        hold(8100, "Aim −", "aim", -1)
        hold(8101, "Aim +", "aim", 1)
        item(8100, 8002, 0, 44)
        item(105, 8002, 1, 44, width=length("fill", 2), font=13)
        item(8101, 8002, 2, 44)
        for number in [100, 101, 102, 103, 104, 105, 106, 8100, 8101]:
            measured_label(number, 4)
    elif game == "tactics":
        # Preserve the existing panel identity as the responsive header container.
        group(300, "Tactics header", 108, maximum=520, padding=12, gap=2)
        for order, number in enumerate([301, 302, 303]):
            item(number, 300, order, 26, font=15 if number == 301 else 12)
        group(8000, "Tactics command footer", 160, anchor="bottom_left", maximum=720, padding=12, gap=6)
        item(304, 8000, 0, 44, font=12)
        item(305, 8000, 1, 30, font=11)
        group(8001, "Tactics command row", 44, parent=8000, direction="row", gap=8)
        entities[uid(8001)]["components"][LAYOUT]["order"] = 2
        for order, number in enumerate([306, 307, 308]):
            item(number, 8001, order, 44, font=11)
        for entity in entities.values():
            camera = entity["components"].get("engine.camera2d@1")
            if camera:
                camera["viewport_insets"] = [108, 12, 168, 12]
    else:
        campaign = next((e["components"].get("signal.campaign@1") for e in entities.values()
                         if "signal.campaign@1" in e["components"]), {})
        hub = campaign.get("role") == "hub"
        # Keep the travel row and campaign status visible together at 390px high.
        header = group(8000, "Signal status column", 180, maximum=640, padding=6, gap=2, overflow="scroll")
        header["height"] = length("percent", 47)
        header["max_size"][1] = 136 if hub else 180
        if hub:
            header_items = [(600, 30), (601, 22), (602, 26), (603, 38)]
        else:
            header_items = [(600, 28), (601, 20), (602, 20), (921, 20), (922, 28)]
        for order, (number, height) in enumerate(header_items):
            item(number, 8000, order if hub or order == 0 else order + 1, height, font=21 if number == 600 else 12)
        if hub:
            footer = group(8001, "Scrollable mission cards", 202, anchor="bottom_left", maximum=520, padding=8, gap=4, overflow="scroll")
            footer["height"] = length("percent", 48)
            footer["max_size"][1] = 170
            item(604, 8001, 0, 54, font=13)
            item(605, 8001, 1, 54, font=13)
            item(606, 8001, 2, 38, font=11)
        else:
            # Keep the centered player clear of the controls in short landscape
            # views. Both panels still shrink to fit narrow portrait screens.
            header["max_size"][0] = 360
            group(8001, "Signal touch controls and feedback", 168, anchor="bottom_left", maximum=360, padding=12, gap=4)
            item(603, 8001, 0, 32, font=12)
            for number in (601, 602):
                entities[uid(number)]["components"][UI]["background"] = [0.025, 0.06, 0.09, 0.9]
            measured_label(602, 1)
            measured_label(603, 2, "center")
            if uid(922) in entities:
                entities[uid(922)]["components"][UI]["font_size"] = 11
                measured_label(922, 2)
            group(8002, "Movement and command controls", 108, parent=8001, direction="row", gap=8)
            entities[uid(8002)]["components"][LAYOUT]["order"] = 1
            hold(8100, "MOVE", "move_x")
            entities[uid(8100)]["components"][CONTROL] = {"kind": "stick", "x_action": "move_x", "y_action": "move_z", "y_scale": -1, "deadzone": 0.15}
            item(8100, 8002, 0, 108, width=length("px", 104))
            group(8003, "Action controls", 108, parent=8002, gap=4, width=length("fill", 1))
            entities[uid(8003)]["components"][LAYOUT]["order"] = 1
            for row, controls in enumerate([
                [(8101, "Jump", "jump", 1), (8102, "Pulse", "attack", 1)],
                [(8103, "Sprint", "sprint", 1), (8104, "Relay", "interact", 1)],
                [(8105, "Orbit −", "orbit", -1), (8106, "Orbit +", "orbit", 1)],
            ]):
                group(8010 + row, "Touch action row", 33, parent=8003, direction="row", gap=4)
                entities[uid(8010 + row)]["components"][LAYOUT]["order"] = row
                for order, (number, text, action, value) in enumerate(controls):
                    hold(number, text, action, value)
                    item(number, 8010 + row, order, 33)
            group(8020, "Mission travel controls", 40, parent=8000, direction="row", gap=8)
            entities[uid(8020)]["components"][LAYOUT]["order"] = 1
            item(605, 8020, 0, 36, font=12)
            item(920, 8020, 1, 36, font=12)
            for number in (605, 920, *range(8100, 8107)):
                if uid(number) in entities:
                    measured_label(number, 1, "center")
            # The same instructions are available in the host help; keep the
            # authored element so references survive, but avoid obscuring play.
            if uid(604) in entities:
                entities[uid(604)]["components"][UI]["visible"] = False
    return scene


def lab_scene():
    """Small asset-free UI fixture: each action exists in the default factory."""
    def uid(number):
        return f"41000000-0000-4000-8000-{number:012d}"

    entities = {}

    def ui(number, text, rect, layout=None, *, action=None, control=None, anchor="top_left", kind="text"):
        components = {UI: {"kind": "button" if action or control else kind, "text": text,
            "rect": rect, "anchor": anchor, "font_size": 14, "visible": True,
            "color": [0.9, 0.98, 1, 1], "background": [0.035, 0.14, 0.2, 0.95],
            "z_index": number, "action": action}}
        if layout:
            components[LAYOUT] = layout
        if control:
            components[CONTROL] = control
        entities[uid(number)] = {"label": text.splitlines()[0] if text else "UI container", "parent": None, "components": components}

    ui(1, "UI LAB / responsive controls", [0, 0, 320, 48], {
        "width": length("percent", 100), "height": length("px", 48)})
    ui(10, "", [12, 62, 280, 220], {
        "direction": "column", "width": length("percent", 55),
        "height": length("percent", 45), "max_size": [320, 280],
        "padding": [8, 8, 8, 8], "gap": 8, "align": "stretch", "overflow": "scroll"}, kind="panel")
    for index in range(8):
        ui(20 + index, f"Command {index + 1} / DASH", [0, 0, 200, 44], {
            "parent": uid(10), "order": index, "height": length("px", 44)}, action="dash")
    ui(40, "", [0, 0, 320, 124], {
        "direction": "row", "width": length("percent", 100), "padding": [8, 8, 8, 8],
        "gap": 12, "align": "stretch"}, anchor="bottom_left", kind="panel")
    ui(41, "MOVE", [0, 0, 104, 108], {"parent": uid(40), "width": length("px", 104)},
       control={"kind": "stick", "x_action": "move_x", "y_action": "move_z", "deadzone": 0.15, "y_scale": -1})
    ui(42, "HOLD / DASH", [0, 0, 120, 108], {"parent": uid(40), "width": length("fill", 1)},
       control={"kind": "hold", "action": "dash", "value": 1})
    ui(50, "Scroll the commands.\nTab or gamepad selects.\nTwo fingers: move + dash.", [12, 62, 280, 130], {
        "width": length("percent", 35), "max_size": [420, 130]}, anchor="top_right")
    entities[uid(100)] = {"label": "UI lab marker", "parent": None, "components": {
        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [2, 2, 2]},
        "engine.shape@1": {"kind": "box", "color": [0.1, 0.7, 0.65]}}}
    return {"schema_version": 1, "id": uid(0), "label": "Responsive UI laboratory", "entities": entities}
