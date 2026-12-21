#!/usr/bin/env python3
"""Original pixel art and authored tactics content. Standard library only.

Initial scaffold authoring is reproducible; later saved scene edits use engine apply.
"""
import hashlib
import io
import json
from effects_content import install_effects
import math
from pathlib import Path
import sys
import tomllib
import struct
import wave
import zlib

ROOT = Path(__file__).resolve().parents[1]
SDK = (ROOT / tomllib.loads((ROOT / "engine.toml").read_text())["engine_path"]).resolve()
sys.path.insert(0, str(SDK / "scripts"))
import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[3] / 'scripts' / 'dev'))
from example_ui_layout import compose
SIZE = 32


def uid(n):
    return f"20000000-0000-4000-8000-{n:012d}"


def rect(image, x, y, w, h, color):
    for yy in range(max(0, y), min(len(image), y + h)):
        for xx in range(max(0, x), min(len(image[0]), x + w)):
            image[yy][xx] = color


def disc(image, cx, cy, radius, color):
    for y in range(max(0, cy - radius), min(len(image), cy + radius + 1)):
        for x in range(max(0, cx - radius), min(len(image[0]), cx + radius + 1)):
            if (x - cx) ** 2 + (y - cy) ** 2 <= radius**2:
                image[y][x] = color


def png(image):
    height, width = len(image), len(image[0])

    def chunk(kind, data):
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        )

    data = b"".join(
        b"\0" + bytes(channel for pixel in row for channel in pixel) for row in image
    )
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(data, 9))
        + chunk(b"IEND", b"")
    )


def asset(data, extension):
    digest = hashlib.sha256(data).hexdigest()
    (ROOT / "assets" / f"{digest}.{extension}").write_bytes(data)
    return digest


