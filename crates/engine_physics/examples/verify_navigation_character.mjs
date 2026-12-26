// Compare complete results, including every restored state and solver checkpoint.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import {
  runConformanceDemo,
  writeEvidence,
} from '../../engine_features/examples/support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_physics',
  example: 'physics_conformance_runner',
  demo: 'navigation_character_demo',
  maxBuffer: 128 * 1024 * 1024,
});
assert.equal(native.ok, true, JSON.stringify(native));
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
const json = JSON.stringify(native);
const summary = {
  ok: true,
  comparison:
    'Complete parsed native/Wasm result, no omitted fields or tolerances. Root/rotated-scaled-parent detours, physical blocked retry and disconnected destination; every tick of mid-route and pending-goal save continuations includes complete state and solver checkpoint.',
  result_sha256: createHash('sha256').update(json).digest('hex'),
  cases: Object.fromEntries(
    Object.entries(native.result).map(([name, value]) => [
      name,
      {
        snapshots: value.frames.length,
        final_tick: value.frames.at(-1).tick,
        state_hash: value.frames.at(-1).state_hash,
        restored_ticks:
          value.mid_route_restore.states.length + value.pending_goal_restore.states.length,
      },
    ]),
  ),
};
writeEvidence('navigation-character-native.json', json + '\n');
if (!nativeOnly) {
  writeEvidence('navigation-character-wasm.json', JSON.stringify(wasm) + '\n');
}
writeEvidence('navigation-character-conformance.json', JSON.stringify(summary, null, 2) + '\n');
console.log(JSON.stringify(summary, null, 2));
