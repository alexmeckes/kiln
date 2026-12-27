import { RendererRecovery } from './renderer-recovery.js';
import { mountPlaytest, retainPlaytest } from './playtest-panel.js';
import { mountReplay } from './app/replay.js';
import init, {
  initialize,
  WasmSimulation,
  WasmResourceLedger,
  ArenaRenderer,
  default_scene_json,
} from './pkg/engine_web.js';
import { GameHost } from './game-host.js';
import { ProgressPanel } from './progress-panel.js';
import {
  EffectsPanel,
  RENDER_PIPELINE_COMPONENT,
  buildPostFxPatch,
  buildRenderPipelineApplyOperations,
  matchesEffectObservation,
} from './effects-panel.js';
import { ScriptPanel } from './script-panel.js';
import {
  assetAudit as apiAssetAudit,
  checkScript as apiCheckScript,
  findEntities as apiFindEntities,
  perfFix as apiPerfFix,
  projectHealth as apiProjectHealth,
  sceneBudget as apiSceneBudget,
  sceneTree as apiSceneTree,
  scriptCheckAllScenes as apiScriptCheckAllScenes,
} from './project-api.js';
import {
  buildQuickSpawnOperation,
  buildToggleActiveOperation,
  createPerfAuditController,
} from './perf-audit-ui.js';
import { createEntitySearchController } from './entity-search-ui.js';
import { SpritesPanel } from './sprites-panel.js';
import { AudioPanel } from './audio-panel.js';
import { MixerPreviewAudio } from './game-host-audio.js';
import { TilesPanel } from './tiles-panel.js';
import { matchesContentObservation } from './content2d-preview.js';
import { NavigationOverlay } from './navigation-overlay.js';
import { UiBoundsOverlay, buildUiNudgeOperation } from './ui-overlay.js';
import { mountDebugger, verifyDebugFrame } from './debug-panel.js';
import {
  RuntimeGeneration,
  hydrateRigClips,
  WorldAssetPreloader,
  loadRenderAssets,
  PresentationClock,
  BrowserProfiler,
  FixedStepAccounting,
} from './player-runtime.js';
import { $, clone, node, createStudioCore } from './app/state.js';
import { createTransactions } from './app/transactions.js';
import { createInspector } from './app/inspector.js';
import { createRuntime } from './app/runtime.js';
import { createViewport } from './app/viewport.js';
import { createExportAndSaves } from './app/export-and-saves.js';
import { createLoop } from './app/loop.js';

