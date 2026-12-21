// Retaining smaller observations must preserve the exact JSON, including Unicode.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, statSync, truncateSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';
import { collectionBrowserInputs, collectionProofHash } from '../dev/ui-collection-proof.mjs';
import { captureAssertions } from '../dev/example-game-probe.mjs';
import {
  assertNativeSnapshot,
  replayContinuation,
  runProofCommand,
  verifyContinuation,
} from '../dev/game-conformance.mjs';
import {
  componentReader,
  observationFrame,
  readSnapshot,
  resourceReader,
  snapshotWriter,
} from '../dev/verification-snapshots.mjs';

// Keep all authored goals, even at the native assertion limit.
{
  const goals = Array.from({ length: 128 }, (_, index) => ({
    path: '/goals/' + index,
    op: 'eq',
    value: true,
  }));
  const tick = { path: '/tick', op: 'eq', value: 11 };
  assert.deepEqual(captureAssertions(11), [tick]);
  assert.deepEqual(captureAssertions(11, goals.slice(1)), [tick, ...goals.slice(1)]);
  assert.deepEqual(captureAssertions(11, goals), goals);
  assert.equal(
    captureAssertions(11, [...goals, tick]).length,
    129,
    'A larger suite must still fail validation',
  );
}

// Matching output alone cannot identify the native factory that produced it.
{
  const build = { source_hash: '1'.repeat(64), identities: { simulation: '2'.repeat(64) } };
  const snapshot = { tick: 7, state_hash: '3'.repeat(64) };
  const catalog = { application_identity: build.identities.simulation };
  const result = { passed: true, snapshot, catalog };
  assertNativeSnapshot(build, result, snapshot, 'probe');
  assert.throws(() => assertNativeSnapshot(build, { ...result, passed: false }, snapshot, 'probe'));
  assert.throws(
    () => assertNativeSnapshot(build, result, { ...snapshot, tick: 8 }, 'probe'),
    (error) => {
      assert.match(error.message, /snapshot differs.*at \/tick/);
      assert.equal(error.diagnostic.code, 'exact_snapshot_mismatch');
      assert.equal(error.diagnostic.path, '/tick');
      assert.equal(error.diagnostic.expected.value, 7);
      assert.equal(error.diagnostic.actual.value, 8);
      assert.ok(!('actual' in error) && !('expected' in error));
      return true;
    },
  );
  assert.throws(
    () => assertNativeSnapshot(build, { ...result, snapshot: { n: -0 } }, { n: 0 }, 'probe'),
    /differs in memory despite equivalent JSON/,
  );
  for (const wrong of [undefined, { application_identity: build.source_hash }]) {
    assert.throws(
      () => assertNativeSnapshot(build, { ...result, catalog: wrong }, snapshot, 'probe'),
      /wrong native simulation/,
    );
  }
}

