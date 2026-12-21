// Exercise the shipped Studio/player admission functions with failures at their
// Wasm, asset, renderer and UI boundaries. This is not GPU or Wasm evidence.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import { RuntimeGeneration } from '../../web/player-runtime.js';
import { SaveSlots } from '../../web/game-host.js';

const sources = {
  player: await readFile(new URL('../../web/player.js', import.meta.url), 'utf8'),
  studioRuntime: await readFile(new URL('../../web/app/runtime.js', import.meta.url), 'utf8'),
  studioSaves: await readFile(
    new URL('../../web/app/export-and-saves.js', import.meta.url),
    'utf8',
  ),
};
function section(source, start, end) {
  const first = source.indexOf(start);
  const last = source.indexOf(end, first);
  assert(first >= 0 && last > first, `Missing source boundary: ${start}`);
  return source.slice(first, last);
}
const saveJson = '{"opaque":"original progress envelope"}';
const preparationHash = 'd'.repeat(64);

function fixture(kind) {
  const boundary = { failure: null, gate: null, candidates: [], calls: [], retained: [] };
  function runtime(name) {
    const value = { name, tick: name === 'active' ? 91 : 0, durable: { unlocked: ['a', 'b'] } };
    return {
      freed: 0,
      state_json: () => JSON.stringify(value),
      scene_json: () => JSON.stringify({ id: 'scene-one' }),
      catalog_json: () => JSON.stringify({ actions: {} }),
      game_host_state_json: () => JSON.stringify({ ...value, scene: { id: 'scene-one' } }),
      progress_candidate(json, hash) {
        boundary.calls.push({ json, hash });
        if (boundary.failure === 'validation') throw new Error('Injected validation failure');
        if (hash !== preparationHash) throw new Error('progress_preparation_conflict');
        const candidate = runtime('candidate');
        boundary.candidates.push(candidate);
        return candidate;
      },
      set_profiling() {},
      free() {
        this.freed++;
      },
    };
  }
  const owner = runtime('active');
  const original = owner.state_json();
  const renderer = {
    camera_json: () => '{}',
    draw() {
      if (boundary.failure === 'draw') throw new Error('Injected draw failure');
    },
  };
  const host = {
    clearInput() {},
    stopVoices() {},
    reset() {},
    configure() {},
    update() {
      if (boundary.failure === 'ui') throw new Error('Injected UI admission failure');
    },
  };
  const generation = new RuntimeGeneration();
  const state = {
    game: owner,
    editor: null,
    renderer,
    playing: true,
    running: true,
    runtimeLoading: false,
    runtimeStepping: false,
    eventKeys: new Set(),
    snapshot: JSON.parse(owner.game_host_state_json()),
  };
  const context = vm.createContext({
    worldPreloader: { refresh() {}, cancel() {}, status: () => ({ phase: 'idle' }) },
    state,
    renderer,
    simulation: owner,
    snapshot: state.snapshot,
    tick: 91,
    running: true,
    faulted: false,
    loadingAssets: false,
    transitionLoading: false,
    operationBusy: false,
    recoveringRenderer: false,
    manifest: {},
    // player.js attaches its platform slice and ship frame pacer when a runtime is installed.
    platform: null,
    pacer: null,
    host,
    gameHost: host,
    errorPanel: { hidden: true },
    profiler: { enabled: false, span: (_name, run) => run(), spanAsync: (_name, run) => run() },
    runtimeGeneration: generation,
    invalidateRuntimeWork: () => generation.invalidate(),
    configureGameCamera() {},
    readCamera: () => null,
    verifyWorldIdentity() {},
    retainRenderAssets(_renderer, runtimes) {
      boundary.retained = runtimes;
    },
    async loadRenderAssets() {
      if (boundary.gate) await boundary.gate;
      if (boundary.failure === 'assets') throw new Error('Injected asset admission failure');
    },
    runtimeAssetUrl() {},
    importedAsset() {},
    drawSubmitted: (candidate) => renderer.draw(candidate),
    pruneStudioAssets() {},
    syncState() {
      state.snapshot = JSON.parse(state.game.game_host_state_json());
    },
    resetClock() {},
    updateControls() {},
    updateHost() {},
    updateTransport() {},
    renderInspector() {},
    record() {},
    notify() {},
    fail() {},
    keys: new Set(),
    dash: false,
    location: { pathname: '/' },
    TextEncoder,
    DOMException,
    SaveSlots,
    saveJson,
    preparationHash,
  });
  if (kind === 'player') {
    vm.runInContext(
      section(
        sources.player,
        'async function playerOperation(',
        'function preparePendingTransition(',
      ) +
        section(
          sources.player,
          'async function loadReviewedProgress(',
          "document.getElementById('progress-saves')",
        ),
      context,
    );
  } else {
    vm.runInContext(
      section(sources.studioRuntime, 'function installGame(', 'async function startGame(') +
        section(sources.studioSaves, 'async function loadGameJson(', 'async function renderSaves('),
      context,
    );
  }
  return {
    boundary,
    owner,
    generation,
    load: () =>
      vm.runInContext(
        kind === 'player'
          ? 'loadReviewedProgress(saveJson, preparationHash, simulation)'
          : 'loadGameJson(saveJson, false, preparationHash)',
        context,
      ),
    active: () => (kind === 'player' ? context.simulation : state.game),
    running: () => (kind === 'player' ? context.running : state.running),
    busy: () => (kind === 'player' ? context.operationBusy : state.runtimeLoading),
    assertPreserved() {
      assert.equal(this.active(), owner);
      assert.equal(owner.freed, 0);
      assert.equal(owner.state_json(), original);
      assert.equal(this.busy(), false);
      assert(boundary.candidates.every((candidate) => candidate.freed === 1));
    },
  };
}

