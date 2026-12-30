// Exact final-state parity and serialized save continuation for declared scenarios.
import assert from 'node:assert/strict';
import { playtestStateHash } from '../web/playtest-recorder.js';
import { expandScenarioInputs, scenarioInputAt } from './dev/scenario-inputs.mjs';
import { readFileSync, writeFileSync, mkdirSync, realpathSync, renameSync } from 'node:fs';
import { basename, dirname, resolve, relative, isAbsolute, join } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  commandFailure,
  jsonPointer,
  nativeProofFailure,
  replayDivergence,
  same,
} from './dev/replay-diagnostics.mjs';

import {
  loadDeclaredTestEvidence,
  loadNativeEvidence,
} from './dev/native-verification-evidence.mjs';
import { planReplayBatches } from './dev/replay-batches.mjs';
import { assertLoadedApplicationIdentity } from './browser/browser-runtime-identity.mjs';
import { snapshotWriter } from './dev/verification-snapshots.mjs';
import {
  checkReleaseOutput,
  openReleaseReplay,
  verifyReleaseScenario,
} from './dev/release-replay.mjs';
import { watchReplayInterrupts } from './dev/replay-sources.mjs';

export { commandFailure, mismatch, mismatchValue, same } from './dev/replay-diagnostics.mjs';

