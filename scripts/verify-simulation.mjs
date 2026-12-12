// Exact final-state parity and serialized save continuation for declared scenarios.
import assert from 'node:assert/strict';
import { playtestStateHash } from '../web/playtest-recorder.js';
import { expandScenarioInputs, scenarioInputAt } from './scenario-inputs.mjs';
import { readFileSync, writeFileSync, mkdirSync, realpathSync, renameSync } from 'node:fs';
import { resolve, relative, isAbsolute, join } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { loadDeclaredTestEvidence, loadNativeEvidence } from './native-verification-evidence.mjs';
import { planReplayBatches } from './replay-batches.mjs';

const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const progress = (event) => console.error(JSON.stringify({ engine_progress: true, ...event }));
const state = (simulation) => JSON.parse(simulation.state_json());
export const MAX_COMMAND_BYTES = 256 * 1024 * 1024;
const CRASH_SIGNALS = new Set([
  'SIGSEGV',
  'SIGBUS',
  'SIGABRT',
  'SIGILL',
  'SIGFPE',
  'SIGTRAP',
  'SIGSYS',
]);

// Node sets `error` only for failures it caused or observed, so a signal with no `error` was not
// sent by the verifier. A crash signal is the child's own; any other signal came from outside.
export function commandFailure(result, { label, name, timeout, maxBuffer }) {
  if (!result.error && result.status === 0) return null;
  const status = result.status ?? null;
  const signal = result.signal ?? null;
  const error = result.error?.code ?? null;
  const head = `${label} command failed; inspect ${name}.json`;
  let cause;
  let detail;
  if (error === 'ETIMEDOUT') {
    cause = 'verifier_timeout';
    detail = `: exceeded the verifier's ${timeout} ms timeout (wall clock, host sleep included); killed with ${signal}`;
  } else if (error === 'ENOBUFS') {
    cause = 'verifier_output_limit';
    detail = `: wrote more than ${maxBuffer} bytes to stdout; killed with ${signal}`;
  } else if (result.error) {
    cause = 'spawn_error';
    detail = `: could not run: ${String(result.error)}`;
  } else if (signal && CRASH_SIGNALS.has(signal)) {
    cause = 'crash_signal';
    detail = `: crashed with ${signal} (the verifier did not send it; check ${name}.stderr.log and DiagnosticReports)`;
  } else if (signal) {
    cause = 'external_signal';
    detail = `: terminated by ${signal} from outside the verifier (no verifier timeout or output limit was reached)`;
  } else {
    cause = 'exit_status';
    detail = `: exited with status ${status}`;
  }
  return { cause, status, signal, error, message: head + detail };
}

