// Ship persistence against a fake IndexedDB and a fake Wasm simulation. Real browser
// durability, reload and quarantine behaviour is covered by check-ship-persistence.mjs;
// this check needs only plain node. The real SaveSlots and ProgressSlots run on the fake
// database, so their transaction options and revision guards are the ones the browser sees.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { SaveSlots } from '../../web/game-host.js';
import { ProgressSlots } from '../../web/progress-storage.js';
import {
  EXACT_INTERVAL_MS,
  PROGRESS_INTERVAL_MS,
  ShipPersistence,
  exactIdentity,
} from '../../web/ship/persistence.js';
import { mountShip } from '../../web/ship/ship.js';

const checks = [];
process.on('unhandledRejection', (error) => {
  throw error;
});

const sum = (value) => createHash('sha256').update(JSON.stringify(value)).digest('hex');
const settle = () => new Promise((resolve) => setImmediate(resolve));
// Restores hash on the thread pool, which a busy machine can starve for any number of turns, so
// bound the wait by time.
async function until(condition, label) {
  const deadline = performance.now() + 30_000;
  while (performance.now() < deadline) {
    if (condition()) return;
    await settle();
  }
  assert.fail(`Timed out waiting for ${label}`);
}
const APP = 'game-dir';
const GAME = 'games.test';
const PREFIX = `ship:${APP}:`;

function deferred() {
  const value = {};
  value.promise = new Promise((resolve, reject) => {
    value.resolve = resolve;
    value.reject = reject;
  });
  return value;
}

// ------------------------------------------------------------------ fake IndexedDB

// Transactions run one after another. A readwrite transaction commits its writes only at
// oncomplete, after the optional gate, so the boundary a durable write waits for is visible.
class FakeDatabase {
  records = new Map();
  log = [];
  queue = [];
  running = false;
  gate = null;
  // Holds back oncomplete of a readwrite transaction by the ids it put: (ids) => deferred | null.
  holdWhen = null;
  unavailable = false;
  // Reads work and every readwrite transaction aborts with this error (a full quota).
  failWrites = null;
  handles = [];

  transaction(name, mode, options) {
    this.log.push({ name, mode, options });
    const operations = [];
    let working;
    let aborted = false;
    const written = [];
    const requestOf = (run) => {
      const request = {};
      operations.push(() => {
        request.result = run();
        request.onsuccess?.();
      });
      return request;
    };
    const store = {
      get: (id) => requestOf(() => structuredClone(working.get(id))),
      getAll: () => requestOf(() => [...working.values()].map((item) => structuredClone(item))),
      put: (item) =>
        requestOf(() => {
          working.set(item.id, structuredClone(item));
          written.push(item.id);
          return item.id;
        }),
      delete: (id) => requestOf(() => working.delete(id)),
    };
    const transaction = {
      objectStore: () => store,
      abort() {
        aborted = true;
      },
    };
    this.queue.push(async () => {
      working = mode === 'readwrite' ? new Map(this.records) : this.records;
      while (operations.length && !aborted) operations.shift()();
      if (aborted) return transaction.onabort?.();
      if (mode === 'readwrite' && this.failWrites) {
        transaction.error = this.failWrites;
        return transaction.onabort?.();
      }
      await this.gate?.promise;
      await this.holdWhen?.(written)?.promise;
      if (mode === 'readwrite') this.records = working;
      transaction.oncomplete?.();
    });
    if (!this.running) this.run();
    return transaction;
  }

  async run() {
    this.running = true;
    await settle();
    while (this.queue.length) await this.queue.shift()();
    this.running = false;
  }

  readwrite() {
    return this.log.filter((entry) => entry.mode === 'readwrite');
  }
}

// Each open hands out a handle with the members SaveSlots callers use besides transaction:
// a fixture closes it at teardown (scripts/fixtures/interaction-recipe-browser.mjs).
function installIndexedDB(database) {
  globalThis.indexedDB = {
    open() {
      const request = {};
      setImmediate(() => {
        if (database.unavailable) return request.onerror?.();
        request.result = {
          name: 'rust-engine-saves',
          closed: false,
          createObjectStore() {},
          transaction: (...args) => database.transaction(...args),
          close() {
            this.closed = true;
          },
        };
        database.handles.push(request.result);
        request.onupgradeneeded?.();
        request.onsuccess?.();
      });
      return request;
    },
  };
}

// ------------------------------------------------------------------ fake simulation

const mismatch = (message) => Object.assign(new Error(message), { code: 'mismatch' });

class FakeSimulation {
  constructor(world, { tick = 0, seeded = null } = {}) {
    this.world = world;
    this.tick = tick;
    this.seeded = seeded;
    this.state = sum(['state', world.catalog, tick]);
  }
  step() {
    this.tick++;
    this.state = sum([this.state, this.tick]);
  }
  current_tick() {
    return this.tick;
  }
  progress_catalog_json() {
    return JSON.stringify(this.world.gameId ? { game_id: this.world.gameId } : null);
  }
  save_game(label) {
    this.world.touch('save_game');
    const checkpoint = {
      format: 1,
      engine: 'e1',
      catalog_hash: sum(this.world.catalog),
      scene_revision: 'rev',
      tick: this.tick,
      seed: 1,
      scene: { id: 'scene', label: 'Scene' },
      resources: {},
      events: [],
    };
    checkpoint.checksum = sum([checkpoint.tick, this.state]);
    return JSON.stringify({ format: 'engine-save', version: 1, label, checkpoint });
  }
  save_progress(label) {
    this.world.touch('save_progress');
    const data = { tick: this.tick };
    return JSON.stringify({
      format: 'engine-progress-save',
      version: 1,
      game_id: this.world.gameId,
      schema_version: 1,
      label,
      data,
      provenance: { application_identity: null, catalog_hash: sum(this.world.catalog) },
      seed: 1,
      checksum: sum([this.world.gameId, data]),
    });
  }
  prepare_progress(json) {
    this.world.calls.push('prepare_progress');
    const save = JSON.parse(json);
    if (save.checksum !== sum([save.game_id, save.data])) throw mismatch('progress checksum');
    return JSON.stringify({ preparation_hash: `prep-${save.checksum}` });
  }
}

// One "page": a build, its simulation, the player's callbacks and a persistence on top.
// Page boundaries share the fake database, as a reload does.
function openPage(database, options = {}) {
  installIndexedDB(database);
  const world = {
    catalog: options.catalog ?? 'build-A',
    gameId: 'gameId' in options ? options.gameId : GAME,
    calls: [],
    installs: 0,
    sim: null,
    stepping: false,
    guarded: false,
    busy: false,
    clock: 1_000_000,
    fault: options.fault ?? null,
    touch(call) {
      world.calls.push(call);
      assert.equal(world.stepping, false, `${call} ran inside a step`);
      if (options.requireCall) assert.equal(world.guarded, true, `${call} ran outside tick/flush`);
    },
  };
  const persistence = new ShipPersistence({
    simulation: () => world.sim,
    prepare: async (json, hash) => {
      world.calls.push(
        json === null ? 'prepare:fresh' : hash === null ? 'prepare:exact' : 'prepare:progress',
      );
      if (world.fault) throw world.fault;
      if (json === null) return { candidate: new FakeSimulation(world) };
      const save = JSON.parse(json);
      if (hash === null) {
        const checkpoint = save.checkpoint;
        const identity = exactIdentity(save);
        const own = exactIdentity(JSON.parse(world.sim.save_game('identity')));
        if (JSON.stringify(identity) !== JSON.stringify(own)) throw mismatch('fingerprint');
        if (checkpoint.checksum !== sum([checkpoint.tick, expectedState(world, checkpoint.tick)])) {
          throw mismatch('checkpoint checksum');
        }
        return { candidate: restoredSimulation(world, checkpoint.tick) };
      }
      if (hash !== `prep-${save.checksum}`) throw mismatch('preparation hash');
      return { candidate: new FakeSimulation(world, { seeded: save.data.tick }) };
    },
    install: ({ candidate }) => {
      world.installs++;
      world.sim = candidate;
    },
    operate: (run) => run(),
    canSave: () => Boolean(world.sim) && !world.busy,
    saves: () => (world.saves ??= new SaveSlots('ship', APP)),
    progress: (gameId) => new ProgressSlots(`ship:${APP}`, gameId),
    now: () => (world.clock += 1),
    appId: () => APP,
    buildId: () => world.catalog,
  });
  world.persistence = persistence;
  // Mirror player.js: a frame steps, then autosave counts its active time.
  world.frame = (activeMs, steps = 1) => {
    world.stepping = true;
    for (let step = 0; step < steps; step++) world.sim.step();
    world.stepping = false;
    world.guarded = true;
    try {
      persistence.tick(activeMs);
    } finally {
      world.guarded = false;
    }
  };
  world.flush = (reason) => {
    world.guarded = true;
    try {
      return persistence.flush(reason);
    } finally {
      world.guarded = false;
    }
  };
  return world;
}

