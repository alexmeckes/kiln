import { VisualPreview } from '../web/visual-preview.js';
import { PlaytestRecorder } from '../web/playtest-recorder.js';
import {
  sessionStatus,
  updateMeshStreaming,
  PresentationClock,
  BrowserProfiler,
  FixedStepAccounting,
  observeFixedTick,
} from '../web/player-runtime.js';
// Exercise actual Studio draw admission and read-only benchmark telemetry.
// This is a host contract test, not evidence of GPU completion or display presentation.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('../web/app.js', import.meta.url), 'utf8');
const first = source.indexOf('function drawSubmitted(');
const last = source.indexOf('if (!playMode)', first);
assert(first >= 0 && last > first);
const functions = source.slice(first, last);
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
    requestAnimationFrame() {},
    fail() {},
    updateTransport() {},
    lastTime: 0,
    accumulator: 0,
  });
  vm.runInContext(
    source.slice(
      source.indexOf('function studioControls()'),
      source.indexOf('function actionFrame()'),
    ),
    context,
  );
  vm.runInContext(functions, context);
  const installStart = source.indexOf('function installGame(');
  const installEnd = source.indexOf('async function startGame(', installStart);
  vm.runInContext(source.slice(installStart, installEnd), context);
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
  const reloadStart = source.indexOf('function reloadReadyBuild()');
  const reloadEnd = source.indexOf("$('reload-build').addEventListener", reloadStart);
  vm.runInContext(source.slice(reloadStart, reloadEnd), context);
  const pollStart = source.indexOf('function buildNeedsReload(');
  const pollEnd = source.indexOf('// Application startup', pollStart);
  vm.runInContext(source.slice(pollStart, pollEnd), context);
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
assert(source.includes('progress: studioProgress'));
assert.equal(
  source.split('const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID').length - 1,
  1,
  'Packaging must have one unambiguous Studio identity marker',
);
assert.equal(
  (source.match(/state\.renderer\.draw\(/g) || []).length,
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
