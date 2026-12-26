// Run from any directory: node crates/engine_features/examples/verify_rig_camera.mjs
// Exercises hierarchy rigs, interrupted crossfades and follow/orbit cameras through actual native and Wasm builds.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'rig_camera_demo',
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result, including catalog, five complete frames, camera state, marker events, checkpoint roundtrip and direct digest equality before and after restore',
  tick: native.result.frames.at(-1).tick,
  state_hash: native.result.frames.at(-1).state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  systems: native.result.catalog.systems.map((system) => system.name),
  actions: native.result.catalog.actions,
};
writeEvidence('rig-camera-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