// What a restored checkpoint must reproduce: the state a simulation reaches by stepping.
function restoredSimulation(world, tick) {
  const sim = new FakeSimulation(world);
  while (sim.tick < tick) sim.step();
  return sim;
}
const expectedState = (world, tick) => restoredSimulation(world, tick).state;

const slot = (database, name) => database.records.get(PREFIX + name);
const names = (database) => [...database.records.keys()].map((id) => id.slice(PREFIX.length));
const snapshotOf = (database) => JSON.stringify([...database.records.entries()].sort());

// A session that has played and saved: exact plus progress ring entries.
async function playedSession(database, { flushes = 1, catalog } = {}) {
  const world = openPage(database, { catalog });
  await world.persistence.restore();
  for (let index = 0; index < flushes; index++) {
    world.frame(1, 30);
    const result = await world.flush('hidden');
    assert.ok(result.exact.ok && result.progress.ok, JSON.stringify(result));
  }
  return world;
}

const garbage = '{"this is not a save';
function corrupt(database, name, json = garbage) {
  const id = PREFIX + name;
  database.records.set(id, { id, slot: name, ...database.records.get(id), json });
}

// ------------------------------------------------------------------ 1. durability

{
  const database = new FakeDatabase();
  const world = await playedSession(database, { flushes: 2 });
  const writes = database.readwrite();
  assert.ok(writes.length >= 6, `exact, progress and meta writes happened (${writes.length})`);
  for (const entry of writes) {
    assert.deepEqual(entry.options, { durability: 'strict' }, 'every readwrite is strict');
  }
  for (const entry of database.log.filter((item) => item.mode === 'readonly')) {
    assert.equal(entry.options?.durability, undefined);
  }
  assert.ok(world.persistence.status().progress.ok >= 2);

  // The write resolves only after oncomplete, which a gate holds back.
  database.gate = deferred();
  const saves = new SaveSlots('ship', APP);
  let done = false;
  const pending = saves.write('probe', world.sim.save_game('probe')).then(() => {
    done = true;
  });
  await settle();
  await settle();
  assert.equal(done, false, 'A save is not stored before its transaction completes');
  database.gate.resolve();
  database.gate = null;
  await pending;
  assert.equal(done, true);
  assert.ok(slot(database, 'probe'));

  // The strict request leaves the handle itself alone: db() is the opened database, with
  // close and its other members, and it still closes.
  const handle = await saves.db();
  assert.equal(handle, database.handles.at(-1), 'db() is the handle indexedDB.open produced');
  assert.equal(handle.name, 'rust-engine-saves');
  saves.database.close();
  assert.equal(handle.closed, true, 'a SaveSlots handle still closes');
  checks.push(
    'durability: strict on every readwrite transaction; write resolves at oncomplete; the handle closes',
  );
}

// ------------------------------------------------------------------ 2. restore matrix

{
  // Nothing stored: one fresh game, autosave on.
  const database = new FakeDatabase();
  const world = openPage(database);
  const outcome = await world.persistence.restore();
  assert.equal(outcome.source, 'fresh');
  assert.equal(world.installs, 1);
  assert.equal(world.persistence.status().enabled, true);
  assert.deepEqual(names(database), ['ship-meta']);
  checks.push('restore: nothing stored starts one fresh game');
}
{
  // The same build: the exact slot wins even though a progress entry exists.
  const database = new FakeDatabase();
  await playedSession(database);
  const second = openPage(database);
  const outcome = await second.persistence.restore();
  assert.deepEqual([outcome.source, outcome.slot, outcome.tick], ['resume', 'resume', 30]);
  assert.equal(second.sim.tick, 30);
  assert.equal(second.sim.state, expectedState(second, 30), 'the restored state is exact');
  assert.ok(!second.calls.includes('prepare:progress'));
  checks.push('restore: exact slot of the same build, ahead of progress');
}
{
  // Another build: the exact slot is superseded, not quarantined; progress restores.
  const database = new FakeDatabase();
  await playedSession(database, { catalog: 'build-A' });
  const exactBytes = slot(database, 'resume').json;
  const next = openPage(database, { catalog: 'build-B' });
  const outcome = await next.persistence.restore();
  assert.equal(outcome.source, 'progress');
  assert.equal(outcome.slot, `progress:${GAME}:0`);
  assert.equal(next.sim.seeded, 30, 'the new build resumes from the progress data');
  assert.deepEqual(
    next.calls.filter((call) => call.startsWith('prepare:') || call === 'prepare_progress'),
    ['prepare:fresh', 'prepare_progress', 'prepare:progress'],
  );
  assert.ok(!names(database).some((name) => name.startsWith('quarantine:')));
  const kept = names(database).filter((name) => name.startsWith('superseded:'));
  assert.equal(kept.length, 1, 'one superseded copy');
  assert.equal(slot(database, kept[0]).json, exactBytes, 'the old exact bytes are kept');
  assert.equal(slot(database, 'resume').json, exactBytes, 'and the slot itself is untouched');
  // A second launch of the same new build keeps one copy per build.
  const again = openPage(database, { catalog: 'build-B' });
  await again.persistence.restore();
  assert.equal(names(database).filter((name) => name.startsWith('superseded:')).length, 1);
  checks.push('restore: a stale exact slot is superseded (one copy per build), not quarantined');
}
{
  // Legacy saves had only ship-meta. They must still recover newer progress.
  const database = new FakeDatabase();
  await playedSession(database);
  const meta = JSON.parse(slot(database, 'ship-meta').json);
  delete slot(database, 'resume').ship_generation;
  delete slot(database, `progress:${GAME}:0`).ship_generation;
  database.records.delete(PREFIX + 'ship-order');
  meta.save_generation.resume = 0;
  database.records.get(PREFIX + 'ship-meta').json = JSON.stringify(meta);
  const second = openPage(database);
  const outcome = await second.persistence.restore();
  assert.equal(outcome.source, 'progress');
  assert.equal(names(database).filter((name) => name.startsWith('quarantine:')).length, 0);
  checks.push('restore: exact older than the newest progress yields to progress');
}
// Two pages can inspect the same slots. Interpose a commit from B after A's
// readonly inspection, immediately before its first write transaction begins.
function beforeNextWrite(database, change) {
  const transaction = database.transaction.bind(database);
  database.transaction = (name, mode, options) => {
    if (mode === 'readwrite') {
      database.transaction = transaction;
      change();
    }
    return transaction(name, mode, options);
  };
}

