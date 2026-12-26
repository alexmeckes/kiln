// Run from any directory: node crates/engine_features/examples/verify_navigation.mjs
// Exercises generated static navigation, bounded deterministic queries and exact restore through native and Wasm.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'navigation_demo',
  maxBuffer: 32 * 1024 * 1024,
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
assert.equal(native.result.query_read_only, true);
assert.equal(native.result.checkpoint_roundtrip, true);
const result = {
  ok: true,
  comparison:
    'entire parsed native/Wasm result: generated obstacle/ramp surfaces, stable IDs and source hashes, all query outcomes, complete catalog/snapshots/checkpoint and exact continuation',
  regions: Object.keys(native.result.preparation.mesh.regions).length,
  portals: Object.keys(native.result.preparation.mesh.portals).length,
  statuses: native.result.routes.map((route) => route.status),
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
};
writeEvidence('navigation-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('navigation-wasm.json', JSON.stringify(wasm));
}
writeEvidence('navigation-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