const query = new URLSearchParams(location.search);
// Immutable packaging stamps this script; a polling response or URL parameter
// cannot identify the Studio publication that is already executing.
const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID
const playMode = query.get('play') === '1';
if (playMode) document.body.classList.add('play-mode');
const runtimeGeneration = new RuntimeGeneration();
const worldPreloader = new WorldAssetPreloader({
  createResourceLedger: (encoded, decoded, concurrent) =>
    new WasmResourceLedger(encoded, decoded, concurrent),
  assetUrl: (id) => runtimeAssetUrl(id),
  programDependencies: (bytes) => JSON.parse(WasmSimulation.material_program_dependencies(bytes)),
  renderContext: () => ({ renderer: state.renderer, retained: [state.editor] }),
});
const presentationClock = new PresentationClock();
const profiler = new BrowserProfiler();
const clockAccounting = new FixedStepAccounting();
const canvas = $('canvas');
const rendererRecovery = new RendererRecovery(canvas, {
  onContextLost: () => gameHost.clearInput(),
});
const navigationOverlay = new NavigationOverlay($('navigation-overlay'), $('navigation-status'));
const uiBoundsOverlay = new UiBoundsOverlay($('ui-bounds-overlay'), $('ui-overlay-status'));
if (playMode) {
  $('navigation-button').hidden = true;
  if ($('ui-overlay-tool')) $('ui-overlay-tool').hidden = true;
}
function toggleUiOverlay(force = null) {
  const next = force === null ? !uiBoundsOverlay.enabled : Boolean(force);
  const enabled = uiBoundsOverlay.setEnabled(next);
  $('ui-overlay-tool')?.setAttribute('aria-pressed', String(enabled));
  $('ui-overlay-tool')?.classList.toggle('active', enabled);
  if (enabled && state.scene) uiBoundsOverlay.render(state.scene, state.selected);
  return enabled;
}
async function commitUiNudge(entityId, dx, dy, space = 'screen') {
  if (!state.scene || !entityId) return null;
  const built = buildUiNudgeOperation(state.scene, entityId, dx, dy, { space });
  if (!built) return null;
  await commit([built.operation], 'Nudge UI bounds');
  if (uiBoundsOverlay.enabled && state.scene) {
    uiBoundsOverlay.render(state.scene, state.selected);
  }
  return built;
}
$('navigation-button').addEventListener('click', () => {
  const enabled = navigationOverlay.setEnabled(!navigationOverlay.enabled);
  $('navigation-button').setAttribute('aria-pressed', String(enabled));
  $('navigation-button').classList.toggle('active', enabled);
  if (enabled && live() && state.renderer) navigationOverlay.update(live(), state.renderer);
});
const state = {
  connected: false,
  project: null,
  path: '',
  scene: null,
  revision: '',
  catalog: '',
  schedulePlan: null,
  schema: {},
  selected: '',
  renderer: null,
  editor: null,
  game: null,
  snapshot: null,
  playing: false,
  running: false,
  exactPreview: false,
  busy: false,
  tool: 'select',
  undo: [],
  redo: [],
  projectRefreshGeneration: 0,
  assets: new Map(),
  loadedAssets: new Set(),
  pending: null,
  checkpoint: null,
  events: [],
  eventKeys: new Set(),
  frames: 0,
  submittedFrames: 0,
  firstSubmittedAt: null,
  lastSubmittedAt: null,
  applicationIdentity: null,
  ready: false,
  lastUi: 0,
  grid: true,
  dirty: false,
  assetLoading: null,
  assetError: false,
  hostSnapshot: null,
  transitionLoading: false,
  transitionPromise: null,
  runtimeStepping: null,
  runtimeLoading: false,
  actions: {},
  saves: null,
  build: null,
  reload: null,
  externalScene: null,
  prefabs: [],
};
const playtest = mountPlaytest({
  container: document.querySelector('.bottom-actions'),
  simulation: () => (state.playing ? state.game : null),
  canvas,
  metadata: () => ({
    path: state.path,
    build_id: loadedBuildId,
    document_revision: state.revision,
  }),
  restart: () => {
    if (!state.ready || studioControlsBusy()) throw new Error('Wait for Studio to finish loading.');
    return startGame();
  },
  camera: () => JSON.parse(state.renderer.camera_json()),
});
const gameHost = new GameHost(canvas, $('game-ui'), {
  onError: (error) => fail(error),
  inspectAudio: (bytes) => JSON.parse(WasmSimulation.inspect_audio_asset(bytes)),
  decodeFlac: (bytes) => WasmSimulation.decode_flac_audio(bytes),
  decodeCompressed: (bytes) => WasmSimulation.decode_compressed_audio(bytes),
  onAudioError: (error) => {
    record('audio warning', error.message);
    notify(`Sound warning: ${error.message}`, true);
  },
  assetUrl: (id) => (state.connected ? `/assets/${id}` : `./assets/${id}`),
  presentUiViews: (simulation, report, scale, x, y) =>
    simulation
      ? state.renderer?.set_ui_views?.(simulation, JSON.stringify(report), scale, x, y)
      : state.renderer?.clear_ui_views?.(),
  projectWorldPoints: (points) =>
    state.renderer ? JSON.parse(state.renderer.project_world_points(JSON.stringify(points))) : [],
  pointerRay: (x, y) => (state.renderer ? JSON.parse(state.renderer.pointer_ray(x, y)) : null),
  pointerWorld: (x, y) =>
    state.renderer && JSON.parse(state.renderer.camera_json()).projection === '2d'
      ? JSON.parse(state.renderer.screen_to_world_2d(x, y, 0))
      : null,
});
// Sound is an explicit device preference; viewport input must not unmute it.
gameHost.audioEnabled = false;
const progressPanel = new ProgressPanel($('progress-panel'), {
  runtime: () => (state.playing ? state.game : null),
  project: () => state.project?.project_id || location.pathname,
  busy: () => state.runtimeLoading || Boolean(state.runtimeStepping),
  load: (json, preparationHash, owner) => {
    if (state.game !== owner) throw new Error('The game changed. Review progress again.');
    return loadGameJson(json, false, preparationHash);
  },
});
const keys = new Set();
let readyResolve, readyReject;
const ready = new Promise((resolve, reject) => {
  readyResolve = resolve;
  readyReject = reject;
});
ready.catch(() => {});

