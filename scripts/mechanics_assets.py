"""Original four-cell diagnostic artwork; geometry has a matching visible edge."""
import struct
import zlib


def atlas_png():
    cell, width, height = 32, 128, 32
    pixels = bytearray(width * height * 4)
    for frame in range(4):
        for y in range(cell):
            for x in range(cell):
                if frame == 1 and x + y < cell - 1:
                    continue
                if frame == 2 and y < x:
                    continue
                edge = y < 3 or (frame == 1 and x + y < cell + 2) or (frame == 2 and y - x < 3)
                fill = (41, 64, 83, 255)
                if frame == 3:
                    fill = (83, 65, 134, 130) if y >= 3 else (191, 155, 255, 255)
                elif edge:
                    fill = (102, 218, 198, 255)
                offset = (y * width + frame * cell + x) * 4
                pixels[offset:offset + 4] = bytes(fill)

    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))

    rows = b''.join(b'\0' + pixels[y * width * 4:(y + 1) * width * 4] for y in range(height))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b''))


def definitions():
    return {
        'ground': {'frame': 0, 'solid': True},
        'slope_right': {'frame': 1, 'solid': True, 'collision': {
            'kind': 'polygon', 'vertices': [[0, -1], [1, -1], [1, 0]]}},
        'slope_left': {'frame': 2, 'solid': True, 'collision': {
            'kind': 'polygon', 'vertices': [[0, -1], [1, -1], [0, 0]]}},
        'ledge': {'frame': 3, 'solid': True, 'collision': {'kind': 'one_way_top'}},
    }