// The CLI intentionally exits 1 after a scenario assertion failure, while
// still emitting a complete result. Keep that evidence, including large values.
{
  const goal = { actual: 2, expected: 3, path: '/missions', op: 'eq', passed: false };
  const trace = { passed: false, assertions: [{ passed: true }, goal], snapshot: { tick: 80 } };
  let saved;
  function run(reply, status) {
    const args = [
      '-e',
      'process.stdout.write(process.argv[1]); process.exitCode = Number(process.argv[2])',
      JSON.stringify(reply),
      String(status),
    ];
    return runProofCommand(process.execPath, args, {
      label: 'campaign',
      record(value) {
        saved = value;
        return 'campaign.native.json.gz';
      },
    });
  }
  for (const status of [0, 1]) {
    saved = undefined;
    assert.throws(
      () => run({ ok: true, result: trace }, status),
      /campaign failed.*\/missions.*"expected":3.*"actual":2.*campaign.native.json.gz/,
    );
    assert.deepEqual(saved, { ok: true, result: trace });
  }
  const fault = { code: 'runtime_fault', message: 'A required component is missing' };
  const tick = { ...goal, path: '/tick', expected: 80, actual: 80 };
  for (const assertions of [[], [tick, goal]]) {
    assert.throws(
      () => run({ ok: true, result: { ...trace, assertions, fault } }, 1),
      (error) => {
        assert.match(error.message, /runtime_fault.*required component.*campaign.native.json.gz/);
        assert.doesNotMatch(error.message, /\/tick/);
        assert.equal(error.diagnostic.code, fault.code);
        assert.equal(error.diagnostic.evidence, 'campaign.native.json.gz');
        return true;
      },
    );
    assert.deepEqual(saved.result.fault, fault);
  }
  goal.actual = 'x'.repeat(8192);
  assert.throws(
    () => run({ ok: true, result: trace }, 1),
    (error) => {
      assert.match(error.message, /\/missions.*campaign.native.json.gz/);
      assert.ok(error.message.length < 1200);
      assert.equal(error.diagnostic.code, 'scenario_assertion_failed');
      assert.equal(error.diagnostic.path, '/missions');
      assert.equal(error.diagnostic.expected.value, 3);
      assert.equal(error.diagnostic.actual.truncated, true);
      assert.equal(error.diagnostic.actual.value.length, 256);
      return true;
    },
  );
  assert.deepEqual(saved.result, trace);
  assert.throws(() => run({ ok: true, result: { passed: true } }, 1), /exit 1/);
  assert.throws(() => run({ ok: false, error: { code: 'stale_build' } }, 0), /stale_build/);
}

const state = {
  scene: { entities: { actor: { components: { motion: { x: 7 } } } } },
  resources: { course: { won: false } },
};
const legacy = componentReader({ state_json: () => JSON.stringify(state) }, 'actor', 'motion');
assert.deepEqual(legacy.read(), { x: 7 });
assert.deepEqual(legacy.check(state), { x: 7 });
assert.equal(legacy.stats.fallback_snapshots, 1);
assert.equal(legacy.stats.comparisons, 0);

let encoded = '{"x":7}';
const reader = componentReader(
  {
    component_json(id, name) {
      assert.equal(id, 'actor');
      assert.equal(name, 'motion');
      return encoded;
    },
    state_json: () => assert.fail('A failed component read must never trigger a full snapshot'),
  },
  'actor',
  'motion',
);
assert.deepEqual(reader.check(state), { x: 7 });
assert.equal(reader.stats.component_reads, 1);
assert.equal(reader.stats.comparisons, 1);
encoded = 'null';
assert.equal(reader.read(), null);
assert.throws(() => reader.check(state), /differs from full snapshot/);
encoded = undefined;
assert.throws(() => reader.read(), /Missing component actor\/motion/);
encoded = 'invalid';
assert.throws(() => reader.read(), SyntaxError);

// The Lab controller reads the resource first. On older builds all other
// observations, including captures on this tick, must share that fallback.
for (const [components, resources] of [
  [false, false],
  [true, false],
  [false, true],
  [true, true],
]) {
  let snapshots = 0;
  const simulation = {
    state_json() {
      snapshots++;
      return JSON.stringify(state);
    },
    component_json: components ? () => '{"x":7}' : undefined,
    resource_json: resources
      ? (name) => {
          assert.equal(name, 'course');
          return JSON.stringify(state.resources.course);
        }
      : undefined,
  };
  const course = resourceReader(simulation, 'course');
  const motion = componentReader(simulation, 'actor', 'motion');
  for (let tick = 0; tick < 2; tick++) {
    state.resources.course.won = tick === 1;
    const frame = observationFrame(() => JSON.parse(simulation.state_json()));
    assert.equal(frame.read(course).won, tick === 1);
    assert.deepEqual(frame.read(motion), { x: 7 });
    assert.equal(frame.read(course).won, tick === 1);
    assert.equal(snapshots, resources && components ? tick : tick + 1);
    if (components) assert.equal(motion.stats.component_reads, resources ? tick + 1 : tick);
    frame.check(course);
    frame.check(motion);
    assert.deepEqual(frame.snapshot(), state);
    assert.equal(snapshots, tick + 1);
  }
  assert.equal(course.stats.resource_reads, resources ? 2 : 0);
  assert.equal(course.stats.fallback_snapshots, resources ? 0 : 2);
  assert.equal(course.stats.comparisons, resources ? 2 : 0);
  assert.equal(motion.stats.component_reads, components ? 2 : 0);
  assert.equal(motion.stats.comparisons, components ? 2 : 0);
}