def make_atlas():
    image = [[(0, 0, 0, 0) for _ in range(256)] for _ in range(64)]
    for tile in range(16):
        x, y = (tile % 8) * 32, (tile // 8) * 32
        if tile < 4:
            color = [
                (39, 57, 72, 255),
                (43, 63, 78, 255),
                (25, 34, 49, 255),
                (60, 62, 73, 255),
            ][tile]
            rect(image, x, y, 32, 32, color)
            rect(image, x, y, 32, 1, (17, 28, 42, 255))
            rect(image, x, y, 1, 32, (17, 28, 42, 255))
            rect(image, x + 2, y + 2, 28, 1, (62, 81, 91, 255))
            for n in range(4):
                xx = x + 5 + (n * 7 + tile * 3) % 24
                yy = y + 5 + (n * 11 + tile * 5) % 23
                rect(image, xx, yy, 2, 1, (50, 71, 84, 255))
            if tile == 2:
                rect(image, x + 3, y + 5, 26, 25, (12, 18, 30, 255))
                rect(image, x + 3, y + 2, 26, 23, (70, 88, 106, 255))
                rect(image, x + 5, y + 4, 22, 17, (87, 105, 119, 255))
                rect(image, x + 7, y + 6, 18, 2, (127, 148, 158, 255))
                rect(image, x + 7, y + 14, 4, 3, (33, 219, 195, 255))
                rect(image, x + 20, y + 14, 4, 3, (33, 219, 195, 255))
                rect(image, x + 5, y + 23, 22, 3, (39, 51, 69, 255))
        elif tile in [4, 5, 6, 7]:
            role = tile - 4
            body = [
                (73, 214, 235, 255),
                (140, 235, 157, 255),
                (255, 113, 104, 255),
                (250, 166, 87, 255),
            ][role]
            disc(image, x + 16, y + 26, 11, (3, 10, 20, 120))
            rect(image, x + 8, y + 11, 16, 13, (10, 22, 34, 255))
            rect(image, x + 10, y + 9, 12, 14, body)
            rect(image, x + 9, y + 4, 14, 10, (12, 24, 38, 255))
            rect(image, x + 11, y + 5, 10, 8, body)
            rect(image, x + 12, y + 8, 8, 3, (229, 254, 249, 255))
            rect(image, x + 10, y + 23, 4, 5, (40, 64, 81, 255))
            rect(image, x + 18, y + 23, 4, 5, (40, 64, 81, 255))
            rect(image, x + 5, y + 13, 4, 10, body)
            rect(image, x + 23, y + 14, 5, 4, (227, 241, 228, 255))
            if role == 0:
                rect(image, x + 4, y + 12, 7, 12, (50, 130, 172, 255))
                rect(image, x + 5, y + 14, 2, 8, (184, 249, 255, 255))
            if role == 1:
                rect(image, x + 24, y + 10, 3, 12, (216, 241, 220, 255))
            if role == 3:
                rect(image, x + 4, y + 12, 5, 5, (255, 226, 167, 255))
                rect(image, x + 23, y + 12, 6, 5, (255, 226, 167, 255))
        elif tile in [8, 9, 10, 11]:
            color = {
                8: (51, 207, 227, 50),
                9: (255, 186, 75, 58),
                10: (88, 238, 227, 170),
                11: (255, 100, 86, 150),
            }[tile]
            rect(image, x + 2, y + 2, 28, 28, color)
            border = (*color[:3], min(255, color[3] + 45))
            rect(image, x + 2, y + 2, 28, 1, border)
            rect(image, x + 2, y + 29, 28, 1, border)
            rect(image, x + 2, y + 2, 1, 28, border)
            rect(image, x + 29, y + 2, 1, 28, border)
        elif tile == 12:
            for xx, yy in [(2, 2), (24, 2), (2, 24), (24, 24)]:
                rect(image, x + xx, y + yy, 6, 2, (217, 255, 253, 255))
                rect(image, x + xx, y + yy, 2, 6, (217, 255, 253, 255))
        elif tile == 13:
            rect(image, x + 1, y + 1, 30, 30, (255, 255, 255, 255))
        elif tile == 14:
            for radius, color in [
                (13, (255, 109, 67, 70)),
                (8, (255, 169, 73, 180)),
                (4, (255, 250, 216, 255)),
            ]:
                disc(image, x + 16, y + 16, radius, color)
        elif tile == 15:
            for xx, yy in [(5, 5), (23, 5), (5, 23), (23, 23)]:
                rect(image, x + xx, y + yy, 4, 4, (255, 229, 148, 255))
    return asset(png(image), "png")


def make_sound():
    stream = io.BytesIO()
    with wave.open(stream, "wb") as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(16000)
        output.writeframes(
            b"".join(
                struct.pack(
                    "<h",
                    round(
                        math.sin(2 * math.pi * (880 - 700 * (i / 4000)) * i / 16000)
                        * math.exp(-i / 650)
                        * 18000
                    ),
                )
                for i in range(4000)
            )
        )
    return asset(stream.getvalue(), "wav")


def transform(position=(0, 0, 0), scale=(1, 1, 1)):
    return dict(translation=list(position), rotation=[0, 0, 0, 1], scale=list(scale))


def entity(label, components, parent=None):
    return dict(label=label, parent=parent, components=components)


def sprite(texture, index, size=(1, 1), layer=10):
    return dict(
        texture=texture,
        size=list(size),
        anchor=[0.5, 0.5],
        uv_rect=[
            (index % 8) / 8,
            (index // 8) / 2,
            (index % 8 + 1) / 8,
            (index // 8 + 1) / 2,
        ],
        tint=[1, 1, 1, 1],
        layer=layer,
        filter="nearest",
    )


def main():
    ROOT.joinpath("assets").mkdir(exist_ok=True)
    texture = make_atlas()
    sound = make_sound()
    levels = json.loads((ROOT / "content/levels.json").read_text())
    level = levels[0]
    costs = [
        0 if c == "#" else 2 if c == "~" else 1 for row in level["rows"] for c in row
    ]
    tiles = [
        2 if c == "#" else 3 if c == "~" else (x + y) % 2
        for y, row in enumerate(level["rows"])
        for x, c in enumerate(row)
    ]
    entities = {
        uid(1): entity(
            "Mission controller",
            {"tactics.campaign@1": dict(levels=levels, texture=texture, sound=sound)},
        )
    }
    entities[uid(2)] = entity(
        "Relay grid",
        {
            "engine.transform3d@1": transform((-5, 4, 0)),
            "engine.tilemap@1": dict(
                texture=texture,
                tile_size=[1, 1],
                atlas_columns=8,
                atlas_rows=2,
                columns=10,
                tiles=tiles,
                tint=[1, 1, 1, 1],
                layer=0,
                filter="nearest",
            ),
            "engine.grid_map@1": dict(width=10, height=8, costs=costs),
        },
    )
    entities[uid(8)] = entity(
        "Responsive tactical camera",
        {
            "engine.transform3d@1": transform(),
            "engine.camera2d@1": dict(
                height=8.8, minimum_width=11, viewport_insets=[108, 12, 136, 12]
            ),
        },
    )
    entities[uid(3)] = entity(
        "Movement and attack preview",
        {
            "engine.transform3d@1": transform((-5, 4, 0.01)),
            "engine.tilemap@1": dict(
                texture=texture,
                tile_size=[1, 1],
                atlas_columns=8,
                atlas_rows=2,
                columns=10,
                tiles=[None] * 80,
                tint=[1, 1, 1, 1],
                layer=5,
                filter="nearest",
            ),
        },
    )
    entities[uid(4)] = entity(
        "Tactical cursor",
        {
            "engine.transform3d@1": transform((-3.5, -2.5, 0.1)),
            "engine.sprite@1": sprite(texture, 12, layer=30),
        },
    )
    entities[uid(5)] = entity(
        "Impact flash",
        {
            "engine.transform3d@1": transform((0, 0, 0.2)),
            "engine.sprite@1": {**sprite(texture, 14, layer=40), "tint": [1, 1, 1, 0]},
        },
    )
    entities[uid(6)] = entity(
        "Action sound",
        {
            "engine.audio_source@1": dict(
                asset=sound,
                gain=0.18,
                looped=False,
                spatial=False,
                autoplay=False,
                duration_ticks=15,
            )
        },
    )
    roles = {"vanguard": (0, 9), "scout": (1, 7), "drone": (2, 3), "sentry": (3, 4)}
    for team, key, base in [("player", "players", 100), ("enemy", "enemies", 200)]:
        for i, spawn in enumerate(level[key]):
            role, hp = roles[spawn["role"]]
            x, y = spawn["cell"]
            components = {
                "engine.transform3d@1": transform((x - 4.5, 3.5 - y, 0.05)),
                "engine.sprite@1": sprite(texture, role + 4, (0.92, 0.98)),
                "engine.grid_occupant@1": dict(
                    map=uid(2), cell=spawn["cell"], blocking=True
                ),
                "tactics.unit@1": dict(role=spawn["role"], team=team, hp=hp, ap=2),
            }
            entities[uid(base + i)] = entity(spawn["role"].title(), components)
    keys = {
        "ArrowLeft": "cursor_left",
        "KeyA": "cursor_left",
        "ArrowRight": "cursor_right",
        "KeyD": "cursor_right",
        "ArrowUp": "cursor_up",
        "KeyW": "cursor_up",
        "ArrowDown": "cursor_down",
        "KeyS": "cursor_down",
        "Enter": "confirm",
        "Space": "confirm",
        "Tab": "next_unit",
        "KeyQ": "next_unit",
        "KeyE": "end_turn",
        "KeyR": "restart",
        "KeyN": "next_mission",
    }
    bindings = [
        dict(kind="keyboard", code=code, action=action, value=1)
        for code, action in keys.items()
    ]
    bindings += [
        dict(kind="pointer_axis", axis=axis, action="pointer_" + axis, min=-16, max=16)
        for axis in ["x", "y"]
    ]
    bindings += [dict(kind="mouse_button", button=0, action="pointer_press", value=1)]
    entities[uid(7)] = entity(
        "Pointer, touch and keyboard controls",
        {"engine.input_map@1": dict(bindings=bindings)},
    )

    def ui(
        n,
        label,
        rect,
        kind="text",
        anchor="top_left",
        text="",
        field=None,
        action=None,
        font=15,
        color=(0.88, 0.95, 0.96, 1),
        background=(0, 0, 0, 0),
    ):
        data = dict(
            kind=kind,
            rect=rect,
            anchor=anchor,
            text=text,
            font_size=font,
            color=list(color),
            background=list(background),
            visible=True,
            z_index=n,
            action=action,
            binding=(
                dict(resource="tactics.state@1", pointer="/" + field, format="{value}")
                if field
                else None
            ),
            fit_viewport=True,
        )
        entities[uid(300 + n)] = entity(label, {"engine.ui@1": data})

    ui(
        0,
        "Command panel",
        [12, 12, 440, 96],
        kind="panel",
        background=(0.035, 0.065, 0.10, 0.94),
    )
    ui(
        1,
        "Game title",
        [24, 18, 410, 25],
        text="LUMEN / TACTICS",
        font=21,
        color=(0.45, 0.91, 0.96, 1),
    )
    ui(2, "Mission title", [24, 46, 410, 22], field="mission_name", font=14)
    ui(
        3,
        "Turn and selection",
        [24, 73, 410, 23],
        field="selection_label",
        font=13,
        color=(0.70, 0.80, 0.84, 1),
    )
    ui(
        4,
        "Mission status",
        [12, 94, 600, 42],
        anchor="bottom_left",
        field="message",
        font=14,
        background=(0.035, 0.065, 0.10, 0.94),
    )
    ui(
        5,
        "Control hint",
        [12, 60, 600, 24],
        anchor="bottom_left",
        field="hint",
        font=12,
        color=(0.65, 0.77, 0.81, 1),
    )
    ui(
        6,
        "Primary action",
        [12, 14, 92, 36],
        kind="button",
        anchor="bottom_left",
        field="primary_label",
        action="end_turn",
        font=13,
        background=(0.06, 0.35, 0.41, 1),
    )
    ui(
        7,
        "Next unit",
        [0, 14, 92, 36],
        kind="button",
        anchor="center",
        text="Next unit / Q",
        action="next_unit",
        font=12,
        background=(0.10, 0.18, 0.24, 1),
    )
    # Fixed-width buttons fit a 320px viewport without overlapping.
    entities[uid(307)]["components"]["engine.ui@1"]["anchor"] = "bottom_left"
    entities[uid(307)]["components"]["engine.ui@1"]["rect"] = [114, 14, 92, 36]
    ui(
        8,
        "Restart mission",
        [12, 14, 92, 36],
        kind="button",
        anchor="bottom_right",
        text="Restart / R",
        action="restart",
        font=12,
        background=(0.18, 0.12, 0.18, 1),
    )
    scene = dict(
        schema_version=1,
        id=uid(0),
        label="Lumen Tactics — the relay campaign",
        entities=entities,
    )
    install_effects(scene)
    (ROOT / "scenes/main.scene.json").write_text(json.dumps(compose(scene, "tactics"), indent=2) + "\n")
    (ROOT / "content/assets.json").write_text(
        json.dumps(dict(texture=texture, sound=sound), indent=2) + "\n"
    )
    print(json.dumps(dict(texture=texture, sound=sound, entities=len(entities))))


if __name__ == "__main__":
    main()
