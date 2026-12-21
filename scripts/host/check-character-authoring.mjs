// Exercise actual Studio character preparation and guarded commit functions.
// Transport, DOM, Wasm validation and persistence are controlled test doubles.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const stateSource = readFileSync(new URL('../../web/app/state.js', import.meta.url), 'utf8');
const txSource = readFileSync(new URL('../../web/app/transactions.js', import.meta.url), 'utf8');
const inspectorSource = readFileSync(
  new URL('../../web/app/inspector.js', import.meta.url),
  'utf8',
);
function between(source, start, end) {
  const first = source.indexOf(start),
    last = source.indexOf(end, first + start.length);
  assert(first >= 0 && last > first, `Missing Studio function boundary: ${start}`);
  return source.slice(first, last);
}
const functions = [
  between(stateSource, 'async function api(', 'function busy('),
  between(stateSource, 'function ensureEditable(', '  function mountErrorListeners('),
  between(txSource, 'function applyLocally(', '  return {'),
  between(inspectorSource, 'function transform(', 'async function createEntity('),
  between(inspectorSource, 'async function spawnMesh(', 'async function importAsset('),
  between(txSource, 'async function refreshProject(', 'function renderScenes('),
].join('\n');
const copy = (value) => JSON.parse(JSON.stringify(value));
const assetId = 'a'.repeat(64);
function deferred() {
  let resolve;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
}
function fixture() {
  const original = {
    id: 'scene-a',
    label: 'Original',
    entities: {
      existing: { label: 'Existing', parent: null, components: {} },
    },
  };
  const state = {
    connected: true,
    projectRefreshGeneration: 0,
    project: { project_id: 'project-a' },
    path: 'scenes/a.scene.json',
    revision: 'revision-a',
    catalog: 'catalog-a',
    scene: copy(original),
    busy: false,
    pending: null,
    playing: false,
    undo: [],
    redo: [],
    loadedAssets: new Set([assetId]),
    assets: new Map([[assetId, { name: 'Character', metadata: { skins: 1 } }]]),
    editor: { load_scene() {} },
  };
  const server = {
    calls: [],
    commits: 0,
    scene: copy(original),
    revision: 'revision-a',
    prepareGate: null,
    inspectGate: null,
    loadGate: null,
    fail: null,
    rejectApply: null,
    loseApplyReply: false,
    receipts: new Map(),
  };
  const storage = new Map(),
    elements = new Map(),
    busyTransitions = [],
    validations = [];
  let identifier = 0,
    frames = 0;
  const response = (ok, payload, status = 200) => ({
    ok,
    status,
    statusText: '',
    json: async () => payload,
  });
  const context = vm.createContext({
    state,
    structuredClone,
    clone: structuredClone,
    pretty: JSON.stringify,
    TRANSFORM: 'engine.transform3d@1',
    crypto: { randomUUID: () => `generated-${++identifier}` },
    sessionStorage: {
      setItem: (key, value) => storage.set(key, value),
      removeItem: (key) => storage.delete(key),
      getItem: (key) => storage.get(key) ?? null,
    },
    $: (id) => {
      if (!elements.has(id)) elements.set(id, {});
      return elements.get(id);
    },
    busy: (value) => {
      state.busy = value;
      busyTransitions.push(value);
    },
    record() {},
    savedStatus() {},
    renderInspector() {},
    renderAssets() {},
    renderScenes() {},
    select: (id) => {
      state.selected = id;
    },
    frameSelection: () => {
      frames++;
    },
    WasmSimulation: {
      editor: (json) => {
        validations.push(JSON.parse(json));
        return { free() {} };
      },
    },
    activateScene: async (scene, revision) => {
      state.scene = copy(scene);
      state.revision = revision;
    },
    loadAssets: async () => {
      if (server.loadGate) await server.loadGate.promise;
      state.loadedAssets.add(assetId);
    },
    fetch: async (path, options) => {
      const payload = options?.body ? JSON.parse(options.body) : null;
      server.calls.push({ path, payload: copy(payload) });
      if (path === '/api/project') {
        const snapshot = copy(server.projectSnapshot);
        if (server.projectGate) await server.projectGate.promise;
        return response(true, { ok: true, result: snapshot });
      }
      if (path === '/api/character') {
        const operation = payload.operation;
        const gate = operation === 'inspect' ? server.inspectGate : server.prepareGate;
        if (gate) await gate.promise;
        if (server.fail === operation)
          return response(
            false,
            {
              ok: false,
              error: { code: 'character_import_failed', message: 'Injected import rejection' },
            },
            400,
          );
        if (server.fail === `${operation}-network`) throw new Error('Network interrupted');
        if (operation === 'inspect')
          return response(true, {
            ok: true,
            result: { summary: { clips: [{ name: 'Walk' }], skins: 1 } },
          });
        assert.equal(operation, 'prepare');
        const root = payload.root_id;
        const entities = {
          [root]: {
            label: 'Character root',
            parent: null,
            components: { 'engine.rig@1': { clips: { Walk: {} } } },
          },
          [`${root}-joint`]: {
            label: 'Joint',
            parent: root,
            components: { 'engine.joint@1': { rig: root, name: 'node_1' } },
          },
          [`${root}-mesh`]: {
            label: 'Skin mesh',
            parent: root,
            components: { 'engine.skin@1': { skin_index: 0, joints: [`${root}-joint`] } },
          },
        };
        return response(true, { ok: true, result: { root_id: root, entities } });
      }
      if (path === '/api/apply') {
        if (server.rejectApply)
          return response(
            false,
            { ok: false, error: { code: server.rejectApply, message: 'Rejected before commit' } },
            400,
          );
        const request = payload.request;
        let receipt = server.receipts.get(request.request_id);
        if (!receipt) {
          assert.equal(payload.path, 'scenes/a.scene.json');
          assert.equal(request.params.documents['scene-a'], 'revision-a');
          assert.equal(request.params.validation_catalog, 'catalog-a');
          const next = copy(server.scene);
          for (const operation of request.params.operations) {
            assert.equal(operation.op, 'entity.create');
            assert.equal(operation.document_id, 'scene-a');
            assert.equal(next.entities[operation.entity_id], undefined);
            next.entities[operation.entity_id] = copy(operation.entity);
          }
          // Commit publication occurs once, after all prepared entities are applied.
          server.scene = next;
          server.commits++;
          server.revision = 'revision-b';
          receipt = { transaction_id: 'transaction-one', after_revision: server.revision };
          server.receipts.set(request.request_id, receipt);
          if (server.loseApplyReply) {
            server.loseApplyReply = false;
            throw new Error('Receipt connection lost');
          }
        }
        return response(true, { ok: true, result: receipt });
      }
      assert(path.startsWith('/api/scene?'), `Unexpected endpoint ${path}`);
      return response(true, {
        ok: true,
        result: {
          scene: copy(server.scene),
          document_revision: server.revision,
          validation_catalog: 'catalog-a',
        },
      });
    },
  });
  vm.runInContext(functions, context);
  return { context, state, server, storage, busyTransitions, validations, frames: () => frames };
}
const checks = [];
async function test(name, body) {
  try {
    await body();
    checks.push({ name, passed: true });
  } catch (error) {
    checks.push({ name, passed: false, error: error.stack });
  }
}
await test('Prepare then create the entire character in one guarded transaction', async () => {
  const f = fixture();
  await f.context.spawnMesh(assetId);
  assert.deepEqual(
    f.server.calls.map((c) => c.path),
    [
      '/api/character',
      '/api/character',
      '/api/apply',
      '/api/scene?path=scenes%2Fa.scene.json&include_runtime=false',
    ],
  );
  const prepare = f.server.calls[1].payload,
    apply = f.server.calls[2].payload;
  assert.equal(prepare.autoplay, 'Walk');
  assert.equal(prepare.asset_id, assetId);
  assert.equal(apply.request.params.operations.length, 3);
  assert.equal(f.server.commits, 1);
  assert.equal(f.state.undo.length, 1);
  assert.equal(f.state.selected, prepare.root_id);
  assert.equal(f.frames(), 1);
  assert.equal(Object.keys(f.state.scene.entities).length, 4);
  assert.equal(f.state.pending, null);
  assert.equal(f.storage.size, 0);
  assert.deepEqual(f.busyTransitions, [true, false, true, false]);
  assert.equal(f.validations.length, 1);
});
await test('Asset refresh preserves skinned imports and removes only observed missing rows', async () => {
  const f = fixture();
  const removed = 'b'.repeat(64),
    imported = 'c'.repeat(64);
  f.state.assets.set(removed, { name: 'Removed' });
  f.state.loadedAssets.add(removed);
  f.server.projectSnapshot = {
    project_id: 'project-a',
    assets: [{ asset_id: assetId, kind: 'mesh', bytes: 17 }],
  };
  f.server.projectGate = deferred();
  const refresh = f.context.refreshProject();
  f.state.assets.set(imported, { name: 'Just imported' });
  f.server.projectGate.resolve();
  await refresh;
  assert.deepEqual(
    f.server.calls.map((c) => c.path),
    ['/api/project'],
  );
  assert.equal(f.state.assets.get(assetId).name, 'Character');
  assert.equal(f.state.assets.get(assetId).bytes, 17);
  assert(!f.state.assets.has(removed) && !f.state.loadedAssets.has(removed));
  assert(f.state.assets.has(imported));
  await f.context.spawnMesh(assetId);
  assert.equal(f.server.calls[1].path, '/api/character');
  assert.equal(f.server.commits, 1);
});
await test('A late project response cannot restore a removed asset', async () => {
  const f = fixture();
  f.server.projectSnapshot = { project_id: 'project-a', assets: [{ asset_id: assetId }] };
  const firstGate = deferred();
  f.server.projectGate = firstGate;
  const earlier = f.context.refreshProject();
  f.server.projectGate = null;
  f.server.projectSnapshot = { project_id: 'project-a', assets: [] };
  await f.context.refreshProject();
  firstGate.resolve();
  await earlier;
  assert(!f.state.assets.has(assetId));
  assert(!f.state.loadedAssets.has(assetId));
});
for (const field of ['path', 'revision', 'scene', 'project', 'catalog']) {
  await test(`Changed ${field} while preparing refuses stale authoring`, async () => {
    const f = fixture();
    f.server.prepareGate = deferred();
    const pending = f.context.spawnCharacter(assetId);
    while (!f.server.calls.some((c) => c.payload?.operation === 'prepare')) await Promise.resolve();
    if (field === 'scene') f.state.scene = copy(f.state.scene);
    else if (field === 'project') f.state.project = { project_id: 'project-b' };
    else f.state[field] += '-changed';
    f.server.prepareGate.resolve();
    await assert.rejects(pending, /scene changed/);
    assert.equal(f.server.commits, 0);
    assert.equal(f.state.busy, false);
    assert.equal(f.state.pending, null);
    assert(!f.server.calls.some((c) => c.path === '/api/apply'));
  });
}
await test('Scene switch while loading the asset refuses before character preparation', async () => {
  const f = fixture();
  f.state.loadedAssets.clear();
  f.server.loadGate = deferred();
  const pending = f.context.spawnMesh(assetId);
  f.state.path = 'scenes/b.scene.json';
  f.state.scene = { ...copy(f.state.scene), id: 'scene-b' };
  f.server.loadGate.resolve();
  await assert.rejects(pending, /scene changed while loading/);
  assert.equal(f.server.calls.length, 0);
  assert.equal(f.server.commits, 0);
});
for (const stage of ['inspect', 'prepare', 'inspect-network', 'prepare-network']) {
  await test(`${stage} failure releases busy state without commit`, async () => {
    const f = fixture();
    f.server.fail = stage;
    await assert.rejects(f.context.spawnCharacter(assetId));
    assert.equal(f.state.busy, false);
    assert.equal(f.server.commits, 0);
    assert.equal(f.state.pending, null);
    assert.equal(f.state.undo.length, 0);
    assert(!f.server.calls.some((c) => c.path === '/api/apply'));
  });
}
await test('Offline character preparation performs no request or edit', async () => {
  const f = fixture();
  f.state.connected = false;
  await assert.rejects(f.context.spawnCharacter(assetId), /connected project/);
  assert.equal(f.server.calls.length, 0);
  assert.equal(f.state.busy, false);
  assert.equal(f.state.undo.length, 0);
});
for (const code of ['character_invalid', 'character_import_failed']) {
  await test(`Known precommit ${code} clears pending evidence`, async () => {
    const f = fixture();
    f.server.rejectApply = code;
    await assert.rejects(f.context.spawnCharacter(assetId), new RegExp(code));
    assert.equal(f.server.commits, 0);
    assert.equal(f.state.pending, null);
    assert.equal(f.storage.size, 0);
    assert.equal(f.state.busy, false);
  });
}
await test('Lost apply receipt retries identical character request once', async () => {
  const f = fixture();
  f.server.loseApplyReply = true;
  await assert.rejects(f.context.spawnCharacter(assetId), /uncertain/);
  assert.equal(f.server.commits, 1);
  assert(f.state.pending);
  assert.equal(f.state.undo.length, 0);
  const first = copy(f.server.calls.find((c) => c.path === '/api/apply').payload);
  await f.context.reconcilePending();
  const attempts = f.server.calls.filter((c) => c.path === '/api/apply');
  assert.equal(attempts.length, 2);
  assert.deepEqual(attempts[1].payload, first);
  assert.equal(f.server.commits, 1);
  assert.equal(f.state.undo.length, 1);
  assert.equal(f.state.pending, null);
});
const passed = checks.every((c) => c.passed);
console.log(
  JSON.stringify(
    {
      ok: passed,
      scope:
        'Actual Studio character/transaction functions; mocked HTTP, storage, activation and Wasm validation. No GPU, DOM boot or durable backend claim.',
      checks,
    },
    null,
    2,
  ),
);
if (!passed) process.exitCode = 1;
