#!/usr/bin/env python3
"""Generates the toon fixture the toon cases use (Python 3.9 standard library only).

  make_toon.py            writes the outputs next to this script
  make_toon.py --check    regenerates them in memory and fails if a committed output
                          differs (JSON and GLB byte for byte, PNGs pixel for pixel)

Outputs:
  ramp.json       the 4x4 ramp atlas as "#rrggbb": ramp[row][band]. Generic fixture data,
                  not a game palette; all 16 colours differ and none is magenta (the
                  cases' clear colour), so a rendered colour names its row and band.
  ramp.png        the same atlas: 4 columns (bands) by 4 rows (ramps), opaque.
  rowindex.png    4x4 base-colour texture for texture_mode "row_index". Red holds the row
                  (a Latin square of 0..3); green and blue hold decoys that a colour-
                  multiplying path would show and the row_index path must ignore.
  kit.glb         one mesh, two primitives: material "body" (a 0.5 m cube centred at
                  x = -0.5) and material "trim" (a 0.5 m cube centred at x = +0.5). Both are
                  0.2 m deep with outward normals; all edges are multiples of 1/32 m.

PNGs are compared by decoded pixels, not file bytes (zlib output may differ by version).
"""
import argparse
import json
import struct
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent

RAMP = [
    ["#0b2a14", "#1e5c2e", "#3f9a4c", "#9be28f"],
    ["#0a1f3d", "#1b4a8a", "#3a82d6", "#a6d2ff"],
    ["#3d1405", "#8a3a12", "#d87a2a", "#ffd08a"],
    ["#2b1038", "#5e2a7a", "#9a55b8", "#e3b6f2"],
]
ROW_INDEX = [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]]


def rgb(text):
    return [int(text[i : i + 2], 16) for i in (1, 3, 5)]


def png(width, height, rows):
    """rows: height lists of width [r, g, b, a] pixels; filter 0 everywhere."""
    raw = b"".join(b"\x00" + bytes(c for px in row for c in px) for row in rows)

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def decode_png(data):
    """The inverse of png() for this script's own files."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    position, width, height, idat = 8, 0, 0, b""
    while position < len(data):
        (length,) = struct.unpack(">I", data[position : position + 4])
        kind = data[position + 4 : position + 8]
        body = data[position + 8 : position + 8 + length]
        if kind == b"IHDR":
            width, height = struct.unpack(">II", body[:8])
        elif kind == b"IDAT":
            idat += body
        position += 12 + length
    raw = zlib.decompress(idat)
    stride = width * 4 + 1
    rows = []
    for y in range(height):
        assert raw[y * stride] == 0, "filter 0 only"
        line = raw[y * stride + 1 : (y + 1) * stride]
        rows.append([list(line[x * 4 : x * 4 + 4]) for x in range(width)])
    return width, height, rows


def ramp_png():
    return png(4, 4, [[rgb(c) + [255] for c in row] for row in RAMP])


def row_index_png():
    return png(
        4,
        4,
        [[[value, 200 - 40 * value, 60 + 50 * x, 255] for x, value in enumerate(row)] for row in ROW_INDEX],
    )


def cube(cx, half=0.25, depth=0.1):
    """A box centred at (cx, 0, 0): 24 vertices with face normals, 36 indices."""
    faces = [
        ((0, 0, 1), [(-1, -1, 1), (1, -1, 1), (1, 1, 1), (-1, 1, 1)]),
        ((0, 0, -1), [(1, -1, -1), (-1, -1, -1), (-1, 1, -1), (1, 1, -1)]),
        ((1, 0, 0), [(1, -1, 1), (1, -1, -1), (1, 1, -1), (1, 1, 1)]),
        ((-1, 0, 0), [(-1, -1, -1), (-1, -1, 1), (-1, 1, 1), (-1, 1, -1)]),
        ((0, 1, 0), [(-1, 1, 1), (1, 1, 1), (1, 1, -1), (-1, 1, -1)]),
        ((0, -1, 0), [(-1, -1, -1), (1, -1, -1), (1, -1, 1), (-1, -1, 1)]),
    ]
    positions, normals, indices = [], [], []
    for normal, corners in faces:
        base = len(positions)
        for sx, sy, sz in corners:
            positions.append((cx + sx * half, sy * half, sz * depth))
            normals.append(normal)
        indices += [base, base + 1, base + 2, base, base + 2, base + 3]
    return positions, normals, indices


def glb():
    blob = bytearray()
    views, accessors, primitives = [], [], []
    for index, (name, cx) in enumerate([("body", -0.5), ("trim", 0.5)]):
        positions, normals, indices = cube(cx)
        for data, target, component, kind, count, extra in [
            (b"".join(struct.pack("<3f", *p) for p in positions), 34962, 5126, "VEC3", len(positions),
             {"min": [min(p[i] for p in positions) for i in range(3)],
              "max": [max(p[i] for p in positions) for i in range(3)]}),
            (b"".join(struct.pack("<3f", *n) for n in normals), 34962, 5126, "VEC3", len(normals), {}),
            (b"".join(struct.pack("<H", i) for i in indices), 34963, 5123, "SCALAR", len(indices), {}),
        ]:
            views.append({"buffer": 0, "byteOffset": len(blob), "byteLength": len(data), "target": target})
            blob += data
            accessors.append({"bufferView": len(views) - 1, "componentType": component, "count": count, "type": kind, **extra})
        first = len(accessors) - 3
        primitives.append({"attributes": {"POSITION": first, "NORMAL": first + 1}, "indices": first + 2, "material": index})
    document = {
        "asset": {"version": "2.0", "generator": "make_toon.py"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "kit", "mesh": 0}],
        "meshes": [{"name": "kit", "primitives": primitives}],
        "materials": [
            {"name": "body", "pbrMetallicRoughness": {"baseColorFactor": [1, 1, 1, 1], "metallicFactor": 0, "roughnessFactor": 1}},
            {"name": "trim", "pbrMetallicRoughness": {"baseColorFactor": [1, 1, 1, 1], "metallicFactor": 0, "roughnessFactor": 1}},
        ],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": len(blob)}],
    }
    text = json.dumps(document, sort_keys=True, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    binary = bytes(blob) + b"\x00" * (-len(blob) % 4)
    total = 12 + 8 + len(text) + 8 + len(binary)
    return (
        struct.pack("<III", 0x46546C67, 2, total)
        + struct.pack("<II", len(text), 0x4E4F534A) + text
        + struct.pack("<II", len(binary), 0x004E4942) + binary
    )


def outputs():
    return {
        "ramp.json": (json.dumps(RAMP, indent=2) + "\n").encode(),
        "ramp.png": ramp_png(),
        "rowindex.png": row_index_png(),
        "kit.glb": glb(),
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    failed = False
    for name, data in outputs().items():
        path = HERE / name
        if not check:
            path.write_bytes(data)
            print(f"wrote {name} ({len(data)} bytes)")
            continue
        committed = path.read_bytes() if path.exists() else None
        same = (
            committed is not None
            and (decode_png(committed) == decode_png(data) if name.endswith(".png") else committed == data)
        )
        print(("ok   " if same else "FAIL ") + name)
        failed |= not same
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
