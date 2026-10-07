"""Original, deterministic GLB fixtures for explicit retargeting and two-bone IK.

Both models use +Y up and face +Z. The torso is an ordinary unskinned mesh;
the connected arm, joint cuffs and hand use a three-joint skin. Mesh positions
are authored in bind-pose rig coordinates, with genuine inverse bind matrices.
The target has longer segments and different local rest rotations. No textures,
external files, scene writes or asset imports are performed by this module.

Node identities are deliberately identical between files, but source/target
indices must still be mapped explicitly. Character preparation names the joints
``node_1``, ``node_2`` and ``node_3``; these are not skin palette indices.
"""

import argparse
import hashlib
import json
import math
from pathlib import Path
import struct


BODY_NODE = 0
ROOT_JOINT = 1
MIDDLE_JOINT = 2
TIP_JOINT = 3
ARM_MESH_NODE = 4
SKIN_JOINTS = (ROOT_JOINT, MIDDLE_JOINT, TIP_JOINT)
REACH_CLIP = "reach"
REACH_SECONDS = 2.0
SOURCE_LENGTHS = (0.90, 0.70)
TARGET_LENGTHS = (1.08, 0.86)
SOURCE_REST_DEGREES = (0.0, 0.0, 0.0)
TARGET_REST_DEGREES = (15.0, -12.0, 8.0)
SHOULDER_POSITION = (0.0, 1.52, 0.0)


def rotation_z(degrees):
    half_angle = math.radians(degrees) / 2
    return [0.0, 0.0, math.sin(half_angle), math.cos(half_angle)]


def rotate_z(vector, degrees):
    angle = math.radians(degrees)
    sine, cosine = math.sin(angle), math.cos(angle)
    x, y, z = vector
    return (cosine * x - sine * y, sine * x + cosine * y, z)


def transform_point(point, frame):
    position, degrees = frame
    return tuple(a + b for a, b in zip(rotate_z(point, degrees), position))


def rest_frames(lengths, angles):
    """Exact construction order shared by mesh authoring and inverse binds."""
    shoulder = (SHOULDER_POSITION, angles[0])
    elbow = (transform_point((lengths[0], 0, 0), shoulder), sum(angles[:2]))
    wrist = (transform_point((lengths[1], 0, 0), elbow), sum(angles))
    return shoulder, elbow, wrist


def inverse_bind(frame):
    """Column-major inverse of this fixture's unit-scale rigid transform."""
    (x, y, z), degrees = frame
    angle = math.radians(degrees)
    sine, cosine = math.sin(angle), math.cos(angle)
    return [
        cosine, -sine, 0, 0,
        sine, cosine, 0, 0,
        0, 0, 1, 0,
        -cosine * x - sine * y, sine * x - cosine * y, -z, 1,
    ]


class Geometry:
    """Flat-shaded indexed faces, optionally carrying four skin influences."""

    def __init__(self, skinned=False):
        self.skinned = skinned
        self.positions = []
        self.normals = []
        self.weights = []
        self.indices = []

    def face(self, points, normal, frame, weights=None):
        start = len(self.positions)
        self.positions.extend(transform_point(point, frame) for point in points)
        self.normals.extend([rotate_z(normal, frame[1])] * len(points))
        if self.skinned:
            assert weights is not None and len(weights) == len(points)
            self.weights.extend(weights)
        for index in range(1, len(points) - 1):
            self.indices.extend((start, start + index, start + index + 1))

    def box(self, center, size, frame=((0, 0, 0), 0), weights=None):
        """Use opposite faces' outward winding, including visible +Z fronts."""
        for axis in range(3):
            u, v = (axis + 1) % 3, (axis + 2) % 3
            for side in (-1, 1):
                corners = [(-1, -1), (1, -1), (1, 1), (-1, 1)]
                if side < 0:
                    corners.reverse()
                points = []
                for first, second in corners:
                    point = list(center)
                    point[axis] += side * size[axis] / 2
                    point[u] += first * size[u] / 2
                    point[v] += second * size[v] / 2
                    points.append(point)
                normal = [0, 0, 0]
                normal[axis] = side
                values = [weights(point) for point in points] if weights else None
                self.face(points, normal, frame, values)

    def cuff(self, frame, radius, depth, weights):
        """An octagonal joint cover overlaps adjoining segment endpoints."""
        ring = [
            (radius * math.cos(i * math.tau / 8), radius * math.sin(i * math.tau / 8))
            for i in range(8)
        ]
        for side in (-1, 1):
            points = [(x, y, side * depth / 2) for x, y in ring]
            if side < 0:
                points.reverse()
            self.face(points, (0, 0, side), frame, [weights] * len(points))
        for index, (x, y) in enumerate(ring):
            next_x, next_y = ring[(index + 1) % len(ring)]
            normal_x, normal_y = x + next_x, y + next_y
            norm = math.hypot(normal_x, normal_y)
            points = [
                (x, y, -depth / 2),
                (next_x, next_y, -depth / 2),
                (next_x, next_y, depth / 2),
                (x, y, depth / 2),
            ]
            self.face(points, (normal_x / norm, normal_y / norm, 0), frame, [weights] * 4)


