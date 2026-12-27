// Run the same games, policies, seeds and exact replay checks on both builds.
// Wall times include process startup and parsing the CLI's complete report.
// Studio timing uses release Wasm in Node and compares the entire returned
// frame, including its checkpoint, to a fresh replay at every requested input.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { createReplayCursor, readReplay, replayTo } from '../../web/app/replay.js';
import { withPlaytestBindings } from './playtest-bindings.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const { values } = parseArgs({
  options: {
    kiln: { type: 'string', default: join(root, 'target/release/kiln') },
    baseline: { type: 'string' },
    'baseline-web': { type: 'string' },
    pkg: { type: 'string', default: join(root, 'web/pkg') },
    samples: { type: 'string', default: '5' },
    section: { type: 'string', default: 'all' },
  },
});
const samples = Number(values.samples);
assert(Number.isInteger(samples) && samples > 0 && samples <= 50, 'Choose 1–50 samples.');
assert(['all', 'cli', 'replay'].includes(values.section), 'Choose all, cli or replay.');
const cli = resolve(values.kiln);
const baseline = values.baseline && resolve(values.baseline);
const prism = 'scripted-arcade';
const ember = 'ember-vault';
const project = (game) => join(root, 'examples', game);
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const median = (arr) => {
  const sorted = arr.toSorted((a, b) => a - b);
  const i = Math.floor(arr.length / 2);
  return (sorted[i] + sorted[sorted.length - 1 - i]) / 2;
};
function summary(current, reference) {
  const medianMs = median(current);
  return {
    ms: current,
    median_ms: medianMs,
    ...(reference && {
      baseline_ms: reference,
      baseline_median_ms: median(reference),
      speedup: median(reference) / medianMs,
    }),
  };
}
function playtest(binary, game, runs, ticks, policy, ...extra) {
  const args = [
    '--compact',
    'playtest',
    '--project',
    project(game),
    '--runs',
    String(runs),
    '--seed',
    '1',
    '--max-ticks',
    String(ticks),
    '--policy',
    policy,
    ...extra,
  ];
  const started = performance.now();
  const bytes = execFileSync(binary, args, { maxBuffer: 16 * 1024 * 1024, timeout: 180_000 });
  const { ok, result } = JSON.parse(bytes);
  const ms = performance.now() - started;
  assert.equal(ok, true);
  assert.equal(result.passed, true);
  assert.equal(result.runs ?? result.runs_per_policy, runs);
  if (extra.includes('--replay')) assert.equal(result.replay.verified, true);
  return { ms, result, digest: sha(bytes) };
}

function nativeBatch([game, runs, ticks, policy, ...extra]) {
  const run = (binary) => playtest(binary, game, runs, ticks, policy, ...extra);
  const { result, digest } = run(cli);
  const current = [],
    reference = [];
  if (baseline) assert.equal(run(baseline).digest, digest, 'Different CLI reports');
  for (let i = 0; i < samples; i++) {
    const builds = baseline ? [cli, baseline] : [cli];
    if (i % 2) builds.reverse();
    for (const path of builds) {
      const sample = run(path);
      assert.equal(sample.digest, digest, 'CLI report changed across runs');
      (path === cli ? current : reference).push(sample.ms);
    }
  }
  return {
    game,
    runs,
    ticks,
    policy,
    extra,
    workers: result.workers_used,
    report_sha256: digest,
    ...summary(current, baseline ? reference : null),
  };
}

