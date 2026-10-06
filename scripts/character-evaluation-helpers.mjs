// Coordinator-owned checks. Pure helpers are shared with evaluator negative controls.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';

export const PLAYER = '30000000-0000-4000-8000-000000000001';
export const RIG = '30000000-0000-4000-8000-000000000002';
export const TRANSFORM = 'engine.transform3d@1';
export const MACHINE = 'engine.animation_machine@1';
export const RIG_COMPONENT = 'engine.rig@1';
export const SKIN = 'engine.skin@1';
export const MESH = 'engine.mesh@1';
export const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');
export const clone = (value) => JSON.parse(JSON.stringify(value));

// Same public source-node identity contract as engine_character prepare; display
// names may change without invalidating imported geometry or clip semantics.
export function characterNodeId(index, root = RIG) {
  const integer = Buffer.alloc(8);
  integer.writeBigUInt64LE(BigInt(index));
  const bytes = createHash('sha256')
    .update('engine-character-node-v1\0')
    .update(Buffer.from(root.replaceAll('-', ''), 'hex'))
    .update(integer)
    .digest()
    .subarray(0, 16);
  bytes[6] = (bytes[6] & 0x0f) | 0x80;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = bytes.toString('hex');
  return [
    hex.slice(0, 8),
    hex.slice(8, 12),
    hex.slice(12, 16),
    hex.slice(16, 20),
    hex.slice(20),
  ].join('-');
}

// Exact shared semantic digest, used only to construct a validly checksummed
// foreign-catalog checkpoint. Verify the original digest before making a probe.
export function canonicalHash(value) {
  const hash = createHash('sha256').update('engine-semantic-json-v1\0');
  const length = (n) => {
    const bytes = Buffer.alloc(8);
    bytes.writeBigUInt64BE(BigInt(n));
    hash.update(bytes);
  };
  const encode = (item) => {
    if (item === null) hash.update('z');
    else if (typeof item === 'boolean') hash.update(item ? 't' : 'f');
    else if (typeof item === 'number') {
      assert.ok(Number.isFinite(item));
      const bytes = Buffer.alloc(8);
      bytes.writeDoubleBE(item === 0 ? 0 : item);
      hash.update('n').update(bytes);
    } else if (typeof item === 'string') {
      const bytes = Buffer.from(item);
      hash.update('s');
      length(bytes.length);
      hash.update(bytes);
    } else if (Array.isArray(item)) {
      hash.update('a');
      length(item.length);
      item.forEach(encode);
    } else {
      const keys = Object.keys(item).sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
      hash.update('o');
      length(keys.length);
      for (const key of keys) {
        const bytes = Buffer.from(key);
        length(bytes.length);
        hash.update(bytes);
        encode(item[key]);
      }
    }
  };
  encode(value);
  return hash.digest('hex');
}
export function checkpointDigest(value) {
  return canonicalHash([
    value.format,
    value.engine,
    value.catalog_hash,
    value.scene_revision,
    value.tick,
    value.seed,
    value.scene,
    value.resources,
    value.events,
  ]);
}
export function assertFreshBuild(status) {
  assert.equal(status.status, 'ready');
  assert.equal(status.stale, false);
  assert.equal(status.source_hash, status.current_source_hash);
}

export const stateResource = (state) => state.resources['signal.state@1'];
export const components = (state, id = RIG) => state.scene.entities[id].components;

export function physicsAndMission(scene) {
  const contracts = {};
  const physical = [
    'engine.rigid_body@1',
    'engine.collider@1',
    'engine.trimesh_collider@1',
    'engine.character_controller@1',
    'engine.character_motor@1',
    'signal.drone@1',
    'signal.relay@1',
  ];
  const include = (id) => {
    if (contracts[id]) return;
    const entity = scene.entities[id];
    assert.ok(entity, `Missing physical ancestor ${id}`);
    contracts[id] = { parent: entity.parent ?? null, components: {} };
    for (const name of [TRANSFORM, ...physical]) {
      if (entity.components[name]) contracts[id].components[name] = entity.components[name];
    }
    if (entity.parent) include(entity.parent);
  };
  for (const [id, entity] of Object.entries(scene.entities)) {
    if (physical.some((name) => entity.components[name])) include(id);
  }
  return contracts;
}

export function checkOriginalWorld(scene, baseline) {
  assert.deepEqual(
    physicsAndMission(scene),
    physicsAndMission(baseline),
    'Authored collider, controller, mission entities or physical ancestors changed',
  );
}

export function checkPulseResult(before, after, accepted) {
  assert.equal(after.attacks - before.attacks, accepted ? 1 : 0, 'Wrong pulse admission');
  // Call at a tick where regeneration cannot change the pre-attack energy, or at 100.
  assert.equal(before.stamina - after.stamina, accepted ? 20 : 0, 'Pulse must cost 20 energy');
  if (accepted) {
    assert.equal(after.pulse_cooldown, 45, 'Pulse cooldown changed');
    assert.equal(after.pulse_ticks, 12, 'Pulse duration changed');
  }
}

