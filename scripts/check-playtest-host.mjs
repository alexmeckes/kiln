import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  PlaytestRecorder,
  playtestScenario,
  validateRecording,
  playtestFailureScenario,
} from '../web/playtest-recorder.js';
import { replayCase } from './verify-simulation.mjs';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';
initSync({ module: readFileSync(new URL('../web/pkg/engine_web_bg.wasm', import.meta.url)) });
const source = readFileSync(new URL('../examples/arena.scene.json', import.meta.url), 'utf8');
const sim = new WasmSimulation(source, 17);
const recorder = new PlaytestRecorder();
try {
  recorder.start(sim, { path: 'examples/arena.scene.json' });
  for (let i = 0; i < 12; i++) recorder.step(sim, { actions: { move_x: 1 } });
  const tape = recorder.capture('Movement repro');
  validateRecording(tape);
  const replay = WasmSimulation.from_checkpoint(source, JSON.stringify(tape.checkpoint));
  try {
    for (let i = 0; i < tape.actions.length; i++) {
      replay.action_step(1, JSON.stringify(tape.actions[i]));
      assert.equal(JSON.parse(replay.state_json()).state_hash, tape.hashes[i + 1]);
    }
    assert.deepEqual(JSON.parse(replay.state_json()), tape.final_snapshot);
  } finally {
    replay.free();
  }
  assert.throws(() => playtestScenario(tape, { path: 'scene.json' }), /explicit expected/);
  const exact = playtestScenario(tape, { path: 'scene.json', exact: true });
  assert.equal(exact.playtest.hashes.length, 13);
  const regression = playtestScenario(tape, {
    path: 'scene.json',
    assertions: [{ path: '/tick', op: 'eq', value: 12 }],
  });
  assert(!regression.playtest.hashes, 'Regressions do not silently assert observed buggy hashes');
  assert.throws(() => validateRecording({ ...tape, hashes: [] }), /Malformed/);
  sim.action_step(1, '{"actions":{}}');
  recorder.step(sim, { actions: {} });
  assert(!recorder.active);
  assert.match(recorder.tape.stop_reason, /outside recorded/);
  assert.equal(recorder.tape.actions.length, 12);
  recorder.start(sim);
  const other = new WasmSimulation(source, 17);
  try {
    recorder.step(other, { actions: {} });
    assert(!recorder.active);
  } finally {
    other.free();
  }
  const bounded = new PlaytestRecorder({
    limits: { frames: 2, pauses: 2, bytes: 8 * 1024 * 1024 },
  });
  bounded.start(sim);
  for (let i = 0; i < 4; i++) bounded.step(sim, { actions: {} });
  assert.equal(bounded.tape.actions.length, 2);
  assert.match(bounded.tape.stop_reason, /budget/);
  const before = JSON.parse(sim.state_json());
  bounded.capture('Detached');
  assert.deepEqual(JSON.parse(sim.state_json()), before, 'Reporting cannot step live gameplay');
} finally {
  sim.free();
}
// Tight byte budgets exercise growing snapshots and UTF-8 text independently
// of how much space the bundled arena happens to occupy in this build.
class BudgetSimulation {
  tick = 0;
  pad = '';
  state_json() {
    return JSON.stringify({
      tick: this.tick,
      state_hash: this.tick.toString(16).padStart(64, '0'),
      pad: this.pad,
    });
  }
  checkpoint_json() {
    return '{"seed":17}';
  }
  scene_json() {
    return '{}';
  }
  action_step(_, json) {
    const input = JSON.parse(json);
    if (input.error) throw new Error(input.error);
    this.tick++;
    this.pad = input.grow ? '💾'.repeat(1000) : '';
  }
  set_player_paused(paused) {
    this.pad = paused ? '💾'.repeat(1000) : '';
  }
}
const byteLimit = 1500;
function smallRecording() {
  const sim = new BudgetSimulation();
  const rec = new PlaytestRecorder({ limits: { frames: 20, pauses: 10, bytes: byteLimit } });
  rec.start(sim);
  rec.step(sim, { actions: {} });
  return { sim, rec };
}
for (const op of ['step', 'pause', 'fault']) {
  const { sim, rec } = smallRecording();
  const prefix = rec.capture();
  if (op === 'step') rec.step(sim, { grow: true });
  if (op === 'pause') rec.pause(sim, true);
  if (op === 'fault') assert.throws(() => rec.step(sim, { error: '💾'.repeat(280) }));
  assert.equal(rec.active, false);
  const retained = rec.capture();
  validateRecording(retained);
  assert(Buffer.byteLength(JSON.stringify(retained)) <= byteLimit);
  assert.deepEqual(retained.final_snapshot, prefix.final_snapshot);
  assert.deepEqual(retained.hashes, prefix.hashes);
  assert.deepEqual(retained.actions, prefix.actions);
  assert.deepEqual(retained.pauses, prefix.pauses);
}
const { rec: withImage } = smallRecording();
const resized = withImage.capture('短い note', { screenshot: 'x'.repeat(3000), camera: 'west' });
assert.equal(resized.note, '短い note');
assert.equal(resized.presentation.screenshot, null);
assert.equal(resized.presentation.camera, 'west');
assert.equal(resized.presentation.screenshot_matches_recorded_state, false);
assert.match(resized.presentation.screenshot_scope, /byte limit/);
assert.throws(() => withImage.capture('💾'.repeat(1000)), /shorten the note/);
assert.throws(() => withImage.capture('', { camera: 'x'.repeat(3000) }), /presentation/);
resized.actions.length = 0;
assert.equal(withImage.capture().actions.length, 1);
assert.equal(withImage.active, true);
const failureSim = new WasmSimulation(source, 17);
const failureRecorder = new PlaytestRecorder();
try {
  failureRecorder.start(failureSim);
  const input = { actions: { move_x: 2 } };
  assert.throws(() => failureRecorder.step(failureSim, input));
  const bundle = failureRecorder.capture('Runtime failed');
  validateRecording(bundle);
  assert.deepEqual(bundle.failure.input, input);
  assert.equal(bundle.actions.length, 0);
  assert.equal(playtestFailureScenario(bundle, 'scene.json').ticks, 1);
  assert.equal(playtestScenario(bundle, { path: 'scene.json', exact: true }).ticks, 0);
} finally {
  failureSim.free();
}
console.log(
  'Playtest exact replay, explicit assertions, mutation/replacement barriers and bounded retention pass.',
);
