import { RendererRecovery } from './renderer-recovery.js';
import { VisualPreview, visualPreviewContract } from './visual-preview.js';
import { mountPlaytest } from './playtest-panel.js';
import { prepareMeasuredUiFonts } from './game-host-ui.js';
import init, {
  initialize,
  WasmSimulation,
  WasmResourceLedger,
  ArenaRenderer,
  default_scene_json,
} from './pkg/engine_web.js';
import { GameHost, SaveSlots } from './game-host.js';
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
import {
  TilesPanel,
  LEVEL_MAP,
  CHUNKED_LEVEL_MAP,
  worldToLevelMapCell,
  worldToChunkedMapCell,
  pickTileAtLevelMap,
  pickTileAtChunkedMap,
  buildTileStrokeBatch,
  applyChunkedStroke,
} from './tiles-panel.js';
import { matchesContentObservation } from './content2d-preview.js';
import { NavigationOverlay } from './navigation-overlay.js';
import { UiBoundsOverlay, buildUiNudgeOperation, getUiComponentEntry } from './ui-overlay.js';
import { mountDebugger, verifyDebugFrame } from './debug-panel.js';
import {
  RuntimeGeneration,
  WorldAssetPreloader,
  admitPreparedScene,
  sessionStatus,
  recoverableTransition,
  retainRenderAssets,
  updateMeshStreaming,
  loadRenderAssets,
  loadAssetBytes,
  configureGameCamera,
  PresentationClock,
  BrowserProfiler,
  FixedStepAccounting,
  observeFixedTick,
} from './player-runtime.js';

const $ = (id) => document.getElementById(id);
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
let droppedSeconds = 0;
const TRANSFORM = 'engine.transform3d@1';
const SHAPE = 'engine.shape@1';
const canvas = $('canvas');
const rendererRecovery = new RendererRecovery(canvas, {
  onContextLost: () => gameHost.clearInput(),
});
let recoveringRenderer = false;
let rendererRecoveryFailed = false;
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
let dash = false,
  lastTime = 0,
  accumulator = 0,
  dragging = null,
  toastTimer;
let readyResolve, readyReject;
const ready = new Promise((resolve, reject) => {
  readyResolve = resolve;
  readyReject = reject;
});
ready.catch(() => {});
const clone = (value) => structuredClone(value);
const pretty = (value) => JSON.stringify(value, null, 2);
const human = (value) => value.replace(/_/g, ' ').replace(/^./, (s) => s.toUpperCase());
const componentName = (key) => human(key.split('.').at(-1).replace(/@.*/, '').replace('3d', ' 3D'));
const symbol = (entity) =>
  entity?.components['engine.mesh@1']
    ? '⬡'
    : entity?.components[SHAPE]?.kind === 'sphere'
      ? '●'
      : entity?.components[SHAPE]
        ? '▧'
        : '⌖';
const live = () => (state.playing ? state.game : state.editor);
const node = (tag, className, text) => {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
};
function record(kind, message, tick = state.snapshot?.tick ?? 0) {
  state.events.unshift({ kind, message: String(message), tick });
  state.events = state.events.slice(0, 160);
  $('event-count').textContent = state.events.length;
  const fragment = document.createDocumentFragment();
  for (const event of state.events.slice(0, 80)) {
    const row = node('div', `event-entry ${event.kind === 'error' ? 'error' : ''}`);
    row.append(
      node('time', '', `T ${event.tick}`),
      node('strong', '', event.kind),
      node('span', '', event.message),
    );
    fragment.append(row);
  }
  $('event-list').replaceChildren(fragment);
}
function notify(message, error = false) {
  $('toast').textContent = String(message);
  $('toast').classList.toggle('error', error);
  $('toast').hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(
    () => {
      $('toast').hidden = true;
    },
    error ? 8000 : 3500,
  );
}
function fail(error) {
  const message = error?.message || String(error);
  record('error', message);
  notify(message, true);
  return message;
}
window.addEventListener('error', (event) => fail(event.error || event.message));
window.addEventListener('unhandledrejection', (event) => fail(event.reason));
async function api(path, data) {
  const response = await fetch(
    path,
    data === undefined
      ? { cache: 'no-store' }
      : {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(data),
        },
  );
  let envelope;
  try {
    envelope = await response.json();
  } catch {
    throw new Error(`Project service returned HTTP ${response.status} without a JSON response.`);
  }
  if (!response.ok || !envelope.ok) {
    const error = new Error(
      `${envelope.error?.code || response.status}: ${envelope.error?.message || response.statusText}`,
    );
    error.details = envelope.error?.details;
    error.code = envelope.error?.code;
    throw error;
  }
  return envelope.result;
}
function busy(next, message = '') {
  state.busy = next;
  $('operation-status').textContent = message;
}
function savedStatus() {
  $('save-status').textContent = state.pending
    ? 'Transaction pending · Refresh to reconcile'
    : state.connected
      ? 'Saved to project'
      : 'Local preview · download to save';
  $('save-dot').classList.toggle('dirty', !state.connected && state.dirty);
  $('document-revision').textContent = state.revision ? state.revision.slice(0, 10) : 'IN MEMORY';
  $('undo-button').disabled = !state.undo.length || state.busy || state.playing;
  $('redo-button').disabled = !state.redo.length || state.busy || state.playing;
}
function ensureEditable() {
  if (state.playing) throw new Error('Stop the running game before changing the authored scene.');
  if (state.rendererRecovering) throw new Error('Wait for GPU recovery to finish.');
  if (state.busy) throw new Error('An operation is already in progress.');
  if (state.pending)
    throw new Error('Refresh to reconcile the pending transaction before another edit.');
}
function scenePath(path) {
  return `/api/scene?path=${encodeURIComponent(path)}&include_runtime=false`;
}
// Project discovery and content-addressed asset loading.
async function refreshProject(observedProject = null) {
  if (!state.connected) return;
  const generation = ++state.projectRefreshGeneration;
  const previousAssets = new Map(state.assets);
  const project = observedProject ?? (await api('/api/project'));
  if (generation !== state.projectRefreshGeneration) return;
  state.project = project;
  $('project-name').textContent = project.name || 'Local project';
  renderScenes();
  try {
    const result = project.assets ?? (await api('/api/assets'));
    if (generation !== state.projectRefreshGeneration) return;
    const listed = Array.isArray(result) ? result : result.assets;
    if (!Array.isArray(listed)) throw new Error('Invalid project asset listing');
    for (const asset of listed) {
      const id = asset.asset_id || asset.id;
      // Content IDs preserve renderer import data, including GLB skin metadata.
      state.assets.set(id, { ...state.assets.get(id), ...asset });
      previousAssets.delete(id);
    }
    for (const [id, previous] of previousAssets) {
      // An import may have completed while the project request was in flight.
      if (state.assets.get(id) !== previous) continue;
      state.assets.delete(id);
      state.loadedAssets.delete(id);
    }
    renderAssets();
  } catch (error) {
    record('assets', error.message);
  }
}
function renderScenes() {
  const fragment = document.createDocumentFragment();
  const scenes = state.project?.scenes || [
    { path: state.path || 'scene.json', label: state.scene?.label || 'Scene' },
  ];
  for (const scene of scenes) {
    const button = node('button', `scene-row ${scene.path === state.path ? 'active' : ''}`);
    button.append(node('i', '', '◇'), node('span', '', scene.path));
    button.title = scene.label || scene.path;
    button.addEventListener('click', () => loadProjectScene(scene.path).catch(fail));
    fragment.append(button);
  }
  $('scene-list').replaceChildren(fragment);
}
async function loadAssets(scene, options = {}) {
  const ids = new Map();
  for (const entity of Object.values(scene.entities)) {
    for (const name of ['engine.instance_set@1', 'engine.instance_burst@1']) {
      const population = entity.components[name];
      if (population?.mesh) ids.set(population.mesh, 'mesh');
      if (population?.table) ids.set(population.table, 'instance_table');
    }
    if (entity.components['engine.surface@1']?.program)
      ids.set(entity.components['engine.surface@1'].program, 'material_program');
    if (entity.components['engine.mesh@1']?.asset)
      ids.set(entity.components['engine.mesh@1'].asset, 'mesh');
    for (const name of ['engine.sprite@1', 'engine.tilemap@1'])
      if (entity.components[name]?.texture) ids.set(entity.components[name].texture, 'texture');
    if (entity.components['engine.particle_emitter@1']?.texture?.asset)
      ids.set(entity.components['engine.particle_emitter@1'].texture.asset, 'texture');
    const material = entity.components['engine.material@1'];
    for (const field of [
      'color_texture',
      'normal_texture',
      'metallic_roughness_texture',
      'emissive_texture',
      'occlusion_texture',
    ]) {
      if (material?.[field]) ids.set(material[field], 'texture');
    }
  }
  for (const [id, kind] of ids) {
    if (state.loadedAssets.has(id)) {
      for (const texture of state.assets.get(id)?.metadata?.texture_ids || [])
        ids.set(texture, 'texture');
      continue;
    }
    const url = state.connected ? `/assets/${id}` : `./assets/${id}`;
    const bytes = new Uint8Array(await loadAssetBytes(id, url, options.signal));
    if (options.isCurrent && !options.isCurrent())
      throw new DOMException('Superseded asset load', 'AbortError');
    const method = {
      mesh: 'import_glb',
      texture: 'import_texture',
      material_program: 'import_material_program',
      instance_table: 'import_instance_table',
    }[kind];
    const metadata = JSON.parse(await state.renderer[method](id, bytes));
    if (options.isCurrent && !options.isCurrent())
      throw new DOMException('Superseded asset load', 'AbortError');
    for (const texture of metadata.texture_ids || []) ids.set(texture, 'texture');
    state.loadedAssets.add(id);
    state.assets.set(id, {
      ...state.assets.get(id),
      asset_id: id,
      kind,
      metadata,
      bytes: bytes.byteLength,
    });
    for (const warning of metadata.warnings || []) record('asset warning', warning);
  }
  renderAssets();
}
async function activateScene(scene, revision = '', preserveHistory = false, canPublish = null) {
  audioPanel.invalidate();
  const token = runtimeGeneration.begin(state.editor);
  const candidate = WasmSimulation.editor(JSON.stringify(scene), 1);
  try {
    await loadAssets(scene, token);
    await loadRenderAssets(state.renderer, candidate, runtimeAssetUrl, token);
    await state.renderer.prepare_scene_render_pipeline?.(candidate);
    if (!token.isCurrent()) throw new DOMException('Superseded scene load', 'AbortError');
    // A draft or guarded edit can begin while the external scene's assets load.
    if (canPublish && !canPublish())
      throw new DOMException('External scene observation superseded', 'AbortError');
    profiler.span('editor.first_draw_submission', () => drawSubmitted(candidate));
  } catch (error) {
    candidate.free();
    // A newer candidate owns admission after superseding this token. Its
    // programs may still be compiling and must not be pruned by old cleanup.
    if (token.isCurrent()) pruneStudioAssets();
    if (canPublish && error.name === 'AbortError') return false;
    throw error;
  }
  stopGame(false, [candidate]);
  state.editor?.free();
  state.editor = candidate;
  pruneStudioAssets();
  state.scene = clone(scene);
  state.revision = revision;
  const catalog = JSON.parse(candidate.catalog_json());
  state.actions = catalog.actions || {};
  state.applicationIdentity = catalog.application_identity ?? null;
  state.saves = new SaveSlots(state.project?.project_id || location.pathname, scene.id);
  gameHost.configure(scene);
  state.assetError = false;
  state.checkpoint = null;
  $('restore-button').disabled = true;
  if (!preserveHistory) {
    state.undo = [];
    state.redo = [];
  }
  state.selected = state.scene.entities[state.selected]
    ? state.selected
    : Object.keys(state.scene.entities).find(
        (id) => state.scene.entities[id].components['game.player@1'],
      ) ||
      Object.keys(state.scene.entities)[0] ||
      '';
  state.snapshot = JSON.parse(candidate.snapshot_json());
  $('scene-title').textContent = scene.label;
  $('scene-source').value = pretty(scene);
  state.sourceDirty = false;
  state.renderer.select(state.selected);
  renderTree();
  renderInspector();
  renderScenes();
  scriptPanel.syncFromScene();
  effectsPanel.syncPostFxFromScene(state.scene, state.selected);
  syncState();
  savedStatus();
  return true;
}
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
async function applySpriteShaderPreset({ preset, json, parameters, entityId }) {
  ensureEditable();
  const targetId = entityId || state.selected;
  if (!targetId || !state.scene?.entities?.[targetId]) {
    throw new Error('Select a sprite entity before applying a shader preset.');
  }
  const observed = {
    path: state.path,
    revision: state.revision,
    catalog: state.catalog,
    scene: state.scene,
    projectId: state.project?.project_id,
    entityId: targetId,
  };
  const bytes = new TextEncoder().encode(json);
  const hash = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), (v) =>
    v.toString(16).padStart(2, '0'),
  ).join('');
  busy(true, `Importing ${preset.label} shader…`);
  let assetId = hash;
  try {
    if (state.renderer?.import_material_program) {
      await state.renderer.import_material_program(hash, bytes);
    }
    if (state.connected) {
      const response = await fetch('/api/assets/import', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: bytes,
      });
      const result = await response.json();
      if (!response.ok || !result.ok) {
        throw new Error(result.error?.message || 'Sprite shader asset import failed');
      }
      assetId = result.result?.asset_id || hash;
      state.assets.set(assetId, {
        asset_id: assetId,
        name: `${preset.id}.material`,
        kind: 'material_program',
        bytes: bytes.length,
        ...result.result,
      });
    } else {
      state.assets.set(assetId, {
        asset_id: assetId,
        name: `${preset.id}.material`,
        kind: 'material_program',
        bytes: bytes.length,
      });
    }
    state.loadedAssets.add(assetId);
    renderAssets();
  } finally {
    busy(false);
  }
  if (
    state.path !== observed.path ||
    state.revision !== observed.revision ||
    state.catalog !== observed.catalog ||
    state.scene !== observed.scene ||
    state.project?.project_id !== observed.projectId
  ) {
    throw new Error('The scene changed while importing the sprite shader. Retry applying.');
  }
  if (state.connected) {
    let prepared;
    busy(true, 'Preparing sprite shader…');
    try {
      prepared = await api('/api/material', {
        action: 'prepare',
        scene: observed.path,
        entity_id: observed.entityId,
        source: { kind: 'asset', asset_id: assetId },
        parameters,
        document_revision: observed.revision,
        validation_catalog: observed.catalog,
      });
    } finally {
      busy(false);
    }
    if (
      state.path !== observed.path ||
      state.revision !== observed.revision ||
      state.catalog !== observed.catalog ||
      state.scene !== observed.scene ||
      state.project?.project_id !== observed.projectId ||
      prepared.document_revision !== observed.revision ||
      prepared.validation_catalog !== observed.catalog
    ) {
      throw new Error('The scene changed during shader preparation. Retry applying.');
    }
    await commit(prepared.operations, `Apply ${preset.label} sprite shader`);
    return;
  }
  const existing = state.scene.entities[targetId].components['engine.surface@1'];
  const operations = [];
  if (existing !== undefined) {
    operations.push({
      op: 'component.remove',
      entity_id: targetId,
      component: 'engine.surface@1',
      expected: clone(existing),
    });
  }
  operations.push({
    op: 'component.add',
    entity_id: targetId,
    component: 'engine.surface@1',
    value: { program: assetId, parameters },
  });
  await commit(operations, `Apply ${preset.label} sprite shader`);
}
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
  applyShader: applySpriteShaderPreset,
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
async function loadProjectScene(path) {
  ensureEditable();
  busy(true, 'Opening scene…');
  try {
    const loaded = await api(scenePath(path));
    await activateScene(loaded.scene, loaded.document_revision);
    state.path = path;
    state.catalog = loaded.validation_catalog;
    if (loaded.schedule_plan) state.schedulePlan = loaded.schedule_plan;
    renderScenes();
    record('scene opened', path);
    frameAll();
  } finally {
    busy(false);
    savedStatus();
  }
}
// Guarded document edits. Preserve uncertain requests until they reconcile.
function applyLocally(scene, operations) {
  const candidate = clone(scene);
  for (const operation of operations) {
    const entity = candidate.entities[operation.entity_id];
    switch (operation.op) {
      case 'entity.create':
        if (entity) throw new Error('Entity already exists');
        candidate.entities[operation.entity_id] = clone(operation.entity);
        break;
      case 'entity.delete': {
        const removed = new Set([operation.entity_id]);
        let changed = true;
        while (changed) {
          changed = false;
          for (const [id, e] of Object.entries(candidate.entities))
            if (removed.has(e.parent) && !removed.has(id)) {
              removed.add(id);
              changed = true;
            }
        }
        if (removed.size > 1 && operation.children !== 'cascade')
          throw new Error('Entity has children');
        for (const id of removed) delete candidate.entities[id];
        break;
      }
      case 'entity.rename':
        entity.label = operation.value;
        break;
      case 'entity.reparent':
        entity.parent = operation.value;
        break;
      case 'component.add':
        entity.components[operation.component] = clone(operation.value);
        break;
      case 'component.remove':
        delete entity.components[operation.component];
        break;
      case 'component.set': {
        const parts = operation.pointer
          .split('/')
          .slice(1)
          .map((p) => p.replace(/~1/g, '/').replace(/~0/g, '~'));
        let target = entity.components[operation.component];
        for (const part of parts.slice(0, -1)) target = target[part];
        target[parts.at(-1)] = clone(operation.value);
        break;
      }
      case 'scene.replace':
        return clone(operation.value);
      default:
        throw new Error(`Unsupported local operation ${operation.op}`);
    }
  }
  return candidate;
}
const pendingKey = () =>
  state.project?.project_id ? `engine.pending:${state.project.project_id}` : null;
