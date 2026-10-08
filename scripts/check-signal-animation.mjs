// Complete Signal Run native/Wasm comparison at controller transitions. Requests
// are retained under a fresh evidence directory; authored project files are read-only.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { argumentsMap } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY [--project ROOT]');
const project = resolve(String(options.get('project') || resolve(root, 'examples/action-game')));
const output = resolve(String(options.get('output')));
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const save = (name, data) =>
  writeFileSync(resolve(output, name), JSON.stringify(data, null, 2) + '\n');
const envelope = JSON.parse(
  execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project], {
    encoding: 'utf8',
    maxBuffer: 4 * 1024 * 1024,
  }),
);
assert.equal(envelope.ok, true);
const build = envelope.result;
assert.equal(build.status, 'ready');
assert.equal(build.stale, false, 'Build Signal Run before controller conformance');
const sourcePath = resolve(project, 'scenes/main.scene.json');
const source = readFileSync(sourcePath, 'utf8');
const wasmPath = resolve(build.web, 'pkg/engine_web_bg.wasm');
assert.equal(hash(readFileSync(build.native)), build.provenance.payloads.native);
assert.equal(hash(readFileSync(wasmPath)), build.provenance.payloads.wasm);
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(build.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(wasmPath) });
const simulation = new WasmSimulation(source, 17);
const PLAYER = '30000000-0000-4000-8000-000000000001';
const RIG = '30000000-0000-4000-8000-000000000002';
const tape = [];
const state = () => JSON.parse(simulation.state_json());
const controller = (snapshot) =>
  snapshot.scene.entities[RIG].components['engine.animation_controller_state@1'];
const motor = (snapshot) => snapshot.scene.entities[PLAYER].components['engine.character_motor@1'];
const report = {
  format: 'signal-animation-controller-conformance-v1',
  started_at: new Date().toISOString(),
  passed: false,
  build_id: build.build_id,
  source_hash: build.source_hash,
  scene_sha256: hash(source),
  seed: 17,
  scope:
    'Complete native/Wasm snapshots at each named controller phase. Save continuations compare complete uninterrupted/restored Wasm snapshots and checkpoint bytes; native restored continuations are covered separately by the engine fixture.',
  comparisons: [],
  saves: [],
};
function step(actions = {}) {
  const frame = { actions };
  simulation.action_step(1, JSON.stringify(frame));
  tape.push(frame);
  return state();
}
function advance(ticks, actions = {}) {
  let snapshot;
  for (let tick = 0; tick < ticks; tick++) snapshot = step(actions);
  return snapshot;
}
function until(predicate, label) {
  let snapshot;
  for (let tick = 0; tick < 180; tick++) {
    snapshot = step();
    if (predicate(snapshot)) return snapshot;
  }
  throw new Error(
    `Timed out awaiting ${label}: ${JSON.stringify({ tick: snapshot.tick, controller: controller(snapshot), motor: motor(snapshot) })}`,
  );
}
function compare(label, expected) {
  const snapshot = state();
  assert.equal(controller(snapshot).state, expected);
  const request = {
    path: 'scenes/main.scene.json',
    ticks: tape.length,
    seed: 17,
    actions: tape,
    assertions: [
      {
        path: `/scene/entities/${RIG}/components/engine.animation_controller_state@1/state`,
        op: 'eq',
        value: expected,
      },
    ],
  };
  const requestPath = resolve(output, `${label}.request.json`);
  save(`${label}.request.json`, request);
  const response = JSON.parse(
    execFileSync(build.native, ['scenario', '--project', project, '--request', requestPath], {
      encoding: 'utf8',
      timeout: 120000,
      maxBuffer: 64 * 1024 * 1024,
    }),
  );
  save(`${label}.native.json`, response);
  save(`${label}.wasm.json`, snapshot);
  assert.equal(response.ok, true, JSON.stringify(response));
  assert.equal(response.result.passed, true, JSON.stringify(response.result.assertions));
  assert.deepEqual(
    snapshot,
    response.result.snapshot,
    `${label}: complete native/Wasm snapshot differs`,
  );
  report.comparisons.push({
    label,
    state: expected,
    tick: snapshot.tick,
    state_hash: snapshot.state_hash,
  });
  save('report.json', report);
}
function saveContinuation(label) {
  const saved = simulation.save_game(label);
  const before = state(),
    checkpoint = simulation.checkpoint_json();
  const restored = simulation.saved_candidate(saved);
  const trace = [];
  try {
    assert.deepEqual(JSON.parse(restored.state_json()), before);
    assert.equal(restored.checkpoint_json(), checkpoint);
    for (let tick = 0; tick < 80; tick++) {
      const input = JSON.stringify({
        actions: { move_x: tick < 10 ? -0.4 : 0, jump: tick === 60 ? 1 : 0 },
      });
      simulation.action_step(1, input);
      restored.action_step(1, input);
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        state(),
        `${label}: complete restored state at ${tick}`,
      );
      assert.equal(
        restored.checkpoint_json(),
        simulation.checkpoint_json(),
        `${label}: checkpoint bytes at ${tick}`,
      );
      trace.push({ tick: state().tick, state_hash: state().state_hash });
    }
    const continued = state();
    simulation.load_game(saved);
    assert.deepEqual(state(), before);
    assert.equal(simulation.checkpoint_json(), checkpoint);
    save(`${label}.save.json`, { saved_state: before, continued_state: continued, trace });
    report.saves.push({ label, tick: before.tick, continuation_ticks: trace.length });
  } finally {
    restored.free();
  }
}
try {
  advance(5);
  compare('idle', 'idle');
  advance(12, { move_x: -1 });
  compare('walk', 'locomotion');
  advance(9, { move_x: -1, sprint: 1 });
  compare('sprint', 'sprint');
  step({ jump: 1 });
  compare('jump', 'jump');
  saveContinuation('jump');
  until((snapshot) => !motor(snapshot).grounded && motor(snapshot).vertical_velocity < 0, 'fall');
  compare('fall', 'fall');
  until((snapshot) => motor(snapshot).grounded, 'landing');
  compare('land', 'land');
  step({ attack: 1 });
  compare('pulse-interruption', 'pulse');
  saveContinuation('pulse-interruption');
  advance(45);
  compare('idle-after-pulse', 'idle');
  assert.equal(
    hash(readFileSync(sourcePath)),
    report.scene_sha256,
    'Authored source changed during acceptance',
  );
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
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
