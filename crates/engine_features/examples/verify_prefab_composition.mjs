// Exact pure resolution, generated scene and checkpoint agreement on both targets.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'prefab_composition_demo',
  maxBuffer: 32 * 1024 * 1024,
});
assert.equal(native.ok, true, native.error);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
for (const value of Object.values(native.result.cases)) {
  assert.equal(value.checkpoint_roundtrip, true);
  assert.deepEqual(value.continued, value.restored);
  assert.equal(value.resolved.dependencies.length, 3);
  assert.equal(
    Object.values(value.scene.entities).filter(
      (entity) => entity.components['engine.prefab_instance@1'],
    ).length,
    1,
  );
  assert.equal(
    Object.values(value.scene.entities).filter((entity) => entity.components['engine.sequence@1'])
      .length,
    2,
  );
}
const moving = native.result.moving_part.focused;
const parts = Object.entries(moving.scene.entities);
const anchors = parts.filter(([, entity]) => entity.components['engine.prefab_instance@1']);
assert.equal(anchors.length, 1);
const [anchorId, anchor] = anchors[0];
const link = anchor.components['engine.prefab_instance@1'];
assert.equal(link.instance_id, anchorId);
assert.equal(link.source, anchor.components['engine.prefab_composition@1'].root.path);
const animated = parts.filter(([, entity]) => entity.components['engine.animation@1']);
assert.equal(animated.length, 1);
const [childId, child] = animated[0];
assert(Object.values(link.entity_map).includes(childId));
assert.equal(child.components['engine.transform3d@1'].translation[0], 7);
assert.equal(
  moving.checkpoint.scene.entities[childId].components['engine.animation_state@1'].position_ticks,
  3,
);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm source closure, resolution, nested identities, typed bindings, provenance, scenes, sequence references, particle cues and checkpoint continuation',
  cases: ['2d', '3d'],
  checkpoint_roundtrip: true,
};
writeEvidence('prefab-composition-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('prefab-composition-wasm.json', JSON.stringify(wasm));
}
writeEvidence('prefab-composition-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
