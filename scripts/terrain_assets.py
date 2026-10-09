"""Original procedural terrain atlas for the Engine Lab.

Artwork is authored here; the engine resolver owns mask selection. Atlas order is
explicit in the returned rules, so no engine code knows this asset's layout.
"""
import struct
import zlib

CELL, COLUMNS, ROWS = 32, 16, 8


def blob_masks():
    return [mask for mask in range(256) if all(
        not mask & diagonal or mask & sides == sides
        for diagonal, sides in [(16, 3), (32, 6), (64, 12), (128, 9)]
    )]


def definitions():
    masks = blob_masks()
    return {
        "earth": dict(frame=0, solid=True, tags=["ground"], terrain=dict(
            group="earth", mode="blob", frames={str(mask): i for i, mask in enumerate(masks)})),
        "moss": dict(frame=47, solid=True, tags=["ground", "moss"], terrain=dict(
            group="earth", mode="blob", frames={str(mask): i + 47 for i, mask in enumerate(masks)})),
        "conduit": dict(frame=94, solid=False, tags=["decoration"], terrain=dict(
            group="conduit", mode="cardinal", frames={str(mask): mask + 94 for mask in range(16)})),
        "stone": dict(frame=110, solid=True, tags=["manual"]),
        "lamp": dict(frame=111, solid=False, tags=["manual", "decoration"]),
    }


def atlas_png():
    width, height = CELL * COLUMNS, CELL * ROWS
    pixels = bytearray(width * height * 4)

    def rectangle(frame, x, y, w, h, color):
        ox, oy = (frame % COLUMNS) * CELL, (frame // COLUMNS) * CELL
        for yy in range(max(0, y), min(CELL, y + h)):
            for xx in range(max(0, x), min(CELL, x + w)):
                offset = ((oy + yy) * width + ox + xx) * 4
                pixels[offset:offset + 4] = bytes((*color, 255))

    for variant in range(2):
        fill = (31, 58, 68) if variant == 0 else (38, 67, 62)
        edge = (64, 213, 169) if variant == 0 else (171, 217, 99)
        light = (166, 248, 214) if variant == 0 else (225, 245, 167)
        for index, mask in enumerate(blob_masks()):
            frame = variant * 47 + index
            rectangle(frame, 0, 0, 32, 32, fill)
            # Restrained repeated grain keeps joins legible without requiring
            # random variants or giving procedural authoring a hidden seed.
            for x, y in [(5, 10), (22, 20), (12, 28)]:
                rectangle(frame, x, y, 4, 2, tuple(v + 9 for v in fill))
            for bit, rect in [(1, (0, 0, 32, 3)), (2, (29, 0, 3, 32)),
                              (4, (0, 29, 32, 3)), (8, (0, 0, 3, 32))]:
                if not mask & bit:
                    rectangle(frame, *rect, edge)
            if not mask & 1:
                rectangle(frame, 0, 0, 32, 1, light)
            for diagonal, sides, x, y in [(16, 3, 27, 0), (32, 6, 27, 27),
                                           (64, 12, 0, 27), (128, 9, 0, 0)]:
                if mask & sides == sides and not mask & diagonal:
                    rectangle(frame, x, y, 5, 5, edge)
                    rectangle(frame, x + 1, y + 1, 3, 3, light)
    for mask in range(16):
        frame = 94 + mask
        for bit, rect in [(1, (12, 0, 8, 16)), (2, (16, 12, 16, 8)),
                          (4, (12, 16, 8, 16)), (8, (0, 12, 16, 8))]:
            if mask & bit:
                rectangle(frame, *rect, (143, 105, 62))
        rectangle(frame, 10, 10, 12, 12, (225, 172, 92))
        rectangle(frame, 13, 13, 6, 6, (255, 223, 151))
    rectangle(110, 0, 0, 32, 32, (65, 77, 105))
    rectangle(110, 2, 2, 28, 28, (85, 100, 129))
    rectangle(110, 5, 5, 22, 2, (138, 162, 190))
    rectangle(111, 13, 3, 6, 29, (67, 101, 112))
    rectangle(111, 7, 4, 18, 9, (255, 216, 118))
    rectangle(111, 9, 5, 14, 3, (255, 247, 204))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + pixels[y * width * 4:(y + 1) * width * 4] for y in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))
