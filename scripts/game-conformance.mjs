// Single-scene game probes share publication, replay and save checks.
// Their action tapes and expected components belong in the callers.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { realpath } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { argumentsMap } from './performance-browser.mjs';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import { componentReader, snapshotWriter } from './verification-snapshots.mjs';
import { initVerifiedBindings, verifyBuildPublication } from './verify-build-publication.mjs';
import { mismatchValue, same } from './verify-simulation.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');

// A failed assertion exits with status 1 and a valid, often large, JSON reply.
// Persist that evidence before surfacing the first failure to the caller.
export function runProofCommand(binary, args, { label, record, maxBuffer = 64 * 1024 * 1024 }) {
  const child = spawnSync(binary, args, { encoding: 'utf8', timeout: 120000, maxBuffer });
  if (child.error) throw child.error;
  if (child.signal) throw new Error(`${label} stopped by ${child.signal}`);
  let reply;
  try {
    reply = JSON.parse(child.stdout);
  } catch {
    throw new Error(
      `${label} returned invalid JSON (exit ${child.status}). ${child.stderr.slice(0, 1024)}`,
    );
  }
  const evidence = record?.(reply);
  const result = reply?.result;
  if (child.status !== 0 || reply?.ok !== true || !result || result.passed === false) {
    // A runtime fault marks every assertion failed, including goals whose
    // values still match. Show the cause before looking for a failed goal.
    const cause = reply?.error ?? result?.fault;
    const failed =
      !cause && Array.isArray(result?.assertions)
        ? result.assertions.find((item) => item?.passed === false)
        : undefined;
    // Put the pointer and operator ahead of possibly large expected/actual
    // JSON values so the bounded diagnostic still identifies the failed goal.
    const detail = failed
      ? { path: failed.path, op: failed.op, expected: failed.expected, ...failed }
      : (cause ?? result?.failure ?? 'Missing passing result');
    const summary = JSON.stringify(detail).slice(0, 1024);
    const error = new Error(
      `${label} failed (exit ${child.status}). ${summary}${evidence ? ' See ' + evidence : ''}`,
    );
    error.diagnostic = failed
      ? {
          code: 'scenario_assertion_failed',
          path: failed.path?.slice(0, 1024),
          path_truncated: failed.path?.length > 1024,
          op: failed.op,
          expected: mismatchValue(failed, '/expected'),
          actual:
            failed.actual_exists === false ? { exists: false } : mismatchValue(failed, '/actual'),
          evidence,
        }
      : { code: cause?.code ?? 'native_command_failed', summary, evidence };
    throw error;
  }
  return { result, evidence };
}

export async function loadGamePublication(project) {
  const { result } = runProofCommand(
    resolve(root, 'target/debug/engine'),
    ['--compact', 'build-status', '--project', project],
    { label: 'build-status', maxBuffer: 4 * 1024 * 1024 },
  );
  return loadSelectedGame(project, result);
}

// Status establishes source freshness only. An older JS binding can still
// initialize the same Wasm and silently force a full-snapshot fallback.
export async function loadSelectedGame(project, build) {
  assert.equal(build.status, 'ready');
  assert.equal(build.stale, false, 'Rebuild the project before checking conformance');
  const publication = await verifyBuildPublication({
    projectRoot: project,
    webRoot: build.web,
    buildId: build.build_id,
  });
  assert.equal(
    await realpath(build.native),
    publication.nativePath,
    'Selected native path differs',
  );
  assert.equal(build.source_hash, publication.inputs.source_hash, 'Selected source hash differs');
  assert.deepEqual(build.identities, publication.inputs.identities, 'Selected identities differ');
  assert.deepEqual(
    build.provenance,
    publication.provenance,
    'Selected provenance differs from the publication',
  );
  assert.equal(build.profile, publication.provenance.profile, 'Selected build profile differs');
  const { WasmSimulation } = await initVerifiedBindings(publication);
  assert.equal(typeof WasmSimulation, 'function', 'Missing WasmSimulation binding');
  return { build, WasmSimulation };
}

// Reuse the verifier's bounded JSON-pointer diagnostic instead of attaching
// two entire worlds to a thrown assertion. Preserve the probes' strict
// comparison even for differences hidden by JSON (such as signed zero).
function exactState(expected, actual, label) {
  if (isDeepStrictEqual(expected, actual)) return;
  same(expected, actual, label);
  throw new Error(`${label} differs in memory despite equivalent JSON`);
}

function exactCheckpoint(expected, actual, label) {
  if (actual === expected) return;
  // checkpointOf validated the reference before the simulation advanced.
  let candidate;
  try {
    candidate = JSON.parse(actual);
  } catch {
    throw new Error(`${label} returned invalid JSON`);
  }
  same(JSON.parse(expected), candidate, label);
  throw new Error(`${label} bytes differ despite equivalent JSON`);
}

