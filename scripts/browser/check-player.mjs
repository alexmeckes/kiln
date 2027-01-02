import { RendererRecovery } from '../../web/renderer-recovery.js';
import { PlaytestRecorder } from '../../web/playtest-recorder.js';
// Test the shipped player functions, including recovery after a runtime fault.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import { SaveSlots } from '../../web/game-host.js';
import {
  readBounded,
  pixelDeviceFacts,
  loadRenderAssets,
  RuntimeGeneration,
  WorldAssetPreloader,
  PresentationClock,
  BrowserProfiler,
  FixedStepAccounting,
  observeFixedTick,
  sessionStatus,
  recoverableTransition,
  retainRenderAssets,
  updateMeshStreaming,
  admitPreparedScene,
  verifyWorldPayload,
  verifyWorldIdentity,
} from '../../web/player-runtime.js';

const elements = new Map();
function element(id) {
  if (!elements.has(id))
    elements.set(id, {
      id,
      hidden: true,
      disabled: false,
      textContent: '',
      value: 'quick',
      dataset: {},
      listeners: new Map(),
      addEventListener(type, callback) {
        this.listeners.set(type, callback);
      },
      setAttribute() {},
      focus() {},
    });
  return elements.get(id);
}
const callbacks = [];
const counts = {
  draws: 0,
  camera: 0,
  updates: 0,
  steps: 0,
  freed: 0,
  cleared: 0,
  stopped: 0,
  resets: 0,
};
let hostOptions;
class FakeHost {
  constructor(_canvas, _layer, options) {
    hostOptions = options;
    this.ui = {};
  }
  stopVoices() {
    counts.stopped++;
  }
  clearInput() {
    counts.cleared++;
  }
  reset() {
    counts.resets++;
    this.clearInput();
    this.stopVoices();
  }
  configure() {}
  deviceState() {
    return {};
  }
  uiState() {
    return { elements: {}, focus_order: [] };
  }
  update(_snapshot, { running, playing }) {
    this.enabled = running && playing;
    counts.updates++;
  }
  input() {
    return { actions: {} };
  }
}
class FakeSimulation {
  static player() {
    return new FakeSimulation();
  }
  player_controls_json() {
    return JSON.stringify(this.controls ?? null);
  }
  set_player_paused(paused) {
    this.controls.paused = paused;
  }
  map_input(json) {
    const sample = JSON.parse(json);
    return JSON.stringify({
      actions: {
        pause: sample.keys?.includes('KeyP') || sample.gamepads?.[0]?.buttons?.[0] ? 1 : 0,
      },
    });
  }
  set_profiling(enabled) {
    this.profiling = enabled;
  }
  action_step() {
    counts.steps++;
  }
  game_host_state_json() {
    return JSON.stringify({ tick: this.tick ?? 1, scene: { id: 'test', entities: {} } });
  }
  state_json() {
    return '{"tick":1,"state_hash":"proof"}';
  }
  save_game(label) {
    return JSON.stringify({
      format: 'fixture',
      build: 'fixture-a',
      label,
      checkpoint: { tick: this.tick ?? 1, controls: this.controls ?? null },
    });
  }
  saved_candidate(json) {
    const candidate = new FakeSimulation();
    candidate.load_game(json);
    counts.savedCandidates = (counts.savedCandidates ?? 0) + 1;
    return candidate;
  }
  load_game(json) {
    const save = JSON.parse(json);
    if (save.build !== 'fixture-a') throw new Error('Incompatible compiled application');
    if (save.corrupt) throw new Error('Invalid save checksum');
    this.tick = save.checkpoint.tick;
    this.controls = save.checkpoint.controls;
  }
  free() {
    this.freed = true;
    counts.freed++;
  }
}
let throwDraw = false;
let assetFailure = null,
  assetGate = null,
  storageFailure = null;