// Only immutable evaluation assets are decoded here. No external URI fetching,
// extensions or guessed layouts. The engine importer separately validates source.
export function readGlb(bytes) {
  assert.ok(bytes.length <= 32 * 1024 * 1024, 'Evaluation asset exceeds 32 MiB');
  assert.equal(bytes.readUInt32LE(0), 0x46546c67);
  assert.equal(bytes.readUInt32LE(4), 2);
  assert.equal(bytes.readUInt32LE(8), bytes.length);
  let document, binary;
  for (let offset = 12; offset < bytes.length;) {
    const size = bytes.readUInt32LE(offset);
    const type = bytes.readUInt32LE(offset + 4);
    assert.ok(offset + 8 + size <= bytes.length);
    const data = bytes.subarray(offset + 8, offset + 8 + size);
    if (type === 0x4e4f534a) document = JSON.parse(data.toString());
    if (type === 0x004e4942) binary = data;
    offset += 8 + size;
  }
  assert.ok(document && binary);
  return { document, binary };
}

export function accessor(asset, index) {
  const value = asset.document.accessors[index];
  assert.ok(value && !value.sparse, 'Evaluator requires an ordinary accessor');
  const view = asset.document.bufferViews[value.bufferView];
  assert.equal(view.buffer, 0);
  const components = { SCALAR: 1, VEC2: 2, VEC3: 3, VEC4: 4, MAT4: 16 }[value.type];
  const formats = {
    5121: [1, 'readUInt8', 255],
    5123: [2, 'readUInt16LE', 65535],
    5125: [4, 'readUInt32LE', 4294967295],
    5126: [4, 'readFloatLE', 1],
  };
  assert.ok(components && formats[value.componentType]);
  const [size, read, denominator] = formats[value.componentType];
  const stride = view.byteStride ?? size * components;
  const start = (view.byteOffset ?? 0) + (value.byteOffset ?? 0);
  assert.ok(value.count <= 1_000_000 && stride >= size * components);
  const values = [];
  for (let item = 0; item < value.count; item++) {
    const row = [];
    for (let component = 0; component < components; component++) {
      const offset = start + item * stride + component * size;
      assert.ok(offset + size <= (view.byteOffset ?? 0) + view.byteLength);
      let number = asset.binary[read](offset);
      if (value.normalized) number /= denominator;
      assert.ok(Number.isFinite(number));
      row.push(number);
    }
    values.push(row);
  }
  return values;
}

export function weightedCharacter(scene, asset, assetId) {
  let weightedVertices = 0;
  let mixedVertices = 0;
  const bindings = [];
  let rigId;
  for (const [id, entity] of Object.entries(scene.entities)) {
    const mesh = entity.components[MESH];
    if (mesh?.asset !== assetId) continue;
    const skin = entity.components[SKIN];
    assert.ok(skin, `Assigned character mesh ${id} lacks weighted skin`);
    const firstJoint = scene.entities[skin.joints[0]]?.components['engine.joint@1'];
    assert.ok(firstJoint, 'Skin joints must belong to a registered rig');
    rigId ??= firstJoint.rig;
    assert.equal(firstJoint.rig, rigId, 'Assigned character uses inconsistent rig roots');
    const sourceNode = asset.document.nodes[mesh.node_index];
    assert.equal(sourceNode.skin, skin.skin_index, 'Skin index differs from source node');
    const sourceSkin = asset.document.skins[skin.skin_index];
    assert.equal(skin.joints.length, sourceSkin.joints.length);
    for (let index = 0; index < skin.joints.length; index++) {
      const joint = scene.entities[skin.joints[index]]?.components['engine.joint@1'];
      assert.equal(
        skin.joints[index],
        characterNodeId(sourceSkin.joints[index], rigId),
        'Skin joint order/source-node identity differs from the assigned asset',
      );
      assert.ok(joint && typeof joint.name === 'string');
      assert.equal(joint.rig, rigId, 'Weighted joint must be driven by the same character rig');
    }
    const inverseBind =
      sourceSkin.inverseBindMatrices === undefined
        ? sourceSkin.joints.map(() => [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1])
        : accessor(asset, sourceSkin.inverseBindMatrices);
    for (const primitive of asset.document.meshes[sourceNode.mesh].primitives) {
      const positions = accessor(asset, primitive.attributes.POSITION);
      const joints = accessor(asset, primitive.attributes.JOINTS_0);
      const weights = accessor(asset, primitive.attributes.WEIGHTS_0);
      assert.equal(positions.length, joints.length);
      assert.equal(positions.length, weights.length);
      for (let index = 0; index < weights.length; index++) {
        const sum = weights[index].reduce((a, b) => a + b, 0);
        assert.ok(sum > 0 && weights[index].every((weight) => weight >= 0));
        assert.ok(joints[index].every((joint) => joint < skin.joints.length));
        if (weights[index].filter((weight) => weight > 0).length > 1) mixedVertices++;
        weightedVertices++;
      }
      bindings.push({ id, positions, joints, weights, inverseBind });
    }
  }
  assert.ok(weightedVertices > 0 && mixedVertices > 0, 'No genuinely mixed weighted vertices');
  return { bindings, weightedVertices, mixedVertices, rigId };
}