function rememberPending(pending) {
  if (pending) pending.project_id = state.project?.project_id;
  state.pending = pending;
  try {
    const key = pendingKey();
    if (key) {
      if (pending) sessionStorage.setItem(key, JSON.stringify(pending));
      else sessionStorage.removeItem(key);
    }
  } catch {
    record(
      'storage',
      'Pending transaction is retained in this tab; browser session storage is unavailable.',
    );
  }
}
async function reconcilePending() {
  const pending = state.pending;
  if (!pending) return;
  if (pending.project_id !== state.project?.project_id)
    throw new Error('Pending transaction belongs to another project.');
  if (!pending.receipt) {
    try {
      pending.receipt = await api(pending.endpoint, pending.payload);
      rememberPending(pending);
    } catch (error) {
      // Rejected validation has a known outcome. I/O failures may follow a durable commit.
      const rejected = [
        'revision_conflict',
        'value_conflict',
        'undo_conflict',
        'validation_failed',
        'document_identity_conflict',
        'document_scope',
        'entity_exists',
        'entity_not_found',
        'entity_has_children',
        'component_exists',
        'component_not_found',
        'field_not_found',
        'invalid_entity',
        'invalid_parent',
        'invalid_pointer',
        'invalid_request_id',
        'invalid_transaction_id',
        'invalid_scene',
        'operation_limit',
        'unsupported_request',
        'asset_not_found',
        'asset_hash_mismatch',
        'asset_kind_mismatch',
        'material_program_invalid',
        'material_parameters_invalid',
        'character_invalid',
        'character_import_failed',
        'invalid_asset_id',
        'path_outside_project',
        'prefab_conflict',
        'prefab_revision_conflict',
        'prefab_override_conflict',
        'prefab_not_found',
        'prefab_validation',
        'invalid_prefab',
        'invalid_prefab_path',
        'invalid_prefab_request',
        'prefab_selection',
        'missing_entity',
        'prefab_shear',
        'prefab_template',
        'prefab_id_collision',
      ];
      if (rejected.includes(error.code)) rememberPending(null);
      throw error;
    }
  }
  if (!pending.historyRecorded) {
    const receipt = pending.receipt;
    if (pending.kind === 'edit') {
      state.undo.push({
        transaction_id: receipt.transaction_id,
        before: pending.before,
        label: pending.label,
      });
      state.redo = [];
    } else if (pending.kind !== 'source') {
      const source = pending.kind === 'redo' ? state.redo : state.undo,
        target = pending.kind === 'redo' ? state.undo : state.redo;
      if (source.at(-1)?.transaction_id === pending.payload.transaction_id) source.pop();
      target.push({ transaction_id: receipt.transaction_id, label: pending.label });
    }
    pending.historyRecorded = true;
    rememberPending(pending);
  }
  const loaded = await api(scenePath(pending.payload.scene || pending.payload.path));
  await activateScene(loaded.scene, loaded.document_revision, true);
  state.path = pending.payload.scene || pending.payload.path;
  state.catalog = loaded.validation_catalog;
  if (loaded.schedule_plan) state.schedulePlan = loaded.schedule_plan;
  record(
    'transaction',
    `${pending.label} · ${pending.receipt.transaction_id || pending.receipt.request_id}`,
  );
  rememberPending(null);
}
async function commit(operations, label = 'Scene edited') {
  ensureEditable();
  busy(true, 'Validating & saving…');
  const before = clone(state.scene);
  try {
    const candidate = applyLocally(before, operations);
    const check = WasmSimulation.editor(JSON.stringify(candidate), 1);
    check.free();
    if (state.connected) {
      const request = {
        protocol_version: '1.0',
        request_id: crypto.randomUUID(),
        method: 'project.apply',
        params: {
          documents: { [before.id]: state.revision },
          validation_catalog: state.catalog,
          operations: operations.map((op) => ({ ...op, document_id: before.id })),
        },
      };
      rememberPending({
        kind: 'edit',
        endpoint: '/api/apply',
        payload: { path: state.path, request },
        before,
        label,
      });
      await reconcilePending();
    } else {
      state.undo.push({ before, after: candidate, label });
      await activateScene(candidate, '', true);
      state.dirty = true;
      state.redo = [];
      record('local edit', `${label} · download JSON to persist`);
    }
    $('scene-source').value = pretty(state.scene);
  } catch (error) {
    state.editor.load_scene(JSON.stringify(state.scene));
    renderInspector();
    if (state.pending)
      throw new Error(
        `${state.pending.receipt ? 'The edit was saved; the view could not reload.' : 'The transaction outcome is uncertain.'} Refresh retries the same request safely. ${error.message}`,
      );
    throw error;
  } finally {
    busy(false);
    savedStatus();
  }
}
async function undo(redo = false) {
  ensureEditable();
  const source = redo ? state.redo : state.undo;
  const target = redo ? state.undo : state.redo;
  const entry = source.at(-1);
  if (!entry) return;
  busy(true, redo ? 'Redoing…' : 'Undoing…');
  try {
    if (state.connected) {
      rememberPending({
        kind: redo ? 'redo' : 'undo',
        endpoint: '/api/undo',
        payload: {
          path: state.path,
          transaction_id: entry.transaction_id,
          request_id: crypto.randomUUID(),
        },
        label: entry.label,
      });
      await reconcilePending();
    } else {
      const scene = redo ? entry.after : entry.before;
      await activateScene(scene, '', true);
      source.pop();
      target.push(entry);
      state.dirty = true;
    }
    record(redo ? 'redo' : 'undo', entry.label);
  } finally {
    busy(false);
    savedStatus();
  }
}
function select(id) {
  state.selected = id || '';
  state.renderer?.select(state.selected);
  renderTree();
  renderInspector();
  scriptPanel.syncFromScene();
  effectsPanel.syncPostFxFromScene(state.scene, state.selected);
  if (uiBoundsOverlay.enabled && state.scene) uiBoundsOverlay.render(state.scene, state.selected);
}
function renderTree() {
  if (!state.scene) return;
  const query = $('entity-search').value.toLowerCase();
  const fragment = document.createDocumentFragment();
  const entries = Object.entries(state.scene.entities);
  const visit = (parent, depth, seen) => {
    for (const [id, entity] of entries) {
      if ((entity.parent || null) !== parent || seen.has(id)) continue;
      seen.add(id);
      if (!query || entity.label.toLowerCase().includes(query) || id.includes(query)) {
        const row = node('button', `tree-row ${state.selected === id ? 'selected' : ''}`);
        row.style.paddingLeft = `${10 + Math.min(depth, 12) * 12}px`;
        row.dataset.entityId = id;
        row.append(
          node('span', 'entity-symbol', symbol(entity)),
          node('span', 'entity-label', entity.label),
        );
        if (entity.components['engine.rigid_body@1'])
          row.append(node('span', 'entity-marker', 'RB'));
        else if (entity.components['game.player@1'])
          row.append(node('span', 'entity-marker', 'GAME'));
        row.title = id;
        row.addEventListener('click', () => select(id));
        row.addEventListener('dblclick', frameSelection);
        fragment.append(row);
      }
      visit(id, depth + 1, seen);
    }
  };
  visit(null, 0, new Set());
  $('entity-tree').replaceChildren(fragment);
  $('entity-count').textContent = entries.length;
}
function fieldOperation(component, key, value) {
  return {
    op: 'component.set',
    entity_id: state.selected,
    component,
    pointer: '/' + key.replace(/~/g, '~0').replace(/\//g, '~1'),
    expected: clone(state.scene.entities[state.selected].components[component][key]),
    value,
  };
}
// Schema-driven authoring: built-in defaults and custom component JSON.
const defaults = {
  'engine.transform3d@1': { translation: [0, 0.5, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] },
  'engine.shape@1': { kind: 'box', color: [0.38, 0.57, 0.86] },
  'engine.body@1': { kind: 'static', solid: true },
  'engine.material@1': { color: [0.65, 0.72, 0.84], roughness: 0.65, metallic: 0.1 },
  'engine.rigid_body@1': {
    kind: 'dynamic',
    mass: 1,
    restitution: 0.3,
    friction: 0.6,
    velocity: [0, 0, 0],
    gravity_scale: 1,
  },
  'engine.collider@1': { shape: 'box', sensor: false },
  'game.player@1': { speed: 6, dash_speed: 25, dash_ticks: 12, cooldown_ticks: 300, health: 100 },
  'game.enemy@1': { speed: 2, damage: 10 },
  'game.pickup@1': { amount: 1, respawn_ticks: 0 },
  'engine.ui@1': {
    kind: 'text',
    text: 'Hello world',
    rect: [20, 20, 260, 36],
    anchor: 'top_left',
    color: [1, 1, 1, 1],
    background: [0.05, 0.07, 0.1, 0.8],
    font_size: 18,
    visible: true,
    z_index: 0,
    action: null,
    binding: null,
  },
  'engine.animation@1': {
    duration_ticks: 120,
    looped: true,
    autoplay: true,
    tracks: [
      {
        property: 'translation',
        keys: [
          { tick: 0, value: [0, 0.5, 0] },
          { tick: 60, value: [0, 2, 0] },
          { tick: 120, value: [0, 0.5, 0] },
        ],
      },
    ],
    markers: [],
  },
  'engine.input_map@1': { bindings: [] },
};
function componentDefault(type) {
  if (defaults[type]) return clone(defaults[type]);
  const descriptor = state.schema.components?.[type];
  if (descriptor?.default !== undefined) return clone(descriptor.default);
  const value = {};
  for (const [key, field] of Object.entries(descriptor?.fields || {}))
    if (field.default !== undefined) value[key] = clone(field.default);
  return value;
}
function componentDialog(type, add = false) {
  $('component-json-title').textContent = type;
  $('component-json-data').value = pretty(
    add ? componentDefault(type) : state.scene.entities[state.selected].components[type],
  );
  $('component-json-schema').textContent = pretty(state.schema.components?.[type] || {});
  $('component-json-dialog').dataset.type = type;
  $('component-json-dialog').dataset.entity = state.selected;
  $('component-json-dialog').dataset.add = String(add);
  $('component-json-dialog').showModal();
}
const linearToSrgb = (value) =>
  value <= 0.0031308 ? value * 12.92 : 1.055 * Math.pow(value, 1 / 2.4) - 0.055;
const srgbToLinear = (value) =>
  value <= 0.04045 ? value / 12.92 : Math.pow((value + 0.055) / 1.055, 2.4);
async function addComponent(key) {
  if (!key) return;
  const entity = state.scene.entities[state.selected],
    pending = new Map();
  const add = (type) => {
    if (entity.components[type] || pending.has(type)) return;
    if (!defaults[type] && type === key) {
      componentDialog(type, true);
      return;
    }
    pending.set(type, componentDefault(type));
    for (const dependency of state.schema.components?.[type]?.requires || []) add(dependency);
  };
  add(key);
  if (!pending.has(key)) return;
  const requiredKind = state.schema.components?.[key]?.body_kind;
  const operations = [];
  if (requiredKind) {
    if (pending.has('engine.body@1')) pending.get('engine.body@1').kind = requiredKind;
    else if (entity.components['engine.body@1']?.kind !== requiredKind)
      operations.push(fieldOperation('engine.body@1', 'kind', requiredKind));
  }
  for (const [component, value] of pending)
    operations.push({ op: 'component.add', entity_id: state.selected, component, value });
  await commit(operations, `Add ${key} and required components`);
}
function quaternionToEuler(q) {
  const [x, y, z, w] = q;
  return [
    Math.atan2(2 * (w * x + y * z), 1 - 2 * (x * x + y * y)),
    Math.asin(Math.max(-1, Math.min(1, 2 * (w * y - z * x)))),
    Math.atan2(2 * (w * z + x * y), 1 - 2 * (y * y + z * z)),
  ].map((v) => (v * 180) / Math.PI);
}
function eulerToQuaternion(e) {
  const [x, y, z] = e.map((v) => (v * Math.PI) / 360),
    cx = Math.cos(x),
    sx = Math.sin(x),
    cy = Math.cos(y),
    sy = Math.sin(y),
    cz = Math.cos(z),
    sz = Math.sin(z);
  return [
    sx * cy * cz - cx * sy * sz,
    cx * sy * cz + sx * cy * sz,
    cx * cy * sz - sx * sy * cz,
    cx * cy * cz + sx * sy * sz,
  ];
}
function renderInspector() {
  const entity = state.scene?.entities[state.selected];
  $('inspector-empty').hidden = Boolean(entity);
  $('inspector').hidden = !entity;
  $('inspector-mode').textContent = state.playing ? 'AUTHORED / READ ONLY' : 'AUTHORED';
  $('duplicate-button').disabled = !entity || state.playing;
  $('delete-button').disabled = !entity || state.playing;
  if (!entity) return;
  $('entity-name').value = entity.label;
  $('entity-name').disabled = state.playing;
  $('entity-id').textContent = state.selected;
  $('entity-icon').textContent = symbol(entity);
  const parent = $('entity-parent');
  parent.replaceChildren(new Option('Scene root', ''));
  for (const [id, candidate] of Object.entries(state.scene.entities))
    if (id !== state.selected) parent.add(new Option(candidate.label, id));
  parent.value = entity.parent || '';
  parent.disabled = state.playing;
  const fragment = document.createDocumentFragment();
  const components = Object.entries(entity.components).sort(([a], [b]) =>
    a === TRANSFORM ? -1 : b === TRANSFORM ? 1 : a.localeCompare(b),
  );
  for (const [key, value] of components) {
    const section = node('section', 'component');
    const header = node('div', 'component-header');
    header.append(
      node('span', '', key.startsWith('game.') ? '◈' : '◇'),
      node('span', '', componentName(key)),
      node('span', 'component-key', key),
    );
    const remove = node('button', '', '×');
    remove.title = 'Remove component';
    remove.disabled = state.playing;
    const editJson = node('button', '', '{}');
    editJson.title = 'Edit component JSON and optional fields';
    editJson.disabled = state.playing;
    editJson.addEventListener('click', () => componentDialog(key));
    header.append(editJson);
    remove.addEventListener('click', () =>
      commit(
        [
          {
            op: 'component.remove',
            entity_id: state.selected,
            component: key,
            expected: clone(value),
          },
        ],
        `Remove ${key}`,
      ).catch(fail),
    );
    header.append(remove);
    section.append(header);
    const body = node('div', 'component-body');
    for (const [property, original] of Object.entries(value)) {
      const row = node('div', 'property');
      row.append(node('label', '', human(property)));
      const descriptor = state.schema.components?.[key]?.fields?.[property] || {};
      const submit = (next) =>
        commit([fieldOperation(key, property, next)], `Set ${entity.label} · ${property}`).catch(
          fail,
        );
      if (
        Array.isArray(original) &&
        original.every((v) => typeof v === 'number') &&
        original.length >= 2 &&
        original.length <= 4
      ) {
        if (property === 'color' && original.length === 3) {
          const color = node('input');
          color.type = 'color';
          color.value =
            '#' +
            original
              .map((n) =>
                Math.round(linearToSrgb(Math.max(0, Math.min(1, n))) * 255)
                  .toString(16)
                  .padStart(2, '0'),
              )
              .join('');
          color.disabled = state.playing;
          color.addEventListener('change', () =>
            submit(
              [1, 3, 5].map((i) => srgbToLinear(parseInt(color.value.slice(i, i + 2), 16) / 255)),
            ),
          );
          row.append(color);
        } else {
          const vector = node('div', 'vector');
          const values = property === 'rotation' ? quaternionToEuler(original) : original;
          const fields = [];
          values.forEach((v, i) => {
            const label = node('label');
            label.append(node('span', '', 'XYZW'[i]));
            const input = node('input');
            input.type = 'number';
            input.step = property === 'rotation' ? '1' : '0.1';
            input.value = Number(v.toFixed(4));
            input.disabled = state.playing;
            input.setAttribute('aria-label', `${property} ${'XYZW'[i]}`);
            fields.push(input);
            label.append(input);
            vector.append(label);
          });
          fields.forEach((input) =>
            input.addEventListener('change', () => {
              const result = fields.map((f) => Number(f.value));
              if (result.some((n) => !Number.isFinite(n)))
                return fail('Vector values must be finite.');
              submit(property === 'rotation' ? eulerToQuaternion(result) : result);
            }),
          );
          row.append(vector);
        }
      } else if (typeof original === 'boolean') {
        const input = node('input');
        input.type = 'checkbox';
        input.checked = original;
        input.disabled = state.playing;
        input.addEventListener('change', () => submit(input.checked));
        row.append(input);
      } else if (typeof original === 'number') {
        const input = node('input');
        input.type = 'number';
        input.step = Number.isInteger(original) ? '1' : '0.1';
        input.value = original;
        input.disabled = state.playing;
        if (descriptor.minimum !== undefined) input.min = descriptor.minimum;
        if (descriptor.maximum !== undefined) input.max = descriptor.maximum;
        input.addEventListener('change', () => {
          const n = Number(input.value);
          if (Number.isFinite(n)) submit(n);
          else fail('Value must be finite.');
        });
        row.append(input);
      } else if (
        Array.isArray(descriptor.enum) ||
        (property === 'kind' && key === SHAPE) ||
        (property === 'kind' && key === 'engine.rigid_body@1') ||
        (property === 'shape' && key === 'engine.collider@1')
      ) {
        const input = node('select');
        const options =
          descriptor.enum ||
          (key === SHAPE
            ? ['box', 'sphere']
            : property === 'shape'
              ? ['box', 'sphere']
              : ['dynamic', 'fixed', 'kinematic']);
        for (const option of options) input.add(new Option(option, option));
        input.value = original;
        input.disabled = state.playing;
        input.addEventListener('change', () => submit(input.value));
        row.append(input);
      } else if (typeof original === 'string') {
        const input = node('input');
        input.value = original;
        input.disabled = state.playing;
        input.title = original;
        input.addEventListener('change', () => submit(input.value));
        row.append(input);
      } else {
        const input = node('textarea');
        input.value = JSON.stringify(original);
        input.disabled = state.playing;
        input.addEventListener('change', () => {
          try {
            submit(JSON.parse(input.value));
          } catch (error) {
            fail(error);
          }
        });
        row.append(input);
      }
      body.append(row);
    }
    if (key === TRANSFORM)
      body.append(node('p', 'component-help', 'Local transform · rotations shown in degrees'));
    section.append(body);
    fragment.append(section);
  }
  $('component-list').replaceChildren(fragment);
  const types = $('component-type');
  types.replaceChildren();
  for (const key of Object.keys(state.schema.components || defaults).filter(
    (key) => !entity.components[key] && state.schema.components?.[key]?.scope !== 'runtime',
  ))
    types.add(new Option(componentName(key), key));
  types.disabled = state.playing;
  $('add-component-button').disabled = state.playing || !types.options.length;
  $('runtime-inspector').hidden = !state.playing;
}
// Asset authoring and game transport.
function renderAssets() {
  const container = $('asset-list');
  container.replaceChildren();
  $('asset-count').textContent = state.assets.size;
  if (!state.assets.size) {
    container.append(
      node(
        'p',
        'empty-note',
        'Import a mesh, texture, WAV/FLAC/MP3/AAC/Opus sound, audio stream or material program to reuse it in this project.',
      ),
    );
    return;
  }
  for (const [id, asset] of state.assets) {
    const kind = asset.kind || 'mesh',
      button = node('button', 'asset-card');
    button.append(
      node('span', 'asset-icon', kind === 'texture' ? '▧' : kind === 'audio' ? '♫' : '⬡'),
      node('span', 'asset-name', asset.name || id.slice(0, 12)),
      node('small', '', `${kind.toUpperCase()} · ${Math.round((asset.bytes || 0) / 1024)} KB`),
    );
    const actions = {
      mesh: 'Instantiate mesh',
      texture: 'Apply texture to selected entity',
      audio: 'Attach audio to selected entity',
      material_program: 'Apply material program to selected entity',
    };
    button.title = `${id} · ${actions[kind] || 'Unsupported asset kind'}`;
    button.disabled = state.playing;
    button.addEventListener('click', () => useAsset(id, kind).catch(fail));
    container.append(button);
  }
}
async function useAsset(id, kind) {
  if (kind === 'mesh') return spawnMesh(id);
  if (kind === 'material_program') return applyMaterialProgram(id);
  if (!['texture', 'audio'].includes(kind)) throw new Error(`Unsupported asset kind: ${kind}`);
  ensureEditable();
  if (!state.selected) throw new Error('Select an entity first.');
  const entity = state.scene.entities[state.selected],
    key = kind === 'texture' ? 'engine.material@1' : 'engine.audio_source@1';
  const value =
    kind === 'texture'
      ? { ...clone(entity.components[key] || defaults[key]), color_texture: id }
      : {
          asset: id,
          gain: 0.6,
          looped: false,
          spatial: Boolean(entity.components[TRANSFORM]),
          autoplay: true,
          duration_ticks: null,
        };
  const operations = [];
  if (entity.components[key])
    operations.push({
      op: 'component.remove',
      entity_id: state.selected,
      component: key,
      expected: clone(entity.components[key]),
    });
  operations.push({ op: 'component.add', entity_id: state.selected, component: key, value });
  await commit(operations, `Apply ${kind} asset`);
}
async function applyMaterialProgram(assetId) {
  ensureEditable();
  if (!state.connected) throw new Error('Material preparation requires a connected project.');
  if (!state.selected) throw new Error('Select an entity first.');
  const observed = {
    path: state.path,
    revision: state.revision,
    catalog: state.catalog,
    scene: state.scene,
    projectId: state.project?.project_id,
    entityId: state.selected,
  };
  let prepared;
  busy(true, 'Preparing material…');
  try {
    prepared = await api('/api/material', {
      action: 'prepare',
      scene: observed.path,
      entity_id: observed.entityId,
      source: { kind: 'asset', asset_id: assetId },
      parameters: {},
      document_revision: observed.revision,
      validation_catalog: observed.catalog,
    });
  } finally {
    busy(false);
  }
  // Preparation never grants authority over a newer observation. Keep the
  // original guards even if external edits arrived while the request ran.
  if (
    state.path !== observed.path ||
    state.revision !== observed.revision ||
    state.catalog !== observed.catalog ||
    state.scene !== observed.scene ||
    state.project?.project_id !== observed.projectId ||
    state.selected !== observed.entityId ||
    prepared.document_revision !== observed.revision ||
    prepared.validation_catalog !== observed.catalog
  ) {
    throw new Error(
      'The project, scene or selection changed. Inspect it before applying the material.',
    );
  }
  await commit(prepared.operations, 'Apply material program');
}
function transform(position = [0, 0.5, 0], scale = [1, 1, 1]) {
  return { translation: position, rotation: [0, 0, 0, 1], scale };
}
async function createEntity(kind) {
  const id = crypto.randomUUID(),
    number = Object.keys(state.scene.entities).length;
  const components = { [TRANSFORM]: transform() };
  if (kind !== 'empty')
    components[SHAPE] = { kind: kind === 'sphere' ? 'sphere' : 'box', color: [0.35, 0.57, 0.88] };
  if (kind === 'rigid') {
    components[TRANSFORM] = transform([0, 5, 0]);
    components['engine.rigid_body@1'] = clone(defaults['engine.rigid_body@1']);
    components['engine.collider@1'] = clone(defaults['engine.collider@1']);
  }
  if (kind === 'floor') {
    components[TRANSFORM] = transform([0, -0.3, 0], [20, 0.6, 20]);
    components[SHAPE].color = [0.16, 0.2, 0.29];
    components['engine.rigid_body@1'] = {
      ...clone(defaults['engine.rigid_body@1']),
      kind: 'fixed',
    };
    components['engine.collider@1'] = clone(defaults['engine.collider@1']);
  }
  await commit(
    [
      {
        op: 'entity.create',
        entity_id: id,
        entity: { label: `${human(kind)} ${number + 1}`, parent: null, components },
      },
    ],
    `Create ${kind}`,
  );
  select(id);
}
async function spawnMesh(assetId) {
  ensureEditable();
  const observed = {
    path: state.path,
    revision: state.revision,
    scene: state.scene,
    projectId: state.project?.project_id,
    catalog: state.catalog,
  };
  if (!state.loadedAssets.has(assetId)) {
    await loadAssets({
      entities: { asset: { components: { 'engine.mesh@1': { asset: assetId } } } },
    });
  }
  if (
    state.path !== observed.path ||
    state.revision !== observed.revision ||
    state.scene !== observed.scene ||
    state.project?.project_id !== observed.projectId ||
    state.catalog !== observed.catalog
  ) {
    throw new Error(
      'The project or scene changed while loading the asset. Inspect it before trying again.',
    );
  }
  if (state.assets.get(assetId)?.metadata?.skins > 0) return spawnCharacter(assetId);
  const id = crypto.randomUUID();
  await commit(
    [
      {
        op: 'entity.create',
        entity_id: id,
        entity: {
          label: state.assets.get(assetId)?.name || 'Mesh',
          parent: null,
          components: { [TRANSFORM]: transform([0, 0, 0]), 'engine.mesh@1': { asset: assetId } },
        },
      },
    ],
    'Instantiate mesh',
  );
  select(id);
  frameSelection();
}
async function spawnCharacter(assetId) {
  ensureEditable();
  if (!state.connected) throw new Error('Character preparation requires a connected project.');
  const observed = {
    path: state.path,
    revision: state.revision,
    scene: state.scene,
    projectId: state.project?.project_id,
    catalog: state.catalog,
  };
  const rootId = crypto.randomUUID();
  let prepared;
  busy(true, 'Preparing character…');
  try {
    const inspection = await api('/api/character', { operation: 'inspect', asset_id: assetId });
    prepared = await api('/api/character', {
      operation: 'prepare',
      asset_id: assetId,
      root_id: rootId,
      autoplay: inspection.summary.clips[0]?.name ?? 'rest',
    });
    record('character', JSON.stringify(inspection.summary));
  } finally {
    busy(false);
  }
  if (
    state.path !== observed.path ||
    state.revision !== observed.revision ||
    state.scene !== observed.scene ||
    state.project?.project_id !== observed.projectId ||
    state.catalog !== observed.catalog
  ) {
    throw new Error(
      'The scene changed while preparing the character. Inspect it before trying again.',
    );
  }
  await commit(
    Object.entries(prepared.entities).map(([entity_id, entity]) => ({
      op: 'entity.create',
      entity_id,
      entity,
    })),
    'Instantiate character',
  );
  select(rootId);
  frameSelection();
}
async function importAsset(file) {
  ensureEditable();
  if (!file) return;
  if (file.size > 32 * 1024 * 1024) throw new Error('Assets are limited to 32 MiB.');
  const extension = file.name.split('.').at(-1).toLowerCase(),
    kind =
      extension === 'glb'
        ? 'mesh'
        : ['png', 'jpg', 'jpeg'].includes(extension)
          ? 'texture'
          : ['wav', 'flac', 'audio'].includes(extension)
            ? 'audio'
            : extension === 'material'
              ? 'material_program'
              : null;
  if (!kind)
    throw new Error(
      'Import GLB meshes, PNG/JPEG textures, WAV/FLAC/MP3/AAC/Opus audio, .audio streams or .material programs.',
    );
  busy(true, `Importing ${kind}…`);
  try {
    const bytes = new Uint8Array(await file.arrayBuffer()),
      hash = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), (v) =>
        v.toString(16).padStart(2, '0'),
      ).join('');
    const metadata =
      kind === 'mesh'
        ? JSON.parse(state.renderer.import_glb(hash, bytes))
        : kind === 'texture'
          ? JSON.parse(state.renderer.import_texture(hash, bytes))
          : kind === 'material_program'
            ? JSON.parse(await state.renderer.import_material_program(hash, bytes))
            : {};
    let asset = { asset_id: hash, name: file.name, kind, bytes: bytes.length, metadata };
    if (state.connected) {
      const response = await fetch('/api/assets/import', {
        method: 'POST',
        headers: {
          'Content-Type':
            kind === 'mesh'
              ? 'model/gltf-binary'
              : kind === 'material_program'
                ? 'application/json'
                : kind === 'audio'
                  ? extension === 'flac'
                    ? 'audio/flac'
                    : extension === 'audio'
                      ? 'application/json'
                      : 'audio/wav'
                  : extension === 'png'
                    ? 'image/png'
                    : 'image/jpeg',
        },
        body: bytes,
      });
      const result = await response.json();
      if (!response.ok || !result.ok)
        throw new Error(result.error?.message || 'Asset import failed');
      asset = { ...asset, ...result.result };
    } else if (kind === 'audio') {
      throw new Error(
        'Audio imports require a project service so the sound remains available to the game.',
      );
    }
    if (kind !== 'audio') state.loadedAssets.add(hash);
    state.assets.set(hash, asset);
    renderAssets();
    for (const warning of metadata.warnings || []) record('asset warning', warning);
    record('asset imported', `${file.name} · ${kind}`);
    notify(
      kind === 'mesh'
        ? 'Click the asset to instantiate.'
        : 'Select an entity and click the asset to apply it.',
    );
  } finally {
    busy(false);
  }
}
// Registered pause authority shared with the standalone player.
function studioControls() {
  return state.playing && state.game?.player_controls_json
    ? JSON.parse(state.game.player_controls_json())
    : null;
}
function studioRunning() {
  return state.running && !studioControls()?.paused;
}
function studioControlsBusy() {
  return Boolean(
    state.runtimeLoading ||
    state.runtimeStepping ||
    state.assetLoading ||
    state.transitionLoading ||
    state.assetError ||
    state.rendererRecovering,
  );
}
function setStudioPaused(paused) {
  if (!state.playing || studioControlsBusy()) return;
  if (studioControls()) playtest.recorder.pause(state.game, paused);
  state.exactPreview = false;
  state.running = !paused;
  keys.clear();
  dash = false;
  gameHost.clearInput();
  gameHost.stopVoices();
  resetClock('pause', true);
  syncState();
  updateTransport();
  canvas.focus();
}

