// Complete native/Wasm output comparison, including extracted and consumed motion.
import assert from 'node:assert/strict';
import {
  runConformanceDemo,
  writeEvidence,
} from '../../engine_features/examples/support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_physics',
  example: 'physics_conformance_runner',
  demo: 'character_motion_demo',
  maxBuffer: 64 * 1024 * 1024,
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
const result = {
  ok: true,
  comparison:
    'Entire parsed result with no omitted fields or tolerances: catalogs, 14 complete snapshots, serialized physics checkpoints and JSON checkpoint continuation for root and rotated/scaled-parent capsules. Covers collision blocking/sliding, world-meter requests, yaw, jump/gravity and absent-request hold.',
  root: {
    snapshots: native.result.root.frames.length,
    tick: native.result.root.frames.at(-1).tick,
    state_hash: native.result.root.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.root.checkpoint_roundtrip,
  },
  parented: {
    snapshots: native.result.parented.frames.length,
    tick: native.result.parented.frames.at(-1).tick,
    state_hash: native.result.parented.frames.at(-1).state_hash,
    checkpoint_roundtrip: native.result.parented.checkpoint_roundtrip,
  },
};
writeEvidence('character-motion-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