function transform(matrix, point) {
  return [0, 1, 2, 3].map(
    (row) =>
      matrix[row] * point[0] +
      matrix[4 + row] * point[1] +
      matrix[8 + row] * point[2] +
      matrix[12 + row] * point[3],
  );
}
function inverse(matrix) {
  const rows = [0, 1, 2, 3].map((row) =>
    [0, 1, 2, 3]
      .map((col) => matrix[col * 4 + row])
      .concat([0, 1, 2, 3].map((col) => Number(col === row))),
  );
  for (let pivot = 0; pivot < 4; pivot++) {
    let best = pivot;
    for (let row = pivot + 1; row < 4; row++) {
      if (Math.abs(rows[row][pivot]) > Math.abs(rows[best][pivot])) best = row;
    }
    [rows[pivot], rows[best]] = [rows[best], rows[pivot]];
    assert.ok(Math.abs(rows[pivot][pivot]) > 1e-12, 'Singular rig matrix');
    const divisor = rows[pivot][pivot];
    rows[pivot] = rows[pivot].map((value) => value / divisor);
    for (let row = 0; row < 4; row++) {
      if (row === pivot) continue;
      const factor = rows[row][pivot];
      rows[row] = rows[row].map((value, col) => value - factor * rows[pivot][col]);
    }
  }
  return [0, 1, 2, 3].flatMap((col) => rows.map((row) => row[col + 4]));
}

// Independent CPU deformation checks palette/weight wiring; GPU evidence remains
// mandatory. Double arithmetic here is diagnostic, never used for runtime parity.
export function deformedPose(snapshot, character) {
  const rig = snapshot.entities.find((entity) => entity.id === (character.rigId ?? RIG));
  const toRig = inverse(rig.world_matrix.flat());
  return character.bindings.flatMap((binding) => {
    const rendered = snapshot.entities.find((entity) => entity.id === binding.id);
    assert.ok(rendered?.active && rendered.skin, 'Skin is absent/inactive in presentation');
    const palette = rendered.skin.joint_world_matrices.map((matrix) => matrix.flat());
    return binding.positions.flatMap((position, index) => {
      const result = [0, 0, 0, 0];
      const sum = binding.weights[index].reduce((a, b) => a + b, 0);
      for (let influence = 0; influence < 4; influence++) {
        const joint = binding.joints[index][influence];
        const weight = binding.weights[index][influence] / sum;
        const bound = transform(binding.inverseBind[joint], [...position, 1]);
        const posed = transform(palette[joint], bound);
        for (let axis = 0; axis < 4; axis++) result[axis] += posed[axis] * weight;
      }
      return transform(toRig, result).slice(0, 3);
    });
  });
}
export function poseDistance(a, b) {
  assert.equal(a.length, b.length);
  assert.ok(a.length > 0);
  return Math.sqrt(a.reduce((sum, value, index) => sum + (value - b[index]) ** 2, 0) / a.length);
}

export function runClipMatches(scene, selectedClip, preparedClip, rigId = RIG) {
  const actual = scene.entities[rigId].components[RIG_COMPONENT].clips[selectedClip];
  assert.ok(actual, 'Run selected an absent clip');
  const names = new Map();
  for (const track of preparedClip.tracks) {
    const sourceIndex = Number(track.joint.replace('node_', ''));
    const joint = scene.entities[characterNodeId(sourceIndex, rigId)]?.components['engine.joint@1'];
    if (joint) names.set(joint.name, track.joint);
  }
  const ordered = (tracks) =>
    tracks
      .map((track) => ({ ...track, joint: names.get(track.joint) ?? track.joint }))
      .sort((a, b) => `${a.joint}/${a.property}`.localeCompare(`${b.joint}/${b.property}`));
  assert.deepEqual(
    ordered(actual.tracks),
    ordered(preparedClip.tracks),
    'Moving must select the assigned imported locomotion clip',
  );
  assert.equal(actual.duration_ticks, preparedClip.duration_ticks);
  assert.equal(actual.looped, true, 'Locomotion must loop');
}
