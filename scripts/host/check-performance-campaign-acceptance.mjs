import assert from 'node:assert/strict';
import { assessReport, assessRun } from '../dev/performance-campaign-acceptance.mjs';

function validRun() {
  return {
    name: 'webgpu-ordinary-1',
    backend: 'webgpu',
    mode: 'ordinary',
    passed: true,
    active_budget_passed: true,
    budget: Object.fromEntries(
      [
        'p95',
        'active_stalls',
        'inclusive_stalls',
        'pacing',
        'discarded',
        'progress',
        'clock_matches_actual_steps',
        'clock_conservation',
        'independent_segments',
      ].map((key) => [key, true]),
    ),
    observation: {
      resources: [
        {
          wasm_linear_memory_bytes: 48 * 1024 * 1024,
          renderer: {
            mesh_resident_bytes: 1024 * 1024,
            texture_resident_bytes: 6 * 1024 * 1024,
            scene_color_bytes: 8 * 1024 * 1024,
          },
        },
      ],
    },
  };
}

assert.equal(assessRun(validRun()).overall_passed, true);
const configuration = {
  backend: 'webgpu',
  mode: 'ordinary',
  runs: 1,
  instrumentedRuns: 1,
  negativeControl: 'none',
};
assert.equal(
  assessReport({ passed: true, configuration, runs: [validRun()] }).overall_passed,
  true,
);
assert.equal(
  assessReport({ passed: true, configuration: { ...configuration, runs: 3 }, runs: [validRun()] })
    .overall_passed,
  false,
);
const bothBackends = { ...configuration, backend: 'all' };
assert.equal(
  assessReport({ passed: true, configuration: bothBackends, runs: [validRun(), validRun()] })
    .overall_passed,
  false,
);
const wrongBackend = { ...validRun(), name: 'webgl-ordinary-1' };
assert.equal(
  assessReport({ passed: true, configuration: bothBackends, runs: [validRun(), wrongBackend] })
    .overall_passed,
  false,
);
const correctBackend = { ...wrongBackend, backend: 'webgl' };
assert.equal(
  assessReport({ passed: true, configuration: bothBackends, runs: [validRun(), correctBackend] })
    .overall_passed,
  true,
);
const invalid = validRun();
invalid.passed = false;
assert.equal(assessRun(invalid).overall_passed, false);
for (const field of ['wasm', 'render']) {
  const large = validRun();
  const sample = large.observation.resources[0];
  if (field === 'wasm') sample.wasm_linear_memory_bytes = 129 * 1024 * 1024;
  else sample.renderer.texture_resident_bytes = 129 * 1024 * 1024;
  assert.equal(assessRun(large).overall_passed, false);
}
const missing = validRun();
delete missing.observation.resources[0].renderer.scene_color_bytes;
assert.equal(assessRun(missing).overall_passed, false);
const nonfinite = validRun();
nonfinite.observation.resources[0].wasm_linear_memory_bytes = Number.NaN;
assert.equal(assessRun(nonfinite).overall_passed, false);
const noSamples = validRun();
noSamples.observation.resources = [];
assert.equal(assessRun(noSamples).overall_passed, false);
const missingGate = validRun();
delete missingGate.budget.clock_conservation;
assert.equal(assessRun(missingGate).overall_passed, false);
assert.equal(
  assessReport({ passed: false, performance_gate_passed: true, runs: [invalid] }).overall_passed,
  false,
);
assert.equal(
  assessReport({ passed: true, performance_gate_passed: true, runs: [] }).overall_passed,
  false,
);
console.log(
  'Offline campaign acceptance rejects invalid workloads, missing gates and unverified/over-budget memory',
);
