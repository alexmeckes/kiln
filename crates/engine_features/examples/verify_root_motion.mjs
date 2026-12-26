// Complete native/Wasm output comparison, including extracted and consumed motion.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'root_motion_demo',
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
const result = {
  ok: true,
  comparison:
    'Entire parsed result, without field removal or numeric tolerance: translation and yaw catalogs/complete snapshots, per-leaf clocks, sampled parameters, body-frame delta/yaw, stripped visual pose, consumed transforms/ticks, pause/seek/restart and checkpoint continuation',
  tick: native.result.frames.at(-1).tick,
  state_hash: native.result.frames.at(-1).state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  yaw: {
    snapshots: native.result.yaw.frames.length,
    tick: native.result.yaw.frames.at(-1).tick,
    state_hash: native.result.yaw.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.yaw.checkpoint_roundtrip,
  },
  systems: native.result.catalog.systems.map((system) => system.name),
};
writeEvidence('root-motion-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