const deps = {
  state,
  query,
  canvas,
  keys,
  loadedBuildId,
  playMode,
  ready,
  runtimeGeneration,
  worldPreloader,
  presentationClock,
  profiler,
  clockAccounting,
  rendererRecovery,
  navigationOverlay,
  uiBoundsOverlay,
  playtest,
  gameHost,
  progressPanel,
  toggleUiOverlay,
  commitUiNudge,
  previewDebugFrame: (...a) => previewDebugFrame(...a),
  refreshDebugProfiler: () => debugController?.refreshProfiler?.(),
};

const core = createStudioCore(deps);
Object.assign(deps, core);
const { live, record, notify, fail, api, busy, savedStatus, ensureEditable, scenePath } = core;
core.mountErrorListeners();

const effectsPanel = new EffectsPanel({
  root: $('effects-panel'),
  api,
  context: () => ({
    connected: state.connected,
    path: state.path,
    documentId: state.scene?.id,
    revision: state.revision,
    catalog: state.catalog,
    selected: state.selected,
  }),
  createRenderer: (previewCanvas) =>
    ArenaRenderer.create(previewCanvas, query.get('backend') || 'auto'),
  publish: async (report) => {
    const context = {
      path: state.path,
      documentId: state.scene?.id,
      revision: state.revision,
      catalog: state.catalog,
    };
    if (!matchesEffectObservation(report, context))
      throw new Error('Effect preview is stale. Preview again before applying.');
    const candidate = clone(state.scene);
    candidate.entities[report.entity].components['engine.particle_emitter@1'] =
      report.candidate_component['engine.particle_emitter@1'];
    await commit([{ op: 'scene.replace', value: candidate }], 'Update particle effect');
  },
  applyPostFx: async (values) => {
    ensureEditable();
    const entities = state.scene?.entities || {};
    const targetId =
      (state.selected && entities[state.selected]?.components?.[RENDER_PIPELINE_COMPONENT]
        ? state.selected
        : null) ||
      Object.keys(entities).find((id) => entities[id]?.components?.[RENDER_PIPELINE_COMPONENT]) ||
      state.selected ||
      Object.keys(entities)[0];
    if (!targetId || !entities[targetId]) {
      throw new Error('Open a scene with at least one entity before applying Post-FX.');
    }
    const existing = entities[targetId].components?.[RENDER_PIPELINE_COMPONENT] || {};
    const nextPipeline = buildPostFxPatch(existing, values);
    const operations = buildRenderPipelineApplyOperations(state.scene, targetId, nextPipeline);
    if (operations.length > 0) {
      await commit(operations, 'Update Post-FX & 3D atmosphere');
    }
    return { entityId: targetId, operations, pipeline: nextPipeline };
  },
  onError: fail,
});
const perfAudit = createPerfAuditController({
  button: $('perf-audit-pill'),
  popover: $('perf-audit-popover'),
  list: $('perf-audit-list'),
  summary: $('perf-audit-summary'),
  refreshButton: $('perf-audit-refresh'),
  autoFixButton: $('perf-audit-autofix-btn'),
  autoFixStatus: $('perf-audit-autofix-status'),
  healthContainer: $('perf-audit-health'),
  treeDetails: $('perf-audit-tree'),
  spawnBar: $('perf-audit-spawn-bar'),
  budgetDetails: $('perf-audit-budget'),
  assetsDetails: $('perf-audit-assets'),
  loadHealth: () => apiProjectHealth(),
  runPerfFix: (dryRun) => apiPerfFix({ dryRun }),
  loadSceneTree: () => apiSceneTree({ scene: state.path || null }),
  loadSceneBudget: () => apiSceneBudget({ scene: state.path || null }),
  loadAssetAudit: () => apiAssetAudit(),
  getSelectedEntityId: () => state.selected || null,
  onSelectEntity: (entityId) => {
    if (state.scene?.entities?.[entityId]) {
      select(entityId);
      frameSelection();
    }
  },
  onQuickSpawnEntity: async (kind) => {
    try {
      ensureEditable();
      const firstTexture =
        [...state.assets.entries()].find(([, asset]) => asset?.kind === 'texture')?.[0] ?? null;
      const op = buildQuickSpawnOperation(kind, crypto.randomUUID(), { textureId: firstTexture });
      await commit([op], `Quick-spawn ${kind}`);
      select(op.entity_id);
      frameSelection();
      return op;
    } catch (error) {
      fail(error);
      return null;
    }
  },
  onToggleEntityActive: async (entityId, nextActive) => {
    try {
      ensureEditable();
      const op = buildToggleActiveOperation(state.scene, entityId, nextActive);
      if (!op) return null;
      await commit([op], `${nextActive ? 'Enable' : 'Disable'} entity`);
      return op;
    } catch (error) {
      fail(error);
      return null;
    }
  },
});
const entitySearch = createEntitySearchController({
  button: $('entity-search-btn'),
  popover: $('entity-search-popover'),
  form: $('entity-search-form'),
  labelInput: $('entity-search-label'),
  componentInput: $('entity-search-component'),
  resultsEl: $('entity-search-results'),
  statusEl: $('entity-search-status'),
  closeButton: $('entity-search-close'),
  findEntities: apiFindEntities,
  onSelectMatch: async (match) => {
    if (match.scene === state.path && state.scene?.entities?.[match.id]) {
      select(match.id);
      frameSelection();
      return;
    }
    if (state.connected && !state.playing && match.scene) {
      await loadProjectScene(match.scene);
      if (state.scene?.entities?.[match.id]) {
        select(match.id);
        frameSelection();
      }
      return;
    }
    record('entity search', `${match.scene} :: ${match.label || match.id}`);
  },
});
const scriptPanel = new ScriptPanel({
  root: $('script-panel'),
  context: () => ({
    scene: state.scene,
    selected: state.selected,
    connected: state.connected,
  }),
  apply: async ({ operations }) => {
    ensureEditable();
    await commit(operations, 'Update entity script');
  },
  checkScript: async ({ source, fuel_limit, dry_run_ticks, ticks }) =>
    apiCheckScript({
      source,
      dryRunTicks: dry_run_ticks ?? ticks ?? 60,
      fuelLimit: fuel_limit,
    }),
  onCheckAllScenes: async ({ dryRunTicks = 10 } = {}) => apiScriptCheckAllScenes({ dryRunTicks }),
  onError: fail,
});
// All prepared candidates retain the observation that produced them. commit() owns
// persistence, uncertain request retries and the ordinary Studio undo journal.
const content2dContext = () => ({
  selectedEntity: state.scene?.entities[state.selected],
  sceneEntities: state.scene?.entities || {},
  defaultTexture: [...state.assets.values()].find((asset) => asset.kind === 'texture')?.asset_id,
  defaultAudio: [...state.assets.values()].find((asset) => asset.kind === 'audio')?.asset_id,
  connected: state.connected,
  path: state.path,
  documentId: state.scene?.id,
  revision: state.revision,
  catalog: state.catalog,
  selected: state.selected,
});

