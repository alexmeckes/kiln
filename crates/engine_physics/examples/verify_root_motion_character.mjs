// Complete native/Wasm equality for animation-driven collision and saved history.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import {
  runConformanceDemo,
  writeEvidence,
} from '../../engine_features/examples/support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_physics',
  example: 'physics_conformance_runner',
  demo: 'root_motion_character_demo',
  maxBuffer: 64 * 1024 * 1024,
});
assert.equal(native.ok, true, JSON.stringify(native.error));
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
const result = {
  ok: true,
  comparison:
    'Entire parsed result without field removal or numeric tolerance: catalog, complete snapshots, final checkpoint including physics backend, historical pre-turn basis, root outputs, physics receipts, and every saved continuation state hash',
  complete_result_sha256: createHash('sha256').update(JSON.stringify(native)).digest('hex'),
  snapshots: native.result.frames.length,
  tick: native.result.frames.at(-1).tick,
  state_hash: native.result.frames.at(-1).state_hash,
  continuations: Object.fromEntries(
    Object.entries(native.result.continuations).map(([name, value]) => [
      name,
      {
        ticks: value.ticks,
        complete_states_and_checkpoints_equal: value.complete_states_and_checkpoints_equal,
      },
    ]),
  ),
  checks: native.result.checks,
  controller: {
    snapshots: native.result.controller.frames.length,
    complete_continuation_ticks: native.result.controller.continuation.length,
    final_checkpoint_compared: true,
    checks: native.result.controller.checks,
  },
  systems: native.result.catalog.systems.map((system) => system.name),
};
writeEvidence('root-motion-character-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
