// Run from any directory: node crates/engine_features/examples/verify_sequence.mjs
// Compare complete deterministic sequence state, controls, ordered cues and isolated preview.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'sequence_demo',
  maxBuffer: 32 * 1024 * 1024,
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.trails.checkpoint_roundtrip, true);
assert.equal(native.result.trails.all_five_controls, true);
assert.equal(native.result.trails.frames.length, 77);
const custom = native.result.frames.map(
  (frame) =>
    frame.scene.entities['e2000000-0000-4000-8000-000000000002'].components['fixture.intensity@1'],
);
assert(
  custom.every((component) => component.note === 'Preserved independently of the animated amount'),
);
assert.equal(custom[0].amount, 0.25);
assert(custom[6].amount > custom[0].amount);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including typed target catalog, snapshots, checkpoints, parallel tracks, ordered cues, loop, pause, seek, weighted blending, sections, skip, all five trail controls, source-bound histories and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  frames: native.result.frames.length,
  custom_typed_target: true,
  sequence_trails: {
    frames: native.result.trails.frames.length,
    all_five_controls: true,
    saved_pending_entry: native.result.trails.pending_entry.exact,
    saved_paused: native.result.trails.paused.exact,
    saved_draining: native.result.trails.draining.exact,
    saved_section_entry: native.result.trails.section_entry.exact,
    saved_preview: native.result.trails.preview_saved.exact,
  },
};
writeEvidence('sequence-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('sequence-wasm.json', JSON.stringify(wasm));
}
writeEvidence('sequence-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
