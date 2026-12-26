// Independent native/Wasm proof over the complete controller fixture result.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { native, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'controller_conformance_demo',
  maxBuffer: 64 * 1024 * 1024,
});
assert.equal(native.ok, true, native.error);
if (!nativeOnly) {
  assert.deepEqual(wasm, native);
}
const payload = JSON.stringify(native) + '\n';
const report = {
  ok: true,
  comparison:
    'Entire native/Wasm result without field removal or numeric tolerance: catalogs, every complete snapshot, all checkpoints and immediate plus every-tick restored continuations.',
  scope:
    'Independent unequal-duration synchronized gait, explicit zero-weight event source, interrupted frozen-pose and live-source fades, UI mask/view layout and save restoration, root motion, IK, paused edits, sample, seek, phase handoff, one-shot hold and multi-sample yaw in the interval-start body frame.',
  live_fades: {
    snapshots: native.result.live_fades.frames.length,
    exact_continuation: native.result.live_fades.exact_continuation,
  },
  ui_surfaces: {
    reports: native.result.ui_surfaces.reports.length,
    exact_restore: native.result.ui_surfaces.exact_restore,
  },
  snapshot_count: native.result.frames.length,
  final_tick: native.result.frames.at(-1).tick,
  final_state_hash: native.result.frames.at(-1).state_hash,
  continuations: native.result.continuations,
  curved_yaw: {
    snapshot_count: native.result.curved_yaw.frames.length,
    checkpoints: native.result.curved_yaw.checkpoints.map(([tick]) => tick),
    checkpoint_roundtrip: native.result.curved_yaw.checkpoint_roundtrip,
    final_state_hash: native.result.curved_yaw.frames.at(-1).state_hash,
  },
  native_result_sha256: createHash('sha256').update(payload).digest('hex'),
};
writeEvidence('controller-conformance-native.json', payload);
if (!nativeOnly) {
  writeEvidence('controller-conformance-wasm.json', JSON.stringify(wasm) + '\n');
}
writeEvidence('controller-conformance.json', JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
