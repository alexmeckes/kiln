// Pure planner controls plus complete replay/save comparison; no compiler or devices.
import assert from 'node:assert/strict';
import { planReplayBatches } from './replay-batches.mjs';
import { expandScenarioInputs } from './scenario-inputs.mjs';
import { replayCase } from './verify-simulation.mjs';

const plan = (request, mode) => planReplayBatches(request, expandScenarioInputs(request), mode);
const bounds = (request, mode) =>
  plan(request, mode).batches.map(({ frame, ticks }) => [frame, ticks]);
assert.deepEqual(bounds({ ticks: 0 }), []);
assert.deepEqual(bounds({ ticks: 7201 }), [
  [0, 3600],
  [3600, 3600],
  [7200, 1],
]);
assert.deepEqual(bounds({ ticks: 10, checkpoint_at: 0 }), [[0, 10]]);
assert.deepEqual(bounds({ ticks: 10, checkpoint_at: 10 }), [[0, 10]]);
assert.deepEqual(
  bounds({
    ticks: 10,
    checkpoint_at: 4,
    ui_observations: [{ at: 8 }, { at: 2 }, { at: 4 }],
    playtest: { pauses: [{ at: 6, paused: true }] },
  }),
  [
    [0, 2],
    [2, 2],
    [4, 2],
    [6, 2],
    [8, 2],
  ],
);
const held = {
  ticks: 6,
  actions: [
    { actions: { move: 1 }, messages: [{ type: 'add', amount: 7 }], hold: 3 },
    { actions: { move: 1 }, messages: [{ type: 'add', amount: 7 }] },
    { actions: { move: 1 }, messages: [{ type: 'add', amount: 7 }] },
  ],
};
assert.deepEqual(bounds(held), [
  [0, 1],
  [1, 2],
  [3, 1],
  [4, 1],
  [5, 1],
]);
for (const [request, reason] of [
  [{ ticks: 4, device_inputs: [{ sample: {}, hold: 4 }] }, 'live_device_mapping'],
  [{ ticks: 4, mode: 'session' }, 'world_transition_admission'],
  [{ ticks: 4, playtest: { hashes: [] } }, 'per_frame_hashes'],
  [{ ticks: 4, playtest: { checkpoint: {} } }, 'checkpoint_tick_budget'],
]) {
  assert.equal(plan(request).fallback, reason);
  assert.deepEqual(bounds(request), [
    [0, 1],
    [1, 1],
    [2, 1],
    [3, 1],
  ]);
}
assert.equal(plan({ ticks: 4 }, 'single').fallback, 'single_requested');
assert.throws(() => plan({ ticks: 4 }, 'bad'), /Invalid replay mode/);

class Simulation {
  constructor() {
    this.value = { tick: 0, n: 0, paused: false };
  }
  action_step(ticks, json) {
    const input = JSON.parse(json);
    for (let i = 0; i < ticks; i++) {
      if (!this.value.paused) {
        this.value.tick++;
        this.value.n += input.actions.move ?? 0;
        for (const message of input.messages ?? []) this.value.n += message.amount;
      }
      input.messages = [];
    }
  }
  set_player_paused(paused) {
    this.value.paused = paused;
  }
  state_json() {
    return JSON.stringify(this.value);
  }
  save_game() {
    return this.state_json();
  }
  saved_candidate(json) {
    const candidate = new Simulation();
    candidate.value = JSON.parse(json);
    return candidate;
  }
  free() {}
}
// Messages on adjacent frames must both fire; held messages fire once. A pause
// stops simulation ticks but not the input-frame checkpoint or resume boundary.
const request = {
  ...held,
  ticks: 12,
  checkpoint_at: 7,
  playtest: {
    pauses: [
      { at: 6, paused: true },
      { at: 9, paused: false },
    ],
  },
};
const native = {
  passed: true,
  snapshot: { tick: 9, n: 26, paused: false },
  continuation: {
    passed: true,
    checkpoint_at: 7,
    save: { tick: 6, n: 26, paused: true },
    restored_snapshot: { tick: 9, n: 26, paused: false },
  },
};
const saves = [];
const results = ['single', 'batched'].map((mode) =>
  replayCase(Simulation, '{}', request, native, (_, value) => saves.push(value), { mode }),
);
assert.deepEqual(saves[0], saves[1]);
const [{ replay_work: single, ...first }, { replay_work: batched, ...second }] = results;
assert.deepEqual(first, second);
assert.equal(single.input_frames, 22);
assert.equal(single.input_frames, batched.input_frames);
assert(batched.action_step_calls < single.action_step_calls);
console.log(
  'Replay batching: limits, boundaries, fallback paths, held/adjacent messages, paused checkpoint and exact continuation passed.',
);
