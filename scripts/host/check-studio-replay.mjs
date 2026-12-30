// Deterministic host boundary checks. The browser suite also uses real Wasm.
import assert from 'node:assert/strict';
import {
  createReplayCursor,
  readReplay,
  replayTo,
  reviewedScenario,
  watchedValue,
} from '../../web/app/replay.js';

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
{
  const verification = {
    regression_failed: true,
    replay_passed: true,
    continuation_passed: true,
    replayed_inputs: 3,
    final_state_hash: hash(6),
  };
  const { hashes, ...controls } = scenario.playtest;
  const regression = {
    ...scenario,
    playtest: controls,
    assertions: [{ path: '/tick', op: 'gt', value: 6 }],
  };
  const proof = {
    schema: 'kiln.exploration@1',
    passed: false,
    verdict: 'counterexample',
    source: report.result.source,
    counterexample: {
      kind: 'assertion',
      input_boundary: 3,
      replay: scenario,
      verified: verification,
      regression,
      detail: { assertion: { path: '/resources/charge' } },
    },
  };
  const loaded = readReplay({ ok: true, result: proof }, context);
  assert.equal(loaded.watch, '/resources/charge');
  assert.deepEqual(loaded.regression, regression);
  assert.deepEqual(loaded.scenario, scenario);
  assert.throws(() => readReplay(proof, { ...context, revision: 'changed' }), /revision/);
  assert.throws(() => readReplay({ ...proof, passed: true }, context), /verified/);
  const altered = structuredClone(proof);
  altered.counterexample.regression.actions = [];
  assert.throws(() => readReplay(altered, context), /inputs differ/);
  const failed = readReplay(
    {
      ...proof,
      counterexample: {
        ...proof.counterexample,
        kind: 'fault',
        input_boundary: 4,
        faulting_input: { actions: { a: 1 } },
      },
    },
    context,
  );
  assert.equal(failed.failure.boundary, 3);
  assert.equal(failed.regression, null);
}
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

// Scrub a verified recording in both directions, even when input boundaries
// share a simulation tick. A real engine save includes its pause state.
function replayFixture({ size = 125, badRestore, skipSave } = {}) {
  const metrics = { starts: 0, restores: 0, frees: 0, inputs: 0, checks: 0, pauses: [], saves: [] };
  const tape = {
    ticks: size,
    seed: 42,
    actions: Array.from({ length: size }, (_, i) => ({ actions: { value: i + 1 } })),
    playtest: {
      hashes: [],
      pauses: [
        { at: 0, paused: false },
        { at: 30, paused: true },
        { at: 35, paused: false },
        { at: 60, paused: true },
        { at: 60, paused: false },
      ],
    },
  };
  for (let at = 0; at <= size; at++) {
    const tick = at - Math.max(0, Math.min(5, at - 30));
    tape.playtest.hashes.push(hash(tick + (at >= 30 && at < 35 ? 10_000 : 0)));
  }
  class Game {
    constructor() {
      metrics.starts++;
      this.tick = this.at = 0;
      this.paused = false;
    }
    action_step(count, json) {
      assert(!this.dead);
      assert.equal(count, 1);
      assert.equal(JSON.parse(json).actions.value, ++this.at);
      metrics.inputs++;
      if (!this.paused) this.tick++;
      if (this.invalid === 'continuation') this.tick++;
      if (this.invalid === 'throw') throw new Error('invalid continuation');
    }
    set_player_paused(value) {
      metrics.pauses.push([this.at, value]);
      this.paused = value;
    }
    state_hash() {
      metrics.checks++;
      return hash(this.tick + (this.paused ? 10_000 : 0));
    }
    state_json() {
      return JSON.stringify({ tick: this.tick, state_hash: this.state_hash() });
    }
    checkpoint_json() {
      if (skipSave === 'large' && this.at === 0) return 'x'.repeat(2 * 1024 * 1024 + 1);
      if (skipSave === 'throws' && this.at === 30) throw new Error('cannot save here');
      const json = JSON.stringify({
        at: this.at,
        tick: this.tick,
        paused: this.paused,
        padding: skipSave === 'budget' ? 'x'.repeat(250_000) : undefined,
      });
      metrics.saves.push([this.at, json.length * 2]);
      return json;
    }
    restore_checkpoint(json) {
      metrics.restores++;
      if (badRestore === 'rejected') throw new Error('checkpoint rejected');
      Object.assign(this, JSON.parse(json));
      if (badRestore === 'hash') this.tick++;
      this.invalid = badRestore;
    }
    free() {
      assert(!this.dead);
      this.dead = true;
      metrics.frees++;
    }
  }
  return { Game, tape, metrics };
}

// Work and memory limits are structural. A slower CI machine still verifies
// every input once, keeps a bounded index and uses it for a later rewind.
for (const skipSave of [undefined, 'budget']) {
  const { Game, tape, metrics } = replayFixture({ size: 3600, skipSave });
  const cursor = createReplayCursor(Game, {}, tape);
  await cursor.seek(3600);
  assert.equal(metrics.inputs, 3600);
  assert(metrics.saves.length <= 48);
  assert(metrics.saves.reduce((sum, [, bytes]) => sum + bytes, 0) <= 4 * 1024 * 1024);
  assert.equal(metrics.saves.at(-1)[0], 3600);
  const [at] = metrics.saves.at(-2);
  assert(at > 1800);
  // Editing the source request after opening it cannot change this cursor.
  tape.actions[at].actions.value = -1;
  tape.playtest.hashes[at + 1] = hash(0);
  assert.equal((await cursor.seek(at + 1)).frame.snapshot.tick, at - 4);
  assert.equal(metrics.inputs, 3601);
  assert.equal(metrics.restores, 1);
  cursor.dispose();
}

