// Compare retained, already accepted runtime builds on the same authored suite.
// This never builds, publishes, edits the project, or establishes build freshness.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, mkdirSync, realpathSync, existsSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import { readSnapshot } from './verification-snapshots.mjs';
import { requireSelectedRelease, verifyReleaseScenario } from './release-replay.mjs';
import { initVerifiedBindings, verifySelectedBuild } from '../verify/verify-build-publication.mjs';
import {
  replayCase,
  same,
  confined,
  fullEvidenceRequest,
  MAX_COMMAND_BYTES,
  resolvedReplayRequest,
} from '../verify-simulation.mjs';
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
const releaseChecks = [];

// Keep stdout reserved for finished runs. Large cases can take minutes, so
// identify the active input on stderr before starting each replay clock.
function progress(stage, side, detail = {}) {
  console.error(
    JSON.stringify({
      engine_progress: true,
      phase: 'runtime_replay',
      status: 'running',
      stage,
      side,
      ...detail,
    }),
  );
}

// A retained release was current when it passed. Recheck its complete
// publication now without querying, switching or rebuilding today's selection.
async function loadRuntime(build, accepted, evidence) {
  if (build.profile === 'release' || accepted.profile === 'release') {
    requireSelectedRelease(build);
    assert.equal(accepted.profile, 'release', 'Expected direct release evidence');
    assert.equal(accepted.native_executed, accepted.case_count);
    assert.equal(accepted.native_reused, 0);
    const suite = json(join(evidence, 'suite.json')).result;
    assert.equal(suite.suite_id, accepted.suite_id);
    assert.equal(
      sha(read(confined(project, 'engine.toml'))),
      suite.manifest_revision,
      'Manifest changed',
    );
    assert.equal(suite.case_count, accepted.case_count);
    assert.deepEqual(
      suite.cases.map((item) => [item.path, item.revision]),
      accepted.cases.map((row) => [row.path, row.request_sha256]),
      'Accepted release cases differ from their declared suite',
    );
    async function verify() {
      const publication = await verifySelectedBuild(project, build);
      assert.equal(publication.provenanceHash, accepted.publication.provenance_sha256);
      assert.equal(publication.nativeHash, accepted.native_sha256);
      assert.equal(publication.wasmHash, accepted.wasm_sha256);
      return publication;
    }
    releaseChecks.push(verify);
    const publication = await verify();
    return {
      bindings: await initVerifiedBindings(publication),
      publication: publication.provenance,
    };
  }
  const native = confined(project, build.native);
  const web = confined(project, build.web);
  const wasm = read(join(web, 'pkg/engine_web_bg.wasm'));
  assert.equal(sha(read(native)), accepted.native_sha256);
  assert.equal(sha(wasm), accepted.wasm_sha256);
  const js = join(web, 'pkg/engine_web.js');
  read(js);
  const bindings = await import(pathToFileURL(js));
  bindings.initSync({ module: wasm });
  return { bindings };
}

try {
  const sides = {};
  for (const side of ['baseline', 'candidate']) {
    progress('load', side);
    const build = json(resolve(options.get(side))).result;
    assert.equal(build.status, 'ready');
    const evidence = resolve(options.get(side + '-evidence'));
    const accepted = json(join(evidence, 'report.json'));
    assert.equal(accepted.passed, true);
    assert.equal(accepted.build_id, build.build_id);
    assert.equal(accepted.cases.length, accepted.case_count);
    assert(accepted.case_count > 0);
    const encoding = accepted.snapshot_storage?.encoding ?? 'identity';
    assert(['identity', 'gzip'].includes(encoding), 'Unsupported simulation evidence encoding');
    const { bindings, publication } = await loadRuntime(build, accepted, evidence);
    const suffix = encoding === 'gzip' ? '.json.gz' : '.json';
    const cases = accepted.cases.map((row, index) => {
      progress('evidence', side, { path: row.path, index: index + 1, total: accepted.case_count });
      assert.equal(row.passed, true);
      const authored = read(confined(project, row.path));
      assert.equal(sha(authored), row.request_sha256);
      const prefix = `case-${String(index).padStart(3, '0')}`;
      const request = json(join(evidence, prefix + '-request.json'));
      const expected = fullEvidenceRequest(JSON.parse(authored));
      expected.checkpoint_at ??= Math.floor(expected.ticks / 2);
      same(expected, request, 'declared-request', retain);
      const nativePath = join(evidence, prefix + '-native' + suffix);
      assert(
        !row.native_reused && !row.native_evidence && existsSync(nativePath),
        'Comparison needs direct native evidence: run verify-simulation without --native-evidence or --test-evidence',
      );
      // Guard the original on-disk bytes, including the gzip container, before decoding.
      function reply(path, expectedHash) {
        if (publication)
          assert.match(expectedHash ?? '', /^[a-f0-9]{64}$/, 'Missing release reply hash');
        return readSnapshot(path, { read, maxOutputLength: MAX_COMMAND_BYTES, expectedHash });
      }
      const native = reply(nativePath, row.native_reply_sha256);
      assert.equal(native.ok, true, 'Use evidence with directly executed native cases');
      let world;
      if (request.mode === 'session') {
        assert(publication, 'World sessions require verified release evidence');
        const bundle = reply(join(evidence, prefix + '-world' + suffix), row.world_reply_sha256);
        assert.equal(bundle.ok, true, 'Expected world evidence');
        world = bundle.result;
      } else assert(!request.mode || request.mode === 'scene', 'Unknown scenario mode');
      const caseScenes = new Map();
      const scene = (path) => {
        let bytes = caseScenes.get(path);
        if (!bytes) {
          bytes = read(confined(project, path));
          caseScenes.set(path, bytes);
        }
        return bytes;
      };
      if (publication) {
        verifyReleaseScenario(build, native.result, request, world, (path) => sha(scene(path)));
        assert.match(row.snapshot_sha256 ?? '', /^[a-f0-9]{64}$/, 'Missing release snapshot hash');
      }
      const replay = resolvedReplayRequest(request, native.result);
      if (request.platform) {
        assert.notEqual(replay, request, 'Missing resolved platform input');
        same(
          replay,
          json(join(evidence, prefix + '-resolved-request.json')),
          'resolved-request',
          retain,
        );
      }
      return {
        path: row.path,
        request: replay,
        native: native.result,
        source: world ? JSON.stringify(world.bundle) : scene(request.path).toString('utf8'),
        expectedHash: row.snapshot_sha256,
      };
    });
    assert(
      cases.reduce((sum, item) => sum + item.request.ticks, 0) <= 100000,
      'Comparison is limited to 100,000 input frames per pass',
    );
    sides[side] = { bindings, cases, publication };
    report.builds[side] = {
      build_id: build.build_id,
      native_sha256: accepted.native_sha256,
      wasm_sha256: accepted.wasm_sha256,
    };
  }
  report.same_wasm = report.builds.baseline.wasm_sha256 === report.builds.candidate.wasm_sha256;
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
    const { bindings, cases, publication } = sides[side];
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
    for (const [index, item] of cases.entries()) {
      progress('profile', side, { path: item.path, index: index + 1, total: cases.length });
      const result = replayCase(Profiled, item.source, item.request, item.native, () => {}, {
        publication,
      });
      if (item.expectedHash)
        assert.equal(result.snapshot_sha256, item.expectedHash, 'Accepted snapshot changed');
    }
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
      for (const [index, item] of cases.entries()) {
        progress('replay', side, {
          path: item.path,
          index: index + 1,
          total: cases.length,
          pair,
          pairs,
        });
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
  for (const verify of releaseChecks) await verify();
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