{
  const database = new FakeDatabase();
  const author = await playedSession(database);
  author.frame(1, 210);
  const replacement = author.sim.save_game('resume');
  corrupt(database, 'resume');
  const second = openPage(database);
  beforeNextWrite(database, () => corrupt(database, 'resume', replacement));
  const outcome = await second.persistence.restore();
  assert.equal(outcome.storage, 'unavailable');
  assert.match(outcome.error, /changed during recovery/);
  assert.equal(second.persistence.status().enabled, false);
  assert.equal(slot(database, 'resume').json, replacement);
  assert.equal(slot(database, 'quarantine:0'), undefined);
  assert.equal((await second.persistence.retry()).tick, 240);
  checks.push('recovery: another tab replaced the inspected source and Retry resumes it');
}
{
  const database = new FakeDatabase();
  await playedSession(database);
  corrupt(database, 'resume');
  const second = openPage(database);
  beforeNextWrite(database, () => corrupt(database, 'quarantine:0', 'earlier record'));
  const outcome = await second.persistence.restore();
  assert.equal(outcome.source, 'progress');
  assert.deepEqual(outcome.quarantined, ['quarantine:1']);
  assert.equal(slot(database, 'quarantine:0').json, 'earlier record');
  assert.equal(slot(database, 'quarantine:1').json, garbage);
  assert.equal(slot(database, 'resume'), undefined);
  checks.push('recovery: a newly occupied destination is preserved byte for byte');
}
{
  const database = new FakeDatabase();
  const world = await playedSession(database);
  world.frame(1, 90);
  world.sim.save_game = () => {
    throw new Error('Exact capture unavailable');
  };
  // Simulate process death right after the progress transaction, before ship-meta.
  const survivor = new FakeDatabase();
  world.persistence.on('progressCommitted', () => {
    survivor.records = structuredClone(database.records);
  });
  const result = await world.flush('hidden');
  assert.equal(result.exact.ok, false);
  assert.equal(result.progress.ok, true);
  for (const source of [database, survivor]) {
    const progress = slot(source, result.progress.slot);
    assert.equal(JSON.parse(progress.json).data.tick, 120);
    assert.equal(slot(source, 'resume').tick, 30);
    assert.ok(progress.ship_generation > slot(source, 'resume').ship_generation);
    // A clock rollback cannot reverse the order of committed saves.
    progress.updated_at = '2000-01-01T00:00:00.000Z';
    const next = openPage(source);
    const restored = await next.persistence.restore();
    assert.equal(restored.source, 'progress');
    assert.equal(next.sim.seeded, 120);
    assert.equal(next.persistence.status().ring_next, 2);
    const again = await next.flush('hidden');
    assert.ok(again.exact.generation > result.progress.generation);
    assert.equal(again.exact.generation, again.progress.generation);
  }
  checks.push(
    'restore: newer progress beats an older exact even with lost metadata or clock rollback',
  );
}
{
  const database = new FakeDatabase();
  const older = await playedSession(database);
  const current = openPage(database);
  await current.persistence.restore();
  current.frame(1, 12);
  const winner = await current.flush('hidden');
  const saved = snapshotOf(database);
  older.frame(1, 3);
  const stale = await older.flush('hidden');
  for (const kind of ['exact', 'progress']) {
    assert.equal(winner[kind].ok, true);
    assert.equal(stale[kind].ok, false);
    assert.match(stale[kind].error, /Another page saved/);
  }
  assert.equal(snapshotOf(database), saved);
  const next = openPage(database);
  assert.equal((await next.persistence.restore()).tick, 42);
  checks.push('autosave: concurrent pages cannot reuse a pass number or overwrite a newer pass');
}
{
  const database = new FakeDatabase();
  const world = await playedSession(database);
  world.frame(EXACT_INTERVAL_MS, 30);
  await world.persistence.queue;
  world.frame(1, 30);
  world.sim.save_game = () => {
    throw new Error('Exact capture failed');
  };
  const result = await world.flush('hidden');
  corrupt(database, result.progress.slot);
  const next = openPage(database);
  const outcome = await next.persistence.restore();
  assert.equal(outcome.source, 'resume');
  assert.equal(outcome.tick, 60);
  assert.equal(slot(database, 'quarantine:0').json, garbage);
  checks.push('restore: after bad progress at 90, exact at 60 wins over progress at 30');
}
{
  const database = new FakeDatabase();
  const older = await playedSession(database, { flushes: 2 });
  const page = openPage(database);
  await page.persistence.restore();
  // A collision with the last destination must roll back the entire archive.
  const target = `archive:${page.clock + 1}:progress:${GAME}:1`;
  corrupt(database, target, 'preserved');
  const before = snapshotOf(database);
  await assert.rejects(page.persistence.startNew(), /archive already exists/);
  assert.equal(snapshotOf(database), before);
  assert.equal(page.persistence.status().enabled, false);
  assert.equal((await page.persistence.startNew()).archived.length, 3);
  const archived = snapshotOf(database);
  const stale = await older.flush('pagehide');
  assert.equal(stale.exact.ok, false);
  assert.equal(stale.progress.ok, false);
  assert.equal(snapshotOf(database), archived);
  checks.push('recovery: Start new rolls back a partial archive and fences older tabs');
}
{
  // An unreadable exact slot is quarantined byte for byte and progress restores.
  const database = new FakeDatabase();
  await playedSession(database);
  corrupt(database, 'resume');
  const second = openPage(database);
  const outcome = await second.persistence.restore();
  assert.equal(outcome.source, 'progress');
  const quarantined = slot(database, 'quarantine:0');
  assert.equal(quarantined.json, garbage);
  assert.equal(quarantined.from_slot, 'resume');
  assert.equal(quarantined.reason, 'exact_unreadable');
  assert.equal(quarantined.bytes, garbage.length);
  assert.ok(quarantined.quarantined_at > 0);
  assert.equal(slot(database, 'resume'), undefined, 'the live slot was vacated, not rewritten');
  checks.push(
    'restore: a corrupt exact slot is quarantined with its bytes and progress takes over',
  );
}
{
  // The newest ring entry is corrupt: the next one restores; the bad bytes sit in quarantine.
  const database = new FakeDatabase();
  await playedSession(database, { flushes: 2 });
  database.records.delete(PREFIX + 'resume');
  corrupt(database, `progress:${GAME}:1`);
  const second = openPage(database);
  const outcome = await second.persistence.restore();
  assert.deepEqual([outcome.source, outcome.slot], ['progress', `progress:${GAME}:0`]);
  assert.equal(slot(database, 'quarantine:0').json, garbage);
  assert.equal(slot(database, 'quarantine:0').from_slot, `progress:${GAME}:1`);
  assert.equal(slot(database, `progress:${GAME}:1`), undefined);
  // The next progress write takes the slot after the newest valid entry.
  assert.equal(second.persistence.status().ring_next, 1);
  second.frame(1, 5);
  const result = await second.flush('hidden');
  assert.equal(result.progress.slot, `progress:${GAME}:1`);
  assert.equal(slot(database, 'quarantine:0').json, garbage, 'quarantine is never rewritten');
  checks.push(
    'restore: newest ring entry corrupt -> quarantine:0 holds it, the next entry restores',
  );
}
{
  // Newest first: ring order follows save generation across a wrap.
  const database = new FakeDatabase();
  const world = await playedSession(database, { flushes: 4 });
  const slotsWritten = [];
  for (let index = 0; index < 3; index++) {
    slotsWritten.push(JSON.parse(slot(database, `progress:${GAME}:${index}`).json).data.tick);
  }
  assert.deepEqual(slotsWritten, [120, 60, 90], 'slot 0 was reused by the fourth save');
  database.records.delete(PREFIX + 'resume');
  const second = openPage(database);
  const outcome = await second.persistence.restore();
  assert.equal(
    outcome.slot,
    `progress:${GAME}:0`,
    'the fourth save wrapped to slot 0 and is newest',
  );
  assert.equal(second.sim.seeded, 120);
  assert.ok(world);
  checks.push('restore: the ring rotates 0,1,2,0 and the newest entry is chosen across a wrap');
}
{
  // The page dies after a progress write committed but before its ship-meta transaction:
  // ship-meta still describes the pass before. The ring is ordered by each record's own
  // pass stamp, so the committed newest entry restores (another build, through the ring)
  // and the next write rotates onto the oldest entry, not onto the newest.
  const database = new FakeDatabase();
  const world = await playedSession(database, { flushes: 3, catalog: 'build-A' });
  const ticksOf = (store) =>
    [0, 1, 2].map((index) => JSON.parse(slot(store, `progress:${GAME}:${index}`).json).data.tick);
  assert.deepEqual(ticksOf(database), [30, 60, 90]);
  const committed = [];
  world.persistence.on('progressCommitted', (detail) => committed.push(detail));
  const metaHold = deferred();
  database.holdWhen = (ids) => (ids.includes(`${PREFIX}ship-meta`) ? metaHold : null);
  world.frame(1, 30);
  const flushing = world.flush('hidden');
  await until(() => committed.length === 1, 'the progress write to commit');
  assert.deepEqual(
    {
      slot: committed[0].slot,
      slotIndex: committed[0].slotIndex,
      generation: committed[0].generation,
      tick: committed[0].tick,
    },
    { slot: `progress:${GAME}:0`, slotIndex: 0, generation: 4, tick: 120 },
  );
  assert.equal(typeof committed[0].json, 'string');

  // Process death: only completed transactions survive.
  const survivorOf = () => {
    const survivor = new FakeDatabase();
    survivor.records = new Map(
      [...database.records].map(([id, item]) => [id, structuredClone(item)]),
    );
    return survivor;
  };
  const died = survivorOf();
  for (const record of died.records.values()) record.updated_at = '2025-01-01T00:00:00.000Z';
  assert.deepEqual(ticksOf(died), [120, 60, 90]);
  const lagging = JSON.parse(slot(died, 'ship-meta').json);
  assert.equal(lagging.ring_next, 0, 'ship-meta still describes the pass before');
  assert.equal(lagging.save_generation[`progress:${GAME}:0`], 1);

  const next = openPage(died, { catalog: 'build-B' });
  const outcome = await next.persistence.restore();
  assert.deepEqual([outcome.source, outcome.slot], ['progress', `progress:${GAME}:0`]);
  assert.equal(next.sim.seeded, 120, 'the committed newest progress restores');
  assert.equal(next.persistence.status().ring_next, 1);
  next.frame(1, 5);
  const written = await next.flush('hidden');
  assert.equal(written.progress.slot, `progress:${GAME}:1`, 'the oldest entry is reused');
  assert.deepEqual(ticksOf(died), [120, 5, 90], 'the committed tick-120 progress is kept');

  // The same build resumes the exact slot written first in that pass, and rotates the same way.
  const same = openPage(survivorOf(), { catalog: 'build-A' });
  const resumed = await same.persistence.restore();
  assert.deepEqual([resumed.source, resumed.tick], ['resume', 120]);
  assert.equal(same.persistence.status().ring_next, 1);

  metaHold.resolve();
  database.holdWhen = null;
  await flushing;
  checks.push(
    'restore: after a page dies between progress and ship-meta, the committed newest entry restores and is not overwritten',
  );
}
{
  // A ship-meta whose save_generation is not an object is rebuilt; saving stays on.
  const database = new FakeDatabase();
  await playedSession(database);
  const meta = JSON.parse(slot(database, 'ship-meta').json);
  meta.save_generation = null;
  database.records.get(PREFIX + 'ship-meta').json = JSON.stringify(meta);
  const second = openPage(database);
  const outcome = await second.persistence.restore();
  assert.equal(outcome.storage, undefined, 'the database is not treated as unavailable');
  assert.equal(outcome.source, 'resume');
  assert.equal(second.persistence.status().enabled, true);
  second.frame(1, 5);
  const result = await second.flush('hidden');
  assert.ok(result.exact.ok && result.progress.ok);
  checks.push('restore: an unusable ship-meta is rebuilt and autosave stays on');
}
{
  // A failure with both quarantine slots taken shows recovery and changes nothing.
  const database = new FakeDatabase();
  await playedSession(database, { flushes: 3 });
  database.records.delete(PREFIX + 'resume');
  for (let index = 0; index < 3; index++)
    corrupt(database, `progress:${GAME}:${index}`, `bad${index}`);
  const filler = { id: PREFIX + 'quarantine:0', slot: 'quarantine:0', json: 'old0', reason: 'x' };
  database.records.set(filler.id, filler);
  database.records.set(PREFIX + 'quarantine:1', {
    ...filler,
    id: PREFIX + 'quarantine:1',
    json: 'old1',
  });
  const before = snapshotOf(database);
  const second = openPage(database);
  const events = [];
  second.persistence.on('recovery', (detail) => events.push(detail));
  const outcome = await second.persistence.restore();
  assert.equal(outcome.source, 'recovery');
  assert.equal(snapshotOf(database), before, 'no slot changed');
  assert.equal(events.length, 1);
  assert.equal(events[0].active, true);
  assert.equal(events[0].failures.length, 1);
  const status = second.persistence.status();
  assert.equal(status.enabled, false);
  assert.ok(status.recovery);
  // Autosave stays off.
  const writesBefore = database.readwrite().length;
  second.frame(EXACT_INTERVAL_MS * 7, 1);
  assert.deepEqual(await second.flush('hidden'), { reason: 'hidden', exact: null, progress: null });
  await settle();
  assert.equal(database.readwrite().length, writesBefore);
  checks.push('restore: the third failure shows recovery, no slot changes, autosave stays off');
}
{
  // Failures within one restore fill the quarantine in order, then stop at the third.
  const database = new FakeDatabase();
  await playedSession(database, { flushes: 3 });
  corrupt(database, 'resume', 'bad-exact');
  for (let index = 0; index < 3; index++)
    corrupt(database, `progress:${GAME}:${index}`, `bad${index}`);
  const second = openPage(database);
  const outcome = await second.persistence.restore();
  assert.equal(outcome.source, 'recovery');
  assert.equal(slot(database, 'quarantine:0').json, 'bad-exact');
  assert.equal(slot(database, 'quarantine:1').json, 'bad2', 'newest ring entry first');
  assert.equal(
    slot(database, `progress:${GAME}:1`).json,
    'bad1',
    'the third failure stays in place',
  );
  assert.equal(slot(database, `progress:${GAME}:0`).json, 'bad0', 'and nothing past it is touched');
  assert.equal(slot(database, `progress:${GAME}:2`), undefined);
  assert.equal(names(database).filter((name) => name.startsWith('quarantine:')).length, 2);
  checks.push('restore: quarantine fills in order; no third quarantine slot exists');
}
{
  // Retry re-runs the restore; Export lists everything; Start new keeps everything.
  const database = new FakeDatabase();
  const first = await playedSession(database, { flushes: 3 });
  database.records.delete(PREFIX + 'resume');
  const good = slot(database, `progress:${GAME}:0`);
  for (let index = 0; index < 3; index++)
    corrupt(database, `progress:${GAME}:${index}`, `bad${index}`);
  for (let index = 0; index < 2; index++) {
    const id = `${PREFIX}quarantine:${index}`;
    database.records.set(id, { id, slot: `quarantine:${index}`, json: `old${index}`, reason: 'x' });
  }
  const second = openPage(database);
  const events = [];
  second.persistence.on('recovery', (detail) => events.push(detail.active));
  assert.equal((await second.persistence.restore()).source, 'recovery');
  assert.equal((await second.persistence.retry()).source, 'recovery', 'still failing');

  const exported = await second.persistence.exportRecords();
  const document = JSON.parse(exported.text);
  assert.equal(document.format, 'engine-ship-export');
  assert.equal(document.records.length, exported.count);
  assert.equal(exported.count, database.records.size, 'every record is exported');
  assert.match(exported.name, /^saves-\d{8}T\d{6}\.json$/);

  const originals = [...database.records.values()]
    .filter((item) => item.slot !== 'ship-meta' && item.slot !== 'ship-order')
    .map((item) => item.json);
  const outcome = await second.persistence.startNew();
  assert.equal(outcome.source, 'fresh');
  assert.equal(second.persistence.status().enabled, true);
  assert.equal(second.persistence.status().recovery, null);
  const everything = JSON.stringify([...database.records.values()]);
  for (const json of originals) assert.ok(everything.includes(JSON.stringify(json)), json);
  assert.equal(slot(database, 'quarantine:0').json, 'old0');
  const resolved = JSON.parse(slot(database, 'ship-meta').json).recovery_resolved;
  assert.equal(resolved.archived.length, 3, 'the three failing ring entries were archived');
  assert.equal(names(database).filter((name) => name.startsWith('archive:')).length, 3);
  assert.equal(
    slot(database, `progress:${GAME}:0`),
    undefined,
    'live slots are empty, not overwritten',
  );
  assert.deepEqual(events, [true, true, false], 'shown, shown again by Retry, closed by Start new');
  // Autosave runs again, into the cleared ring.
  second.frame(EXACT_INTERVAL_MS, 1);
  await second.persistence.queue;
  assert.ok(slot(database, 'resume'));

  assert.ok(first && good);
  checks.push(
    'recovery: Retry reruns restore, Export lists every record, Start new keeps all bytes',
  );
}
{
  const database = new FakeDatabase();
  await playedSession(database, { flushes: 1 });
  database.records.delete(PREFIX + 'resume');
  const good = slot(database, `progress:${GAME}:0`).json;
  corrupt(database, `progress:${GAME}:0`, 'bad');
  for (let index = 0; index < 2; index++) {
    const id = `${PREFIX}quarantine:${index}`;
    database.records.set(id, { id, slot: `quarantine:${index}`, json: `old${index}`, reason: 'x' });
  }
  const second = openPage(database);
  assert.equal((await second.persistence.restore()).source, 'recovery');
  // The failing record is repaired in place (as a restored backup would be).
  database.records.set(PREFIX + `progress:${GAME}:0`, {
    ...database.records.get(PREFIX + `progress:${GAME}:0`),
    json: good,
  });
  assert.equal((await second.persistence.retry()).source, 'progress');
  assert.equal(second.persistence.status().enabled, true);
  checks.push('recovery: Retry restores once the record is readable');
}
{
  // A progress envelope of another game: the ring is set aside and the game starts fresh.
  const database = new FakeDatabase();
  const other = await playedSession(database, { flushes: 2 });
  assert.ok(other);
  database.records.delete(PREFIX + 'resume');
  for (let index = 0; index < 2; index++) {
    const id = `${PREFIX}progress:${GAME}:${index}`;
    const save = JSON.parse(database.records.get(id).json);
    save.game_id = 'other.game';
    const json = JSON.stringify(save);
    const revision = createHash('sha256').update(json).digest('hex');
    database.records.set(id, {
      ...database.records.get(id),
      json,
      revision,
      game_id: 'other.game',
    });
  }
  const before = [0, 1].map((index) => slot(database, `progress:${GAME}:${index}`).json);
  const second = openPage(database);
  const events = [];
  second.persistence.on('recovery', (detail) => events.push(detail));
  const outcome = await second.persistence.restore();
  assert.equal(outcome.source, 'fresh');
  assert.deepEqual(events, [], 'a foreign game is not a recovery state');
  const moved = names(database).filter((name) => name.startsWith('foreign:other.game:'));
  assert.equal(moved.length, 2);
  assert.deepEqual(moved.map((name) => slot(database, name).json).sort(), [...before].sort());
  assert.equal(names(database).filter((name) => name.startsWith('quarantine:')).length, 0);
  assert.equal(second.persistence.status().enabled, true);
  checks.push('restore: a foreign game_id moves the ring to foreign:* and starts fresh');
}
{
  // No progress contract: exact only, and the same quarantine and recovery rules.
  const database = new FakeDatabase();
  const world = openPage(database, { gameId: null });
  await world.persistence.restore();
  world.frame(1, 12);
  const flushed = await world.flush('hidden');
  assert.equal(flushed.progress, null);
  assert.ok(flushed.exact.ok);
  assert.ok(!names(database).some((name) => name.startsWith('progress:')));
  const second = openPage(database, { gameId: null });
  assert.equal((await second.persistence.restore()).source, 'resume');
  corrupt(database, 'resume');
  const third = openPage(database, { gameId: null });
  assert.equal((await third.persistence.restore()).source, 'fresh');
  assert.equal(slot(database, 'quarantine:0').json, garbage);
  corrupt(database, 'resume', 'again');
  database.records.set(PREFIX + 'quarantine:1', { id: PREFIX + 'quarantine:1', json: 'x' });
  const fourth = openPage(database, { gameId: null });
  assert.equal((await fourth.persistence.restore()).source, 'recovery');
  checks.push('restore: a game without a progress contract is exact-only but still recovers');
}
{
  // Failures that are not the record's: asset loading never quarantines a good save.
  const database = new FakeDatabase();
  await playedSession(database);
  const page = openPage(database);
  await page.persistence.restore();
  page.fault = Object.assign(new Error('asset fetch failed'), { assetFailure: true });
  await assert.rejects(page.persistence.retry(), /asset fetch failed/);
  assert.equal(names(database).filter((name) => name.startsWith('quarantine:')).length, 0);
  assert.equal(JSON.parse(slot(database, 'resume').json).format, 'engine-save');

  // No usable database (a private window): the game still starts, without saving.
  const offline = new FakeDatabase();
  offline.unavailable = true;
  const unsaved = openPage(offline);
  const outcome = await unsaved.persistence.restore();
  assert.deepEqual([outcome.source, outcome.storage], ['fresh', 'unavailable']);
  assert.equal(unsaved.persistence.status().enabled, false);
  unsaved.frame(EXACT_INTERVAL_MS, 1);
  assert.equal(offline.log.length, 0);
  checks.push('restore: asset failures and a missing database never quarantine or block the game');
}
{
  // IndexedDB reads work but every write fails (EI-260): the game still starts, nothing saves,
  // and no record is touched. The shell used to fail to boot here, on every reload.
  const quota = () =>
    Object.assign(new Error('The quota has been exceeded'), { name: 'QuotaExceededError' });
  const unsaved = async (page, expectation) => {
    const outcome = await page.persistence.restore();
    assert.equal(outcome.storage, 'unavailable');
    assert.match(outcome.error, /quota has been exceeded/);
    assert.equal(page.persistence.status().enabled, false, 'autosave stays off');
    assert.equal(page.persistence.status().recovery, null, 'no recovery screen');
    assert.deepEqual([outcome.source, outcome.slot ?? null], expectation);
    const { tick, state, seeded } = page.sim;
    const attempts = page.database.readwrite().length;
    page.frame(EXACT_INTERVAL_MS, 1);
    assert.deepEqual(await page.persistence.flush('hidden'), {
      reason: 'hidden',
      exact: null,
      progress: null,
    });
    assert.equal(page.database.readwrite().length, attempts, 'nothing is written afterwards');
    return { outcome, tick, state, seeded };
  };
  const failing = (database, options) => {
    const page = openPage(database, options);
    page.database = database;
    return page;
  };

  // A fresh database: the fresh owner stays installed.
  const fresh = new FakeDatabase();
  fresh.failWrites = quota();
  const first = failing(fresh);
  const started = await unsaved(first, ['fresh', null]);
  assert.equal(first.installs, 1, 'one fresh game');
  assert.equal(started.tick, 0);
  assert.equal(fresh.records.size, 0);

  // A played session of the same build: the exact checkpoint is the game that is running.
  const played = new FakeDatabase();
  await playedSession(played, { flushes: 2 });
  played.failWrites = quota();
  const before = snapshotOf(played);
  const second = failing(played);
  const resumed = await unsaved(second, ['resume', 'resume']);
  assert.equal(resumed.outcome.tick, 60);
  assert.equal(resumed.tick, 60);
  assert.equal(resumed.state, expectedState(second, 60), 'the restored state is exact');
  assert.equal(second.installs, 2, 'the fresh owner, then the restored checkpoint');
  assert.equal(snapshotOf(played), before, 'every record is as it was');

  // Another build: progress restores; the superseded copy could not be written.
  const stale = new FakeDatabase();
  await playedSession(stale, { catalog: 'build-A' });
  stale.failWrites = quota();
  const staleBefore = snapshotOf(stale);
  const migrated = failing(stale, { catalog: 'build-B' });
  const progressed = await unsaved(migrated, ['progress', `progress:${GAME}:0`]);
  assert.equal(progressed.seeded, 30, 'the new build resumes from the progress data');
  assert.equal(snapshotOf(stale), staleBefore, 'the old exact slot is still where it was');

  // A failing record that cannot be moved to quarantine stays where it is: the game starts
  // fresh and nothing overwrites the record.
  const damaged = new FakeDatabase();
  await playedSession(damaged);
  corrupt(damaged, 'resume');
  damaged.failWrites = quota();
  const damagedBefore = snapshotOf(damaged);
  const blocked = failing(damaged);
  const none = await blocked.persistence.restore();
  assert.deepEqual([none.source, none.storage], ['fresh', 'unavailable']);
  assert.equal(slot(damaged, 'resume').json, garbage, 'the failing bytes were not overwritten');
  assert.equal(snapshotOf(damaged), damagedBefore);
  assert.equal(blocked.persistence.status().enabled, false);

  // Retry from the recovery screen meets the same fault: it resolves and the screen closes.
  const stuck = new FakeDatabase();
  await playedSession(stuck, { flushes: 1 });
  stuck.records.delete(PREFIX + 'resume');
  const good = slot(stuck, `progress:${GAME}:0`).json;
  corrupt(stuck, `progress:${GAME}:0`, 'bad');
  for (let index = 0; index < 2; index++) {
    const id = `${PREFIX}quarantine:${index}`;
    stuck.records.set(id, { id, slot: `quarantine:${index}`, json: `old${index}`, reason: 'x' });
  }
  const shown = failing(stuck);
  assert.equal((await shown.persistence.restore()).source, 'recovery');
  stuck.records.set(PREFIX + `progress:${GAME}:0`, {
    ...slot(stuck, `progress:${GAME}:0`),
    json: good,
  });
  stuck.failWrites = quota();
  const retried = await shown.persistence.retry();
  assert.deepEqual([retried.source, retried.storage], ['progress', 'unavailable']);
  assert.equal(shown.persistence.status().recovery, null);
  assert.equal(shown.persistence.status().enabled, false);
  checks.push(
    'restore: a storage write fault resolves with the installed game and autosave off, records untouched',
  );
}
{
  // Without crypto.subtle (an insecure origin) no revision can be computed: storage counts as
  // unavailable before any record is read, so a stale exact slot is neither digested nor moved.
  const database = new FakeDatabase();
  await playedSession(database, { catalog: 'build-A' });
  const before = snapshotOf(database);
  const original = Object.getOwnPropertyDescriptor(globalThis, 'crypto');
  Object.defineProperty(globalThis, 'crypto', { value: {}, configurable: true, writable: true });
  try {
    const page = openPage(database, { catalog: 'build-B' });
    const attempts = database.log.length;
    const outcome = await page.persistence.restore();
    assert.deepEqual([outcome.source, outcome.storage], ['fresh', 'unavailable']);
    assert.match(outcome.error, /crypto\.subtle/);
    assert.equal(page.installs, 1);
    assert.equal(page.persistence.status().enabled, false);
    assert.equal(database.log.length, attempts, 'no record was read or written');
    assert.equal(snapshotOf(database), before, 'nothing was quarantined or superseded');
    assert.equal((await page.persistence.retry()).storage, 'unavailable');
  } finally {
    Object.defineProperty(globalThis, 'crypto', original);
  }
  checks.push(
    'restore: a missing crypto.subtle is storage unavailable, before any record is touched',
  );
}
{
  // The exact identity compares what restored_candidate compares.
  const scene = (patch) =>
    exactIdentity({
      format: 'engine-save',
      checkpoint: {
        engine: 'e',
        catalog_hash: 'c',
        scene_revision: 'r',
        scene: { id: 'i', label: 'l' },
        ...patch,
      },
    });
  assert.notDeepEqual(scene({}), scene({ catalog_hash: 'd' }));
  assert.notDeepEqual(scene({}), scene({ scene_revision: 's' }));
  assert.deepEqual(scene({}), scene({ tick: 99, seed: 5 }), 'tick and seed are not identity');
  const session = (patch) =>
    exactIdentity({
      format: 'engine-session-save',
      world_id: 'w',
      world_revision: 'v',
      active_scene: 'a',
      checkpoint: { engine: 'e', catalog_hash: 'c' },
      ...patch,
    });
  assert.notDeepEqual(session({}), session({ world_revision: 'u' }));
  assert.deepEqual(session({}), session({ active_scene: 'b' }), 'the active scene may differ');
  checks.push('identity: scene and session saves compare the fields the runtime compares');
}

