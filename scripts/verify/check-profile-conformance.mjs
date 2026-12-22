// Exact simulation evidence, not a performance measurement: full observations
// are deliberately expensive and occur outside the profiled engine step.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { hydrateRigClipsJson } from '../dev/rig-clips.mjs';

const [currentWeb, baselineWeb, bundleFile, scenarioFile, outputFile] = process.argv.slice(2);
assert(
  outputFile,
  'Usage: node scripts/verify/check-profile-conformance.mjs CURRENT_WEB BASELINE_WEB WORLD_JSON SCENARIO_JSON OUTPUT_JSON',
);
const rawSource = readFileSync(bundleFile, 'utf8');
const source = hydrateRigClipsJson(rawSource, resolve(dirname(bundleFile), 'assets'));
const scenario = JSON.parse(readFileSync(scenarioFile, 'utf8'));
assert.equal(scenario.mode, 'session');
const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');
const applications = new Map();

async function application(directory) {
  const web = resolve(directory);
  if (applications.has(web)) return applications.get(web);
  const bindings = await import(pathToFileURL(resolve(web, 'pkg/engine_web.js')));
  const wasm = readFileSync(resolve(web, 'pkg/engine_web_bg.wasm'));
  bindings.initSync({ module: wasm });
  const application = { bindings, wasm_sha256: digest(wasm) };
  applications.set(web, application);
  return application;
}

const current = await application(currentWeb);
const baseline = await application(baselineWeb);
const plain = new current.bindings.WasmSimulation(source, scenario.seed);
const profiled = new current.bindings.WasmSimulation(source, scenario.seed);
const old = new baseline.bindings.WasmSimulation(source, scenario.seed);
let restored = null;
profiled.set_profiling(true);
profiled.set_render_interpolation(true);

function step(simulation, input) {
  simulation.action_step(1, JSON.stringify(input));
  const status = JSON.parse(simulation.session_status_json());
  assert.notEqual(status.phase, 'failed', JSON.stringify(status));
  if (status.phase === 'prepared') {
    simulation.activate_prepared(simulation.take_prepared(status.epoch));
  }
}

try {
  const state = () => JSON.parse(plain.state_json());
  const boundaries = [];
  let sequence = 0;
  for (let tick = 0; tick < scenario.ticks; tick++) {
    const input = scenario.actions[tick] ?? { actions: {} };
    step(plain, input);
    step(profiled, input);
    step(old, input);
    if (restored) step(restored, input);
    const expected = state();
    if (tick % 60 === 0) {
      // Rendering a derived midpoint must never feed back into simulation.
      for (const alpha of [0, 0.5, 1]) profiled.render_presentation_json(alpha);
    }
    assert.deepEqual(
      JSON.parse(profiled.state_json()),
      expected,
      `Profiling changed complete state at tick ${tick + 1}`,
    );
    assert.deepEqual(
      JSON.parse(old.state_json()),
      expected,
      `Optimization changed complete state at tick ${tick + 1}`,
    );
    if (tick === 499) {
      restored = profiled.saved_candidate(profiled.save_game('Independent saved candidate'));
      assert.deepEqual(
        JSON.parse(profiled.state_json()),
        expected,
        'Preparing a save changed its owner',
      );
    }
    if (restored) {
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        expected,
        `Saved candidate continuation differs at tick ${tick + 1}`,
      );
    }
    if (expected.transition_sequence !== sequence) {
      sequence = expected.transition_sequence;
      boundaries.push({ tick: tick + 1, sequence, state_hash: expected.state_hash });
    }
  }
  const beforeObservation = state();
  const profile = JSON.parse(profiled.runtime_profile_json());
  assert.equal(profile.invalid_clocks, 0);
  assert.equal(profile.faults, 0);
  assert.equal(profile.dropped_series, 0);
  assert.equal(profile.observed_ticks, scenario.ticks);
  assert(profile.series['phase.world_validation']);
  assert(profile.series['phase.presentation']);
  assert(Object.keys(profile.series).some((name) => name.startsWith('system.')));
  assert(Object.keys(profile.series).length <= 128);
  for (const [name, series] of Object.entries(profile.series)) {
    assert(series.retained <= 240, `Unbounded timing ring: ${name}`);
  }
  profiled.reset_profile();
  assert.equal(JSON.parse(profiled.runtime_profile_json()).observed_ticks, 0);
  assert.deepEqual(JSON.parse(profiled.state_json()), beforeObservation);
  // Saving/restoring remains exact with an enabled profiler and renderer history.
  profiled.load_game(profiled.save_game('Profile checkpoint'));
  assert.deepEqual(JSON.parse(profiled.state_json()), beforeObservation);
  const report = {
    passed: true,
    method:
      'Every complete session snapshot compared after every input and scene activation; no fields removed or numeric tolerances',
    current_wasm_sha256: current.wasm_sha256,
    baseline_wasm_sha256: baseline.wasm_sha256,
    world_file_sha256: digest(rawSource),
    scenario_file_sha256: digest(readFileSync(scenarioFile)),
    ticks: scenario.ticks,
    boundaries,
    final_state_hash: beforeObservation.state_hash,
    profile,
  };
  writeFileSync(outputFile, JSON.stringify(report, null, 2) + '\n');
  console.log(
    JSON.stringify({
      passed: true,
      ticks: scenario.ticks,
      boundaries: boundaries.length,
      output: resolve(outputFile),
    }),
  );
} finally {
  plain.free();
  profiled.free();
  old.free();
  restored?.free();
}
