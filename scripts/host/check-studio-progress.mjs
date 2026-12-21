import { VisualPreview } from '../../web/visual-preview.js';
import { PlaytestRecorder } from '../../web/playtest-recorder.js';
import {
  sessionStatus,
  updateMeshStreaming,
  PresentationClock,
  BrowserProfiler,
  FixedStepAccounting,
  observeFixedTick,
} from '../../web/player-runtime.js';
// Exercise actual Studio draw admission and read-only benchmark telemetry.
// This is a host contract test, not evidence of GPU completion or display presentation.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const appSource = readFileSync(new URL('../../web/app.js', import.meta.url), 'utf8');
const loopSource = readFileSync(new URL('../../web/app/loop.js', import.meta.url), 'utf8');
const runtimeSource = readFileSync(new URL('../../web/app/runtime.js', import.meta.url), 'utf8');
const txSource = readFileSync(new URL('../../web/app/transactions.js', import.meta.url), 'utf8');
const savesSource = readFileSync(
  new URL('../../web/app/export-and-saves.js', import.meta.url),
  'utf8',
);
const allStudioSource = [appSource, loopSource, runtimeSource, txSource, savesSource].join('\n');
const first = loopSource.indexOf('function drawSubmitted(');
const last = loopSource.indexOf('if (!playMode)', first);
assert(first >= 0 && last > first);
const functions = loopSource.slice(first, last);
function fixture() {
  let clock = 10,
    draws = 0,
    failDraw = false;
  const state = {
    renderer: {
      draw() {
        if (failDraw) throw new Error('Injected draw failure');
        draws++;
      },
      set_scene_camera() {},
      capabilities_json: () => '{}',
      camera_json: () => '{}',
      missing_assets: () => '[]',
      missing_textures: () => '[]',
    },
    ready: true,
    connected: true,
    applicationIdentity: 'factory-a',
    path: 'scenes/main.scene.json',
    revision: 'scene-a',
    playing: false,
    running: false,
    busy: false,
    pending: null,
    assetLoading: null,
    assetError: false,
    submittedFrames: 0,
    firstSubmittedAt: null,
    lastSubmittedAt: null,
    frames: 0,
    lastUi: 100,
    eventKeys: new Set(),
    build: {
      build_id: 'build-a',
      source_hash: 'source-a',
      identities: { simulation: 'factory-a', authoring: 'authoring-a' },
      status: 'ready',
      mutable: {},
    },
  };
  const context = vm.createContext({
    VisualPreview,
    worldPreloader: { refresh() {}, cancel() {}, status: () => ({ phase: 'idle' }) },
    sessionStatus,
    updateMeshStreaming,
    runtimeAssetUrl: (id) => id,
    droppedSeconds: 0,
    clockAccounting: new FixedStepAccounting(),
    observeFixedTick,
    playtest: { recorder: new PlaytestRecorder(), presented() {} },
    presentationClock: new PresentationClock(),
    profiler: new BrowserProfiler(),
    document: { hidden: false },
    gameHost: {
      deviceState: () => ({}),
      sampleGamepads: () => [],
      reset() {},
      configure() {},
      update() {},
    },
    navigationOverlay: { update() {}, clear() {} },
    uiBoundsOverlay: { enabled: false, render() {}, canvas: { hidden: true } },
    runtimeGeneration: { generation: 0 },
    state,
    loadedBuildId: 'build-a',
    performance: { now: () => clock, timeOrigin: 12345 },
    live: () => ({}),
    actionFrame: () => ({ actions: {} }),
    configureGameCamera() {},
    SaveSlots: class {},
    location: { pathname: '/' },
    pruneStudioAssets() {},
    resetClock() {},
    keys: new Set(),
    dash: false,
    syncState() {},
    renderInspector() {},
    resize() {},
    rendererRecovery: { lost: () => false },
    recoveringRenderer: false,
    rendererRecoveryFailed: false,
    requestAnimationFrame() {},
    fail() {},
    updateTransport() {},
    lastTime: 0,
    accumulator: 0,
  });
  vm.runInContext(
    runtimeSource.slice(
      runtimeSource.indexOf('function studioControls()'),
      runtimeSource.indexOf('function actionFrame()'),
    ),
    context,
  );
  vm.runInContext(functions, context);
  const installStart = runtimeSource.indexOf('function installGame(');
  const installEnd = runtimeSource.indexOf('async function startGame(', installStart);
  vm.runInContext(runtimeSource.slice(installStart, installEnd), context);
  return {
    state,
    call: (code) => vm.runInContext(code, context),
    clock: (value) => {
      clock = value;
    },
    failDraw: () => {
      failDraw = true;
    },
    draws: () => draws,
  };
}
let checks = 0;
{
  const f = fixture();
  f.call('animate(100)');
  assert.equal(f.draws(), 1);
  assert.equal(f.state.submittedFrames, 1);
  assert.equal(f.state.firstSubmittedAt, 10);
  assert.equal(f.state.lastSubmittedAt, 10);
  f.clock(20);
  f.call('animate(101)');
  assert.equal(f.state.submittedFrames, 2);
  assert.equal(f.state.firstSubmittedAt, 10);
  assert.equal(f.state.lastSubmittedAt, 20);
  checks++;
}
{
  const f = fixture();
  f.state.assetLoading = {};
  f.call('animate(100)');
  assert.equal(f.state.frames, 1, 'Animation callbacks can run without a submitted draw');
  assert.equal(f.state.submittedFrames, 0);
  assert.equal(f.state.firstSubmittedAt, null);
  assert.equal(f.draws(), 0);
  checks++;
}
{
  const f = fixture();
  f.failDraw();
  f.call('animate(100)');
  assert.equal(f.state.assetError, true);
  assert.equal(f.state.submittedFrames, 0, 'Failed draw must not count as submitted');
  assert.equal(f.state.lastSubmittedAt, null);
  checks++;
}
{
  const f = fixture();
  const before = JSON.stringify(f.state);
  const result = f.call('studioProgress()');
  assert.equal(result.application_identity, 'factory-a');
  assert.equal(result.loaded_build_id, 'build-a');
  assert.equal(result.browser_time_origin_ms, 12345);
  assert.equal(result.observed_at_ms, 10);
  assert.equal(result.submitted_frames, 0);
  assert.equal(JSON.stringify(f.state), before, 'Observation must not modify Studio');
  result.build.source_hash = 'mutated-result';
  assert.equal(
    f.state.build.source_hash,
    'source-a',
    'Telemetry must not expose mutable build state',
  );
  assert(!('mutable' in result.build));
  result.build.identities.simulation = 'mutated-result';
  assert.equal(f.state.build.identities.simulation, 'factory-a');
  checks++;
}
{
  const f = fixture();
  f.call('state.running=true;state.playing=true;state.game={action_step(){}};animate(85)');
  const clock = f.call('studioProgress().clock');
  assert.equal(clock.simulated_ticks, 5);
  assert(Math.abs(clock.accumulator_seconds - (0.085 - 5 / 60)) < 1e-12);
  assert.equal(
    clock.overload_discarded_seconds,
    0,
    'Five steps with only a fractional remainder are not overload',
  );
  assert(Math.abs(clock.reconciliation_error_seconds) < 1e-12);
  checks++;
}
{
  const f = fixture();
  f.state.build = { build_id: 'build-b', source_hash: 'factory-b', status: 'ready' };
  const observed = f.call('studioProfile()');
  assert.equal(observed.identity.build_id, 'build-a');
  assert.equal(observed.identity.source_hash, null);
  assert.equal(observed.identity.simulation_identity, 'factory-a');
  assert.equal(observed.selected_publication.build_id, 'build-b');
  observed.selected_publication.source_hash = 'changed-copy';
  assert.equal(f.state.build.source_hash, 'factory-b');
  f.state.build = { build_id: 'build-c', source_hash: 'factory-a', status: 'ready' };
  const republished = f.call('studioProfile()');
  assert.equal(republished.identity.simulation_identity, 'factory-a');
  assert.equal(republished.selected_publication.build_id, 'build-c');
  assert.equal(
    republished.identity.build_id,
    'build-a',
    'Polling a new publication must not replace the packaged Studio identity',
  );
  checks++;
}
{
  const f = fixture();
  f.call(`profiler.setEnabled(true);
    candidate = {
      profiling:false, set_profiling(value){this.profiling=value},
      game_host_state_json(){return '{"scene":{"id":"scene-a"}}'},
      catalog_json(){return '{}'}, scene_json(){return '{"id":"scene-a"}'},
      free(){this.freed=true}
    };
    installGame(candidate,false);`);
  assert.equal(f.call('candidate.profiling'), true);
  assert.equal(f.call("profiler.report().lifecycle['load.first_draw_submission'].observed"), 1);
  assert.equal(f.call("profiler.report().lifecycle['load.first_draw_submission'].failures"), 0);
  f.failDraw();
  assert.throws(
    () => f.call('badCandidate={...candidate};installGame(badCandidate,false)'),
    /Injected draw failure/,
  );
  assert.equal(f.call('state.game === candidate'), true);
  assert.equal(f.call('candidate.freed'), undefined);
  assert.equal(f.call("profiler.report().lifecycle['load.first_draw_submission'].failures"), 1);
  checks++;
}
// Boot reuses its complete project observation while explicit refreshes keep
// reading current metadata. Scene publication guards come from the scene read.
{
  const requests = [];
  const elements = new Map();
  let sceneRenders = 0,
    assetRenders = 0;
  const initialProject = {
    name: 'Observed project',
    entry_scene: 'scenes/main.scene.json',
    scenes: [{ path: 'scenes/main.scene.json' }, { path: 'scenes/selected.scene.json' }],
    assets: [{ asset_id: 'embedded-asset', label: 'Embedded catalog' }],
  };
  let projectResponse = initialProject;
  const observedScene = {
    scene: { id: 'observed-scene', entities: {} },
    document_revision: 'original-scene-revision',
    validation_catalog: 'original-scene-catalog',
  };
  const pending = { request_id: 'original-pending-request' };
  const state = {
    connected: false,
    assets: new Map(),
    loadedAssets: new Set(),
    projectRefreshGeneration: 0,
    pending,
    sourceDirty: true,
  };
  const context = vm.createContext({
    state,
    query: new URLSearchParams('scene=scenes/selected.scene.json'),
    scenePath: (path) => `/api/scene?path=${encodeURIComponent(path)}`,
    record() {},
    renderScenes() {
      sceneRenders++;
    },
    renderAssets() {
      assetRenders++;
    },
    api: async (path) => {
      requests.push(path);
      if (path === '/api/project') return projectResponse;
      if (path === '/api/schema')
        return { schema: { selected: true }, validation_catalog: 'schema-catalog' };
      if (path === '/api/assets') return { assets: [{ id: 'refreshed-asset' }] };
      if (path === '/api/scene?path=scenes%2Fselected.scene.json') return observedScene;
      throw new Error(`Unexpected discovery request: ${path}`);
    },
    $: (id) => {
      if (!elements.has(id)) elements.set(id, {});
      return elements.get(id);
    },
  });
  const refreshStart = txSource.indexOf('async function refreshProject(');
  const refreshEnd = txSource.indexOf('function renderScenes()', refreshStart);
  vm.runInContext(txSource.slice(refreshStart, refreshEnd), context);
  const bootStart = appSource.indexOf('async function boot()');
  const discoveryStart = appSource.indexOf('let loadedScene;', bootStart);
  const discoveryEnd = appSource.indexOf('if (!loadedScene)', discoveryStart);
  assert(refreshStart >= 0 && refreshEnd > refreshStart);
  assert(discoveryStart > bootStart && discoveryEnd > discoveryStart);
  const loaded = await vm.runInContext(
    `(async () => { ${appSource.slice(discoveryStart, discoveryEnd)} return loadedScene; })()`,
    context,
  );
  assert.deepEqual(requests, [
    '/api/project',
    '/api/schema',
    '/api/scene?path=scenes%2Fselected.scene.json',
  ]);
  assert.equal(loaded, observedScene.scene);
  assert.equal(state.project, initialProject);
  assert.equal(state.path, 'scenes/selected.scene.json');
  assert.equal(state.revision, observedScene.document_revision);
  assert.equal(state.catalog, observedScene.validation_catalog);
  assert.equal(state.assets.get('embedded-asset').label, initialProject.assets[0].label);
  assert.equal(sceneRenders, 1);
  assert.equal(assetRenders, 1);
  assert.equal(state.pending, pending);
  assert.equal(state.sourceDirty, true);

  projectResponse = {
    ...initialProject,
    name: 'Fresh project',
    assets: [{ asset_id: 'new-asset' }],
  };
  requests.length = 0;
  await vm.runInContext('refreshProject()', context);
  assert.deepEqual(requests, ['/api/project']);
  assert.equal(state.project, projectResponse);
  assert(state.assets.has('new-asset'));
  assert(!state.assets.has('embedded-asset'));
  assert.equal(state.revision, observedScene.document_revision);
  assert.equal(state.catalog, observedScene.validation_catalog);
  assert.equal(state.pending, pending);
  assert.equal(state.sourceDirty, true);
  context.projectWithoutAssets = { name: 'Observation without embedded assets', scenes: [] };
  requests.length = 0;
  await vm.runInContext('refreshProject(projectWithoutAssets)', context);
  assert.deepEqual(requests, ['/api/assets']);
  assert.equal(state.project, context.projectWithoutAssets);
  assert(state.assets.has('refreshed-asset'));
  assert(!state.assets.has('new-asset'));
  state.connected = false;
  requests.length = 0;
  await vm.runInContext('refreshProject()', context);
  assert.deepEqual(requests, []);
  checks++;
}
// A compatible renderer/editor publication still needs a Studio reload. The
// executing script's stamp remains authoritative across polling and dirty edits.
{
  const elements = new Map();
  const replacements = [];
  const state = {
    connected: true,
    project: { manifest: {} },
    path: 'scenes/main.scene.json',
    applicationIdentity: 'simulation-a',
    pending: null,
    busy: false,
    sourceDirty: false,
    reload: 'content-a',
  };
  let response = {
    status: 'ready',
    build_id: 'build-b',
    source_hash: 'source-b',
    identities: { simulation: 'simulation-a' },
    content_revision: 'content-a',
  };
  const context = vm.createContext({
    VisualPreview,
    state,
    loadedBuildId: 'build-a',
    URL,
    location: {
      href: 'http://127.0.0.1:4182/?build=untrusted-query',
      replace: (url) => replacements.push(url.toString()),
    },
    document: { activeElement: null },
    editing: () => false,
    api: async () => response,
    record() {},
    setTimeout() {},
    pretty: JSON.stringify,
    $: (id) => {
      if (!elements.has(id)) elements.set(id, { dataset: {}, hidden: true });
      return elements.get(id);
    },
  });
  const reloadStart = savesSource.indexOf('function reloadReadyBuild()');
  const reloadEnd = savesSource.indexOf("$('reload-build').addEventListener", reloadStart);
  vm.runInContext(savesSource.slice(reloadStart, reloadEnd), context);
  const pollStart = savesSource.indexOf('function buildNeedsReload(');
  const pollEnd = savesSource.indexOf('  return {', pollStart);
  vm.runInContext(savesSource.slice(pollStart, pollEnd), context);
  await vm.runInContext('pollBuild()', context);
  assert.equal(replacements.length, 1);
  assert.equal(new URL(replacements[0]).searchParams.get('build'), 'build-b');
  assert.equal(elements.get('reload-build').hidden, false);

  state.pending = { request_id: 'retain-original-request' };
  await vm.runInContext('pollBuild()', context);
  assert.equal(replacements.length, 1, 'Pending transactions must block automatic reload');
  state.pending = null;
  state.sourceDirty = true;
  await vm.runInContext('pollBuild()', context);
  assert.equal(replacements.length, 1, 'Unsaved source must block automatic reload');
  state.sourceDirty = false;
  response = { ...response, status: 'failed' };
  await vm.runInContext('pollBuild()', context);
  assert.equal(replacements.length, 1, 'Failed build must preserve the loaded publication');

  response = { ...response, status: 'ready' };
  context.loadedBuildId = 'build-b';
  await vm.runInContext('pollBuild()', context);
  await vm.runInContext('pollBuild()', context);
  assert.equal(replacements.length, 1, 'Same simulation identity must not cause a reload loop');
  context.loadedBuildId = null;
  await vm.runInContext('pollBuild()', context);
  assert.equal(replacements.length, 1, 'Unpackaged preview must not infer a bundle from polling');
  response = { ...response, identities: { simulation: 'simulation-b' } };
  await vm.runInContext('pollBuild()', context);
  assert.equal(
    replacements.length,
    2,
    'Changed compiled simulation must refresh unpackaged previews',
  );
  checks++;
}
// Poll the real Studio reconciliation path with controlled service replies. Active
// games retain their scene. Local editing always wins over a background response.
{
  const elements = new Map();
  const state = {
    connected: true,
    project: { manifest: {} },
    path: 'scenes/a.json',
    editor: {},
    revision: 'scene-a',
    catalog: 'catalog-a',
    reload: 'content-a',
    playing: true,
  };
  let content = 'content-b',
    remote = 'scene-b',
    reads = 0,
    publications = 0;
  let afterRead = () => {},
    beforePublish = () => {};
  const context = vm.createContext({
    state,
    loadedBuildId: 'stable-build',
    document: { activeElement: null },
    editing: () => false,
    setTimeout() {},
    record() {},
    scenePath: (path) => path,
    refreshProject() {},
    refreshPrefabs() {},
    $: (id) => {
      if (!elements.has(id)) elements.set(id, { dataset: {}, hidden: true });
      return elements.get(id);
    },
    api: async (path) => {
      if (path === '/api/reload')
        return { status: 'ready', build_id: 'stable-build', content_revision: content };
      reads++;
      afterRead();
      return { scene: {}, document_revision: remote, validation_catalog: 'catalog-' + remote };
    },
    activateScene: async (_scene, revision, _history, admit) => {
      beforePublish();
      if (!admit()) return false;
      state.revision = revision;
      publications++;
      return true;
    },
  });
  const start = savesSource.indexOf('function buildNeedsReload(');
  vm.runInContext(savesSource.slice(start, savesSource.indexOf('  return {', start)), context);
  const poll = () => vm.runInContext('pollBuild()', context);
  await poll();
  await poll();
  assert.equal(reads, 1, 'An unchanged poll while playing must not re-read the scene');
  assert(elements.get('build-status').textContent.includes('Scene changed'));
  assert.equal(state.revision, 'scene-a');
  assert.equal(publications, 0);

  // The author can undo the edit during Play. Drop the notice without loading a game.
  content = 'content-c';
  remote = 'scene-a';
  await poll();
  assert.equal(state.externalScene, null);
  assert.equal(elements.get('reload-build').hidden, true);
  content = 'content-d';
  remote = 'scene-d';
  await poll();
  state.playing = false;
  state.pending = { request_id: 'uncertain-transaction' };
  await poll();
  assert.equal(publications, 0);
  state.pending = null;
  await poll();
  assert.equal(publications, 1);
  assert.equal(state.revision, 'scene-d');
  assert.equal(state.catalog, 'catalog-scene-d');
  assert.equal(elements.get('reload-build').hidden, true);

  // A draft that begins during the service read or candidate preparation survives
  // that poll. Only a later clean poll may admit a new revision and catalog.
  content = 'content-e';
  remote = 'scene-e';
  afterRead = () => {
    state.sourceDirty = true;
  };
  await poll();
  assert.equal(publications, 1);
  assert.equal(state.reload, 'content-d');
  afterRead = () => {};
  state.sourceDirty = false;
  beforePublish = () => {
    state.sourceDirty = true;
  };
  await poll();
  assert.equal(publications, 1);
  assert.equal(state.reload, 'content-d');
  assert.equal(state.catalog, 'catalog-scene-d');
  beforePublish = () => {};
  state.sourceDirty = false;
  afterRead = () => {
    state.path = 'scenes/b.json';
  };
  await poll();
  assert.equal(publications, 1, 'A late observation for a previous scene is discarded');
  assert.equal(state.reload, 'content-d');
  afterRead = () => {};
  await poll();
  assert.equal(publications, 2);
  assert.equal(state.reload, 'content-e');
  checks++;
}
assert(loopSource.includes('progress: studioProgress'));
assert.equal(
  appSource.split('const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID').length - 1,
  1,
  'Packaging must have one unambiguous Studio identity marker',
);
assert.equal(
  (allStudioSource.match(/state\.renderer\.draw\(/g) || []).length,
  1,
  'All Studio draws must pass through the submission observation helper',
);
console.log(
  JSON.stringify(
    {
      ok: true,
      checks,
      scope: 'Studio successful-draw admission and read-only telemetry; no physical-present claim',
    },
    null,
    2,
  ),
);

{
  const f = fixture();
  f.state.playing = true;
  f.state.running = true;
  f.state.game = {
    player_controls_json: () => JSON.stringify({ paused: true, pause_action: 'pause' }),
    map_input: () => JSON.stringify({ actions: {} }),
    action_step: () => {
      throw new Error('Paused Studio must not step');
    },
  };
  f.call('animate(100)');
  assert.equal(f.draws(), 1, 'Game pause still draws while freezing fixed ticks');
  assert.equal(f.call('studioProgress().running'), false);
}

// Exact debugger previews freeze even domains that normally tick during pause.
{
  const f = fixture();
  f.state.playing = true;
  f.state.running = false;
  f.state.exactPreview = true;
  f.state.game = {
    needs_paused_steps: () => true,
    action_step: () => {
      throw new Error('Exact preview must not advance paused domains');
    },
  };
  f.call('animate(100)');
  f.call('animate(200)');
  assert.equal(f.draws(), 2);
  assert.equal(f.call('studioProgress().exact_preview'), true);
}
