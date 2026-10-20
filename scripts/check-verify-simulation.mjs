// Negative controls for the comparison harness. Real native/Wasm proofs are separate.
import assert from 'node:assert/strict';
import { same, replayCase, verifySuiteSources } from './verify-simulation.mjs';
import { mkdtempSync, writeFileSync, readFileSync, rmSync, realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
const request = {
  ticks: 4,
  checkpoint_at: 2,
  seed: 1,
  actions: [
    { actions: { move: 1 } },
    { actions: { move: 2 } },
    { actions: { move: 3 } },
    { actions: { move: 4 } },
  ],
};
class Simulation {
  constructor() {
    this.n = 0;
    this.tick = 0;
  }
  action_step(_, input) {
    this.n += JSON.parse(input).actions.move ?? 0;
    this.tick++;
  }
  state_json() {
    return JSON.stringify({ tick: this.tick, resources: { n: this.n } });
  }
  save_game() {
    return this.state_json();
  }
  saved_candidate(json) {
    const saved = JSON.parse(json),
      copy = new this.constructor();
    copy.n = saved.resources.n;
    copy.tick = saved.tick;
    return copy;
  }
  free() {}
}
const snapshot = { tick: 4, resources: { n: 10 } },
  saved = { tick: 2, resources: { n: 3 } };
const native = {
  passed: true,
  snapshot,
  continuation: { passed: true, checkpoint_at: 2, save: saved, restored_snapshot: snapshot },
};
assert(replayCase(Simulation, '{}', request, native, () => {}).passed);
const retained = [];
assert.throws(
  () =>
    same({ nested: { 'x/y': 1 } }, { nested: { 'x/y': 1.0000001 } }, 'negative', (name) =>
      retained.push(name),
    ),
  /\/nested\/x~1y/,
);
assert.equal(retained.length, 2);
same({ x: 0 }, { x: -0 }, 'JSON numeric equality');
for (const changed of [
  { ...native, passed: false },
  { ...native, continuation: { ...native.continuation, passed: false } },
  { ...native, snapshot: { ...snapshot, tick: 3 } },
  { ...native, continuation: { ...native.continuation, save: { ...saved, resources: { n: 7 } } } },
]) {
  assert.throws(() => replayCase(Simulation, '{}', request, changed, () => {}));
}
class DivergentRestore extends Simulation {
  saved_candidate(json) {
    const copy = super.saved_candidate(json);
    copy.corrupt = true;
    return copy;
  }
  action_step(...args) {
    super.action_step(...args);
    if (this.corrupt) this.n++;
  }
}
assert.throws(
  () => replayCase(DivergentRestore, '{}', request, native, () => {}),
  /continuation.*mismatch/,
);
// Exercise the command boundary, including a failure after the old eight-case
// cutoff. Fake runtimes test evidence handling; actual engine parity is separate.
const root = realpathSync(mkdtempSync(join(tmpdir(), 'verify-suite-')));
try {
  const sha = (value) => createHash('sha256').update(value).digest('hex');
  const manifest = 'declared thirteen-case fixture';
  writeFileSync(join(root, 'engine.toml'), manifest);
  writeFileSync(join(root, 'scene.json'), '{}');
  const suite = {
    suite_id: 'thirteen',
    manifest_revision: sha(manifest),
    case_count: 13,
    cases: [],
  };
  for (let i = 0; i < 13; i++) {
    const source = JSON.stringify({ ...request, path: 'scene.json' });
    writeFileSync(join(root, `test-${i}.json`), source);
    suite.cases.push({ path: `test-${i}.json`, revision: sha(source) });
  }
  verifySuiteSources(root, suite);
  writeFileSync(join(root, 'test-12.json'), '{}');
  assert.throws(() => verifySuiteSources(root, suite), /test-12.json changed/);
  writeFileSync(join(root, 'test-12.json'), readFileSync(join(root, 'test-0.json')));
  writeFileSync(join(root, 'engine.toml'), manifest + '\n');
  assert.throws(() => verifySuiteSources(root, suite), /engine.toml changed/);
  writeFileSync(join(root, 'engine.toml'), manifest);
  const { mkdirSync } = await import('node:fs');
  mkdirSync(join(root, 'web/pkg'), { recursive: true });
  writeFileSync(join(root, 'web/pkg/package.json'), '{"type":"module"}');
  writeFileSync(
    join(root, 'web/pkg/engine_web.js'),
    `export ${Simulation.toString()}\nexport {Simulation as WasmSimulation}; export function initSync() {}`,
  );
  writeFileSync(join(root, 'web/pkg/engine_web_bg.wasm'), 'fixture');
  writeFileSync(
    join(root, 'native'),
    `#!/usr/bin/env node\nconsole.log(JSON.stringify(${JSON.stringify({ ok: true, result: native })}));\n`,
    { mode: 0o755 },
  );
  writeFileSync(
    join(root, 'build.json'),
    JSON.stringify({
      result: {
        profile: 'dev',
        status: 'ready',
        stale: false,
        build_id: 'fixture',
        native: 'native',
        web: 'web',
      },
    }),
  );
  writeFileSync(join(root, 'suite.json'), JSON.stringify({ result: suite }));
  const run = (name) =>
    spawnSync(
      process.execPath,
      [
        new URL('./verify-simulation.mjs', import.meta.url).pathname,
        '--project',
        root,
        '--output',
        join(root, name),
        '--build',
        join(root, 'build.json'),
        '--suite',
        join(root, 'suite.json'),
      ],
      { encoding: 'utf8' },
    );
  let result = run('success');
  assert.equal(result.status, 0, result.stdout + result.stderr);
  let report = JSON.parse(readFileSync(join(root, 'success/report.json')));
  assert.equal(report.cases.length, 13);
  assert.deepEqual(report.not_run, []);
  assert(report.cases.every((row) => row.passed && row.seconds >= 0 && row.replay_seconds >= 0));
  const events = result.stderr.trim().split('\n').map(JSON.parse);
  assert.equal(events.filter((e) => e.status === 'passed').length, 13);
  assert(
    events.some((e) => e.index === 13 && e.total === 13 && e.stage === 'wasm_parity_and_saves'),
  );
  // A changed final scenario is never silently accepted, even with a stale pin.
  writeFileSync(join(root, 'test-12.json'), '{}');
  result = run('conflict');
  assert.notEqual(result.status, 0);
  report = JSON.parse(readFileSync(join(root, 'conflict/report.json')));
  assert.match(report.error, /test-12.json changed/);
  assert.equal(report.passed, false);
  writeFileSync(join(root, 'test-12.json'), readFileSync(join(root, 'test-0.json')));
  const bad = JSON.stringify({ ...request, path: 'scene.json', seed: 2 ** 32 });
  writeFileSync(join(root, 'test-9.json'), bad);
  suite.cases[9].revision = sha(bad);
  writeFileSync(join(root, 'suite.json'), JSON.stringify({ result: suite }));
  result = run('late-failure');
  assert.notEqual(result.status, 0);
  report = JSON.parse(readFileSync(join(root, 'late-failure/report.json')));
  assert.equal(report.cases.length, 10);
  assert.equal(report.cases[9].passed, false);
  assert.match(report.error, /test-9.json \(source\)/);
  assert.equal(report.not_run.length, 3);
} finally {
  rmSync(root, { recursive: true, force: true });
}
console.log(
  'Simulation verifier: successful replay, native failure, mismatched state, corrupt save, divergent continuation and exact mismatch evidence passed.',
);

// Holds are expanded before replay, and each restored runtime maps raw samples
// itself. These negative controls catch a verifier that reuses live mapped input.
const { expandScenarioInputs } = await import('./scenario-inputs.mjs');
const logicalHold = expandScenarioInputs({
  ticks: 3,
  actions: [{ actions: { move: 1 }, messages: [{ channel: 'x' }], hold: 3 }],
});
assert.equal(logicalHold.actions[0].messages.length, 1);
assert.deepEqual(logicalHold.actions[1].messages, []);
assert.equal(logicalHold.actions.length, 3);
const physicalRequest = {
  ticks: 4,
  checkpoint_at: 2,
  device_inputs: [{ sample: { keys: ['KeyD'], wheel: 2 }, hold: 3 }],
};
const physicalTape = expandScenarioInputs(physicalRequest);
assert.equal(physicalTape.device_inputs[0].wheel, 2);
assert.equal(physicalTape.device_inputs[1].wheel, 0);
assert.deepEqual(physicalTape.device_inputs[2].keys, ['KeyD']);
assert.throws(() => expandScenarioInputs({ ...physicalRequest, actions: [{ actions: {} }] }));
assert.throws(() => expandScenarioInputs({ ticks: 2, actions: [{ actions: {}, hold: 3 }] }));
class DeviceSimulation extends Simulation {
  map_input(input) {
    const sample = JSON.parse(input);
    return JSON.stringify({
      actions: { move: sample.keys?.includes('KeyD') ? (this.tick < 2 ? 1 : -1) : 0 },
    });
  }
}
const deviceSnapshot = { tick: 4, resources: { n: 1 } };
const deviceNative = {
  passed: true,
  snapshot: deviceSnapshot,
  continuation: {
    passed: true,
    checkpoint_at: 2,
    save: { tick: 2, resources: { n: 2 } },
    restored_snapshot: deviceSnapshot,
  },
};
assert(replayCase(DeviceSimulation, '{}', physicalRequest, deviceNative, () => {}).passed);
class BadDeviceRestore extends DeviceSimulation {
  saved_candidate(json) {
    const copy = super.saved_candidate(json);
    copy.bad = true;
    return copy;
  }
  map_input(input) {
    return this.bad ? JSON.stringify({ actions: { move: 1 } }) : super.map_input(input);
  }
}
assert.throws(
  () => replayCase(BadDeviceRestore, '{}', physicalRequest, deviceNative, () => {}),
  /continuation.*mismatch/,
);
