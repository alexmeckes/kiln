// Compare two retained Signal Run release publications against one mission tape.
// Both directories must be trusted. This loads their JavaScript and Wasm bindings.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import { distribution } from './performance-browser.mjs';

const [before, after, output, option, ...extra] = process.argv.slice(2);
assert(
  output && (option === undefined || option === '--phases') && !extra.length,
  'Expected BEFORE_BUILD_DIR AFTER_BUILD_DIR FRESH_REPORT.json [--phases]',
);
const project = fileURLToPath(new URL('../examples/action-game/', import.meta.url));
const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');
const sources = new Map();
function readSource(path) {
  const bytes = readFileSync(path);
  sources.set(path, digest(bytes));
  return bytes;
}
const request = readSource(resolve(project, 'tests/mission.scenario.json'));
const tape = JSON.parse(request);
const scene = readSource(resolve(project, tape.path)).toString('utf8');
const inputs = tape.actions.map((input) => JSON.stringify(input));
assert.equal(inputs.length, tape.ticks);
assert(tape.checkpoint_at > 0 && tape.checkpoint_at < tape.ticks);
const report = {
  passed: false,
  scope:
    'Node/V8 release Wasm. One action_step per input. Excludes startup, snapshots, saves, rendering and profiling.',
  node: process.version,
  scenario_sha256: digest(request),
  scene_sha256: digest(scene),
  warmup: 120,
  ticks: tape.ticks,
  checkpoint_at: tape.checkpoint_at,
  builds: {},
  runs: [],
};
writeFileSync(output, '{}\n', { flag: 'wx' });

async function load(side, dir) {
  const meta = JSON.parse(readSource(resolve(dir, 'provenance.json')));
  assert.equal(meta.application, 'Signal Run');
  assert.equal(meta.profile, 'release');
  const pkg = resolve(dir, 'web/pkg');
  const wasm = resolve(pkg, 'engine_web_bg.wasm');
  const bytes = readSource(wasm);
  assert.equal(sources.get(wasm), meta.payloads.wasm);
  const glue = resolve(pkg, 'engine_web.js');
  readSource(glue);
  const bindings = await import(pathToFileURL(glue));
  bindings.initSync({ module: bytes });
  report.builds[side] = {
    build_id: meta.build_id,
    wasm_sha256: meta.payloads.wasm,
    bindings_sha256: sources.get(glue),
  };
  const create = () => new bindings.WasmSimulation(scene, tape.seed);
  const warm = create();
  try {
    assertLoadedApplicationIdentity(JSON.parse(warm.catalog_json()).application_identity, meta);
    for (const input of inputs.slice(0, report.warmup)) warm.action_step(1, input);
  } finally {
    warm.free();
  }
  return create;
}

function snapshot(sim, tick) {
  const value = JSON.parse(sim.state_json());
  assert.equal(value.tick, tick);
  assert.equal(value.fault, null);
  return value;
}

function compareAt(sims, tick) {
  const state = snapshot(sims.before, tick);
  assert.deepEqual(snapshot(sims.after, tick), state, 'Different snapshots at frame ' + tick);
  return state;
}

function phaseMeans(sim) {
  const profile = JSON.parse(sim.runtime_profile_json());
  assert.equal(profile.completed_ticks, tape.ticks);
  assert.equal(profile.faults, 0);
  assert.equal(profile.invalid_clocks, 0);
  assert.equal(profile.dropped_series, 0);
  // Percentiles and mean_ms only describe the last 240 samples.
  const means = {};
  for (const key of [
    'tick.total',
    'phase.world_validation',
    'phase.restore_validation',
    'system.features.animation_blend',
  ]) {
    const series = profile.series[key];
    assert.equal(series.observed, tape.ticks, key);
    assert(Number.isFinite(series.cumulative_mean_ms), key);
    means[key] = series.cumulative_mean_ms;
  }
  return means;
}

function measure(pair, factories, profile = false) {
  const sims = {};
  const samples = { before: [], after: [] };
  const saves = {};
  const order = ['before', 'after'];
  try {
    for (const side of order) {
      sims[side] = factories[side]();
      if (profile) sims[side].set_profiling(true);
    }
    const run = { pair };
    for (let tick = 0; tick < tape.ticks; tick++) {
      // Alternate the leading build every 12 frames and reverse it next pair.
      if (tick % 12 === 0 && (tick > 0 || pair % 2)) order.reverse();
      for (const side of order) {
        const sim = sims[side];
        const start = profile ? 0 : performance.now();
        sim.action_step(1, inputs[tick]);
        if (!profile) samples[side].push(performance.now() - start);
      }
      if (tick + 1 === tape.checkpoint_at) {
        run.midpoint_sha256 = digest(JSON.stringify(compareAt(sims, tick + 1)));
        if (pair === 0) {
          for (const side of order) saves[side] = sims[side].save_game('Mission midpoint');
        }
      }
    }
    const end = compareAt(sims, tape.ticks);
    assert.equal(end.resources['signal.state@1'].phase, 'complete');
    run.final_sha256 = digest(JSON.stringify(end));
    if (profile) {
      assert.equal(run.midpoint_sha256, report.runs[0].midpoint_sha256);
      assert.equal(run.final_sha256, report.runs[0].final_sha256);
      report.profiled_mean_ms = {
        before: phaseMeans(sims.before),
        after: phaseMeans(sims.after),
      };
      return;
    }
    for (const side of order) {
      run[side] = distribution(samples[side]);
      assert.equal(run[side].count, tape.ticks);
      if (pair === 0) {
        // Saves are build-bound. Replay each build's own restored suffix.
        const restored = sims[side].saved_candidate(saves[side]);
        try {
          for (const input of inputs.slice(tape.checkpoint_at)) restored.action_step(1, input);
          assert.deepEqual(snapshot(restored, tape.ticks), end, side + ' save diverged');
        } finally {
          restored.free();
        }
      }
    }
    report.runs.push(run);
  } finally {
    for (const sim of Object.values(sims)) sim.free();
  }
}
try {
  const factories = { before: await load('before', before), after: await load('after', after) };
  assert.notEqual(
    report.builds.before.build_id,
    report.builds.after.build_id,
    'Expected distinct publications',
  );
  for (let pair = 0; pair < 3; pair++) measure(pair, factories);
  // Keep the instrumented pair out of all three timing distributions.
  if (option === '--phases') measure(report.runs.length, factories, true);
  for (const [path, expected] of sources) {
    assert.equal(digest(readFileSync(path)), expected, 'Changed during measurement: ' + path);
  }
  for (const key of ['midpoint_sha256', 'final_sha256']) {
    assert.equal(new Set(report.runs.map((run) => run[key])).size, 1);
  }
  report.summary_ms = {};
  for (const stat of ['median', 'p95']) {
    report.summary_ms[stat] = Object.fromEntries(
      Object.keys(factories).map((side) => [
        side,
        distribution(report.runs.map((run) => run[side][stat])).median,
      ]),
    );
  }
  report.passed = true;
  console.log(JSON.stringify(report.summary_ms));
} catch (error) {
  report.error = String(error.stack || error).slice(0, 2000);
  throw error;
} finally {
  writeFileSync(output, JSON.stringify(report, null, 2) + '\n');
}