// A manifest project can select a different native worker while a long
// acceptance run is in progress. Even equal snapshots must come from the
// same simulation as the Wasm factory loaded at the start of the run.
export function assertNativeSnapshot(build, result, snapshot, label) {
  assert.equal(result.passed, true, `${label}: native scenario did not pass`);
  const identity = build.identities?.simulation ?? build.source_hash;
  assert.match(identity, /^[a-f0-9]{64}$/, 'Missing build simulation identity');
  assert.equal(result.catalog?.application_identity, identity, `${label}: wrong native simulation`);
  exactState(result.snapshot, snapshot, `${label}: complete native/Wasm snapshot differs`);
}

export function captureNativeInput({
  build,
  project,
  output,
  snapshots,
  label,
  request,
  expected,
}) {
  const path = resolve(output, `${label}.request.json`);
  writeFileSync(path, JSON.stringify(request, null, 2) + '\n', { flag: 'wx' });
  const { result, evidence } = runProofCommand(
    build.native,
    ['--compact', 'scenario', '--project', project, '--request', path],
    { label, record: (reply) => snapshots.write(resolve(output, `${label}.native.json`), reply) },
  );
  assertNativeSnapshot(build, result, expected, label);
  return evidence;
}

// A byte-for-byte match is only useful if the reference is valid JSON.
export function checkpointOf(simulation) {
  const checkpoint = simulation.checkpoint_json();
  assert.equal(typeof checkpoint, 'string');
  JSON.parse(checkpoint);
  return checkpoint;
}

// Both simulations must advance. Equal snapshots alone can hide two stalled
// simulations or a boundary that stopped consuming input before the final tick.
export function compareContinuation(
  original,
  restored,
  { label, before, checkpoint, ticks, inputAt, onCheckpoints },
) {
  assert.ok(Number.isSafeInteger(before.tick), `${label}: invalid saved tick`);
  assert.equal(before.fault, null, `${label}: fault before saving`);
  exactState(before, JSON.parse(restored.state_json()), `${label}: restored state`);
  const initial = restored.checkpoint_json();
  exactCheckpoint(checkpoint, initial, `${label}: restored checkpoint`);
  onCheckpoints?.('saved', checkpoint, initial);
  let continued = before;
  const trace = [];
  for (let tick = 0; tick < ticks; tick++) {
    const input = JSON.stringify(inputAt(tick, continued));
    original.action_step(1, input);
    restored.action_step(1, input);
    continued = JSON.parse(original.state_json());
    assert.equal(continued.tick, before.tick + tick + 1, `${label}: tick advancement at ${tick}`);
    assert.equal(continued.fault, null, `${label}: fault in continuation at ${tick}`);
    exactState(
      continued,
      JSON.parse(restored.state_json()),
      `${label}: complete restored state at ${tick}`,
    );
    const current = checkpointOf(original);
    const resumed = restored.checkpoint_json();
    exactCheckpoint(current, resumed, `${label}: checkpoint at ${tick}`);
    if (tick + 1 === ticks) onCheckpoints?.('continued', current, resumed);
    trace.push({ tick: continued.tick, state_hash: continued.state_hash });
  }
  return { saved_state: before, continued_state: continued, trace };
}

// Keep the live player on the authored tape. A second restored candidate
// would share any omissions in the save, so reconstruct the reference from
// the original scene, seed and inputs without calling a load operation.
export function replayContinuation({
  WasmSimulation,
  simulation,
  source,
  seed,
  tape,
  label,
  before,
  ticks,
  inputAt,
  onCheckpoints,
}) {
  assert.equal(before.tick, tape.length, `${label}: saved tick differs from input count`);
  const checkpoint = checkpointOf(simulation);
  const restored = simulation.saved_candidate(simulation.save_game(label));
  let original;
  try {
    original = new WasmSimulation(source, seed);
    for (const frame of tape) original.action_step(1, JSON.stringify(frame));
    exactCheckpoint(checkpoint, original.checkpoint_json(), `${label}: replay checkpoint`);
    exactState(before, JSON.parse(original.state_json()), `${label}: replay state`);
    return compareContinuation(original, restored, {
      label,
      before,
      checkpoint,
      ticks,
      inputAt,
      onCheckpoints,
    });
  } finally {
    original?.free();
    restored.free();
  }
}