function studioControlAction(action, value, repeat = false) {
  const controls = studioControls();
  if (!controls || action !== controls.pause_action || !(value > 0)) return false;
  if (!repeat && !document.hidden) setStudioPaused(studioRunning());
  return true;
}
gameHost.onControlAction = studioControlAction;
gameHost.onControlSample = (sample, repeat) => {
  if (!studioControls()) return false;
  try {
    const mapped = JSON.parse(state.game.map_input(JSON.stringify(sample)));
    return Object.entries(mapped.actions).some(([action, value]) =>
      studioControlAction(action, value, repeat),
    );
  } catch (error) {
    fail(error);
    return false;
  }
};
let studioPauseGamepadHeld = false;
function pollStudioPauseGamepad() {
  const controls = studioControls();
  if (!controls) return;
  const mapped = JSON.parse(
    state.game.map_input(JSON.stringify({ gamepads: gameHost.sampleGamepads() })),
  );
  const held = (mapped.actions[controls.pause_action] || 0) > 0;
  if (held && !studioPauseGamepadHeld) studioControlAction(controls.pause_action, 1);
  studioPauseGamepadHeld = held;
}
async function stepStudioFrame() {
  if (!state.playing || studioControlsBusy()) return;
  const paused = studioControls()?.paused;
  try {
    if (paused) playtest.recorder.pause(state.game, false);
    if (state.game.is_world?.()) await stepWorldTape([actionFrame()]);
    else playtest.recorder.step(state.game, actionFrame());
  } finally {
    if (paused && sessionStatus(state.game).phase === 'active')
      playtest.recorder.pause(state.game, true);
  }
  syncState();
  updateTransport();
}
function actionFrame() {
  const fallback = inputFrame(),
    actions = {};
  for (const [key, value] of Object.entries(fallback))
    if (state.actions[key]) actions[key] = typeof value === 'boolean' ? Number(value) : value;
  const frame = gameHost.input(state.game, { actions });
  const controls = studioControls();
  if (controls) delete frame.actions[controls.pause_action];
  return frame;
}
function inputFrame() {
  let x = Number(keys.has('right')) - Number(keys.has('left')),
    z = Number(keys.has('down')) - Number(keys.has('up'));
  const length = Math.hypot(x, z);
  if (length > 1) {
    x /= length;
    z /= length;
  }
  const yaw = state.renderer ? JSON.parse(state.renderer.camera_json()).yaw : 0;
  const frame = {
    move_x: x * Math.cos(yaw) + z * Math.sin(yaw),
    move_z: -x * Math.sin(yaw) + z * Math.cos(yaw),
    dash,
  };
  dash = false;
  return frame;
}
function updateTransport() {
  $('play-button').disabled = state.runtimeLoading;
  $('play-button').textContent = state.playing ? '▶ Restart' : '▶ Play';
  $('pause-button').disabled = !state.playing || studioControlsBusy();
  $('pause-button').textContent = studioRunning() ? 'Ⅱ' : '▶';
  $('step-button').disabled = !state.playing || studioRunning() || studioControlsBusy();
  $('stop-button').disabled = !state.playing;
  $('mode-label').textContent = state.playing ? (studioRunning() ? 'RUNNING' : 'PAUSED') : 'EDIT';
  $('view-label').textContent = state.playing ? 'GAME VIEW' : 'SCENE VIEW';
  $('game-hud').hidden = !state.playing || !state.snapshot?.player_id;
  $('interaction-hint').textContent = state.playing
    ? gameHost.mapsPresent
      ? 'Game input bindings active'
      : 'WASD / arrows move · Space dash · Right drag orbit'
    : 'Right drag orbit · Middle drag pan · Scroll zoom · F frame · Q select / W move';
  for (const button of document.querySelectorAll(
    '[data-create],#import-asset,#add-component-button',
  ))
    button.disabled = state.playing;
  $('save-game-button').disabled = !state.playing;
  $('load-game-button').disabled = !state.playing;
  gameHost.enabled = state.playing && studioRunning() && !studioControlsBusy();
  if (!studioRunning()) gameHost.stopVoices();
  savedStatus();
}
function invalidateRuntimeWork() {
  navigationOverlay.clear();
  runtimeGeneration.invalidate();
  worldPreloader.cancel({ clear: true });
  if (state.game?.is_world?.()) {
    const status = sessionStatus(state.game);
    if (status.phase === 'prepared' || recoverableTransition(status))
      state.game.cancel_transition(status.epoch);
  }
  state.transitionLoading = false;
  state.transitionPromise = null;
  state.assetLoading = null;
}
function pruneStudioAssets(additional = []) {
  const simulations = [state.editor, state.game, ...additional].filter(Boolean);
  retainRenderAssets(state.renderer, simulations);
  if (!state.renderer?.render_asset_ids) return;
  const retained = new Set(
    simulations.flatMap((simulation) => {
      const ids = JSON.parse(state.renderer.render_asset_ids(simulation));
      return [...ids.meshes, ...ids.textures, ...(ids.programs || [])];
    }),
  );
  for (const id of state.loadedAssets) if (!retained.has(id)) state.loadedAssets.delete(id);
}
function importedAsset({ id, kind, metadata, bytes }) {
  state.loadedAssets.add(id);
  state.assets.set(id, { ...state.assets.get(id), asset_id: id, kind, metadata, bytes });
}
const runtimeAssetUrl = (id) => (state.connected ? `/assets/${id}` : `./assets/${id}`);

