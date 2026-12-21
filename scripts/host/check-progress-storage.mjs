import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { ProgressSlots } from '../../web/progress-storage.js';
import { ProgressPanel } from '../../web/progress-panel.js';
import { createDesktopStorage } from '../../web/desktop-storage.js';

const digest = (text) => createHash('sha256').update(text).digest('hex');
const gameId = 'com.example.quest';
function envelope(level, version = 1) {
  return JSON.stringify({
    format: 'engine-progress-save',
    version: 1,
    game_id: gameId,
    schema_version: version,
    label: 'progress',
    data: { level },
    seed: 17,
    provenance: { application_identity: null, catalog_hash: 'a'.repeat(64) },
    checksum: 'b'.repeat(64),
  });
}
function metadata({ json, ...item }) {
  return item;
}

// A serial transaction fixture makes request success, transaction completion and
// competing transactions distinct. Real IndexedDB is covered in browser checks.
class Database {
  records = new Map();
  queue = [];
  active = false;
  beforeWrite = null;
  transaction(_name, mode) {
    const operations = [];
    let cancelled = false,
      local;
    const transaction = {
      objectStore: () => {
        const operation = (run) => {
          const request = {};
          operations.push(() => {
            request.result = run();
            request.onsuccess?.();
          });
          return request;
        };
        return {
          get: (id) => operation(() => structuredClone(local.get(id))),
          getAll: () => operation(() => [...local.values()].map((item) => structuredClone(item))),
          put: (item) =>
            operation(() => {
              local.set(item.id, structuredClone(item));
              return item.id;
            }),
          delete: (id) => operation(() => local.delete(id)),
        };
      },
      abort: () => {
        cancelled = true;
      },
    };
    this.queue.push(async () => {
      if (mode === 'readwrite') {
        this.beforeWrite?.();
        this.beforeWrite = null;
      }
      local = new Map(this.records);
      while (operations.length && !cancelled) operations.shift()();
      if (cancelled) transaction.onabort?.();
      else {
        if (mode === 'readwrite') this.records = local;
        transaction.oncomplete?.();
      }
    });
    if (!this.active) {
      this.active = true;
      setImmediate(async () => {
        while (this.queue.length) await this.queue.shift()();
        this.active = false;
      });
    }
    return transaction;
  }
}

const database = new Database();
const slots = new ProgressSlots('standalone', gameId);
slots.database = database;
const empty = await slots.inspect('quick');
assert.equal(empty.revision, null);
const first = await slots.write('quick', envelope(1), empty.revision);
assert.equal(first.revision, digest(envelope(1)));
assert.equal((await slots.inspect('quick')).json, envelope(1));
await assert.rejects(slots.write('quick', envelope(2), null), /changed since inspection/);
await assert.rejects(slots.write('quick', envelope(2)), /Inspect/);
await assert.rejects(slots.write('quick', 'x'.repeat(1024 * 1024 + 1), first.revision), /1 MiB/);
const competing = await Promise.allSettled([
  slots.write('quick', envelope(2), first.revision),
  slots.write('quick', envelope(3), first.revision),
]);
assert.equal(competing.filter((result) => result.status === 'fulfilled').length, 1);
const observed = await slots.inspect('quick');
const external = { ...observed, json: envelope(4), revision: digest(envelope(4)) };
database.beforeWrite = () => database.records.set(external.id, external);
await assert.rejects(
  slots.write('quick', envelope(5), observed.revision),
  /changed since inspection/,
);
assert.equal((await slots.inspect('quick')).json, external.json);
await assert.rejects(slots.remove('quick', observed.revision), /changed since inspection/);
await slots.remove('quick', external.revision);
assert.equal((await slots.inspect('quick')).json, null);
const otherGame = new ProgressSlots('standalone', 'another.game');
otherGame.database = database;
assert.equal((await otherGame.inspect('quick')).json, null);

