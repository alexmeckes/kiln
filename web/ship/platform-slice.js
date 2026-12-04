// The browser half of the platform host slice (WEB-6). The shared Rust driver
// (`WasmPlatformHost`, crates/engine_web/src/platform.rs) owns exactly-once delivery, the
// journal and the consent mapping. This module reads the clocks and the page lifecycle,
// persists bytes in IndexedDB, shows the first-party consent sheet and moves forwarded
// `analytics.event` effects to the uploader. Host data reaches the simulation only as
// recorded `engine.platform@1` messages in the platform reservation of the input lane, so a
// recording replays with no live provider.
//
// Nothing here may throw into the frame loop: a fault disables the slice (the game goes on
// without platform facts) and is reported through `status()`.
import { AnalyticsUploader } from './analytics-uploader.js';

// docs/platform-services.md, "Wall clock, lifecycle and time away": a sample at attach, at
// every return to visible and at least every 60 s while stepping.
export const CLOCK_INTERVAL_MS = 60_000;
const STORE_VERSION = 1;
const MAX_EVENT_IDS = 50_000;

const encoder = new TextEncoder();
const clip = (text, bytes) => {
  let out = String(text ?? '');
  while (encoder.encode(out).byteLength > bytes) out = out.slice(0, -1);
  return out;
};

export function randomBytes(count, crypto = globalThis.crypto) {
  return crypto.getRandomValues(new Uint8Array(count));
}
export function randomUuid(crypto = globalThis.crypto) {
  if (typeof crypto.randomUUID === 'function') return crypto.randomUUID();
  const bytes = randomBytes(16, crypto);
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

// ------------------------------------------------------------------- storage

// IndexedDB `ship-platform:<app id>`: `kv` holds the journal image, the install id and the
// consent answer; `queue` holds the analytics queue. Every readwrite transaction asks for
// strict durability, and a write resolves at the transaction's `oncomplete`.
export class PlatformStore {
  constructor(appId, indexedDB = globalThis.indexedDB) {
    this.name = `ship-platform:${appId}`;
    this.indexedDB = indexedDB;
    this.opening = null;
  }

  open() {
    this.opening ??= new Promise((resolve, reject) => {
      const request = this.indexedDB.open(this.name, STORE_VERSION);
      request.onupgradeneeded = () => {
        const db = request.result;
        db.createObjectStore('kv');
        db.createObjectStore('queue', { keyPath: 'id' });
      };
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error ?? new Error('IndexedDB would not open'));
      request.onblocked = () => reject(new Error('IndexedDB is blocked'));
    });
    return this.opening;
  }

  async run(stores, mode, work) {
    const db = await this.open();
    return new Promise((resolve, reject) => {
      let transaction;
      try {
        transaction = db.transaction(stores, mode, { durability: 'strict' });
      } catch (error) {
        reject(error);
        return;
      }
      let result;
      transaction.oncomplete = () => resolve(result);
      transaction.onerror = transaction.onabort = () =>
        reject(transaction.error ?? new Error('IndexedDB transaction failed'));
      result = work(transaction);
    });
  }

  get(key) {
    return this.run('kv', 'readonly', (t) => t.objectStore('kv').get(key)).then(
      (request) => request.result,
    );
  }
  put(key, value) {
    return this.run('kv', 'readwrite', (t) => {
      t.objectStore('kv').put(value, key);
    });
  }
  async readConsent() {
    const [answer, withdrawal] = await this.run('kv', 'readonly', (t) => {
      const kv = t.objectStore('kv');
      return [kv.get('consent'), kv.get('withdrawal')];
    });
    this.withdrawal = withdrawal.result;
    return answer.result;
  }

  // Reads and writes of the queue share the same transaction order as a withdrawal.
  // A tab retains the generation of the consent answer it actually loaded.
  runWithConsent(stores, mode, work) {
    const expected = this.withdrawal;
    return this.run(stores, mode, (transaction) => {
      const request = transaction.objectStore('kv').get('withdrawal');
      request.onsuccess = () => {
        if (expected !== this.withdrawal) return; // Superseded in this tab.
        if (request.result === expected) work(transaction);
        else this.consentExpired = true;
      };
    });
  }

  saveConsent(answer, withdraw) {
    if (!withdraw) {
      return this.runWithConsent('kv', 'readwrite', (t) =>
        t.objectStore('kv').put(answer, 'consent'),
      );
    }
    const withdrawal = randomUuid();
    this.withdrawal = withdrawal;
    return this.run(['kv', 'queue'], 'readwrite', (t) => {
      t.objectStore('kv').put(answer, 'consent');
      t.objectStore('kv').put(withdrawal, 'withdrawal');
      t.objectStore('queue').clear();
    });
  }

  // Start the request while the matching consent read transaction still owns its lock.
  // A competing withdrawal either precedes the check or follows an already-started send.
  async startUpload(send) {
    let response;
    await this.runWithConsent('kv', 'readonly', () => {
      response = send();
      response?.catch(() => {}); // Observe network failure until the transaction completes.
    });
    return response;
  }
  putEvents(records) {
    return this.runWithConsent(['kv', 'queue'], 'readwrite', (t) => {
      const store = t.objectStore('queue');
      for (const record of records) store.put(record);
    });
  }
  deleteEvents(ids) {
    return this.run('queue', 'readwrite', (t) => {
      const store = t.objectStore('queue');
      for (const id of ids) store.delete(id);
    });
  }
  allEvents() {
    return this.run('queue', 'readonly', (t) => t.objectStore('queue').getAll()).then(
      (request) => request.result,
    );
  }
  clearEvents() {
    return this.run('queue', 'readwrite', (t) => {
      t.objectStore('queue').clear();
    });
  }
}