const spritesPanel = new SpritesPanel({
  root: $('sprites-panel'),
  api,
  context: content2dContext,
  createRenderer: (canvas) => ArenaRenderer.create(canvas, query.get('backend') || 'auto'),
  createSimulation: (scene) => WasmSimulation.editor(JSON.stringify(scene), 1),
  publish: async (report) => {
    if (!matchesContentObservation(report, content2dContext()))
      throw new Error('Sprite preview is stale. Preview again before applying.');
    const candidate = clone(state.scene);
    candidate.entities[report.entity].components['engine.sprite_animation@1'] =
      report.candidate_component['engine.sprite_animation@1'];
    await commit([{ op: 'scene.replace', value: candidate }], 'Update sprite animation');
  },
  applyShader: (request) => applySpriteShaderPreset(request),
  onError: fail,
});
const tilesPanel = new TilesPanel({
  root: $('tiles-panel'),
  api,
  context: content2dContext,
  publish: async (report) => {
    if (!matchesContentObservation(report, content2dContext()))
      throw new Error('Tile preview is stale. Prepare again before applying.');
    await commit(report.operations, 'Update level map');
  },
  onViewportBrushToggle: (active) => {
    setTool(active ? 'tile-brush' : 'select');
  },
  onError: fail,
});
const audioPreview = new MixerPreviewAudio({
  inspectAudio: (bytes) => JSON.parse(WasmSimulation.inspect_audio_asset(bytes)),
  decodeFlac: (bytes) => WasmSimulation.decode_flac_audio(bytes),
  decodeCompressed: (bytes) => WasmSimulation.decode_compressed_audio(bytes),
  assetUrl: (id) => `/assets/${id}`,
  report: (message) => record('audio preview', message),
});
const audioPanel = new AudioPanel({
  root: $('audio-panel'),
  api,
  context: content2dContext,
  audition: (frame) => audioPreview.audition(frame),
  stop: () => audioPreview.stop(),
  publish: async (report) => {
    if (!matchesContentObservation(report, content2dContext()))
      throw new Error('Audio preview is stale. Preview again before applying.');
    await commit(report.operations, 'Update audio mixer');
  },
  onError: fail,
});

