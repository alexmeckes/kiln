// Compare two retained Signal Run release publications against one mission tape.
// Both directories must be trusted. This loads their JavaScript and Wasm bindings.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import { distribution, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';
import { runDigestPair, runMissionPair, warmMission } from './signal-mission-workload.mjs';

const [before, after, output, ...options] = process.argv.slice(2);
const chromium = options.includes('--chromium');
const digests = options.includes('--digests');
const routes = new Map();
assert(
  output &&
    !output.startsWith('--') &&
    new Set(options).size === options.length &&
    options.every((option) =>
      (digests ? ['--digests', '--chromium'] : ['--phases', '--chromium', '--reads']).includes(
        option,
      ),
    ),
  'Expected BEFORE_BUILD_DIR AFTER_BUILD_DIR FRESH_REPORT.json [--chromium] [--digests | [--phases] [--reads]]',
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
const readWarmup = 32;
const readCount = 128;
assert.equal(tape.actions.length, tape.ticks);
assert(tape.checkpoint_at > 0 && tape.checkpoint_at < tape.ticks);
const ticks = digests ? readWarmup + readCount : tape.ticks;
assert(ticks <= tape.ticks);
const inputs = tape.actions.slice(0, ticks).map((input) => JSON.stringify(input));
const report = {
  passed: false,
  scope: digests
    ? 'Node/V8 release Wasm. One state_hash per input on the mission prefix, alternating the leading build each tick. Excludes stepping, snapshot checks, saves and rendering.'
    : 'Node/V8 release Wasm. One action_step per input. Excludes startup, snapshots, saves, rendering and profiling.',
  node: process.version,
  scenario_sha256: digest(request),
  scene_sha256: digest(scene),
  warmup: digests ? readWarmup : 120,
  ticks,
  checkpoint_at: digests ? ticks / 2 : tape.checkpoint_at,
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
  const js = readSource(glue);
  if (chromium) {
    routes.set('/' + side + '/engine_web.js', { body: js, type: 'text/javascript' });
    routes.set('/' + side + '/engine_web_bg.wasm', { body: bytes, type: 'application/wasm' });
  }
  const bindings = await import(pathToFileURL(glue));
  bindings.initSync({ module: bytes });
  report.builds[side] = {
    build_id: meta.build_id,
    simulation: meta.identities?.simulation ?? meta.source_hash,
    wasm_sha256: meta.payloads.wasm,
    bindings_sha256: sources.get(glue),
  };
  const create = () => new bindings.WasmSimulation(scene, tape.seed);
  // The digest pair warms both observations in place on the mission prefix.
  warmMission(create, inputs, digests ? 0 : report.warmup, (identity) =>
    assertLoadedApplicationIdentity(identity, meta),
  );
  return create;
}

// Isolate observation cost on one candidate. Each group reads the same tick in
// alternating order. Include JS decoding but keep comparison and byte counts
// outside the timed region. No full snapshots survive the current iteration.
function compareReads(create) {
  const mixer = '30000000-0000-4000-8000-000000000997';
  const key = 'engine.audio_mixer_state@1';
  const warmup = readWarmup;
  const count = readCount;
  const keys = ['state_json', 'component_json', 'state_hash'];
  const samples = Object.fromEntries(keys.map((key) => [key, []]));
  const bytes = Object.fromEntries(keys.map((key) => [key, 0]));
  const digest = createHash('sha256');
  assert.ok(inputs.length >= warmup + count);
  const simulation = create();
  try {
    assert.equal(typeof simulation.component_json, 'function', 'Candidate lacks component_json');
    for (let tick = 0; tick < warmup + count; tick++) {
      simulation.action_step(1, inputs[tick]);
      const observed = {};
      for (const method of keys) {
        const start = performance.now();
        const raw =
          method === 'component_json'
            ? simulation.component_json(mixer, key)
            : simulation[method]();
        const value = method === 'state_hash' ? raw : JSON.parse(raw);
        const elapsed = performance.now() - start;
        if (tick >= warmup) {
          samples[method].push(elapsed);
          bytes[method] += Buffer.byteLength(raw);
        }
        observed[method] = value;
      }
      keys.reverse();
      const full = observed.state_json;
      assert.equal(full.tick, tick + 1);
      assert.equal(full.fault, null);
      assert.equal(observed.state_hash, full.state_hash);
      assert.deepEqual(observed.component_json, full.scene.entities[mixer].components[key]);
      digest.update(JSON.stringify(observed.component_json));
    }
  } finally {
    simulation.free();
  }
  return {
    scope:
      'Candidate only in Node. Three reads per tick, including JSON decoding. Excludes simulation and rendering.',
    warmup,
    count,
    bytes,
    ms: Object.fromEntries(keys.map((key) => [key, distribution(samples[key])])),
    mixer_sha256_including_warmup: digest.digest('hex'),
  };
}

function phaseMeans(profile) {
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

function recordRun({ samples, profiles, ...run }) {
  const reference = report.runs[0];
  if (reference) {
    assert.equal(run.midpoint_sha256, reference.midpoint_sha256, 'Checkpoint changed between runs');
    assert.equal(run.final_sha256, reference.final_sha256, 'Mission changed between runs');
    if (digests)
      assert.equal(
        run.state_hashes_sha256,
        reference.state_hashes_sha256,
        'Digest sequence changed',
      );
  }
  assert.equal(run.save_replayed, run.pair === 0);
  if (profiles) {
    report.profiled_mean_ms = {
      before: phaseMeans(profiles.before),
      after: phaseMeans(profiles.after),
    };
    return;
  }
  for (const side of ['before', 'after']) {
    run[side] = distribution(samples[side]);
    assert.equal(run[side].count, digests ? readCount : tape.ticks);
  }
  return run;
}

function summarize(runs) {
  assert.equal(runs.length, digests ? 1 : 3);
  const summary = {};
  for (const stat of ['median', 'p95']) {
    summary[stat] = Object.fromEntries(
      ['before', 'after'].map((side) => [
        side,
        distribution(runs.map((run) => run[side][stat])).median,
      ]),
    );
  }
  return summary;
}

async function measureChromium() {
  routes.set('/bench.html', {
    body: '<!doctype html><title>Mission timing</title>',
    type: 'text/html',
  });
  routes.set('/workload.mjs', {
    body: readSource(fileURLToPath(new URL('./signal-mission-workload.mjs', import.meta.url))),
    type: 'text/javascript',
  });
  const server = await staticServer(resolve(project, '../../web'), { routes, compression: false });
  let browser;
  try {
    browser = await launchBrowser();
    const page = await browser.newPage();
    await page.goto(server.url + '/bench.html');
    const workload = page.evaluate(
      async ({ scene, inputs, seed, checkpoint, warmup, builds, digests }) => {
        const { runDigestPair, runMissionPair, warmMission } = await import('/workload.mjs');
        const factories = {};
        for (const side of ['before', 'after']) {
          const bindings = await import('/' + side + '/engine_web.js');
          await bindings.default();
          factories[side] = () => new bindings.WasmSimulation(scene, seed);
          warmMission(factories[side], inputs, digests ? 0 : warmup, (identity) => {
            if (identity !== builds[side].simulation)
              throw new Error('Unexpected browser simulation for ' + side);
          });
        }
        if (digests) return [await runDigestPair(factories, inputs, checkpoint, warmup)];
        const runs = [];
        for (let pair = 0; pair < 3; pair++) {
          runs.push(await runMissionPair(factories, inputs, checkpoint, pair));
        }
        return runs;
      },
      {
        scene,
        inputs,
        seed: tape.seed,
        checkpoint: report.checkpoint_at,
        warmup: report.warmup,
        builds: report.builds,
        digests,
      },
    );
    const pairs = await withTimeout(workload, 300_000, 'Chromium mission comparison');
    const runs = pairs.map(recordRun);
    return {
      version: browser.version(),
      scope: digests
        ? 'One headless Chromium tab, same direct state_hash timing and full snapshot and save checks as Node.'
        : 'One headless Chromium tab, same simulation and save checks as Node, excludes rendering.',
      runs,
      summary_ms: summarize(runs),
    };
  } finally {
    try {
      await browser?.close();
    } finally {
      await server.close();
    }
  }
}

try {
  const factories = { before: await load('before', before), after: await load('after', after) };
  assert.notEqual(
    report.builds.before.build_id,
    report.builds.after.build_id,
    'Expected distinct publications',
  );
  if (digests) {
    report.runs.push(
      recordRun(await runDigestPair(factories, inputs, report.checkpoint_at, report.warmup)),
    );
  } else {
    for (let pair = 0; pair < 3; pair++) {
      report.runs.push(
        recordRun(await runMissionPair(factories, inputs, tape.checkpoint_at, pair)),
      );
    }
  }
  report.summary_ms = summarize(report.runs);
  // Keep the instrumented pair out of all three timing distributions.
  if (options.includes('--phases')) {
    recordRun(
      await runMissionPair(factories, inputs, tape.checkpoint_at, report.runs.length, true),
    );
  }
  if (chromium) report.chromium = await measureChromium();
  if (options.includes('--reads')) report.reads = compareReads(factories.after);
  for (const [path, expected] of sources) {
    assert.equal(digest(readFileSync(path)), expected, 'Changed during measurement: ' + path);
  }
  report.passed = true;
  console.log(JSON.stringify(report.summary_ms));
} catch (error) {
  report.error = String(error.stack || error).slice(0, 2000);
  throw error;
} finally {
  writeFileSync(output, JSON.stringify(report, null, 2) + '\n');
}