// The same interface in memory: IndexedDB that cannot open must never stop the game.
export class MemoryPlatformStore {
  kv = new Map();
  queue = new Map();
  async get(key) {
    return this.kv.get(key);
  }
  async put(key, value) {
    this.kv.set(key, value);
  }
  readConsent() {
    return this.get('consent');
  }
  async saveConsent(answer, withdraw) {
    await this.put('consent', answer);
    if (withdraw) await this.clearEvents();
  }
  startUpload(send) {
    return send();
  }
  async putEvents(records) {
    for (const record of records) this.queue.set(record.id, record);
  }
  async deleteEvents(ids) {
    for (const id of ids) this.queue.delete(id);
  }
  async allEvents() {
    return [...this.queue.values()];
  }
  async clearEvents() {
    this.queue.clear();
  }
}

// -------------------------------------------------------------- consent sheet

const SHEET_STYLE = `
#consent-sheet { position: fixed; inset: 0; z-index: 30; display: flex; align-items: flex-end;
  justify-content: center; padding: max(16px, env(safe-area-inset-top)) 16px
  max(16px, env(safe-area-inset-bottom)); background: rgba(5, 8, 14, 0.72); }
#consent-sheet[hidden] { display: none; }
#consent-sheet .panel { box-sizing: border-box; width: min(100%, 460px); max-height: 100%;
  overflow: auto; padding: 20px; border-radius: 14px; background: #121a27; color: #edf3fa;
  font: 15px/1.45 system-ui, sans-serif; user-select: text; -webkit-user-select: text; }
#consent-sheet h1 { margin: 0 0 8px; font-size: 18px; }
#consent-sheet p { margin: 0 0 12px; white-space: pre-wrap; }
#consent-sheet .actions { display: flex; gap: 10px; justify-content: flex-end; flex-wrap: wrap; }
#consent-sheet button { min-height: 44px; min-width: 96px; padding: 0 16px; border-radius: 10px;
  border: 1px solid #3a4a62; background: #1c2840; color: inherit; font: inherit; }
#consent-sheet button[aria-pressed='true'] { border-color: #6fb4ff; }
#consent-sheet button.primary { background: #2a62b8; border-color: #2a62b8; }
`;

const DEFAULT_TEXT = 'This game would like to count anonymous sessions to improve itself.';