{
  const { Game, tape, metrics } = replayFixture();
  const cursor = createReplayCursor(Game, {}, tape);
  const end = await cursor.seek(125);
  assert.equal(metrics.inputs, 125);
  assert(metrics.checks >= 126);
  assert.equal(metrics.starts, 1);
  assert.equal(end.frame.snapshot.tick, 120);
  const pausesAtEnd = metrics.pauses.length;
  const at32 = await cursor.seek(32);
  assert.equal(at32.frame.snapshot.tick, 30);
  assert.equal(at32.frame.checkpoint.paused, true);
  assert.equal(metrics.inputs, 127);
  assert.equal(metrics.restores, 1);
  assert.equal(metrics.pauses.length, pausesAtEnd);
  assert.equal((await cursor.seek(35)).frame.snapshot.tick, 30);
  assert.equal(metrics.inputs, 130);
  assert.equal(metrics.restores, 1);
  assert.deepEqual(metrics.pauses.at(-1), [35, false]);
  assert.equal((await cursor.seek(61)).frame.snapshot.tick, 56);
  assert.equal(metrics.inputs, 131);
  assert.equal(metrics.restores, 2);
  assert.equal(metrics.pauses.length, pausesAtEnd + 1);
  assert.deepEqual(await cursor.seek(125), end);
  assert.equal(metrics.inputs, 131); // return to the verified failure without stepping again
  assert.equal(metrics.starts, 1);
  await assert.rejects(cursor.seek(126), /boundary/);
  cursor.dispose();
  cursor.dispose();
  assert.equal(metrics.frees, 1);
  assert.deepEqual(await cursor.seek(125), end);
  assert.equal(metrics.starts, 2);
  cursor.dispose();
  assert.equal(metrics.frees, 2);
}

// Optional acceleration data is never authoritative, even if a checkpoint
// matches on restore but diverges one input later.
for (const badRestore of ['rejected', 'hash', 'continuation', 'throw']) {
  const { Game, tape, metrics } = replayFixture({ badRestore });
  const cursor = createReplayCursor(Game, {}, tape);
  await cursor.seek(125);
  assert.equal((await cursor.seek(62)).frame.snapshot.tick, 57);
  assert.equal(metrics.starts, 2);
  assert.equal(metrics.restores, 1);
  cursor.dispose();
  assert.equal(metrics.frees, 2);
}
for (const skipSave of ['large', 'throws']) {
  const { Game, tape, metrics } = replayFixture({ skipSave });
  const cursor = createReplayCursor(Game, {}, tape);
  assert.equal((await cursor.seek(125)).frame.snapshot.tick, 120);
  assert.equal((await cursor.seek(32)).frame.snapshot.tick, 30);
  assert.equal(metrics.starts, skipSave === 'large' ? 2 : 1);
  cursor.dispose();
  assert.equal(metrics.frees, metrics.starts);
}
{
  const { Game, tape, metrics } = replayFixture();
  tape.playtest.hashes[105] = hash(99_999);
  const cursor = createReplayCursor(Game, {}, tape);
  await cursor.seek(70);
  await cursor.seek(3);
  // No prior verified boundary beyond 70. Start from zero with the original
  // validation schedule and stop on the very first mismatch.
  const result = await cursor.seek(120);
  assert.equal(result.at, 105);
  assert.equal(result.frame, undefined);
  assert.equal(metrics.starts, 2);
  assert.equal(metrics.frees, 2);
  assert.equal(metrics.inputs, 70 + 3 + 105);
  assert.equal((await cursor.seek(125)).at, 105);
  cursor.dispose();
}
// A synchronous failure has already mutated the world by the time the first
// seek's promise settles. A second request can arrive before that cleanup.
for (const failure of ['mismatch', 'step']) {
  const { Game, tape, metrics } = replayFixture();
  if (failure === 'mismatch') tape.playtest.hashes[7] = hash(99_999);
  class PartialStep extends Game {
    action_step(count, json) {
      super.action_step(count, json);
      if (failure === 'step' && this.at === 7) throw new Error('Failed after changing the world');
    }
  }
  const cursor = createReplayCursor(PartialStep, {}, tape);
  const good = await cursor.seek(6);
  const stale = cursor.seek(7);
  const current = cursor.seek(6);
  await Promise.all([
    assert.rejects(stale, { name: 'AbortError' }),
    current.then((result) => assert.deepEqual(result, good)),
  ]);
  if (failure === 'mismatch') assert.equal((await cursor.seek(8)).at, 7);
  else await assert.rejects(cursor.seek(8), /Failed after changing the world/);
  cursor.dispose();
  assert.equal(metrics.frees, metrics.starts);
}
{
  const { Game, tape, metrics } = replayFixture();
  const cursor = createReplayCursor(Game, {}, tape);
  const stale = cursor.seek(125);
  const current = cursor.seek(65);
  await assert.rejects(stale, { name: 'AbortError' });
  assert.equal((await current).frame.snapshot.tick, 60);
  assert.equal(metrics.inputs, 65);
  assert.equal(metrics.frees, 0);
  const stopped = cursor.seek(125);
  cursor.dispose();
  await assert.rejects(stopped, { name: 'AbortError' });
  assert.equal(metrics.frees, 1);
}

console.log(
  'Studio replay checks passed, including checkpoint start, pauses, ordered input, divergence, stale sources and regression review.',
);
