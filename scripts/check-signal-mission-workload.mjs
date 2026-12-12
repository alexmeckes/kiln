// Check the paired benchmark with intentionally divergent playback, without a build.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { runDigestPair, runMissionPair, warmMission } from './signal-mission-workload.mjs';

const inputs = Array.from({ length: 26 }, (_, index) => String(index + 1));
const checkpoint = 13;
const hashAt = (tick) => tick.toString(16).padStart(64, '0');

function fixture(change, directHash = hashAt) {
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
        reads.push(side);
        return directHash(tick, side);
      },
      state_json() {
        const state = {
          tick,
          fault: null,
          state_hash: hashAt(tick),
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
  const { factories, order, checkCleanup } = fixture();
  const run = await runMissionPair(factories, inputs, checkpoint, pair);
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
      if (restored) state.extra = true;
    },
    /after save diverged/,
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
assert.deepEqual(
  prefix.reads,
  inputs.flatMap((_, i) => (i % 2 === 0 ? ['before', 'after'] : ['after', 'before'])),
);
const sequence = createHash('sha256');
for (let tick = 1; tick <= inputs.length; tick++) sequence.update(hashAt(tick));
assert.equal(digests.state_hashes_sha256, sequence.digest('hex'));
prefix.checkCleanup();

for (const [change, directHash, expected] of [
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
      if (restored) state.extra = true;
    },
    undefined,
    /after save diverged/,
  ],
]) {
  const { factories, checkCleanup } = fixture(change, directHash);
  await assert.rejects(runDigestPair(factories, inputs, checkpoint, warmup), expected);
  checkCleanup();
}

console.log('Paired mission timing, digest, snapshot and save controls passed.');
