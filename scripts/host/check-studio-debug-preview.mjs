// Actual Studio preview operation with controlled admission failures. GPU proof is separate.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { verifyDebugFrame } from '../../web/debug-panel.js';
import { RuntimeGeneration } from '../../web/player-runtime.js';
const source = readFileSync(new URL('../../web/app.js', import.meta.url), 'utf8');
const operation = source.slice(
  source.indexOf('async function previewDebugFrame('),
  source.indexOf('// Exact-state previews'),
);
const snapshot = { tick: 30, state_hash: 'exact', resources: { counter: 7 } };
const frame = () => ({
  scene: { id: 'authored' },
  checkpoint: { tick: 30 },
  snapshot: structuredClone(snapshot),
  identity: { session_id: 'session', generation: 0, tick: 30, state_hash: 'exact' },
});
function fixture() {
  const original = { name: 'original' };
  const state = {
    ready: true,
    renderer: { camera_json: () => '{}' },
    game: original,
    running: true,
    scene: { authored: true },
    submittedFrames: 1,
  };
  const runtimeGeneration = new RuntimeGeneration();
  let frees = 0,
    installs = 0,
    restores = 0;
  const context = vm.createContext({
    state,
    runtimeGeneration,
    structuredClone,
    DOMException,
    verifyDebugFrame,
    studioControlsBusy: () => Boolean(state.runtimeLoading),
    invalidateRuntimeWork: () => runtimeGeneration.invalidate(),
    WasmSimulation: {
      from_checkpoint() {
        restores++;
        return { state_json: () => JSON.stringify(snapshot), free: () => frees++ };
      },
    },
    gameHost: {
      enabled: true,
      uiState: () => ({ viewport: [960, 540], elements: { hud: { rect: [0, 0, 960, 56] } } }),
    },
    runtimeAssetUrl: (id) => id,
    importedAsset() {},
    loadRenderAssets: async () => {},
    installGame(candidate, running) {
      installs++;
      state.game = candidate;
      state.running = running;
      state.submittedFrames++;
    },
    canvas: { width: 960, height: 540, getBoundingClientRect: () => ({ width: 960, height: 540 }) },
    resize() {},
    updateTransport() {},
    pruneStudioAssets() {},
    syncState() {},
    record() {},
    worldPreloader: { refresh() {} },
  });
  vm.runInContext(operation, context);
  return {
    state,
    context,
    original,
    runtimeGeneration,
    counts: () => ({ frees, installs, restores }),
    run: (value = frame()) => context.previewDebugFrame(value),
  };
}
{
  const f = fixture();
  const receipt = await f.run();
  assert.equal(receipt.tick, 30);
  assert.equal(receipt.state_hash, 'exact');
  assert.equal(receipt.ui.elements.hud.rect[3], 56);
  assert.equal(f.state.exactPreview, true);
  assert.equal(f.state.running, false);
  assert.equal(f.state.runtimeLoading, false);
  assert.deepEqual(f.counts(), { frees: 0, installs: 1, restores: 1 });
  assert.deepEqual(f.state.scene, { authored: true });
}
for (const failure of ['snapshot', 'identity', 'asset', 'admission-mutates-state', 'superseded']) {
  const f = fixture();
  const value = frame();
  if (failure === 'snapshot') value.snapshot.resources.counter = 8;
  if (failure === 'identity') value.identity.tick++;
  if (failure === 'asset')
    f.context.loadRenderAssets = async () => {
      throw new Error('asset failed');
    };
  if (failure === 'admission-mutates-state')
    f.context.loadRenderAssets = async (_renderer, candidate) => {
      candidate.state_json = () => JSON.stringify({ ...snapshot, tick: 31 });
    };
  if (failure === 'superseded')
    f.context.loadRenderAssets = async () => {
      f.runtimeGeneration.invalidate();
      // A newer operation owns these flags; the old failure cannot clear them.
      f.state.runtimeLoading = 'new owner';
    };
  await assert.rejects(f.run(value));
  assert.equal(f.state.game, f.original);
  assert.equal(f.counts().installs, 0);
  assert.equal(f.counts().frees, 1);
  if (failure === 'superseded') assert.equal(f.state.runtimeLoading, 'new owner');
  else {
    assert.equal(f.state.runtimeLoading, false);
    assert.equal(f.state.running, true);
  }
}
{
  const f = fixture();
  let release;
  f.context.loadRenderAssets = () =>
    new Promise((resolve) => {
      release = resolve;
    });
  const value = frame();
  const pending = f.run(value);
  value.snapshot.resources.counter++;
  value.identity.tick++;
  await assert.rejects(f.run(), /operation is in progress/);
  release();
  assert.equal((await pending).tick, 30, 'Async caller edits cannot repin the observation');
}
for (const flag of ['busy', 'pending', 'runtimeLoading']) {
  const f = fixture();
  f.state[flag] = true;
  await assert.rejects(f.run(), /operation is in progress/);
  assert.equal(f.counts().restores, 0);
}
console.log(
  'Studio direct preview: exact state, admission, busy/supersession and immutable input checks passed',
);
