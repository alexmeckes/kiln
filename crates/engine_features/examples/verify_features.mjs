// Run from any directory: node crates/engine_features/examples/verify_features.mjs
// Exercises reusable animation, audio transport, UI bindings and logical input controls through actual native and Wasm builds.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'feature_demo',
  maxBuffer: 16 * 1024 * 1024,
});
assert.equal(native.ok, true, native.error);
assert.equal(native.result.focused.checkpoint_roundtrip, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
const result = {
  ok: true,
  comparison:
    'entire parsed native and Wasm result, including catalog, scene, resources, presentation and checkpoint roundtrip',
  tick: native.result.snapshot.tick,
  state_hash: native.result.snapshot.state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  focused: {
    state_hash: native.result.focused.snapshot.state_hash,
    checkpoint_roundtrip: native.result.focused.checkpoint_roundtrip,
    systems: native.result.focused.catalog.systems.map((system) => system.name),
  },
  systems: native.result.catalog.systems.map((system) => system.name),
  actions: native.result.catalog.actions,
};
writeEvidence('features-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