for (const kind of ['player', 'studio']) {
  for (const failure of ['validation', 'assets', 'draw', 'ui']) {
    const check = fixture(kind);
    check.boundary.failure = failure;
    await assert.rejects(check.load(), /Injected/);
    check.assertPreserved();
    assert.equal(check.running(), true, `${kind} restores the prior running state on ${failure}`);
    assert.deepEqual(check.boundary.calls, [{ json: saveJson, hash: preparationHash }]);
  }
  const stale = fixture(kind);
  let release;
  stale.boundary.gate = new Promise((resolve) => {
    release = resolve;
  });
  const pending = stale.load();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(stale.active(), stale.owner);
  assert.equal(
    stale.owner.freed,
    0,
    `${kind} keeps the original runtime alive during asset loading`,
  );
  assert.equal(stale.busy(), true);
  // The real lifecycle token rejects a candidate invalidated while assets wait.
  stale.generation.invalidate();
  release();
  await assert.rejects(pending, /Superseded/);
  assert.equal(stale.active(), stale.owner);
  assert.equal(stale.owner.freed, 0);
  assert.equal(stale.boundary.candidates[0].freed, 1);
  const success = fixture(kind);
  await success.load();
  assert.notEqual(success.active(), success.owner);
  assert.equal(success.owner.freed, 1);
  assert.equal(success.active().freed, 0);
  assert.equal(success.running(), false);
  assert.equal(success.busy(), false);
  assert.deepEqual(success.boundary.calls, [{ json: saveJson, hash: preparationHash }]);
}
console.log(
  JSON.stringify(
    {
      ok: true,
      checks: [
        'Studio/player retain exact active runtime state on progress validation, asset, draw and UI admission failures',
        'Candidate failures free the candidate once and release busy controls',
        'Original prepared hash and source JSON reach the Wasm candidate boundary unchanged',
        'Lifecycle invalidation during asset loading rejects a superseded progress candidate',
        'Successful admission replaces the runtime once and leaves the fresh game paused',
      ],
    },
    null,
    2,
  ),
);
