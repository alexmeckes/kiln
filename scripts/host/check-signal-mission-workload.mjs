// Check the paired benchmark with intentionally divergent playback, without a build.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import {
  checkDigestSequence,
  runDigestPair,
  runMissionPair,
  warmMission,
} from '../dev/signal-mission-workload.mjs';
import { restoredReplayRequest, validateNativeReplay } from '../dev/signal-native-replay.mjs';

const inputs = Array.from({ length: 26 }, (_, index) => String(index + 1));
const checkpoint = 13;
const hashAt = (tick) => tick.toString(16).padStart(64, '0');

function fixture(change, directHash = hashAt, snapshotHash = hashAt) {
  const order = [];
  const reads = [];
  const loads = [];
  let live = 0;
  function create(side, tick = 0, restored = false) {
    live++;
    return {
      catalog_json: () => JSON.stringify({ application_identity: side }),
      action_step(count, input) {
        assert.equal(count, 1);
        assert.equal(input, String(++tick));
        if (!restored) order.push(side);
      },
      state_hash() {
        reads.push({ side, tick, restored });
        return directHash(tick, side, restored);
      },
      state_json() {
        const state = {
          tick,
          fault: null,
          state_hash: snapshotHash(tick),
          resources: { 'signal.state@1': { phase: 'complete' } },
        };
        if (side === 'after') change?.(state, restored);
        return JSON.stringify(state);
      },
      save_game: () => ({ side, tick }),
      saved_candidate(save) {
        assert.deepEqual(save, { side, tick: checkpoint });
        loads.push(side);
        return create(side, save.tick, true);
      },
      free() {
        live--;
      },
    };
  }
  return {
    factories: { before: () => create('before'), after: () => create('after') },
    order,
    reads,
    loads,
    checkCleanup: () => assert.equal(live, 0),
  };
}

const warm = fixture();
assert.throws(
  () => warmMission(warm.factories.before, inputs, 2, (id) => assert.equal(id, 'after')),
  /before/,
);
assert.equal(warm.order.length, 0);
warm.checkCleanup();

for (const pair of [0, 1]) {
  const { factories, order, reads, checkCleanup } = fixture();
  const run = await runMissionPair(factories, inputs, checkpoint, pair);
  assert.deepEqual(reads, [], 'Full missions must work without a direct digest binding');
  assert.equal(run.save_replayed, pair === 0);
  assert.equal(run.samples.before.length, inputs.length);
  assert.equal(run.samples.after.length, inputs.length);
  assert.equal(order.length, 2 * inputs.length);
  for (const [tick, first] of [
    [0, 'before'],
    [11, 'before'],
    [12, 'after'],
    [24, 'before'],
  ]) {
    assert.equal(order[2 * tick + pair], first);
  }
  checkCleanup();
}

for (const [change, expected] of [
  [
    (state) => {
      if (state.tick === checkpoint) state.extra = true;
    },
    /Different snapshots at 13/,
  ],
  [
    (state) => {
      if (state.tick === inputs.length) state.extra = true;
    },
    /Different snapshots at 26/,
  ],
  [
    (state, restored) => {
      if (restored && state.tick === checkpoint) state.extra = true;
    },
    /after save diverged at 13/,
  ],
  [
    (state, restored) => {
      if (restored && state.tick === inputs.length) state.extra = true;
    },
    /after save diverged at 26/,
  ],
  [
    (state) => {
      state.fault = 'bad';
    },
    /Fault or wrong tick/,
  ],
  [
    (state) => {
      if (state.tick === inputs.length) state.resources['signal.state@1'].phase = 'playing';
    },
    /Mission did not complete/,
  ],
]) {
  const { factories, checkCleanup } = fixture(change);
  await assert.rejects(runMissionPair(factories, inputs, checkpoint, 0), expected);
  checkCleanup();
}

const warmup = 4;
const prefix = fixture();
const digests = await runDigestPair(prefix.factories, inputs, checkpoint, warmup);
assert.equal(digests.samples.before.length, inputs.length - warmup);
assert.equal(digests.samples.after.length, inputs.length - warmup);
assert.deepEqual(prefix.loads, ['before', 'after']);
const expectedReads = [];
for (const side of ['before', 'after']) expectedReads.push({ side, tick: 0, restored: false });
for (let tick = 1; tick <= inputs.length; tick++) {
  const order = tick % 2 ? ['before', 'after'] : ['after', 'before'];
  for (const side of order) expectedReads.push({ side, tick, restored: false });
}
for (const side of ['before', 'after']) {
  for (let tick = checkpoint; tick <= inputs.length; tick++) {
    expectedReads.push({ side, tick, restored: true });
  }
}
assert.deepEqual(prefix.reads, expectedReads);
const sequence = createHash('sha256');
for (let tick = 1; tick <= inputs.length; tick++) sequence.update(hashAt(tick));
assert.equal(digests.state_hashes_sha256, sequence.digest('hex'));
prefix.checkCleanup();

