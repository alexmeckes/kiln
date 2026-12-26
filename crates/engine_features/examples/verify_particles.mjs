// Run from any directory: node crates/engine_features/examples/verify_particles.mjs
// Exercises pooled particles, private sampling, shapes, timed bursts, saturation,
// pause, curves, atlases and exact restore through native and Wasm.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'particles_demo',
  maxBuffer: 32 * 1024 * 1024,
});
assert.equal(native.ok, true);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
assert.equal(native.result.observation_read_only, true);
assert.equal(native.result.checkpoint_roundtrip, true);
assert.equal(native.result.shaped_schedules.length, 4);
assert.equal(native.result.attached_trails.length, 4);
assert.equal(native.result.collision_trails.length, 2);
const result = {
  ok: true,
  comparison:
    'entire native/Wasm result including catalog, complete snapshots and checkpoints, private sampling, disk/sphere/cone shapes, timed bursts, pooled births, hierarchy motion, pause/stop/play, atlas/curve rendering, saturation and isolated preview',
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  observation_read_only: native.result.observation_read_only,
  live: native.result.particles.length,
  preview_peak_live: native.result.preview.peak_live,
  preview_dropped: native.result.preview.state.dropped,
  collision_trail_cases: native.result.collision_trails.length,
  attached_trail_cases: native.result.attached_trails.length,
  shaped_schedule_cases: native.result.shaped_schedules.length,
};
writeEvidence('particles-native.json', JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('particles-wasm.json', JSON.stringify(wasm));
}
writeEvidence('particles-conformance.json', JSON.stringify(result, null, 2) + '\n');
console.log(JSON.stringify(result, null, 2));
