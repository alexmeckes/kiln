// Exercise public asset admission order without pretending a mock proves GPU behavior.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { loadRenderAssets, retainRenderAssets } from '../../web/player-runtime.js';

const content = (text) => {
  const bytes = new TextEncoder().encode(text);
  return { bytes, id: createHash('sha256').update(bytes).digest('hex') };
};
function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((complete, fail) => {
    resolve = complete;
    reject = fail;
  });
  return { promise, resolve, reject };
}
const program = content('material program fixture');
const texture = content('material texture fixture');
const previousFetch = globalThis.fetch;
const events = [];
let admitted = false;
let textureLoaded = false;
let current = true;
const pipelineStarted = deferred();
const pipelineAdmission = deferred();
const renderer = {
  missing_assets: () => '[]',
  missing_material_programs: () => JSON.stringify(admitted ? [] : [program.id]),
  missing_textures: () => JSON.stringify(admitted && !textureLoaded ? [texture.id] : []),
  async import_material_program(id, bytes) {
    assert.equal(id, program.id);
    assert.deepEqual(bytes, program.bytes);
    events.push('compile');
    await Promise.resolve();
    admitted = true;
    return JSON.stringify({ texture_ids: [texture.id] });
  },
  import_texture(id, bytes) {
    assert.equal(id, texture.id);
    assert.deepEqual(bytes, texture.bytes);
    textureLoaded = true;
    events.push('texture');
    return '{}';
  },
  async prepare_scene_render_pipeline() {
    assert(admitted && textureLoaded, 'Pipeline preparation follows all material dependencies');
    events.push('pipeline');
    pipelineStarted.resolve();
    await pipelineAdmission.promise;
    events.push('pipeline_admitted');
  },
  render_asset_ids() {
    return JSON.stringify({ meshes: [], programs: [program.id], textures: [texture.id] });
  },
  retain_render_assets(source) {
    this.retained = JSON.parse(source);
  },
};
try {
  globalThis.fetch = async (url) => {
    const asset = url.endsWith(program.id) ? program : texture;
    return new Response(asset.bytes);
  };
  let loadCompleted = false;
  const loading = loadRenderAssets(renderer, {}, undefined, {
    isCurrent: () => current,
    onImport: ({ kind }) => events.push(kind),
  }).then(() => {
    loadCompleted = true;
  });
  await pipelineStarted.promise;
  // Let an incorrectly early load completion run its registered callback.
  await Promise.resolve();
  assert.deepEqual(events, ['compile', 'material_program', 'texture', 'texture', 'pipeline']);
  assert.equal(loadCompleted, false, 'A pending pipeline cannot complete scene admission');
  pipelineAdmission.resolve();
  await loading;
  assert.equal(loadCompleted, true);
  assert.equal(events.at(-1), 'pipeline_admitted');
  assert.equal(textureLoaded, true, 'Texture discovery follows completed program admission');
  retainRenderAssets(renderer, [{}, {}]);
  assert.deepEqual(renderer.retained, {
    meshes: [],
    textures: [texture.id],
    programs: [program.id],
    instance_tables: [],
  });

  admitted = false;
  textureLoaded = false;
  events.length = 0;
  renderer.import_material_program = async () => {
    throw new Error('shader compilation failed');
  };
  await assert.rejects(loadRenderAssets(renderer, {}), /shader compilation failed/);
  assert.equal(textureLoaded, false);
  assert.deepEqual(events, []);

  const compilationStarted = deferred();
  const compilationAdmission = deferred();
  renderer.import_material_program = async () => {
    compilationStarted.resolve();
    await compilationAdmission.promise;
    return JSON.stringify({ texture_ids: [texture.id] });
  };
  const canceledCompilation = loadRenderAssets(renderer, {}, undefined, {
    isCurrent: () => current,
    onImport: () => assert.fail('A superseded admission cannot publish host metadata'),
  });
  await compilationStarted.promise;
  current = false;
  compilationAdmission.resolve();
  await assert.rejects(canceledCompilation, { name: 'AbortError' });
  assert.equal(textureLoaded, false, 'A canceled shader future cannot begin dependency loading');
  assert.deepEqual(events, [], 'A canceled shader future cannot reach pipeline preparation');

  current = true;
  admitted = true;
  textureLoaded = true;
  const canceledPipelineStarted = deferred();
  const canceledPipelineAdmission = deferred();
  renderer.prepare_scene_render_pipeline = async () => {
    canceledPipelineStarted.resolve();
    await canceledPipelineAdmission.promise;
  };
  const canceledPipeline = loadRenderAssets(renderer, {}, undefined, {
    isCurrent: () => current,
  });
  await canceledPipelineStarted.promise;
  current = false;
  canceledPipelineAdmission.resolve();
  await assert.rejects(canceledPipeline, { name: 'AbortError' });
} finally {
  globalThis.fetch = previousFetch;
}

