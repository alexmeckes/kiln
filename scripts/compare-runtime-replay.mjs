// Compare retained, already accepted runtime builds on the same authored suite.
// This never builds, publishes, edits the project, or establishes build freshness.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, mkdirSync, realpathSync, existsSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import { replayCase, same, confined, fullEvidenceRequest } from './verify-simulation.mjs';
const sha = (value) => createHash('sha256').update(value).digest('hex');
const options = new Map();
for (let i = 2; i < process.argv.length; i += 2) {
  assert(process.argv[i].startsWith('--') && process.argv[i + 1], 'Expected --option value');
  options.set(process.argv[i].slice(2), process.argv[i + 1]);
}
for (const name of [
  'project',
  'baseline',
  'candidate',
  'baseline-evidence',
  'candidate-evidence',
  'output',
])
  assert(options.has(name), `Missing --${name}`);
const project = realpathSync(options.get('project'));
const output = resolve(options.get('output'));
const pairs = Number(options.get('pairs') ?? 3);
assert(Number.isInteger(pairs) && pairs >= 1 && pairs <= 5, 'Use 1..5 pairs');
mkdirSync(output); // Evidence is always new; no package/cache copies.
const report = {
  passed: false,
  runs: [],
  profiles: {},
  builds: {},
  scope:
    'Retained-build CPU replay comparison. Exact snapshots/UI and same-build saves; no cross-build save migration or GPU claim. Timings include host preemption.',
};
const guards = new Map();
function read(path) {
  const bytes = readFileSync(path),
    digest = sha(bytes);
  if (guards.has(path)) assert.equal(digest, guards.get(path), `Changed input: ${path}`);
  guards.set(path, digest);
  return bytes;
}
const json = (path) => JSON.parse(read(path));
const retain = (name, value) => writeFileSync(join(output, name + '.json'), JSON.stringify(value));
try {
  const sides = {};
  for (const side of ['baseline', 'candidate']) {
    const build = json(resolve(options.get(side))).result;
    assert.equal(build.status, 'ready');
    const evidence = resolve(options.get(side + '-evidence'));
    const accepted = json(join(evidence, 'report.json'));
    assert.equal(accepted.passed, true);
    assert.equal(accepted.build_id, build.build_id);
    assert.equal(accepted.cases.length, accepted.case_count);
    assert(accepted.case_count > 0);
    const native = confined(project, build.native),
      web = confined(project, build.web);
    const wasm = read(join(web, 'pkg/engine_web_bg.wasm'));
    assert.equal(sha(read(native)), accepted.native_sha256);
    assert.equal(sha(wasm), accepted.wasm_sha256);
    const js = join(web, 'pkg/engine_web.js');
    read(js);
    const bindings = await import(pathToFileURL(js));
    bindings.initSync({ module: wasm });
    const cases = accepted.cases.map((row, index) => {
      assert.equal(row.passed, true);
      const authored = read(confined(project, row.path));
      assert.equal(sha(authored), row.request_sha256);
      const prefix = `case-${String(index).padStart(3, '0')}`;
      const request = json(join(evidence, prefix + '-request.json'));
      const expected = fullEvidenceRequest(JSON.parse(authored));
      expected.checkpoint_at ??= Math.floor(expected.ticks / 2);
      same(expected, request, 'declared-request', retain);
      assert(!request.mode || request.mode === 'scene', 'Comparison requires scene cases');
      const nativePath = join(evidence, prefix + '-native.json');
      assert(
        existsSync(nativePath),
        'Comparison needs direct native evidence: run verify-simulation without --native-evidence',
      );
      const native = json(nativePath);
      assert.equal(native.ok, true, 'Use evidence with directly executed native cases');
      return {
        path: row.path,
        request,
        native: native.result,
        source: read(confined(project, request.path)).toString('utf8'),
      };
    });
    assert(
      cases.reduce((sum, item) => sum + item.request.ticks, 0) <= 100000,
      'Comparison is limited to 100,000 input frames per pass',
    );
    sides[side] = { bindings, cases };
    report.builds[side] = {
      build_id: build.build_id,
      native_sha256: accepted.native_sha256,
      wasm_sha256: accepted.wasm_sha256,
    };
  }
  assert.equal(sides.baseline.cases.length, sides.candidate.cases.length);
  for (let i = 0; i < sides.baseline.cases.length; i++) {
    const before = sides.baseline.cases[i],
      after = sides.candidate.cases[i];
    assert.equal(before.path, after.path);
    same(before.request, after.request, 'request', retain);
    assert.equal(before.source, after.source);
    same(before.native.snapshot, after.native.snapshot, 'cross-build-complete-snapshot', retain);
    same(
      before.native.ui_observations,
      after.native.ui_observations,
      'cross-build-live-ui',
      retain,
    );
  }
  // Profile separately from ordinary timing. Each original/restored owner has
  // its own bounded profiler. A profile pass also warms immutable font/JIT data.
  for (const side of ['baseline', 'candidate']) {
    const { bindings, cases } = sides[side];
    const profiles = [];
    function tracked(owner) {
      owner.set_profiling(true);
      return new Proxy(owner, {
        get(target, name) {
          if (name === 'saved_candidate')
            return (...args) => tracked(target.saved_candidate(...args));
          if (name === 'free')
            return () => {
              try {
                const profile = JSON.parse(target.runtime_profile_json());
                assert.equal(profile.faults, 0);
                assert.equal(profile.invalid_clocks, 0);
                assert.equal(profile.dropped_series, 0);
                profiles.push(profile);
              } finally {
                target.free();
              }
            };
          const value = target[name];
          return typeof value === 'function' ? value.bind(target) : value;
        },
      });
    }
    class Profiled {
      constructor(...args) {
        return tracked(new bindings.WasmSimulation(...args));
      }
      static from_checkpoint(...args) {
        return tracked(bindings.WasmSimulation.from_checkpoint(...args));
      }
    }
    for (const item of cases)
      replayCase(Profiled, item.source, item.request, item.native, () => {});
    retain(side + '-profiles', profiles);
    const totals = {};
    for (const profile of profiles)
      for (const [name, series] of Object.entries(profile.series))
        totals[name] = (totals[name] ?? 0) + series.cumulative_total_ms;
    report.profiles[side] = totals;
  }
  for (let pair = 0; pair < pairs; pair++) {
    for (const side of pair % 2 ? ['candidate', 'baseline'] : ['baseline', 'candidate']) {
      const { bindings, cases } = sides[side];
      const row = { pair, side, seconds: 0, cases: [] };
      for (const item of cases) {
        const start = performance.now();
        const result = replayCase(
          bindings.WasmSimulation,
          item.source,
          item.request,
          item.native,
          (name, value) => {
            if (name !== 'wasm-save') retain(side + '-' + name, value);
          },
        );
        const seconds = (performance.now() - start) / 1000;
        row.seconds += seconds;
        row.cases.push({ path: item.path, seconds, ...result });
      }
      report.runs.push(row);
      console.log(JSON.stringify({ pair, side, seconds: row.seconds }));
    }
  }
  for (const [path, digest] of guards)
    assert.equal(sha(readFileSync(path)), digest, `Changed input: ${path}`);
  const median = (values) => {
    values.sort((a, b) => a - b);
    const middle = Math.floor(values.length / 2);
    return values.length % 2 ? values[middle] : (values[middle - 1] + values[middle]) / 2;
  };
  report.median_seconds = Object.fromEntries(
    ['baseline', 'candidate'].map((side) => [
      side,
      median(report.runs.filter((row) => row.side === side).map((row) => row.seconds)),
    ]),
  );
  report.passed = true;
} catch (error) {
  report.error = String(error);
  throw error;
} finally {
  retain('report', report);
}
