#!/usr/bin/env python3
"""Create deterministic, original texture fixtures. No external art or image libraries required."""
import hashlib
import json
from pathlib import Path
import struct
import zlib


def chunk(kind, payload):
    return struct.pack('>I', len(payload)) + kind + payload + struct.pack('>I', zlib.crc32(kind + payload))


def checker_png():
    size = 64
    rows = bytearray()
    for y in range(size):
        rows.append(0)
        for x in range(size):
            color = (228, 211, 165) if (x // 8 + y // 8) % 2 == 0 else (34, 49, 73)
            if 26 <= x <= 37 and 16 <= y <= 48 or 8 <= y <= 24 and abs(x - 32) <= y - 8:
                color = (244, 106, 51)
            rows.extend((*color, 255))
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b'')


def textured_glb(png):
    normals = [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)]
    faces = [
        [(-1,1,-1),(-1,1,1),(1,1,1),(1,1,-1)],
        [(-1,-1,1),(-1,-1,-1),(1,-1,-1),(1,-1,1)],
        [(1,-1,-1),(1,1,-1),(1,1,1),(1,-1,1)],
        [(-1,-1,1),(-1,1,1),(-1,1,-1),(-1,-1,-1)],
        [(1,-1,1),(1,1,1),(-1,1,1),(-1,-1,1)],
        [(-1,-1,-1),(-1,1,-1),(1,1,-1),(1,-1,-1)],
    ]
    blob = bytearray()
    views = []
    def add(data):
        while len(blob) % 4: blob.append(0)
        views.append({'buffer': 0, 'byteOffset': len(blob), 'byteLength': len(data)})
        blob.extend(data)
        return len(views) - 1
    positions = add(b''.join(struct.pack('<3f', *p) for face in faces for p in face))
    normal_view = add(b''.join(struct.pack('<3f', *n) for n in normals for _ in range(4)))
    uv = add(b''.join(struct.pack('<2f', *p) for _ in faces for p in [(0,0),(0,2),(2,2),(2,0)]))
    indices = add(b''.join(struct.pack('<H', 4*f+i) for f in range(6) for i in [0,1,2,0,2,3]))
    image_view = add(png)
    accessors = [
        {'bufferView':positions,'componentType':5126,'count':24,'type':'VEC3','min':[-1,-1,-1],'max':[1,1,1]},
        {'bufferView':normal_view,'componentType':5126,'count':24,'type':'VEC3'},
        {'bufferView':uv,'componentType':5126,'count':24,'type':'VEC2'},
        {'bufferView':indices,'componentType':5123,'count':36,'type':'SCALAR'},
    ]
    document = {
        'asset':{'version':'2.0','generator':'Engine Studio deterministic texture regression fixture'},
        'scene':0,'scenes':[{'nodes':[0]}],
        'nodes':[{'name':'Textured pair','children':[1,2]}, {'mesh':0,'translation':[-1.6,1,0]}, {'mesh':1,'translation':[1.6,1,0],'rotation':[0,0.38268343,0,0.92387953]}],
        'meshes':[{'primitives':[{'attributes':{'POSITION':0,'NORMAL':1,'TEXCOORD_0':2},'indices':3,'material':i}]} for i in range(2)],
        'materials':[{'pbrMetallicRoughness':{'baseColorFactor':factor,'baseColorTexture':{'index':i},'metallicFactor':0,'roughnessFactor':0.7}} for i,factor in enumerate([[1,1,1,1],[0.4,1,0.8,1]])],
        'samplers':[{'wrapS':10497,'wrapT':10497,'minFilter':9987,'magFilter':9729},{'wrapS':33071,'wrapT':33648,'minFilter':9728,'magFilter':9728}],
        'images':[{'bufferView':image_view,'mimeType':'image/png'}],
        'textures':[{'source':0,'sampler':0},{'source':0,'sampler':1}],
        'accessors':accessors,'bufferViews':views,'buffers':[{'byteLength':len(blob)}],
    }
    text = json.dumps(document, separators=(',', ':')).encode()
    text += b' ' * (-len(text) % 4)
    blob += b'\0' * (-len(blob) % 4)
    return b'glTF' + struct.pack('<II',2,28+len(text)+len(blob)) + struct.pack('<I',len(text)) + b'JSON' + text + struct.pack('<I',len(blob)) + b'BIN\0' + blob


if __name__ == '__main__':
    folder = Path(__file__).resolve().parents[1] / 'assets'
    folder.mkdir(exist_ok=True)
    png = checker_png()
    for extension, data in [('png', png), ('glb', textured_glb(png))]:
        digest = hashlib.sha256(data).hexdigest()
        destination = folder / f'{digest}.{extension}'
        destination.write_bytes(data)
        print(json.dumps({'asset_id':digest,'path':str(destination),'bytes':len(data),'kind':extension}))