// Exercise the actual Studio failure path. A superseded shader candidate must
// not release resources belonging to the newer candidate still being admitted.
const studioTransactions = readFileSync(
  new URL('../../web/app/transactions.js', import.meta.url),
  'utf8',
);
const studioInspector = readFileSync(
  new URL('../../web/app/inspector.js', import.meta.url),
  'utf8',
);
const start = studioTransactions.indexOf('async function activateScene(');
const end = studioTransactions.indexOf('async function applySpriteShaderPreset(', start);
assert(start >= 0 && end > start);
for (const currentCandidate of [false, true]) {
  let freed = 0;
  let pruned = 0;
  const context = vm.createContext({
    DOMException,
    audioPanel: { invalidate() {} },
    runtimeGeneration: { begin: () => ({ isCurrent: () => currentCandidate }) },
    state: { editor: {}, renderer: {} },
    WasmSimulation: { editor: () => ({ free: () => freed++ }) },
    loadAssets: async () => {
      throw new Error('candidate compilation rejected');
    },
    pruneStudioAssets: () => pruned++,
  });
  vm.runInContext(studioTransactions.slice(start, end), context);
  await assert.rejects(context.activateScene({ entities: {} }), /compilation rejected/);
  assert.equal(freed, 1);
  assert.equal(
    pruned,
    Number(currentCandidate),
    'Only the current owner may prune pending resources',
  );
}

// Material asset cards must use the guarded Project preparation operation.
// Keep the real routing and publication functions; only their service/UI edges
// are supplied by the harness, so stale-context checks execute unchanged.
const assetStart = studioInspector.indexOf('async function useAsset(');
const assetEnd = studioInspector.indexOf('function transform(', assetStart);
assert(assetStart >= 0 && assetEnd > assetStart);
function materialAuthoringHarness() {
  const entityId = 'ca110000-0000-4000-8000-000000000001';
  const state = {
    connected: true,
    busy: false,
    selected: entityId,
    path: 'scenes/main.scene.json',
    revision: 'original-document-revision',
    catalog: 'original-validation-catalog',
    project: { project_id: 'original-project' },
    scene: { id: 'original-scene', entities: { [entityId]: { components: {} } } },
  };
  const expectedRequest = {
    action: 'prepare',
    scene: state.path,
    entity_id: entityId,
    source: { kind: 'asset', asset_id: program.id },
    parameters: {},
    document_revision: state.revision,
    validation_catalog: state.catalog,
  };
  const prepared = {
    document_revision: state.revision,
    validation_catalog: state.catalog,
    operations: [
      {
        op: 'component.add',
        entity_id: entityId,
        component: 'engine.surface@1',
        value: { program: program.id, parameters: {} },
      },
    ],
  };
  const started = deferred();
  const response = deferred();
  const requests = [];
  const commits = [];
  const busyCalls = [];
  const context = vm.createContext({
    state,
    ensureEditable() {
      assert.equal(state.busy, false);
    },
    busy(value) {
      state.busy = value;
      busyCalls.push(value);
    },
    async api(path, request) {
      assert.equal(state.busy, true);
      assert.equal(path, '/api/material');
      // Normalize the VM realm's object prototypes without changing wire data.
      const observedRequest = JSON.parse(JSON.stringify(request));
      assert.deepEqual(observedRequest, expectedRequest);
      requests.push(observedRequest);
      started.resolve();
      return response.promise;
    },
    async commit(operations, label) {
      assert.equal(state.busy, false);
      commits.push({ operations, label });
    },
  });
  vm.runInContext(studioInspector.slice(assetStart, assetEnd), context);
  return { state, context, prepared, started, response, requests, commits, busyCalls };
}
const materialAuthoring = materialAuthoringHarness();
const applyingMaterial = materialAuthoring.context.useAsset(program.id, 'material_program');
await materialAuthoring.started.promise;
assert.equal(materialAuthoring.state.busy, true);
assert.equal(materialAuthoring.commits.length, 0, 'Preparation must finish before publication');
materialAuthoring.response.resolve(materialAuthoring.prepared);
await applyingMaterial;
assert.equal(materialAuthoring.requests.length, 1);
assert.equal(materialAuthoring.commits.length, 1);
assert.equal(
  materialAuthoring.commits[0].operations,
  materialAuthoring.prepared.operations,
  'Publish the exact prepared operations without rebuilding an audio or material component',
);
assert.equal(materialAuthoring.commits[0].label, 'Apply material program');
assert.deepEqual(materialAuthoring.busyCalls, [true, false]);