export function mismatch(a, b, path = '') {
  if (a === b) return null; // Includes JSON's equivalent numeric spellings and signed zero.
  if (
    a === null ||
    b === null ||
    typeof a !== 'object' ||
    typeof b !== 'object' ||
    Array.isArray(a) !== Array.isArray(b)
  )
    return path;
  const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
  for (const key of keys) {
    const next = path + '/' + key.replaceAll('~', '~0').replaceAll('/', '~1');
    if (!Object.hasOwn(a, key) || !Object.hasOwn(b, key)) return next;
    const found = mismatch(a[key], b[key], next);
    if (found !== null) return found;
  }
  return null;
}
export function same(expected, actual, label, retain = () => {}) {
  // On matching JSON there is no diagnostic pointer to construct. Keep the
  // ordered diff for failures and for JSON-equivalent values such as -0 and 0.
  if (isDeepStrictEqual(expected, actual)) return;
  const path = mismatch(expected, actual);
  if (path !== null) {
    retain(label + '-expected', expected);
    retain(label + '-actual', actual);
    const diagnostic = {
      code: 'exact_snapshot_mismatch',
      comparison: label.slice(0, 128),
      comparison_truncated: label.length > 128,
      path: path.slice(0, 1024),
      path_truncated: path.length > 1024,
      expected: mismatchValue(expected, path),
      actual: mismatchValue(actual, path),
    };
    const error = new Error(
      `${diagnostic.comparison}: exact snapshot mismatch at ${diagnostic.path || '<root>'}`,
    );
    error.diagnostic = diagnostic;
    throw error;
  }
}
// Keep full values in the retained snapshots. Compact diagnostics expose scalars
// and container sizes without serializing a potentially huge mismatching subtree.
export function mismatchValue(root, path) {
  const { exists, value } = jsonPointer(root, path);
  if (!exists) return { exists: false };
  const type = value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value;
  if (type === 'array' || type === 'object')
    return {
      exists: true,
      type,
      size: type === 'array' ? value.length : Object.keys(value).length,
      truncated: true,
    };
  return {
    exists: true,
    type,
    value: type === 'string' ? value.slice(0, 256) : value,
    truncated: type === 'string' && value.length > 256,
  };
}
function step(simulation, ticks, json, session) {
  simulation.action_step(ticks, json);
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
// A request with `platform` runs the mock host natively and returns its resolved tape
// (`resolved_request`): the authored scenario with the mock removed and every platform
// message merged into `actions`. Wasm parity and save continuation replay that tape, which is
// all a runtime without the host can run. The checkpoint stays the authored one. When the
// native run returned no tape (a mock-pass fault) the authored request is returned, and
// `replayCase` fails on `native.passed`.
export function resolvedReplayRequest(request, native) {
  if (!request.platform || !native.resolved_request) return request;
  return { ...native.resolved_request, checkpoint_at: request.checkpoint_at };
}
function jsonPointer(value, path) {
  if (path === '') return { exists: true, value };
  for (const part of path.slice(1).split('/')) {
    const key = part.replaceAll('~1', '/').replaceAll('~0', '~');
    if (
      value === null ||
      typeof value !== 'object' ||
      (Array.isArray(value) && !/^(0|[1-9][0-9]*)$/.test(key)) ||
      !Object.hasOwn(value, key)
    )
      return { exists: false, value: null };
    value = value[key];
  }
  return { exists: true, value };
}
function uiEvidence(request, native, retain) {
  const observations = request.ui_observations ?? [];
  assert(Array.isArray(observations) && observations.length <= 16, 'Invalid UI observations');
  if (!observations.length) return [];
  for (const observation of observations) {
    assert(
      Number.isInteger(observation.at) && observation.at >= 0 && observation.at <= request.ticks,
      'Invalid UI observation boundary',
    );
    assert(
      Array.isArray(observation.assertions) && observation.assertions.length > 0,
      'UI observation assertions are missing',
    );
  }
  const original = observations.map((observation, index) => ({ observation, index }));
  const resumed = original.filter(({ observation }) => observation.at >= request.checkpoint_at);
  function validate(rows, expected, summary, label) {
    assert(Array.isArray(rows), `${label}: UI evidence is missing`);
    assert.equal(rows.length, expected.length, `${label}: UI evidence count`);
    same(
      {
        requested: expected.length,
        observed: expected.length,
        passed: expected.length,
        failed: 0,
        missing: 0,
      },
      summary,
      `${label}-summary`,
      retain,
    );
    for (const [position, { observation, index }] of expected.entries()) {
      const row = rows[position];
      assert(row && typeof row === 'object', `${label}: Invalid UI observation`);
      assert.equal(row.index, index, `${label}: UI observation order`);
      assert.equal(row.at, observation.at, `${label}: UI observation boundary`);
      assert(Number.isInteger(row.tick) && row.tick >= 0, `${label}: Invalid UI observation tick`);
      assert.equal(row.passed, true, `${label}: UI observation failed`);
      assert(
        row.layout &&
          typeof row.layout === 'object' &&
          !Array.isArray(row.layout) &&
          row.layout.elements &&
          typeof row.layout.elements === 'object' &&
          !Array.isArray(row.layout.elements) &&
          Array.isArray(row.layout.viewport) &&
          row.layout.viewport.length === 2 &&
          row.layout.viewport.every(Number.isFinite) &&
          Array.isArray(row.layout.focus_order) &&
          Array.isArray(row.layout.diagnostics),
        `${label}: UI layout is missing or malformed`,
      );
      assert(Array.isArray(row.assertions), `${label}: UI assertion evidence is missing`);
      assert.equal(
        row.assertions.length,
        observation.assertions.length,
        `${label}: UI assertion count`,
      );
      for (const [assertionIndex, declared] of observation.assertions.entries()) {
        const result = row.assertions[assertionIndex];
        assert(result && typeof result === 'object', `${label}: Invalid UI assertion evidence`);
        assert.equal(result.path, declared.path, `${label}: UI assertion path`);
        assert.equal(result.op, declared.op, `${label}: UI assertion operator`);
        const expected = declared.op === 'exists' ? (declared.value ?? true) : declared.value;
        same(
          expected,
          result.expected,
          `${label}-assertion-expected-${index}-${assertionIndex}`,
          retain,
        );
        const actual = jsonPointer(row.layout, declared.path);
        assert.equal(result.actual_exists, actual.exists, `${label}: UI assertion existence`);
        same(
          actual.value,
          result.actual,
          `${label}-assertion-actual-${index}-${assertionIndex}`,
          retain,
        );
        assert.equal(result.passed, true, `${label}: UI assertion failed`);
      }
    }
  }
  validate(native.ui_observations, original, native.ui_observation_summary, 'native-ui');
  validate(
    native.continuation.restored_ui_observations,
    resumed,
    native.continuation.restored_ui_observation_summary,
    'native-restored-ui',
  );
  assert.equal(native.continuation.ui_observations_match, true, 'Native UI continuation failed');
  same(
    resumed.map(({ index }) => native.ui_observations[index]),
    native.continuation.restored_ui_observations,
    'native-ui-continuation',
    retain,
  );
  return observations;
}
function observeUi(simulation, observation, expected, session, label, retain) {
  const beforeJson = simulation.state_json();
  const before = JSON.parse(beforeJson);
  assert.equal(expected.tick, session ? before.active.tick : before.tick, `${label}: UI tick`);
  const query = JSON.stringify({
    viewport: observation.viewport,
    scroll: observation.scroll ?? {},
  });
  let first;
  for (let repeat = 0; repeat < 2; repeat++) {
    const layout = JSON.parse(simulation.ui_layout(query));
    const afterJson = simulation.state_json();
    if (beforeJson !== afterJson)
      same(before, JSON.parse(afterJson), `${label}-read-only-${repeat}`, retain);
    same(expected.layout, layout, `${label}-layout-${repeat}`, retain);
    if (repeat === 0) first = layout;
    else same(first, layout, `${label}-repeat`, retain);
  }
}
function replayDivergence(runtime, fault) {
  const message = `Playtest divergence at input boundary ${fault.input_boundary}`;
  const error = new Error(message);
  error.diagnostic = {
    code: 'playtest_divergence',
    message,
    runtime,
    input_boundary: fault.input_boundary,
    tick: fault.tick,
    expected: fault.expected,
    actual: fault.actual,
  };
  return error;
}
export function replayCase(Simulation, source, request, native, retain, { mode = 'batched' } = {}) {
  if (native.passed === false && native.fault?.code === 'playtest_divergence')
    throw replayDivergence('native', native.fault);
  assert.equal(native.passed, true, 'Native assertions or continuation failed');
  assert.equal(native.continuation?.passed, true, 'Native continuation proof is missing or failed');
  assert.equal(native.continuation.checkpoint_at, request.checkpoint_at);
  const observations = uiEvidence(request, native, retain);
  const resumedObservationCount = observations.filter(
    (observation) => observation.at >= request.checkpoint_at,
  ).length;
  const prepareStarted = performance.now();
  const tape = expandScenarioInputs(request);
  const plan = planReplayBatches(request, tape, mode);
  const work = {
    mode,
    fallback: plan.fallback,
    action_step_calls: 0,
    input_frames: 0, // Includes both restored runtimes after the checkpoint.
    serialized_input_bytes: 0,
    prepare_seconds: (performance.now() - prepareStarted) / 1000,
    step_seconds: 0, // Inclusive Wasm simulation + presentation, not boundary overhead alone.
  };
  const simulation = request.playtest?.checkpoint
      ? Simulation.from_checkpoint(source, JSON.stringify(request.playtest.checkpoint))
      : new Simulation(source, request.seed ?? 1),
    restored = [];
  try {
    let batchIndex = 0;
    for (let frame = 0; frame <= request.ticks;) {
      for (const pause of request.playtest?.pauses ?? []) {
        if (pause.at === frame)
          for (const owner of [simulation, ...restored]) owner.set_player_paused(pause.paused);
      }
      if (request.playtest?.hashes) {
        const actual = playtestStateHash(simulation);
        const expected = request.playtest.hashes[frame];
        if (actual !== expected)
          throw replayDivergence('wasm', {
            input_boundary: frame,
            tick: simulation.current_tick?.() ?? state(simulation).tick,
            expected,
            actual,
          });
      }
      if (frame === request.checkpoint_at) {
        const saved = JSON.stringify(JSON.parse(simulation.save_game('Verifier continuation')));
        retain('wasm-save', JSON.parse(saved));
        restored.push(simulation.saved_candidate(saved));
        restored.push(simulation.saved_candidate(JSON.stringify(native.continuation.save)));
        const checkpointState = state(simulation);
        for (const [i, candidate] of restored.entries())
          same(checkpointState, state(candidate), `restore-${i}-frame-${frame}`, retain);
      }
      for (const [index, observation] of observations.entries()) {
        if (observation.at !== frame) continue;
        for (const [ownerIndex, owner] of [simulation, ...restored].entries())
          observeUi(
            owner,
            observation,
            native.ui_observations[index],
            request.mode === 'session',
            `ui-${index}-owner-${ownerIndex}-frame-${frame}`,
            retain,
          );
      }
      if (frame === request.ticks) break;
      const batch = plan.batches[batchIndex++];
      assert.equal(batch.frame, frame);
      for (const owner of [simulation, ...restored]) {
        const prepareStarted = performance.now();
        // Device inputs must be mapped separately against each live runtime.
        const json = batch.json ?? JSON.stringify(scenarioInputAt(owner, tape, frame));
        work.serialized_input_bytes += Buffer.byteLength(json);
        work.prepare_seconds += (performance.now() - prepareStarted) / 1000;
        const stepStarted = performance.now();
        step(owner, batch.ticks, json, request.mode === 'session');
        work.step_seconds += (performance.now() - stepStarted) / 1000;
        work.action_step_calls++;
        work.input_frames += batch.ticks;
      }
      frame += batch.ticks;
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
      replay_work: work,
      checkpoint_at: request.checkpoint_at,
      continued_input_frames: request.ticks - request.checkpoint_at,
      exact_native_wasm: true,
      native_save_continuation: true,
      wasm_save_continuation: true,
      native_save_loaded_in_wasm: true,
      ui_observations: {
        coverage: observations.length ? 'passed' : 'not_requested',
        requested: observations.length,
        original: observations.length,
        native_save_restored: resumedObservationCount,
        wasm_save_restored: resumedObservationCount,
        native_save_loaded_in_wasm: resumedObservationCount,
        repeated_queries: observations.length > 0,
        read_only_queries: observations.length > 0,
      },
      snapshot_sha256: sha(JSON.stringify(actual)),
    };
  } finally {
    simulation.free();
    for (const candidate of restored) candidate.free();
  }
}
export function confined(root, path) {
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
  const mode = options.get('replay-mode') ?? 'batched';
  assert(['single', 'batched'].includes(mode), 'Invalid replay mode');
  const project = realpathSync(options.get('project')),
    output = resolve(options.get('output'));
  mkdirSync(output); // A new evidence directory is mandatory.
  const report = {
    passed: false,
    scope:
      'Exact final native/Wasm snapshots, declared live UI at input boundaries, native and Wasm JSON save continuation, and native-save import in Wasm. No numeric tolerance or removed fields; no GPU claim.',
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
    const evidence = loadNativeEvidence({
      project,
      path: options.get('native-evidence'),
      digest: options.get('native-evidence-sha256'),
      build,
      suite,
      nativeSha256: report.native_sha256,
    });
    const declaredTests = loadDeclaredTestEvidence({
      project,
      build,
      suite,
      nativeSha256: report.native_sha256,
      sources: evidence.sources,
      path: options.get('test-evidence'),
      digest: options.get('test-evidence-sha256'),
    });
    report.native_reused = 0;
    report.native_executed = 0;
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
          const isBatch = process.platform === 'win32' && /\.(cmd|bat)$/i.test(command);
          const result = spawnSync(
            isBatch ? process.env.ComSpec || 'cmd.exe' : command,
            isBatch ? ['/d', '/c', command, ...args] : args,
            {
              cwd: project,
              env: { ...process.env, ENGINE_CLI_COMPACT: '1' },
              encoding: 'utf8',
              timeout,
              maxBuffer: MAX_COMMAND_BYTES,
            },
          );
          writeFileSync(join(output, name + '.json'), result.stdout ?? '');
          writeFileSync(join(output, name + '.stderr.log'), result.stderr ?? '');
          const failure = commandFailure(result, {
            label: 'Native',
            name,
            timeout,
            maxBuffer: MAX_COMMAND_BYTES,
          });
          if (failure) {
            const { message, ...exit } = failure;
            row.native_exit = {
              command: name,
              ...exit,
              stdout_bytes: Buffer.byteLength(result.stdout ?? ''),
            };
            throw new Error(message);
          }
          const value = JSON.parse(result.stdout);
          assert.equal(value.ok, true, JSON.stringify(value.error));
          return value.result;
        }
        phase('native');
        const nativeStarted = performance.now();
        const found = evidence.find(item, request) || declaredTests.find(item, request);
        const observed = found
          ? found.result
          : command(
              native,
              [
                'scenario',
                '--project',
                project,
                '--request',
                join(output, prefix + '-request.json'),
              ],
              prefix + '-native',
            );
        row.native_reused = !!found;
        if (found) {
          row.native_evidence = found.evidence;
          report.native_reused++;
        } else {
          report.native_executed++;
        }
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
        const replayRequest = resolvedReplayRequest(request, observed);
        if (replayRequest !== request) retain(prefix + '-resolved-request', replayRequest);
        Object.assign(
          row,
          replayCase(
            bindings.WasmSimulation,
            source,
            replayRequest,
            observed,
            (name, value) => retain(prefix + '-' + name, value),
            { mode },
          ),
        );
        row.replay_seconds = (performance.now() - replayStarted) / 1000;
        continued += row.continued_input_frames;
        row.stage = 'complete';
      } catch (error) {
        row.error = String(error);
        if (error.diagnostic) {
          row.diagnostic = {
            ...error.diagnostic,
            scenario: item.path.slice(0, 1024),
            scenario_truncated: item.path.length > 1024,
            stage: row.stage,
          };
          report.diagnostic = row.diagnostic;
        }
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
    evidence.verifySources();
    declaredTests.verifySources();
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
      diagnostic: report.diagnostic,
    }),
  );
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