// Shows the sheet for one `sheet` message and reports the choice. The text is the
// bindings' `consent.sheet_text` (already localized); the buttons are English until the
// contract gains labels.
export class ConsentSheet {
  constructor({ document = globalThis.document, onChoice }) {
    this.document = document;
    this.onChoice = onChoice;
    this.root = null;
    this.mode = null;
  }

  visible() {
    return Boolean(this.root && !this.root.hidden);
  }

  build() {
    const { document } = this;
    const style = document.createElement('style');
    style.id = 'consent-sheet-style';
    style.textContent = SHEET_STYLE;
    document.head.append(style);
    const root = document.createElement('div');
    root.id = 'consent-sheet';
    root.setAttribute('role', 'dialog');
    root.setAttribute('aria-modal', 'true');
    root.setAttribute('aria-labelledby', 'consent-title');
    root.setAttribute('aria-describedby', 'consent-text');
    root.hidden = true;
    const panel = document.createElement('div');
    panel.className = 'panel';
    const title = document.createElement('h1');
    title.id = 'consent-title';
    title.textContent = 'Privacy';
    const text = document.createElement('p');
    text.id = 'consent-text';
    const actions = document.createElement('div');
    actions.className = 'actions';
    for (const [id, choice, label, primary] of [
      ['consent-decline', 'decline', 'Decline', false],
      ['consent-accept', 'accept', 'Accept', true],
      ['consent-close', 'keep', 'Close', false],
    ]) {
      const button = document.createElement('button');
      button.type = 'button';
      button.id = id;
      button.dataset.choice = choice;
      button.textContent = label;
      if (primary) button.className = 'primary';
      button.addEventListener('click', () => this.choose(choice));
      actions.append(button);
    }
    panel.append(title, text, actions);
    root.append(panel);
    root.addEventListener('keydown', (event) => {
      // Escape closes the privacy options sheet; the launch sheet needs an answer.
      if (event.key === 'Escape' && this.mode === 'privacy_options') this.choose('keep');
      event.stopPropagation();
    });
    root.addEventListener('keyup', (event) => event.stopPropagation());
    (document.body ?? document.documentElement).append(root);
    this.root = root;
  }

  show({ mode, text, answer }) {
    if (!this.root) this.build();
    this.mode = mode;
    const { root } = this;
    root.dataset.mode = mode;
    root.querySelector('#consent-text').textContent = text || DEFAULT_TEXT;
    for (const choice of ['accept', 'decline']) {
      const button = root.querySelector(`[data-choice="${choice}"]`);
      button.setAttribute('aria-pressed', String(answer === choice));
    }
    root.querySelector('#consent-close').hidden = mode !== 'privacy_options';
    root.hidden = false;
    root.querySelector('#consent-accept').focus?.();
  }

  hide() {
    if (this.root) this.root.hidden = true;
    this.mode = null;
  }

  choose(choice) {
    this.hide();
    this.onChoice(choice);
  }
}

// --------------------------------------------------------------------- slice

