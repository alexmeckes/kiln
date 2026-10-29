#!/usr/bin/env python3
"""Generates the palette fixture the palette cases use (Python 3.9 standard library only).

  make_palette.py            writes the outputs next to this script
  make_palette.py --check    regenerates them in memory and fails if a committed
                             output differs (JSON byte for byte, PNGs pixel for pixel)

Outputs:
  palette48.json  48 sRGB colours as "#rrggbb", sorted by luma. Generic fixture data,
                  not a game palette. Each colour is alone in its cell of the 16^3 and
                  the 32^3 nearest grid, none is a grid point, and 16 have every channel
                  at or below 0x30 (where an 8-bit linear target merges adjacent codes).
  snap16.png      16^3 LUT strip: every grid point maps to the nearest palette colour,
                  so it is the identity on all 48 colours.
  snap32.png      the same for the 32^3 grid.
  identity32.png  the plain identity cube: grid point i maps to round(i * 255 / 31).
  grade16.png     snap16 followed by a grade: palette rank i maps to rank (i + 17) mod 48,
                  a different palette colour for every colour (a stand-in for a
                  day/night grade).

Strip layout (docs/pixel-presentation.md, engine renderer_lut.rs): an N*N by N RGB image,
row 0 at the top; the texel for the sRGB channel indices (r, g, b) is x = b*N + r, y = g.
The generator uses its own seeded LCG and integer arithmetic, so the same Python gives the
same bytes on any machine; PNGs are compared by decoded pixels, not file bytes.
"""
import argparse
import json
import struct
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
SEED = 48
DARK_COUNT = 16
DARK_LIMIT = 0x30
DARK_SPACING = 20  # minimum distance between two of the dark colours
SPACING = 48  # minimum distance between any two colours otherwise
GRADE_SHIFT = 17  # coprime with 48: one 48-cycle, no fixed point


def grid_value(index, size):
    """round(index * 255 / (size - 1)), half up, in integers."""
    return (index * 255 * 2 + (size - 1)) // (2 * (size - 1))


def nearest_index(byte, size):
    """round(byte / 255 * (size - 1)), half up, in integers (the shader's floor(x + 0.5))."""
    return (byte * (size - 1) * 2 + 255) // 510


def cell(colour, size):
    return tuple(nearest_index(v, size) for v in colour)


def grid_point(colour, size):
    return tuple(grid_value(i, size) for i in cell(colour, size))


def distance2(a, b):
    return sum((x - y) ** 2 for x, y in zip(a, b))


class Lcg:
    def __init__(self, seed):
        self.state = seed

    def below(self, n):
        self.state = (self.state * 1103515245 + 12345) & 0x7FFFFFFF
        return (self.state >> 8) % n


def luma(colour):
    return 299 * colour[0] + 587 * colour[1] + 114 * colour[2]


def generate_palette():
    rng = Lcg(SEED)
    palette = []

    def admit(colour, spacing):
        if any(grid_point(colour, size) == tuple(colour) for size in (16, 32)):
            return False
        for size in (16, 32):
            if any(cell(colour, size) == cell(other, size) for other in palette):
                return False
        if any(distance2(colour, other) < spacing * spacing for other in palette):
            return False
        palette.append(tuple(colour))
        return True

    for _ in range(400000):
        if len(palette) == DARK_COUNT:
            break
        admit([rng.below(DARK_LIMIT + 1) for _ in range(3)], DARK_SPACING)
    for _ in range(400000):
        if len(palette) == 48:
            break
        admit([rng.below(256) for _ in range(3)], SPACING)
    if len(palette) != 48:
        raise SystemExit('could not place 48 colours')
    palette.sort(key=lambda c: (luma(c), c))
    return palette


def nearest_palette(point, palette):
    """The palette index nearest to `point`; ties go to the lowest index."""
    return min(range(len(palette)), key=lambda i: (distance2(point, palette[i]), i))


def strip(size, colour_at):
    """Rows of RGB bytes for the N*N by N strip; colour_at(r, g, b) gives the texel."""
    rows = []
    for g in range(size):
        row = bytearray()
        for x in range(size * size):
            b, r = divmod(x, size)
            row.extend(colour_at(r, g, b))
        rows.append(bytes(row))
    return (size * size, size, rows)


def snap_strip(size, palette):
    return strip(
        size,
        lambda r, g, b: palette[
            nearest_palette((grid_value(r, size), grid_value(g, size), grid_value(b, size)), palette)
        ],
    )


