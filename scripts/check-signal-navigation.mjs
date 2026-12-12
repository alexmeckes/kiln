// Complete Signal Run navigation native/Wasm comparisons. Requests
// are retained under a fresh evidence directory; authored project files are read-only.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { argumentsMap } from './performance-browser.mjs';
import { snapshotWriter } from './verification-snapshots.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
const snapshots = snapshotWriter(options);
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY [--project ROOT] [--gzip-snapshots]');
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
assert.equal(build.stale, false, 'Build Signal Run before navigation conformance');
const sourcePath = resolve(project, 'scenes/navigation.scene.json');
const source = readFileSync(sourcePath, 'utf8');
const wasmPath = resolve(build.web, 'pkg/engine_web_bg.wasm');
assert.equal(hash(readFileSync(build.native)), build.provenance.payloads.native);
assert.equal(hash(readFileSync(wasmPath)), build.provenance.payloads.wasm);
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(build.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(wasmPath) });
const simulation = new WasmSimulation(source, 17);
const ACTOR = '30000000-0000-4000-8000-000000000980';
const tape = [];
const state = () => JSON.parse(simulation.state_json());
const navigation = (snapshot) =>
  snapshot.scene.entities[ACTOR].components['engine.navigation_agent_state@1'];
const report = {
  format: 'signal-navigation-conformance-v1',
  started_at: new Date().toISOString(),
  passed: false,
  build_id: build.build_id,
  source_hash: build.source_hash,
  scene_sha256: hash(source),
  seed: 17,
  scope:
    'Complete native/Wasm snapshots at detour, arrival, return, unreachable and blocked states. Save continuation compares full uninterrupted/restored Wasm snapshots and checkpoint bytes; native restored continuation is also covered by the game test.',
  snapshot_storage: snapshots.stats,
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
function until(status, label, limit = 600) {
  let snapshot;
  for (let tick = 0; tick < limit; tick++) {
    snapshot = step();
    if (navigation(snapshot).status === status) return snapshot;
  }
  throw new Error(
    `Timed out awaiting ${label}: ${JSON.stringify({ tick: snapshot.tick, navigation: navigation(snapshot) })}`,
  );
}
function restartFixture() {
  simulation.load_scene(source);
  tape.length = 0;
}
function compare(label, expected) {
  const snapshot = state();
  assert.equal(navigation(snapshot).status, expected);
  const request = {
    path: 'scenes/navigation.scene.json',
    ticks: tape.length,
    seed: 17,
    actions: tape,
    assertions: [
      {
        path: `/scene/entities/${ACTOR}/components/engine.navigation_agent_state@1/status`,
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
  const native = snapshots.write(resolve(output, `${label}.native.json`), response);
  const wasm = snapshots.write(resolve(output, `${label}.wasm.json`), snapshot);
  assert.equal(response.ok, true, JSON.stringify(response));
  assert.equal(response.result.passed, true, JSON.stringify(response.result.assertions));
  assert.deepEqual(
    snapshot,
    response.result.snapshot,
    `${label}: complete native/Wasm snapshot differs`,
  );
  report.comparisons.push({
    label,
    native,
    wasm,
    status: expected,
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
    for (let tick = 0; tick < 120; tick++) {
      const input = JSON.stringify({ actions: {} });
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
    const path = snapshots.write(resolve(output, `${label}.save.json`), {
      saved_state: before,
      continued_state: continued,
      trace,
    });
    report.saves.push({ label, path, tick: before.tick, continuation_ticks: trace.length });
  } finally {
    restored.free();
  }
}
try {
  step({ nav_detour: 1 });
  advance(79);
  compare('halfway-detour', 'following');
  assert.ok(navigation(state()).route.waypoints.length > 2);
  saveContinuation('halfway-detour');
  until('arrived', 'detour arrival');
  compare('detour-arrived', 'arrived');
  step({ nav_return: 1 });
  until('arrived', 'home arrival');
  compare('returned-home', 'arrived');
  restartFixture();
  step({ nav_unreachable: 1 });
  compare('disconnected-island', 'unreachable');
  assert.equal(navigation(state()).route.status, 'disconnected');
  restartFixture();
  step({ nav_block: 1 });
  step({ nav_detour: 1 });
  until('blocked', 'bounded physical blockage');
  compare('physical-blocked', 'blocked');
  assert.ok(navigation(state()).replan_count <= 2);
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