Object.assign(deps, {
  effectsPanel,
  perfAudit,
  entitySearch,
  scriptPanel,
  spritesPanel,
  tilesPanel,
  audioPreview,
  audioPanel,
});

const transactions = createTransactions(deps);
Object.assign(deps, transactions);
const {
  refreshProject,
  renderScenes,
  loadAssets,
  activateScene,
  applySpriteShaderPreset,
  loadProjectScene,
  pendingKey,
  reconcilePending,
  commit,
} = transactions;

const inspector = createInspector(deps);
Object.assign(deps, inspector);
const { select, renderTree, renderInspector, renderAssets } = inspector;

const runtime = createRuntime(deps);
Object.assign(deps, runtime);
const {
  studioControlsBusy,
  updateTransport,
  invalidateRuntimeWork,
  pruneStudioAssets,
  importedAsset,
  runtimeAssetUrl,
  installGame,
  startGame,
  stopGame,
  syncState,
  frameSelection,
  frameAll,
  resize,
} = runtime;

const viewport = createViewport(deps);
Object.assign(deps, viewport);
const { setTool } = viewport;

const exportAndSaves = createExportAndSaves(deps);
Object.assign(deps, exportAndSaves);
const { loadGameJson, refreshPrefabs, pollBuild } = exportAndSaves;
mountReplay({
  ...deps,
  Simulation: WasmSimulation,
  hydrate: (scene) => hydrateRigClips(scene, runtimeAssetUrl),
  latest: async () => (await retainPlaytest(null, 'latest'))[0]?.bundle,
});

const loop = createLoop(deps);
Object.assign(deps, loop);
const { setLastTime, drawSubmitted, studioProfile, animate } = loop;

inspector.mountInspectorListeners();

