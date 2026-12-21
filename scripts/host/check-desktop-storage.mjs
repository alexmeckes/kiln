import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import { createDesktopStorage } from '../../web/desktop-storage.js';
import { SaveSlots } from '../../web/game-host.js';

const appId = 'com.example.test-game';
const token = 'a'.repeat(32);
const origin = 'http://127.0.0.1:43127';
const endpoint = `${origin}/${token}/__desktop/saves`;
const page = `${origin}/${token}/index.html?backend=webgl`;
const descriptor = Object.freeze({ app_id: appId, storage_url: endpoint });
const entries = new Map();
const requests = [];
let failure = null;
const metadata = ({ json, ...item }) => item;
const success = (result) => Response.json({ ok: true, result });

async function nativeStorage(url, options) {
  assert.equal(new URL(url).pathname, `/${token}/__desktop/saves`);
  assert.equal(options.method, 'POST');
  assert.equal(options.headers['Content-Type'], 'application/json');
  assert.equal(options.mode, 'same-origin');
  assert.equal(options.redirect, 'error');
  assert.equal(options.credentials, 'omit');
  assert.equal(options.referrerPolicy, 'strict-origin');
  const request = JSON.parse(options.body);
  requests.push(request);
  if (failure) return failure();
  switch (request.action) {
    case 'get':
      return success(entries.get(request.id) || null);
    case 'get_all':
      return success([...entries.values()].map(metadata));
    case 'put':
      entries.set(request.item.id, request.item);
      return success(metadata(request.item));
    case 'delete':
      entries.delete(request.id);
      return success(null);
    default:
      throw new Error(`Unknown save request ${request.action}`);
  }
}

function savedGame(tick = 17) {
  return JSON.stringify({
    format: 'engine-save',
    label: 'Quick save',
    checkpoint: { tick, catalog_hash: 'test-build' },
  });
}

assert.equal(createDesktopStorage(undefined, page, nativeStorage), null);
const storage = createDesktopStorage(descriptor, page, nativeStorage);
assert(Object.isFrozen(storage));
const slots = new SaveSlots(`desktop:${storage.appId}`, 'scene-one', storage);
const saved = await slots.write('quick', savedGame());
assert.equal(saved.id, `desktop:${appId}:scene-one:quick`);
assert.equal(saved.json, undefined);
assert.equal(await slots.read('quick'), savedGame());
assert.equal((await slots.list())[0].tick, 17);
assert.equal((await slots.list())[0].json, undefined);
await assert.rejects(slots.write('../bad', savedGame()), /Save slot/);
await assert.rejects(slots.read('missing'), /No save exists/);
await assert.rejects(slots.write('large', 'x'.repeat(8 * 1024 * 1024 + 1)), /8 MiB/);
await assert.rejects(storage.get('desktop:another.app:scene-one:quick'), /this app/);

// A fresh shell port and executable location do not participate in save identity.
const movedOrigin = 'http://127.0.0.1:49999';
const movedStorage = createDesktopStorage(
  Object.freeze({
    app_id: appId,
    storage_url: `${movedOrigin}/${token}/__desktop/saves`,
  }),
  `${movedOrigin}/${token}/index.html`,
  nativeStorage,
);
const movedSlots = new SaveSlots(`desktop:${movedStorage.appId}`, 'scene-one', movedStorage);
assert.equal(await movedSlots.read('quick'), savedGame());
const otherScene = new SaveSlots(`desktop:${appId}`, 'scene-two', storage);
assert.deepEqual(await otherScene.list(), []);
await assert.rejects(otherScene.read('quick'), /No save exists/);
const worldSlots = new SaveSlots(`desktop:${appId}`, 'world:scenes/hub.scene.json', storage);
await worldSlots.write('campaign', savedGame(29));
assert.equal((await worldSlots.list()).length, 1);
assert.equal((await movedSlots.list()).length, 1);
await movedSlots.remove('quick');
await assert.rejects(slots.read('quick'), /No save exists/);

const requestCount = requests.length;
for (const invalid of [
  { app_id: appId, storage_url: endpoint },
  Object.freeze({ app_id: 'INVALID', storage_url: endpoint }),
  Object.freeze({ app_id: appId, storage_url: '/relative' }),
  Object.freeze({ app_id: appId, storage_url: 'https://example.com/' }),
  Object.freeze({ app_id: appId, storage_url: endpoint.replace('43127', '43128') }),
  Object.freeze({ app_id: appId, storage_url: endpoint.replace(token, 'short') }),
  Object.freeze({ app_id: appId, storage_url: `${endpoint}?token=unexpected` }),
  Object.freeze({ app_id: appId, storage_url: `${endpoint}#unexpected` }),
  Object.freeze({ app_id: appId, storage_url: endpoint.replace('http://', 'http://user@') }),
]) {
  assert.throws(() => createDesktopStorage(invalid, page, nativeStorage), /desktop|Desktop/);
}
assert.equal(requests.length, requestCount, 'Bad descriptors must fail before network access');

failure = () =>
  Response.json(
    { ok: false, error: { code: 'desktop_storage', message: 'Save quota exhausted' } },
    { status: 413 },
  );
await assert.rejects(slots.write('failed', savedGame()), /Save quota exhausted/);
assert(!entries.has(slots.key('failed')));
failure = () => new Response('broken json');
await assert.rejects(slots.list(), /invalid JSON/);
failure = () => Response.json({ ok: true });
await assert.rejects(slots.list(), /omitted its result/);
failure = () => success({ id: 'wrong-save', json: savedGame() });
await assert.rejects(slots.read('quick'), /different or malformed/);
failure = () => success([{ id: 'desktop:another.app:scene:slot' }]);
await assert.rejects(slots.list(), /this app/);
failure = () => {
  throw new Error('Connection closed');
};
await assert.rejects(slots.list(), /Connection closed/);

