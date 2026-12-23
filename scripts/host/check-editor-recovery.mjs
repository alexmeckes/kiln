// Exercise actual editor transaction functions with deterministic transport faults.
// This is not a browser, renderer, HTTP-server, or filesystem durability test.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const stateSource = readFileSync(new URL('../../web/app/state.js', import.meta.url), 'utf8');
const txSource = readFileSync(new URL('../../web/app/transactions.js', import.meta.url), 'utf8');
const between = (source, start, end) => {
  const first = source.indexOf(start),
    last = source.indexOf(end, first + start.length);
  assert(first >= 0 && last > first, `Cannot isolate editor functions: ${start}`);
  return source.slice(first, last);
};
const functions = [
  between(stateSource, 'async function api(', 'function busy('),
  between(stateSource, 'function ensureEditable(', '  function mountErrorListeners('),
  between(txSource, 'function applyLocally(', '  return {'),
].join('\n');
const copy = (value) => JSON.parse(JSON.stringify(value));
const initial = {
  id: 'scene-id',
  label: 'Scene',
  entities: { entity: { label: 'Before', parent: null, components: {} } },
};
const operations = [
  { op: 'entity.rename', entity_id: 'entity', expected: 'Before', value: 'After' },
];

function fixture(server = null, storage = new Map()) {
  server ||= {
    scene: copy(initial),
    revision: 'before-revision',
    commits: 0,
    receipts: new Map(),
    transactions: new Map(),
    calls: [],
    loseReply: null,
    failRead: 0,
    rejectCode: null,
  };
  const state = {
    connected: true,
    project: { name: 'fixture', project_id: 'project-a' },
    path: 'scene.json',
    scene: copy(initial),
    revision: 'before-revision',
    catalog: 'catalog',
    pending: null,
    busy: false,
    playing: false,
    undo: [],
    redo: [],
    editor: { load_scene() {} },
  };
  const elements = new Map();
  let nextId = 0;
  const context = vm.createContext({
    state,
    structuredClone,
    clone: structuredClone,
    pretty: (value) => JSON.stringify(value),
    sessionStorage: {
      setItem: (key, value) => storage.set(key, value),
      getItem: (key) => storage.get(key) ?? null,
      removeItem: (key) => storage.delete(key),
    },
    crypto: { randomUUID: () => `request-${++nextId}` },
    $: (key) => {
      if (!elements.has(key)) elements.set(key, {});
      return elements.get(key);
    },
    record() {},
    savedStatus() {},
    renderInspector() {},
    busy: (next) => {
      state.busy = next;
    },
    WasmSimulation: { editor: () => ({ free() {} }) },
    activateScene: async (scene, revision) => {
      state.scene = copy(scene);
      state.revision = revision;
    },
    fetch: async (path, options) => {
      const payload = options?.body ? JSON.parse(options.body) : undefined;
      server.calls.push({ path, payload: copy(payload ?? null) });
      const response = (ok, body, status = 200) => ({
        ok,
        status,
        statusText: '',
        json: async () => body,
      });
      if (path.startsWith('/api/scene?')) {
        if (server.failRead > 0) {
          server.failRead--;
          throw new Error('Read connection interrupted');
        }
        return response(true, {
          ok: true,
          result: {
            scene: copy(server.scene),
            document_revision: server.revision,
            validation_catalog: 'catalog',
          },
        });
      }
      assert(['/api/apply', '/api/undo'].includes(path), `Unexpected endpoint ${path}`);
      if (server.rejectCode)
        return response(
          false,
          { ok: false, error: { code: server.rejectCode, message: 'Injected server outcome' } },
          409,
        );
      const requestId = payload.request?.request_id ?? payload.request_id;
      let receipt = server.receipts.get(requestId);
      if (!receipt) {
        const before = copy(server.scene),
          beforeRevision = server.revision;
        if (path === '/api/apply') {
          if (payload.request.params.documents[server.scene.id] !== server.revision)
            return response(
              false,
              { ok: false, error: { code: 'revision_conflict', message: 'Stale revision' } },
              409,
            );
          server.scene.entities.entity.label = payload.request.params.operations[0].value;
        } else {
          const original = server.transactions.get(payload.transaction_id);
          assert(original, 'Unknown undo transaction');
          assert.equal(server.revision, original.receipt.after_revision);
          server.scene = copy(original.before);
        }
        server.commits++;
        server.revision = `revision-${server.commits}`;
        receipt = {
          transaction_id: `transaction-${server.commits}`,
          request_id: requestId,
          document_id: server.scene.id,
          before_revision: beforeRevision,
          after_revision: server.revision,
        };
        server.receipts.set(requestId, receipt);
        server.transactions.set(receipt.transaction_id, { receipt, before });
      }
      if (server.loseReply === path) {
        server.loseReply = null;
        throw new Error('Reply lost after durable commit');
      }
      return response(true, { ok: true, result: copy(receipt) });
    },
  });
  vm.runInContext(functions, context, { filename: 'web/app.js:transaction-functions' });
  return { context, state, server, storage };
}

const checks = [];
async function test(name, callback) {
  try {
    await callback();
    checks.push({ name, passed: true });
  } catch (error) {
    checks.push({ name, passed: false, error: error.message });
  }
}

