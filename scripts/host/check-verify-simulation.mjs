// Negative controls for the comparison harness. Real native/Wasm proofs are separate.
import assert from 'node:assert/strict';
import {
  same,
  commandFailure,
  replayCase,
  replayOptions,
  resolvedReplayRequest,
  verifySuiteSources,
} from '../verify-simulation.mjs';
import { verifyReleaseScenario } from '../dev/release-replay.mjs';
import { mkdtempSync, writeFileSync, readFileSync, rmSync, realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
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
  action_step(ticks, input) {
    this.n += ticks * (JSON.parse(input).actions.move ?? 0);
    this.tick += ticks;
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

// A transient divergence can disappear before the final snapshot. Check the
// complete original trace and compare both restored candidates independently.
{
  const rules = [{ name: 'bounded', check: { path: '/tick', op: 'lte', value: 4 } }];
  const tape = { ...request, invariants: rules };
  const hash = (tick, n) =>
    createHash('sha256')
      .update(JSON.stringify([tick, n]))
      .digest('hex');
  const trace = createHash('sha256');
  for (const [tick, n] of [0, 1, 3, 6, 10].entries()) trace.update(hash(tick, n));
  const report = {
    ...native,
    invariants: { rules: 1, passed: true, boundaries: 5, state_trace_sha256: trace.digest('hex') },
    continuation: { ...native.continuation, invariant_states_match: true },
  };
  class Traced extends Simulation {
    state_hash() {
      return hash(this.tick, this.n);
    }
  }
  class WrongFrame extends Traced {
    state_hash() {
      return this.tick === 1 ? hash(1, 99) : super.state_hash();
    }
  }
  class WrongRestore extends Traced {
    saved_candidate(json) {
      const copy = super.saved_candidate(json);
      copy.state_hash = () => (copy.tick === 3 ? hash(3, 99) : hash(copy.tick, copy.n));
      return copy;
    }
  }
  const run = (type, evidence) => replayCase(type, '{}', tape, evidence, () => {});
  assert.equal(run(Traced, report).invariant_boundaries, 5);
  assert.throws(() => run(Traced, native), /invariant evidence/);
  assert.throws(() => run(WrongFrame, report), /invariant state history/);
  assert.throws(() => run(WrongRestore, report), /Invariant continuation at input 3/);
}

// A copied status or prior native receipt cannot stand in for the current
// release. The ordinary coordinator still requires its own dev build + suite.
{
  const args = ['--project', 'root', '--output', 'report'];
  const selected = [...args, '--current-release'];
  assert(replayOptions([...selected, '--gzip-snapshots']).has('gzip-snapshots'));
  for (const extra of [
    ['--build', 'status.json'],
    ['--suite', 'suite.json'],
    ['--native-evidence', 'receipt.json'],
    ['--test-evidence', 'evidence.json'],
    ['--current-release'],
    ['--gzip-snapshots', 'true'],
  ])
    assert.throws(() => replayOptions([...selected, ...extra]));
  assert.throws(() => replayOptions(args), /Missing --build/);
  assert.throws(
    () =>
      replayOptions([
        ...args,
        '--build',
        'status.json',
        '--suite',
        'suite.json',
        '--gzip-snapshots',
      ]),
    /requires --current-release/,
  );

  const hash = (path) => createHash('sha256').update(path).digest('hex');
  const identity = hash('factory');
  const build = { identities: { simulation: identity } };
  const publication = { ...build, source_hash: hash('source'), build_id: hash('release') };
  class ReleaseSimulation extends Simulation {
    catalog_json() {
      return JSON.stringify({ application_identity: identity });
    }
  }
  assert(replayCase(ReleaseSimulation, '{}', request, native, () => {}, { publication }).passed);
  assert.throws(
    () =>
      replayCase(ReleaseSimulation, '{}', request, native, () => {}, {
        publication: { ...publication, identities: { simulation: hash('other') } },
      }),
    /factory differs/,
  );
  const world = {
    world_id: 'entry',
    bundle: {},
    world_revision: hash('bundle'),
    valid: true,
    document_revision: hash('root'),
    scenes: [{ path: 'other', document_revision: hash('other') }],
  };
  const observed = {
    ...world,
    catalog: { application_identity: identity },
    requested_ticks: request.ticks,
    seed: request.seed,
    fault: null,
    state_hash: hash('snapshot'),
    snapshot: { state_hash: hash('snapshot') },
  };
  const session = { ...request, path: 'root', mode: 'session' };
  verifyReleaseScenario(build, observed, session, world, hash);
  const platform = { ...request, path: 'root', platform: { policy: {} } };
  assert.throws(
    () => verifyReleaseScenario(build, observed, platform, null, hash),
    /resolved platform input/,
  );
  const tape = { ...request, path: 'root' };
  verifyReleaseScenario(build, { ...observed, resolved_request: tape }, platform, null, hash);
  for (const change of [{ path: 'another' }, { ticks: 0 }, { seed: 8 }, { platform: {} }]) {
    assert.throws(() =>
      verifyReleaseScenario(
        build,
        { ...observed, resolved_request: { ...tape, ...change } },
        platform,
        null,
        hash,
      ),
    );
  }
  for (const change of [
    { catalog: { application_identity: hash('other') } },
    { requested_ticks: request.ticks - 1 },
    { seed: 0 },
    { fault: {} },
    { state_hash: hash('other') },
    { document_revision: hash('other') },
    { world_revision: hash('other') },
    { scenes: [] },
  ])
    assert.throws(() =>
      verifyReleaseScenario(build, { ...observed, ...change }, session, world, hash),
    );
  assert.throws(
    () =>
      verifyReleaseScenario(build, observed, session, world, (path) =>
        hash(path === 'other' ? 'changed' : path),
      ),
    /World member changed/,
  );
}
// A recorded hash mismatch must retain the runtime and the input boundary even
// when the simulation clock stands still between inputs.
{
  const actual = '1'.repeat(64);
  const expected = '0'.repeat(64);
  class PausedSimulation extends Simulation {
    action_step() {}
    state_json() {
      return JSON.stringify({ tick: 0, state_hash: actual });
    }
  }
  class DigestOnlySimulation extends PausedSimulation {
    state_hash() {
      return actual;
    }
    current_tick() {
      return 0;
    }
    state_json() {
      throw new Error('A matching or divergent digest must not transfer the full snapshot');
    }
  }
  const tape = { ...request, playtest: { hashes: [actual, expected, actual, actual, actual] } };
  const fault = { code: 'playtest_divergence', input_boundary: 1, tick: 0, expected, actual };
  for (const [runtime, observation, SimulationType] of [
    ['native', { passed: false, fault }, PausedSimulation],
    ['wasm', native, PausedSimulation],
    ['wasm', native, DigestOnlySimulation],
  ]) {
    assert.throws(
      () => replayCase(SimulationType, '{}', tape, observation, () => {}),
      (error) => {
        assert.deepEqual(error.diagnostic, {
          ...fault,
          runtime,
          message: 'Playtest divergence at input boundary 1',
        });
        return true;
      },
    );
  }
}
// A platform scenario replays the native run's resolved tape, not the authored request: the
// tape carries the moves the mock host merged in. Replaying the authored request alone
// diverges from the native snapshot.
{
  const authored = { ...request, platform: { policy: {} } };
  // The tape merges platform moves (1 + 4 + 5) into frames the authored request lacks.
  const merged = structuredClone(native);
  merged.continuation.save = { tick: 2, resources: { n: 5 } };
  merged.resolved_request = {
    ticks: 4,
    checkpoint_at: 2,
    seed: 1,
    actions: [{ actions: { move: 1 } }, { actions: { move: 4 } }, { actions: { move: 5 } }],
  };
  const replay = resolvedReplayRequest(authored, merged);
  assert.deepEqual(replay.actions, merged.resolved_request.actions);
  assert.equal(replay.checkpoint_at, authored.checkpoint_at);
  assert.equal(replay.platform, undefined);
  assert(replayCase(Simulation, '{}', replay, merged, () => {}).passed);
  assert.throws(() => replayCase(Simulation, '{}', authored, merged, () => {}), /mismatch/);
  // Without a platform section, or without a tape, the request is replayed as authored.
  assert.equal(resolvedReplayRequest(request, merged), request);
  assert.equal(resolvedReplayRequest(authored, native), authored);
  const declared = { at: 2, assertions: [{ path: '/score', op: 'eq', value: 7 }] };
  const withUi = { ...authored, ui_observations: [declared] };
  for (const ui_observations of [undefined, [], [{ ...declared, at: 1 }]]) {
    const response = {
      ...merged,
      resolved_request: { ...merged.resolved_request, ui_observations },
    };
    const effective = resolvedReplayRequest(withUi, response);
    assert.deepEqual(effective.ui_observations, [declared]);
    assert.throws(
      () => replayCase(Simulation, '{}', effective, response, () => {}),
      /UI evidence is missing/,
    );
  }
}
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
// Locations use JSON Pointer, including distinct root and empty-key paths.
function difference(expected, actual) {
  let diagnostic;
  assert.throws(
    () => same(expected, actual, 'diagnostic'),
    (error) => {
      diagnostic = error.diagnostic;
      return diagnostic?.code === 'exact_snapshot_mismatch';
    },
  );
  return diagnostic;
}
assert.equal(difference(1, 2).path, '');
assert.equal(difference({ '': 1 }, { '': 2 }).path, '/');
const escaped = difference({ 'a~/b': 1 }, { 'a~/b': 2 });
assert.equal(escaped.path, '/a~0~1b');
assert.deepEqual(escaped.expected, { exists: true, type: 'number', value: 1, truncated: false });
assert.equal(escaped.actual.value, 2);
const missing = difference({}, { x: null });
assert.deepEqual(missing.expected, { exists: false });
assert.deepEqual(missing.actual, { exists: true, type: 'null', value: null, truncated: false });
assert.deepEqual(difference({ x: null }, {}).actual, { exists: false });
assert.equal(difference([1], [1, 2]).path, '/1');
const container = difference({ x: [1, 2] }, { x: false });
assert.deepEqual(container.expected, { exists: true, type: 'array', size: 2, truncated: true });
assert.equal(container.actual.value, false);
assert.deepEqual(difference({}, 1).expected, {
  exists: true,
  type: 'object',
  size: 0,
  truncated: true,
});
const long = difference('a'.repeat(10000), 'b'.repeat(10000));
assert.equal(long.expected.value.length, 256);
assert.equal(long.expected.truncated, true);
const longPath = difference({ ['x'.repeat(2000)]: 1 }, { ['x'.repeat(2000)]: 2 });
assert.equal(longPath.path.length, 1024);
assert.equal(longPath.path_truncated, true);
assert.equal(longPath.expected.value, 1); // Resolve the complete pointer before clipping it.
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
  const nativeName = process.platform === 'win32' ? 'native.cmd' : 'native';
  const writeNative = (body) => {
    if (process.platform === 'win32') {
      const scriptPath = join(root, 'native.cjs');
      writeFileSync(scriptPath, body);
      writeFileSync(join(root, nativeName), `@"${process.execPath}" "${scriptPath}" %*\r\n`);
    } else {
      writeFileSync(join(root, nativeName), `#!/usr/bin/env node\n${body}`, { mode: 0o755 });
    }
  };
  writeNative(`console.log(JSON.stringify(${JSON.stringify({ ok: true, result: native })}));\n`);
  writeFileSync(
    join(root, 'build.json'),
    JSON.stringify({
      result: {
        profile: 'dev',
        status: 'ready',
        stale: false,
        build_id: 'fixture',
        native: nativeName,
        web: 'web',
      },
    }),
  );
  writeFileSync(join(root, 'suite.json'), JSON.stringify({ result: suite }));
  const run = (name, extra = []) =>
    spawnSync(
      process.execPath,
      [
        fileURLToPath(new URL('../verify-simulation.mjs', import.meta.url)),
        '--project',
        root,
        '--output',
        join(root, name),
        '--build',
        join(root, 'build.json'),
        '--suite',
        join(root, 'suite.json'),
        ...extra,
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
  const wrongNative = { ...native, snapshot: { ...snapshot, resources: { n: 11 } } };
  writeNative(
    `console.log(JSON.stringify(${JSON.stringify({ ok: true, result: wrongNative })}));\n`,
  );
  result = run('parity-failure');
  assert.notEqual(result.status, 0);
  report = JSON.parse(readFileSync(join(root, 'parity-failure/report.json')));
  assert.equal(report.passed, false);
  assert.equal(report.diagnostic.code, 'exact_snapshot_mismatch');
  assert.equal(report.diagnostic.comparison, 'native-wasm-final');
  assert.equal(report.diagnostic.scenario, 'test-0.json');
  assert.equal(report.diagnostic.path, '/resources/n');
  assert.equal(report.diagnostic.expected.value, 11);
  assert.equal(report.diagnostic.actual.value, 10);
  assert.deepEqual(report.cases[0].diagnostic, report.diagnostic);
  assert.deepEqual(JSON.parse(result.stdout).diagnostic, report.diagnostic);
  assert.deepEqual(
    JSON.parse(readFileSync(join(root, 'parity-failure/case-000-native-wasm-final-expected.json'))),
    wrongNative.snapshot,
  );
  writeNative(`console.log(JSON.stringify(${JSON.stringify({ ok: true, result: native })}));\n`);
  // A native child killed by a signal or past the verifier timeout is named, not `null !== 0`.
  const failOpts = { label: 'Native', name: 'case-001-native', timeout: 3600000, maxBuffer: 1000 };
  assert.equal(commandFailure({ status: 0 }, failOpts), null);
  for (const [result, cause, text] of [
    [
      { status: null, signal: 'SIGTERM' },
      'external_signal',
      'terminated by SIGTERM from outside the verifier',
    ],
    [
      { status: null, signal: 'SIGKILL' },
      'external_signal',
      'terminated by SIGKILL from outside the verifier',
    ],
    [{ status: null, signal: 'SIGABRT' }, 'crash_signal', 'crashed with SIGABRT'],
    [
      { status: null, signal: 'SIGTERM', error: { code: 'ETIMEDOUT' } },
      'verifier_timeout',
      '3600000 ms',
    ],
    [
      { status: null, signal: 'SIGTERM', error: { code: 'ENOBUFS' } },
      'verifier_output_limit',
      '1000 bytes',
    ],
    [
      {
        status: null,
        signal: null,
        error: Object.assign(new Error('spawn x ENOENT'), { code: 'ENOENT' }),
      },
      'spawn_error',
      'spawn x ENOENT',
    ],
    [{ status: 3, signal: null }, 'exit_status', 'exited with status 3'],
  ]) {
    const failure = commandFailure(result, failOpts);
    assert.equal(failure.cause, cause);
    assert(failure.message.startsWith('Native command failed; inspect case-001-native.json'));
    assert(failure.message.includes(text), failure.message);
  }
  if (process.platform !== 'win32') {
    writeNative('process.kill(process.pid, "SIGTERM");\n');
    result = run('external-signal');
    assert.notEqual(result.status, 0);
    report = JSON.parse(readFileSync(join(root, 'external-signal/report.json')));
    assert.match(
      report.error,
      /test-0\.json \(native\).*terminated by SIGTERM from outside the verifier/s,
    );
    assert.deepEqual(report.cases[0].native_exit, {
      command: 'case-000-native',
      cause: 'external_signal',
      status: null,
      signal: 'SIGTERM',
      error: null,
      stdout_bytes: 0,
    });
    assert.equal(report.cases.length, 1);
  }
  writeNative('setTimeout(() => {}, 1000);\n');
  result = run('verifier-timeout', ['--timeout-ms', '300']);
  assert.notEqual(result.status, 0);
  report = JSON.parse(readFileSync(join(root, 'verifier-timeout/report.json')));
  assert.equal(report.cases[0].native_exit.cause, 'verifier_timeout');
  assert.match(report.error, /exceeded the verifier's 300 ms timeout/);
  writeNative(`console.log(JSON.stringify(${JSON.stringify({ ok: true, result: native })}));\n`);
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
  rmSync(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
}
console.log(
  'Simulation verifier: successful replay, native failure, mismatched state, corrupt save, divergent continuation, exact mismatch evidence, and native signal and timeout classification passed.',
);

// Holds are expanded before replay, and each restored runtime maps raw samples
// itself. These negative controls catch a verifier that reuses live mapped input.
const { expandScenarioInputs } = await import('../dev/scenario-inputs.mjs');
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

// Live UI evidence is tied to input boundaries, including repeated paused ticks.
// This stub tests verifier coverage and evidence integrity, not the Rust solver.
function uiLayout(snapshot, query) {
  return {
    viewport: query.viewport.map(Math.fround),
    routing: { scopes: [] },
    elements: {
      counter: { text: String(snapshot.resources.n), visible: !snapshot.paused },
      scroll: { scroll: query.scroll.scroll ?? [0, 0] },
    },
    focus_order: [],
    diagnostics: [],
  };
}
class UiSimulation extends Simulation {
  static owners = [];
  constructor() {
    super();
    this.paused = false;
    this.queries = [];
    UiSimulation.owners.push(this);
  }
  set_player_paused(paused) {
    this.paused = paused;
  }
  action_step(...args) {
    if (!this.paused) super.action_step(...args);
  }
  state_json() {
    return JSON.stringify({ ...JSON.parse(super.state_json()), paused: this.paused });
  }
  saved_candidate(json) {
    const candidate = super.saved_candidate(json);
    candidate.paused = JSON.parse(json).paused;
    candidate.restored = true;
    return candidate;
  }
  ui_layout(json) {
    this.queries.push({ tick: this.tick, paused: this.paused, n: this.n });
    return JSON.stringify(uiLayout(JSON.parse(this.state_json()), JSON.parse(json)));
  }
}
const uiRequest = {
  ...request,
  playtest: {
    pauses: [
      { at: 1, paused: true },
      { at: 3, paused: false },
    ],
  },
  // Deliberately unsorted, with two viewport/scroll observations at checkpoint.
  ui_observations: [4, 0, 2, 1, 3, 2].map((at, index) => ({
    at,
    viewport: index === 5 ? [320, 568] : [1280, 720],
    scroll: { scroll: [0, index] },
    assertions: [
      { path: '/elements/counter/text', op: 'eq', value: at === 0 ? '0' : at === 4 ? '5' : '1' },
      { path: '/elements/counter/visible', op: 'exists' },
      { path: '/absent', op: 'exists', value: false },
      { path: '/viewport/0', op: 'ne', other: '/viewport/1', numeric: 'big' },
    ],
  })),
};
const uiStates = [
  { tick: 0, resources: { n: 0 }, paused: false },
  { tick: 1, resources: { n: 1 }, paused: true },
  { tick: 1, resources: { n: 1 }, paused: true },
  { tick: 1, resources: { n: 1 }, paused: false },
  { tick: 2, resources: { n: 5 }, paused: false },
];
const uiRows = uiRequest.ui_observations.map((observation, index) => {
  const snapshot = uiStates[observation.at];
  return {
    index,
    at: observation.at,
    tick: snapshot.tick,
    layout: uiLayout(snapshot, observation),
    assertions: [
      {
        path: '/elements/counter/text',
        op: 'eq',
        expected: String(snapshot.resources.n),
        actual: String(snapshot.resources.n),
        actual_exists: true,
        passed: true,
      },
      {
        path: '/elements/counter/visible',
        op: 'exists',
        expected: true,
        actual: !snapshot.paused,
        actual_exists: true,
        passed: true,
      },
      {
        path: '/absent',
        op: 'exists',
        expected: false,
        actual: null,
        actual_exists: false,
        passed: true,
      },
      {
        path: '/viewport/0',
        op: 'ne',
        numeric: 'big',
        other: '/viewport/1',
        other_exists: true,
        expected: observation.viewport[1],
        actual: observation.viewport[0],
        actual_exists: true,
        passed: true,
      },
    ],
    passed: true,
  };
});
const summary = (count) => ({
  requested: count,
  observed: count,
  passed: count,
  failed: 0,
  missing: 0,
});
const uiNative = {
  passed: true,
  snapshot: uiStates[4],
  ui_observations: uiRows,
  ui_observation_summary: summary(6),
  continuation: {
    passed: true,
    checkpoint_at: 2,
    save: uiStates[2],
    restored_snapshot: uiStates[4],
    restored_ui_observations: uiRows.filter((row) => row.at >= 2),
    restored_ui_observation_summary: summary(4),
    ui_observations_match: true,
  },
};
const uiProof = replayCase(UiSimulation, '{}', uiRequest, uiNative, () => {});
assert.deepEqual(uiProof.ui_observations, {
  coverage: 'passed',
  requested: 6,
  original: 6,
  native_save_restored: 4,
  wasm_save_restored: 4,
  native_save_loaded_in_wasm: 4,
  repeated_queries: true,
  read_only_queries: true,
});
assert.deepEqual(
  UiSimulation.owners.map((owner) => owner.queries.length),
  [12, 8, 8],
);
for (const owner of UiSimulation.owners.slice(1))
  assert.deepEqual(owner.queries[0], { tick: 1, paused: true, n: 1 });
assert.equal(
  replayCase(Simulation, '{}', request, native, () => {}).ui_observations.coverage,
  'not_requested',
);
for (const tamper of [
  (value) => delete value.ui_observations,
  (value) => delete value.ui_observation_summary,
  (value) => value.ui_observations.pop(),
  (value) => value.ui_observations.reverse(),
  (value) => {
    value.ui_observations[0].at = 3;
  },
  (value) => {
    value.ui_observations[0].tick = 1;
  },
  (value) => {
    value.ui_observations[0].layout = null;
  },
  (value) => {
    value.ui_observations[0].assertions = [];
  },
  (value) => {
    delete value.ui_observations[0].assertions[0].passed;
  },
  (value) => {
    value.ui_observations[0].assertions[0].actual = 'tampered';
  },
  (value) => {
    value.ui_observations[0].assertions[0].actual_exists = false;
  },
  (value) => {
    value.ui_observations[0].assertions[0].expected = 'tampered';
  },
  (value) => {
    value.ui_observations[0].assertions[0].path = '/absent';
  },
  (value) => {
    value.ui_observations[0].assertions[0].op = 'exists';
  },
  (value) => {
    value.ui_observations[1].assertions[0].numeric = 'big';
  },
  (value) => {
    delete value.ui_observations[1].assertions[3].numeric;
  },
  (value) => {
    value.ui_observations[1].assertions[3].other = '/viewport/0';
  },
  (value) => {
    value.ui_observations[1].assertions[3].other_exists = false;
  },
  (value) => {
    value.ui_observations[1].assertions[3].expected = 1;
  },
  (value) => delete value.continuation.restored_ui_observations,
  (value) => delete value.continuation.restored_ui_observation_summary,
  (value) => {
    value.continuation.ui_observations_match = false;
  },
  (value) => value.continuation.restored_ui_observations.pop(),
  (value) => {
    value.continuation.restored_ui_observations[0].layout.extra = true;
  },
  (value) => {
    value.ui_observations[1].layout.extra = true;
  },
]) {
  const changed = structuredClone(uiNative);
  tamper(changed);
  assert.throws(() => replayCase(UiSimulation, '{}', uiRequest, changed, () => {}));
}
// Neither missing operand can substantiate a passing comparison, even for ne.
for (const [pointer, exists, operand] of [
  ['other', 'other_exists', 'expected'],
  ['path', 'actual_exists', 'actual'],
]) {
  const declared = structuredClone(uiRequest);
  declared.ui_observations[1].assertions[3][pointer] = '/absent';
  const changed = structuredClone(uiNative);
  Object.assign(changed.ui_observations[1].assertions[3], {
    [pointer]: '/absent',
    [exists]: false,
    [operand]: null,
  });
  assert.throws(() => replayCase(UiSimulation, '{}', declared, changed, () => {}), /missing/i);
}
// Formatting may change across a read-only query. Compare full JSON values
// when the serialized snapshots differ, and still reject real mutations below.
class ReformattedUi extends UiSimulation {
  state_json() {
    const json = super.state_json();
    return this.queries.length % 2 ? json + '\n' : json;
  }
}
assert(replayCase(ReformattedUi, '{}', uiRequest, uiNative, () => {}).passed);
class MutatingUi extends UiSimulation {
  ui_layout(json) {
    const result = super.ui_layout(json);
    this.n++;
    return result;
  }
}
assert.throws(() => replayCase(MutatingUi, '{}', uiRequest, uiNative, () => {}), /read-only/);
class DivergentRestoredUi extends UiSimulation {
  ui_layout(json) {
    const result = JSON.parse(super.ui_layout(json));
    if (this.restored) result.elements.counter.visible = false;
    return JSON.stringify(result);
  }
}
assert.throws(
  () => replayCase(DivergentRestoredUi, '{}', uiRequest, uiNative, () => {}),
  /ui-4-owner-1-frame-3-layout/,
);
class UnstableUi extends UiSimulation {
  ui_layout(json) {
    const result = JSON.parse(super.ui_layout(json));
    if (this.queries.length % 2 === 0)
      result.elements.counter.visible = !result.elements.counter.visible;
    return JSON.stringify(result);
  }
}
assert.throws(() => replayCase(UnstableUi, '{}', uiRequest, uiNative, () => {}), /layout-1/);
// Complete layout comparison uses the same JSON numeric semantics as snapshots.
const zeroUiNative = structuredClone(uiNative);
zeroUiNative.ui_observations[1].layout.elements.scroll.scroll[0] = -0;
assert(replayCase(UiSimulation, '{}', uiRequest, zeroUiNative, () => {}).passed);
// Accepted fractional dimensions pass through the shared f32 request type. The
// authored JS number need not equal the normalized native/Wasm layout dimension.
const fractionalRequest = structuredClone(uiRequest);
const fractionalNative = structuredClone(uiNative);
fractionalRequest.ui_observations[1].viewport = [1280.1, 720.2];
const fractionalRow = fractionalNative.ui_observations[1];
fractionalRow.layout.viewport = [1280.1, 720.2].map(Math.fround);
fractionalRow.assertions[3].actual = Math.fround(1280.1);
fractionalRow.assertions[3].expected = Math.fround(720.2);
assert(replayCase(UiSimulation, '{}', fractionalRequest, fractionalNative, () => {}).passed);
for (const checkpoint_at of [0, 4]) {
  const changed = structuredClone(uiNative);
  changed.continuation.checkpoint_at = checkpoint_at;
  changed.continuation.save = uiStates[checkpoint_at];
  changed.continuation.restored_ui_observations = changed.ui_observations.filter(
    (row) => row.at >= checkpoint_at,
  );
  changed.continuation.restored_ui_observation_summary = summary(
    changed.continuation.restored_ui_observations.length,
  );
  const proof = replayCase(UiSimulation, '{}', { ...uiRequest, checkpoint_at }, changed, () => {});
  assert.equal(proof.ui_observations.wasm_save_restored, checkpoint_at === 0 ? 6 : 1);
}
// Session layout is queried from the active scene. Its engine tick differs from
// the session clock, so this catches accidentally comparing the wrong boundary.
const sessionState = (active) => ({ session_tick: active.tick + 100, active });
class SessionUi extends UiSimulation {
  state_json() {
    return JSON.stringify(sessionState(JSON.parse(super.state_json())));
  }
  saved_candidate(json) {
    const saved = JSON.parse(json).active;
    const candidate = new this.constructor();
    candidate.n = saved.resources.n;
    candidate.tick = saved.tick;
    candidate.paused = saved.paused;
    candidate.restored = true;
    return candidate;
  }
  session_status_json() {
    return JSON.stringify({ phase: 'active' });
  }
  ui_layout(json) {
    return JSON.stringify(uiLayout(JSON.parse(this.state_json()).active, JSON.parse(json)));
  }
}
const sessionNative = structuredClone(uiNative);
sessionNative.snapshot = sessionState(sessionNative.snapshot);
sessionNative.continuation.save = sessionState(sessionNative.continuation.save);
sessionNative.continuation.restored_snapshot = sessionState(
  sessionNative.continuation.restored_snapshot,
);
assert(
  replayCase(SessionUi, '{}', { ...uiRequest, mode: 'session' }, sessionNative, () => {}).passed,
);
console.log(
  'Live UI verifier: boundary order, paused checkpoint, repeated read-only queries, complete layout parity and missing/tampered evidence controls passed.',
);
