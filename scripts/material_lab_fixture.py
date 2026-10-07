"""Deterministic material-lab drafts and procedural test content.

This module never writes authored scenes or imports assets. The coordinator must
import returned files and publish make_scene() through guarded Project operations.
The tiny procedural textures are diagnostic fixtures, not generated artwork.
"""
import hashlib
import json
import math
from pathlib import Path
import struct
import zlib


def png(width, height, pixel):
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    raw = b''.join(b'\0' + bytes(channel for x in range(width) for channel in pixel(x, y)) for y in range(height))
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 6, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b'')


def material_glb(images):
    """A weighted quad with explicit tangent, four roles and two sampler policies."""
    blob, views, accessors = bytearray(), [], []
    def append(data):
        while len(blob) % 4:
            blob.append(0)
        index = len(views)
        views.append({'buffer': 0, 'byteOffset': len(blob), 'byteLength': len(data)})
        blob.extend(data)
        return index
    def accessor(data, component, kind, count, **extra):
        index = len(accessors)
        accessors.append({'bufferView': append(data), 'componentType': component, 'type': kind, 'count': count, **extra})
        return index
    positions = [-1., -1., 0., 1., -1., 0., 1., 1., 0., -1., 1., 0.]
    floats = lambda values: struct.pack('<' + 'f' * len(values), *values)
    attributes = {
        'POSITION': accessor(floats(positions), 5126, 'VEC3', 4, min=[-1, -1, 0], max=[1, 1, 0]),
        'NORMAL': accessor(floats([0, 0, 1] * 4), 5126, 'VEC3', 4),
        'TEXCOORD_0': accessor(floats([0, 1, 1, 1, 1, 0, 0, 0]), 5126, 'VEC2', 4),
        'TANGENT': accessor(floats([1, 0, 0, 1] * 4), 5126, 'VEC4', 4),
        'JOINTS_0': accessor(bytes(16), 5121, 'VEC4', 4),
        'WEIGHTS_0': accessor(floats([1, 0, 0, 0] * 4), 5126, 'VEC4', 4),
    }
    indices = accessor(struct.pack('<6H', 0, 1, 2, 0, 2, 3), 5123, 'SCALAR', 6)
    image_descriptors = [{'bufferView': append(images[name]), 'mimeType': 'image/png'} for name in ['color', 'normal', 'mr', 'emissive']]
    document = {
        'asset': {'version': '2.0', 'generator': 'engine material fixture'},
        'scene': 0, 'scenes': [{'nodes': [0, 1]}],
        'nodes': [{'mesh': 0, 'skin': 0}, {'name': 'Material test joint'}],
        'skins': [{'joints': [1]}],
        'meshes': [{'primitives': [{'attributes': attributes, 'indices': indices, 'material': 0}]}],
        'materials': [{'pbrMetallicRoughness': {'baseColorTexture': {'index': 0}, 'metallicRoughnessTexture': {'index': 2}, 'metallicFactor': 0.8, 'roughnessFactor': 0.8}, 'normalTexture': {'index': 1, 'scale': 0.7}, 'emissiveTexture': {'index': 3}, 'emissiveFactor': [0.3, 0.3, 0.3], 'doubleSided': True}],
        'images': image_descriptors,
        'textures': [{'source': i, 'sampler': i % 2} for i in range(4)],
        'samplers': [{'magFilter': 9728, 'minFilter': 9728, 'wrapS': 33071, 'wrapT': 33071}, {'magFilter': 9729, 'minFilter': 9987, 'wrapS': 33648, 'wrapT': 10497}],
        'buffers': [{'byteLength': len(blob)}], 'bufferViews': views, 'accessors': accessors,
    }
    encoded = json.dumps(document, separators=(',', ':')).encode()
    encoded += b' ' * (-len(encoded) % 4)
    blob.extend(b'\0' * (-len(blob) % 4))
    return b'glTF' + struct.pack('<II', 2, 28 + len(encoded) + len(blob)) + struct.pack('<I', len(encoded)) + b'JSON' + encoded + struct.pack('<I', len(blob)) + b'BIN\0' + blob