const stored = new Map();
class MemorySlots extends SaveSlots {
  async operation(_mode, operation) {
    if (storageFailure) throw new Error(storageFailure);
    return operation({
      put: (item) => {
        stored.set(item.id, item);
        return item;
      },
      get: (id) => stored.get(id),
    });
  }
}
const renderer = {
  camera_json: () => '{"projection":"2d"}',
  screen_to_world_2d: (x, y) => JSON.stringify([x * 10, y * 10, 0]),
  set_scene_camera: () => {
    counts.camera++;
  },
  missing_assets: () => '[]',
  missing_textures: () => '[]',
  draw: () => {
    if (throwDraw) throw Error('game fault');
    counts.draws++;
  },
  capabilities_json: () => '{"backend":"WebGl"}',
};
const context = vm.createContext({
  PlaytestRecorder,
  GameHost: FakeHost,
  RendererRecovery,
  RuntimeGeneration,
  WorldAssetPreloader,
  PresentationClock,
  BrowserProfiler,
  FixedStepAccounting,
  observeFixedTick,
  pixelDeviceFacts,
  sessionStatus,
  recoverableTransition,
  retainRenderAssets,
  updateMeshStreaming,
  admitPreparedScene,
  verifyWorldPayload,
  verifyWorldIdentity,
  DOMException,
  SaveSlots: MemorySlots,
  TextEncoder,
  URLSearchParams,
  location: { search: '?measure=1', pathname: '/index.html' },
  document: {
    documentElement: { dataset: {} },
    querySelector: () => element('nav'),
    getElementById: element,
    addEventListener() {},
    hidden: false,
  },
  performance: { now: () => 100, getEntriesByType: () => [] },
  window: {},
  requestAnimationFrame: (callback) => callbacks.push(callback),
  ResizeObserver: class {
    observe() {}
  },
  configureGameCamera() {},
  resizeRenderer() {},
  loadRenderAssets: async () => {
    if (assetGate) await assetGate;
    if (assetFailure) throw new Error(assetFailure);
  },
  rendererFixture: renderer,
  SimulationFixture: FakeSimulation,
});
let source = await readFile(new URL('../../web/player.js', import.meta.url), 'utf8');
source = source.replace(/^import[\s\S]*?from '[^']+';\s*/gm, '').replace('boot().catch(fail);', '');
vm.runInContext(source, context, { filename: 'web/player.js' });
vm.runInContext(
  "renderer=rendererFixture; WasmSimulation=SimulationFixture; scene={id:'test'}; manifest={};",
  context,
);
await vm.runInContext('restart()', context);
assert.deepEqual(JSON.parse(JSON.stringify(hostOptions.pointerWorld(0.2, 0.4))), [2, 4, 0]);
vm.runInContext('draw(120)', context);
assert.equal(counts.draws, 1);
assert.equal(counts.camera, 1, 'Authored camera should follow every presented frame');
throwDraw = true;
callbacks.shift()(140);
assert.equal(element('error').hidden, false);
assert.equal(callbacks.length, 1, 'Fault must leave exactly one scheduled recovery loop');
const updatesAtFault = counts.updates;
callbacks.shift()(160);
assert.equal(counts.updates, updatesAtFault, 'Faulted simulation must not be queried repeatedly');
assert.equal(callbacks.length, 1);
throwDraw = false;
await vm.runInContext('restart()', context);
callbacks.shift()(180);
assert.equal(element('error').hidden, true);
assert.equal(element('pause').disabled, false);
assert.equal(counts.draws, 3, 'Restart preflights the replacement and resumes one RAF loop');
assert.equal(callbacks.length, 1);
assert.deepEqual(Object.keys(context.window.enginePlayer).sort(), [
  'claimController',
  'controllers',
  'inputPreferences',
  'platform',
  'profile',
  'progress',
  'ready',
  'recording',
  'releaseController',
  'rendererRecovery',
  'report',
  'resetProfile',
  'setInputPreferences',
  'setProfiling',
  'simulateDeviceLoss',
  'snapshot',
  'uiState',
]);

