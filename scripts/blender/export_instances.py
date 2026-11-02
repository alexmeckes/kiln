"""Export evaluated Blender instances to the engine's bounded EINS v1 format.

Blender: blender scene.blend --background --python scripts/blender/export_instances.py -- --output pile.instances
An optional --object NAME limits the source instancer. Locations are Blender world
coordinates converted to engine Y-up (x,z,-y); output records sort by reveal_key.
Custom properties palette_row/reveal_key are unsigned 16-bit integers.
"""
import argparse
import math
import pathlib
import struct
import sys


def encode(records):
    if not 1 <= len(records) <= 65536:
        raise ValueError("EINS requires 1..65536 records")
    positions = [record[0] for record in records]
    lo = [min(p[i] for p in positions) for i in range(3)]
    hi = [max(p[i] for p in positions) for i in range(3)]
    result = bytearray(struct.pack("<4sIII6f", b"EINS", 1, len(records), 0, *lo, *hi))
    for position, rotation, scale, palette, reveal in records:
        if not all(math.isfinite(v) for v in (*position, *rotation, scale)):
            raise ValueError("Non-finite transform")
        if any(abs(v) > 10000 for v in position) or not 0 < scale <= 1000:
            raise ValueError("Transform outside EINS bounds")
        if abs(math.sqrt(sum(v*v for v in rotation))-1) > 1e-4:
            raise ValueError("Rotation must be normalized")
        if not 0 <= palette <= 65535 or not 0 <= reveal <= 65535:
            raise ValueError("palette_row/reveal_key outside u16")
        packed = struct.pack("<8fHHI", *position, *rotation, scale, palette, reveal, 0)
        rounded = struct.unpack("<8fHHI", packed)
        if rounded[7] <= 0 or abs(math.sqrt(sum(v*v for v in rounded[3:7]))-1) > 1e-4:
            raise ValueError("Transform loses validity when narrowed to EINS f32")
        result.extend(packed)
    return result


def main():
    import bpy
    from mathutils import Matrix
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--output", required=True, type=pathlib.Path)
    args.add_argument("--object")
    options = args.parse_args(sys.argv[sys.argv.index("--")+1:] if "--" in sys.argv else [])
    if options.output.exists():
        raise ValueError("Output already exists")
    conversion = Matrix(((1,0,0,0),(0,0,1,0),(0,-1,0,0),(0,0,0,1)))
    records = []
    for instance in bpy.context.evaluated_depsgraph_get().object_instances:
        if not instance.is_instance:
            continue
        if options.object and (instance.parent is None or instance.parent.original.name != options.object):
            continue
        matrix = conversion @ instance.matrix_world @ conversion.inverted()
        translation, rotation, scale = matrix.decompose()
        if min(scale) <= 0 or max(scale)-min(scale) > 1e-5:
            raise ValueError("Instances require positive uniform scale")
        recomposed = Matrix.LocRotScale(translation, rotation, scale)
        if max(abs(matrix[r][c]-recomposed[r][c]) for r in range(4) for c in range(4)) > 1e-4:
            raise ValueError("Sheared instances are unsupported")
        source = instance.object.original
        records.append((tuple(translation), (rotation.x, rotation.y, rotation.z, rotation.w), scale.x,
                        int(source.get("palette_row", 0)), int(source.get("reveal_key", len(records)))))
    records.sort(key=lambda r: r[4])
    options.output.write_bytes(encode(records))
    print(f"Exported {len(records)} EINS instances to {options.output}")


if __name__ == "__main__":
    main()
