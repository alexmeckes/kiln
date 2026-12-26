// Run from any directory: node crates/engine_features/examples/verify_animation_blend.mjs
// Exercises masked pose graphs, changing 1D weights, independent clocks and exact paused restore through native and Wasm.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'animation_blend_demo',
  maxBuffer: 32 * 1024 * 1024,
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
assert.equal(native.result.override.checkpoint_roundtrip, true);
assert.equal(native.result.additive.checkpoint_roundtrip, true);
assert.equal(native.result.blend_2d.checkpoint_roundtrip, true);
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result: catalogs, 14 legacy 1D/layer frames plus 9 complete 2D blend snapshots/checkpoints, root displacement, local weights, clocks, pause/seek/restart and exact continuation',
  tick: native.result.override.frames.at(-1).tick,
  state_hash: native.result.override.frames.at(-1).state_hash,
  checkpoint_roundtrip: native.result.override.checkpoint_roundtrip,
  additive: {
    tick: native.result.additive.frames.at(-1).tick,
    state_hash: native.result.additive.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.additive.checkpoint_roundtrip,
  },
  blend_2d: {
    ticks: native.result.blend_2d.frames.map((frame) => frame.snapshot.tick),
    continuation_tick: native.result.blend_2d.continuation.tick,
    state_hash: native.result.blend_2d.continuation.state_hash,
    checkpoint_roundtrip: native.result.blend_2d.checkpoint_roundtrip,
  },
  systems: native.result.override.catalog.systems.map((system) => system.name),
  actions: native.result.override.catalog.actions,
};
writeEvidence('animation-blend-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('animation-blend-wasm.json', JSON.stringify(wasm));
}
writeEvidence('animation-blend-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
