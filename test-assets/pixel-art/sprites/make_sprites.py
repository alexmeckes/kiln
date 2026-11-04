#!/usr/bin/env python3
"""Writes sprites.png, the 64x64 RGBA atlas of the PX-11 pixel-sprite cases.

Frames (x, y, width, height), top-left origin:
  A  (0, 0, 16, 24)    every texel distinct: R = 10 + 15 x, G = 10 + 9 y, B = 128
  B  (16, 0, 15, 23)   the same ramps with B = 200 (odd size)
  C  (32, 0, 16, 24)   a one-texel transparent border around distinct opaque texels, B = 40
  D  (0, 32, 16, 24)   solid #ff00ff, all opaque (the occlusion and picking frame)
Everything else is transparent black. The case decodes this file for its expected
texels, so edit the layout here and in cases/pixel_sprites.rs together.

    python3 test-assets/pixel-art/sprites/make_sprites.py
"""
import os
import struct
import zlib

SIZE = 64


def texel(x, y):
    if x < 16 and y < 24:
        return (10 + 15 * x, 10 + 9 * y, 128, 255)
    if 16 <= x < 31 and y < 23:
        return (10 + 15 * (x - 16), 10 + 9 * y, 200, 255)
    if 32 <= x < 48 and y < 24:
        fx, fy = x - 32, y
        if fx in (0, 15) or fy in (0, 23):
            return (0, 0, 0, 0)
        return (10 + 15 * fx, 10 + 9 * fy, 40, 255)
    if x < 16 and 32 <= y < 56:
        return (255, 0, 255, 255)
    return (0, 0, 0, 0)


def chunk(kind, data):
    body = kind + data
    return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))


rows = b"".join(
    b"\x00" + bytes(c for x in range(SIZE) for c in texel(x, y)) for y in range(SIZE)
)
png = (
    b"\x89PNG\r\n\x1a\n"
    + chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0))
    + chunk(b"IDAT", zlib.compress(rows, 9))
    + chunk(b"IEND", b"")
)
out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "sprites.png")
with open(out, "wb") as f:
    f.write(png)
print(out, len(png))