// Pause/Resume must change input admission before any later requestAnimationFrame.
const queuedBeforePause = callbacks.length;
element('pause').listeners.get('click')();
assert.equal(vm.runInContext('host.enabled', context), false);
element('pause').listeners.get('click')();
assert.equal(
  vm.runInContext('host.enabled', context),
  true,
  'Immediate post-Resume keydown must be eligible',
);
assert.equal(
  callbacks.length,
  queuedBeforePause,
  'Transport boundary does not require another RAF',
);

// SaveSlots' actual key/size/JSON contracts run against an in-memory storage adapter.
// Wasm validation and render downloads are fault-injected at their real player boundaries.
vm.runInContext(
  "saves=new SaveSlots('standalone:/index.html','test'); simulation.tick=40; updateControls();",
  context,
);
assert.equal(element('save').disabled, false);
const savedRuntime = vm.runInContext('simulation', context);
await vm.runInContext('saveSlot()', context);
assert.equal(stored.size, 1);
assert.equal(vm.runInContext('running', context), true, 'Saving resumes the prior running state');
assert.equal(vm.runInContext('simulation', context), savedRuntime);
assert.match(element('save-status').textContent, /Saved.*quick.*40/);
vm.runInContext('simulation.tick=90', context);
let releaseAssets;
assetGate = new Promise((resolve) => {
  releaseAssets = resolve;
});
const loadingSave = vm.runInContext('loadSlot()', context);
await new Promise((done) => setImmediate(done));
assert.equal(element('load').disabled, true);
assert.equal(element('save').disabled, true);
assert.equal(vm.runInContext('running', context), false);
assert.equal(
  savedRuntime.freed,
  undefined,
  'Current runtime stays alive while restored assets load',
);
assert.equal(vm.runInContext('simulation', context), savedRuntime);
await assert.rejects(vm.runInContext('restart()', context), /still in progress/);
context.window.enginePlayer.setProfiling(true);
releaseAssets();
await loadingSave;
assetGate = null;
assert.equal(savedRuntime.freed, true);
assert.equal(vm.runInContext('simulation.tick', context), 40);
assert.equal(
  vm.runInContext('simulation.profiling', context),
  true,
  'Admission reconciles a profiling toggle made during pending assets',
);
assert.equal(vm.runInContext('running', context), false, 'Successful load remains paused');
assert.equal(element('pause').textContent, 'Resume');
assert.match(element('save-status').textContent, /Loaded.*40.*Paused/);
assert(
  counts.cleared > 0 && counts.stopped > 0 && counts.resets > 0,
  'Transitions reset physical input and audio',
);
const preserved = vm.runInContext('simulation', context);
const slotKey = [...stored.keys()][0];
const goodItem = structuredClone(stored.get(slotKey));
for (const json of [
  '{broken',
  JSON.stringify({ build: 'other-build' }),
  JSON.stringify({ build: 'fixture-a', corrupt: true }),
  'x'.repeat(8 * 1024 * 1024 + 1),
]) {
  stored.set(slotKey, { ...goodItem, json });
  const freed = counts.freed;
  await assert.rejects(vm.runInContext('loadSlot()', context));
  assert.equal(vm.runInContext('simulation', context), preserved);
  assert.equal(preserved.freed, undefined);
  assert.equal(preserved.tick, 40);
  assert.equal(vm.runInContext('running', context), false);
  assert.equal(element('load').disabled, false, 'Failed admission releases the busy controls');
  assert(counts.freed >= freed);
}
stored.set(slotKey, goodItem);
assetFailure = 'Asset hash mismatch';
await assert.rejects(vm.runInContext('loadSlot()', context), /Asset hash mismatch/);
assert.equal(vm.runInContext('simulation', context), preserved);
assert.equal(preserved.freed, undefined);
assetFailure = null;
throwDraw = true;
await assert.rejects(vm.runInContext('loadSlot()', context), /game fault/);
assert.equal(
  vm.runInContext('simulation', context),
  preserved,
  'Draw admission cannot replace a valid active runtime',
);
throwDraw = false;
storageFailure = 'Storage quota exhausted';
await assert.rejects(vm.runInContext('saveSlot()', context), /quota/);
assert.equal(vm.runInContext('simulation', context), preserved);
storageFailure = null;
element('save-slot').value = '../bad';
await assert.rejects(vm.runInContext('saveSlot()', context), /Save slot/);
element('save-slot').value = 'missing';
element('load').listeners.get('click')();
await new Promise((done) => setImmediate(done));
assert.equal(element('error').hidden, true, 'Save/load failures are nonfatal player messages');
assert.match(
  element('save-status').textContent,
  /Load failed:.*No save exists.*Current game retained/,
);
assert.equal(element('save-status').dataset.error, 'true');
assert.equal(vm.runInContext('faulted', context), false);
// A new storage object with the same origin/path/scene namespace finds the persisted slot.
element('save-slot').value = 'quick';
vm.runInContext("saves=new SaveSlots('standalone:/index.html','test'); running=true;", context);
await vm.runInContext('loadSlot()', context);
assert.equal(vm.runInContext('simulation.tick', context), 40);
assert.equal(vm.runInContext('running', context), false);

