// Exercise the shipped controller with lost replies and unavailable tab storage.
import assert from 'node:assert/strict';
import { mountDebugger, verifyDebugFrame } from '../../web/debug-panel.js';

const elements = new Map();
const button = (operation) => ({
  dataset: { debug: operation },
  addEventListener(_event, handler) {
    this.click = handler;
  },
});
const buttons = ['start', 'step', 'retry'].map(button);
globalThis.document = {
  getElementById(id) {
    if (!elements.has(id)) elements.set(id, { value: '', textContent: '' });
    return elements.get(id);
  },
  querySelectorAll: () => buttons,
};
globalThis.sessionStorage = {
  setItem() {
    throw new Error('Storage denied');
  },
};
const errors = [];
const requests = [];
let loseReply = true;
let rejectMalformedRequest = false;
mountDebugger({
  projectId: () => 'fixture',
  scenePath: () => 'scenes/main.scene.json',
  sceneMode: () => 'session',
  onError: (error) => errors.push(error.message),
  preview: () => {},
  api: async (_path, request) => {
    requests.push(structuredClone(request));
    if (loseReply) {
      loseReply = false;
      throw new Error('Connection lost after admission');
    }
    if (rejectMalformedRequest) {
      rejectMalformedRequest = false;
      throw Object.assign(new Error('Malformed debugger request'), { code: 'invalid_request' });
    }
    return {
      identity: {
        session_id: 'fixture-session',
        generation: 0,
        tick: 0,
        mode: 'session',
        active_scene: 'mission',
        local_tick: 0,
        transition_sequence: 1,
      },
      status: 'paused',
      control_token: 'fixture-controller',
    };
  },
});
await buttons[0].click();
assert.equal(requests.length, 1, 'Storage failure must not prevent the request');
assert.equal(requests[0].mode, 'session');
await buttons[0].click();
assert.equal(requests.length, 1, 'An uncertain start must block a second experiment');
await buttons[2].click();
assert.deepEqual(requests[1], requests[0], 'Retry must retain the exact admitted start');
document.getElementById('debug-ticks').value = '1';
document.getElementById('debug-actions').value = '[]';
document.getElementById('debug-assertions').value = '[]';
await buttons[1].click();
assert.equal(requests[2].operation, 'step');
assert.equal(requests[2].control.token, 'fixture-controller');
assert.equal(requests[2].control.expected_tick, 0);
rejectMalformedRequest = true;
document.getElementById('debug-actions').value = '[{"invalid_field": true}]';
await buttons[1].click();
assert.equal(requests.length, 4);
document.getElementById('debug-actions').value = '[]';
await buttons[1].click();
assert.equal(requests.length, 5, 'A known schema rejection must allow a corrected request');
assert.notEqual(requests[4].control.request_id, requests[3].control.request_id);
assert.equal(errors.filter((message) => message.includes('storage is unavailable')).length, 1);
console.log('Debugger preserves uncertain retries and permits corrections after schema rejection');

const state = {
  state_hash: 'complete',
  world_id: 'world',
  world_revision: 'pinned-revision',
  session_tick: 9,
  active_scene: 'mission',
  transition_sequence: 2,
  active: { tick: 3, resources: { progress: { clear: 1 } } },
};
const frame = {
  mode: 'session',
  snapshot: structuredClone(state),
  identity: {
    state_hash: 'complete',
    world_id: 'world',
    world_revision: 'pinned-revision',
    tick: 9,
    active_scene: 'mission',
    local_tick: 3,
    transition_sequence: 2,
  },
};
verifyDebugFrame(state, frame);
verifyDebugFrame(
  {
    active: state.active,
    transition_sequence: 2,
    active_scene: 'mission',
    session_tick: 9,
    state_hash: 'complete',
    world_revision: 'pinned-revision',
    world_id: 'world',
  },
  frame,
);
for (const change of [
  (value) => (value.active.resources.progress.clear = 2),
  (value) => (value.active_scene = 'hub'),
  (value) => (value.session_tick = 3),
  (value) => (value.active.tick = 9),
  (value) => (value.transition_sequence = 3),
]) {
  const changed = structuredClone(state);
  change(changed);
  assert.throws(() => verifyDebugFrame(changed, frame), /does not match/);
}
for (const field of ['world_id', 'world_revision']) {
  const changed = structuredClone(frame);
  changed.identity[field] = 'different';
  assert.throws(() => verifyDebugFrame(state, changed), /does not match/);
}
assert.throws(() => verifyDebugFrame(state, { ...frame, snapshot: null }), /does not match/);
verifyDebugFrame(
  { tick: 3, state_hash: 'legacy' },
  { identity: { tick: 3, state_hash: 'legacy' } },
);
console.log(
  'Campaign debugger uses session guards and verifies every authoritative field without advancing state',
);