// ------------------------------------------------------------------ 3. autosave timing

{
  const database = new FakeDatabase();
  const world = openPage(database, { requireCall: true });
  await world.persistence.restore();
  const saved = () => world.calls.filter((call) => call.startsWith('save_')).length;

  world.frame(EXACT_INTERVAL_MS - 1);
  assert.equal(saved(), 0, '9,999 ms of active time saves nothing');
  world.frame(1);
  assert.deepEqual(
    world.calls.filter((call) => call.startsWith('save_')),
    ['save_game'],
  );
  await world.persistence.queue;
  assert.equal(world.persistence.status().exact.ok, 1);
  assert.equal(world.persistence.status().progress.ok, 0);

  // Paused, hidden and loading frames pass no active time and never move the timers.
  for (let index = 0; index < 100; index++) world.frame(0);
  world.frame(-5);
  world.frame(Number.NaN);
  world.frame(EXACT_INTERVAL_MS - 1);
  assert.equal(world.persistence.status().exact.ok, 1, 'excluded time did not count');
  world.frame(1);
  await world.persistence.queue;
  assert.equal(world.persistence.status().exact.ok, 2);

  // Every 60 s of active time the progress ring is written with the same generation.
  // 20 s have passed; three more exact saves bring it to 50 s.
  const committed = [];
  world.persistence.on('progressCommitted', (detail) => committed.push(detail));
  for (let index = 0; index < 3; index++) {
    world.frame(EXACT_INTERVAL_MS);
    await world.persistence.queue;
  }
  assert.equal(world.persistence.status().progress.ok, 0, 'no progress at 50 s');
  assert.equal(committed.length, 0);
  world.frame(EXACT_INTERVAL_MS);
  await world.persistence.queue;
  assert.equal(world.persistence.status().progress.ok, 1, 'progress at 60 s of active time');
  assert.equal(committed.length, 1);
  const status = world.persistence.status();
  assert.equal(status.exact.last_tick, status.progress.last_tick, 'one pass, one tick');
  const meta = JSON.parse(slot(database, 'ship-meta').json);
  assert.equal(meta.save_generation.resume, meta.save_generation[`progress:${GAME}:0`]);
  assert.equal(PROGRESS_INTERVAL_MS, 6 * EXACT_INTERVAL_MS);
  checks.push('autosave: exact at 10 s, progress at 60 s, paused and hidden time excluded');
}
{
  // A write in flight is never doubled; the timer stays due and the next frame retries.
  const database = new FakeDatabase();
  const world = openPage(database, { requireCall: true });
  await world.persistence.restore();
  database.gate = deferred();
  world.frame(EXACT_INTERVAL_MS);
  world.frame(EXACT_INTERVAL_MS);
  world.frame(EXACT_INTERVAL_MS);
  assert.equal(world.calls.filter((call) => call === 'save_game').length, 1, 'not doubled');
  assert.equal(world.persistence.status().pending, 1);
  database.gate.resolve();
  database.gate = null;
  await world.persistence.queue;
  world.frame(1);
  assert.equal(world.calls.filter((call) => call === 'save_game').length, 2, 'retried once free');
  await world.persistence.queue;

  // Busy (a player operation is replacing the simulation): nothing is captured.
  world.busy = true;
  world.frame(EXACT_INTERVAL_MS * 3);
  assert.equal(world.calls.filter((call) => call === 'save_game').length, 2);
  assert.deepEqual(await world.flush('hidden'), { reason: 'hidden', exact: null, progress: null });
  world.busy = false;
  world.frame(1);
  assert.equal(
    world.calls.filter((call) => call === 'save_game').length,
    3,
    'still due after busy',
  );
  await world.persistence.queue;
  checks.push('autosave: a write in flight is not doubled; a busy player defers it');
}
{
  // The counters report a finished pass, never half of one. A pass is the exact write and then
  // ship-meta; while the second transaction is still open the pass is in flight, so a reader
  // that sees exact.ok advance (the browser check does, as its "write completed" signal) must
  // also see pending at zero.
  const database = new FakeDatabase();
  const world = openPage(database, { requireCall: true });
  await world.persistence.restore();
  const before = database.readwrite().length;
  const metaHold = deferred();
  database.holdWhen = (ids) => (ids.includes(`${PREFIX}ship-meta`) ? metaHold : null);
  world.frame(EXACT_INTERVAL_MS);
  await until(() => database.readwrite().length >= before + 2, 'the ship-meta transaction');
  for (let turn = 0; turn < 5; turn++) await settle();
  assert.ok(slot(database, 'resume'), 'the exact record completed');
  const metaOf = () => JSON.parse(slot(database, 'ship-meta').json);
  assert.equal(metaOf().save_generation.resume, undefined, 'ship-meta is still being written');
  let held = world.persistence.status();
  assert.equal(held.pending, 1, 'the pass is still in flight');
  assert.equal(held.exact.ok, 0, 'exact.ok does not advance before the pass finished');
  assert.equal(held.exact.last_tick, null);
  metaHold.resolve();
  database.holdWhen = null;
  await until(() => world.persistence.status().exact.ok >= 1, 'the pass to publish');
  held = world.persistence.status();
  assert.equal(held.pending, 0, 'exact.ok and pending change together');
  assert.equal(held.exact.ok, 1);
  assert.ok(
    metaOf().save_generation.resume >= 1,
    'ship-meta was written before the pass published',
  );
  assert.ok(held.exact.last_ms >= 0 && held.exact.last_tick === world.sim.tick);
  checks.push('autosave: exact.ok is published with the finished pass, so pending is zero then');
}
{
  // flush: captures now, resolves at oncomplete, orders behind a write in flight, and
  // fires progressCommitted only once the progress transaction completed.
  const database = new FakeDatabase();
  const world = openPage(database, { requireCall: true });
  await world.persistence.restore();
  world.frame(1, 40);
  const committed = [];
  world.persistence.on('progressCommitted', (detail) => committed.push(detail));
  database.gate = deferred();
  let resolved = null;
  const flushing = world.flush('hidden').then((result) => {
    resolved = result;
  });
  assert.deepEqual(
    world.calls.filter((call) => call.startsWith('save_')),
    ['save_game', 'save_progress'],
    'both are serialized immediately',
  );
  world.frame(1, 10);
  const second = world.flush('pagehide');
  await settle();
  await settle();
  assert.equal(resolved, null, 'not resolved before oncomplete');
  assert.deepEqual(committed, [], 'not committed before oncomplete');
  database.gate.resolve();
  database.gate = null;
  await flushing;
  const result = await second;
  assert.ok(resolved.exact.ok && resolved.progress.ok);
  assert.ok(result.exact.ok && result.progress.ok);
  assert.equal(committed.length, 2);
  assert.deepEqual(
    committed.map((entry) => [entry.slot, entry.tick]),
    [
      [`progress:${GAME}:0`, 40],
      [`progress:${GAME}:1`, 50],
    ],
  );
  assert.ok(committed[1].generation > committed[0].generation);
  assert.ok(resolved.exact.ms >= 0 && Number.isFinite(resolved.progress.ms));
  // Exact and progress of one flush share a generation, so a reload restores exactly.
  const meta = JSON.parse(slot(database, 'ship-meta').json);
  assert.equal(meta.save_generation.resume, meta.save_generation[`progress:${GAME}:1`]);
  assert.equal(meta.ring_next, 2);
  // Flushing before restore, or after a recovery, does nothing.
  const idle = openPage(new FakeDatabase());
  assert.deepEqual(await idle.persistence.flush('hidden'), {
    reason: 'hidden',
    exact: null,
    progress: null,
  });
  checks.push('flush: serialized at once, resolves at oncomplete, commits progress after it');
}
{
  // A failing write is reported, not thrown, and never reaches progressCommitted.
  const database = new FakeDatabase();
  const world = openPage(database);
  await world.persistence.restore();
  world.sim.save_progress = () => {
    throw new Error('progress capture is unavailable here');
  };
  const failures = [];
  const committed = [];
  world.persistence.on('saveFailed', (detail) => failures.push(detail));
  world.persistence.on('progressCommitted', (detail) => committed.push(detail));
  const result = await world.flush('hidden');
  assert.ok(result.exact.ok);
  assert.equal(result.progress.ok, false);
  assert.match(result.progress.error, /unavailable here/);
  assert.equal(failures.length, 1);
  assert.equal(committed.length, 0);
  assert.equal(world.persistence.status().progress.failed, 1);
  checks.push('flush: a capture failure is a result and an event, never an exception');
}
{
  // Ring rotation never overwrites a record it cannot read: it is set aside first.
  const database = new FakeDatabase();
  const world = await playedSession(database, { flushes: 3 });
  corrupt(database, `progress:${GAME}:0`, 'unexamined');
  world.frame(1, 3);
  const result = await world.flush('hidden');
  assert.equal(result.progress.slot, `progress:${GAME}:0`);
  assert.equal(slot(database, 'quarantine:0').json, 'unexamined');
  assert.ok(JSON.parse(slot(database, `progress:${GAME}:0`).json).data);
  checks.push('autosave: rotation sets an unreadable ring slot aside before reusing it');
}
{
  // Count UTF-8 bytes, not UTF-16 code units. A valid envelope that exceeds
  // the revision limit must be preserved without stopping ring rotation.
  const database = new FakeDatabase();
  const world = await playedSession(database, { flushes: 3 });
  const name = `progress:${GAME}:0`;
  const oversized = JSON.stringify({
    ...JSON.parse(slot(database, name).json),
    label: '界'.repeat(350_000),
  });
  corrupt(database, name, oversized);
  world.frame(1, 3);
  assert.equal((await world.flush('hidden')).progress.slot, name);
  assert.equal(slot(database, 'quarantine:0').json, oversized);
  assert.equal((await world.flush('hidden')).progress.slot, `progress:${GAME}:1`);
  checks.push('autosave: oversized progress is preserved and the ring advances');
}