await test('Lost apply reply retries the exact request and commits once', async () => {
  const { context, state, server, storage } = fixture();
  server.loseReply = '/api/apply';
  await assert.rejects(context.commit(operations), /uncertain/);
  assert.equal(server.commits, 1);
  assert(state.pending && storage.size === 1);
  assert.throws(() => context.ensureEditable(), /pending transaction/);
  const payload = copy(state.pending.payload);
  await context.reconcilePending();
  const writes = server.calls.filter((call) => call.path === '/api/apply');
  assert.equal(writes.length, 2);
  assert.deepEqual(writes[0].payload, payload);
  assert.deepEqual(writes[1].payload, payload);
  assert.equal(server.commits, 1);
  assert.equal(state.undo.length, 1);
  assert.equal(state.scene.entities.entity.label, 'After');
  assert.equal(state.pending, null);
  assert.equal(storage.size, 0);
});

await test('Lost scene read preserves receipt and avoids duplicate history or mutation', async () => {
  const { context, state, server } = fixture();
  server.failRead = 1;
  await assert.rejects(context.commit(operations), /saved/);
  assert(state.pending.receipt);
  assert.equal(state.undo.length, 1);
  await context.reconcilePending();
  assert.equal(server.calls.filter((call) => call.path === '/api/apply').length, 1);
  assert.equal(state.undo.length, 1);
  assert.equal(state.pending, null);
});

await test('Session rehydration restores pending receipt into a fresh history', async () => {
  const first = fixture();
  first.server.failRead = 1;
  await assert.rejects(first.context.commit(operations));
  const second = fixture(first.server, first.storage);
  // Match boot's pending restoration; only transaction functions execute in this harness.
  const pending = JSON.parse([...second.storage.values()][0]);
  pending.historyRecorded = false;
  second.state.pending = pending;
  await second.context.reconcilePending();
  assert.equal(second.server.commits, 1);
  assert.equal(second.state.undo.length, 1);
  assert.equal(second.state.pending, null);
});

await test('Project identity scopes storage and rejects replay into a copied project', async () => {
  const first = fixture();
  first.server.loseReply = '/api/apply';
  await assert.rejects(first.context.commit(operations));
  assert(first.storage.has('engine.pending:project-a'));
  const second = fixture(null, first.storage);
  second.state.project.project_id = 'project-b';
  const key = vm.runInContext('pendingKey()', second.context);
  assert.equal(key, 'engine.pending:project-b');
  assert.equal(second.storage.get(key), undefined);
  second.state.pending = copy(first.state.pending);
  await assert.rejects(second.context.reconcilePending(), /another project/);
  assert.equal(second.server.calls.length, 0);
  assert(first.storage.has('engine.pending:project-a'));
});

await test('Unavailable session storage retains recovery in the current tab', async () => {
  const { context, state, server } = fixture();
  context.sessionStorage.setItem = () => {
    throw new Error('Storage unavailable');
  };
  server.loseReply = '/api/apply';
  await assert.rejects(context.commit(operations));
  assert(state.pending);
  await context.reconcilePending();
  assert.equal(server.commits, 1);
  assert.equal(state.pending, null);
});

await test('Lost undo reply retries once and transfers history only once', async () => {
  const { context, state, server } = fixture();
  await context.commit(operations);
  server.loseReply = '/api/undo';
  await assert.rejects(context.undo());
  const payload = copy(state.pending.payload);
  await context.reconcilePending();
  assert.equal(server.commits, 2);
  assert.equal(state.undo.length, 0);
  assert.equal(state.redo.length, 1);
  assert.equal(state.scene.entities.entity.label, 'Before');
  const calls = server.calls.filter((call) => call.path === '/api/undo');
  assert.deepEqual(
    calls.map((call) => call.payload),
    [payload, payload],
  );
  await context.undo(true);
  assert.equal(state.undo.length, 1);
  assert.equal(state.redo.length, 0);
  assert.equal(state.scene.entities.entity.label, 'After');
});

await test('Known validation rejection clears a request that did not commit', async () => {
  const { context, state, server, storage } = fixture();
  server.rejectCode = 'validation_failed';
  await assert.rejects(context.commit(operations));
  assert.equal(server.commits, 0);
  assert.equal(state.pending, null);
  assert.equal(storage.size, 0);
});

for (const code of [
  'asset_kind_mismatch',
  'invalid_prefab_path',
  'invalid_prefab_request',
  'prefab_selection',
  'missing_entity',
  'prefab_shear',
  'prefab_template',
  'prefab_id_collision',
]) {
  await test(`Known precommit prefab rejection ${code} clears the pending request`, async () => {
    const { context, state, server, storage } = fixture();
    server.rejectCode = code;
    await assert.rejects(context.commit(operations));
    assert.equal(server.commits, 0);
    assert.equal(state.pending, null);
    assert.equal(storage.size, 0);
  });
}

for (const code of [
  'reconciliation_required',
  'catalog_conflict',
  'io_error',
  'journal_corrupt',
  'unknown_future_failure',
]) {
  await test(`Uncertain recovery outcome ${code} retains request evidence`, async () => {
    const { context, state, server, storage } = fixture();
    server.rejectCode = code;
    await assert.rejects(context.commit(operations));
    assert(state.pending, `${code} discarded pending request`);
    assert.equal(storage.size, 1);
  });
}

const passed = checks.every((check) => check.passed);
console.log(
  JSON.stringify(
    {
      ok: passed,
      scope:
        'Actual editor transaction functions; mocked transport, storage, activation and Wasm validation. Boot DOM, browser rendering and backend durability are not exercised.',
      checks,
    },
    null,
    2,
  ),
);
if (!passed) process.exitCode = 1;