const course = resourceReader(
  {
    resource_json() {
      if (encoded instanceof Error) throw encoded;
      return encoded;
    },
    state_json: () => assert.fail('No fallback after resource lookup or decoding errors'),
  },
  'course',
);
encoded = 'null';
const polled = observationFrame(() => state);
assert.equal(polled.read(course), null);
encoded = JSON.stringify(state.resources.course);
// A fresh, correct read cannot conceal the wrong value used by the controller.
assert.throws(() => polled.check(course), /differs from full snapshot/);
encoded = new Error('resource codec failed');
assert.throws(() => course.read(), /resource codec failed/);
encoded = undefined;
assert.throws(() => course.read(), /Missing resource course/);
encoded = 'invalid';
assert.throws(() => course.read(), SyntaxError);
assert.throws(() => course.fromSnapshot({ resources: {} }), /Missing resource course/);

// A correct final hash alone must not conceal a bad intermediate state or
// changed checkpoint bytes. Check disposal on the failed paths as well.
function continuationFixture(failure) {
  let released = 0;
  let reads = 0;
  function create(restored = false) {
    let tick = 4;
    return {
      save_game: () => tick,
      saved_candidate: () => create(true),
      action_step(count, input) {
        assert.equal(count, 1);
        assert.deepEqual(JSON.parse(input), { actions: { move: tick - 4 } });
        if (failure === 'stalled' && tick === 5) return;
        tick++;
      },
      state_json() {
        if (!restored) reads++;
        const changed = restored && tick === 6 && failure === 'snapshot';
        return JSON.stringify({ tick, state_hash: String(tick), fault: null, changed });
      },
      checkpoint_json() {
        if (failure === 'malformed' && tick === 6) return '{';
        if (restored && tick === 6 && failure === 'bytes') return '6.0';
        return restored && tick === 6 && failure === 'checkpoint' ? 'wrong' : String(tick);
      },
      load_game(saved) {
        tick = failure === 'reload' ? 0 : saved;
      },
      free() {
        released++;
      },
    };
  }
  const simulate = () => verifyContinuation(create(), 'probe', 3, (move) => ({ move }));
  if (failure === 'malformed') {
    assert.throws(simulate, SyntaxError);
  } else if (failure === 'checkpoint') {
    assert.throws(simulate, /probe: checkpoint at 1 returned invalid JSON/);
  } else if (failure === 'bytes') {
    assert.throws(simulate, /probe: checkpoint at 1 bytes differ despite equivalent JSON/);
  } else if (failure) {
    assert.throws(
      simulate,
      failure === 'reload' ? /probe: reloaded state.*at \/state_hash/ : /probe: .* at 1/,
    );
  } else {
    const result = simulate();
    assert.equal(result.saved_state.tick, 4);
    assert.equal(result.continued_state.tick, 7);
    assert.deepEqual(
      result.trace.map((step) => step.tick),
      [5, 6, 7],
    );
    assert.equal(reads, 5, 'One full original read per tick plus save and reload');
  }
  assert.equal(released, 1);
}
for (const failure of [null, 'snapshot', 'checkpoint', 'bytes', 'reload', 'malformed', 'stalled']) {
  continuationFixture(failure);
}

