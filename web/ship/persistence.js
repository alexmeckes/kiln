// Persistence for the shipping web player: restore on boot, autosave while playing, and a
// quarantine for records that fail. player.js owns the runtime (clock, stepping, install);
// this module owns only what is stored where, and when. It never steps, never touches the
// clock and never changes simulation state: saves only read the simulation, between ticks.
//
// Storage layout, in the `rust-engine-saves` database under the project key `ship:<app_id>`
// (every name below is appended to that prefix):
//
//   resume                      the exact checkpoint, simulation.save_game('resume')
//   progress:<game_id>:0..2     a ring of durable progress envelopes (ProgressSlots), newest
//                               by the pass stamped beside the bytes (legacy: updated_at)
//   quarantine:0..1             records that failed, kept byte for byte and never deleted
//   foreign:<game_id>:<n>       a ring that belonged to another game
//   superseded:<build>          the exact slot of an older build, one copy per build
//   archive:<time>:<slot>       records set aside by Start new
//   ship-order                  last committed pass, advanced with the first successful write
//   ship-meta                   save_generation per slot, ring_next, build_id, recovery_resolved
//
// Restore order (docs/mobile-hosts.md "Saves across updates"): the exact slot when it was
// written by this build and is not older than the newest progress; else the newest progress
// entry that prepares and reconstructs; else a fresh game. A record that fails moves to a
// free quarantine slot and the next candidate is tried. When a record fails and both
// quarantine slots are taken, nothing more is moved: restore reports `recovery`, autosave
// stays off and the shell shows Retry, Export and Start new.
//
// Storage is never a reason for the game not to start. If IndexedDB cannot be read or written
// (a private window, blocked site data, a full quota) or crypto.subtle is missing (an insecure
// origin), restore and retry still resolve, with the game already installed (the restored
// candidate if the fault came after it was installed, else the fresh game), `storage:
// 'unavailable'` and the error, and autosave stays off for the session so that no record is
// overwritten unexamined. Only faults outside storage (a candidate's assets, a committed
// install, an abort) reject, because they say something about the runtime, not the records.
//
// Constructor options:
//   simulation()   the current WasmSimulation, or null before the first install
//   prepare(json, preparationHash)  player.js prepareSimulation: a candidate for (null, null)
//                  the fresh game, (json, null) an exact save, (json, hash) durable progress
//   install(prepared)  player.js installSimulation, synchronous
//   operate(run)   player.js playerOperation: restore and Start new run as one player operation
//   canSave()      false while a player operation is replacing the simulation
//   saves()        the SaveSlots for `ship:<app_id>`: new SaveSlots('ship', appId)
//   progress(gameId)  a ProgressSlots for that game under the same prefix:
//                  new ProgressSlots(`ship:${appId}`, gameId)
//   now()          epoch milliseconds, for stamps and latency only; timers use tick(activeMs)
//   appId(), buildId()  the export's identity, for ship-meta and the export file name
//
// saves, progress, appId and buildId are functions because the project key and the game id
// exist only after the manifest and the first simulation.
import { MAX_PROGRESS_BYTES, progressRevision } from '../progress-storage.js';

export const EXACT_INTERVAL_MS = 10_000;
export const PROGRESS_INTERVAL_MS = 60_000;
export const RING_SIZE = 3;
export const QUARANTINE_SLOTS = 2;

const EXACT = 'resume';
const META = 'ship-meta';
const ORDER = 'ship-order';
const SAVE_FORMATS = ['engine-save', 'engine-session-save'];
const PROGRESS_FORMAT = 'engine-progress-save';
const PROGRESS_LABEL = 'Autosave';
const DETAIL_LIMIT = 300;
const REASON_EXACT_MISMATCH = 'exact_mismatch';
// Thrown inside a restore when a record fails and both quarantine slots are taken.
const NEEDS_RECOVERY = new Error('Both quarantine slots are taken');

const ringName = (gameId, index) => `progress:${gameId}:${index}`;
const quarantineName = (index) => `quarantine:${index}`;

function describe(error) {
  return String(error?.message || error).slice(0, DETAIL_LIMIT);
}

function parseObject(text) {
  if (typeof text !== 'string') return null;
  try {
    const value = JSON.parse(text);
    return value && typeof value === 'object' ? value : null;
  } catch {
    return null;
  }
}

