// Check the paired benchmark with intentionally divergent playback, without a build.
import assert from 'node:assert/strict';
import { runMissionPair, warmMission } from './signal-mission-workload.mjs';

const inputs = Array.from({ length: 26 }, (_, index) => String(index + 1));
const checkpoint = 13;

function fixture(change) {
  const order = [];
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
      state_json() {
        const state = { tick, fault: null, resources: { 'signal.state@1': { phase: 'complete' } } };
        if (side === 'after') change?.(state, restored);
        return JSON.stringify(state);
      },
      save_game: () => ({ side, tick }),
      saved_candidate(save) {
        assert.deepEqual(save, { side, tick: checkpoint });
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

console.log('Paired mission timing, snapshot and save controls passed.');