async function review(Simulation, fresh, scene, scenario) {
  const end = scenario.ticks;
  // Open at the end, seek backwards, advance a frame, return to the failure,
  // then inspect the middle and the beginning. Time initial open separately.
  const targets = [
    end,
    end - 10,
    end - 9,
    end - 1,
    end,
    Math.floor(end / 2),
    Math.floor(end / 2) + 1,
    Math.floor(end / 4),
    1,
    0,
    Math.floor((3 * end) / 4),
    end - 2,
    end,
  ];
  assert(end >= 10);
  const reference = [],
    current = [],
    initial = [],
    freshInitial = [];
  const whole = [],
    freshWhole = [];
  // An unmeasured pair warms both JS paths and the Wasm module.
  for (let i = -1; i < samples; i++) {
    let cursor;
    try {
      let sum = 0,
        base = 0;
      for (const [index, at] of targets.entries()) {
        const frame = [];
        for (const seek of i % 2 ? [true, false] : [false, true]) {
          const started = performance.now();
          if (seek) cursor ??= createReplayCursor(Simulation, scene, scenario);
          const result = await (seek ? cursor.seek(at) : fresh(scene, scenario, at));
          const elapsed = performance.now() - started;
          assert(result.frame, 'Divergence at input ' + result.at);
          assert.equal(result.at, at);
          assert.equal(result.frame.snapshot.state_hash, scenario.playtest.hashes[at]);
          frame.push(result.frame);
          if (i < 0) continue;
          if (seek) sum += elapsed;
          else base += elapsed;
          (index === 0 ? (seek ? initial : freshInitial) : seek ? current : reference).push(
            elapsed,
          );
        }
        assert.deepEqual(frame[0], frame[1], 'Frame mismatch at input ' + at);
      }
      if (i >= 0) {
        whole.push(sum);
        freshWhole.push(base);
      }
    } finally {
      cursor?.dispose();
    }
  }
  return {
    inputs: end,
    targets,
    final_hash: scenario.playtest.hashes.at(-1),
    open: summary(initial, freshInitial),
    repeat_seeks: summary(current, reference),
    all_repeat_seeks: summary(
      whole.map((time, i) => time - initial[i]),
      freshWhole.map((time, i) => time - freshInitial[i]),
    ),
    whole_review: summary(whole, freshWhole),
  };
}

const report = {
  samples,
  node: process.version,
  platform: process.platform,
  arch: process.arch,
  executable: sha(await readFile(cli)),
};
if (values.section !== 'replay') {
  if (baseline) {
    assert.notEqual(cli, baseline, 'Use different executable paths.');
    report.baseline = sha(await readFile(baseline));
  }
  report.batches = [
    [prism, 1, 600, 'random'],
    [prism, 128, 60, 'random'],
    [prism, 128, 60, 'random', '--serial'],
    [ember, 128, 60, 'random'],
    [prism, 128, 600, 'random'],
    [prism, 24, 600, 'random', '--replay', 'fastest-death'],
    [prism, 24, 600, 'compare', '--replay', 'fastest-death', '--replay-policy', 'random'],
  ].map(nativeBatch);
}
if (values.section !== 'cli') {
  report.wasm = sha(await readFile(join(values.pkg, 'engine_web_bg.wasm')));
  report.reviews = [];
  await withPlaytestBindings({ pkg: values.pkg }, async ({ WasmSimulation }) => {
    // By default this isolates the seek algorithm on one build. A previous
    // web/ directory compares against that revision's JS and Wasm together.
    let fresh = replayTo.bind(null, WasmSimulation);
    if (values['baseline-web']) {
      const web = resolve(values['baseline-web']);
      const pkg = join(web, 'pkg');
      const ref = await import(pathToFileURL(join(web, 'app/replay.js')));
      report.baseline_wasm = sha(await readFile(join(pkg, 'engine_web_bg.wasm')));
      await withPlaytestBindings({ pkg }, (bindings) => {
        fresh = ref.replayTo.bind(null, bindings.WasmSimulation);
      });
    }
    const path = 'scenes/main.scene.json';
    const scene = JSON.parse(await readFile(join(project(prism), path), 'utf8'));
    for (const params of [
      [24, 600, 'random', '--replay', 'fastest-death'],
      [1, 600, 'random', '--replay', 'first'],
      [1, 600, 'noop', '--replay', 'first'],
    ]) {
      const { result } = playtest(cli, prism, ...params);
      const { scenario } = readReplay(result, { path });
      report.reviews.push({
        game: prism,
        params,
        ...(await review(WasmSimulation, fresh, scene, scenario)),
      });
    }
  });
}
console.log(JSON.stringify({ ...report, passed: true }, null, 2));