function byteLength(text) {
  return typeof text === 'string' ? new TextEncoder().encode(text).length : 0;
}

/**
 * What must match for an exact save to belong to this build. These are the fields
 * restored_candidate and the session restore compare; the rest of the save is checked by
 * saved_candidate itself. A save of another build differs here and is superseded, not corrupt.
 */
export function exactIdentity(save) {
  const checkpoint = save.checkpoint ?? {};
  if (save.format === 'engine-session-save') {
    return [
      save.format,
      save.world_id,
      save.world_revision,
      checkpoint.engine,
      checkpoint.catalog_hash,
    ];
  }
  const scene = checkpoint.scene ?? {};
  return [
    save.format,
    checkpoint.engine,
    checkpoint.catalog_hash,
    checkpoint.scene_revision,
    scene.id,
    scene.label,
  ];
}

function sameIdentity(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

// A stored game is a flat record of primitive fields, including the complete JSON text.
// Fail closed on unrecognized structured values instead of deleting data we cannot compare.
function sameRecord(current, observed) {
  return (
    current &&
    Object.keys(current).length === Object.keys(observed).length &&
    Object.keys(observed).every(
      (key) => Object.hasOwn(current, key) && Object.is(current[key], observed[key]),
    )
  );
}

function generation(value) {
  return Number.isSafeInteger(value) && value > 0 ? value : 0;
}

/** Raw records under the project prefix, in the shape SaveSlots stores them. */
class Records {
  constructor(saves) {
    this.saves = saves;
  }
  id(name) {
    return this.saves.prefix + name;
  }
  async get(name) {
    const id = this.id(name);
    return (await this.saves.operation('readonly', (store) => store.get(id))) ?? null;
  }
  async all() {
    const prefix = this.saves.prefix;
    const items = await this.saves.operation('readonly', (store) => store.getAll());
    return items.filter((item) => typeof item?.id === 'string' && item.id.startsWith(prefix));
  }
  async observeOrder() {
    this.order = generation((await this.get(ORDER))?.generation);
    return this.order;
  }

  // All writes check the same app-wide sequence. A stale tab must reload and
  // inspect the winner's saves before it may rotate a ring or replace a checkpoint.
  update(keys, change) {
    return this.saves.update([this.id(ORDER), ...keys], (store, order, ...records) => {
      if (generation(order?.generation) !== this.order) {
        throw new Error('Another page saved this game. Reload to resume its progress.');
      }
      return change(store, ...records);
    });
  }

  // Both save kinds share a pass. The first successful write advances the
  // sequence in its own transaction, even if the other save or ship-meta fails.
  pass(number) {
    return {
      put: async (item, check) => {
        const keys = check ? [item.id] : [];
        await this.update(keys, (store, current) => {
          check?.(current);
          this.advance(store, number);
          store.put({ ...item, ship_generation: number });
        });
        this.order = number;
      },
    };
  }

  advance(store, number) {
    if (!generation(number) || number < this.order) throw new Error('Invalid save order');
    if (number !== this.order) {
      store.put({ id: this.id(ORDER), slot: ORDER, generation: number });
    }
  }

  putMeta(fields) {
    return this.update([], (store) => {
      store.put({ id: this.id(META), slot: META, ...fields });
    });
  }

  // Compare every inspected source and choose unoccupied destinations inside
  // the transaction that makes the copies. A group moves in full or not at all.
  async park(entries, { copy = false, optional = false, advance = null } = {}) {
    const keys = entries.flatMap(({ name, targets }) => [name, ...targets]);
    const parked = await this.update(
      keys.map((key) => this.id(key)),
      (store, ...records) => {
        const destinations = [];
        for (const { name, item, targets, fields } of entries) {
          const current = records.shift();
          const occupied = records.splice(0, targets.length);
          if (!sameRecord(current, item)) throw new Error('Save changed during recovery');
          const target = targets.find((_, index) => occupied[index] === undefined);
          if (!target) {
            if (optional) continue;
            throw new Error('Save archive already exists');
          }
          store.put({ id: this.id(target), slot: target, ...fields });
          if (!copy) store.delete(this.id(name));
          destinations.push(target);
        }
        if (advance !== null) this.advance(store, advance);
        return destinations;
      },
    );
    if (advance !== null) this.order = advance;
    return parked;
  }
}

/** How a record is kept when it is set aside: its bytes are never altered. */
function parkedFields(kind, name, item, reason, detail, now) {
  const { json, id: _id, slot: _slot, ...original } = item;
  return {
    kind,
    reason,
    detail,
    from_slot: name,
    quarantined_at: now,
    bytes: byteLength(json),
    json: typeof json === 'string' ? json : null,
    // A record whose json is not even a string is kept whole.
    original: typeof json === 'string' ? original : item,
  };
}

function newMeta(buildId) {
  return {
    format: 'engine-ship-meta',
    version: 1,
    build_id: buildId ?? null,
    save_generation: {},
    ring_next: 0,
    recovery_resolved: null,
  };
}

export class ShipPersistence {
  constructor(options) {
    this.simulation = options.simulation;
    this.prepare = options.prepare;
    this.install = options.install;
    this.operate = options.operate ?? ((run) => run());
    this.canSave = options.canSave ?? (() => true);
    this.openSaves = options.saves;
    this.openProgress = options.progress;
    this.now = options.now ?? Date.now;
    this.openBuildId = options.buildId ?? (() => null);
    this.openAppId = options.appId ?? (() => 'game');

    this.saves = null;
    this.records = null;
    this.progressSlots = null;
    this.gameId = null;
    this.identity = null;
    this.meta = newMeta(null);
    this.generation = 0;
    this.ringNext = 0;

    this.enabled = false;
    this.sessionGeneration = 0;
    this.recovery = null;
    this.outcome = null;
    this.busy = false;
    this.exactMs = 0;
    this.progressMs = 0;
    this.queue = Promise.resolve();
    this.pending = 0;
    this.listeners = new Map();
    this.stats = { exact: newStats(), progress: newStats() };
  }

  /** Subscribe to 'restorableSlots', 'progressCommitted', 'slotRetired', 'recovery' or 'saveFailed'. Returns an unsubscribe. */
  on(type, handler) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type).add(handler);
    return () => this.listeners.get(type).delete(handler);
  }

  emit(type, detail) {
    for (const handler of this.listeners.get(type) ?? []) {
      try {
        handler(detail);
      } catch {
        // A subscriber's fault must not stop a save or a restore.
      }
    }
  }

  status() {
    return {
      enabled: this.enabled,
      source: this.outcome?.source ?? null,
      slot: this.outcome?.slot ?? null,
      restored_tick: this.outcome?.tick ?? null,
      recovery: this.recovery,
      generation: this.generation,
      ring_next: this.ringNext,
      pending: this.pending,
      game_id: this.gameId,
      exact: { ...this.stats.exact },
      progress: { ...this.stats.progress },
    };
  }

  /** The stores open on first use: the project key exists only once the manifest has loaded. */
  storage() {
    if (!this.records) {
      this.saves = this.openSaves();
      this.records = new Records(this.saves);
    }
    return this.records;
  }

  // ---------------------------------------------------------------- restore

  /**
   * Boot, and Retry: install the best saved game, or a fresh one.
   * Resolves { source: 'resume' | 'progress' | 'fresh' | 'recovery', slot?, tick? }, plus
   * `storage: 'unavailable'` and `error` when storage faulted and autosave stays off. It
   * rejects only for faults outside storage (see the header).
   */
  async restore() {
    this.claim();
    let outcome = null;
    try {
      await this.operate(async () => {
        outcome = await this.restoreInside();
        return outcome.source !== 'recovery';
      });
    } finally {
      this.busy = false;
    }
    return outcome;
  }

  claim() {
    if (this.busy) throw new Error('Persistence is already restoring');
    this.busy = true;
  }

  async restoreInside() {
    this.enabled = false;
    this.sessionGeneration++;
    await this.queue;
    // Revisions are SHA-256 digests: without crypto.subtle no record can be checked or written.
    let fault = globalThis.crypto?.subtle
      ? null
      : new Error('crypto.subtle is missing: saves need a secure origin');
    if (!fault) {
      try {
        await this.loadMeta(this.storage());
      } catch (error) {
        fault = error;
      }
    }
    const owner = await this.ensureOwner();
    if (fault) return this.storageUnavailable(fault);
    this.gameId = parseObject(owner.progress_catalog_json?.())?.game_id ?? null;
    this.progressSlots = null;

    const attempt = { failures: [], restored: null };
    try {
      return await this.restoreFromStore(owner, attempt);
    } catch (error) {
      if (error === NEEDS_RECOVERY) return this.recoveryOutcome(attempt.failures);
      rethrowHostFault(error);
      // A read or write failed, or bookkeeping did: keep what is installed and do not save.
      return this.storageUnavailable(error, attempt);
    }
  }

  /** Play on without saving: the installed game (restored or fresh), autosave off. */
  storageUnavailable(error, { failures = [], restored = null } = {}) {
    this.enabled = false;
    this.settleRecovery(null);
    this.outcome = {
      ...(restored ?? { source: 'fresh' }),
      quarantined: failures.map((entry) => entry.quarantine).filter(Boolean),
      storage: 'unavailable',
      error: describe(error),
    };
    return this.outcome;
  }

  async restoreFromStore(owner, attempt) {
    const { failures } = attempt;
    const exact = await this.records.get(EXACT);
    const ring = this.gameId ? await this.readRing() : [];
    const verdict = exact ? await this.classifyExact(owner, exact) : {};
    if (verdict.failure) await this.reject(failures, EXACT, exact, verdict.failure, verdict.detail);
    const usableExact = verdict.compatible ? exact : null;
    // The committed records survive a crash before ship-meta. An exact save wins
    // a tie only within its own pass. Keep the legacy ranking for unstamped games.
    this.observeGeneration(EXACT, exact);
    for (const { name, item } of ring) this.observeGeneration(name, item);
    const exactGeneration = this.generationOf(EXACT);
    const newestRing = Math.max(0, ...ring.map(({ name }) => this.generationOf(name)));
    const exactFirst = usableExact && exactGeneration >= newestRing;

    let restored = null;
    if (exactFirst) restored = await this.tryExact(exact, failures);
    restored ??= await this.tryRing(ring, failures, exactFirst ? null : usableExact);
    // Installed from here on: a later storage fault keeps this game.
    attempt.restored = restored;

    const outcome = restored ?? { source: 'fresh' };
    // Something is installed and nothing awaits the player's choice: leave recovery.
    this.settleRecovery(null);
    if (verdict.stale) await this.keepSuperseded(exact, verdict.identity);
    outcome.quarantined = failures.map((entry) => entry.quarantine);
    await this.arm(outcome);
    return outcome;
  }

  /** The fresh game is the owner every candidate is validated against. */
  async ensureOwner() {
    if (!this.simulation()) this.install(await this.prepare(null, null));
    return this.simulation();
  }

  async loadMeta(records) {
    const order = await records.observeOrder();
    const stored = await records.get(META);
    const meta = parseObject(stored?.json);
    const usable =
      meta?.format === 'engine-ship-meta' &&
      Boolean(meta.save_generation) &&
      typeof meta.save_generation === 'object' &&
      !Array.isArray(meta.save_generation);
    // Meta is bookkeeping: an unreadable copy is rebuilt, never a reason to stop restoring.
    this.meta = usable ? { ...newMeta(null), ...meta } : newMeta(null);
    this.meta.build_id = this.openBuildId();
    this.generation = Object.values(this.meta.save_generation).reduce(
      (max, value) => Math.max(max, generation(value)),
      order,
    );
  }

  observeGeneration(name, item) {
    const stamped = generation(item?.ship_generation);
    if (stamped) {
      this.generation = Math.max(this.generation, stamped);
      this.meta.save_generation[name] = stamped;
    }
  }

  generationOf(name) {
    return generation(this.meta.save_generation[name]);
  }

  // Stamped passes survive equal timestamps, clock changes and lost ship-meta.
  // Older exports used the saved time, then metadata and ring position.
  async readRing() {
    const entries = [];
    for (let index = 0; index < RING_SIZE; index++) {
      const name = ringName(this.gameId, index);
      const item = await this.records.get(name);
      if (item) entries.push({ name, index, item, savedAt: Date.parse(item.updated_at) || 0 });
    }
    const distance = (entry) => (this.meta.ring_next - 1 - entry.index + RING_SIZE) % RING_SIZE;
    return entries.sort((a, b) => {
      const byPass = generation(b.item.ship_generation) - generation(a.item.ship_generation);
      if (byPass) return byPass;
      const byTime = b.savedAt - a.savedAt;
      if (byTime) return byTime;
      const byGeneration = this.generationOf(b.name) - this.generationOf(a.name);
      return byGeneration || distance(a) - distance(b);
    });
  }

  /**
   * An exact record is compatible (same build), stale (another build: superseded, not a
   * failure) or failing (unreadable or not a save).
   */
  async classifyExact(owner, item) {
    const save = parseObject(item.json);
    if (!save) return { failure: 'exact_unreadable', detail: 'The saved game is not valid JSON' };
    if (!SAVE_FORMATS.includes(save.format) || !save.checkpoint) {
      return { failure: 'exact_format', detail: 'The record is not a saved game' };
    }
    this.identity ??= exactIdentity(parseObject(owner.save_game('identity')));
    const identity = exactIdentity(save);
    if (sameIdentity(identity, this.identity)) return { compatible: true };
    return { stale: true, identity };
  }

  async tryExact(item, failures) {
    try {
      this.install(await this.prepare(item.json, null));
    } catch (error) {
      rethrowHostFault(error);
      await this.reject(failures, EXACT, item, 'exact_rejected', describe(error));
      return null;
    }
    return { source: 'resume', slot: EXACT, tick: this.currentTick() };
  }

  /** Newest first. A foreign ring is set aside as a whole and the game starts fresh. */
  async tryRing(ring, failures, exact) {
    const foreign = ring.map((entry) => foreignGameId(entry.item, this.gameId)).find(Boolean);
    if (foreign) {
      await this.moveForeign(ring, foreign);
    } else {
      for (const entry of ring) {
        // A newer progress record may have failed validation. Check the exact
        // save again before falling back to progress from an even earlier pass.
        if (exact && this.generationOf(EXACT) >= this.generationOf(entry.name)) {
          const restored = await this.tryExact(exact, failures);
          if (restored) return restored;
          exact = null;
        }
        const restored = await this.tryProgress(entry, failures);
        if (restored) return restored;
      }
    }
    return exact ? this.tryExact(exact, failures) : null;
  }

  async tryProgress({ name, item }, failures) {
    let prepared;
    try {
      prepared = await this.prepareProgress(item);
    } catch (error) {
      rethrowHostFault(error);
      await this.reject(
        failures,
        name,
        item,
        error?.reason ?? 'progress_rejected',
        describe(error),
      );
      return null;
    }
    try {
      this.install(prepared);
    } catch (error) {
      rethrowHostFault(error);
      await this.reject(failures, name, item, 'progress_install', describe(error));
      return null;
    }
    return { source: 'progress', slot: name, tick: this.currentTick() };
  }

  /** prepare_progress validates and migrates; progress_candidate then reconstructs. */
  async prepareProgress(item) {
    if (typeof item.json !== 'string') throw new Error('The record holds no progress text');
    if (item.revision !== (await progressRevision(item.json))) {
      const mismatch = new Error('The stored revision does not match the progress text');
      mismatch.reason = 'revision_mismatch';
      throw mismatch;
    }
    const preparation = parseObject(this.simulation().prepare_progress(item.json));
    return this.prepare(item.json, preparation?.preparation_hash ?? null);
  }

  /** A candidate failed: set it aside and go on, or stop at once for the recovery screen. */
  async reject(failures, name, item, reason, detail) {
    const quarantine = await this.quarantine(name, item, reason, detail);
    failures.push({ name, reason, detail, quarantine });
    if (!quarantine) throw NEEDS_RECOVERY;
  }

  /** Move a record to a free quarantine slot, byte for byte; null when both are taken. */
  async quarantine(name, item, reason, detail) {
    const targets = Array.from({ length: QUARANTINE_SLOTS }, (_, i) => quarantineName(i));
    const fields = parkedFields('quarantine', name, item, reason, detail, this.now());
    const [target = null] = await this.records.park([{ name, item, targets, fields }], {
      optional: true,
    });
    if (target) this.notifySlotRetired(name);
    return target;
  }

  async moveForeign(ring, foreignId) {
    const at = this.now();
    await this.records.park(
      ring.map(({ name, item, index }) => ({
        name,
        item,
        targets: [`foreign:${foreignId}:${index}-${at}`],
        fields: parkedFields('foreign', name, item, 'foreign_game', foreignId, at),
      })),
    );
    for (const entry of ring) this.notifySlotRetired(entry.name);
  }

  ringSlotIndex(name) {
    if (!this.gameId) return null;
    for (let index = 0; index < RING_SIZE; index++) {
      if (name === ringName(this.gameId, index)) return index;
    }
    return null;
  }

  // EI-438: only emit live retirements while armed. Slots removed during restore() or
  // startNew() are reported atomically when arm() emits the new restorableSlots set.
  notifySlotRetired(name) {
    if (!this.enabled) return;
    const slotIndex = this.ringSlotIndex(name);
    if (slotIndex !== null) this.emit('slotRetired', { slot: name, slotIndex });
  }

  /** One copy per build of an exact save that this build cannot read. */
  async keepSuperseded(item, identity) {
    const build = (await progressRevision(JSON.stringify(identity))).slice(0, 16);
    const target = `superseded:${build}`;
    const fields = parkedFields('superseded', EXACT, item, REASON_EXACT_MISMATCH, '', this.now());
    await this.records.park([{ name: EXACT, item, targets: [target], fields }], {
      copy: true,
      optional: true,
    });
  }

  recoveryOutcome(failures) {
    this.enabled = false;
    this.outcome = { source: 'recovery' };
    this.settleRecovery({
      failures: failures.map(({ name, reason, detail }) => ({ name, reason, detail })),
      quarantined: failures.map((entry) => entry.quarantine).filter(Boolean),
    });
    return { source: 'recovery', failures: this.recovery.failures };
  }

  settleRecovery(recovery) {
    const changed = Boolean(this.recovery) !== Boolean(recovery);
    this.recovery = recovery;
    if (changed || recovery) this.emit('recovery', { active: Boolean(recovery), ...recovery });
  }

  /** Autosave starts once something is installed and nothing awaits the player's choice. */
  async arm(outcome) {
    this.outcome = outcome;
    const ring = this.gameId ? await this.readRing() : [];
    this.ringNext = ring.length ? (ring[0].index + 1) % RING_SIZE : 0;
    this.exactMs = 0;
    this.progressMs = 0;
    await this.saveMeta();
    this.enabled = true;
    // EI-438 / J5(a): report the complete restorable progress ring on disk after attach.
    this.emit('restorableSlots', {
      slots: ring
        .filter((entry) => typeof entry.item?.json === 'string')
        .map((entry) => ({ slot: entry.index, json: entry.item.json })),
    });
  }

  currentTick() {
    return Number(this.simulation()?.current_tick?.() ?? 0);
  }

  // ------------------------------------------------------------ recovery screen

  /** Retry: run the whole restore again. */
  retry() {
    return this.restore();
  }

  /** Start new: set every stored game aside, keep it all, begin a fresh game. */
  async startNew() {
    this.claim();
    try {
      await this.operate(async () => {
        this.enabled = false;
        this.sessionGeneration++;
        await this.queue;
        const archived = await this.archiveLive();
        this.meta.recovery_resolved = { at: this.now(), archived };
        this.install(await this.prepare(null, null));
        this.settleRecovery(null);
        await this.arm({ source: 'fresh', archived });
        return true;
      });
    } finally {
      this.busy = false;
    }
    return this.outcome;
  }

  /** Move, not delete: each record is kept whole under archive:<time>:<slot>. */
  async archiveLive() {
    const names = [EXACT];
    for (let index = 0; index < RING_SIZE && this.gameId; index++) {
      names.push(ringName(this.gameId, index));
    }
    const entries = [];
    const at = this.now();
    for (const name of names) {
      const item = await this.records.get(name);
      if (!item) continue;
      entries.push({
        name,
        item,
        targets: [`archive:${at}:${name}`],
        fields: parkedFields('archive', name, item, 'start_new', '', at),
      });
    }
    // Existing tabs must not repopulate the newly emptied ring.
    return this.records.park(entries, { advance: ++this.generation });
  }

  /** Every record under this app as one JSON document, for the Export button. */
  async exportRecords() {
    const records = await this.storage().all();
    const stamp = new Date(this.now()).toISOString().replace(/[-:]/g, '').slice(0, 15);
    const document = {
      format: 'engine-ship-export',
      version: 1,
      app_id: this.openAppId(),
      exported_at: this.now(),
      records,
    };
    return { name: `saves-${stamp}.json`, text: JSON.stringify(document), count: records.length };
  }

  // ------------------------------------------------------------------ autosave

  /**
   * Called by the frame loop after the fixed steps of a frame, with the active (visible,
   * playing) milliseconds that frame admitted. Paused, hidden and loading frames pass 0.
   */
  tick(activeMs) {
    if (!this.enabled || !(activeMs > 0)) return;
    this.exactMs += activeMs;
    this.progressMs += activeMs;
    const progressDue = Boolean(this.gameId) && this.progressMs >= PROGRESS_INTERVAL_MS;
    if (this.exactMs < EXACT_INTERVAL_MS && !progressDue) return;
    // A write in flight is never doubled: the timers stay due and the next frame retries.
    if (this.pending > 0 || !this.canSave()) return;
    this.exactMs %= EXACT_INTERVAL_MS;
    if (progressDue) this.progressMs %= PROGRESS_INTERVAL_MS;
    this.pass('interval', { exact: true, progress: progressDue }).catch(ignore);
  }

  /**
   * Both writes now: visibility hidden, pagehide, a fatal screen before it reloads, and a
   * platform request. Resolves when both transactions completed:
   * { exact, progress } each { ok, slot, generation, tick, ms } or { ok: false, error }.
   * Never throws or rejects: a pass that cannot capture (a simulation that trapped throws on
   * every call) resolves { reason, exact: null, progress: null, error }.
   */
  flush(reason) {
    if (!this.enabled) return Promise.resolve({ reason, exact: null, progress: null });
    if (!this.canSave()) return Promise.resolve({ reason, exact: null, progress: null });
    this.exactMs = 0;
    this.progressMs = 0;
    return this.pass(reason, { exact: true, progress: Boolean(this.gameId) }).catch((error) => ({
      reason,
      exact: null,
      progress: null,
      error: describe(error),
    }));
  }

  /**
   * Serialize now, synchronously, between ticks; write when earlier writes are done. The
   * simulation is only read, so autosave on or off cannot change a replay. Always returns a
   * promise: a capture that throws (after a Wasm trap every call on the simulation does)
   * rejects it, so neither tick() nor flush() throws into its caller.
   */
  pass(reason, wants) {
    let captured;
    try {
      captured = this.capture(wants);
    } catch (error) {
      return Promise.reject(error);
    }
    this.pending++;
    const run = this.queue
      .then(() => this.commit(reason, captured))
      .then(
        (result) => {
          this.settle(result);
          return result;
        },
        (error) => {
          this.pending--;
          throw error;
        },
      );
    this.queue = run.then(ignore, ignore);
    return run;
  }

  /**
   * A pass is over: its records and ship-meta are written. The success counters advance in the
   * same synchronous step that clears the pass from pending, so a reader that sees a completed
   * write in status() never also sees that pass still in flight.
   */
  settle(result) {
    this.pending--;
    for (const kind of ['exact', 'progress']) {
      const written = result[kind];
      if (!written?.ok) continue;
      Object.assign(this.stats[kind], {
        ok: this.stats[kind].ok + 1,
        last_ms: written.ms,
        last_tick: written.tick,
        last_error: null,
      });
    }
  }

  capture({ exact, progress }) {
    const simulation = this.simulation();
    const captured = {
      tick: this.currentTick(),
      generation: ++this.generation,
      sessionGeneration: this.sessionGeneration,
      exact: null,
      progress: null,
    };
    if (exact) captured.exact = serialize(() => simulation.save_game(EXACT));
    if (progress) captured.progress = serialize(() => simulation.save_progress(PROGRESS_LABEL));
    return captured;
  }

  async commit(reason, captured) {
    const result = { reason, exact: null, progress: null };
    if (captured.exact) result.exact = await this.writeExact(captured);
    if (captured.progress) result.progress = await this.writeProgress(captured);
    if (result.exact?.ok || result.progress?.ok) await this.saveMeta().catch(ignore);
    return result;
  }

  async writeExact({ exact, generation, tick }) {
    const started = this.now();
    try {
      if (exact.error) throw exact.error;
      await this.saves.write(EXACT, exact.json, this.records.pass(generation));
      this.meta.save_generation[EXACT] = generation;
      return this.finish(started, { slot: EXACT, generation, tick });
    } catch (error) {
      return this.fail('exact', error);
    }
  }

  async writeProgress({ progress, generation, sessionGeneration, tick }) {
    const started = this.now();
    const index = this.ringNext;
    const name = ringName(this.gameId, index);
    try {
      if (progress.error) throw progress.error;
      const expected = await this.vacateUnreadable(name);
      await this.slotsForGame().write(
        String(index),
        progress.json,
        expected,
        this.records.pass(generation),
      );
      this.meta.save_generation[name] = generation;
      this.ringNext = (index + 1) % RING_SIZE;
      const written = this.finish(started, { slot: name, generation, tick });
      // Only now is the progress durable: the platform commit barrier hangs off this event.
      if (sessionGeneration === this.sessionGeneration) {
        this.emit('progressCommitted', {
          slot: name,
          slotIndex: index,
          generation,
          tick,
          json: progress.json,
        });
      }
      return written;
    } catch (error) {
      return this.fail('progress', error);
    }
  }

  /**
   * The revision guard for the ring slot about to be written. A record there that is not a
   * readable progress envelope of this game is set aside first (quarantine if a slot is
   * free, else archive) so that rotation never overwrites unexamined bytes.
   */
  async vacateUnreadable(name) {
    const existing = await this.records.get(name);
    if (!existing) return null;
    // A syntactically valid but oversized envelope cannot be revision-checked.
    // Park it like other unreadable data so it cannot block every future rotation.
    const text = existing.json;
    const save =
      typeof text === 'string' &&
      text.length <= MAX_PROGRESS_BYTES &&
      byteLength(text) <= MAX_PROGRESS_BYTES
        ? parseObject(text)
        : null;
    if (save?.format === PROGRESS_FORMAT && save.game_id === this.gameId) {
      const revision = await progressRevision(existing.json);
      if (revision === existing.revision) return revision;
    }
    const detail = 'The ring slot was not a readable progress save';
    if (!(await this.quarantine(name, existing, 'overwrite_unreadable', detail))) {
      const target = `archive:${this.now()}:${name}`;
      const fields = parkedFields(
        'archive',
        name,
        existing,
        'overwrite_unreadable',
        detail,
        this.now(),
      );
      await this.records.park([{ name, item: existing, targets: [target], fields }]);
      this.notifySlotRetired(name);
    }
    return null;
  }

  slotsForGame() {
    this.progressSlots ??= this.openProgress(this.gameId);
    return this.progressSlots;
  }

  async saveMeta() {
    this.meta.ring_next = this.ringNext;
    this.meta.build_id = this.openBuildId();
    const fields = { kind: 'ship-meta', updated_at: this.now(), json: JSON.stringify(this.meta) };
    await this.records.putMeta(fields);
  }

  finish(started, written) {
    return { ok: true, ...written, ms: this.now() - started };
  }

  fail(kind, error) {
    const message = describe(error);
    this.stats[kind].failed++;
    this.stats[kind].last_error = message;
    this.emit('saveFailed', { kind, error: message });
    return { ok: false, error: message };
  }
}

function newStats() {
  return { ok: 0, failed: 0, last_ms: null, last_tick: null, last_error: null };
}

function ignore() {
  // A failed save is reported through its result and the saveFailed event.
}

function serialize(run) {
  try {
    return { json: run() };
  } catch (error) {
    return { error };
  }
}

/** An error the restore must not turn into a quarantined record. */
function rethrowHostFault(error) {
  if (error?.runtimeCommitted || error?.name === 'AbortError' || error?.assetFailure) throw error;
}

/** The game id of a progress envelope that belongs to another game, if this record is one. */
function foreignGameId(item, gameId) {
  const save = parseObject(item.json);
  if (save?.format !== PROGRESS_FORMAT || typeof save.game_id !== 'string') return null;
  return save.game_id === gameId ? null : save.game_id;
}