// Enforce both the declared Content-Length and the bytes actually delivered.
let cancelled = false;
failure = () =>
  new Response(
    new ReadableStream({
      cancel() {
        cancelled = true;
      },
    }),
    { headers: { 'Content-Length': String(128 * 1024 + 1) } },
  );
await assert.rejects(slots.list(), /byte limit/);
assert(cancelled);
for (const [operation, maximum] of [
  [() => slots.list(), 128 * 1024],
  [() => slots.read('quick'), 9 * 1024 * 1024],
]) {
  cancelled = false;
  failure = () =>
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array(maximum));
          controller.enqueue(new Uint8Array(1));
        },
        cancel() {
          cancelled = true;
        },
      }),
    );
  await assert.rejects(operation(), /byte limit/);
  assert(cancelled);
}
failure = null;

// A web SaveSlots still resolves only after IndexedDB commits, not merely after
// its put request succeeds. The desktop adapter must not weaken that boundary.
let transaction,
  request,
  openCount = 0;
globalThis.indexedDB = {
  open(name, version) {
    assert.equal(name, 'rust-engine-saves');
    assert.equal(version, 1);
    openCount++;
    const opening = {
      result: {
        transaction(store, mode) {
          assert.equal(store, 'saves');
          assert.equal(mode, 'readwrite');
          transaction = {
            objectStore: () => ({
              put(item) {
                request = { result: item.id };
                queueMicrotask(() => request.onsuccess());
                return request;
              },
            }),
          };
          return transaction;
        },
      },
    };
    queueMicrotask(() => opening.onsuccess());
    return opening;
  },
};
try {
  const browserSlots = new SaveSlots('standalone:/index.html', 'scene-one');
  let committed = false;
  const writing = browserSlots.write('quick', savedGame()).then(() => {
    committed = true;
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(openCount, 1);
  assert(request);
  assert.equal(committed, false);
  transaction.oncomplete();
  await writing;
  assert.equal(committed, true);
  const aborting = browserSlots.write('quick', savedGame());
  await new Promise((resolve) => setImmediate(resolve));
  transaction.onabort();
  await assert.rejects(aborting, /transaction aborted/);
  assert.equal(openCount, 1, 'Existing IndexedDB connections remain cached');
} finally {
  delete globalThis.indexedDB;
}

// Exercise Studio's actual request builder and availability presentation without
// constructing a renderer or dispatching a real export in this boundary test.
const source = await readFile(
  new URL('../../web/app/export-and-saves.js', import.meta.url),
  'utf8',
);
const first = source.indexOf('function exportTargets()');
const last = source.indexOf("$('export-target').addEventListener", first);
assert(first >= 0 && last > first);
const elements = new Map();
function element(id) {
  if (!elements.has(id)) elements.set(id, { value: '', hidden: false, disabled: false });
  return elements.get(id);
}
const state = { path: 'scenes/main.scene.json', project: {}, busy: false };
const context = vm.createContext({ state, $: element });
vm.runInContext(source.slice(first, last), context);
element('export-path').value = 'exports/game';
element('export-target').value = 'web';
vm.runInContext('updateExportTarget()', context);
assert.equal(element('export-desktop-options').hidden, true);
assert.equal(element('export-desktop-options').disabled, true);
assert.deepEqual(JSON.parse(vm.runInContext('JSON.stringify(exportRequest())', context)), {
  path: state.path,
  output: 'exports/game',
});
element('export-target').value = 'macos';
vm.runInContext('updateExportTarget()', context);
assert.equal(element('export-submit').disabled, true);
assert.throws(() => vm.runInContext('exportRequest()', context), /unavailable/);
state.project.capabilities = {
  export_targets: {
    targets: [
      { target: 'web', available: true },
      { target: 'macos', available: true, runtime_requirement: 'macOS 13 or later' },
      { target: 'windows', available: false, reason: 'Build this target on Windows' },
    ],
  },
};
vm.runInContext('updateExportTarget()', context);
assert.equal(element('export-desktop-options').hidden, false);
assert.equal(element('export-submit').disabled, false);
assert.match(element('export-target-status').textContent, /macOS 13/);
assert.throws(() => vm.runInContext('exportRequest()', context), /stable app identifier/);
element('export-app-id').value = appId;
element('export-app-name').value = 'Test game';
element('export-app-version').value = '1.2.3';
element('export-backend').value = 'webgl';
assert.deepEqual(JSON.parse(vm.runInContext('JSON.stringify(exportRequest())', context)), {
  path: state.path,
  output: 'exports/game',
  target: 'macos',
  app_id: appId,
  app_name: 'Test game',
  app_version: '1.2.3',
  backend: 'webgl',
});
state.busy = true;
vm.runInContext('updateExportTarget()', context);
assert.equal(element('export-submit').disabled, true);
state.busy = false;
element('export-target').value = 'windows';
vm.runInContext('updateExportTarget()', context);
assert.equal(element('export-submit').disabled, true);
assert.match(element('export-target-status').textContent, /Build this target on Windows/);
assert.throws(() => vm.runInContext('exportRequest()', context), /Build this target on Windows/);

console.log('Desktop storage and Studio export checks passed');