// ------------------------------------------------------------------ 4. determinism

{
  // Saves run between ticks and only read: the replay hash is the same with autosave on or off.
  const run = async (withSaves) => {
    const database = new FakeDatabase();
    const world = openPage(database, { requireCall: true });
    await world.persistence.restore();
    if (!withSaves) world.persistence.enabled = false;
    for (let frame = 0; frame < 7200; frame++) {
      world.frame(1000 / 60);
      // Let the writes of the last 10 s finish, as the real event loop would between frames.
      if (frame % 600 === 599) await world.persistence.queue;
    }
    await world.persistence.queue;
    return {
      tick: world.sim.tick,
      state: world.sim.state,
      saves: world.calls.filter((call) => call === 'save_game').length,
    };
  };
  const on = await run(true);
  const off = await run(false);
  assert.equal(on.tick, off.tick);
  assert.equal(on.state, off.state, 'the replay hash does not depend on autosave');
  assert.ok(on.saves >= 11, `autosave ran ${on.saves} times in two minutes`);
  assert.equal(off.saves, 0);
  checks.push('determinism: the replay hash with autosave on equals the hash with it off');
}

// ------------------------------------------------------------------ 5. the ship chrome

class Target {
  constructor() {
    this.listeners = new Map();
  }
  addEventListener(type, callback) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(callback);
  }
  emit(type, event = {}) {
    for (const callback of this.listeners.get(type) ?? []) callback({ type, ...event });
  }
}
class Element extends Target {
  constructor(id) {
    super();
    this.id = id;
    this.hidden = false;
    this.disabled = false;
    this.textContent = '';
    this.focused = false;
    this.children = [];
  }
  focus() {
    this.focused = true;
  }
  append(child) {
    this.children.push(child);
  }
}