// Application startup selects the project registry before opening its entry scene.
async function boot() {
  try {
    await init();
    initialize();
    state.renderer = await ArenaRenderer.create(
      canvas,
      new URLSearchParams(location.search).get('backend') || 'auto',
    );
    const caps = JSON.parse(state.renderer.capabilities_json());
    const backend =
      caps.backend === 'BrowserWebGpu' ? 'WebGPU' : caps.backend === 'Gl' ? 'WebGL2' : caps.backend;
    $('renderer-label').textContent = backend.toUpperCase();
    $('backend-status').textContent = backend;
    let loadedScene;
    {
      // Connected play-only views still select the project's entry scene. Static
      // previews fall back below when no project service is available.
      try {
        state.project = await api('/api/project');
        state.connected = true;
        const catalog = await api('/api/schema');
        state.schema = catalog.schema || catalog;
        state.catalog = catalog.validation_catalog;
        await refreshProject(state.project);
        const preferred =
          state.project.scenes.find((s) => s.path === query.get('scene')) ||
          state.project.scenes.find((s) => s.path === state.project.entry_scene) ||
          state.project.scenes.find((s) => s.path.includes('physics')) ||
          state.project.scenes[0];
        if (preferred) {
          state.path = preferred.path;
          const loaded = await api(scenePath(state.path));
          loadedScene = loaded.scene;
          state.revision = loaded.document_revision;
          state.catalog = loaded.validation_catalog;
          if (loaded.schedule_plan) state.schedulePlan = loaded.schedule_plan;
        }
      } catch (error) {
        if (state.connected) throw error;
        record('static preview', 'Project service unavailable. Edits stay in memory.');
      }
    }
    if (!loadedScene) {
      try {
        const response = await fetch('./scene.json', { cache: 'no-store' });
        if (response.ok) loadedScene = await response.json();
      } catch {}
    }
    loadedScene ||= JSON.parse(default_scene_json());
    state.path ||= 'scene.json';
    if (!state.connected) {
      try {
        const response = await fetch('./assets.index.json');
        if (response.ok) {
          for (const asset of await response.json()) state.assets.set(asset.asset_id, asset);
        }
      } catch {}
    }
    $('project-name').textContent = state.project?.name || 'Standalone scene';
    $('connection-dot').classList.toggle('connected', state.connected);
    $('new-scene').disabled = !state.connected;
    $('refresh-project').disabled = !state.connected;
    $('test-button').disabled = !state.connected;
    $('compare-button').disabled = !state.connected;
    await activateScene(loadedScene, state.revision);
    if (!Object.keys(state.schema).length) state.schema = JSON.parse(state.editor.catalog_json());
    if (state.connected) {
      void perfAudit.refresh();
      try {
        const pending = JSON.parse(
          (pendingKey() ? sessionStorage.getItem(pendingKey()) : null) || 'null',
        );
        if (pending) {
          pending.historyRecorded = false;
          state.pending = pending;
          await reconcilePending();
        }
      } catch (error) {
        fail(error);
        savedStatus();
      }
    }
    resize();
    frameAll();
    updateTransport();
    state.renderer.set_gizmos(false);
    drawSubmitted(state.editor);
    $('schema-status').textContent = state.catalog ? `CAT ${state.catalog.slice(0, 8)}` : 'STATIC';
    $('loading').hidden = true;
    setLastTime(performance.now());
    requestAnimationFrame(animate);
    if (playMode) await startGame();
    state.ready = true;
    readyResolve({ capabilities: caps, scene_id: state.scene.id, connected: state.connected });
    if (state.connected) {
      refreshPrefabs().catch((error) => record('prefabs', error.message));
      pollBuild();
    }
  } catch (error) {
    fail(error);
    $('loading').replaceChildren(
      node('strong', '', 'Engine initialization failed'),
      node('small', '', error.message || String(error)),
    );
    readyReject(error);
  }
}
boot();