def identity_strip(size):
    return strip(size, lambda r, g, b: (grid_value(r, size), grid_value(g, size), grid_value(b, size)))


def grade_strip(size, palette):
    return strip(
        size,
        lambda r, g, b: palette[
            (nearest_palette((grid_value(r, size), grid_value(g, size), grid_value(b, size)), palette) + GRADE_SHIFT)
            % len(palette)
        ],
    )


def chunk(kind, data):
    body = kind + data
    return struct.pack('>I', len(data)) + body + struct.pack('>I', zlib.crc32(body) & 0xFFFFFFFF)


def png_bytes(image):
    width, height, rows = image
    raw = b''.join(b'\x00' + row for row in rows)  # filter type 0 on every scanline
    header = struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)  # 8-bit RGB
    return (
        b'\x89PNG\r\n\x1a\n'
        + chunk(b'IHDR', header)
        + chunk(b'IDAT', zlib.compress(raw, 9))
        + chunk(b'IEND', b'')
    )


def decode_png(data):
    """Pixels of a PNG this script wrote: (width, height, rows)."""
    if data[:8] != b'\x89PNG\r\n\x1a\n':
        raise ValueError('not a PNG')
    at, idat, header = 8, b'', None
    while at < len(data):
        (length,) = struct.unpack('>I', data[at : at + 4])
        kind, body = data[at + 4 : at + 8], data[at + 8 : at + 8 + length]
        if kind == b'IHDR':
            header = struct.unpack('>IIBBBBB', body)
        elif kind == b'IDAT':
            idat += body
        at += 12 + length
    width, height, depth, colour_type, _, _, interlace = header
    if (depth, colour_type, interlace) != (8, 2, 0):
        raise ValueError('expected 8-bit RGB without interlacing')
    raw = zlib.decompress(idat)
    stride = width * 3 + 1
    rows = []
    for y in range(height):
        line = raw[y * stride : (y + 1) * stride]
        if line[0] != 0:
            raise ValueError('expected filter type 0')
        rows.append(line[1:])
    return (width, height, rows)


def lookup(image, size, colour):
    """The nearest-filter reference lookup of the strip."""
    r, g, b = (nearest_index(v, size) for v in colour)
    _, _, rows = image
    at = (b * size + r) * 3
    return tuple(rows[g][at : at + 3])


def outputs():
    palette = generate_palette()
    snap16, snap32 = snap_strip(16, palette), snap_strip(32, palette)
    grade16 = grade_strip(16, palette)
    verify(palette, snap16, snap32, grade16)
    return {
        'palette48.json': (json.dumps(['#%02x%02x%02x' % c for c in palette], indent=2) + '\n').encode(),
        'snap16.png': png_bytes(snap16),
        'snap32.png': png_bytes(snap32),
        'identity32.png': png_bytes(identity_strip(32)),
        'grade16.png': png_bytes(grade16),
    }


def verify(palette, snap16, snap32, grade16):
    """The properties the cases rely on; a violation stops the generator."""
    assert len(set(palette)) == 48
    assert sum(all(v <= DARK_LIMIT for v in c) for c in palette) >= DARK_COUNT
    for size in (16, 32):
        assert len({cell(c, size) for c in palette}) == 48, f'cells collide at {size}'
        assert all(grid_point(c, size) != c for c in palette), f'a colour is a grid point at {size}'
    for c in palette:
        assert lookup(snap16, 16, c) == c, f'snap16 moves {c}'
        assert lookup(snap32, 32, c) == c, f'snap32 moves {c}'
        graded = lookup(grade16, 16, c)
        assert graded in palette and graded != c, f'grade16 maps {c} to {graded}'
    # A plain nearest identity LUT would move every colour.
    assert all(grid_point(c, 16) != c for c in palette)


def check():
    failures = 0
    for name, expected in outputs().items():
        path = HERE / name
        if not path.is_file():
            print(f'FAIL {name}: missing')
            failures += 1
            continue
        committed = path.read_bytes()
        same = (
            committed == expected
            if name.endswith('.json')
            else decode_png(committed) == decode_png(expected)
        )
        print(('PASS' if same else 'FAIL') + f' {name}')
        failures += 0 if same else 1
    return 1 if failures else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('--check', action='store_true', help='compare with the committed outputs')
    options = parser.parse_args()
    if options.check:
        return check()
    for name, data in outputs().items():
        (HERE / name).write_bytes(data)
        print(f'wrote {name} ({len(data)} bytes)')
    return 0


if __name__ == '__main__':
    sys.exit(main())
