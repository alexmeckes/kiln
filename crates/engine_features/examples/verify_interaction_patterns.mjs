// Run from any directory: node crates/engine_features/examples/verify_interaction_patterns.mjs
// Compare the game-owned hold interaction, UI binding and JSON save continuation.
// Headless kernel evidence; does not exercise browser rendering or device storage.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'interaction_patterns',
  maxBuffer: 32 * 1024 * 1024,
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
for (const check of [
  'partial_save_continuation',
  'completed_save_continuation',
  'restart_latch_continuation',
]) {
  assert.equal(native.result[check], true, check);
}
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result: snapshots, JSON checkpoints, pause, neutral resume, once-only completion, HUD text, restart latch and leaving range',
  scope:
    'headless fixed-tick simulation and resolved UI text; no browser rendering or device storage',
};
writeEvidence('interaction-patterns-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('interaction-patterns-wasm.json', JSON.stringify(wasm));
}
writeEvidence('interaction-patterns-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