const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const progress = (event) => console.error(JSON.stringify({ engine_progress: true, ...event }));
const state = (simulation) => JSON.parse(simulation.state_json());
export const MAX_COMMAND_BYTES = 256 * 1024 * 1024;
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
  const replay = { ...native.resolved_request, checkpoint_at: request.checkpoint_at };
  // The host resolves input, but cannot drop or weaken a declared observation.
  // In particular a missing observation must still require its native evidence.
  if (request.ui_observations) replay.ui_observations = request.ui_observations;
  if (request.invariants) replay.invariants = request.invariants;
  return replay;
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
        assert.equal(result.numeric, declared.numeric ?? undefined, `${label}: UI numeric mode`);
        assert.equal(result.other, declared.other ?? undefined, `${label}: UI comparison path`);
        // Rust resolves both pointers against this boundary's complete layout.
        // A present null is a value, but a missing operand can never pass.
        const other = declared.other == null ? undefined : jsonPointer(row.layout, declared.other);
        assert.equal(result.other_exists, other?.exists, `${label}: UI comparison existence`);
        if (other) assert(other.exists, `${label}: UI comparison operand is missing`);
        const literal = declared.op === 'exists' ? (declared.value ?? true) : declared.value;
        same(
          other ? other.value : literal,
          result.expected,
          `${label}-assertion-expected-${index}-${assertionIndex}`,
          retain,
        );
        const actual = jsonPointer(row.layout, declared.path);
        assert.equal(result.actual_exists, actual.exists, `${label}: UI assertion existence`);
        if (declared.op !== 'exists')
          assert(actual.exists, `${label}: UI assertion operand is missing`);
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
export function replayCase(
  Simulation,
  source,
  request,
  native,
  retain,
  { mode = 'batched', publication } = {},
) {
  if (native.passed === false && native.fault?.code === 'playtest_divergence')
    throw replayDivergence('native', native.fault);
  assert.equal(native.passed, true, 'Native assertions or continuation failed');
  assert.equal(native.continuation?.passed, true, 'Native continuation proof is missing or failed');
  assert.equal(native.continuation.checkpoint_at, request.checkpoint_at);
  const observations = uiEvidence(request, native, retain);
  // Rust is the single expectation evaluator. Check its complete ordered
  // authoritative state history, including paused boundaries, in Wasm.
  const trace = request.invariants?.length ? createHash('sha256') : null;
  if (trace) {
    assert.equal(native.invariants?.passed, true, 'Missing or failed invariant evidence');
    assert.equal(native.invariants.rules, request.invariants.length);
    assert.equal(native.invariants.boundaries, request.ticks + 1);
    assert.equal(native.continuation.invariant_states_match, true);
  }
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
    if (publication) {
      assertLoadedApplicationIdentity(
        JSON.parse(simulation.catalog_json()).application_identity,
        publication,
      );
    }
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
        const saved = simulation.save_game('Verifier continuation');
        retain('wasm-save', JSON.parse(saved));
        restored.push(simulation.saved_candidate(saved));
        restored.push(simulation.saved_candidate(JSON.stringify(native.continuation.save)));
        const checkpointJson = simulation.state_json();
        const checkpointState = JSON.parse(checkpointJson);
        for (const [i, candidate] of restored.entries()) {
          const candidateJson = candidate.state_json();
          if (candidateJson !== checkpointJson)
            same(checkpointState, JSON.parse(candidateJson), `restore-${i}-frame-${frame}`, retain);
        }
      }
      if (trace) {
        const current = playtestStateHash(simulation);
        trace.update(current);
        for (const candidate of restored)
          assert.equal(
            playtestStateHash(candidate),
            current,
            `Invariant continuation at input ${frame}`,
          );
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
    if (trace)
      assert.equal(
        trace.digest('hex'),
        native.invariants.state_trace_sha256,
        'Native/Wasm invariant state history',
      );
    const actualJson = simulation.state_json();
    const actual = JSON.parse(actualJson);
    same(native.snapshot, actual, 'native-wasm-final', retain);
    same(
      native.snapshot,
      native.continuation.restored_snapshot,
      'native-continuation-final',
      retain,
    );
    for (const [i, candidate] of restored.entries()) {
      const candidateJson = candidate.state_json();
      if (candidateJson !== actualJson)
        same(actual, JSON.parse(candidateJson), `continuation-${i}-final`, retain);
    }
    return {
      passed: true,
      replay_work: work,
      checkpoint_at: request.checkpoint_at,
      continued_input_frames: request.ticks - request.checkpoint_at,
      exact_native_wasm: true,
      ...(trace ? { invariant_boundaries: request.ticks + 1 } : {}),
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
export function replayOptions(args) {
  const options = new Map();
  for (let i = 0; i < args.length; i++) {
    assert(args[i].startsWith('--'), 'Expected --option value');
    const key = args[i].slice(2);
    assert(!options.has(key), 'Duplicate --' + key);
    if (key === 'current-release' || key === 'gzip-snapshots') {
      options.set(key, true);
    } else {
      assert(args[i + 1] && !args[i + 1].startsWith('--'), 'Missing value for --' + key);
      options.set(key, args[++i]);
    }
  }
  for (const key of ['project', 'output']) assert(options.has(key), 'Missing --' + key);
  if (options.has('current-release')) {
    // A release must use a fresh, directly observed suite and factory. Never
    // combine it with caller-provided status, test results or dev evidence.
    const allowed = new Set([
      'project',
      'output',
      'current-release',
      'gzip-snapshots',
      'timeout-ms',
      'replay-mode',
    ]);
    for (const key of options.keys())
      assert(allowed.has(key), 'Unsupported with --current-release: --' + key);
  } else {
    for (const key of ['build', 'suite']) assert(options.has(key), 'Missing --' + key);
    assert(!options.has('gzip-snapshots'), '--gzip-snapshots requires --current-release');
  }
  return options;
}

async function main() {
  if (process.argv.length === 3 && process.argv[2] === '--help') {
    console.log(`Run declared scenarios against a current release, including native/Wasm save checks.

node scripts/verify-simulation.mjs --current-release --project GAME --output NEW_DIR [--gzip-snapshots]

Use a fresh output directory under test-results/ or outside the project.
Requires the SDK CLI and a selected release. Run engine build --project GAME --profile release to select one.
Optional flags include --replay-mode batched|single and --timeout-ms 120000 per native request.
For development builds, run engine verify --mode iteration --project GAME --output NEW_DIR.`);
    return;
  }
  const options = replayOptions(process.argv.slice(2));
  const mode = options.get('replay-mode') ?? 'batched';
  assert(['single', 'batched'].includes(mode), 'Invalid replay mode');
  const project = realpathSync(options.get('project')),
    output = resolve(options.get('output'));
  if (options.has('current-release')) {
    checkReleaseOutput(project, join(realpathSync(dirname(output)), basename(output)));
  }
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
  let release, interrupts;
  const snapshots = snapshotWriter(options);
  try {
    if (options.has('current-release')) {
      report.profile = 'release';
      report.snapshot_storage = snapshots.stats;
      interrupts = watchReplayInterrupts();
      release = await openReleaseReplay(project, realpathSync(output));
      report.publication = release.summary;
      report.replay_sources = release.sources;
      retain('build', { ok: true, result: release.build });
      retain('suite', { ok: true, result: release.suite });
    }
    const build = release?.build ?? JSON.parse(readFileSync(options.get('build'), 'utf8')).result;
    const suite = release?.suite ?? JSON.parse(readFileSync(options.get('suite'), 'utf8')).result;
    const inputs = release?.root ?? project;
    report.build_id = build.build_id;
    report.suite_id = suite.suite_id;
    assert.equal(build.profile, release ? 'release' : 'dev');
    assert.equal(build.status, 'ready');
    assert.equal(build.stale, false);
    assert(
      suite.cases.length > 0 && suite.cases.length === suite.case_count,
      'Suite must contain all declared cases',
    );
    report.case_count = suite.case_count;
    report.not_run = suite.cases.map((item) => item.path);
    verifySuiteSources(project, suite);
    const native = release?.native ?? confined(project, build.native);
    let bindings = release?.bindings;
    if (release) {
      report.native_sha256 = release.summary.native_sha256;
      report.wasm_sha256 = release.summary.wasm_sha256;
    } else {
      const web = confined(project, build.web);
      bindings = await import(pathToFileURL(join(web, 'pkg/engine_web.js')));
      const wasm = readFileSync(join(web, 'pkg/engine_web_bg.wasm'));
      bindings.initSync({ module: wasm });
      report.native_sha256 = sha(readFileSync(native));
      report.wasm_sha256 = sha(wasm);
    }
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
      if (interrupts) await interrupts.check();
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
        const bytes = readFileSync(confined(inputs, item.path));
        const requestSha = sha(bytes);
        assert.equal(
          requestSha,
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
        row.request_sha256 = requestSha;
        retain(prefix + '-request', request);
        function command(command, args, name) {
          const isBatch = process.platform === 'win32' && /\.(cmd|bat)$/i.test(command);
          const result = spawnSync(
            isBatch ? process.env.ComSpec || 'cmd.exe' : command,
            isBatch ? ['/d', '/c', command, ...args] : args,
            {
              cwd: inputs,
              env: { ...process.env, ENGINE_CLI_COMPACT: '1' },
              encoding: release ? 'buffer' : 'utf8',
              timeout,
              maxBuffer: MAX_COMMAND_BYTES,
            },
          );
          writeFileSync(join(output, name + '.stderr.log'), result.stderr ?? '');
          const failure = commandFailure(result, {
            label: 'Native',
            name,
            timeout,
            maxBuffer: MAX_COMMAND_BYTES,
          });
          const path = join(output, name + '.json');
          // Preserve raw stdout, even on a timeout or crash. Existing tools
          // and commandFailure point to a plain JSON file on these failures.
          let evidence = path;
          if (release && !failure) {
            evidence = snapshots.writeBytes(path, result.stdout);
            row[args[0] === 'world' ? 'world_reply_sha256' : 'native_reply_sha256'] = sha(
              result.stdout,
            );
          } else writeFileSync(path, result.stdout ?? '');
          if (failure) {
            const { message, ...exit } = failure;
            row.native_exit = {
              command: name,
              ...exit,
              stdout_bytes: Buffer.byteLength(result.stdout ?? ''),
            };
            if (release && failure.cause === 'exit_status') {
              let reply;
              try {
                reply = JSON.parse(result.stdout);
              } catch {
                // Invalid or partial stdout retains the process-level diagnostic.
              }
              if (reply?.error || reply?.result?.passed === false)
                throw nativeProofFailure(reply, name, result.status, evidence);
            }
            throw new Error(message);
          }
          const value = JSON.parse(result.stdout);
          if (release && (value?.ok !== true || !value.result || value.result.passed === false))
            throw nativeProofFailure(value, name, result.status, evidence);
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
                inputs,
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
        if (interrupts) await interrupts.check();
        phase('scene');
        let source, sourceBytes, world;
        if (request.mode === 'session') {
          retain(prefix + '-world-request', { path: request.path, op: 'bundle' });
          world = command(
            native,
            [
              'world',
              '--project',
              inputs,
              '--request',
              join(output, prefix + '-world-request.json'),
            ],
            prefix + '-world',
          );
          source = JSON.stringify(world.bundle);
        } else {
          assert(!request.mode || request.mode === 'scene', 'Unknown scenario mode');
          sourceBytes = readFileSync(confined(inputs, request.path));
          source = sourceBytes.toString('utf8');
        }
        if (release) {
          verifyReleaseScenario(build, observed, request, world, (path) =>
            sha(
              sourceBytes && path === request.path
                ? sourceBytes
                : readFileSync(confined(inputs, path)),
            ),
          );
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
            (name, value) => {
              if (release && name === 'wasm-save') {
                snapshots.writeBytes(
                  join(output, prefix + '-wasm-save.json'),
                  Buffer.from(JSON.stringify(value)),
                );
              } else retain(prefix + '-' + name, value);
            },
            { mode, publication: release?.build.provenance },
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
    if (release) {
      await interrupts.check();
      await release.verify();
      await interrupts.check();
    }
    report.passed = true;
  } catch (error) {
    report.error = String(error);
    process.exitCode = 1;
  } finally {
    try {
      release?.dispose();
    } catch (error) {
      report.passed = false;
      report.cleanup_error = String(error);
      report.error ??= report.cleanup_error;
      process.exitCode = 1;
    } finally {
      interrupts?.dispose();
      if (interrupts?.signal) {
        report.passed = false;
        report.interrupted = interrupts.signal;
        process.exitCode = interrupts.exitCode;
      }
    }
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