function makeChrome() {
  const ids = ['splash', 'splash-label', 'fatal', 'fatal-message', 'fatal-restart', 'recovery'];
  ids.push(
    'recovery-message',
    'recovery-status',
    'recovery-retry',
    'recovery-export',
    'recovery-new',
  );
  const elements = new Map(ids.map((id) => [id, new Element(id)]));
  elements.get('fatal').hidden = true;
  elements.get('recovery').hidden = true;
  const document = new Target();
  document.hidden = false;
  document.getElementById = (id) => elements.get(id) ?? null;
  document.createElement = () => {
    const link = new Element('link');
    link.clicks = [];
    link.click = () => link.clicks.push({ href: link.href, download: link.download });
    link.remove = () => {};
    return link;
  };
  const platform = new Target();
  const timers = [];
  Object.assign(platform, {
    document,
    elements,
    timers,
    devicePixelRatio: 1,
    navigator: { userActivation: { hasBeenActive: true } },
    reloads: 0,
    location: {
      reload() {
        platform.reloads++;
      },
    },
    history: { state: null, pushState() {}, back() {} },
    matchMedia: () => new Target(),
    ResizeObserver: class {
      observe() {}
    },
    Blob: class {
      constructor(parts, options) {
        this.parts = parts;
        this.type = options.type;
      }
    },
    URL: {
      revoked: [],
      createObjectURL: (blob) => `blob:${blob.parts.join('').length}`,
      revokeObjectURL(url) {
        platform.URL.revoked.push(url);
      },
    },
    setTimeout: (callback, delay) => timers.push({ callback, delay }),
  });
  const ready = deferred();
  const firstFrame = deferred();
  const canvas = { width: 1, height: 1, getBoundingClientRect: () => ({ width: 1, height: 1 }) };
  const host = { projectWorldPoints: () => [] };
  const api = {
    canvas,
    uiRoot: { getBoundingClientRect: () => ({}), clientWidth: 1, clientHeight: 1 },
    host,
    ready: ready.promise,
    firstFrame: firstFrame.promise,
    audio: { unlock() {}, stop() {} },
    uiConsumesBack: () => false,
    sendBack() {},
    display: { limit: () => 0, apply() {} },
  };
  return { api, platform, elements, firstFrame };
}

