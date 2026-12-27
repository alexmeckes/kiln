// Deterministic host boundary checks. The browser suite also uses real Wasm.
import assert from 'node:assert/strict';
import { readReplay, replayTo, reviewedScenario, watchedValue } from '../../web/app/replay.js';

const hash = (value) => value.toString(16).padStart(64, '0');
const message = { channel: 'note', payload: { value: 4 } };
const context = { path: 'scenes/main.scene.json', revision: 'v1', buildId: 'a' };
const scenario = {
  path: context.path,
  seed: 7,
  ticks: 3,
  checkpoint_at: 1,
  actions: [{ actions: { a: 1 }, messages: [message] }, { actions: {} }, { actions: { a: 2 } }],
  assertions: [{ path: '/state_hash', op: 'eq', value: hash(6) }],
  playtest: {
    checkpoint: { seed: 7, tick: 4 },
    pauses: [
      { at: 1, paused: true },
      { at: 2, paused: false },
    ],
    hashes: [4, 105, 5, 6].map(hash),
  },
};
let disposed = 0;
const inputs = [];
class Simulation {
  static from_checkpoint(scene, checkpoint) {
    assert.deepEqual(JSON.parse(scene), { name: 'saved' });
    return new Simulation(JSON.parse(checkpoint).tick);
  }
  constructor(tick) {
    this.tick = tick;
  }
  set_player_paused(value) {
    this.paused = value;
  }
  action_step(count, json) {
    assert.equal(count, 1);
    inputs.push(JSON.parse(json));
    if (!this.paused) this.tick++;
  }
  state_hash() {
    return hash(this.tick + (this.paused ? 100 : 0));
  }
  state_json() {
    return JSON.stringify({ tick: this.tick, state_hash: this.state_hash() });
  }
  checkpoint_json() {
    return JSON.stringify({ tick: this.tick, seed: 7 });
  }
  free() {
    disposed++;
  }
}
const scene = { name: 'saved' };
const replay = {
  scenario,
  verified: true,
  policy: 'weighted',
  selector: 'first',
  episode_index: 0,
  outcome: 'timeout',
};
const report = { ok: true, result: { source: { document_revision: 'v1', build_id: 'a' }, replay } };
assert.equal(readReplay(report, context).watch, '/tick');
assert.equal(
  readReplay(
    {
      replay: { ...replay, outcome: 'loss', selector: 'fastest_death' },
      loss_pointer: '/resources/game/hp',
    },
    context,
  ).watch,
  '/resources/game/hp',
);
assert.equal(
  readReplay(
    {
      replay: { ...replay, outcome: 'win', selector: 'highest_score' },
      policies: { weighted: { score_pointer: '/points', win_pointer: '/won' } },
    },
    context,
  ).watch,
  '/points',
);
const browser = {
  ...scenario.playtest,
  actions: scenario.actions,
  format: 'engine-playtest',
  version: 1,
  scene,
  metadata: { path: context.path },
  initial_snapshot: { tick: 4 },
  final_snapshot: { tick: 6, state_hash: hash(6) },
};
for (const input of [scenario, report, browser]) {
  const parsed = readReplay(input, context);
  inputs.length = 0;
  const { frame } = await replayTo(Simulation, scene, parsed.scenario, 3);
  assert.deepEqual(inputs, scenario.actions);
  assert.equal(frame.snapshot.tick, 6);
  assert.equal(frame.checkpoint.tick, 6);
  assert.equal(frame.identity.state_hash, hash(6));
}
const paused = await replayTo(Simulation, scene, scenario, 2);
assert.equal(paused.frame.snapshot.tick, 5);
assert.equal(paused.frame.identity.generation, 2);
const broken = structuredClone(scenario);
broken.playtest.hashes[2] = hash(9);
const divergence = await replayTo(Simulation, scene, broken, 3);
assert.deepEqual(divergence, { at: 2, tick: 5, expected: hash(9), actual: hash(5) });
broken.playtest.hashes[0] = hash(0);
assert.equal((await replayTo(Simulation, scene, broken, 1)).at, 0);
await assert.rejects(
  replayTo(Simulation, scene, scenario, 2, () => false),
  { name: 'AbortError' },
);
assert.equal(disposed, 7);
assert.throws(() => readReplay(report, { ...context, revision: 'v2' }), /revision/);
assert.throws(() => readReplay(report, { ...context, buildId: 'b' }), /build/);
assert.throws(
  () => readReplay({ ...report.result, replay: { ...replay, verified: false } }, context),
  /verified/,
);
const fault = {
  passed: false,
  scene: context.path,
  replay: {
    policy: 'random',
    selector: 'first_fault',
    episode_index: 2,
    outcome: 'fault',
    seed: 7,
    verified: false,
    completed_inputs: 1,
    completed_actions: [scenario.actions[0]],
    completed_hashes: [hash(40), hash(41)],
    failure: {
      boundary: 1,
      last_completed_hash: hash(41),
      input: scenario.actions[2],
      error: 'step failed',
    },
  },
};
const prefix = readReplay(fault, context);
assert.equal(prefix.failure, fault.replay.failure);
assert.equal(prefix.scenario.ticks, 1);
assert.deepEqual(prefix.scenario.actions, fault.replay.completed_actions);
assert.deepEqual(prefix.scenario.playtest.hashes, fault.replay.completed_hashes);
for (const invalid of [
  { verified: true },
  { completed_inputs: 2 },
  { completed_actions: [] },
  { completed_hashes: [hash(40), hash(42)] },
  { scenario },
])
  assert.throws(() => readReplay({ ...fault, replay: { ...fault.replay, ...invalid } }, context));
const { playtest } = scenario;
for (const invalid of [
  { path: 'other' },
  { mode: 'session' },
  { platform: {} },
  { device_inputs: [] },
  { seed: 2 ** 32 },
  { seed: 8 },
  { ticks: 2 },
  { actions: [{ actions: {}, hold: 3 }] },
  { playtest: { ...playtest, hashes: [] } },
  { playtest: { ...playtest, pauses: playtest.pauses.toReversed() } },
])
  assert.throws(() => readReplay({ ...scenario, ...invalid }, context));

assert.equal(watchedValue({ 'a/b': [{ '~': 3 }] }, '/a~1b/0/~0'), 3);
assert.equal(watchedValue({}, '/__proto__'), undefined);
assert.throws(() => watchedValue({}, '/~2'));
assert.throws(() => watchedValue({}, '/' + '界'.repeat(1500)));
const reviewed = reviewedScenario(scenario, '/resources/score', 'gte', '42');
assert.deepEqual(reviewed.assertions, [{ path: '/resources/score', op: 'gte', value: 42 }]);
assert.deepEqual(reviewed.actions, scenario.actions);
assert.equal(reviewed.playtest.hashes, undefined);
assert.deepEqual(reviewed.playtest.checkpoint, playtest.checkpoint);
assert.deepEqual(reviewed.playtest.pauses, playtest.pauses);
assert.equal(scenario.playtest.hashes.length, 4);
assert.throws(() => reviewedScenario(scenario, '/tick', 'gte', '"2"'));
assert.throws(() => reviewedScenario(scenario, '/score', 'eq', '{"a": 1e400}'));
assert.throws(() => reviewedScenario(scenario, '/score', 'eq', '9007199254740993'));
assert.throws(() => reviewedScenario(scenario, '/score', 'unknown', '10'));
console.log(
  'Studio replay checks passed, including checkpoint start, pauses, ordered input, divergence, stale sources and regression review.',
);