// Native playtest requests guard the initial state too. The measured digest
// sequence remains ticks 1..N, whether or not a recording was requested.
const recordingRun = fixture();
let recording;
const captured = await runDigestPair(
  recordingRun.factories,
  inputs,
  checkpoint,
  warmup,
  (value) => {
    assert.equal(recording, undefined);
    recording = value;
  },
);
assert.deepEqual(
  recording.hashes,
  Array.from({ length: inputs.length + 1 }, (_, i) => hashAt(i)),
);
assert.equal(recording.expected.tick, inputs.length);
assert.equal(captured.initial_state_hash, recording.hashes[0]);
checkDigestSequence(digests, captured);
assert.equal(captured.final_sha256, digests.final_sha256);
assert.deepEqual(recordingRun.reads, prefix.reads);
recordingRun.checkCleanup();

// Both releases agree within this host, then converge with the other host
// after input one. An aggregate over measured inputs alone misses the issue.
const hostHash = (tick) => hashAt(tick === 0 ? 99 : tick);
const otherHost = fixture(null, hostHash, hostHash);
const otherRun = await runDigestPair(otherHost.factories, inputs, checkpoint, warmup);
otherHost.checkCleanup();
assert.equal(otherRun.state_hashes_sha256, digests.state_hashes_sha256);
assert.throws(() => checkDigestSequence(digests, otherRun), /Initial state digest/);
assert.throws(
  () => checkDigestSequence(digests, { ...captured, state_hashes_sha256: hashAt(99) }),
  /Digest sequence changed/,
);

const wrongInitial = fixture((state) => {
  if (state.tick === 0) state.extra = true;
});
await assert.rejects(
  runDigestPair(wrongInitial.factories, inputs, checkpoint, warmup, assert.fail),
  /Different snapshots at 0/,
);
wrongInitial.checkCleanup();

for (const [change, directHash, expected] of [
  [
    null,
    (tick, side) => hashAt(tick === 0 && side === 'after' ? 1 : tick),
    /after state_hash .* at 0/,
  ],
  [null, (tick, side) => hashAt(tick === 1 && side === 'before' ? 0 : tick), /before state_hash/],
  [null, (tick, side) => hashAt(tick === 7 && side === 'after' ? 0 : tick), /after state_hash/],
  [
    (state) => {
      if (state.tick === 7) state.state_hash = hashAt(0);
    },
    (tick, side) => hashAt(tick === 7 && side === 'after' ? 0 : tick),
    /Different digests at 7/,
  ],
  [
    (state) => {
      state.state_hash = 'bad';
    },
    (tick, side) => (side === 'after' ? 'bad' : hashAt(tick)),
    /after state_hash/,
  ],
  [
    (state) => {
      if (state.tick === inputs.length) state.extra = true;
    },
    undefined,
    /Different snapshots at 26/,
  ],
  [
    (state, restored) => {
      if (restored && state.tick === checkpoint) state.extra = true;
    },
    undefined,
    /after save diverged at 13/,
  ],
  [
    (state, restored) => {
      if (restored && state.tick === inputs.length) state.extra = true;
    },
    undefined,
    /after save diverged at 26/,
  ],
  [
    null,
    (tick, side, restored) => hashAt(restored && tick === checkpoint ? 0 : tick),
    /before restored state_hash .* at 13/,
  ],
  [
    (state, restored) => {
      if (restored && state.tick === checkpoint + 1) state.state_hash = hashAt(0);
    },
    (tick, side, restored) =>
      hashAt(restored && side === 'after' && tick === checkpoint + 1 ? 0 : tick),
    /after save digest diverged at 14/,
  ],
]) {
  const { factories, checkCleanup } = fixture(change, directHash);
  await assert.rejects(runDigestPair(factories, inputs, checkpoint, warmup), expected);
  checkCleanup();
}