const changedObservations = [
  ['revision', (harness) => (harness.state.revision = 'new-document-revision')],
  ['catalog', (harness) => (harness.state.catalog = 'new-validation-catalog')],
  ['selection', (harness) => (harness.state.selected = 'another-entity')],
  ['project', (harness) => (harness.state.project.project_id = 'another-project')],
  ['path', (harness) => (harness.state.path = 'scenes/another.scene.json')],
  ['scene', (harness) => (harness.state.scene = { ...harness.state.scene })],
  [
    'response revision',
    (harness) => (harness.prepared.document_revision = 'unexpected-document-revision'),
  ],
  [
    'response catalog',
    (harness) => (harness.prepared.validation_catalog = 'unexpected-validation-catalog'),
  ],
];
for (const [name, change] of changedObservations) {
  const harness = materialAuthoringHarness();
  const applying = harness.context.useAsset(program.id, 'material_program');
  await harness.started.promise;
  change(harness);
  harness.response.resolve(harness.prepared);
  await assert.rejects(applying, /changed/, `A changed ${name} must reject publication`);
  assert.equal(harness.commits.length, 0, `A changed ${name} cannot commit`);
  assert.equal(harness.requests.length, 1, 'Never silently refresh preparation guards');
  assert.deepEqual(harness.busyCalls, [true, false]);
}
const failedPreparation = materialAuthoringHarness();
const failedApply = failedPreparation.context.useAsset(program.id, 'material_program');
await failedPreparation.started.promise;
failedPreparation.response.reject(new Error('material preparation rejected'));
await assert.rejects(failedApply, /material preparation rejected/);
assert.equal(failedPreparation.commits.length, 0);
assert.equal(failedPreparation.state.busy, false);
assert.deepEqual(failedPreparation.busyCalls, [true, false]);

// Execute the actual player operation, including the shared retention helper.
// A save-like operation never installs a scene, so cancellation itself must
// revoke the destination's pending GPU admission through the renderer contract.
const player = readFileSync(new URL('../../web/player.js', import.meta.url), 'utf8');
const operationStart = player.indexOf('async function playerOperation(');
const operationEnd = player.indexOf('async function prepareSimulation(', operationStart);
assert(operationStart >= 0 && operationEnd > operationStart);
const activeProgram = content('retained active material');
const operationEvents = [];
const pendingPrograms = new Set([program.id]);
const activeSimulation = {
  cancel_transition(epoch) {
    assert.equal(epoch, 17);
    operationEvents.push('cancel');
  },
};
const operationRenderer = {
  render_asset_ids(simulation) {
    assert.equal(simulation, activeSimulation);
    return JSON.stringify({ meshes: [], textures: [], programs: [activeProgram.id] });
  },
  retain_render_assets(source) {
    const references = JSON.parse(source);
    assert.deepEqual(references, {
      meshes: [],
      textures: [],
      programs: [activeProgram.id],
      instance_tables: [],
    });
    for (const id of pendingPrograms) {
      if (!references.programs.includes(id)) pendingPrograms.delete(id);
    }
    operationEvents.push('retain');
  },
};
const operationContext = vm.createContext({
  worldPreloader: { cancel() {}, refresh() {} },
  operationBusy: false,
  recoveringRenderer: false,
  loadingAssets: true,
  transitionLoading: true,
  running: true,
  faulted: false,
  simulation: activeSimulation,
  renderer: operationRenderer,
  runtimeGeneration: { invalidate: () => operationEvents.push('invalidate') },
  sessionStatus: () => ({ phase: 'prepared', epoch: 17 }),
  retainRenderAssets,
  resetClock() {},
  host: { enabled: true, clearInput() {}, stopVoices() {} },
  updateControls() {},
  updateHost() {},
});
vm.runInContext(player.slice(operationStart, operationEnd), operationContext);
await operationContext.playerOperation(async () => {
  assert.equal(pendingPrograms.size, 0, 'Cancellation prunes pending programs before saving');
  operationEvents.push('operation');
});
assert.deepEqual(operationEvents, ['invalidate', 'cancel', 'retain', 'operation']);
assert.equal(operationContext.transitionLoading, false);
assert.equal(operationContext.loadingAssets, false);
assert.equal(operationContext.operationBusy, false);
assert.equal(
  operationContext.running,
  true,
  'The save-like operation restores prior running state',
);
console.log(
  'Material program host admission: guarded asset authoring, dependencies, awaited pipelines, retention, failure and cancellation passed',
);
