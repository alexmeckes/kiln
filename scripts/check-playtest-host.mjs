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