// Restore a public debugger frame without starting gameplay or changing authored data.
// The promise is a submission/UI barrier, not proof of GPU completion or display.
async function previewDebugFrame(frame) {
  if (!state.ready || !state.renderer)
    throw new Error('Await engineStudio.ready before previewing');
  if (state.busy || state.pending || studioControlsBusy())
    throw new Error('Another authoring or runtime operation is in progress');
  if (!frame?.snapshot || !frame.identity || !frame.scene || !frame.checkpoint)
    throw new Error('Exact preview requires a complete debugger frame or bundle');
  // Callers may reuse or mutate their object while asset admission is pending.
  const bundle = structuredClone(frame);
  const wasRunning = state.running;
  invalidateRuntimeWork();
  const token = runtimeGeneration.begin(state.game);
  let candidate;
  let installed = false;
  state.runtimeLoading = true;
  state.running = false;
  gameHost.enabled = false;
  updateTransport();
  try {
    const restore =
      bundle.mode === 'session' ? WasmSimulation.from_session_save : WasmSimulation.from_checkpoint;
    if (typeof restore !== 'function')
      throw new Error(
        'This browser build lacks startup-free restore. Use its matching capture tool.',
      );
    candidate =
      bundle.mode === 'session'
        ? WasmSimulation.from_session_save(
            JSON.stringify(bundle.world),
            JSON.stringify(bundle.session_save),
          )
        : WasmSimulation.from_checkpoint(
            JSON.stringify(bundle.scene),
            JSON.stringify(bundle.checkpoint),
          );
    verifyDebugFrame(JSON.parse(candidate.state_json()), bundle);
    await loadRenderAssets(state.renderer, candidate, runtimeAssetUrl, {
      ...token,
      onImport: importedAsset,
    });
    if (!token.isCurrent()) throw new DOMException('Superseded debugger preview', 'AbortError');
    // Page admission can reconcile a candidate. Never claim the original state if it changed.
    verifyDebugFrame(JSON.parse(candidate.state_json()), bundle);
    resize();
    const accepted = candidate;
    candidate = null;
    installGame(accepted, false);
    installed = true;
    // Paused-domain systems normally continue while paused. An exact preview must
    // remain frozen between explicit steps. Resume/replacement/restore exits this mode.
    state.exactPreview = true;
    const observed = JSON.parse(accepted.state_json());
    verifyDebugFrame(observed, bundle);
    record(
      'debugger preview',
      `${bundle.identity.session_id} · generation ${bundle.identity.generation} · tick ${bundle.identity.tick}`,
    );
    const rect = canvas.getBoundingClientRect();
    return {
      identity: bundle.identity,
      state_hash: observed.state_hash,
      tick: observed.session_tick ?? observed.tick,
      runtime_generation: runtimeGeneration.generation,
      submitted_frames: state.submittedFrames,
      camera: JSON.parse(state.renderer.camera_json()),
      canvas: {
        width: canvas.width,
        height: canvas.height,
        css_width: rect.width,
        css_height: rect.height,
      },
      ui: gameHost.uiState(),
      scope:
        'Exact state restored, assets admitted, canvas submitted and DOM UI updated; no ticks, audio or GPU completion claim. Browser build provenance is not verified.',
    };
  } catch (error) {
    candidate?.free();
    if (token.isCurrent() && !installed && !error.runtimeCommitted) {
      state.running = wasRunning;
      pruneStudioAssets();
      worldPreloader.refresh(state.game);
      syncState();
    }
    throw error;
  } finally {
    if (token.isCurrent()) {
      state.runtimeLoading = false;
      updateTransport();
    }
  }
}

// Exact-state previews never copy debugger state into the authored document.
const debugController = mountDebugger({
  api,
  scenePath: () => state.path,
  sceneMode: () =>
    Object.values(state.scene?.entities || {}).some((entity) => entity.components['engine.world@1'])
      ? 'session'
      : 'scene',
  projectId: () => state.project?.project_id || location.origin,
  onError: fail,
  preview: previewDebugFrame,
  readProfile: () =>
    typeof studioProfile === 'function' ? studioProfile({ samples: true }) : null,
  readSchedulePlan: () => state.schedulePlan,
  setProfiling: (enabled) => {
    if (typeof profiler === 'undefined') return false;
    profiler.setEnabled(enabled);
    if (typeof live === 'function') live()?.set_profiling?.(profiler.enabled);
    return profiler.enabled;
  },
  resetProfile: () => {
    if (typeof profiler === 'undefined') return;
    profiler.reset();
    if (typeof live === 'function') live()?.reset_profile?.();
  },
});
