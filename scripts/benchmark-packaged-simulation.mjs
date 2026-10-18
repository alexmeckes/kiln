// Compare trusted exported Wasm applications without rendering or window scheduling.
// Usage: node --expose-gc scripts/benchmark-packaged-simulation.mjs BASELINE_PACKAGE CANDIDATE_PACKAGE NEW_REPORT.json
// A passing report proves matching state and valid samples; inspect all paired timings.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, openSync, closeSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
const [baselinePath, candidatePath, output] = process.argv.slice(2);
assert.equal(
  process.argv.length,
  5,
  'Expected baseline package, candidate package and new report path',
);
assert.equal(typeof global.gc, 'function', 'Run Node with --expose-gc');
const outputFile = openSync(output, 'wx'); // Refuse to replace earlier evidence.
const sha = (text) => createHash('sha256').update(text).digest('hex');
const sides = {};
const result = {
  passed: false,
  scope: 'Packaged Wasm in Node/V8; simulation only, no browser or GPU',
  node: process.version,
  warmup_ticks: 240,
  measured_ticks: 240,
  pairs: 5,
  wasm_sha256: {},
  runs: [],
};
let expectedState;
try {
  for (const [name, root] of [
    ['baseline', baselinePath],
    ['candidate', candidatePath],
  ]) {
    const manifest = JSON.parse(readFileSync(join(root, 'export-manifest.json')));
    assert.ok(
      ['standalone_player', 'desktop_player'].includes(manifest.package_kind),
      'Expected a standalone web or desktop WebView export',
    );
    const player =
      manifest.package_kind === 'standalone_player'
        ? resolve(root)
        : dirname(resolve(root, manifest.web_manifest));
    const bindings = await import(pathToFileURL(join(player, 'pkg/engine_web.js')));
    const wasm = readFileSync(join(player, 'pkg/engine_web_bg.wasm'));
    bindings.initSync({ module: wasm });
    sides[name] = {
      bindings,
      source: readFileSync(join(player, 'scene.json'), 'utf8'),
      sha256: sha(wasm),
    };
  }
  assert.deepEqual(JSON.parse(sides.baseline.source), JSON.parse(sides.candidate.source));
  result.wasm_sha256 = Object.fromEntries(
    Object.entries(sides).map(([name, value]) => [name, value.sha256]),
  );
  result.batch_ticks = 12;
  result.method =
    'Twenty alternating short batches per side per pair, with identical warmup; wall time excludes construction, snapshots and profile reads';
  for (let pair = 0; pair < 5; pair++) {
    global.gc();
    const simulations = Object.fromEntries(
      Object.entries(sides).map(([side, { bindings, source }]) => [
        side,
        new bindings.WasmSimulation(source, 7),
      ]),
    );
    try {
      const elapsed = { baseline: 0, candidate: 0 };
      for (const measured of [false, true]) {
        for (const simulation of Object.values(simulations)) {
          simulation.reset_profile();
          simulation.set_profiling(measured);
        }
        for (let batch = 0; batch < 20; batch++) {
          for (const side of (pair + batch) % 2
            ? ['candidate', 'baseline']
            : ['baseline', 'candidate']) {
            const started = performance.now();
            simulations[side].action_step(12, '{"actions":{}}');
            if (measured) elapsed[side] += performance.now() - started;
          }
        }
      }
      for (const [side, simulation] of Object.entries(simulations)) {
        simulation.set_profiling(false);
        const profile = JSON.parse(simulation.runtime_profile_json());
        const state = JSON.parse(simulation.state_json());
        if (!expectedState) expectedState = state;
        assert.deepEqual(state, expectedState);
        assert.equal(profile.faults, 0);
        assert.equal(profile.invalid_clocks, 0);
        assert.equal(profile.completed_ticks, 240);
        assert.equal(profile.dropped_series, 0);
        assert.equal(state.tick, 480);
        assert.equal(state.fault, null);
        assert.ok(Number.isFinite(elapsed[side]) && elapsed[side] > 0);
        for (const series of Object.values(profile.series)) {
          assert.equal(series.retained, 240);
          assert.ok(Number.isFinite(series.mean_ms) && series.mean_ms >= 0);
        }
        result.runs.push({
          pair,
          side,
          elapsed_ms: elapsed[side],
          per_tick_ms: elapsed[side] / 240,
          series: profile.series,
          snapshot_sha256: sha(JSON.stringify(state)),
        });
      }
    } finally {
      for (const simulation of Object.values(simulations)) simulation.free();
    }
  }
  result.passed = true;
} catch (error) {
  result.error = String(error.stack || error);
  throw error;
} finally {
  try {
    writeFileSync(outputFile, JSON.stringify(result, null, 2) + '\n');
  } finally {
    closeSync(outputFile);
  }
}
console.log(JSON.stringify({ passed: result.passed, output }));