// A successful retry replaces an obsolete rejection message at its committed
// admission boundary, without changing how the failed attempt was reported.
context.admitPreparedScene = async ({ onActivated }) => onActivated();
vm.runInContext(
  `saveMessage('Transition rejected; current scene retained: injected failure', true);
   simulation.session_status_json = () => JSON.stringify({phase: 'prepared', epoch: 1});
   preparePendingTransition();`,
  context,
);
await new Promise((done) => setImmediate(done));
assert.equal(element('save-status').textContent, 'Scene transition complete.');
assert.equal(element('save-status').dataset.error, 'false');
assert.equal(vm.runInContext('transitionLoading', context), false);

const cancelled = [];
await assert.rejects(
  readBounded(
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array(5));
        },
        cancel() {
          cancelled.push(true);
        },
      }),
    ),
    4,
  ),
  /byte limit/,
);
assert.equal(cancelled.length, 1, 'Over-limit downloads must cancel the stream');
await assert.rejects(
  readBounded(new Response('abc', { headers: { 'content-length': '5' } }), 4),
  /byte limit/,
);
await assert.rejects(
  loadRenderAssets({ missing_assets: () => '["../../secret"]', missing_textures: () => '[]' }, {}),
  /content-addressed/,
);
const oldFetch = globalThis.fetch;
let imported = false;
try {
  globalThis.fetch = async () => new Response(new Uint8Array([1, 2, 3]));
  await assert.rejects(
    loadRenderAssets(
      {
        missing_assets: () => JSON.stringify(['0'.repeat(64)]),
        missing_textures: () => '[]',
        import_glb: () => {
          imported = true;
        },
      },
      {},
    ),
    /SHA256 integrity/,
  );
  assert.equal(imported, false, 'Mismatched content bytes must never reach the renderer');
} finally {
  globalThis.fetch = oldFetch;
}
console.log(
  JSON.stringify(
    {
      ok: true,
      checks: [
        '2D pointer projection and authored camera updates',
        'fault suspends state queries while preserving one RAF loop',
        'restart recovers a faulted runtime and re-enables play controls',
        'measurement API is read-only',
        'Pause/Resume changes physical input admission synchronously before RAF',
        'named saves survive replacement of the storage client under the same path/scene namespace',
        'load retains the current runtime until candidate validation, assets and draw admission succeed',
        'successful load pauses and clears input/audio; concurrent lifecycle changes are rejected',
        'malformed, incompatible, corrupt and over-limit saves preserve active state',
        'asset, renderer and storage errors preserve the runtime and release busy controls',
        'invalid slot names and missing saves report bounded nonfatal errors',
        'successful scene admission replaces a retained earlier transition rejection message',
        'asset stream limits cancel downloads and reject malformed IDs',
        'SHA256 asset verification rejects changed bytes before GPU import',
      ],
    },
    null,
    2,
  ),
);