{
  // The recovery screen follows the persistence event and drives its three actions.
  const database = new FakeDatabase();
  await playedSession(database, { flushes: 1 });
  database.records.delete(PREFIX + 'resume');
  corrupt(database, `progress:${GAME}:0`, 'bad');
  for (let index = 0; index < 2; index++) {
    const id = `${PREFIX}quarantine:${index}`;
    database.records.set(id, { id, slot: `quarantine:${index}`, json: `old${index}`, reason: 'x' });
  }
  const page = openPage(database);
  const { api, platform, elements } = makeChrome();
  api.persistence = page.persistence;
  mountShip(api, platform);
  const panel = elements.get('recovery');
  assert.equal(panel.hidden, true);
  assert.equal((await page.persistence.restore()).source, 'recovery');
  assert.equal(panel.hidden, false);
  assert.match(
    elements.get('recovery-message').textContent,
    /1 saved record could not be restored/,
  );
  assert.equal(elements.get('recovery-retry').focused, true);
  assert.equal(elements.get('splash').hidden, true);

  const status = elements.get('recovery-status');
  elements.get('recovery-retry').emit('click');
  await until(() => status.textContent !== '', 'Retry');
  assert.equal(panel.hidden, false, 'Retry fails again and the screen stays');
  assert.match(status.textContent, /still cannot be restored/);

  elements.get('recovery-export').emit('click');
  await until(() => /Exported/.test(status.textContent), 'Export');
  const exported = [...elements.get('recovery').children][0];
  assert.match(exported.download, /^saves-\d{8}T\d{6}\.json$/);
  assert.equal(exported.clicks.length, 1, 'the link is clicked once');
  assert.match(elements.get('recovery-status').textContent, /Exported \d+ records/);
  platform.timers.at(-1).callback();
  assert.equal(platform.URL.revoked.length, 1);

  elements.get('recovery-new').emit('click');
  await until(() => panel.hidden, 'Start new');
  await until(() => !elements.get('recovery-new').disabled, 'the buttons');
  assert.equal(panel.hidden, true, 'Start new closes the screen');
  assert.equal(page.persistence.status().enabled, true);
  assert.equal(elements.get('recovery-retry').disabled, false, 'buttons come back');
  checks.push('chrome: the recovery screen shows and runs Retry, Export and Start new');
}
{
  // The fatal Restart makes the last save current, within a bound, before reloading.
  const database = new FakeDatabase();
  const page = openPage(database);
  await page.persistence.restore();
  page.frame(1, 20);
  const { api, platform, elements } = makeChrome();
  api.persistence = page.persistence;
  mountShip(api, platform);
  database.gate = deferred();
  elements.get('fatal-restart').emit('click');
  elements.get('fatal-restart').emit('click');
  await settle();
  assert.equal(platform.reloads, 0, 'the saves are still completing');
  database.gate.resolve();
  database.gate = null;
  await until(() => platform.reloads > 0, 'the reload');
  assert.equal(platform.reloads, 1, 'reloads once, after the saves');
  assert.equal(JSON.parse(slot(database, 'resume').json).checkpoint.tick, 20);

  // A save that never completes cannot keep the player on the fatal screen.
  const stuck = makeChrome();
  stuck.api.persistence = { flush: () => new Promise(() => {}), on() {} };
  mountShip(stuck.api, stuck.platform);
  stuck.elements.get('fatal-restart').emit('click');
  await settle();
  assert.equal(stuck.platform.reloads, 0);
  assert.equal(stuck.platform.timers[0].delay, 1500);
  stuck.platform.timers[0].callback();
  await settle();
  assert.equal(stuck.platform.reloads, 1);
  checks.push('chrome: the fatal Restart flushes, with a time bound, then reloads');
}
{
  // After a Wasm trap (panic=abort) the simulation stays mutably borrowed and every later call
  // on it throws synchronously. The saves cannot be made current, but Restart still reloads
  // into the last completed save, and the hidden and pagehide flushes do not throw.
  // An unhandled rejection anywhere here fails the whole check (the handler at the top).
  const database = new FakeDatabase();
  const page = await playedSession(database, { flushes: 1 });
  page.frame(1, 5);
  const saved = slot(database, 'resume').json;
  for (const name of Object.getOwnPropertyNames(FakeSimulation.prototype)) {
    if (name === 'constructor') continue;
    page.sim[name] = () => {
      throw new Error('recursive use of an object detected which would lead to unsafe aliasing');
    };
  }
  const { api, platform, elements } = makeChrome();
  api.persistence = page.persistence;
  const chrome = mountShip(api, platform);
  chrome.fatal(new Error('RuntimeError: unreachable'));
  assert.equal(elements.get('fatal').hidden, false);

  for (const reason of ['hidden', 'pagehide']) {
    let flushed;
    assert.doesNotThrow(() => {
      flushed = page.persistence.flush(reason);
    }, `flush('${reason}') on a trapped simulation`);
    const result = await flushed;
    assert.equal(result.reason, reason);
    assert.equal(result.exact, null);
    assert.equal(result.progress, null);
    assert.match(result.error, /recursive use of an object/);
  }
  assert.doesNotThrow(() => page.persistence.tick(EXACT_INTERVAL_MS), 'an autosave pass');

  elements.get('fatal-restart').emit('click');
  elements.get('fatal-restart').emit('click');
  await until(() => platform.reloads > 0, 'the reload after a failed flush');
  for (let turn = 0; turn < 5; turn++) await settle();
  assert.equal(platform.reloads, 1, 'reloads exactly once');
  assert.equal(slot(database, 'resume').json, saved, 'the last completed save is kept');
  assert.equal(page.persistence.status().pending, 0, 'no pass was left in flight');

  // Whatever a persistence does, a flush that throws or rejects never keeps the player here.
  for (const flush of [
    () => {
      throw new Error('thrown');
    },
    () => Promise.reject(new Error('rejected')),
  ]) {
    const other = makeChrome();
    other.api.persistence = { flush, on() {} };
    mountShip(other.api, other.platform);
    other.elements.get('fatal-restart').emit('click');
    other.elements.get('fatal-restart').emit('click');
    await until(() => other.platform.reloads > 0, 'the reload');
    await settle();
    assert.equal(other.platform.reloads, 1);
  }
  checks.push('chrome: Restart reloads once after a Wasm trap, and no flush throws');
}
{
  // PS-8 / EI-438: ShipPersistence emits restorableSlots after restore/startNew,
  // progressCommitted with slotIndex + json after durable progress writes (never exact),
  // and slotRetired only after moving a ring slot to quarantine or archive.
  const database = new FakeDatabase();
  const first = openPage(database);
  const committed = [];
  const restorable = [];
  first.persistence.on('progressCommitted', (detail) => committed.push(detail));
  first.persistence.on('restorableSlots', (detail) => restorable.push(detail.slots));
  await first.persistence.restore();
  assert.deepEqual(restorable, [[]], 'fresh restore reports empty restorable ring');
  first.frame(EXACT_INTERVAL_MS, 5);
  await first.persistence.queue;
  assert.equal(committed.length, 0, 'exact-only autosave never fires progressCommitted');
  await first.flush('platform');
  assert.equal(committed.length, 1);
  assert.equal(committed[0].slotIndex, 0);
  assert.equal(typeof committed[0].json, 'string');

  const second = openPage(database);
  const secondRestorable = [];
  const retired = [];
  second.persistence.on('restorableSlots', (detail) => secondRestorable.push(detail.slots));
  second.persistence.on('slotRetired', (detail) => retired.push(detail.slotIndex));
  await second.persistence.restore();
  assert.equal(secondRestorable.length, 1);
  assert.equal(secondRestorable[0].length, 1);
  assert.equal(secondRestorable[0][0].slot, 0);
  assert.equal(secondRestorable[0][0].json, committed[0].json);

  // Live overwrite of an unreadable ring slot emits slotRetired after moving it aside.
  corrupt(database, `progress:${GAME}:1`, 'corrupt-live');
  second.frame(1, 5);
  await second.flush('platform');
  assert.deepEqual(retired, [1], 'live unreadable ring slot emits slotRetired');

  // Start new replaces the restorable set atomically via arm() (no premature per-slot retire).
  retired.length = 0;
  await second.persistence.startNew();
  assert.deepEqual(
    retired,
    [],
    'startNew reports empty restorableSlots instead of per-slot retire',
  );
  assert.deepEqual(secondRestorable.at(-1), []);
  checks.push(
    'PS-8: persistence emits restorableSlots, progressCommitted(slotIndex,json) and slotRetired',
  );
}

console.log(JSON.stringify({ ok: true, checks }, null, 2));
