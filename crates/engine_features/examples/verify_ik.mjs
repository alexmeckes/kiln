// Two-bone IK native/Wasm proof. Complete parsed outputs, no tolerances.
import assert from 'node:assert/strict';
import { runConformanceDemo, writeEvidence } from './support/conformance_runner.mjs';

const { nativeText, native, wasmText, wasm, nativeOnly } = runConformanceDemo({
  pkg: 'engine_features',
  example: 'conformance_runner',
  demo: 'ik_demo',
  maxBuffer: 32 * 1024 * 1024,
});
writeEvidence('ik-conformance/native.json', nativeText);
assert.equal(native.ok, true, JSON.stringify(native));
if (!nativeOnly) {
  writeEvidence('ik-conformance/wasm.json', wasmText);
  assert.deepEqual(
    wasm,
    native,
    'Complete native/Wasm IK animation, observations and checkpoints must agree',
  );
}
const report = {
  passed: true,
  scope:
    'Complete native/Wasm catalogs, legacy and graph IK snapshots/checkpoints, paused inputs, crossfades, singular fallback and exact restored continuation',
  workloads: native.result.workloads.map((workload) => ({
    graph: workload.graph,
    ticks: workload.samples.map((sample) => sample.snapshot.tick),
    continuation_tick: workload.continuation.tick,
    state_hash: workload.continuation.state_hash,
  })),
};
const reportJson = JSON.stringify(report, null, 2) + '\n';
writeEvidence('ik-conformance/report.json', reportJson);
writeEvidence('ik-conformance.json', reportJson);
console.log(JSON.stringify(report, null, 2));