vm.runInContext('clockAccounting.admit(.05,.05); accumulator += .05;', context);
const debtBefore = context.window.enginePlayer.progress().clock.accumulator_seconds;
for (const reason of ['pause', 'visibility', 'transition', 'load', 'runtime', 'assets']) {
  vm.runInContext(`resetClock('${reason}', true)`, context);
  assert.equal(context.window.enginePlayer.progress().clock.accumulator_seconds, debtBefore);
}
assert(Math.abs(context.window.enginePlayer.progress().clock.reconciliation_error_seconds) < 1e-12);
vm.runInContext("resetClock('fault')", context);
assert.equal(context.window.enginePlayer.progress().clock.accumulator_seconds, 0);
assert(Math.abs(context.window.enginePlayer.progress().clock.reconciliation_error_seconds) < 1e-12);

assert(counts.savedCandidates > 0, 'Player loads use an independently validated saved candidate');

// Actual RAF branches preserve already-admitted debt while excluding long pause
// and asset waits; resumption consumes only that debt, not the suspended wall span.
vm.runInContext(
  'delete simulation.session_status_json; clockAccounting.admit(.04,.04); accumulator += .04; running=false; loadingAssets=false; previous=1000;',
  context,
);
let beforeWaitSteps = counts.steps;
const beforeWaitDiscarded = context.window.enginePlayer.progress().clock.reset_discarded_seconds;
vm.runInContext('draw(11000)', context);
assert.equal(counts.steps, beforeWaitSteps);
assert(Math.abs(context.window.enginePlayer.progress().clock.accumulator_seconds - 0.04) < 1e-12);
vm.runInContext('running=true; loadingAssets=true; draw(31000)', context);
assert.equal(counts.steps, beforeWaitSteps, 'Loading cannot consume a queued fixed tick');
vm.runInContext('loadingAssets=false; draw(31000)', context);
assert.equal(
  counts.steps - beforeWaitSteps,
  2,
  'Resume consumes two admitted ticks, not30seconds of waiting',
);
const afterWaitClock = context.window.enginePlayer.progress().clock;
assert(Math.abs(afterWaitClock.accumulator_seconds - (0.04 - 2 / 60)) < 1e-12);
assert.equal(afterWaitClock.reset_discarded_seconds, beforeWaitDiscarded);
assert(Math.abs(afterWaitClock.reconciliation_error_seconds) < 1e-12);

// A game-paused save has one resume path, shared by toolbar and mapped input.
vm.runInContext("simulation.controls={pause_action:'pause',paused:false}; running=true;", context);
element('pause').listeners.get('click')();
assert.equal(vm.runInContext('simulation.controls.paused', context), true);
await vm.runInContext('saveSlot()', context);
await vm.runInContext('loadSlot()', context);
assert.equal(vm.runInContext('simulation.controls.paused', context), true);
assert.equal(vm.runInContext('playing()', context), false);
element('pause').listeners.get('click')();
assert.equal(vm.runInContext('simulation.controls.paused', context), false);
assert.equal(vm.runInContext('host.enabled', context), true);
assert.equal(vm.runInContext("host.onControlSample({keys:['KeyP']},false)", context), true);
assert.equal(vm.runInContext('playing()', context), false);
vm.runInContext("host.onControlSample({keys:['KeyP']},true)", context);
assert.equal(vm.runInContext('playing()', context), false, 'Key repeats do not resume');
await vm.runInContext('saveSlot()', context);
await vm.runInContext('loadSlot()', context);
vm.runInContext("host.onControlSample({keys:['KeyP']},false)", context);
assert.equal(vm.runInContext('simulation.controls.paused', context), false);
assert.equal(vm.runInContext('playing()', context), true, 'One mapped key resumes a loaded pause');
vm.runInContext("host.onControlAction('pause',1)", context);
assert.equal(vm.runInContext('playing()', context), false, 'UI pause uses the same authority');
console.log(
  'Registered controls: toolbar, mapped key, repeat, UI, paused save and single resume passed',
);

