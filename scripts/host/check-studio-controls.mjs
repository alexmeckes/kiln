import { PlaytestRecorder } from '../../web/playtest-recorder.js';
// Actual Studio control functions with a controlled runtime; real browser evidence is separate.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
const source = readFileSync(new URL('../../web/app/runtime.js', import.meta.url), 'utf8');
const functions = source.slice(
  source.indexOf('function studioControls()'),
  source.indexOf('function invalidateRuntimeWork()'),
);
const elements = new Map();
const game = {
  paused: false,
  tick: 8,
  player_controls_json() {
    return JSON.stringify({ pause_action: 'pause', paused: this.paused });
  },
  set_player_paused(value) {
    this.paused = value;
  },
  map_input(json) {
    const s = JSON.parse(json);
    return JSON.stringify({
      actions: { pause: s.keys?.includes('KeyP') || s.gamepads?.[0]?.buttons?.[0] ? 1 : 0 },
    });
  },
  action_step() {
    if (!this.paused) this.tick++;
  },
};
const state = { playing: true, running: true, game, actions: {} };
let cleared = 0,
  gamepads = [];
const gameHost = {
  clearInput() {
    cleared++;
  },
  stopVoices() {},
  sampleGamepads: () => gamepads,
  input: () => ({ actions: { pause: 1 } }),
};
const context = vm.createContext({
  state,
  playtest: { recorder: new PlaytestRecorder() },
  sessionStatus: () => ({ phase: 'active' }),
  gameHost,
  keys: new Set(),
  dash: false,
  document: { hidden: false, querySelectorAll: () => [] },
  canvas: { focus() {} },
  resetClock() {},
  syncState() {},
  savedStatus() {},
  fail(e) {
    throw e;
  },
  $: (id) => {
    if (!elements.has(id)) elements.set(id, {});
    return elements.get(id);
  },
});
vm.runInContext(functions, context);
const run = (code) => vm.runInContext(code, context);
run('setStudioPaused(true)');
assert(game.paused);
assert.equal(state.running, false);
assert.equal(elements.get('mode-label').textContent, 'PAUSED');
assert.equal(gameHost.enabled, false);
assert.equal(elements.get('step-button').disabled, false);
await run('stepStudioFrame()');
assert.equal(game.tick, 9);
assert(game.paused, 'Editor step retains pause state');
// Simulate admitting a paused save. A single toolbar action or key resumes it.
state.running = false;
game.paused = true;
run('setStudioPaused(studioRunning())');
assert(!game.paused);
assert(state.running);
assert(gameHost.enabled);
gameHost.onControlSample({ keys: ['KeyP'] }, false);
assert(game.paused);
gameHost.onControlSample({ keys: ['KeyP'] }, true);
assert(game.paused);
state.running = false;
game.paused = true;
gameHost.onControlSample({ keys: ['KeyP'] }, false);
assert(!game.paused);
assert(state.running);
for (const flag of [
  'runtimeLoading',
  'runtimeStepping',
  'assetLoading',
  'transitionLoading',
  'assetError',
]) {
  state[flag] = true;
  run('updateTransport();setStudioPaused(true)');
  assert(!game.paused);
  assert(elements.get('pause-button').disabled);
  state[flag] = false;
}
gamepads = [{ buttons: [1] }];
run('pollStudioPauseGamepad()');
assert(game.paused);
run('pollStudioPauseGamepad()');
assert(game.paused, 'Held pad toggles once');
gamepads = [];
run('pollStudioPauseGamepad()');
gamepads = [{ buttons: [1] }];
run('pollStudioPauseGamepad()');
assert(!game.paused);
assert.equal(
  run("Object.hasOwn(actionFrame().actions,'pause')"),
  false,
  'Physical controls are not toggled again at the fixed tick',
);
assert(cleared >= 4);
delete game.player_controls_json;
run('setStudioPaused(true)');
assert.equal(state.running, false, 'Unregistered applications keep transport pause');
run('setStudioPaused(false)');
assert(state.running);
console.log(
  'Studio pause authority, single resume after load, exact step, input repeat, gamepad, busy controls and legacy transport passed.',
);