const nativeRecords = new Map();
const requestLog = [];
const origin = 'http://127.0.0.1:43210';
const token = 'a'.repeat(32);
const adapter = createDesktopStorage(
  Object.freeze({ app_id: 'com.example.app', storage_url: `${origin}/${token}/__desktop/saves` }),
  `${origin}/${token}/index.html`,
  async (_url, options) => {
    const request = JSON.parse(options.body);
    requestLog.push(request);
    let result;
    if (request.action === 'get') result = nativeRecords.get(request.id) || null;
    else if (request.action === 'get_all') result = [...nativeRecords.values()].map(metadata);
    else {
      const id = request.item?.id || request.id;
      const current = nativeRecords.get(id);
      if ((current ? digest(current.json) : null) !== request.expected_revision) {
        return Response.json({
          ok: false,
          error: { message: 'Save slot changed since inspection' },
        });
      }
      if (request.action === 'put') {
        nativeRecords.set(id, request.item);
        result = metadata(request.item);
      } else {
        nativeRecords.delete(id);
        result = null;
      }
    }
    return Response.json({ ok: true, result });
  },
);
const nativeSlots = new ProgressSlots('desktop:com.example.app', gameId, adapter);
const nativeFirst = await nativeSlots.write('progress', envelope(8), null);
assert.equal(requestLog.at(-1).expected_revision, null);
assert.equal((await nativeSlots.inspect('progress')).revision, nativeFirst.revision);
await assert.rejects(nativeSlots.write('progress', envelope(9), null), /changed since inspection/);

globalThis.location = { href: 'http://127.0.0.1:4199/', origin: 'http://127.0.0.1:4199' };
function rootElement() {
  const controls = new Map();
  return {
    innerHTML: '',
    querySelector(selector) {
      if (selector === '[data-progress="cloud"]') {
        if (!controls.has(selector)) controls.set(selector, rootElement());
        return controls.get(selector);
      }
      if (!controls.has(selector))
        controls.set(selector, {
          value: 'progress',
          disabled: false,
          hidden: false,
          textContent: '',
          dataset: {},
          addEventListener() {},
        });
      return controls.get(selector);
    },
  };
}
let owner = {
  progress_catalog_json: () => JSON.stringify({ game_id: gameId, schema_version: 2 }),
  save_progress: () => envelope(12, 2),
  prepare_progress: (json) =>
    JSON.stringify({
      preparation_hash: 'c'.repeat(64),
      source_schema_version: JSON.parse(json).schema_version,
      target_schema_version: 2,
      steps: [{ from_version: 1, to_version: 2 }],
      changes: [{ path: '/level', before: 8, after: 8 }],
    }),
};
const loads = [];
let failLoad = false;
const panel = new ProgressPanel(rootElement(), {
  runtime: () => owner,
  project: () => 'desktop:com.example.app',
  storage: () => adapter,
  load: async (...args) => {
    if (failLoad) throw new Error('Candidate asset admission failed');
    loads.push(args);
  },
});
await panel.perform('inspect');
assert.equal(panel.control('load').disabled, false);
assert.match(panel.control('preview').textContent, /preparation_hash/);
const sourceJson = (await nativeSlots.inspect('progress')).json;
failLoad = true;
await panel.perform('load');
assert.match(panel.control('status').textContent, /asset admission failed/);
assert.equal((await nativeSlots.inspect('progress')).json, sourceJson);
failLoad = false;
await panel.perform('load');
assert.equal(loads.length, 1);
assert.equal(loads[0][0], sourceJson);
assert.equal(loads[0][1], 'c'.repeat(64));
assert.equal(
  (await nativeSlots.inspect('progress')).json,
  sourceJson,
  'Loading and migration preview never rewrite the slot',
);
await panel.perform('inspect');
await nativeSlots.write('progress', envelope(13, 2), nativeFirst.revision);
await panel.perform('load');
assert.match(panel.control('status').textContent, /changed since review/);
assert.equal(loads.length, 1);
await panel.perform('save');
assert.match(panel.control('status').textContent, /changed since inspection/);
await panel.perform('inspect');
const lastOwner = owner;
owner = { ...owner };
await panel.perform('load');
assert.match(panel.control('status').textContent, /Inspect/);
owner = lastOwner;
await panel.perform('inspect');
await panel.perform('save');
assert.equal(JSON.parse((await nativeSlots.inspect('progress')).json).data.level, 12);
console.log(
  'Progress slot CAS, namespace, migration review and non-destructive load checks passed',
);