// Reads `navigator`, `document`, `performance` and `Date` through `env` so the host test
// can run it on a fake clock.
export class PlatformSlice {
  constructor({
    HostClass,
    bindings,
    manifest,
    store,
    storage,
    installId,
    journal,
    consent,
    persistence = null,
    env = {},
    log = () => {},
    uploaderOptions = {},
    makeSheet = (options) => new ConsentSheet(options),
  }) {
    this.env = {
      navigator: globalThis.navigator,
      document: globalThis.document,
      window: globalThis.window,
      performance: globalThis.performance,
      Date: globalThis.Date,
      crypto: globalThis.crypto,
      ...env,
    };
    this.log = (line) => {
      this.logs.push(line);
      log(line);
    };
    this.logs = [];
    this.store = store;
    this.storage = storage;
    this.installId = installId;
    this.bootId = randomUuid(this.env.crypto);
    this.bindings = bindings;
    this.usable = true;
    this.fault = null;
    this.attaches = 0;
    this.simulation = null;
    this.lastClockMs = -Infinity;
    this.battery = null;
    this.lastEnvironment = null;
    this.journalWriting = false;
    this.eventIds = [];
    this.effectBaseline = 0;
    this.cost = { before_ms: 0, after_ms: 0, steps: 0 };
    this.counts = {
      clock_samples: 0,
      resumes: 0,
      environment: 0,
      sheets: 0,
      effects: 0,
      flushes: 0,
      commits: 0,
      restorable_reports: 0,
      retirements: 0,
    };
    this.persistence = null;
    this.persistenceUnsubs = [];

    const nav = this.env.navigator ?? {};
    const hostJson = {
      app_version: clip(manifest?.app_version || '0.0.0', 32) || '0.0.0',
      build: Number.isSafeInteger(manifest?.build) && manifest.build >= 0 ? manifest.build : 0,
      os: clip(nav.userAgentData?.platform || 'unknown', 32) || 'unknown',
      locale: clip(nav.language || 'und', 35) || 'und',
      device_class: 'browser',
      test_mode: false,
      entropy: [...randomBytes(16, this.env.crypto)]
        .map((byte) => byte.toString(16).padStart(2, '0'))
        .join(''),
      ...(consent ? { consent } : {}),
    };
    this.host = new HostClass(JSON.stringify(bindings), JSON.stringify(hostJson), journal);

    this.sheet = makeSheet({
      document: this.env.document,
      onChoice: (choice) => this.sheetChoice(choice),
    });
    this.uploader = new AnalyticsUploader({
      endpoint: bindings.analytics?.endpoint,
      profile: bindings.profile,
      channel: bindings.channel,
      store,
      installId,
      isAllowed: () => this.analyticsAllowed(),
      log: (line) => this.log(line),
      ...uploaderOptions,
    });
    this.listen();
    if (persistence) this.bindPersistence(persistence);
    this.env.navigator?.getBattery?.().then(
      (battery) => (this.battery = battery),
      () => {},
    );
  }

  static async create(options) {
    const { appId, HostClass, env = {} } = options;
    const indexedDB = env.indexedDB ?? globalThis.indexedDB;
    let store = options.store;
    let storage = 'indexeddb';
    let installId = null;
    let journal;
    let consent;
    const crypto = env.crypto ?? globalThis.crypto;
    if (!store) {
      store = new PlatformStore(appId, indexedDB);
      try {
        await store.open();
      } catch (error) {
        options.log?.(`platform storage is unavailable: ${error?.message ?? error}`);
        store = new MemoryPlatformStore();
        storage = 'unavailable';
      }
    }
    try {
      installId = await store.get('install');
      if (typeof installId !== 'string' || !installId) {
        // Random, never derived from the device.
        installId = randomUuid(crypto);
        await store.put('install', installId);
      }
      const bytes = await store.get('journal');
      journal = bytes ? new Uint8Array(bytes) : undefined;
      const stored = await store.readConsent();
      consent = typeof stored === 'string' ? JSON.parse(stored) : undefined;
    } catch (error) {
      options.log?.(`platform storage failed: ${error?.message ?? error}`);
      installId ??= randomUuid(crypto);
      storage = 'unavailable';
    }
    const slice = new PlatformSlice({
      ...options,
      store,
      storage,
      installId,
      journal,
      consent,
    });
    await slice.uploader.load();
    return slice;
  }

  // ---------------------------------------------------------------- devices

  now() {
    return Math.floor(this.env.performance.now());
  }

  analyticsAllowed() {
    try {
      return (
        this.usable &&
        this.storage === 'indexeddb' &&
        !this.store.consentExpired &&
        this.host.analytics_allowed()
      );
    } catch {
      return false;
    }
  }

  clockFact() {
    const { Date: DateClass, performance } = this.env;
    return {
      kind: 'clock',
      utc_ms: DateClass.now(),
      utc_offset_min: -new DateClass().getTimezoneOffset(),
      monotonic_ms: Math.floor(performance.timeOrigin + performance.now()),
      boot: this.bootId,
      trust: 'device',
    };
  }