// Exercise the shipped Studio preview callback, not a parallel restoration model.
const { readFile } = await import('node:fs/promises');
const vm = await import('node:vm');
const source = await readFile(new URL('../../web/app.js', import.meta.url), 'utf8');
const previewSource = source.slice(source.indexOf('async function previewDebugFrame('));
function previewFixture() {
  let config;
  let candidate;
  let current = true;
  let release;
  let assets = Promise.resolve();
  let installs = 0;
  const original = { name: 'old runtime' };
  const sourceScene = { entities: {} };
  class WasmSimulation {
    constructor() {
      throw new Error('Startup construction is forbidden during debugger preview');
    }
    static from_session_save(world, save) {
      assert.equal(JSON.parse(world).format, 'engine-world');
      assert.equal(JSON.parse(save).format, 'engine-session-save');
      candidate = {
        state_json: () => JSON.stringify(state),
        free() {
          this.freed = true;
        },
      };
      return candidate;
    }
  }
  const studio = {
    path: 'hub.scene.json',
    scene: sourceScene,
    game: original,
    renderer: { camera_json: () => '{}' },
    ready: true,
    project: {},
  };
  const context = vm.createContext({
    worldPreloader: { refresh() {}, cancel() {}, status: () => ({ phase: 'idle' }) },
    mountDebugger: (value) => {
      config = value;
    },
    verifyDebugFrame,
    structuredClone,
    studioControlsBusy: () => Boolean(studio.runtimeLoading),
    gameHost: { uiState: () => ({}) },
    updateTransport() {},
    syncState() {},
    resize() {},
    canvas: { width: 960, height: 540, getBoundingClientRect: () => ({ width: 960, height: 540 }) },
    WasmSimulation,
    api() {},
    fail() {},
    invalidateRuntimeWork() {},
    runtimeGeneration: { begin: () => ({ isCurrent: () => current }) },
    state: studio,
    location: { origin: 'fixture' },
    loadRenderAssets: () => assets,
    runtimeAssetUrl() {},
    importedAsset() {},
    pruneStudioAssets() {},
    record() {},
    DOMException,
    installGame(value, running) {
      assert.equal(running, false);
      studio.game = value;
      installs++;
    },
  });
  vm.runInContext(previewSource, context);
  return {
    config,
    studio,
    original,
    sourceScene,
    candidate: () => candidate,
    installs: () => installs,
    gate() {
      assets = new Promise((resolve) => {
        release = resolve;
      });
    },
    supersede() {
      current = false;
      release();
    },
    failAssets() {
      assets = Promise.reject(new Error('asset admission failed'));
    },
    disableCapability() {
      WasmSimulation.from_session_save = undefined;
    },
  };
}
const previewFrame = {
  ...frame,
  scene: { id: 'scene' },
  checkpoint: {},
  world: { format: 'engine-world' },
  session_save: { format: 'engine-session-save' },
};
{
  const f = previewFixture();
  await f.config.preview(previewFrame);
  assert.equal(f.installs(), 1);
  assert.equal(f.studio.game, f.candidate());
  assert.equal(f.studio.scene, f.sourceScene, 'Preview never replaces authored scene');
}
{
  const f = previewFixture();
  const bad = structuredClone(previewFrame);
  bad.snapshot.active.resources.progress.clear = 9;
  await assert.rejects(f.config.preview(bad), /does not match/);
  assert.equal(f.installs(), 0);
  assert.equal(f.studio.game, f.original);
  assert(f.candidate().freed);
}
{
  const f = previewFixture();
  f.failAssets();
  await assert.rejects(f.config.preview(previewFrame), /asset admission failed/);
  assert.equal(f.studio.game, f.original);
  assert(f.candidate().freed);
}
{
  const f = previewFixture();
  f.gate();
  const pending = f.config.preview(previewFrame);
  f.supersede();
  await assert.rejects(pending, /Superseded debugger preview/);
  assert.equal(f.studio.game, f.original);
  assert(f.candidate().freed);
}
{
  const f = previewFixture();
  f.disableCapability();
  await assert.rejects(f.config.preview(previewFrame), /lacks startup-free/);
  assert.equal(f.studio.game, f.original);
}
console.log(
  'Studio campaign preview restores without startup and rejects mismatch, failed assets and stale ownership',
);
