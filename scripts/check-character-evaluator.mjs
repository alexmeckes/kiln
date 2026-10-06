// Evaluator regression/negative controls; these do not substitute for an actual trial.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import {
  characterNodeId,
  canonicalHash,
  checkpointDigest,
  assertFreshBuild,
  PLAYER,
  RIG,
  TRANSFORM,
  RIG_COMPONENT,
  SKIN,
  MESH,
  clone,
  checkOriginalWorld,
  checkPulseResult,
  readGlb,
  accessor,
  weightedCharacter,
  deformedPose,
  poseDistance,
  runClipMatches,
} from './character-evaluation-helpers.mjs';

const physical = {
  entities: {
    [PLAYER]: {
      parent: null,
      components: {
        [TRANSFORM]: { translation: [0, 1, 0], rotation: [0, 0, 0, 1], scale: [0.8, 1.8, 0.8] },
        'engine.collider@1': { shape: 'capsule', sensor: false },
        'engine.character_controller@1': { max_speed: 12 },
      },
    },
  },
};
checkOriginalWorld(clone(physical), physical);
const skinny = clone(physical);
skinny.entities[PLAYER].components[TRANSFORM].scale[0] = 0.4;
assert.throws(() => checkOriginalWorld(skinny, physical), /collider/);
const sensors = clone(physical);
sensors.entities[PLAYER].components['engine.collider@1'].sensor = true;
assert.throws(() => checkOriginalWorld(sensors, physical), /collider/);
const before = { attacks: 0, stamina: 100 };
const correct = { attacks: 1, stamina: 80, pulse_cooldown: 45, pulse_ticks: 12 };
checkPulseResult(before, correct, true);
assert.throws(() => checkPulseResult(before, { ...correct, stamina: 85 }, true), /cost 20/);
assert.throws(() => checkPulseResult(before, { ...correct, pulse_cooldown: 44 }, true), /cooldown/);

// Both frozen external assets must contain mixed joint weights. Bindings are built
// from source node indices, independently of the engine importer being evaluated.
const imported = [];
for (const name of ['Fox', 'CesiumMan']) {
  const bytes = readFileSync(
    new URL(`../test-assets/characters/${name}/${name}.glb`, import.meta.url),
  );
  const asset = readGlb(bytes);
  const scene = { entities: { [RIG]: { components: {} } } };
  asset.document.nodes.forEach((node, index) => {
    scene.entities[characterNodeId(index)] = {
      components: { 'engine.joint@1': { name: `node_${index}`, rig: RIG } },
    };
    if (node.skin === undefined || node.mesh === undefined) return;
    scene.entities[`mesh${index}`] = {
      components: {
        [MESH]: { asset: 'assigned', node_index: index },
        [SKIN]: {
          skin_index: node.skin,
          joints: asset.document.skins[node.skin].joints.map((joint) => characterNodeId(joint)),
        },
      },
    };
  });
  const weighted = weightedCharacter(scene, asset, 'assigned');
  assert.ok(weighted.mixedVertices > 10);
  const missing = clone(scene);
  for (const entity of Object.values(missing.entities)) delete entity.components[SKIN];
  assert.throws(() => weightedCharacter(missing, asset, 'assigned'), /lacks weighted skin/);
  const wrong = clone(scene);
  const firstMesh = Object.values(wrong.entities).find((entity) => entity.components[SKIN]);
  firstMesh.components[SKIN].joints.reverse();
  assert.throws(() => weightedCharacter(wrong, asset, 'assigned'));
  imported.push({ name, vertices: weighted.weightedVertices, mixed: weighted.mixedVertices });
}

// A two-bone point with equal weights proves inverse-bind + palette multiplication
// and rig-local cancellation, so root motion alone cannot pass the pose check.
const identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const translate = (x, y) => {
  const matrix = [...identity];
  matrix[12] = x;
  matrix[13] = y;
  return matrix;
};
const columns = (matrix) =>
  Array.from({ length: 4 }, (_, index) => matrix.slice(index * 4, index * 4 + 4));
const character = {
  bindings: [
    {
      id: 'mesh',
      positions: [[0, 0, 0]],
      joints: [[0, 1, 0, 0]],
      weights: [[0.5, 0.5, 0, 0]],
      inverseBind: [identity, translate(-2, 0)],
    },
  ],
};
const pose = (rootX, jointY) => ({
  entities: [
    { id: RIG, world_matrix: columns(translate(rootX, 0)) },
    {
      id: 'mesh',
      active: true,
      skin: {
        joint_world_matrices: [columns(translate(rootX, 0)), columns(translate(rootX + 2, jointY))],
      },
    },
  ],
});
assert.deepEqual(deformedPose(pose(0, 2), character), [0, 1, 0]);
assert.deepEqual(deformedPose(pose(10, 2), character), [0, 1, 0]);
assert.equal(
  poseDistance(deformedPose(pose(0, 2), character), deformedPose(pose(10, 2), character)),
  0,
);
assert.ok(
  poseDistance(deformedPose(pose(0, 2), character), deformedPose(pose(0, 4), character)) > 0.5,
);

const run = {
  duration_ticks: 60,
  looped: true,
  tracks: [
    {
      joint: 'node_0',
      property: 'rotation',
      keys: [
        { tick: 0, value: [0, 0, 0, 1] },
        { tick: 60, value: [0, 1, 0, 0] },
      ],
    },
  ],
};
const idle = {
  duration_ticks: 60,
  looped: true,
  tracks: [{ joint: 'node_0', property: 'rotation', keys: [{ tick: 0, value: [0, 0, 0, 1] }] }],
};
const scene = {
  entities: {
    [RIG]: { components: { [RIG_COMPONENT]: { clips: { imported: run, still: idle } } } },
  },
};
runClipMatches(scene, 'imported', run);
assert.throws(() => runClipMatches(scene, 'still', run), /locomotion/);
for (const script of ['evaluate-character.mjs', 'character-evaluation-helpers.mjs']) {
  const result = spawnSync(process.execPath, [
    '--check',
    new URL(script, import.meta.url).pathname,
  ]);
  assert.equal(result.status, 0, String(result.stderr));
}
console.log(
  JSON.stringify(
    {
      passed: true,
      checks: [
        'unchanged capsule/physical contracts',
        '20-energy/cooldown admission',
        'two real mixed-weight GLBs and missing/wrong skin negatives',
        'independent weighted deformation with inverse-bind and root-motion cancellation',
        'valid run-to-idle mapping rejected',
        'scorer syntax',
      ],
      assets: imported,
    },
    null,
    2,
  ),
);

assert.equal(canonicalHash({ value: 1 }), canonicalHash({ value: 1.0 }));
assert.equal(canonicalHash({ a: -0, b: 2 }), canonicalHash({ b: 2, a: 0 }));
assertFreshBuild({ status: 'ready', stale: false, source_hash: 'x', current_source_hash: 'x' });
assert.throws(() =>
  assertFreshBuild({
    status: 'ready',
    stale: true,
    source_hash: 'old',
    current_source_hash: 'new',
  }),
);

const renamed = clone(scene);
renamed.entities[characterNodeId(0)] = {
  components: { 'engine.joint@1': { name: 'Readable hip', rig: RIG } },
};
renamed.entities[RIG].components[RIG_COMPONENT].clips.imported.tracks[0].joint = 'Readable hip';
runClipMatches(renamed, 'imported', run);