  environmentFact() {
    const { window, document } = this.env;
    let percent = 100;
    try {
      const size = parseFloat(window.getComputedStyle(document.documentElement).fontSize);
      if (Number.isFinite(size) && size > 0) percent = Math.round((size / 16) * 100);
    } catch {
      /* A host without computed styles reports the default scale. */
    }
    const battery = this.battery;
    return {
      kind: 'environment',
      reduce_motion: Boolean(window?.matchMedia?.('(prefers-reduced-motion: reduce)').matches),
      text_scale_percent: Math.max(50, Math.min(400, percent)),
      low_power: Boolean(battery && !battery.charging && battery.level <= 0.2),
    };
  }

  sendClock(hostMs) {
    this.host.host_fact(JSON.stringify(this.clockFact()));
    this.lastClockMs = hostMs;
    this.counts.clock_samples++;
  }

  sendEnvironment() {
    const fact = this.environmentFact();
    const text = JSON.stringify(fact);
    if (text === this.lastEnvironment) return;
    this.lastEnvironment = text;
    this.host.host_fact(text);
    this.counts.environment++;
  }

  listen() {
    const { document, window } = this.env;
    document?.addEventListener?.('visibilitychange', () => this.visibility(document.hidden));
    window?.addEventListener?.('online', () => this.uploader.online());
  }

  // --------------------------------------------------------------- failures

  guard(work, fallback) {
    if (!this.usable) return fallback;
    try {
      return work();
    } catch (error) {
      this.usable = false;
      this.fault = String(error?.message ?? error).slice(0, 300);
      this.log(`platform slice stopped: ${this.fault}`);
      return fallback;
    }
  }

  // ------------------------------------------------------------- the driver

  // A new simulation was installed: its session starts with the launch facts.
  attach(simulation) {
    return this.guard(() => {
      const hostMs = this.now();
      this.sendClock(hostMs);
      this.lastEnvironment = null;
      this.sendEnvironment();
      this.host.attach(
        simulation,
        JSON.stringify({ cold: this.attaches === 0, previous_exit: 'unknown' }),
      );
      this.attaches++;
      this.simulation = simulation;
      this.effectBaseline = this.highestRetainedSerial();
      // Effect serials restart with a new simulation: a second attach in this page load
      // gets its own boot suffix so event ids stay unique.
      this.eventBoot = this.attaches === 1 ? this.bootId : `${this.bootId}.${this.attaches}`;
      this.route(this.host.pump(simulation, hostMs));
      this.persist();
    }, undefined);
  }

  // The newest effect serial the restored world already held at attach: effects the
  // simulation emits after it are this attach's own (the telemetry check counts from here).
  highestRetainedSerial() {
    try {
      const entries = JSON.parse(this.host.effect_log_json(this.simulation));
      return entries.reduce((highest, entry) => Math.max(highest, entry.serial), 0);
    } catch {
      return 0;
    }
  }

  // The platform batch for this step: the messages the lane carries after the actions and
  // kernel messages of `lead` (D9). `lead` is `{actions, messages}`.
  beforeStep(simulation, lead, hostMs) {
    return this.guard(() => {
      const started = this.env.performance.now();
      if (hostMs - this.lastClockMs >= CLOCK_INTERVAL_MS) this.sendClock(hostMs);
      const framed = JSON.parse(this.host.before_step(simulation, JSON.stringify(lead), hostMs));
      this.cost.before_ms += this.env.performance.now() - started;
      return (framed.messages ?? []).slice((lead.messages ?? []).length);
    }, []);
  }

  afterStep(simulation, hostMs) {
    this.guard(() => {
      const started = this.env.performance.now();
      this.route(this.host.after_step(simulation, hostMs));
      this.persist();
      this.cost.after_ms += this.env.performance.now() - started;
      this.cost.steps++;
    });
  }

  stepFailed() {
    this.guard(() => this.host.step_failed());
  }

  neutralStepDue(hostMs = this.now()) {
    return this.guard(() => Boolean(this.host.neutral_step_due?.(hostMs)), false);
  }