class Glb:
    def __init__(self):
        self.binary = bytearray()
        self.views = []
        self.accessors = []

    def accessor(self, values, kind, component_type=5126, bounds=False):
        width = {"SCALAR": 1, "VEC3": 3, "VEC4": 4, "MAT4": 16}[kind]
        flat = values if width == 1 else [value for row in values for value in row]
        component_format = {5126: "f", 5123: "H", 5121: "B"}[component_type]
        data = struct.pack("<" + component_format * len(flat), *flat)
        self.binary.extend(b"\0" * (-len(self.binary) % 4))
        view = len(self.views)
        self.views.append({"buffer": 0, "byteOffset": len(self.binary), "byteLength": len(data)})
        self.binary.extend(data)
        descriptor = {"bufferView": view, "componentType": component_type, "type": kind, "count": len(values)}
        if bounds:
            rows = [[value] for value in values] if width == 1 else values
            descriptor["min"] = [min(row[axis] for row in rows) for axis in range(width)]
            descriptor["max"] = [max(row[axis] for row in rows) for axis in range(width)]
        index = len(self.accessors)
        self.accessors.append(descriptor)
        return index

    def primitive(self, geometry, material):
        attributes = {
            "POSITION": self.accessor(geometry.positions, "VEC3", bounds=True),
            "NORMAL": self.accessor(geometry.normals, "VEC3"),
        }
        if geometry.skinned:
            # Values index the three-entry skin palette, never source nodes.
            attributes["JOINTS_0"] = self.accessor([(0, 1, 2, 0)] * len(geometry.positions), "VEC4", 5121)
            attributes["WEIGHTS_0"] = self.accessor(geometry.weights, "VEC4")
        return {
            "attributes": attributes,
            "indices": self.accessor(geometry.indices, "SCALAR", 5123),
            "material": material,
        }

    def encode(self, document):
        document.update({
            "buffers": [{"byteLength": len(self.binary)}],
            "bufferViews": self.views,
            "accessors": self.accessors,
        })
        encoded = json.dumps(document, separators=(",", ":"), allow_nan=False).encode()
        encoded += b" " * (-len(encoded) % 4)
        self.binary.extend(b"\0" * (-len(self.binary) % 4))
        return (
            b"glTF" + struct.pack("<II", 2, 28 + len(encoded) + len(self.binary))
            + struct.pack("<I", len(encoded)) + b"JSON" + encoded
            + struct.pack("<I", len(self.binary)) + b"BIN\0" + self.binary
        )


def material(name, color, metallic=0.0, roughness=0.55):
    return {
        "name": name,
        "pbrMetallicRoughness": {
            "baseColorFactor": [*color, 1.0],
            "metallicFactor": metallic,
            "roughnessFactor": roughness,
        },
    }