// A move affects the following tick. If the checkpoint omits that pending
// move, two restored copies agree forever. A replay from startup exposes it.
function replayFixture(failure, expectedError) {
  const instances = [];
  const tape = [{ actions: { move: 1 } }, { actions: { move: 3 } }];
  class WasmSimulation {
    constructor(source, seed) {
      assert.equal(source, 'scene');
      this.score = seed;
      this.tick = 0;
      this.pending = 0;
      this.releases = 0;
      this.role = instances.length ? 'replay' : 'live';
      instances.push(this);
    }
    action_step(count, frame) {
      assert.equal(count, 1);
      if (failure === 'early' && this.role === 'replay' && this.tick === 1) {
        throw new Error('replay failed');
      }
      this.tick++;
      this.score += this.pending;
      this.pending = JSON.parse(frame).actions.move;
    }
    state_json() {
      const { tick } = this;
      const changed = failure === this.role + ' state' && tick === 2;
      const fault = failure === 'fault' && tick === 3 ? { code: 'failed' } : null;
      const score = changed ? -1 : this.score;
      return JSON.stringify({ tick, state_hash: String(tick), fault, score });
    }
    checkpoint_json() {
      const { tick, score } = this;
      const pending = failure === 'omitted' ? undefined : this.pending;
      const extra = failure === this.role + ' checkpoint' && tick === 2;
      return JSON.stringify({ tick, score, pending }) + (extra ? ' ' : '');
    }
    save_game() {
      return this.checkpoint_json();
    }
    saved_candidate(saved) {
      return Object.assign(new WasmSimulation('scene', 5), JSON.parse(saved), { role: 'restored' });
    }
    free() {
      this.releases++;
    }
  }
  const live = new WasmSimulation('scene', 5);
  for (const frame of tape) live.action_step(1, JSON.stringify(frame));
  const before = JSON.parse(live.state_json());
  const saved = live.checkpoint_json();
  const checkpoints = [];
  const run = () =>
    replayContinuation({
      WasmSimulation,
      simulation: live,
      source: 'scene',
      seed: 5,
      tape,
      label: 'replay',
      before,
      ticks: 2,
      inputAt: (i, previous) => ({ actions: { move: previous.score + i } }),
      onCheckpoints: failure ? undefined : (...entry) => checkpoints.push(entry),
    });
  if (expectedError) {
    assert.throws(run, expectedError);
  } else {
    const result = run();
    assert.deepEqual(result.saved_state, before);
    assert.deepEqual(result.continued_state, { tick: 4, state_hash: '4', fault: null, score: 15 });
    assert.deepEqual(result.trace, [
      { tick: 3, state_hash: '3' },
      { tick: 4, state_hash: '4' },
    ]);
    const continued = JSON.stringify({ tick: 4, score: 15, pending: 10 });
    assert.deepEqual(checkpoints, [
      ['saved', saved, saved],
      ['continued', continued, continued],
    ]);
  }
  assert.equal(live.checkpoint_json(), saved);
  assert.equal(live.releases, 0);
  assert.ok(instances.length > 1);
  for (const copy of instances.slice(1)) assert.equal(copy.releases, 1);
}
replayFixture();
replayFixture('omitted', /complete restored state at 0/);
replayFixture('replay state', /replay: replay state/);
replayFixture('replay checkpoint', /replay: replay checkpoint/);
replayFixture('restored state', /replay: restored state/);
replayFixture('restored checkpoint', /replay: restored checkpoint/);
replayFixture('fault', /fault in continuation at 0/);
replayFixture('early', /replay failed/);