  // PS-8 / EI-438: connect ShipPersistence to the driver's commit barrier and flush requests.
  bindPersistence(persistence) {
    for (const unsub of this.persistenceUnsubs) unsub();
    this.persistenceUnsubs = [];
    this.persistence = persistence;
    if (!persistence?.on) return;
    this.persistenceUnsubs.push(
      persistence.on('restorableSlots', ({ slots }) => this.restorableSlots(slots)),
      persistence.on('progressCommitted', ({ slotIndex, json }) => {
        if (typeof slotIndex === 'number' && typeof json === 'string') {
          this.committed(slotIndex, json);
        }
      }),
      persistence.on('slotRetired', ({ slotIndex }) => {
        if (typeof slotIndex === 'number') this.slotRetired(slotIndex);
      }),
    );
  }

  restorableSlots(slots) {
    this.guard(() => {
      if (!this.host.restorable_slots) return;
      this.host.restorable_slots(JSON.stringify(slots ?? []));
      this.counts.restorable_reports++;
      this.persist();
    });
  }

  committed(slotIndex, json) {
    this.guard(() => {
      if (!this.host.committed) return;
      this.host.committed(JSON.stringify([{ slot: slotIndex, json }]));
      this.counts.commits++;
      this.persist();
    });
  }

  slotRetired(slotIndex) {
    this.guard(() => {
      if (!this.host.slot_retired) return;
      this.host.slot_retired(slotIndex);
      this.counts.retirements++;
      this.persist();
    });
  }

  handleFlush({ id, reason }) {
    this.counts.flushes++;
    const attachGen = this.attaches;
    const settleLater = (committed, tick, failReason) => {
      queueMicrotask(() => {
        if (this.attaches !== attachGen) return;
        this.settleFlush(id, committed, tick, failReason);
      });
    };
    const persistence = this.persistence;
    if (!persistence || !persistence.status?.().enabled) {
      settleLater(false, 0, 'io');
      return;
    }
    if (typeof persistence.canSave === 'function' && !persistence.canSave()) {
      settleLater(false, 0, 'busy');
      return;
    }
    Promise.resolve(persistence.flush(reason || 'platform')).then(
      (result) => {
        if (this.attaches !== attachGen) return;
        if (result?.progress?.ok) {
          this.settleFlush(id, true, result.progress.tick, null);
        } else if (!persistence.gameId && result?.exact?.ok) {
          this.settleFlush(id, true, result.exact.tick, null);
        } else {
          this.settleFlush(id, false, 0, 'io');
        }
      },
      () => {
        if (this.attaches !== attachGen) return;
        this.settleFlush(id, false, 0, 'io');
      },
    );
  }

  settleFlush(id, committed, tick, failReason) {
    this.guard(() => {
      if (!this.host.persistence_flush_result) return;
      this.host.persistence_flush_result(id, committed, tick, failReason ?? undefined);
      if (this.simulation) this.route(this.host.pump(this.simulation, this.now()));
      this.persist();
    });
  }

  // visibilitychange: hidden suspends the driver and flushes, visible resumes with facts.
  visibility(hidden) {
    this.guard(() => {
      const hostMs = this.now();
      if (hidden) {
        this.host.host_fact(JSON.stringify({ kind: 'lifecycle', state: 'background' }));
        if (this.simulation) this.route(this.host.suspend(this.simulation, hostMs));
        this.persist();
        this.uploader.hidden();
      } else {
        this.host.host_fact(JSON.stringify({ kind: 'lifecycle', state: 'active' }));
        this.host.host_fact(JSON.stringify({ kind: 'resumed' }));
        this.counts.resumes++;
        this.sendClock(hostMs);
        this.sendEnvironment();
      }
    });
  }

  // Outbound port messages: forwarded analytics effects, consent sheet and persistence.flush.
  route(json) {
    for (const message of JSON.parse(json)) {
      if (message.type === 'effect') this.accept(message);
      else if (message.type === 'sheet') {
        this.counts.sheets++;
        this.sheet.show(message);
      } else if (message.type === 'sheet_close') this.sheet.hide();
      else if (message.type === 'persistence_flush') this.handleFlush(message);
    }
  }