vm.runInContext(
  'host.sampleGamepads=()=>[{buttons:[1]}]; pauseGamepadHeld=false; pollPauseGamepad()',
  context,
);
assert.equal(vm.runInContext('playing()', context), true, 'Gamepad can resume');
vm.runInContext('pollPauseGamepad()', context);
assert.equal(vm.runInContext('playing()', context), true, 'Held gamepad does not toggle twice');
vm.runInContext(
  'host.sampleGamepads=()=>[]; pollPauseGamepad(); host.sampleGamepads=()=>[{buttons:[1]}]; pollPauseGamepad()',
  context,
);
assert.equal(
  vm.runInContext('playing()', context),
  false,
  'Released and re-pressed gamepad pauses',
);

vm.runInContext('loadingAssets=true; updateControls()', context);
assert.equal(
  element('pause').disabled,
  true,
  'Pause cannot advertise an unavailable asset-loading command',
);
vm.runInContext('loadingAssets=false; updateControls()', context);
assert.equal(element('pause').disabled, false);

vm.runInContext(
  `
  host.sampleGamepads=()=>[];
  simulation.controls={pause_action:'pause',paused:true};
  simulation.current_tick=()=>7;
  simulation.needs_paused_steps=()=>simulation.controls.paused;
  simulation.action_step=(_ticks,input)=>{
    const frame=JSON.parse(input);
    if(Object.keys(frame.actions).length || frame.messages.length) throw Error('Paused input leaked');
    simulation.pausedCalls=(simulation.pausedCalls||0)+1;
  };
  running=false; loadingAssets=false; operationBusy=false; previous=1000;
  resetClock('runtime'); draw(1050);
`,
  context,
);
assert.equal(vm.runInContext('simulation.pausedCalls', context), 3);
assert.equal(context.window.enginePlayer.progress().clock.paused_domain_samples, 3);
assert(Math.abs(context.window.enginePlayer.progress().clock.reconciliation_error_seconds) < 1e-12);
console.log('Player RAF pumps bounded neutral domain samples while gameplay stays paused');

// PS-8: when kernel-paused and no independent time domain needs paused steps, a pending
// platform batch still drives a single neutral paused step per frame without advancing ticks.
vm.runInContext(
  `
  simulation.needs_paused_steps=()=>false;
  simulation.neutralPlatformBatches=[];
  simulation.action_step=(_ticks,input)=>{
    simulation.neutralPlatformBatches.push(JSON.parse(input));
  };
  let due = true;
  platform = {
    neutralStepDue: () => due,
    beforeStep: () => {
      due = false;
      return [{ channel: 'engine.platform@1', entity: '00000000-0000-0000-0000-000000000000', payload: { kind: 'clock.sample' } }];
    },
    afterStep: () => { platform.afterCount = (platform.afterCount || 0) + 1; },
    stepFailed: () => { platform.failedCount = (platform.failedCount || 0) + 1; },
    hook: () => null,
  };
  previous=1100;
  draw(1116);
  draw(1132);
`,
  context,
);
assert.equal(vm.runInContext('simulation.neutralPlatformBatches.length', context), 1);
assert.equal(
  vm.runInContext('simulation.neutralPlatformBatches[0].messages[0].channel', context),
  'engine.platform@1',
);
assert.equal(vm.runInContext('platform.afterCount', context), 1);
vm.runInContext('platform = null;', context);
console.log('Player RAF pumps neutral platform steps while kernel-paused (PS-8)');