def make_character(target=False):
    lengths = TARGET_LENGTHS if target else SOURCE_LENGTHS
    angles = TARGET_REST_DEGREES if target else SOURCE_REST_DEGREES
    frames = rest_frames(lengths, angles)
    glb = Glb()

    body, trim = Geometry(), Geometry()
    body.box((-0.39, 1.03, 0), (0.64, 1.18, 0.46))
    body.box((-0.39, 1.94, 0), (0.49, 0.48, 0.43))
    body.box((-0.55, 0.26, 0), (0.23, 0.50, 0.40))
    body.box((-0.23, 0.26, 0), (0.23, 0.50, 0.40))
    trim.box((-0.39, 1.65, 0), (0.25, 0.26, 0.29))
    trim.box((-0.39, 1.98, 0.225), (0.35, 0.10, 0.04))
    trim.box((-0.39, 1.04, 0.24), (0.39, 0.57, 0.035))

    segments, cuffs, hand = Geometry(True), Geometry(True), Geometry(True)
    elbow_weights = (0.25, 0.75, 0.0, 0.0)
    wrist_weights = (0.0, 0.25, 0.75, 0.0)

    def upper_weights(point):
        amount = min(1.0, max(0.0, point[0] / lengths[0]))
        return (1.0 - 0.75 * amount, 0.75 * amount, 0.0, 0.0)

    def lower_weights(point):
        amount = min(1.0, max(0.0, point[0] / lengths[1]))
        return (0.25 * (1.0 - amount), 0.75 - 0.50 * amount, 0.75 * amount, 0.0)

    # The two centerline endpoints coincide in bind pose. Blended end weights
    # agree across the elbow seam, and overlapping cuffs conceal hard corners.
    segments.box((lengths[0] / 2, 0, 0), (lengths[0], 0.27, 0.29), frames[0], upper_weights)
    segments.box((lengths[1] / 2, 0, 0), (lengths[1], 0.23, 0.26), frames[1], lower_weights)
    cuffs.cuff(frames[0], 0.20, 0.36, (1.0, 0.0, 0.0, 0.0))
    cuffs.cuff(frames[1], 0.18, 0.34, elbow_weights)
    cuffs.cuff(frames[2], 0.15, 0.30, wrist_weights)
    hand.box((0.16, 0, 0), (0.38, 0.29, 0.29), frames[2], lambda _: (0.0, 0.0, 1.0, 0.0))

    body_primitives = [glb.primitive(body, 0), glb.primitive(trim, 1)]
    arm_primitives = [glb.primitive(segments, 2), glb.primitive(cuffs, 3), glb.primitive(hand, 1)]
    inverse_binds = glb.accessor([inverse_bind(frame) for frame in frames], "MAT4")
    document = {
        "asset": {"version": "2.0", "generator": "Engine Lab original character fixture v1"},
        "scene": 0,
        "scenes": [{"name": "Target rest skeleton" if target else "Source reach skeleton", "nodes": [BODY_NODE]}],
        "nodes": [
            {"name": "Body and skeleton root", "mesh": 0, "children": [ROOT_JOINT, ARM_MESH_NODE]},
            {"name": "Shoulder", "translation": list(SHOULDER_POSITION), "rotation": rotation_z(angles[0]), "children": [MIDDLE_JOINT]},
            {"name": "Elbow", "translation": [lengths[0], 0, 0], "rotation": rotation_z(angles[1]), "children": [TIP_JOINT]},
            {"name": "Wrist", "translation": [lengths[1], 0, 0], "rotation": rotation_z(angles[2])},
            {"name": "Weighted arm and hand", "mesh": 1, "skin": 0},
        ],
        "skins": [{"name": "Three-joint arm", "joints": list(SKIN_JOINTS), "skeleton": ROOT_JOINT, "inverseBindMatrices": inverse_binds}],
        "meshes": [{"name": "Static body", "primitives": body_primitives}, {"name": "Weighted articulated arm", "primitives": arm_primitives}],
        "materials": [
            material("Graphite body", (0.12, 0.18, 0.26)),
            material("Ivory trim and hand", (0.86, 0.90, 0.95)),
            material("Jade target arm" if target else "Amber source arm", (0.06, 0.72, 0.56) if target else (1.0, 0.49, 0.08)),
            material("Joint cuffs", (0.27, 0.34, 0.42), metallic=0.4, roughness=0.35),
        ],
    }
    if not target:
        times = glb.accessor([0.0, 0.5, 1.0, 1.5, REACH_SECONDS], "SCALAR", bounds=True)
        outputs = [
            glb.accessor([rotation_z(angle) for angle in (0, -12, 18, 8, 0)], "VEC4"),
            glb.accessor([rotation_z(angle) for angle in (0, 38, 75, 30, 0)], "VEC4"),
            glb.accessor([(0, 1.52, 0), (0.025, 1.55, 0), (0.06, 1.57, 0), (0.02, 1.54, 0), SHOULDER_POSITION], "VEC3"),
        ]
        document["animations"] = [{
            "name": REACH_CLIP,
            "samplers": [{"input": times, "output": output, "interpolation": "LINEAR"} for output in outputs],
            "channels": [
                {"sampler": 0, "target": {"node": ROOT_JOINT, "path": "rotation"}},
                {"sampler": 1, "target": {"node": MIDDLE_JOINT, "path": "rotation"}},
                {"sampler": 2, "target": {"node": ROOT_JOINT, "path": "translation"}},
            ],
        }]
    return glb.encode(document)


def generate_content(directory):
    """Write only original GLB source files; return source/target Path objects."""
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    paths = {}
    for name, target in (("source", False), ("target", True)):
        path = directory / f"retarget-{name}.glb"
        path.write_bytes(make_character(target))
        paths[name] = path
    return paths


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    paths = generate_content(parser.parse_args().output)
    print(json.dumps({
        "files": {name: {"path": str(path), "sha256": hashlib.sha256(path.read_bytes()).hexdigest()} for name, path in paths.items()},
        "nodes": {"body": BODY_NODE, "root": ROOT_JOINT, "middle": MIDDLE_JOINT, "tip": TIP_JOINT, "arm_mesh": ARM_MESH_NODE},
        "skin_palette_nodes": list(SKIN_JOINTS),
        "source_clip": REACH_CLIP,
        "duration_seconds": REACH_SECONDS,
        "source_lengths": SOURCE_LENGTHS,
        "target_lengths": TARGET_LENGTHS,
        "target_rest_degrees": TARGET_REST_DEGREES,
    }, indent=2))
