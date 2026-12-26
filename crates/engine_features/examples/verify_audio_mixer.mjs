// Run from any directory: node crates/engine_features/examples/verify_audio_mixer.mjs
// Compare complete deterministic mixer state, admission receipts, music transport and preview.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'audio_mixer_demo',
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
    'entire native/Wasm result including catalog, complete snapshots and checkpoints, seeded variants, bounded admission, priority stealing, cooldowns, bus/duck fades, quantized music transitions, pause/resume and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  observation_read_only: native.result.observation_read_only,
  frames: native.result.frames.length,
  preview_voices: native.result.preview.mix.voices.length,
};
writeEvidence('audio_mixer-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('audio_mixer-wasm.json', JSON.stringify(wasm));
}
writeEvidence('audio_mixer-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