// PX-16 web half: rendered-only rAF pacing preserves 60 Hz simulation across skipped vsyncs,
// clamps overload to tick_cap / 60 with exact clock accounting, and reports pacer telemetry.
{
  const drawsBefore = counts.draws;
  vm.runInContext(
    `
    simulation.controls = null;
    simulation.tick = 10;
    simulation.current_tick = () => simulation.tick;
    simulation.action_step = () => { simulation.tick++; };
    running = true; loadingAssets = false; operationBusy = false;
    resetClock('fault'); previous = 1200;
    host.ui.lastChanged = true;
    const pacerLog = { vsync: [], observe: [], overloaded: 0, cap: 3, allow: [false, true, true] };
    pacer = {
      vsync: (t) => { pacerLog.vsync.push(t); return pacerLog.allow.shift() ?? true; },
      tick_cap: () => pacerLog.cap,
      observe: (t, _sim, uiChanged) => { pacerLog.observe.push({ t, uiChanged }); },
      overloaded: () => { pacerLog.overloaded++; },
      set_suspended: () => {},
      touch: () => {},
      report_json: () => JSON.stringify({ state: 'idle', rate: 30, overloads: pacerLog.overloaded }),
    };
    globalThis.__pacerLog = pacerLog;
    // Skipped vsync at 1216.67 ms: previous stays 1200, no step or draw, uiChanged is undefined.
    draw(1216.6667);
  `,
    context,
  );
  assert.equal(counts.draws, drawsBefore, 'Skipped vsync must not draw');
  assert.equal(
    vm.runInContext('previous', context),
    1200,
    'Skipped vsync must not advance previous',
  );
  assert.equal(vm.runInContext('simulation.tick', context), 10, 'Skipped vsync must not step');
  // Rendered vsync at 1233.34 ms: admits 33.34 ms across the skipped callback -> 2 ticks at 60 Hz.
  vm.runInContext('draw(1233.34);', context);
  assert.equal(counts.draws, drawsBefore + 1, 'Rendered vsync must draw once');
  assert.equal(
    vm.runInContext('simulation.tick', context),
    12,
    'Rendered vsync must preserve 60 Hz sim rate',
  );
  // Overload stall at 1500 ms (266.66 ms > tick_cap 3/60 = 50 ms): clamps and marks overloaded.
  vm.runInContext('draw(1500);', context);
  assert.equal(
    vm.runInContext('__pacerLog.overloaded', context),
    1,
    'Overload stall must notify pacer.overloaded()',
  );
  assert.equal(
    vm.runInContext('simulation.tick', context),
    15,
    'Overload stall must admit exactly tick_cap ticks',
  );
  assert.equal(vm.runInContext('__pacerLog.observe[0].uiChanged', context), undefined);
  assert.equal(vm.runInContext('__pacerLog.observe[1].uiChanged', context), true);
  assert.deepEqual(JSON.parse(JSON.stringify(context.window.enginePlayer.progress().pacer)), {
    state: 'idle',
    rate: 30,
    overloads: 1,
  });
  assert.deepEqual(JSON.parse(JSON.stringify(context.window.enginePlayer.profile().pacer)), {
    state: 'idle',
    rate: 30,
    overloads: 1,
  });
  assert(
    Math.abs(context.window.enginePlayer.progress().clock.reconciliation_error_seconds) < 1e-12,
    'Paced overload clamping must keep FixedStepAccounting reconciliation exact',
  );
  vm.runInContext('pacer = null; running = false; delete globalThis.__pacerLog;', context);
}
console.log('Player ship RAF pacing preserves 60 Hz simulation and clock accounting (PX-16)');

// A lost renderer changes only device ownership. The live simulation, active
// save storage and clock tick stay retained while the candidate is admitted.
const recoveryOwner = vm.runInContext('simulation', context);
const beforeRecoverySave = recoveryOwner.save_game('proof');
const beforeRecoverySteps = counts.steps;
const beforeRecoveryClears = counts.cleared;
let oldRendererFreed = false;
renderer.free = () => {
  oldRendererFreed = true;
};
renderer.render_status_json = () => '{"status":"lost","reason":"injected"}';
const replacement = { ...renderer, render_status_json: () => '{"status":"ready"}', free() {} };
context.replacementRenderer = replacement;
vm.runInContext('ArenaRenderer={create:async()=>replacementRenderer};draw(1200)', context);
await vm.runInContext('rendererRecovery.pending', context);
await new Promise((resolve) => setImmediate(resolve));
assert.equal(vm.runInContext('renderer', context), replacement);
assert.equal(vm.runInContext('simulation', context), recoveryOwner);
assert.equal(recoveryOwner.save_game('proof'), beforeRecoverySave);
assert.equal(counts.steps, beforeRecoverySteps, 'recovery never invents simulation ticks');
assert.ok(counts.cleared > beforeRecoveryClears, 'lost device releases capture');
assert.ok(oldRendererFreed, 'old GPU freed only after candidate publication');
assert.equal(vm.runInContext('recoveringRenderer', context), false);
console.log('Player retains runtime, exact save and input tick history across GPU reconstruction');