function checkNativeResults() {
  const ticks = 20; // Keep checkpoint and continued frame count distinct.
  const simulation = hashAt(30);
  const systems = [{ name: 'move' }, { name: 'resolve' }];
  const hashes = Array.from({ length: ticks + 1 }, (_, tick) => hashAt(tick));
  const request = {
    ticks,
    seed: 17,
    actions: Array.from({ length: ticks }, (_, tick) => ({ actions: { move: tick / ticks } })),
    assertions: [{ path: '/tick', op: 'eq', value: ticks }],
    playtest: { hashes },
  };
  const expected = {
    tick: ticks,
    state_hash: hashes[ticks],
    fault: null,
    resources: { score: 3, offset: 0 },
  };
  const result = {
    passed: true,
    catalog: { application_identity: simulation, tick_hz: 60, systems },
    fault: null,
    requested_ticks: ticks,
    tick: ticks,
    seed: request.seed,
    state_hash: expected.state_hash,
    snapshot: structuredClone(expected),
    assertions: [{ passed: true }],
  };
  function verify(output, { status = 0, ok = true, ...options } = {}) {
    const envelope = { ok, result: output };
    return validateNativeReplay({ status, envelope, request, expected, simulation, ...options });
  }
  function reject(output, options) {
    assert.throws(() => verify(output, options), assert.AssertionError);
  }
  const referenceCatalog = verify(result);
  assert.deepEqual(referenceCatalog, { tick_hz: 60, systems });
  const candidate = { ...result.catalog, application_identity: hashAt(31) };
  const other = { simulation: candidate.application_identity, referenceCatalog };
  verify({ ...result, catalog: candidate }, other);
  reject(result, other); // A baseline worker cannot stand in for the candidate.
  reject({ ...result, catalog: undefined });
  reject({ ...result, catalog: { ...result.catalog, systems: [] } });
  const reordered = { ...candidate, systems: systems.toReversed() };
  assert.throws(
    () => verify({ ...result, catalog: reordered }, other),
    (error) => error.diagnostic?.path === '/systems/0/name',
  );
  verify({ ...result, snapshot: { ...expected, resources: { score: 3, offset: -0 } } });
  reject(result, { ok: false });
  reject(result, { status: 1 });
  reject({ ...result, passed: false });
  reject({ ...result, assertions: [{ passed: false }] });
  reject({ ...result, tick: ticks - 1 });
  // A matching digest must never substitute for comparing the complete snapshot.
  const wrong = { ...expected, resources: { score: 4, offset: 0 } };
  function wrongScore(error) {
    return (
      error.diagnostic?.code === 'exact_snapshot_mismatch' &&
      error.diagnostic.path === '/resources/score'
    );
  }
  assert.throws(() => verify({ ...result, snapshot: wrong }), wrongScore);

  const continuation = {
    passed: true,
    fault: null,
    checkpoint_at: checkpoint,
    continued_input_frames: ticks - checkpoint,
    save: { checkpoint: { tick: checkpoint, seed: request.seed } },
    restored_snapshot: structuredClone(expected),
  };
  verify({ ...result, continuation }, { checkpoint });
  reject({ ...result, continuation }, { ...other, checkpoint });
  reject({ ...result, continuation }); // Timed replay must exclude save work.
  reject(result, { checkpoint });
  for (const change of [
    { passed: false },
    { checkpoint_at: checkpoint + 1 },
    { continued_input_frames: 0 },
    { save: null },
  ]) {
    reject({ ...result, continuation: { ...continuation, ...change } }, { checkpoint });
  }
  const badSave = { ...continuation, restored_snapshot: wrong };
  assert.throws(() => verify({ ...result, continuation: badSave }, { checkpoint }), wrongScore);

  const resumed = restoredReplayRequest(request, continuation.save);
  assert.deepEqual(resumed, {
    ...request,
    ticks: ticks - checkpoint,
    actions: request.actions.slice(checkpoint),
    playtest: { checkpoint: continuation.save.checkpoint, hashes: hashes.slice(checkpoint) },
  });
  assert.equal(resumed.playtest.hashes.length, resumed.ticks + 1);
  const suffix = { request: resumed, referenceCatalog };
  const resumedResult = { ...result, requested_ticks: resumed.ticks };
  verify(resumedResult, suffix);
  reject(result, suffix); // Accidentally replaying from startup.
  reject({ ...resumedResult, tick: resumed.ticks }, suffix);
  reject({ ...resumedResult, continuation }, suffix);
  reject({ ...resumedResult, passed: false }, suffix);
  assert.throws(() => verify({ ...resumedResult, snapshot: wrong }, suffix), wrongScore);
  assert.throws(
    () => restoredReplayRequest(request, { checkpoint: { tick: checkpoint, seed: 999 } }),
    assert.AssertionError,
  );

  const fault = {
    code: 'playtest_divergence',
    input_boundary: 11,
    tick: 11,
    expected: '0'.repeat(64),
    actual: hashes[11],
  };
  const divergence = {
    ...result,
    passed: false,
    tick: 11,
    state_hash: hashes[11],
    fault,
    snapshot: { tick: 11, state_hash: hashes[11], fault: null },
    assertions: [{ passed: false }],
  };
  const negative = { status: 1, negative: true, referenceCatalog };
  verify(divergence, negative);
  reject({ ...divergence, catalog: candidate }, negative);
  const changedRate = { ...result.catalog, tick_hz: 30 };
  assert.throws(
    () => verify({ ...divergence, catalog: changedRate }, negative),
    (error) => error.diagnostic?.path === '/tick_hz',
  );
  reject(divergence, { ...negative, status: 0 });
  reject({ ...divergence, passed: true }, negative);
  reject({ ...divergence, tick: 12 }, negative);
  for (const change of [
    { code: 'runtime_fault' },
    { input_boundary: 12 },
    { tick: 12 },
    { expected: hashes[11] },
    { actual: hashes[12] },
  ]) {
    reject({ ...divergence, fault: { ...fault, ...change } }, negative);
  }
}

checkNativeResults();
console.log('Paired mission timing, digest, snapshot, save and native replay controls passed.');
