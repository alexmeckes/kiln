// Run from any directory: node crates/engine_features/examples/verify_sprite_animation.mjs
// Exercises pooled sprite_animation, private seed sampling, saturation, pause, curves and atlases and exact restore through native and Wasm.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'sprite_animation_demo',
  maxBuffer: 32 * 1024 * 1024,
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
assert.equal(native.result.observation_read_only, true);
assert.equal(native.result.checkpoint_roundtrip, true);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including catalog, complete snapshots and checkpoints, named frame sampling, hierarchy, pivots, flips, control commands, markers, completion and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  observation_read_only: native.result.observation_read_only,
  frames: native.result.frames.length,
  preview_frame: native.result.preview.frame,
};
writeEvidence('sprite_animation-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('sprite_animation-wasm.json', JSON.stringify(wasm));
}
writeEvidence('sprite_animation-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