// Steady-state Wasm->JS fast paths bypass JSON serialization when exposed by the runtime.
{
  let missingJsonCalls = 0;
  let fastMissingCalls = 0;
  let controlsJsonCalls = 0;
  let fastPausedCalls = 0;
  let fullHostJsonCalls = 0;
  let slimHostJsonCalls = 0;
  const savedMissingAssets = replacement.missing_assets;
  const savedMissingTextures = replacement.missing_textures;
  replacement.missing_assets = () => {
    missingJsonCalls++;
    return '[]';
  };
  replacement.missing_textures = () => {
    missingJsonCalls++;
    return '[]';
  };
  replacement.has_missing_resources = () => {
    fastMissingCalls++;
    return false;
  };
  const sim = vm.runInContext('simulation', context);
  const savedPlayerControls = sim.player_controls_json;
  const savedGameHostState = sim.game_host_state_json;
  sim.controls = { pause_action: 'pause', paused: false };
  sim.player_controls_json = () => {
    controlsJsonCalls++;
    return JSON.stringify(sim.controls);
  };
  sim.is_player_paused = () => {
    fastPausedCalls++;
    return Boolean(sim.controls?.paused);
  };
  sim.game_host_state_json = () => {
    fullHostJsonCalls++;
    return savedGameHostState.call(sim);
  };
  sim.player_host_state_json = () => {
    slimHostJsonCalls++;
    return JSON.stringify({
      tick: sim.tick ?? 1,
      scene: { id: 'test', entities: {} },
      entities: [],
      events: [],
    });
  };
  vm.runInContext(
    'host.sampleGamepads = undefined; running = true; loadingAssets = false; operationBusy = false; previous = 2000; draw(2005);',
    context,
  );
  assert.equal(fastMissingCalls, 1, 'Fast path queries renderer.has_missing_resources once');
  assert.equal(missingJsonCalls, 0, 'Fast path skips JSON missing_* calls');
  assert(fastPausedCalls > 0, 'Fast path queries simulation.is_player_paused');
  assert.equal(controlsJsonCalls, 0, 'Fast path skips player_controls_json on steady-state draw');
  assert.equal(slimHostJsonCalls, 1, 'Fast path queries simulation.player_host_state_json once');
  assert.equal(
    fullHostJsonCalls,
    0,
    'Fast path skips full game_host_state_json on steady-state draw',
  );
  sim.controls.paused = true;
  assert.equal(vm.runInContext('playing()', context), false, 'Fast path reflects paused state');
  assert.equal(controlsJsonCalls, 0, 'playing() uses is_player_paused without JSON parsing');
  delete sim.player_host_state_json;
  vm.runInContext('running = true; previous = 2005; draw(2010);', context);
  assert.equal(
    fullHostJsonCalls,
    1,
    'Fallback queries game_host_state_json when player_host_state_json is absent',
  );
  delete replacement.has_missing_resources;
  replacement.missing_assets = savedMissingAssets;
  replacement.missing_textures = savedMissingTextures;
  delete sim.is_player_paused;
  sim.player_controls_json = savedPlayerControls;
  sim.game_host_state_json = savedGameHostState;
  console.log(
    'Player steady-state fast paths skip per-frame missing_*, player_controls and full game_host JSON',
  );
}