// Reload the original so the next authored input continues the original tape.
export function verifyContinuation(simulation, label, ticks, actionsAt = () => ({})) {
  const saved = simulation.save_game(label);
  const before = JSON.parse(simulation.state_json());
  const checkpoint = checkpointOf(simulation);
  const restored = simulation.saved_candidate(saved);
  try {
    const evidence = compareContinuation(simulation, restored, {
      label,
      before,
      checkpoint,
      ticks,
      inputAt: (tick) => ({ actions: actionsAt(tick) }),
    });
    simulation.load_game(saved);
    exactState(before, JSON.parse(simulation.state_json()), `${label}: reloaded state`);
    exactCheckpoint(checkpoint, simulation.checkpoint_json(), `${label}: reloaded checkpoint`);
    return evidence;
  } finally {
    restored.free();
  }
}

export async function runSceneCheck({ format, scene, scope }, exercise) {
  const options = argumentsMap();
  const snapshots = snapshotWriter(options);
  assert.ok(
    options.has('output'),
    'Use --output NEW_DIRECTORY [--project ROOT] [--gzip-snapshots]',
  );
  const project = resolve(String(options.get('project') || resolve(root, 'examples/action-game')));
  const output = resolve(String(options.get('output')));
  mkdirSync(dirname(output), { recursive: true });
  mkdirSync(output, { recursive: false });
  function save(name, data) {
    const path = resolve(output, name);
    writeFileSync(path, JSON.stringify(data, null, 2) + '\n');
    return path;
  }

  const { build, WasmSimulation } = await loadGamePublication(project);
  const sourcePath = resolve(project, scene);
  const source = readFileSync(sourcePath, 'utf8');
  const tape = [];
  const readers = [];
  const report = {
    format,
    started_at: new Date().toISOString(),
    passed: false,
    build_id: build.build_id,
    source_hash: build.source_hash,
    scene_sha256: hash(source),
    seed: 17,
    scope,
    snapshot_storage: snapshots.stats,
    component_observations: {},
    comparisons: [],
    saves: [],
  };
  const simulation = new WasmSimulation(source, report.seed);
  function component(entity, name) {
    const reader = componentReader(simulation, entity, name);
    readers.push(reader);
    const path = `/scene/entities/${entity}/components/${name}`;
    report.component_observations[path] = reader.stats;
    return { ...reader, path };
  }
  function step(actions = {}) {
    const frame = { actions };
    simulation.action_step(1, JSON.stringify(frame));
    tape.push(frame);
  }
  function advance(ticks, actions = {}) {
    for (let tick = 0; tick < ticks; tick++) step(actions);
  }
  function until(reader, predicate, label, limit) {
    let value;
    for (let tick = 0; tick < limit; tick++) {
      step();
      value = reader.read();
      if (predicate(value)) return;
    }
    throw new Error(`Timed out awaiting ${label} at tick ${tape.length}: ${JSON.stringify(value)}`);
  }
  function restart() {
    simulation.load_scene(source);
    tape.length = 0;
  }
  function compare(label, reader, field, expected) {
    const snapshot = JSON.parse(simulation.state_json());
    for (const observed of readers) observed.check(snapshot);
    const value = reader.fromSnapshot(snapshot);
    assert.equal(value[field], expected);
    const request = {
      path: scene,
      ticks: tape.length,
      seed: report.seed,
      actions: tape,
      assertions: [{ path: reader.path + '/' + field, op: 'eq', value: expected }],
    };
    const wasm = snapshots.write(resolve(output, `${label}.wasm.json`), snapshot);
    const native = captureNativeInput({
      build,
      project,
      output,
      snapshots,
      label,
      request,
      expected: snapshot,
    });
    report.comparisons.push({
      label,
      native,
      wasm,
      [field]: expected,
      tick: snapshot.tick,
      state_hash: snapshot.state_hash,
    });
    save('report.json', report);
    return value;
  }
  function saveContinuation(label, ticks, actionsAt) {
    const evidence = verifyContinuation(simulation, label, ticks, actionsAt);
    const path = snapshots.write(resolve(output, `${label}.save.json`), evidence);
    report.saves.push({
      label,
      path,
      tick: evidence.saved_state.tick,
      continuation_ticks: evidence.trace.length,
    });
  }
  try {
    assertLoadedApplicationIdentity(
      JSON.parse(simulation.catalog_json()).application_identity,
      build,
    );
    exercise({ component, step, advance, until, restart, compare, saveContinuation });
    assert.equal(
      hash(readFileSync(sourcePath)),
      report.scene_sha256,
      'Authored source changed during acceptance',
    );
    report.passed = true;
  } catch (error) {
    report.failure = String(error.stack || error);
    if (error.diagnostic) report.diagnostic = error.diagnostic;
  } finally {
    simulation.free();
    report.completed_at = new Date().toISOString();
    save('report.json', report);
  }
  console.log(
    JSON.stringify(
      {
        passed: report.passed,
        report: resolve(output, 'report.json'),
        comparisons: report.comparisons.length,
        saves: report.saves.length,
      },
      null,
      2,
    ),
  );
  if (!report.passed) process.exitCode = 1;
}