def generate_content(directory):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    check = lambda x, y: ((x // 8) + (y // 8)) % 2
    images = {
        'color': png(64, 64, lambda x, y: (235, 180, 45, 255) if check(x, y) else (30, 110, 200, 255)),
        'normal': png(64, 64, lambda x, y: (218, 128, 218, 255) if check(x, y) else (128, 218, 218, 255)),
        'mr': png(64, 64, lambda x, y: (255, 40, 240, 255) if x < 32 else (255, 230, 0, 255)),
        'emissive': png(64, 64, lambda x, y: (255, 70, 15, 255) if check(x, y) else (0, 0, 0, 255)),
        'cutout': png(64, 64, lambda x, y: (50, 235, 130, 255 if check(x, y) else 0)),
    }
    contents = {name + '.png': data for name, data in images.items()}
    contents['weighted-material.glb'] = material_glb(images)
    paths = {}
    for name, data in contents.items():
        path = directory / name
        path.write_bytes(data)
        paths[name.split('.')[0]] = path
    return paths


def identifier(number):
    return f'73000000-0000-4000-8000-{number:012d}'


def make_scene(asset_ids):
    entities = {}
    def entity(number, label, components):
        entities[identifier(number)] = {'label': label, 'parent': None, 'components': components}
    def transform(position, scale=(1, 1, 1), rotation=(0, 0, 0, 1)):
        return {'translation': list(position), 'rotation': list(rotation), 'scale': list(scale)}
    def shape(number, label, position, scale, color, kind='sphere', **material):
        entity(number, label, {'engine.transform3d@1': transform(position, scale), 'engine.shape@1': {'kind': kind, 'color': color}, 'engine.material@1': {'color': color, 'roughness': 0.5, 'metallic': 0., **material}})
    shape(2, 'Neutral plinth', [0, -0.25, 0], [19, 0.5, 12], [0.24, 0.27, 0.32], 'box')
    shape(10, 'Color map', [-6, 1.3, 0], [2.2]*3, [1]*3, color_texture=asset_ids['color'])
    shape(11, 'Normal map', [-2, 1.3, 0], [2.2]*3, [0.7,0.7,0.7], normal_texture=asset_ids['normal'], normal_scale=1.4)
    shape(12, 'Metallic roughness G B', [2, 1.3, 0], [2.2]*3, [0.8,0.6,0.25], metallic=1., roughness=1., metallic_roughness_texture=asset_ids['mr'])
    shape(13, 'Emissive map', [6, 1.3, 0], [2.2]*3, [0.05]*3, emissive=[3,1,0.5], emissive_texture=asset_ids['emissive'])
    shape(20, 'Alpha mask and directional shadow', [-4, 1.8, 3], [3,3,0.15], [1]*3, 'box', color_texture=asset_ids['cutout'], alpha_mode='mask', double_sided=True)
    shape(21, 'Transparent amber near', [1,1.8,3.5], [3,3,0.1], [1,0.35,0.03], 'box', alpha_mode='blend', opacity=0.45)
    shape(22, 'Transparent cyan far', [1.5,1.8,2.8], [3,3,0.1], [0.03,0.65,1], 'box', alpha_mode='blend', opacity=0.45)
    entity(30, 'Weighted GLB, four embedded maps', {'engine.transform3d@1': transform([6,1.8,3]), 'engine.mesh@1': {'asset':asset_ids['weighted-material'], 'node_index':0}, 'engine.skin@1': {'skin_index':0,'joints':[identifier(31)]}})
    entity(31, 'Weighted map joint', {'engine.transform3d@1': transform([6,1.8,3])})
    entity(40, 'Warm point', {'engine.transform3d@1': transform([-4,4,2]), 'engine.light@1': {'kind':'point','color':[1,0.3,0.08],'intensity':35,'range':9}})
    entity(41, 'Cool spot', {'engine.transform3d@1': transform([4,6,1],rotation=[-math.sqrt(0.5),0,0,math.sqrt(0.5)]), 'engine.light@1': {'kind':'spot','color':[0.1,0.4,1],'intensity':100,'range':12,'inner_cone':0.2,'outer_cone':0.65}})
    entity(50, 'Camera target', {'engine.transform3d@1': transform([0,1,1])})
    entity(51, 'Material gallery camera', {'engine.transform3d@1':transform([0,0,0]),'engine.follow_camera@1':{'target':identifier(50),'distance':23,'yaw':0.1,'pitch':0.55,'offset':[0,0,0],'follow_factor':1,'fov_y':0.85}})
    return {'schema_version':1,'id':identifier(1),'label':'Materials and local lights','entities':entities}


if __name__ == '__main__':
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    paths = generate_content(args.output)
    ids = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in paths.items()}
    (args.output / 'materials-draft.json').write_text(json.dumps(make_scene(ids), indent=2) + '\n')
    print(json.dumps({'content': {name: str(path) for name, path in paths.items()}, 'asset_ids': ids}))
