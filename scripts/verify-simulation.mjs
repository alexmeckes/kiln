// Exact final-state parity and serialized save continuation for declared scenarios.
import assert from 'node:assert/strict';
import { expandScenarioInputs, scenarioInputAt } from './scenario-inputs.mjs';
import { readFileSync, writeFileSync, mkdirSync, realpathSync, renameSync } from 'node:fs';
import { resolve, relative, isAbsolute, join } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';

const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const progress = (event) => console.error(JSON.stringify({ engine_progress: true, ...event }));
const state = (simulation) => JSON.parse(simulation.state_json());
export function mismatch(a, b, path = '') {
  if (a === b) return null; // Includes JSON's equivalent numeric spellings and signed zero.
  if (
    a === null ||
    b === null ||
    typeof a !== 'object' ||
    typeof b !== 'object' ||
    Array.isArray(a) !== Array.isArray(b)
  )
    return path || '/';
  const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
  for (const key of keys) {
    const next = path + '/' + key.replaceAll('~', '~0').replaceAll('/', '~1');
    if (!Object.hasOwn(a, key) || !Object.hasOwn(b, key)) return next;
    const found = mismatch(a[key], b[key], next);
    if (found) return found;
  }
  return null;
}
export function same(expected, actual, label, retain = () => {}) {
  const path = mismatch(expected, actual);
  if (path) {
    retain(label + '-expected', expected);
    retain(label + '-actual', actual);
    throw new Error(`${label}: exact snapshot mismatch at ${path}`);
  }
}
function step(simulation, input, session) {
  simulation.action_step(1, JSON.stringify(input));
  if (session) {
    const status = JSON.parse(simulation.session_status_json());
    assert.notEqual(status.phase, 'failed', JSON.stringify(status));
    if (status.phase === 'prepared')
      simulation.activate_prepared(simulation.take_prepared(status.epoch));
  }
}
// Verification always needs complete snapshots/saves, regardless of authoring output preferences.
export function fullEvidenceRequest(request) {
  return { ...request, response: { mode: 'full' } };
}
export function replayCase(Simulation, source, request, native, retain) {
  assert.equal(native.passed, true, 'Native assertions or continuation failed');
  assert.equal(native.continuation?.passed, true, 'Native continuation proof is missing or failed');
  assert.equal(native.continuation.checkpoint_at, request.checkpoint_at);
  const tape = expandScenarioInputs(request);
  const simulation = request.playtest?.checkpoint
      ? Simulation.from_checkpoint(source, JSON.stringify(request.playtest.checkpoint))
      : new Simulation(source, request.seed ?? 1),
    restored = [];
  try {
    for (let frame = 0; frame <= request.ticks; frame++) {
      for (const pause of request.playtest?.pauses ?? []) {
        if (pause.at === frame)
          for (const owner of [simulation, ...restored]) owner.set_player_paused(pause.paused);
      }
      if (request.playtest?.hashes)
        assert.equal(
          state(simulation).state_hash,
          request.playtest.hashes[frame],
          `Playtest divergence at input boundary ${frame}`,
        );
      if (frame === request.checkpoint_at) {
        const saved = JSON.stringify(JSON.parse(simulation.save_game('Verifier continuation')));
        retain('wasm-save', JSON.parse(saved));
        restored.push(simulation.saved_candidate(saved));
        restored.push(simulation.saved_candidate(JSON.stringify(native.continuation.save)));
        for (const [i, candidate] of restored.entries())
          same(state(simulation), state(candidate), `restore-${i}-frame-${frame}`, retain);
      }
      if (frame === request.ticks) break;
      for (const owner of [simulation, ...restored])
        step(owner, scenarioInputAt(owner, tape, frame), request.mode === 'session');
    }
    const actual = state(simulation);
    same(native.snapshot, actual, 'native-wasm-final', retain);
    same(
      native.snapshot,
      native.continuation.restored_snapshot,
      'native-continuation-final',
      retain,
    );
    for (const [i, candidate] of restored.entries())
      same(actual, state(candidate), `continuation-${i}-final`, retain);
    return {
      passed: true,
      checkpoint_at: request.checkpoint_at,
      continued_input_frames: request.ticks - request.checkpoint_at,
      exact_native_wasm: true,
      native_save_continuation: true,
      wasm_save_continuation: true,
      native_save_loaded_in_wasm: true,
      snapshot_sha256: sha(JSON.stringify(actual)),
    };
  } finally {
    simulation.free();
    for (const candidate of restored) candidate.free();
  }
}
function confined(root, path) {
  const full = realpathSync(resolve(root, path)),
    rel = relative(root, full);
  assert(
    rel && !rel.startsWith('..') && !isAbsolute(rel),
    'Input must stay inside the project: ' + path,
  );
  return full;
}
export function verifySuiteSources(project, suite) {
  assert.equal(
    sha(readFileSync(confined(project, 'engine.toml'))),
    suite.manifest_revision,
    'Suite conflict: engine.toml changed since discovery',
  );
  for (const item of suite.cases)
    assert.equal(
      sha(readFileSync(confined(project, item.path))),
      item.revision,
      `Suite conflict: ${item.path} changed since discovery`,
    );
}
async function main() {
  const options = new Map();
  for (let i = 2; i < process.argv.length; i += 2) {
    assert(process.argv[i].startsWith('--') && process.argv[i + 1], 'Expected --option value');
    options.set(process.argv[i].slice(2), process.argv[i + 1]);
  }
  for (const key of ['project', 'build', 'suite', 'output'])
    assert(options.has(key), 'Missing --' + key);
  const project = realpathSync(options.get('project')),
    output = resolve(options.get('output'));
  mkdirSync(output); // A new evidence directory is mandatory.
  const report = {
    passed: false,
    scope:
      'Exact final native/Wasm snapshots, native and Wasm JSON save continuation, and native-save import in Wasm. No numeric tolerance or removed fields; no GPU claim.',
    cases: [],
  };
  const retain = (name, value) => {
    const path = join(output, name + '.json');
    // Observers can read the live report between phases without encountering
    // the empty or partially written file from an in-place update.
    writeFileSync(path + '.tmp', JSON.stringify(value));
    renameSync(path + '.tmp', path);
  };
  try {
    const build = JSON.parse(readFileSync(options.get('build'), 'utf8')).result;
    const suite = JSON.parse(readFileSync(options.get('suite'), 'utf8')).result;
    report.build_id = build.build_id;
    report.suite_id = suite.suite_id;
    assert.equal(build.profile, 'dev');
    assert.equal(build.status, 'ready');
    assert.equal(build.stale, false);
    assert(
      suite.cases.length > 0 && suite.cases.length === suite.case_count,
      'Suite must contain all declared cases',
    );
    report.case_count = suite.case_count;
    report.not_run = suite.cases.map((item) => item.path);
    verifySuiteSources(project, suite);
    const native = confined(project, build.native),
      web = confined(project, build.web);
    const bindings = await import(pathToFileURL(join(web, 'pkg/engine_web.js')));
    const wasm = readFileSync(join(web, 'pkg/engine_web_bg.wasm'));
    bindings.initSync({ module: wasm });
    report.native_sha256 = sha(readFileSync(native));
    report.wasm_sha256 = sha(wasm);
    const timeout = Number(options.get('timeout-ms') ?? 120000);
    assert(Number.isInteger(timeout) && timeout >= 1 && timeout <= 3600000, 'Invalid timeout');
    let continued = 0;
    for (const [index, item] of suite.cases.entries()) {
      const started = performance.now();
      const row = { path: item.path, passed: false, stage: 'source', index: index + 1 };
      report.cases.push(row);
      report.not_run.shift();
      const phase = (stage) => {
        row.stage = stage;
        retain('report', report);
        progress({
          phase: 'simulation_case',
          status: 'running',
          stage,
          path: item.path,
          index: index + 1,
          total: suite.case_count,
          seconds: (performance.now() - started) / 1000,
        });
      };
      phase('source');
      try {
        const prefix = `case-${String(index).padStart(3, '0')}`;
        const bytes = readFileSync(confined(project, item.path));
        assert.equal(
          sha(bytes),
          item.revision,
          `Suite conflict: ${item.path} changed since discovery`,
        );
        const request = fullEvidenceRequest(JSON.parse(bytes));
        assert(
          Number.isInteger(request.ticks) && request.ticks >= 0 && request.ticks <= 100000,
          'Invalid scenario ticks',
        );
        const seed = request.seed ?? 1;
        assert(
          Number.isInteger(seed) && seed >= 0 && seed <= 0xffffffff,
          'Wasm seed must fit u32; choose a supported scenario seed',
        );
        request.checkpoint_at ??= Math.floor(request.ticks / 2);
        assert(
          Number.isInteger(request.checkpoint_at) &&
            request.checkpoint_at >= 0 &&
            request.checkpoint_at <= request.ticks,
          'Invalid checkpoint_at input-frame boundary',
        );
        row.request_sha256 = sha(bytes);
        retain(prefix + '-request', request);
        function command(command, args, name) {
          const result = spawnSync(command, args, {
            cwd: project,
            encoding: 'utf8',
            timeout,
            maxBuffer: 256 * 1024 * 1024,
          });
          writeFileSync(join(output, name + '.json'), result.stdout ?? '');
          writeFileSync(join(output, name + '.stderr.log'), result.stderr ?? '');
          assert(!result.error, String(result.error));
          assert.equal(result.status, 0, `Native command failed; inspect ${name}.json`);
          const value = JSON.parse(result.stdout);
          assert.equal(value.ok, true, JSON.stringify(value.error));
          return value.result;
        }
        phase('native');
        const nativeStarted = performance.now();
        const observed = command(
          native,
          ['scenario', '--project', project, '--request', join(output, prefix + '-request.json')],
          prefix + '-native',
        );
        row.native_seconds = (performance.now() - nativeStarted) / 1000;
        phase('scene');
        let source;
        if (request.mode === 'session') {
          retain(prefix + '-world-request', { path: request.path, op: 'bundle' });
          const world = command(
            native,
            [
              'world',
              '--project',
              project,
              '--request',
              join(output, prefix + '-world-request.json'),
            ],
            prefix + '-world',
          );
          source = JSON.stringify(world.bundle);
        } else {
          assert(!request.mode || request.mode === 'scene', 'Unknown scenario mode');
          source = readFileSync(confined(project, request.path), 'utf8');
        }
        phase('wasm_parity_and_saves');
        const replayStarted = performance.now();
        Object.assign(
          row,
          replayCase(bindings.WasmSimulation, source, request, observed, (name, value) =>
            retain(prefix + '-' + name, value),
          ),
        );
        row.replay_seconds = (performance.now() - replayStarted) / 1000;
        continued += row.continued_input_frames;
        row.stage = 'complete';
      } catch (error) {
        row.error = String(error);
        throw new Error(`${item.path} (${row.stage}): ${error}`);
      } finally {
        row.seconds = (performance.now() - started) / 1000;
        retain('report', report);
        progress({
          phase: 'simulation_case',
          status: row.passed ? 'passed' : 'failed',
          path: item.path,
          index: index + 1,
          total: suite.case_count,
          stage: row.stage,
          seconds: row.seconds,
          error: row.error,
        });
      }
    }
    verifySuiteSources(project, suite);
    assert(
      continued > 0,
      'At least one scenario must continue for an input frame after its checkpoint',
    );
    report.passed = true;
  } catch (error) {
    report.error = String(error);
    process.exitCode = 1;
  } finally {
    retain('report', report);
  }
  console.log(
    JSON.stringify({
      passed: report.passed,
      report: join(output, 'report.json'),
      error: report.error,
    }),
  );
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