const dir = mkdtempSync(join(tmpdir(), 'engine-snapshot-check-'));
try {
  const path = join(dir, 'evidence.json');
  const value = { label: 'Clock ⏱', state: Array(128).fill({ tick: 42, phase: 'running' }) };
  const plain = snapshotWriter(new Map());
  const packed = snapshotWriter(new Map([['gzip-snapshots', true]]));
  assert.equal(plain.write(path, value), path);
  const gz = packed.write(path, value);
  assert.equal(gz, path + '.gz');
  const original = readFileSync(path);
  assert.equal(original.toString(), JSON.stringify(value, null, 2) + '\n');
  assert.deepEqual(gunzipSync(readFileSync(gz)), original);
  assert.deepEqual(readSnapshot(path), value);
  assert.deepEqual(readSnapshot(gz), value);
  assert.ok(packed.stats.stored_bytes < original.length);
  assert.equal(plain.stats.stored_bytes, original.length);
  assert.throws(() => packed.write(path, {}), { code: 'EEXIST' });
  assert.deepEqual(packed.stats, {
    encoding: 'gzip',
    files: 1,
    json_bytes: original.length,
    stored_bytes: statSync(gz).size,
  });
  assert.throws(() => snapshotWriter(new Map([['gzip-snapshots', 'false']])), /takes no value/);
  truncateSync(gz, 12);
  assert.throws(() => readSnapshot(gz));

  // A parsed/re-encoded native reply would change these bytes, even if its values match.
  const reply = Buffer.from('{"label":"Clock ⏱","fraction":1.0,"scale":1e0}\r\n');
  const partial = Buffer.concat([reply.subarray(0, 12), Buffer.from([0xf0, 0x9f])]);
  for (const gzip of [false, true]) {
    const writer = snapshotWriter(gzip ? new Map([['gzip-snapshots', true]]) : new Map());
    const base = join(dir, 'reply.json');
    const file = writer.writeBytes(base, reply);
    assert.equal(file, gzip ? base + '.gz' : base);
    const stored = readFileSync(file);
    assert.deepEqual(gzip ? gunzipSync(stored) : stored, reply);
    let guarded;
    const result = readSnapshot(file, {
      read(path) {
        guarded = readFileSync(path);
        return guarded;
      },
      maxOutputLength: reply.length,
      expectedHash: createHash('sha256').update(reply).digest('hex'),
    });
    assert.throws(
      () => readSnapshot(file, { expectedHash: '0'.repeat(64) }),
      /Snapshot bytes changed/,
    );
    assert.deepEqual(guarded, stored);
    assert.deepEqual(result, JSON.parse(reply));
    assert.throws(
      () => readSnapshot(file, { maxOutputLength: reply.length - 1 }),
      gzip ? { code: 'ERR_BUFFER_TOO_LARGE' } : /byte limit/,
    );
    const failed = writer.writeBytes(join(dir, 'partial.json'), partial);
    const truncated = readFileSync(failed);
    assert.deepEqual(gzip ? gunzipSync(truncated) : truncated, partial);
    assert.throws(() => readSnapshot(failed), SyntaxError);
    assert.throws(() => writer.writeBytes(base, partial), { code: 'EEXIST' });
    assert.throws(() => writer.writeBytes(base, 'text'), /Expected a Buffer/);
    assert.deepEqual(writer.stats, {
      encoding: gzip ? 'gzip' : 'identity',
      files: 2,
      json_bytes: reply.length + partial.length,
      stored_bytes: stored.length + truncated.length,
    });
  }

  // Both encodings feed the same browser scenes and checkpoints. Keep the
  // digest bound to the complete parity trace, even data the page never uses.
  const inputs = { scene: { label: 'Inventory' }, initial: { tick: 0 }, button_scene: {} };
  const trace = { passed: true, cases: [value], scope: 'fixture', ...inputs };
  const proof = join(dir, 'native.json');
  const report = (meta) => writeFileSync(join(dir, 'report.json'), JSON.stringify(meta));
  plain.write(proof, trace);
  report({ passed: true });
  const previous = collectionBrowserInputs(dir);
  assert.deepEqual(JSON.parse(previous.payload), inputs);
  assert.ok(Buffer.byteLength(previous.payload) < previous.bytes);
  const recorded = {
    passed: true,
    snapshot_storage: { encoding: 'gzip' },
    proof_sha256: collectionProofHash(JSON.stringify(trace)),
  };
  report(recorded);
  assert.throws(() => collectionBrowserInputs(dir), { code: 'ENOENT' });
  packed.write(proof, trace);
  assert.deepEqual(collectionBrowserInputs(dir), previous);
  report({ ...recorded, passed: false });
  assert.throws(() => collectionBrowserInputs(dir), /must pass first/);
  report({
    ...recorded,
    proof_sha256: collectionProofHash(JSON.stringify({ ...trace, cases: [] })),
  });
  assert.throws(() => collectionBrowserInputs(dir), /trace changed/);
} finally {
  rmSync(dir, { recursive: true, force: true });
}
console.log('Component, resource, continuation and snapshot storage checks passed.');
