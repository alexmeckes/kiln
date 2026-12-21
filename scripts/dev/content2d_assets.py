"""Original procedural pixel art and named clips for the 2D content examples.

This produces a new code-native atlas, not a modified third-party image. Import
the PNG through engine_asset_import; scene publication belongs to the author tool.
"""
import struct
import zlib

CELL, COLUMNS, ROWS = 32, 8, 6


def uv(index):
    x, y = index % COLUMNS, index // COLUMNS
    return [x / COLUMNS, y / ROWS, (x + 1) / COLUMNS, (y + 1) / ROWS]


def animation(base, hero=False):
    names = ["idle_a", "idle_b", "walk_a", "walk_b", "attack_a", "attack_b"]
    if hero:
        names = ["idle_a", "idle_b", "walk_a", "walk_b", "walk_c", "walk_d", "jump", "cheer"]
    frames = {name: dict(uv_rect=uv(base + n), pivot=[.5, .5]) for n, name in enumerate(names)}

    def clip(names, ticks, looped=True, marker=None):
        return dict(looped=looped, frames=[dict(frame=name, duration_ticks=ticks,
                    **({"marker": marker} if marker and i == 0 else {})) for i, name in enumerate(names)])

    clips = dict(idle=clip(["idle_a", "idle_b"], 24),
                 walk=clip(["walk_a", "walk_b", "walk_c", "walk_d"] if hero else ["walk_a", "walk_b"],
                           5 if hero else 2, marker="footstep"))
    if hero:
        clips.update(jump=clip(["jump"], 1), cheer=clip(["cheer", "idle_b"], 10))
    else:
        clips["attack"] = clip(["attack_a", "attack_b", "idle_a"], 4, False, "strike")
    return dict(frames=frames, clips=clips, initial_clip="idle", autoplay=True)


def atlas_png():
    width, height = CELL * COLUMNS, CELL * ROWS
    image = [[(0, 0, 0, 0)] * width for _ in range(height)]

    def rectangle(frame, x, y, w, h, color):
        ox, oy = (frame % COLUMNS) * CELL, (frame // COLUMNS) * CELL
        for yy in range(max(0, y), min(CELL, y + h)):
            for xx in range(max(0, x), min(CELL, x + w)):
                image[oy + yy][ox + xx] = color

    def r(frame, x, y, w, h, rgb, a=255):
        rectangle(frame, x, y, w, h, (*rgb, a))

    # Ground, masonry, platform, decorative panel, hazard, pickup, exit, lamp.
    for frame in (0, 1, 2, 3):
        r(frame, 0, 0, 32, 32, (25, 43, 59))
        for row in range(4):
            for column in range(2):
                r(frame, column * 16 + (8 if row % 2 else 0), row * 8 + 1,
                  15, 6, (41 + frame * 5, 68 + frame * 4, 85 + frame * 3))
        if frame in (0, 2):
            r(frame, 0, 0, 32, 5, (39, 191, 157))
            r(frame, 0, 0, 32, 2, (137, 246, 203))
            r(frame, 3, 5, 4, 4, (31, 119, 110))
        if frame == 3:
            r(frame, 6, 7, 20, 18, (17, 33, 51))
            r(frame, 9, 10, 14, 2, (70, 122, 137))
    for x in (1, 11, 21):
        for y in range(15):
            r(4, x + 5 - y // 3, 14 + y, 1 + 2 * (y // 3), 1, (248, 102, 94))
        r(4, x + 4, 19, 2, 8, (255, 209, 167))
    for y in range(4, 28):
        span = min(y - 3, 28 - y, 9)
        r(5, 16 - span, y, span * 2, 1, (253, 191, 65))
    r(5, 14, 8, 4, 16, (255, 243, 172))
    r(6, 4, 2, 24, 30, (57, 196, 200))
    r(6, 7, 5, 18, 27, (14, 35, 62))
    r(6, 9, 8, 14, 2, (182, 255, 226))
    r(6, 21, 17, 3, 4, (255, 206, 105))
    r(7, 13, 3, 6, 26, (40, 73, 92))
    r(7, 8, 5, 16, 8, (255, 219, 124))

    # A compact courier and four distinct Lumen unit palettes. The silhouette
    # changes across frames; clips are not repeated static rectangles.
    palettes = [(244, 195, 84), (74, 215, 235), (139, 235, 156),
                (251, 112, 104), (246, 167, 88)]
    for actor, color in enumerate(palettes):
        base, count = (8, 8) if actor == 0 else (16 + (actor - 1) * 8, 6)
        for phase in range(count):
            frame = base + phase
            bob = 1 if phase in (1, 3, 5) else 0
            stride = (-2 if phase in (2, 4) else 2) if phase >= 2 else 0
            r(frame, 6, 29, 22, 2, (5, 14, 26), 90)
            r(frame, 10, 23 + bob, 5, 6 - bob, (43, 65, 83))
            r(frame, 18, 23 - bob, 5, 6, (43, 65, 83))
            r(frame, 8 + stride, 28, 7, 2, (155, 215, 215))
            r(frame, 18 - stride, 28, 7, 2, (155, 215, 215))
            r(frame, 8, 12 + bob, 16, 13, (10, 24, 40))
            r(frame, 10, 12 + bob, 12, 11, color)
            r(frame, 9, 3 + bob, 15, 12, (10, 24, 40))
            r(frame, 11, 5 + bob, 12, 8, color)
            r(frame, 16, 7 + bob, 7, 3, (229, 255, 244))
            r(frame, 6, 14 + bob, 4, 9, color)
            r(frame, 23, 15 - bob, 5, 5, color)
            if actor and phase in (4, 5):
                r(frame, 24, 11, 8, 4, (231, 247, 223))
                r(frame, 29, 8, 3, 10, (255, 219, 115), 255 if phase == 4 else 140)
            if actor == 0 and phase == 6:
                r(frame, 6, 8, 4, 10, color)
                r(frame, 24, 6, 4, 10, color)
            if actor == 0 and phase == 7:
                r(frame, 6, 3, 4, 16, color)
                r(frame, 24, 3, 4, 16, color)

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + bytes(c for pixel in row for c in pixel) for row in image)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))