function installGame(candidate, running) {
  const previous = state.game;
  let actions, saves;
  try {
    // Reconcile the observation flag after asynchronous asset admission.
    candidate.set_profiling?.(profiler.enabled);
    configureGameCamera(state.renderer, candidate);
    profiler.span('load.first_draw_submission', () => drawSubmitted(candidate));
    const observed = JSON.parse(candidate.game_host_state_json());
    actions = JSON.parse(candidate.catalog_json()).actions || {};
    const source = JSON.parse(candidate.scene_json());
    saves = new SaveSlots(
      state.project?.project_id || location.pathname,
      source.format === 'engine-world' ? `world:${source.root_scene}` : source.id,
    );
    gameHost.reset();
    gameHost.configure(observed.scene);
    gameHost.update(observed, {
      simulation: candidate,
      running: false,
      playing: true,
      camera: JSON.parse(state.renderer.camera_json()),
    });
  } catch (error) {
    candidate.free();
    if (previous) {
      try {
        configureGameCamera(state.renderer, previous);
        gameHost.configure(JSON.parse(previous.game_host_state_json()).scene);
      } catch {
        /* Preserve the admission failure; the draw loop reports device loss. */
      }
    }
    throw error;
  }
  state.game = candidate;
  state.exactPreview = false;
  state.playing = true;
  state.running = running;
  state.assetError = false;
  state.assetLoading = null;
  state.transitionLoading = false;
  state.actions = actions;
  state.saves = saves;
  previous?.free();
  try {
    pruneStudioAssets();
    worldPreloader.refresh(state.game);
    resetClock('runtime', true);
    state.eventKeys.clear();
    keys.clear();
    dash = false;
    syncState();
    updateTransport();
    renderInspector();
  } catch (error) {
    state.running = false;
    state.assetError = true;
    error.runtimeCommitted = true;
    throw error;
  }
}
async function startGame() {
  if (state.runtimeLoading) return;
  const wasRunning = state.running;
  invalidateRuntimeWork();
  const token = runtimeGeneration.begin(state.game);
  let candidate;
  state.runtimeLoading = true;
  state.running = false;
  gameHost.enabled = false;
  updateTransport();
  try {
    let source = state.scene;
    const world = Object.values(source.entities).some(
      (entity) => entity.components['engine.world@1'],
    );
    if (world) {
      if (!state.connected)
        throw new Error('World play requires a project service or a world export');
      source = (await api('/api/world', { path: state.path, op: 'bundle' })).bundle;
    }
    if (!token.isCurrent()) throw new DOMException('Superseded game start', 'AbortError');
    candidate = profiler.span(
      'start.candidate_construct',
      () => new WasmSimulation(JSON.stringify(source), 1),
    );
    candidate.set_profiling?.(profiler.enabled);
    retainRenderAssets(state.renderer, [state.editor, state.game, candidate]);
    await profiler.spanAsync('start.assets', () =>
      loadRenderAssets(state.renderer, candidate, runtimeAssetUrl, {
        ...token,
        onImport: importedAsset,
      }),
    );
    if (!token.isCurrent()) throw new DOMException('Superseded game start', 'AbortError');
    const accepted = candidate;
    candidate = null;
    installGame(accepted, true);
    state.checkpoint = null;
    $('restore-button').disabled = true;
    gameHost.unlockAudio().catch(fail);
    record('play', 'Started a separate runtime from the authored scene');
    canvas.focus();
  } catch (error) {
    candidate?.free();
    if (token.isCurrent() && !error.runtimeCommitted) {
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
async function stepWorld(ticks, actions) {
  return stepWorldTape(Array.from({ length: ticks }, () => ({ actions })));
}
async function stepWorldTape(frames) {
  if (!Array.isArray(frames) || frames.length > 3600)
    throw new Error('An action tape permits at most 3600 frames');
  if (state.runtimeStepping || state.runtimeLoading)
    throw new Error('Another runtime control operation is in progress');
  const owner = state.game;
  state.runtimeStepping = owner;
  try {
    if (sessionStatus(owner).phase !== 'active') await prepareStudioTransition();
    for (const frame of frames) {
      if (state.game !== owner) throw new Error('World step was superseded by another runtime');
      try {
        playtest.recorder.step(owner, frame);
      } catch (error) {
        const failed = sessionStatus(owner);
        if (recoverableTransition(failed)) owner.cancel_transition(failed.epoch);
        throw error;
      }
      if (sessionStatus(owner).phase !== 'active') await prepareStudioTransition();
    }
    if (state.game !== owner) throw new Error('World step was superseded by another runtime');
    syncState();
    updateTransport();
    return JSON.parse(owner.state_json());
  } finally {
    if (state.runtimeStepping === owner) state.runtimeStepping = null;
  }
}
function prepareStudioTransition() {
  if (state.transitionPromise) return state.transitionPromise;
  const pending = runStudioTransition();
  state.transitionPromise = pending;
  const clear = () => {
    if (state.transitionPromise === pending) state.transitionPromise = null;
  };
  pending.then(clear, clear);
  return pending;
}
async function runStudioTransition() {
  const owner = state.game,
    status = sessionStatus(owner);
  if (status.phase === 'failed') {
    if (!recoverableTransition(status))
      throw new Error(status.failure?.message || 'World runtime fault');
    owner.cancel_transition(status.epoch);
    throw new Error(
      `Transition rejected: ${status.failure?.message || 'Destination preparation failed'}`,
    );
  }
  if (status.phase !== 'prepared' || state.transitionLoading) return;
  const token = runtimeGeneration.begin(owner);
  state.transitionLoading = true;
  gameHost.enabled = false;
  gameHost.clearInput();
  try {
    await admitPreparedScene({
      owner,
      renderer: state.renderer,
      token,
      assetUrl: runtimeAssetUrl,
      retained: [state.editor],
      preloader: worldPreloader,
      onImport: importedAsset,
      submit: drawSubmitted,
      recoverRenderer: (error, retained, token) =>
        rendererRecovery.lost(state.renderer) ? beginRendererRecovery(retained, token) : null,
      onActivated: () => {
        const active = JSON.parse(owner.game_host_state_json());
        gameHost.configure(active.scene, active);
        worldPreloader.refresh(owner);
      },
    });
    if (!token.isCurrent() || state.game !== owner) return;
    pruneStudioAssets();
    syncState();
  } finally {
    if (token.isCurrent() && state.game === owner) {
      state.transitionLoading = false;
      resetClock('transition', true);
      updateTransport();
    }
  }
}
function stopGame(refresh = true, retained = []) {
  invalidateRuntimeWork();
  state.runtimeLoading = false;
  state.transitionLoading = false;
  state.assetLoading = null;
  gameHost.reset();
  gameHost.enabled = false;
  state.running = false;
  state.exactPreview = false;
  state.playing = false;
  state.game?.free();
  state.game = null;
  pruneStudioAssets(retained);
  state.renderer?.set_grid(state.grid);
  state.renderer?.set_gizmos(state.tool === 'move');
  state.renderer?.select(state.selected);
  keys.clear();
  dash = false;
  resetClock('stop');
  if (refresh && state.editor) {
    syncState();
    updateTransport();
    renderInspector();
    renderAssets();
    record('stop', 'Returned to authored state');
  }
}
function syncState(frame = null) {
  if (!live()) return;
  $('projection').value = JSON.parse(state.renderer.camera_json()).projection;
  $('projection').disabled = state.playing;
  $('grid-button').disabled = state.playing;
  const queryStarted = performance.now();
  state.snapshot = JSON.parse(live().snapshot_json());
  state.hostSnapshot = JSON.parse(live().game_host_state_json());
  if (frame) frame.host_query_ms += performance.now() - queryStarted;
  const hostStarted = performance.now();
  gameHost.update(state.hostSnapshot, {
    simulation: live(),
    alpha: state.presentationAlpha ?? 1,
    running: studioRunning() && !studioControlsBusy(),
    audioRunning: studioRunning() && (!studioControlsBusy() || state.transitionLoading),
    playing: state.playing,
    camera: JSON.parse(state.renderer.camera_json()),
  });
  if (frame) frame.host_update_ms += performance.now() - hostStarted;
  const s = state.snapshot;
  $('tick-label').textContent = `TICK ${s.tick}`;
  $('game-status').textContent =
    s.status === 'won' ? 'COMPLETE' : s.status === 'lost' ? 'DEFEATED' : 'LIVE';
  $('game-score').textContent = `SCORE ${s.score}`;
  $('game-health').textContent = `HEALTH ${s.player_health}`;
  $('game-dash').textContent =
    s.dash_ready_tick > s.tick
      ? `DASH ${((s.dash_ready_tick - s.tick) / 60).toFixed(1)}s`
      : 'DASH READY';
  if (state.playing && s.player_id && s.status !== 'running') {
    state.running = false;
    updateTransport();
  }
  for (const event of s.events || []) {
    const key = JSON.stringify(event);
    if (!state.eventKeys.has(key)) {
      state.eventKeys.add(key);
      record(event.kind, event.message, event.tick);
    }
  }
  if (state.eventKeys.size > 500) state.eventKeys = new Set((s.events || []).map(JSON.stringify));
  if (state.playing && state.selected)
    $('runtime-entity').textContent = pretty(
      s.entities.find((e) => e.id === state.selected) || null,
    );
}
function frameSelection() {
  if (state.renderer && state.selected) state.renderer.frame_entity(live(), state.selected);
}
function frameAll() {
  if (state.renderer && live()) state.renderer.frame_scene(live());
}
// Viewport interaction. Translate world-space drags into authored local space.
function parentLocalDelta(id, delta) {
  const chain = [];
  let parent = state.scene.entities[id]?.parent;
  while (parent) {
    const entity = state.scene.entities[parent];
    if (!entity) break;
    chain.unshift(entity.components[TRANSFORM] || transform([0, 0, 0]));
    parent = entity.parent;
  }
  let result = [...delta];
  for (const t of chain) {
    const [qx, qy, qz, qw] = t.rotation,
      q = [-qx, -qy, -qz];
    const cross = (a, b) => [
      a[1] * b[2] - a[2] * b[1],
      a[2] * b[0] - a[0] * b[2],
      a[0] * b[1] - a[1] * b[0],
    ];
    const uv = cross(q, result),
      uuv = cross(q, uv);
    result = result.map((v, i) => (v + 2 * (qw * uv[i] + uuv[i])) / t.scale[i]);
  }
  return result;
}
function resize() {
  if (!state.renderer) return;
  const rect = canvas.getBoundingClientRect(),
    ratio = Math.min(devicePixelRatio || 1, 2),
    max = JSON.parse(state.renderer.capabilities_json()).max_texture_dimension || 8192;
  const w = Math.min(max, Math.max(1, Math.round(rect.width * ratio))),
    h = Math.min(max, Math.max(1, Math.round(rect.height * ratio)));
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
    state.renderer.resize(w, h);
  }
}
new ResizeObserver(() => {
  try {
    resize();
  } catch (error) {
    fail(error);
  }
}).observe($('viewport'));
const coords = (event) => {
  const r = canvas.getBoundingClientRect();
  return [(event.clientX - r.left) / r.width, (event.clientY - r.top) / r.height];
};
canvas.addEventListener('contextmenu', (e) => e.preventDefault());
function selectedTileMapTarget() {
  const candidates = [state.selected, tilesPanel.brushState().mapId].filter(Boolean);
  for (const id of candidates) {
    const entity = state.scene?.entities?.[id];
    if (!entity?.components) continue;
    if (entity.components[LEVEL_MAP]) {
      return { id, kind: 'level', entity, component: entity.components[LEVEL_MAP] };
    }
    if (entity.components[CHUNKED_LEVEL_MAP]) {
      return { id, kind: 'chunked', entity, component: entity.components[CHUNKED_LEVEL_MAP] };
    }
  }
  return null;
}
function viewportTileCell(nx, ny, target) {
  if (!state.renderer?.screen_to_world_2d || !target) return null;
  const planeZ = target.entity.components?.[TRANSFORM]?.translation?.[2] ?? 0;
  let world;
  try {
    world = JSON.parse(state.renderer.screen_to_world_2d(nx, ny, planeZ));
  } catch {
    return null;
  }
  if (!Array.isArray(world) || world.length < 2) return null;
  if (target.kind === 'chunked') {
    return worldToChunkedMapCell(world, target.component)?.global ?? null;
  }
  return worldToLevelMapCell(world, target.entity.components?.[TRANSFORM], target.component);
}
async function commitViewportTileStroke(stroke) {
  if (!stroke || stroke.cells.size === 0) return;
  ensureEditable();
  const observed = {
    path: state.path,
    revision: state.revision,
    catalog: state.catalog,
    scene: state.scene,
    projectId: state.project?.project_id,
    entityId: stroke.targetId,
  };
  const entity = state.scene?.entities?.[stroke.targetId];
  if (!entity?.components) return;
  if (stroke.kind === 'chunked') {
    const source = entity.components[CHUNKED_LEVEL_MAP];
    if (!source) return;
    const applied = applyChunkedStroke(source, {
      mode: stroke.mode,
      tile: stroke.tile,
      globalCells: [...stroke.cells.values()],
      brushSize: stroke.brushSize,
    });
    if (applied.changedCells === 0) return;
    if (state.connected) {
      let prepared;
      busy(true, 'Preparing chunked tile stroke…');
      try {
        prepared = await api('/api/tiles', {
          action: 'chunk_prepare',
          scene: observed.path,
          map: observed.entityId,
          document_revision: observed.revision,
          validation_catalog: observed.catalog,
          candidate: applied.candidate,
        });
      } finally {
        busy(false);
      }
      if (
        state.path !== observed.path ||
        state.revision !== observed.revision ||
        state.catalog !== observed.catalog ||
        state.scene !== observed.scene ||
        state.project?.project_id !== observed.projectId ||
        prepared.document_revision !== observed.revision ||
        prepared.validation_catalog !== observed.catalog
      ) {
        throw new Error('The scene changed during tile stroke preparation. Try painting again.');
      }
      if (prepared.operations?.length) {
        await commit(prepared.operations, 'Paint chunked level map');
      }
      return;
    }
    const nextScene = clone(state.scene);
    nextScene.entities[stroke.targetId].components[CHUNKED_LEVEL_MAP] = applied.candidate;
    await commit([{ op: 'scene.replace', value: nextScene }], 'Paint chunked level map');
    return;
  }
  const source = entity.components[LEVEL_MAP];
  if (!source) return;
  const edits = buildTileStrokeBatch({
    mode: stroke.mode,
    tile: stroke.tile,
    cells: [...stroke.cells.values()],
    brushSize: stroke.brushSize,
    bounds: source.size,
  });
  if (!edits.length) return;
  if (state.connected) {
    let prepared;
    busy(true, 'Preparing tile stroke…');
    try {
      prepared = await api('/api/tiles', {
        action: 'prepare',
        scene: observed.path,
        map: observed.entityId,
        document_revision: observed.revision,
        validation_catalog: observed.catalog,
        edits,
      });
    } finally {
      busy(false);
    }
    if (
      state.path !== observed.path ||
      state.revision !== observed.revision ||
      state.catalog !== observed.catalog ||
      state.scene !== observed.scene ||
      state.project?.project_id !== observed.projectId ||
      prepared.document_revision !== observed.revision ||
      prepared.validation_catalog !== observed.catalog
    ) {
      throw new Error('The scene changed during tile stroke preparation. Try painting again.');
    }
    if (prepared.operations?.length) {
      await commit(prepared.operations, 'Paint level map');
    }
    return;
  }
  const nextScene = clone(state.scene);
  const nextMap = nextScene.entities[stroke.targetId].components[LEVEL_MAP];
  const [cols] = nextMap.size;
  for (const edit of edits) {
    nextMap.cells[edit.cell[1] * cols + edit.cell[0]] = edit.tile;
  }
  await commit([{ op: 'scene.replace', value: nextScene }], 'Paint level map');
}
canvas.addEventListener('pointerdown', (event) => {
  if (!state.renderer || !live()) return;
  canvas.focus();
  const [nx, ny] = coords(event);
  if (
    event.button === 0 &&
    uiBoundsOverlay.enabled &&
    !state.playing &&
    state.tool !== 'tile-brush' &&
    state.scene
  ) {
    const rect = canvas.getBoundingClientRect();
    const px = event.clientX - rect.left;
    const py = event.clientY - rect.top;
    uiBoundsOverlay.render(state.scene, state.selected);
    const hit = uiBoundsOverlay.hitTest(px, py);
    if (hit) {
      select(hit.entityId);
      dragging = {
        pointerId: event.pointerId,
        button: event.button,
        start: [nx, ny],
        last: [nx, ny],
        startPx: [px, py],
        axis: '',
        changed: false,
        uiDrag: { entityId: hit.entityId, dx: 0, dy: 0 },
      };
      canvas.setPointerCapture(event.pointerId);
      return;
    }
  }
  if (event.button === 0 && state.tool === 'tile-brush' && !state.playing) {
    const target = selectedTileMapTarget();
    if (!target) {
      notify(
        'Select an entity with engine.level_map@1 or engine.chunked_level_map@1 to paint tiles.',
      );
      return;
    }
    const cell = viewportTileCell(nx, ny, target);
    if (!cell) {
      notify('Switch projection to 2D and click inside the tilemap bounds to paint.');
      return;
    }
    const brush = tilesPanel.brushState();
    if (brush.mode === 'eyedropper') {
      const sampled =
        target.kind === 'chunked'
          ? pickTileAtChunkedMap(target.component, cell)
          : pickTileAtLevelMap(target.component, cell);
      tilesPanel.selectTileFromEyedropper(sampled);
      notify(sampled ? `Picked tile "${sampled}"` : 'Sampled empty tile (Erase)');
      return;
    }
    dragging = {
      pointerId: event.pointerId,
      button: event.button,
      start: [nx, ny],
      last: [nx, ny],
      axis: '',
      changed: true,
      tileStroke: {
        targetId: target.id,
        kind: target.kind,
        mode: brush.mode,
        tile: brush.tile,
        brushSize: brush.brushSize,
        cells: new Map([[cell.join(','), cell]]),
      },
    };
    canvas.setPointerCapture(event.pointerId);
    return;
  }
  let axis = '';
  if (event.button === 0 && state.tool === 'move' && state.selected && !state.playing)
    axis = state.renderer.gizmo_hit(live(), nx, ny);
  dragging = {
    pointerId: event.pointerId,
    button: event.button,
    start: [nx, ny],
    last: [nx, ny],
    axis,
    changed: false,
    before: state.selected
      ? clone(state.scene.entities[state.selected]?.components[TRANSFORM]?.translation)
      : null,
  };
  canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener('pointermove', (event) => {
  if (!dragging || event.pointerId !== dragging.pointerId || !state.renderer) return;
  const [nx, ny] = coords(event),
    dx = nx - dragging.last[0],
    dy = ny - dragging.last[1];
  if (dragging.uiDrag) {
    const rect = canvas.getBoundingClientRect();
    const px = event.clientX - rect.left;
    const py = event.clientY - rect.top;
    let dxPx = px - dragging.startPx[0];
    let dyPx = py - dragging.startPx[1];
    if (event.shiftKey) {
      dxPx = Math.round(dxPx / 4) * 4;
      dyPx = Math.round(dyPx / 4) * 4;
    }
    if (Math.hypot(dxPx, dyPx) >= 2) dragging.changed = true;
    dragging.uiDrag.dx = dxPx;
    dragging.uiDrag.dy = dyPx;
    uiBoundsOverlay.setDragPreview(dragging.uiDrag);
    if (state.scene) uiBoundsOverlay.render(state.scene, state.selected);
    dragging.last = [nx, ny];
    return;
  }
  if (dragging.tileStroke) {
    const target = selectedTileMapTarget();
    if (target && target.id === dragging.tileStroke.targetId) {
      const cell = viewportTileCell(nx, ny, target);
      if (cell) dragging.tileStroke.cells.set(cell.join(','), cell);
    }
    dragging.last = [nx, ny];
    return;
  }
  if (Math.abs(nx - dragging.start[0]) + Math.abs(ny - dragging.start[1]) > 0.004)
    dragging.changed = true;
  if (dragging.button === 2) {
    state.renderer.orbit(-dx * 5, -dy * 4);
  } else if (dragging.button === 1) {
    state.renderer.pan(dx, dy);
  } else if (dragging.axis && dragging.before) {
    try {
      state.editor.load_scene(JSON.stringify(state.scene));
      const delta = parentLocalDelta(
        state.selected,
        JSON.parse(
          state.renderer.axis_drag(state.editor, dragging.axis, ...dragging.start, nx, ny),
        ),
      );
      const candidate = clone(state.scene);
      const next = dragging.before.map((v, i) => v + delta[i]);
      if (event.shiftKey) for (let i = 0; i < 3; i++) next[i] = Math.round(next[i] * 2) / 2;
      candidate.entities[state.selected].components[TRANSFORM].translation = next;
      state.editor.load_scene(JSON.stringify(candidate));
      dragging.value = next;
    } catch (error) {
      fail(error);
      dragging.axis = '';
    }
  }
  dragging.last = [nx, ny];
});
canvas.addEventListener('pointerup', (event) => {
  if (!dragging) return;
  const finished = dragging;
  dragging = null;
  if (canvas.hasPointerCapture(event.pointerId)) canvas.releasePointerCapture(event.pointerId);
  if (finished.uiDrag) {
    uiBoundsOverlay.setDragPreview(null);
    if (finished.changed) {
      commitUiNudge(finished.uiDrag.entityId, finished.uiDrag.dx, finished.uiDrag.dy).catch(fail);
    } else if (uiBoundsOverlay.enabled && state.scene) {
      uiBoundsOverlay.render(state.scene, state.selected);
    }
    return;
  }
  if (finished.tileStroke) {
    commitViewportTileStroke(finished.tileStroke).catch(fail);
    return;
  }
  if (finished.axis && finished.changed && finished.value) {
    state.editor.load_scene(JSON.stringify(state.scene));
    commit([fieldOperation(TRANSFORM, 'translation', finished.value)], 'Move entity').catch(fail);
  } else if (finished.button === 0 && !finished.changed) {
    const [x, y] = coords(event);
    if (!state.playing) select(state.renderer.pick(live(), x, y));
  }
});
canvas.addEventListener('pointercancel', () => {
  dragging = null;
  uiBoundsOverlay.setDragPreview(null);
  state.editor?.load_scene(JSON.stringify(state.scene));
  if (uiBoundsOverlay.enabled && state.scene) uiBoundsOverlay.render(state.scene, state.selected);
});
canvas.addEventListener(
  'wheel',
  (event) => {
    event.preventDefault();
    if (!state.playing || !gameHost.mapsPresent) state.renderer?.zoom(event.deltaY * 0.001);
  },
  { passive: false },
);
const movement = {
  KeyW: 'up',
  ArrowUp: 'up',
  KeyS: 'down',
  ArrowDown: 'down',
  KeyA: 'left',
  ArrowLeft: 'left',
  KeyD: 'right',
  ArrowRight: 'right',
};
function editing(event) {
  return (
    ['INPUT', 'TEXTAREA', 'SELECT'].includes(event.target?.tagName) ||
    event.target?.isContentEditable
  );
}
window.addEventListener('keydown', (event) => {
  if (editing(event)) return;
  if ((event.metaKey || event.ctrlKey) && event.code === 'KeyZ') {
    event.preventDefault();
    undo(event.shiftKey).catch(fail);
    return;
  }
  if (state.playing) {
    if (!gameHost.mapsPresent && movement[event.code]) {
      event.preventDefault();
      keys.add(movement[event.code]);
    }
    if (!gameHost.mapsPresent && event.code === 'Space') {
      event.preventDefault();
      if (!event.repeat) dash = true;
    }
  } else {
    if (event.code === 'KeyF') frameSelection();
    if (event.code === 'KeyW') setTool('move');
    if (event.code === 'KeyQ') setTool('select');
    if (event.code === 'KeyB') setTool('tile-brush');
    if (event.code === 'KeyU') toggleUiOverlay();
    if (
      uiBoundsOverlay.enabled &&
      state.selected &&
      getUiComponentEntry(state.scene?.entities?.[state.selected]) &&
      (event.code === 'ArrowLeft' ||
        event.code === 'ArrowRight' ||
        event.code === 'ArrowUp' ||
        event.code === 'ArrowDown')
    ) {
      event.preventDefault();
      const step = event.shiftKey ? 10 : 1;
      const dx = event.code === 'ArrowLeft' ? -step : event.code === 'ArrowRight' ? step : 0;
      const dy = event.code === 'ArrowUp' ? -step : event.code === 'ArrowDown' ? step : 0;
      commitUiNudge(state.selected, dx, dy).catch(fail);
      return;
    }
    if (event.code === 'Delete' || event.code === 'Backspace') {
      event.preventDefault();
      deleteEntity().catch(fail);
    }
  }
});
window.addEventListener('keyup', (event) => {
  if (movement[event.code]) keys.delete(movement[event.code]);
});
function resetClock(reason, resetWall = false) {
  // Admitted debt survives normal lifecycle changes. Waiting wall time is
  // excluded below; presentation snaps independently of the fixed-step clock.
  const discard = reason === 'fault' || reason === 'overload';
  clockAccounting.discard(discard ? accumulator / 1000 : 0, reason);
  if (discard) accumulator = 0;
  if (resetWall) {
    const now = performance.now();
    if (lastTime) clockAccounting.exclude((now - lastTime) / 1000);
    lastTime = now;
  }
}
function suspend() {
  gameHost.stopVoices();
  keys.clear();
  dash = false;
  state.running = false;
  resetClock('pause', true);
  updateTransport();
}
window.addEventListener('blur', suspend);
document.addEventListener('visibilitychange', () => {
  presentationClock.sample(live(), 0, false);
  if (document.hidden) suspend();
  resetClock('visibility', true);
});
for (const button of document.querySelectorAll('[data-move]')) {
  button.addEventListener('pointerdown', (event) => {
    event.preventDefault();
    button.setPointerCapture(event.pointerId);
    keys.add(button.dataset.move);
  });
  for (const type of ['pointerup', 'pointercancel', 'lostpointercapture'])
    button.addEventListener(type, () => keys.delete(button.dataset.move));
}
$('touch-dash').addEventListener('pointerdown', () => {
  dash = true;
});
function setTool(tool) {
  state.tool = tool;
  state.renderer?.set_gizmos(!state.playing && tool === 'move');
  $('select-tool').classList.toggle('active', tool === 'select');
  $('move-tool').classList.toggle('active', tool === 'move');
  $('tile-brush-tool')?.classList.toggle('active', tool === 'tile-brush');
  tilesPanel?.setViewportBrushActive?.(tool === 'tile-brush');
}
async function deleteEntity() {
  if (!state.selected) return;
  const id = state.selected;
  await commit(
    [
      {
        op: 'entity.delete',
        entity_id: id,
        expected: clone(state.scene.entities[id]),
        children: 'cascade',
      },
    ],
    'Delete entity',
  );
  select('');
}
$('play-button').addEventListener('click', () => startGame().catch(fail));
$('stop-button').addEventListener('click', () => stopGame());
$('pause-button').addEventListener('click', () => {
  gameHost.unlockAudio().catch(fail);
  try {
    setStudioPaused(studioRunning());
  } catch (error) {
    fail(error);
  }
});
$('step-button').addEventListener('click', () => stepStudioFrame().catch(fail));
$('select-tool').addEventListener('click', () => setTool('select'));
$('move-tool').addEventListener('click', () => setTool('move'));
$('tile-brush-tool')?.addEventListener('click', () =>
  setTool(state.tool === 'tile-brush' ? 'select' : 'tile-brush'),
);
$('ui-overlay-tool')?.addEventListener('click', () => toggleUiOverlay());
$('frame-button').addEventListener('click', frameSelection);
$('projection').addEventListener('change', () =>
  state.renderer.set_projection($('projection').value),
);
$('grid-button').addEventListener('click', () => {
  state.grid = !state.grid;
  state.renderer.set_grid(state.grid);
  $('grid-button').classList.toggle('active', state.grid);
});
$('entity-search').addEventListener('input', renderTree);
$('undo-button').addEventListener('click', () => undo().catch(fail));
$('redo-button').addEventListener('click', () => undo(true).catch(fail));
$('delete-button').addEventListener('click', () => deleteEntity().catch(fail));
$('duplicate-button').addEventListener('click', () => {
  if (!state.selected) return;
  const entity = clone(state.scene.entities[state.selected]);
  entity.label += ' copy';
  if (entity.components[TRANSFORM]) entity.components[TRANSFORM].translation[0] += 1;
  const id = crypto.randomUUID();
  commit([{ op: 'entity.create', entity_id: id, entity }], 'Duplicate entity')
    .then(() => select(id))
    .catch(fail);
});
$('entity-name').addEventListener('change', () =>
  commit(
    [
      {
        op: 'entity.rename',
        entity_id: state.selected,
        expected: state.scene.entities[state.selected].label,
        value: $('entity-name').value,
      },
    ],
    'Rename entity',
  ).catch(fail),
);
$('entity-parent').addEventListener('change', () =>
  commit(
    [
      {
        op: 'entity.reparent',
        entity_id: state.selected,
        expected: state.scene.entities[state.selected].parent,
        value: $('entity-parent').value || null,
      },
    ],
    'Reparent entity',
  ).catch(fail),
);
$('add-component-button').addEventListener('click', () => {
  addComponent($('component-type').value).catch(fail);
});
for (const button of document.querySelectorAll('[data-create]'))
  button.addEventListener('click', () => createEntity(button.dataset.create).catch(fail));
$('import-asset').addEventListener('click', () => $('asset-file').click());
$('asset-file').addEventListener('change', () => {
  importAsset($('asset-file').files[0]).catch(fail);
  $('asset-file').value = '';
});
$('checkpoint-button').addEventListener('click', () => {
  try {
    syncState();
    state.checkpoint = { json: live().checkpoint_json(), mode: state.playing };
    $('restore-button').disabled = false;
    record('checkpoint', `Captured tick ${state.snapshot.tick}`);
  } catch (error) {
    fail(error);
  }
});
$('restore-button').addEventListener('click', async () => {
  try {
    if (state.checkpoint.mode !== state.playing)
      throw new Error('Checkpoint belongs to a different editor/play world.');
    if (state.playing) await loadGameJson(state.checkpoint.json, true);
    else live().restore_checkpoint(state.checkpoint.json);
    state.running = false;
    syncState();
    updateTransport();
    record('restored', `Restored tick ${state.snapshot.tick}`);
  } catch (error) {
    fail(error);
  }
});
for (const button of document.querySelectorAll('[data-bottom]'))
  button.addEventListener('click', () => {
    for (const tab of document.querySelectorAll('[data-bottom]'))
      tab.classList.toggle('active', tab === button);
    for (const panel of document.querySelectorAll('.bottom-content'))
      panel.classList.toggle('active', panel.id === button.dataset.bottom + '-panel');
  });
$('apply-source').addEventListener('click', () => {
  try {
    const value = JSON.parse($('scene-source').value);
    commit([{ op: 'scene.replace', value }], 'Replace scene source').catch(fail);
  } catch (error) {
    fail(error);
  }
});
function download(name, bytes, type) {
  const url = URL.createObjectURL(new Blob([bytes], { type }));
  const anchor = node('a');
  anchor.href = url;
  anchor.download = name;
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
$('download-scene').addEventListener('click', () =>
  download(state.path.split('/').at(-1) || 'scene.json', pretty(state.scene), 'application/json'),
);
$('import-scene-button').addEventListener('click', () => $('scene-file').click());
$('scene-file').addEventListener('change', async () => {
  try {
    const file = $('scene-file').files[0];
    if (!file) return;
    if (file.size > 8 * 1024 * 1024) throw new Error('Scene exceeds 8 MiB');
    const value = JSON.parse(await file.text());
    value.id = state.scene.id;
    await commit([{ op: 'scene.replace', value }], 'Import scene');
  } catch (error) {
    fail(error);
  } finally {
    $('scene-file').value = '';
  }
});
$('refresh-project').addEventListener('click', async () => {
  try {
    if (state.pending) {
      if (state.busy) throw new Error('An operation is already in progress.');
      busy(true, 'Reconciling transaction…');
      try {
        await reconcilePending();
      } finally {
        busy(false);
        savedStatus();
      }
    } else {
      ensureEditable();
      await refreshProject();
      if (state.path) await loadProjectScene(state.path);
    }
    notify('Project refreshed');
  } catch (error) {
    fail(error);
  }
});
$('new-scene').addEventListener('click', () => {
  if (!state.connected)
    return notify('Start the local project service to create persistent scenes.', true);
  $('new-scene-dialog').showModal();
});
$('new-scene-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  try {
    ensureEditable();
    const path = $('new-scene-path').value;
    await api('/api/scene/create', { path, template: $('new-scene-template').value });
    $('new-scene-dialog').close();
    await refreshProject();
    await loadProjectScene(path);
  } catch (error) {
    fail(error);
  }
});
$('agent-button').addEventListener('click', () => {
  $('agent-capabilities').textContent = pretty(
    state.project?.capabilities || {
      mode: 'static',
      persistent_editing: false,
      wasm_inspection: true,
    },
  );
  $('contract-dialog').showModal();
});
for (const button of document.querySelectorAll('[data-close]'))
  button.addEventListener('click', () => $(button.dataset.close).close());

function exportTargets() {
  const discovered = state.project?.capabilities?.export_targets?.targets;
  if (Array.isArray(discovered)) return discovered;
  // Older project services retain their existing web export contract. Desktop
  // availability must be advertised by the service that will perform the build.
  return [
    { target: 'web', label: 'Web', available: true },
    { target: 'macos', label: 'macOS app', available: false },
    { target: 'windows', label: 'Windows app', available: false },
  ];
}

function selectedExportTarget() {
  return exportTargets().find((target) => target.target === $('export-target').value);
}

function updateExportTarget() {
  const target = selectedExportTarget();
  const desktop = $('export-target').value !== 'web';
  $('export-desktop-options').hidden = !desktop;
  $('export-desktop-options').disabled = !desktop;
  $('export-submit').disabled = !target?.available || state.busy;
  const notes = [];
  if (!target?.available) {
    notes.push(target?.reason || 'This project service does not support this export target.');
  }
  if (target?.runtime_requirement) notes.push(target.runtime_requirement);
  if (desktop) notes.push('Desktop packages are unsigned.');
  $('export-target-status').textContent = notes.join(' ');
}

function exportRequest() {
  const target = selectedExportTarget();
  if (!target?.available) {
    throw new Error(target?.reason || 'This export target is unavailable on this host.');
  }
  const request = { path: state.path, output: $('export-path').value };
  if (target.target !== 'web') {
    const appId = $('export-app-id').value.trim();
    if (!appId) throw new Error('Enter a stable app identifier such as com.example.my-game.');
    Object.assign(request, {
      target: target.target,
      app_id: appId,
      app_version: $('export-app-version').value.trim(),
      backend: $('export-backend').value,
    });
    const appName = $('export-app-name').value.trim();
    if (appName) request.app_name = appName;
  }
  return request;
}

$('export-target').addEventListener('change', updateExportTarget);
$('export-button').addEventListener('click', () => {
  if (!state.connected)
    return notify('Persistent exports require the local project service.', true);
  $('export-result').textContent = '';
  if (!$('export-app-name').value) $('export-app-name').value = state.project?.name || '';
  updateExportTarget();
  $('export-dialog').showModal();
});
$('export-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  try {
    ensureEditable();
    const request = exportRequest();
    busy(true, 'Exporting saved game…');
    updateExportTarget();
    const result = await api('/api/export', request);
    const desktop = request.target && request.target !== 'web';
    $('export-result').textContent = pretty({
      output: result.output,
      scene: state.path,
      scene_revision: result.manifest?.scene_revision,
      ...(desktop
        ? {
            launch_path: result.launch_path,
            app_id: request.app_id,
            version: request.app_version,
          }
        : {}),
      message: desktop
        ? 'Desktop app exported. Save slots stay on this device under the app identifier.'
        : 'Ready to serve on a static host. Open index.html to play.',
    });
    record('export', result.output);
    notify(
      desktop
        ? 'Desktop game exported with its scene, assets and runtime.'
        : 'Web game exported with its scene, assets and hash manifest.',
    );
  } catch (error) {
    fail(error);
  } finally {
    busy(false);
    updateExportTarget();
    savedStatus();
  }
});
async function runScenario(compare = false) {
  if (!state.connected) throw new Error('Native scenarios require the project service.');
  const ticks = Number($('test-ticks').value),
    seed = Number($('test-seed').value);
  if (
    !Number.isInteger(ticks) ||
    ticks < 1 ||
    ticks > 10000 ||
    !Number.isInteger(seed) ||
    seed < 0 ||
    seed > 4294967295
  )
    throw new Error('HTTP scenarios support 1–10,000 ticks and a 32-bit seed.');
  const path = state.path,
    revision = state.revision,
    scene = structuredClone(state.scene),
    world = Object.values(scene.entities).some((entity) => entity.components['engine.world@1']);
  $('test-summary').textContent = world ? 'Running saved world…' : 'Running saved scene…';
  // Resolve once before native execution. Comparing its revision afterward
  // rejects edits to any destination, not just changes to the open root file.
  const graph = world ? await api('/api/world', { path, op: 'bundle' }) : null;
  const assertions = [
    { path: world ? '/session_tick' : '/tick', op: 'eq', value: ticks },
    { path: world ? '/active/fault' : '/fault', op: 'eq', value: null },
  ];
  const result = await api('/api/scenario', {
    path,
    ticks,
    seed,
    assertions,
    ...(world ? { mode: 'session' } : {}),
  });
  if (
    result.document_revision !== revision ||
    state.path !== path ||
    state.revision !== revision ||
    (world &&
      (graph.document_revision !== revision ||
        graph.world_revision !== result.world_revision ||
        graph.world_id !== result.world_id))
  )
    throw new Error('The saved scene or world changed. Refresh the project before comparing runs.');
  let match = null;
  if (compare) {
    const run = new WasmSimulation(JSON.stringify(graph?.bundle || scene), seed);
    try {
      if (world) {
        const initial = sessionStatus(run);
        if (initial.world_revision !== graph.world_revision || initial.world_id !== graph.world_id)
          throw new Error('The resolved world differs from the Wasm runtime identity.');
        // Scenario comparison has no device admission stage. Match native
        // session execution by activating each candidate between logical ticks.
        for (let tick = 0; tick < ticks; tick++) {
          run.action_step(1, '{"actions":{}}');
          const status = sessionStatus(run);
          if (status.phase === 'prepared') run.activate_prepared(run.take_prepared(status.epoch));
          else if (status.phase !== 'active')
            throw new Error(status.failure?.message || 'World scenario did not remain active.');
        }
      } else {
        for (let remaining = ticks; remaining > 0; remaining -= Math.min(remaining, 3600))
          run.action_step(Math.min(remaining, 3600), '{"actions":{}}');
      }
      match = JSON.parse(run.state_json()).state_hash === result.state_hash;
    } finally {
      run.free();
    }
  }
  const passed = result.passed && match !== false;
  $('test-summary').textContent = !passed
    ? 'FAILED · inspect assertion evidence'
    : match === true
      ? 'PASSED · assertions and native/Wasm state match'
      : 'PASSED · all assertions';
  $('test-report').textContent = pretty({
    ...result,
    snapshot: undefined,
    native_wasm_match: match,
  });
  record(
    passed ? 'scenario' : 'error',
    `${ticks} ticks · ${String(result.state_hash).slice(0, 16)}${match === true ? ' · native/Wasm match' : ''}`,
  );
  return result;
}
$('test-button').addEventListener('click', () => runScenario().catch(fail));
$('compare-button').addEventListener('click', () => runScenario(true).catch(fail));
// Observation ends after the renderer returns from submission, not GPU completion or display.
function drawSubmitted(simulation, alpha = 1) {
  if (state.renderer.draw_interpolated) state.renderer.draw_interpolated(simulation, alpha);
  else state.renderer.draw(simulation);
  if (simulation === state.game) playtest.presented();
  const at = performance.now();
  state.submittedFrames++;
  state.firstSubmittedAt ??= at;
  state.lastSubmittedAt = at;
  navigationOverlay.update(simulation, state.renderer);
  if (uiBoundsOverlay.enabled && !state.playing && state.scene) {
    uiBoundsOverlay.render(state.scene, state.selected);
  } else if (uiBoundsOverlay.enabled && state.playing) {
    uiBoundsOverlay.canvas.hidden = true;
  }
}
const visualPreview = new VisualPreview({
  context: () => ({
    ready: state.ready,
    simulation: state.playing ? state.game : null,
    generation: runtimeGeneration.generation,
    busy: state.busy || state.pending || studioControlsBusy(),
    recording: playtest.recorder.active,
    authoringGuard: {
      path: state.path,
      document_revision: state.revision,
      validation_catalog: state.catalog,
    },
  }),
  present: (simulation) => {
    // Validate the actual viewport/scroll report before drawing. The ordinary
    // host update then uses precisely this Rust path, including measured text.
    gameHost.renderUi(state.hostSnapshot.scene, simulation);
    drawSubmitted(simulation);
  },
});
function studioProgress() {
  return {
    ready: state.ready,
    connected: state.connected,
    application_identity: state.applicationIdentity,
    loaded_build_id: loadedBuildId,
    scene_path: state.path,
    scene_revision: state.revision,
    playing: state.playing,
    running: studioRunning(),
    exact_preview: Boolean(state.exactPreview),
    visual_preview: visualPreview.observe(),
    busy: state.busy,
    pending: Boolean(state.pending),
    asset_loading: Boolean(state.assetLoading),
    asset_error: state.assetError,
    submitted_frames: state.submittedFrames,
    session: live() ? sessionStatus(live()) : null,
    devices: gameHost.deviceState(),
    runtime_generation: runtimeGeneration.generation,
    transition_loading: state.transitionLoading,
    preloading: worldPreloader.status(),
    interpolation: presentationClock.status(),
    tick: live()?.current_tick?.() ?? null,
    dropped_seconds: droppedSeconds,
    clock: clockAccounting.report(accumulator / 1000),
    first_submitted_at_ms: state.firstSubmittedAt,
    last_submitted_at_ms: state.lastSubmittedAt,
    browser_time_origin_ms: performance.timeOrigin,
    observed_at_ms: performance.now(),
    build: state.build
      ? {
          build_id: state.build.build_id,
          source_hash: state.build.source_hash,
          identities: state.build.identities ? { ...state.build.identities } : null,
          status: state.build.status,
        }
      : null,
  };
}
function studioProfile(options) {
  const runtime = live()?.runtime_profile_json ? JSON.parse(live().runtime_profile_json()) : null;
  const applicationIdentity = runtime?.identity?.application_identity ?? state.applicationIdentity;
  // The compiled application identifies simulation compatibility. The stamp
  // identifies this Studio script; polling describes the selected publication.
  // Neither supplies a measured hash of the loaded Wasm bytes.
  return {
    ...profiler.report(options),
    clock: clockAccounting.report(accumulator / 1000),
    identity: {
      build_id: loadedBuildId,
      source_hash: null,
      simulation_identity: applicationIdentity,
      attribution:
        'Packaged Studio identity and compiled simulation identity; loaded Wasm bytes are not verified',
      runtime_generation: runtimeGeneration.generation,
      scene_path: state.path,
      session: live() ? sessionStatus(live()) : null,
    },
    selected_publication: state.build
      ? {
          build_id: state.build.build_id,
          source_hash: state.build.source_hash,
          identities: state.build.identities ? { ...state.build.identities } : null,
          status: state.build.status,
        }
      : null,
    runtime,
    renderer: state.renderer ? JSON.parse(state.renderer.capabilities_json()) : null,
    devices: gameHost.deviceState(),
  };
}
async function beginRendererRecovery(retained = [], token = { isCurrent: () => true }) {
  recoveringRenderer = true;
  state.rendererRecovering = true;
  gameHost.enabled = false;
  gameHost.clearInput();
  const owner = live();
  const previousRenderer = state.renderer;
  const camera = previousRenderer.camera_json();
  await worldPreloader.stager?.detach?.(previousRenderer);
  return rendererRecovery
    .recover({
      create: () => ArenaRenderer.create(canvas, query.get('backend') || 'auto'),
      admit: async (candidate, recovery) => {
        candidate.resize(Math.max(1, canvas.width), Math.max(1, canvas.height));
        for (const simulation of [...new Set([state.editor, state.game, ...retained])].filter(
          Boolean,
        )) {
          await loadRenderAssets(candidate, simulation, runtimeAssetUrl, {
            ...token,
            signal: recovery.signal,
          });
        }
        if (!token.isCurrent() || live() !== owner)
          throw new DOMException('Superseded GPU recovery', 'AbortError');
        candidate.set_camera(camera);
        candidate.set_grid(state.playing ? false : state.grid);
        candidate.set_gizmos(!state.playing && state.tool === 'move');
        candidate.select(state.selected || '');
        candidate.draw(live());
      },
      publish: (candidate) => {
        if (!token.isCurrent() || live() !== owner)
          throw new DOMException('Superseded GPU recovery', 'AbortError');
        state.renderer = candidate;
        previousRenderer.free();
      },
    })
    .then(() => {
      recoveringRenderer = false;
      resetClock('gpu-recovery', true);
      if (!retained.length) worldPreloader.refresh(owner);
      updateTransport();
      return state.renderer;
    })
    .catch((error) => {
      if (token.isCurrent()) {
        rendererRecoveryFailed = true;
        state.running = false;
      }
      throw error;
    })
    .finally(() => {
      recoveringRenderer = false;
      state.rendererRecovering = false;
      updateTransport();
    });
}

function animate(now) {
  if (
    state.renderer &&
    (rendererRecoveryFailed || recoveringRenderer || rendererRecovery.lost(state.renderer))
  ) {
    if (
      !rendererRecoveryFailed &&
      !recoveringRenderer &&
      !state.transitionLoading &&
      !state.runtimeLoading &&
      !state.assetLoading
    ) {
      beginRendererRecovery().catch((error) => {
        rendererRecoveryFailed = true;
        state.running = false;
        fail(error);
        updateTransport();
      });
    }
    lastTime = now;
    requestAnimationFrame(animate);
    return;
  }
  const started = performance.now();
  const interval = Math.max(0, now - lastTime);
  const frame = {
    interval_ms: interval,
    simulation_ms: 0,
    host_query_ms: 0,
    host_update_ms: 0,
    camera_ms: 0,
    render_submit_ms: 0,
    total_cpu_ms: 0,
    steps: 0,
    submissions: 0,
    dropped_seconds: 0,
  };
  lastTime = now;
  let admitted = false;
  try {
    if (state.renderer && live()) {
      resize();
      const elapsed = Math.min(interval, 100);
      if (
        !state.assetError &&
        !state.assetLoading &&
        !state.transitionLoading &&
        !state.runtimeLoading
      ) {
        const missing =
          JSON.parse(state.renderer.missing_assets(live())).length +
          JSON.parse(state.renderer.missing_textures(live())).length +
          JSON.parse(state.renderer.missing_material_programs?.(live()) || '[]').length +
          Number(state.renderer.render_pipeline_ready?.(live()) === false) +
          Number(live().needs_chunk_pages?.() || false);
        if (!missing) {
          const owner = live(),
            renderer = state.renderer;
          updateMeshStreaming(renderer, owner, runtimeAssetUrl, {
            isCurrent: () =>
              live() === owner &&
              state.renderer === renderer &&
              !state.assetLoading &&
              !state.transitionLoading &&
              !state.runtimeLoading,
            simulations: () => [state.editor, state.game],
          });
        }
        if (missing) {
          const owner = live(),
            token = runtimeGeneration.begin(owner);
          state.assetLoading = loadRenderAssets(state.renderer, owner, runtimeAssetUrl, {
            ...token,
            onImport: importedAsset,
          })
            .catch((error) => {
              if (!token.isCurrent() || live() !== owner) return;
              if (rendererRecovery.lost(state.renderer)) {
                beginRendererRecovery([], token).catch(fail);
                return;
              }
              state.assetError = true;
              state.running = false;
              fail(error);
              updateTransport();
            })
            .finally(() => {
              if (!token.isCurrent() || live() !== owner) return;
              state.assetLoading = null;
              resetClock('assets');
            });
        }
      }
      if (
        !state.assetLoading &&
        !state.assetError &&
        !state.transitionLoading &&
        !state.runtimeLoading
      ) {
        if (!state.exactPreview) pollStudioPauseGamepad();
        if (
          !state.exactPreview &&
          (studioRunning() || state.game?.needs_paused_steps?.()) &&
          state.playing &&
          !document.hidden
        ) {
          const simulationStarted = performance.now();
          state.game.set_profiling?.(profiler.enabled);
          frame.dropped_seconds += Math.max(0, interval - elapsed) / 1000;
          clockAccounting.admit(interval / 1000, elapsed / 1000);
          admitted = true;
          accumulator += Math.max(0, elapsed);
          let steps = 0;
          while (accumulator >= 1000 / 60 && steps < 5) {
            if (state.game.needs_chunk_pages?.()) {
              resetClock('assets');
              break;
            }
            try {
              const pausedSample = !studioRunning();
              observeFixedTick(
                state.game,
                () =>
                  playtest.recorder.step(
                    state.game,
                    pausedSample ? { actions: {}, messages: [] } : actionFrame(),
                  ),
                () => {
                  frame.steps++;
                  clockAccounting.consume(pausedSample);
                  accumulator -= 1000 / 60;
                },
                pausedSample,
              );
            } catch (error) {
              const failed = sessionStatus(state.game);
              if (!recoverableTransition(failed)) throw error;
              state.game.cancel_transition(failed.epoch);
              state.running = false;
              resetClock('transition');
              fail(error);
              updateTransport();
              break;
            }
            steps++;
            if (studioControls()?.paused && !state.game.needs_paused_steps?.()) {
              resetClock('pause', true);
              updateTransport();
              break;
            }
            if (sessionStatus(state.game).phase !== 'active') {
              resetClock('transition');
              break;
            }
          }
          if (steps === 5 && accumulator >= 1000 / 60) {
            frame.dropped_seconds += accumulator / 1000;
            resetClock('overload');
          }
          frame.simulation_ms = performance.now() - simulationStarted;
          if (sessionStatus(state.game).phase !== 'active')
            prepareStudioTransition().catch((error) => {
              state.running = false;
              fail(error);
              updateTransport();
            });
        }
        // Gameplay can introduce another asset on this tick; preload before its first draw.
        if (
          !JSON.parse(state.renderer.missing_assets(live())).length &&
          !JSON.parse(state.renderer.missing_textures(live())).length &&
          !JSON.parse(state.renderer.missing_material_programs?.(live()) || '[]').length &&
          state.renderer.render_pipeline_ready?.(live()) !== false
        ) {
          const alpha = presentationClock.sample(
            live(),
            accumulator / 1000,
            state.playing &&
              studioRunning() &&
              !document.hidden &&
              sessionStatus(live()).phase === 'active',
          );
          const cameraStarted = performance.now();
          if (state.playing) {
            if (state.renderer.set_scene_camera_interpolated)
              state.renderer.set_scene_camera_interpolated(live(), alpha);
            else state.renderer.set_scene_camera(live());
          }
          frame.camera_ms = performance.now() - cameraStarted;
          state.presentationAlpha = alpha;
          if (state.playing && state.hostSnapshot)
            gameHost.renderUi(state.hostSnapshot.scene, live(), alpha);
          const renderStarted = performance.now();
          drawSubmitted(live(), alpha);
          frame.render_submit_ms = performance.now() - renderStarted;
          frame.submissions++;
        }
      }
      state.frames++;
      if (now - state.lastUi > 120) {
        syncState(frame);
        $('frame-stat').textContent =
          `${state.snapshot?.entities.length || 0} ENTITIES · ${state.frames} FRAMES`;
        if ($('debug-panel')?.classList.contains('active')) {
          debugController?.refreshProfiler?.();
        }
        state.lastUi = now;
      }
    }
  } catch (error) {
    if (!rendererRecovery.lost(state.renderer)) {
      state.running = false;
      state.assetError = true;
      fail(error);
      updateTransport();
    }
  } finally {
    frame.total_cpu_ms = performance.now() - started;
    if (!admitted) {
      clockAccounting.exclude(interval / 1000);
    }
    droppedSeconds += frame.dropped_seconds;
    profiler.record(frame);
  }
  requestAnimationFrame(animate);
}
if (!playMode)
  window.engineStudio = {
    ready,
    simulateDeviceLoss: () => state.renderer.simulate_device_loss(),
    rendererRecovery: () => ({
      attempts: rendererRecovery.attempts,
      recovering: recoveringRenderer,
      failed: rendererRecoveryFailed,
      status: JSON.parse(state.renderer.render_status_json()),
    }),
    previewDebugFrame,
    visualPreviewContract: () => structuredClone(visualPreviewContract),
    visualPreview: () => visualPreview.observe(),
    previewVisuals: (request) => visualPreview.replace(request),
    progress: studioProgress,
    uiState: () => gameHost.uiState(),
    navigationOverlay: () => navigationOverlay.observation(),
    uiOverlay: () => uiBoundsOverlay.observation(),
    effects: () => effectsPanel.observation(),
    script: () => scriptPanel.observation(),
    perfAudit: () => perfAudit.observation(),
    entitySearch: () => entitySearch.observation(),
    sprites: () => spritesPanel.observation(),
    tiles: () => tilesPanel.observation(),
    audio: () => ({ ...audioPanel.observation(), device: audioPreview.observation() }),
    profile: studioProfile,
    setProfiling: (enabled) => {
      profiler.setEnabled(enabled);
      live()?.set_profiling?.(profiler.enabled);
      return profiler.enabled;
    },
    resetProfile: () => {
      profiler.reset();
      live()?.reset_profile?.();
    },
    renderPresentation: (alpha) => JSON.parse(live().render_presentation_json(alpha)),
    capabilities: () => ({
      project: state.project?.capabilities,
      renderer: state.renderer ? JSON.parse(state.renderer.capabilities_json()) : null,
    }),
    snapshot: () => JSON.parse(live().snapshot_json()),
    state: () => JSON.parse(live().state_json()),
    session: () => sessionStatus(live()),
    transition: async (edge, epoch) => {
      if (state.runtimeLoading || state.runtimeStepping || state.transitionLoading)
        throw new Error('Another runtime control operation is in progress');
      if (!state.playing) throw new Error('Start a world session before transitioning');
      state.running = false;
      state.game.prepare_transition(edge, epoch);
      await prepareStudioTransition();
      return JSON.parse(state.game.state_json());
    },
    cancelTransition: () => {
      if (state.runtimeLoading || state.runtimeStepping)
        throw new Error('Another runtime control operation is in progress');
      const status = sessionStatus(state.game);
      runtimeGeneration.invalidate();
      state.game.cancel_transition(status.epoch);
      state.transitionLoading = false;
      state.transitionPromise = null;
      pruneStudioAssets();
      updateTransport();
      return sessionStatus(state.game);
    },
    actionTape: (frames) => {
      state.running = false;
      return stepWorldTape(frames);
    },
    catalog: () => JSON.parse(live().catalog_json()),
    actionStep: (ticks, actions = {}) => {
      if (!Number.isInteger(ticks) || ticks < 0 || ticks > 3600)
        throw new Error('A browser step requires 0..3600 ticks');
      state.running = false;
      if (live().is_world?.()) return stepWorld(ticks, actions);
      live().action_step(ticks, JSON.stringify({ actions }));
      syncState();
      updateTransport();
      return JSON.parse(live().state_json());
    },
    scene: () => clone(state.scene),
    apply: commit,
    select,
    loadScene: loadProjectScene,
    play: startGame,
    stop: stopGame,
    pause: () => setStudioPaused(true),
    step: (ticks, input = {}) => {
      state.running = false;
      live().step(ticks, JSON.stringify(input));
      syncState();
      updateTransport();
      return state.snapshot;
    },
    checkpoint: () => live().checkpoint_json(),
    restore: (json) => {
      if (state.playing) return loadGameJson(json, true);
      live().restore_checkpoint(json);
      gameHost.reset();
      syncState();
      return state.snapshot;
    },
    save: saveGame,
    load: loadGame,
    listSaves: () => state.saves.list(),
    saveJson: (label) => profiler.span('save.serialize', () => live().save_game(label || 'agent')),
    loadSaveJson: loadGameJson,
    hostState: () => JSON.parse(live().host_state_json()),
    mapInput: (sample) => JSON.parse(live().map_input(JSON.stringify(sample))),
    inputActions: (actions) => {
      for (const [key, value] of Object.entries(actions)) gameHost.pulse(key, value);
    },
    refreshPrefabs,
    instantiatePrefab,
    runScenario,
  };
$('component-json-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  try {
    ensureEditable();
    const dialog = $('component-json-dialog'),
      entity_id = dialog.dataset.entity,
      component = dialog.dataset.type,
      value = JSON.parse($('component-json-data').value);
    const operations = [];
    if (dialog.dataset.add !== 'true')
      operations.push({
        op: 'component.remove',
        entity_id,
        component,
        expected: clone(state.scene.entities[entity_id].components[component]),
      });
    operations.push({ op: 'component.add', entity_id, component, value });
    await commit(operations, `Set ${component}`);
    dialog.close();
  } catch (error) {
    fail(error);
  }
});
// Save slots and prefab operations reuse the validated runtime/project contracts.
async function saveGame(slot = 'quick') {
  gameHost.clearInput();
  if (!state.playing) throw new Error('Start the game before saving.');
  const json = profiler.span('save.serialize', () => state.game.save_game(slot));
  const result = await profiler.spanAsync('save.storage', () => state.saves.write(slot, json));
  record('save', `${slot} · tick ${result.tick}`);
  notify(`Saved ${slot} at tick ${result.tick}`);
  return result;
}
async function loadGame(slot = 'quick') {
  if (!state.playing) throw new Error('Start the game before loading a save.');
  return loadGameJson(await profiler.spanAsync('load.storage', () => state.saves.read(slot)));
}
async function loadGameJson(json, checkpoint = false, preparationHash = null) {
  if (!state.playing) throw new Error('Start the game before loading a save.');
  if (state.runtimeLoading || state.runtimeStepping)
    throw new Error('Another runtime operation is in progress.');
  const owner = state.game;
  invalidateRuntimeWork();
  const token = runtimeGeneration.begin(owner);
  const wasRunning = state.running;
  let candidate;
  state.runtimeLoading = true;
  state.running = false;
  gameHost.enabled = false;
  try {
    if (checkpoint) {
      candidate = profiler.span(
        'load.candidate_construct',
        () => new WasmSimulation(owner.scene_json(), 1),
      );
      profiler.span('load.restore', () => candidate.restore_checkpoint(json));
    } else if (preparationHash !== null) {
      candidate = profiler.span('load.progress_candidate', () =>
        owner.progress_candidate(json, preparationHash),
      );
    } else {
      candidate = profiler.span('load.saved_candidate', () => owner.saved_candidate(json));
    }
    candidate.set_profiling?.(profiler.enabled);
    retainRenderAssets(state.renderer, [state.editor, owner, candidate]);
    await profiler.spanAsync('load.assets', () =>
      loadRenderAssets(state.renderer, candidate, runtimeAssetUrl, {
        ...token,
        onImport: importedAsset,
      }),
    );
    if (!token.isCurrent() || state.game !== owner)
      throw new DOMException('Superseded save load', 'AbortError');
    const accepted = candidate;
    candidate = null;
    installGame(accepted, false);
    record('load', `Restored tick ${state.snapshot.tick}`);
    notify('Game restored and paused. Resume to continue.');
    return JSON.parse(state.game.state_json());
  } catch (error) {
    candidate?.free();
    if (token.isCurrent() && state.game === owner && !error.runtimeCommitted) {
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

async function renderSaves() {
  const container = $('save-list');
  container.replaceChildren();
  for (const save of await state.saves.list()) {
    const row = node('div', 'save-row'),
      load = node('button', '', 'Load'),
      remove = node('button', '', 'Delete');
    row.append(
      node(
        'span',
        '',
        `${save.slot} · tick ${save.tick} · ${new Date(save.updated_at).toLocaleString()}`,
      ),
      load,
      remove,
    );
    load.addEventListener('click', () =>
      loadGame(save.slot)
        .then(() => $('save-game-dialog').close())
        .catch(fail),
    );
    remove.addEventListener('click', () =>
      state.saves.remove(save.slot).then(renderSaves).catch(fail),
    );
    container.append(row);
  }
  if (!container.children.length)
    container.append(
      node('p', 'muted', 'No saves for this game yet. Saves are stored in this browser.'),
    );
}
async function showSaves() {
  if (!state.playing) throw new Error('Start the game first.');
  await renderSaves();
  progressPanel.update();
  $('save-game-dialog').showModal();
}
$('save-game-button').addEventListener('click', () => showSaves().catch(fail));
$('load-game-button').addEventListener('click', () => showSaves().catch(fail));
$('save-game-form').addEventListener('submit', (event) => {
  event.preventDefault();
  saveGame($('save-slot').value).then(renderSaves).catch(fail);
});
$('download-save').addEventListener('click', () => {
  try {
    download('game.save.json', state.game.save_game('download'), 'application/json');
  } catch (error) {
    fail(error);
  }
});
$('import-save').addEventListener('click', () => $('save-file').click());
$('save-file').addEventListener('change', async () => {
  try {
    const file = $('save-file').files[0];
    if (!file) return;
    if (file.size > 8 * 1024 * 1024) throw new Error('Save exceeds 8 MiB');
    await loadGameJson(await file.text());
    $('save-game-dialog').close();
  } catch (error) {
    fail(error);
  } finally {
    $('save-file').value = '';
  }
});
async function toggleGameSound() {
  gameHost.audioEnabled = !gameHost.audioEnabled;
  try {
    if (gameHost.audioEnabled) await gameHost.unlockAudio();
    else gameHost.stopVoices();
  } catch (error) {
    gameHost.audioEnabled = false;
    gameHost.stopVoices();
    fail(error);
  } finally {
    $('sound-button').textContent = gameHost.audioEnabled ? 'Mute sound' : 'Enable sound';
    $('sound-button').setAttribute('aria-pressed', String(gameHost.audioEnabled));
  }
}
$('sound-button').addEventListener('click', toggleGameSound);
async function refreshPrefabs() {
  if (!state.connected) return;
  const result = await api('/api/prefabs');
  state.prefabs = result.prefabs || result;
  const list = $('prefab-list');
  list.replaceChildren();
  for (const prefab of state.prefabs) {
    if (prefab.error) {
      record('prefab', `${prefab.path}: ${JSON.stringify(prefab.error)}`);
      continue;
    }
    const button = node('button', 'asset-card prefab-card');
    button.append(
      node('span', 'asset-icon', '◇'),
      node('span', 'asset-name', prefab.label || prefab.path),
      node('small', '', prefab.path),
    );
    button.title = 'Place a linked prefab instance';
    button.disabled = state.playing;
    button.addEventListener('click', () => instantiatePrefab(prefab).catch(fail));
    list.append(button);
  }
  if (!state.prefabs.length)
    list.append(
      node(
        'p',
        'empty-note',
        'Select an entity and create a prefab. Instances can follow later source changes through a guarded update.',
      ),
    );
}
async function prefabOperation(operation, payload, label, sceneEdit) {
  ensureEditable();
  busy(true, label + '…');
  try {
    const before = clone(state.scene);
    rememberPending({
      kind: sceneEdit ? 'edit' : 'source',
      endpoint: `/api/prefabs/${operation}`,
      payload: { ...payload, request_id: crypto.randomUUID() },
      before,
      label,
    });
    await reconcilePending();
    await refreshPrefabs();
    return state.scene;
  } finally {
    busy(false);
    savedStatus();
  }
}
async function instantiatePrefab(prefab) {
  const id = crypto.randomUUID();
  await prefabOperation(
    'instantiate',
    {
      scene: state.path,
      expected_revision: state.revision,
      source: prefab.path,
      instance: {
        id,
        template_id: prefab.id || prefab.template_id,
        parent: null,
        transform: transform([0, 0, 0]),
        source: prefab.path,
        overrides: [],
      },
    },
    'Instantiate prefab',
    true,
  );
  select(id);
}
$('capture-prefab').addEventListener('click', () => {
  try {
    ensureEditable();
    if (!state.connected || !state.selected)
      throw new Error('Select an entity in a connected project first.');
    $('prefab-label').value = state.scene.entities[state.selected].label;
    $('prefab-dialog').showModal();
  } catch (error) {
    fail(error);
  }
});
$('prefab-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  try {
    await prefabOperation(
      'capture',
      {
        path: $('prefab-path').value,
        expected_revision: null,
        expected_scene_revision: state.revision,
        scene: state.path,
        entity_ids: [state.selected],
        template_id: crypto.randomUUID(),
        label: $('prefab-label').value,
      },
      'Create prefab',
      false,
    );
    $('prefab-dialog').close();
  } catch (error) {
    fail(error);
  }
});
$('rebase-prefab').addEventListener('click', async () => {
  try {
    let id = state.selected;
    while (id && !state.scene.entities[id]?.components['engine.prefab_instance@1'])
      id = state.scene.entities[id]?.parent;
    const link = state.scene.entities[id]?.components['engine.prefab_instance@1'];
    if (!link?.source) throw new Error('Select a linked prefab instance or one of its children.');
    await prefabOperation(
      'rebase',
      {
        scene: state.path,
        expected_revision: state.revision,
        instance_id: id,
        source: link.source,
      },
      'Update prefab instance',
      true,
    );
  } catch (error) {
    fail(error);
  }
});
$('refresh-prefabs').addEventListener('click', () => refreshPrefabs().catch(fail));
// Build publication is atomic; reload only when pending edits are safe.
function reloadReadyBuild() {
  if (state.pending || state.busy)
    throw new Error('Finish the current project transaction before loading the rebuilt game.');
  if (state.sourceDirty)
    throw new Error('Save or discard changes in Scene JSON before reloading the game.');
  const url = new URL(location.href);
  url.searchParams.set('scene', state.path);
  if (state.build?.build_id) url.searchParams.set('build', state.build.build_id);
  location.replace(url);
}
$('reload-build').addEventListener('click', () => {
  try {
    reloadReadyBuild();
  } catch (error) {
    fail(error);
  }
});
$('scene-source').addEventListener('input', () => {
  state.sourceDirty = true;
});
function buildNeedsReload(status) {
  if (status.status !== 'ready') return false;
  if (loadedBuildId) return status.build_id !== loadedBuildId;
  // Unpackaged SDK previews have no publication stamp. Only a changed compiled
  // simulation can establish their staleness; never adopt a polled bundle ID.
  const current = state.applicationIdentity;
  const selected = status.identities?.simulation ?? status.source_hash;
  return Boolean(current && selected && selected !== current);
}
function sceneRefreshAllowed() {
  return (
    !state.pending &&
    !state.busy &&
    !state.sourceDirty &&
    !state.runtimeLoading &&
    !state.rendererRecovering &&
    !editing({ target: document.activeElement })
  );
}
async function reconcileExternalScene() {
  const { path, revision, editor } = state;
  const isCurrent = () =>
    state.path === path &&
    state.revision === revision &&
    state.editor === editor &&
    sceneRefreshAllowed();
  const loaded = await api(scenePath(path));
  if (!isCurrent()) return false;
  if (loaded.document_revision !== revision) {
    if (state.playing) {
      // Remember the observed revision without replacing a live game. On Stop,
      // read the file again: a later edit or undo may already have superseded it.
      state.externalScene = { path, revision: loaded.document_revision };
      return true;
    }
    const accepted = await activateScene(
      loaded.scene,
      loaded.document_revision,
      false,
      () => !state.playing && isCurrent(),
    );
    if (!accepted) return false;
    state.catalog = loaded.validation_catalog;
    record('scene reloaded', 'Loaded external source changes');
  }
  state.externalScene = null;
  return true;
}
async function pollBuild() {
  if (!state.connected || !state.project?.manifest) return;
  try {
    const status = await api('/api/reload');
    state.build = status;
    const el = $('build-status');
    el.dataset.status = status.status;
    el.textContent =
      status.status === 'failed'
        ? 'Build failed · the last successful game is still running'
        : status.status === 'ready'
          ? `Build ready · ${status.build_id.slice(0, 12)}`
          : status.status === 'stale'
            ? 'Source changed · waiting for a successful build'
            : `Build ${status.status}`;
    $('build-diagnostics').textContent =
      (status.diagnostics || [])
        .filter((d) => d.level === 'error' || d.level === 'warning')
        .map((d) => d.rendered || `${d.level}: ${d.message}`)
        .join('\n') || (status.error ? pretty(status.error) : '');
    const buildChanged = buildNeedsReload(status);
    if (buildChanged && sceneRefreshAllowed()) {
      $('reload-build').hidden = false;
      reloadReadyBuild();
      return;
    }
    if (
      state.externalScene &&
      (state.externalScene.path !== state.path || state.externalScene.revision === state.revision)
    )
      state.externalScene = null;
    if (!state.reload) state.reload = status.content_revision;
    const contentChanged = status.content_revision !== state.reload;
    if (
      status.status === 'ready' &&
      sceneRefreshAllowed() &&
      (contentChanged || (state.externalScene && !state.playing))
    ) {
      if ((await reconcileExternalScene()) && contentChanged) {
        await refreshProject();
        await refreshPrefabs();
        state.reload = status.content_revision;
      }
    }
    $('reload-build').hidden = !buildChanged && !state.externalScene;
    if (status.status === 'ready' && !buildChanged && state.externalScene) {
      el.textContent = state.playing
        ? 'Scene changed · stop to load the saved scene'
        : 'Scene changed · waiting for local edits to finish';
    }
  } catch (error) {
    record('build service', error.message);
  } finally {
    setTimeout(pollBuild, 2000);
  }
}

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
    lastTime = performance.now();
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