  accept(message) {
    const { effect, serial } = message;
    const body = effect.effect === 'analytics.event' ? effect : null;
    const receipt = effect.effect === 'engine_platform_receipt' ? effect : null;
    if (!body && !receipt) return;
    const id = `${this.installId}-${this.eventBoot}-${serial}`;
    this.counts.effects++;
    if (this.eventIds.length < MAX_EVENT_IDS) this.eventIds.push(id);
    this.uploader.accept({
      id,
      session: message.session,
      name: body ? body.name : 'engine_platform_receipt',
      params: body ? body.params : { kind: receipt.kind, code: receipt.code },
    });
  }

  // Journal images and the consent answer go to IndexedDB; the driver is told only after
  // the transaction completed (J1).
  persist() {
    if (this.journalWriting) return;
    const bytes = this.host.take_journal_write();
    if (!bytes) return;
    const version = this.host.journal_version();
    this.journalWriting = true;
    this.store
      .put('journal', bytes)
      .then(() => this.guard(() => this.host.journal_persisted(version)))
      .catch((error) => this.log(`journal not stored: ${error?.message ?? error}`))
      .finally(() => (this.journalWriting = false));
  }

  // The sheet's choice. A decline that closes the analytics gate after it was open is a
  // withdrawal: unsent events are deleted.
  sheetChoice(choice) {
    this.guard(() => {
      this.host.sheet_answer(choice);
      const answer = this.host.take_consent_write();
      if (answer) {
        const withdraw = choice === 'decline' && !this.host.analytics_allowed();
        if (withdraw) this.uploader.discardPending();
        this.store.saveConsent(answer, withdraw).catch((error) => {
          this.storage = 'unavailable';
          this.log(`consent answer not stored: ${error?.message ?? error}`);
        });
      }
      if (this.simulation) this.route(this.host.pump(this.simulation, this.now()));
      this.persist();
      this.uploader.consentChanged();
    });
  }

  // ------------------------------------------------------------------ report

  status() {
    return {
      usable: this.usable,
      fault: this.fault,
      storage: this.storage,
      install_id: this.installId,
      boot: this.bootId,
      attaches: this.attaches,
      effect_baseline: this.effectBaseline,
      analytics_allowed: this.analyticsAllowed(),
      sheet_visible: this.sheet.visible(),
      sheet_mode: this.sheet.mode,
      ...this.counts,
      cost: { ...this.cost },
      uploader: this.uploader.stats(),
      log: [...this.logs],
    };
  }

  // The test hook of window.enginePlayer.platform().
  hook() {
    return {
      status: () => this.status(),
      eventIds: () => [...this.eventIds],
      effectLog: () =>
        this.simulation ? JSON.parse(this.host.effect_log_json(this.simulation)) : [],
      hostLog: () => JSON.parse(this.host.host_log_json()),
      requestLog: () => JSON.parse(this.host.request_log_json()),
      flush: () => this.uploader.flush(),
      // The ids of the queue as stored: an event is in it once its write completed.
      storedEventIds: () => this.store.allEvents().then((records) => records.map((r) => r.id)),
      answerSheet: (choice) => this.sheet.choose(choice),
    };
  }
}

// ship/ platform.json -> a started slice, or null for an export without platform services.
export async function createShipPlatform({
  HostClass,
  manifest,
  appId,
  persistence = null,
  fetchImpl = globalThis.fetch?.bind(globalThis),
  log = () => {},
  env,
}) {
  if (!HostClass || !fetchImpl) return null;
  if (
    Array.isArray(manifest?.payloads) &&
    !manifest.payloads.some((entry) => entry?.path === 'platform.json')
  ) {
    return null;
  }
  let response;
  try {
    response = await fetchImpl('./platform.json', { cache: 'no-store' });
  } catch {
    return null;
  }
  if (!response.ok) return null;
  let bindings;
  try {
    bindings = await response.json();
  } catch (error) {
    log(`platform.json is not JSON: ${error?.message ?? error}`);
    return null;
  }
  // A file the driver rejects must not stop the game.
  try {
    return await PlatformSlice.create({
      HostClass,
      bindings,
      manifest,
      appId,
      persistence,
      log,
      env,
    });
  } catch (error) {
    log(`platform services are off: ${error?.message ?? error}`);
    return null;
  }
}
