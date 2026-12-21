// Ship telemetry against fakes: the D9 lane order in GameHost, the platform slice's clock,
// lifecycle and sheet handling around a fake WasmPlatformHost, and the analytics uploader
// on a fake clock, fetch and queue. The Rust driver, the consent encoding and the lane
// reservation are covered by `cargo test -p engine_web`; real browsers, IndexedDB and the
// network by check-ship-telemetry.mjs. This check needs only plain node.
import assert from 'node:assert/strict';
import { GameHost } from '../../web/game-host.js';
import {
  AnalyticsUploader,
  BATCH_BYTES,
  BATCH_EVENTS,
  FLUSH_INTERVAL_MS,
  QUEUE_EVENTS,
  RETRY_MAX_MS,
  RETRY_MIN_MS,
  checkEndpoint,
} from '../../web/ship/analytics-uploader.js';
import {
  CLOCK_INTERVAL_MS,
  MemoryPlatformStore,
  PlatformSlice,
} from '../../web/ship/platform-slice.js';

process.on('unhandledRejection', (error) => {
  throw error;
});
const settle = () => new Promise((resolve) => setImmediate(resolve));
async function turns(count = 8) {
  for (let turn = 0; turn < count; turn++) await settle();
}
const log = (message) => console.log(message);

// ------------------------------------------------------------------ D9 lane order

class Surface {
  constructor(tag = 'DIV') {
    this.tagName = tag;
    this.listeners = {};
    this.style = {};
    this.dataset = {};
    this.children = [];
  }
  addEventListener(type, callback) {
    (this.listeners[type] ||= []).push(callback);
  }
  append(node) {
    this.children.push(node);
  }
  remove() {}
}
globalThis.window = new Surface();
globalThis.document = new Surface();
document.createElement = (tag) => new Surface(tag.toUpperCase());
Object.defineProperty(globalThis, 'navigator', {
  value: { getGamepads: () => [] },
  configurable: true,
});

{
  const host = new GameHost(new Surface('CANVAS'), new Surface(), {
    onError: (e) => assert.fail(e),
  });
  const simulation = {
    has_input_contexts: () => true,
    map_input: () => JSON.stringify({ actions: { move: 0.5 } }),
  };
  const fill = (count, tag, bytes = 1500) => {
    const messages = [];
    for (let index = 0; index < count; index++) {
      const entity = `00000000-0000-0000-0000-${String(index + 1).padStart(12, '0')}`;
      messages.push({ channel: tag, entity, payload: { pad: 'x'.repeat(bytes) } });
    }
    return messages;
  };
  const platformMessages = (count) =>
    fill(count, 'engine.platform@1', 2000).map((message, index) => ({
      ...message,
      payload: { ...message.payload, n: index },
    }));
  const size = (frame) => new TextEncoder().encode(JSON.stringify(frame)).byteLength;
  host.ui.simulation = { current_tick: () => 1 };
  host.mapsPresent = true;
  const loadUi = () => {
    host.ui.widgets.pending.clear();
    host.ui.dragQueue = fill(15, 'ui.drag', 400);
    for (const message of fill(40, 'ui.widget'))
      host.ui.widgets.pending.set(message.entity, message);
  };

  // Without a platform host the lane is what it always was.
  host.clearInput();
  host.captureResetPending = true;
  loadUi();
  const plain = host.input(simulation);
  assert.equal(plain.messages.length, 32);
  assert.equal(plain.messages[0].channel, 'engine.input_capture_reset@1');
  assert.equal(plain.messages[1].channel, 'ui.drag');

  // With one: actions, the capture reset, the batch, then the UI adapters into what is left.
  host.clearInput();
  host.captureResetPending = true;
  loadUi();
  let lead;
  const frame = host.input(simulation, undefined, {
    platformBatch: (value) => {
      lead = structuredClone(value);
      return platformMessages(8);
    },
  });
  assert.deepEqual(lead.actions, { move: 0.5 });
  assert.deepEqual(
    lead.messages.map((message) => message.channel),
    ['engine.input_capture_reset@1'],
    'The platform host sees the actions and kernel messages already in the lane',
  );
  const channels = frame.messages.map((message) => message.channel);
  assert.deepEqual(channels.slice(0, 9), [
    'engine.input_capture_reset@1',
    ...Array(8).fill('engine.platform@1'),
  ]);
  assert.deepEqual(
    channels.slice(9, 24),
    Array(15).fill('ui.drag'),
    'UI adapters follow the platform batch',
  );
  assert(frame.messages.length <= 32, `${frame.messages.length} messages`);
  const widgets = channels.filter((channel) => channel === 'ui.widget').length;
  assert(widgets <= 23 - 15, `UI adapters took ${widgets} widget messages beside 15 drags`);
  const uiBytes = size(frame.messages.filter((m) => m.channel.startsWith('ui.')));
  assert(uiBytes <= 40 * 1024, `UI adapters took ${uiBytes} bytes`);
  assert(size(frame) <= 64 * 1024, `the envelope is ${size(frame)} bytes`);
  log('D9: actions, kernel messages, the platform batch, then UI adapters into what remains');

  // The worst action map plus a full batch and a maximal UI frame still validates.
  host.clearInput();
  host.captureResetPending = true;
  loadUi();
  const wide = {
    has_input_contexts: () => true,
    map_input: () =>
      JSON.stringify({
        actions: Object.fromEntries(
          Array.from({ length: 128 }, (_, index) => [
            `${'a'.repeat(90)}${String(index).padStart(6, '0')}`,
            1,
          ]),
        ),
      }),
  };
  const worst = host.input(wide, undefined, { platformBatch: () => platformMessages(8) });
  assert(size(worst) <= 64 * 1024, `worst envelope ${size(worst)} bytes`);
  assert(worst.messages.length <= 32);
  assert.equal(worst.messages.filter((m) => m.channel === 'engine.platform@1').length, 8);
  log('A maximal UI frame, the worst action map and a full platform batch fit one envelope');
}

// ---------------------------------------------------------------------- fakes

class FakeClock {
  time = 0;
  next = 1;
  timers = new Map();
  setTimer = (callback, ms) => {
    const id = this.next++;
    this.timers.set(id, { callback, at: this.time + ms });
    return id;
  };
  clearTimer = (id) => this.timers.delete(id);
  // Runs every timer due within `ms`, letting promises settle between them.
  async advance(ms) {
    const end = this.time + ms;
    for (;;) {
      await turns();
      const due = [...this.timers.entries()]
        .filter(([, timer]) => timer.at <= end)
        .sort((a, b) => a[1].at - b[1].at || a[0] - b[0])[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.time = Math.max(this.time, due[1].at);
      due[1].callback();
    }
    this.time = end;
    await turns();
  }
  pending() {
    return [...this.timers.values()].map((timer) => timer.at - this.time).sort((a, b) => a - b);
  }
}

// A fetch whose answers the test scripts. Each request is recorded with its decoded body.
class FakeNetwork {
  requests = [];
  // (request) => {status?, accepted?, body?} | 'network'
  respond = (request) => ({ status: 200, accepted: request.events.map((event) => event.id) });
  fetch = async (url, init) => {
    const body = JSON.parse(init.body);
    const request = { url, init, body, events: body.events };
    this.requests.push(request);
    const answer = this.respond(request);
    if (answer === 'network') throw new TypeError('Failed to fetch');
    const status = answer.status ?? 200;
    return {
      ok: status >= 200 && status < 300,
      status,
      json: async () => {
        if (answer.body !== undefined) return answer.body;
        return { accepted: answer.accepted ?? [] };
      },
    };
  };
  get ids() {
    return this.requests.flatMap((request) => request.events.map((event) => event.id));
  }
}

const ENDPOINT = 'https://stats.example.test/ingest';
function rig({ endpoint = ENDPOINT, profile, channel, allowed = true, store, online = true } = {}) {
  const clock = new FakeClock();
  const network = new FakeNetwork();
  const state = { allowed, online, logs: [] };
  const uploader = new AnalyticsUploader({
    endpoint,
    profile,
    channel,
    store: store ?? new MemoryPlatformStore(),
    installId: 'install-1',
    isAllowed: () => state.allowed,
    isOnline: () => state.online,
    fetch: network.fetch,
    now: () => 1_790_000_000_000 + clock.time,
    setTimer: clock.setTimer,
    clearTimer: clock.clearTimer,
    log: (line) => state.logs.push(line),
  });
  return { uploader, clock, network, state, store: uploader.store };
}
const event = (serial, extra = {}) => ({
  id: `install-1-boot-${serial}`,
  session: 'session-1',
  name: 'heartbeat',
  params: { n: serial },
  ...extra,
});

// ------------------------------------------------------------------- endpoints

{
  const check = (endpoint, options) => checkEndpoint(endpoint, options).ok;
  assert(check('https://a.example.test/x', { profile: 'release', channel: 'store' }));
  for (const endpoint of ['http://127.0.0.1:8080/in', 'http://localhost/in']) {
    assert(check(endpoint, { profile: 'dev', channel: 'store' }), `${endpoint} in dev`);
    assert(check(endpoint, { profile: 'release', channel: 'lab' }), `${endpoint} in lab`);
    for (const channel of ['panel', 'internal', 'store'])
      assert(
        !check(endpoint, { profile: 'release', channel }),
        `${endpoint} refused in ${channel}`,
      );
  }
  assert(
    !check('http://stats.example.test/in', { profile: 'dev', channel: 'lab' }),
    'only loopback',
  );
  assert(!check('ftp://x.example.test/in', { profile: 'dev', channel: 'lab' }));
  assert(!check('https://u:p@x.example.test/in', {}), 'credentials in the URL');
  assert(!check(`https://x.example.test/${'a'.repeat(520)}`, {}), '512 bytes at most');
  assert(!check(undefined, {}));
  // A refused endpoint never sends, whatever else is true.
  const refused = rig({ endpoint: 'http://127.0.0.1:9/in', profile: 'release', channel: 'store' });
  await refused.uploader.accept(event(1));
  await refused.clock.advance(10 * 60_000);
  assert.equal(refused.network.requests.length, 0);
  assert.equal(refused.uploader.stats().endpoint_ok, false);
  assert(refused.state.logs.some((line) => line.includes('uploads are off')));
  const lab = rig({ endpoint: 'http://127.0.0.1:9/in', channel: 'lab' });
  await lab.uploader.accept(event(1));
  await lab.clock.advance(FLUSH_INTERVAL_MS);
  assert.equal(lab.network.requests.length, 1);
  assert.equal(lab.network.requests[0].init.credentials, 'omit');
  log('http loopback endpoints are accepted in dev and lab only; https always');
}

// -------------------------------------------------------------------- the uploader

{
  // Batches: at most 50 events, every 30 s, credentials omitted, deleted after a 2xx.
  const { uploader, clock, network, store } = rig();
  for (let serial = 1; serial <= 120; serial++) await uploader.accept(event(serial));
  assert.equal(store.queue.size, 120, 'persisted before acknowledged');
  await clock.advance(1);
  assert.deepEqual(
    network.requests.map((request) => request.events.length),
    [50, 50, 20],
    'a full queue drains in batches of at most 50',
  );
  assert.equal(store.queue.size, 0, 'deleted after the 2xx that names them');
  assert.equal(network.requests[0].url, ENDPOINT);
  assert.equal(network.requests[0].init.method, 'POST');
  assert.equal(network.requests[0].init.credentials, 'omit');
  assert.equal(network.requests[0].body.install, 'install-1');
  assert.deepEqual(Object.keys(network.requests[0].events[0]).sort(), [
    'at',
    'id',
    'name',
    'params',
    'session',
  ]);

  // A short queue waits for the 30 s tick.
  await uploader.accept(event(121));
  await clock.advance(FLUSH_INTERVAL_MS - 1);
  assert.equal(network.requests.length, 3);
  await clock.advance(1);
  assert.equal(network.requests.length, 4);
  assert.equal(uploader.stats().queued, 0);

  // 64 KiB bounds a batch before 50 events do.
  const big = rig();
  for (let serial = 1; serial <= 12; serial++)
    await big.uploader.accept(event(serial, { params: { pad: 'x'.repeat(10_000) } }));
  await big.clock.advance(FLUSH_INTERVAL_MS);
  for (const request of big.network.requests)
    assert(new TextEncoder().encode(JSON.stringify(request.body)).byteLength <= BATCH_BYTES);
  assert(big.network.requests.length > 1);
  assert.equal(big.network.ids.length, 12);
  assert(BATCH_EVENTS === 50);
  log('Batches hold at most 50 events or 64 KiB and leave the queue only after a naming 2xx');
}

{
  // Deletion only for ids the 2xx names; everything else stays and keeps its id.
  const { uploader, clock, network, store } = rig();
  for (let serial = 1; serial <= 4; serial++) await uploader.accept(event(serial));
  let first = true;
  network.respond = (request) => {
    if (!first) return { status: 503 };
    first = false;
    return { accepted: request.events.slice(0, 2).map((e) => e.id) };
  };
  await clock.advance(FLUSH_INTERVAL_MS);
  assert.deepEqual([...store.queue.keys()].sort(), ['install-1-boot-3', 'install-1-boot-4']);

  for (const answer of [
    { status: 500 },
    { status: 404 },
    'network',
    { body: { ok: true } },
    { body: 'accepted' },
  ]) {
    const run = rig();
    await run.uploader.accept(event(1));
    run.network.respond = () => answer;
    await run.clock.advance(FLUSH_INTERVAL_MS);
    assert.equal(run.network.requests.length, 1);
    assert.equal(run.store.queue.size, 1, `kept after ${JSON.stringify(answer)}`);
    assert.equal(run.uploader.stats().failed, 1);
  }
  log('Only a 2xx that names ids deletes them');
}

{
  // Retry: 5 s, 10 s, 20 s ... capped at 5 min, the same ids every time, reset by a success.
  const { uploader, clock, network } = rig();
  await uploader.accept(event(1));
  await uploader.accept(event(2));
  network.respond = () => ({ status: 503 });
  await clock.advance(FLUSH_INTERVAL_MS);
  const times = [clock.time];
  const delays = [
    RETRY_MIN_MS,
    10_000,
    20_000,
    40_000,
    80_000,
    160_000,
    RETRY_MAX_MS,
    RETRY_MAX_MS,
  ];
  for (const delay of delays) {
    await clock.advance(delay - 1);
    assert.equal(network.requests.length, times.length, `still waiting ${delay} ms`);
    await clock.advance(1);
    times.push(clock.time);
    assert.equal(network.requests.length, times.length);
  }
  const ids = network.requests.map((request) => request.events.map((e) => e.id).join());
  assert(
    ids.every((value) => value === ids[0]),
    'event ids are stable across retries',
  );
  const bodies = new Set(network.requests.map((request) => JSON.stringify(request.events)));
  assert.equal(bodies.size, 1, 'the same events, bit for bit');
  network.respond = (request) => ({ accepted: request.events.map((e) => e.id) });
  await clock.advance(RETRY_MAX_MS);
  assert.equal(uploader.stats().queued, 0);
  assert.equal(uploader.stats().failures, 0);
  log('Retries back off from 5 s to 5 min with stable event ids');
}

{
  // Offline waits for `online`; no timers spin meanwhile.
  const { uploader, clock, network, state } = rig({ online: false });
  await uploader.accept(event(1));
  await clock.advance(10 * 60_000);
  assert.equal(network.requests.length, 0);
  assert.deepEqual(clock.pending(), [], 'nothing is scheduled while offline');
  state.online = true;
  uploader.online();
  await clock.advance(FLUSH_INTERVAL_MS);
  assert.equal(network.requests.length, 1);
  assert.equal(uploader.stats().queued, 0);

  // A request that fails while the browser reports offline waits for `online`, not a timer.
  const flaky = rig();
  await flaky.uploader.accept(event(1));
  flaky.network.respond = () => {
    flaky.state.online = false;
    return 'network';
  };
  await flaky.clock.advance(FLUSH_INTERVAL_MS);
  assert.equal(flaky.network.requests.length, 1);
  await flaky.clock.advance(10 * 60_000);
  assert.equal(flaky.network.requests.length, 1);
  flaky.network.respond = (request) => ({ accepted: request.events.map((e) => e.id) });
  flaky.state.online = true;
  flaky.uploader.online();
  await flaky.clock.advance(FLUSH_INTERVAL_MS);
  assert.equal(flaky.uploader.stats().queued, 0);
  log('Offline waits for the online event');
}

{
  // Consent: nothing is sent while it is not allowed; queued events wait for it.
  const { uploader, clock, network, state } = rig({ allowed: false });
  for (let serial = 1; serial <= 60; serial++) await uploader.accept(event(serial));
  await clock.advance(5 * 60_000);
  assert.equal(network.requests.length, 0, 'no consent, no request');
  assert.equal(uploader.stats().queued, 60);
  await uploader.hidden();
  assert.equal(network.requests.length, 0, 'not even on hide');
  state.allowed = true;
  uploader.consentChanged();
  await clock.advance(1);
  assert.equal(network.ids.length, 60);

  // A withdrawal deletes what is unsent and an in-flight batch cannot bring it back.
  const withdrawn = rig();
  for (let serial = 1; serial <= 3; serial++) await withdrawn.uploader.accept(event(serial));
  await withdrawn.uploader.clear();
  assert.equal(withdrawn.store.queue.size, 0);
  await withdrawn.clock.advance(5 * 60_000);
  assert.equal(withdrawn.network.requests.length, 0);
  log('No send without consent; clear() deletes unsent events');
}

{
  // The queue survives a reload: a new uploader on the same store sends the old events once.
  const first = rig({ allowed: true });
  first.network.respond = () => ({ status: 503 });
  for (let serial = 1; serial <= 5; serial++) await first.uploader.accept(event(serial));
  await first.clock.advance(FLUSH_INTERVAL_MS);
  assert.equal(first.store.queue.size, 5);
  const second = rig({ store: first.store });
  await second.uploader.load();
  assert.equal(second.uploader.stats().queued, 5);
  await second.uploader.accept(event(6));
  // A duplicate accept (same id) while the event is queued is idempotent.
  await second.uploader.accept(event(6));
  assert.equal(second.uploader.stats().duplicates, 1);
  await second.clock.advance(FLUSH_INTERVAL_MS);
  assert.deepEqual(
    second.network.ids,
    [1, 2, 3, 4, 5, 6].map((n) => `install-1-boot-${n}`),
  );
  log('The queue survives a reload and delivers each id once');
}

{
  // Cap: 10,000 events. At the cap nothing is accepted, nothing below it is lost, and the
  // overflow is logged once.
  const { uploader, state, store } = rig({ allowed: false });
  for (let serial = 1; serial <= QUEUE_EVENTS; serial++)
    uploader.accept(event(serial, { params: {} }));
  await turns();
  assert.equal(uploader.stats().queued, QUEUE_EVENTS);
  assert.equal(await uploader.accept(event(QUEUE_EVENTS + 1)), false);
  assert.equal(await uploader.accept(event(QUEUE_EVENTS + 2)), false);
  assert.equal(uploader.stats().overflow, 2);
  assert.equal(state.logs.filter((line) => line.includes('queue full')).length, 1);
  assert.equal(store.queue.size, QUEUE_EVENTS);

  // The 4 MiB cap.
  const bytes = rig({ allowed: false });
  let accepted = 0;
  for (let serial = 1; serial <= 100; serial++)
    if (await bytes.uploader.accept(event(serial, { params: { pad: 'x'.repeat(100_000) } })))
      accepted++;
  assert(accepted > 30 && accepted < 100, `${accepted} events fit in 4 MiB`);
  assert(bytes.uploader.stats().queued_bytes <= 4 * 1024 * 1024);
  log('The queue caps at 10,000 events or 4 MiB, counts overflow and logs it once');
}

{
  // Hidden: one batch with keepalive.
  const { uploader, network } = rig();
  await uploader.accept(event(1));
  await uploader.hidden();
  assert.equal(network.requests.length, 1);
  assert.equal(network.requests[0].init.keepalive, true);
  const idle = rig();
  await idle.uploader.accept(event(1));
  await idle.clock.advance(FLUSH_INTERVAL_MS);
  assert.equal(idle.network.requests[0].init.keepalive, false);
}

// ------------------------------------------------------------------- the slice

class FakeHostClass {
  static last = null;
  constructor(bindings, hostJson, journal) {
    FakeHostClass.last = this;
    this.bindings = JSON.parse(bindings);
    this.hostJson = JSON.parse(hostJson);
    this.journal = journal;
    this.facts = [];
    this.attached = [];
    this.beforeCalls = [];
    this.batch = [];
    this.outbox = [];
    this.allowed = false;
    this.answers = [];
    this.consentWrite = null;
    this.journalWrites = [];
    this.persisted = [];
    this.suspended = 0;
    this.restorableReports = [];
    this.committedWrites = [];
    this.retiredSlots = [];
    this.flushResults = [];
    this.neutralDue = false;
  }
  host_fact(json) {
    this.facts.push(JSON.parse(json));
  }
  attach(simulation, launch) {
    this.attached.push({ simulation, launch: JSON.parse(launch) });
  }
  drain() {
    const out = JSON.stringify(this.outbox);
    this.outbox = [];
    return out;
  }
  pump() {
    return this.drain();
  }
  before_step(simulation, input, hostMs) {
    this.beforeCalls.push(hostMs);
    const frame = JSON.parse(input);
    frame.messages = [...(frame.messages ?? []), ...this.batch];
    return JSON.stringify(frame);
  }
  after_step() {
    return this.drain();
  }
  suspend() {
    this.suspended++;
    return this.drain();
  }
  step_failed() {
    this.failed = (this.failed ?? 0) + 1;
  }
  neutral_step_due() {
    return this.neutralDue;
  }
  restorable_slots(json) {
    this.restorableReports.push(JSON.parse(json));
  }
  committed(json) {
    this.committedWrites.push(JSON.parse(json));
  }
  slot_retired(slot) {
    this.retiredSlots.push(slot);
  }
  persistence_flush_result(id, committed, tick, failReason) {
    this.flushResults.push({ id, committed, tick, failReason: failReason ?? null });
  }
  sheet_answer(choice) {
    this.answers.push(choice);
    if (choice === 'accept') this.allowed = true;
    if (choice === 'decline') this.allowed = false;
    this.consentWrite = JSON.stringify({ answer: choice });
  }
  take_consent_write() {
    const write = this.consentWrite;
    this.consentWrite = null;
    return write;
  }
  analytics_allowed() {
    return this.allowed;
  }
  take_journal_write() {
    return this.journalWrites.shift() ?? undefined;
  }
  journal_version() {
    return 7;
  }
  journal_persisted(version) {
    this.persisted.push(version);
  }
  effect_log_json() {
    return JSON.stringify(this.effectLog ?? []);
  }
  host_log_json() {
    return '[]';
  }
  request_log_json() {
    return '[]';
  }
}

class FakeSheet {
  shown = [];
  mode = null;
  constructor({ onChoice }) {
    this.onChoice = onChoice;
  }
  show(message) {
    this.shown.push(message);
    this.mode = message.mode;
  }
  hide() {
    this.mode = null;
  }
  visible() {
    return this.mode !== null;
  }
  choose(choice) {
    this.mode = null;
    this.onChoice(choice);
  }
}

function sliceEnv(clock) {
  const documentTarget = new Surface();
  documentTarget.hidden = false;
  documentTarget.documentElement = {};
  const windowTarget = new Surface();
  windowTarget.matchMedia = (query) => ({ matches: query.includes('reduced-motion') });
  windowTarget.getComputedStyle = () => ({ fontSize: '20px' });
  const FakeDate = class extends Date {
    static now() {
      return 1_790_000_000_000 + clock.time;
    }
    getTimezoneOffset() {
      return -120;
    }
  };
  return {
    document: documentTarget,
    window: windowTarget,
    navigator: {
      language: 'de-DE',
      userAgentData: { platform: 'macOS' },
      getBattery: async () => ({ charging: false, level: 0.15 }),
    },
    performance: { timeOrigin: 1_000_000, now: () => clock.time },
    Date: FakeDate,
    crypto: globalThis.crypto,
  };
}

async function sliceRig({ stored, bindings = {}, journal, persistence = null } = {}) {
  const clock = new FakeClock();
  const store = new MemoryPlatformStore();
  if (stored) await store.put('consent', JSON.stringify(stored));
  if (journal) await store.put('journal', journal);
  const network = new FakeNetwork();
  const env = sliceEnv(clock);
  const slice = await PlatformSlice.create({
    HostClass: FakeHostClass,
    bindings: {
      profile: 'dev',
      channel: 'lab',
      analytics: { provider: 'first_party', endpoint: ENDPOINT },
      consent: { sheet_regime: 'gdpr', sheet_text: 'Hello' },
      ...bindings,
    },
    manifest: { app_version: '1.2.3', build: 42 },
    appId: 'game',
    persistence,
    store,
    env,
    makeSheet: (options) => new FakeSheet(options),
    uploaderOptions: {
      fetch: network.fetch,
      setTimer: clock.setTimer,
      clearTimer: clock.clearTimer,
      now: () => 1_790_000_000_000 + clock.time,
    },
  });
  await turns();
  return { slice, host: FakeHostClass.last, clock, store, network, env };
}

{
  // The session facts and the clock samples.
  const { slice, host, clock, env } = await sliceRig();
  assert.deepEqual(host.hostJson, {
    app_version: '1.2.3',
    build: 42,
    os: 'macOS',
    locale: 'de-DE',
    device_class: 'browser',
    test_mode: false,
    entropy: host.hostJson.entropy,
  });
  assert.match(host.hostJson.entropy, /^[0-9a-f]{32}$/);
  assert.equal(host.bindings.channel, 'lab');
  assert.equal(host.journal, undefined, 'the first run has no journal');

  const simulation = { id: 'sim-1' };
  slice.attach(simulation);
  assert.deepEqual(host.attached[0].launch, { cold: true, previous_exit: 'unknown' });
  const clocks = () => host.facts.filter((fact) => fact.kind === 'clock');
  assert.equal(clocks().length, 1, 'a sample at attach');
  const [first] = clocks();
  assert.deepEqual(first, {
    kind: 'clock',
    utc_ms: 1_790_000_000_000,
    utc_offset_min: 120,
    monotonic_ms: 1_000_000,
    boot: slice.bootId,
    trust: 'device',
  });
  const environment = host.facts.find((fact) => fact.kind === 'environment');
  assert.deepEqual(environment, {
    kind: 'environment',
    reduce_motion: true,
    text_scale_percent: 125,
    low_power: true, // 15 % and not charging
  });

  // Every 60 s while stepping, and not before.
  const lead = { actions: {}, messages: [] };
  for (let ms = 1000; ms < CLOCK_INTERVAL_MS; ms += 1000) {
    clock.time = ms;
    slice.beforeStep(simulation, lead, ms);
  }
  assert.equal(clocks().length, 1);
  clock.time = CLOCK_INTERVAL_MS;
  slice.beforeStep(simulation, lead, CLOCK_INTERVAL_MS);
  assert.equal(clocks().length, 2);
  clock.time = 2 * CLOCK_INTERVAL_MS + 5;
  slice.beforeStep(simulation, lead, 2 * CLOCK_INTERVAL_MS + 5);
  assert.equal(clocks().length, 3);
  assert(
    clocks().every((fact) => fact.boot === slice.bootId),
    'one boot per page load',
  );
  assert.equal(clocks()[2].monotonic_ms, 1_000_000 + 2 * CLOCK_INTERVAL_MS + 5);

  // A return to visible: lifecycle, resumed and a fresh sample (the environment is only
  // sent when it changed).
  const before = host.facts.length;
  env.document.hidden = true;
  for (const callback of env.document.listeners.visibilitychange) callback();
  assert.equal(host.suspended, 1);
  assert.deepEqual(
    host.facts.slice(before).map((fact) => fact.state),
    ['background'],
  );
  clock.time += 90_000;
  env.document.hidden = false;
  for (const callback of env.document.listeners.visibilitychange) callback();
  assert.deepEqual(
    host.facts.slice(before).map((fact) => fact.kind),
    ['lifecycle', 'lifecycle', 'resumed', 'clock'],
  );
  assert.equal(clocks().length, 4);
  assert.equal(clocks()[3].utc_ms, 1_790_000_000_000 + clock.time);

  // The batch the driver adds comes back without the lead's own messages.
  host.batch = [{ channel: 'engine.platform@1', entity: 'e', payload: {} }];
  const batch = slice.beforeStep(
    simulation,
    { actions: { a: 1 }, messages: [{ channel: 'kernel', entity: 'k', payload: {} }] },
    clock.time + 16,
  );
  assert.deepEqual(
    batch.map((message) => message.channel),
    ['engine.platform@1'],
  );

  // A second simulation in the same page load is a new session, not a cold launch, with
  // its own event id space.
  slice.attach({ id: 'sim-2' });
  assert.deepEqual(host.attached[1].launch, { cold: false, previous_exit: 'unknown' });
  log('Clock samples at attach, on resume and every 60 s; one boot per page load');
}

{
  // The effect serial the restored world already held is recorded at attach, before any
  // step: the telemetry check counts a page load's own events from it, so an event emitted
  // between ready and the check's first read is not missed.
  const { slice, host } = await sliceRig();
  assert.equal(slice.status().effect_baseline, 0, 'no attach, no baseline');
  host.effectLog = [
    { serial: 380, tick: 1, effect: {} },
    { serial: 381, tick: 2, effect: {} },
  ];
  slice.attach({ id: 'restored' });
  host.effectLog.push({ serial: 382, tick: 3, effect: {} });
  assert.equal(slice.status().effect_baseline, 381);
  assert.equal(slice.hook().effectLog().at(-1).serial, 382);
  log('The restored effect serial is recorded at attach');
}

{
  // Effects become uploader events with stable ids; consent gates the upload.
  const { slice, host, clock, network } = await sliceRig();
  const simulation = {};
  slice.attach(simulation);
  const effect = (serial, name = 'heartbeat') => ({
    type: 'effect',
    serial,
    session: 'session-1',
    effect: { effect: 'analytics.event', name, params: { n: serial } },
  });
  host.outbox = [effect(1), effect(2)];
  slice.afterStep(simulation, 10);
  await turns();
  const install = slice.installId;
  assert.deepEqual(slice.eventIds ?? slice.hook().eventIds(), [
    `${install}-${slice.bootId}-1`,
    `${install}-${slice.bootId}-2`,
  ]);
  // The test hook reads the queue as stored: the telemetry check waits on it before a reload.
  assert.deepEqual((await slice.hook().storedEventIds()).sort(), slice.hook().eventIds().sort());
  await clock.advance(5 * 60_000);
  assert.equal(network.requests.length, 0, 'the driver has not allowed analytics');

  // The sheet: shown, answered, persisted; accepting opens the gate.
  host.outbox = [{ type: 'sheet', mode: 'gather', regime: 'gdpr', text: 'Hello', answer: null }];
  slice.afterStep(simulation, 20);
  assert.equal(slice.sheet.shown.length, 1);
  assert.equal(slice.status().sheet_visible, true);
  slice.sheet.choose('accept');
  await turns();
  assert.deepEqual(host.answers, ['accept']);
  assert.equal(await slice.store.get('consent'), JSON.stringify({ answer: 'accept' }));
  await clock.advance(FLUSH_INTERVAL_MS);
  assert.equal(network.ids.length, 2);
  assert.equal(slice.status().uploader.queued, 0);

  // A later decline is a withdrawal: events waiting in the queue are deleted.
  host.outbox = [effect(3)];
  slice.afterStep(simulation, 30);
  host.outbox = [
    { type: 'sheet', mode: 'privacy_options', regime: 'gdpr', text: 'Hello', answer: 'accept' },
  ];
  slice.afterStep(simulation, 40);
  slice.sheet.choose('decline');
  await turns();
  assert.equal(slice.status().uploader.queued, 0, 'unsent events are deleted on withdrawal');
  assert.deepEqual(
    await slice.hook().storedEventIds(),
    [],
    'reload cannot recover withdrawn events',
  );
  await clock.advance(5 * 60_000);
  assert.equal(network.ids.length, 2, 'and nothing more is sent');

  // A second attach gives its serials a distinct boot suffix.
  slice.attach({});
  host.allowed = true;
  host.outbox = [effect(1)];
  slice.afterStep({}, 50);
  const last = slice.hook().eventIds().at(-1);
  assert.equal(last, `${install}-${slice.bootId}.2-1`);
  assert.notEqual(last, `${install}-${slice.bootId}-1`);
  log('Forwarded effects become uploader events; the sheet answer opens or closes the gate');
}

{
  // The stored answer: the install id and the answer live in IndexedDB beside the journal
  // and are handed to the driver at construction, so attach reports them; a first run has
  // none.
  const first = await sliceRig();
  assert.equal(first.host.hostJson.consent, undefined, 'a first attach has no stored answer');
  const again = await sliceRig({
    stored: { answer: 'decline', utc_ms: 5 },
    journal: new Uint8Array([1, 2, 3]),
  });
  assert.deepEqual(again.host.hostJson.consent, { answer: 'decline', utc_ms: 5 });
  assert.deepEqual([...again.host.journal], [1, 2, 3], 'the journal bytes reach the driver');
  const install = await first.store.get('install');
  assert.equal(install, first.slice.installId);
  const reload = await PlatformSlice.create({
    HostClass: FakeHostClass,
    bindings: { analytics: { provider: 'first_party', endpoint: ENDPOINT } },
    manifest: {},
    appId: 'game',
    store: first.store,
    env: sliceEnv(new FakeClock()),
    makeSheet: (options) => new FakeSheet(options),
  });
  assert.equal(reload.installId, install, 'the install id survives a reload');
  assert.notEqual(reload.bootId, first.slice.bootId, 'a new boot per page load');
  // Journal writes reach storage before the driver is told.
  const { slice, host, store } = await sliceRig();
  slice.attach({});
  host.journalWrites = [new Uint8Array([9, 9])];
  slice.afterStep({}, 5);
  assert.deepEqual(host.persisted, [], 'not before the write completes');
  await turns();
  assert.deepEqual([...(await store.get('journal'))], [9, 9]);
  assert.deepEqual(host.persisted, [7]);
  log('The install id, journal and consent answer persist; a first attach has no stored answer');
}

{
  // The profile and channel come from the bindings the slice reads; the endpoint rule
  // follows them.
  const dev = await sliceRig({
    bindings: {
      profile: 'dev',
      channel: 'store',
      analytics: { provider: 'first_party', endpoint: 'http://127.0.0.1:1/in' },
    },
  });
  assert.equal(dev.slice.status().uploader.endpoint_ok, true);
  const lab = await sliceRig({
    bindings: {
      profile: 'release',
      channel: 'lab',
      analytics: { provider: 'first_party', endpoint: 'http://localhost:1/in' },
    },
  });
  assert.equal(lab.slice.status().uploader.endpoint_ok, true);
  for (const channel of ['panel', 'internal', 'store']) {
    const refused = await sliceRig({
      bindings: {
        profile: 'release',
        channel,
        analytics: { provider: 'first_party', endpoint: 'http://127.0.0.1:1/in' },
      },
    });
    assert.equal(refused.slice.status().uploader.endpoint_ok, false, channel);
  }
  // No profile or channel at all is the strictest build.
  const bare = await sliceRig({
    bindings: {
      profile: undefined,
      channel: undefined,
      analytics: { provider: 'first_party', endpoint: 'http://127.0.0.1:1/in' },
    },
  });
  assert.equal(bare.slice.status().uploader.endpoint_ok, false);
  log('Profile and channel come from platform.json; non-https endpoints need dev or lab');
}

{
  // A fault stops the slice without throwing into the frame loop.
  const { slice, host } = await sliceRig();
  slice.attach({});
  host.before_step = () => {
    throw new Error('Wasm trap');
  };
  assert.deepEqual(slice.beforeStep({}, { actions: {}, messages: [] }, 5), []);
  assert.equal(slice.status().usable, false);
  assert.match(slice.status().fault, /Wasm trap/);
  assert.doesNotThrow(() => slice.afterStep({}, 6));
  log('A fault stops the slice without reaching the frame loop');
}

{
  // PS-8: EI-438 commit barrier (restorableSlots, progressCommitted, slotRetired),
  // persistence.flush settlement and neutralStepDue.
  const listeners = new Map();
  let enabled = true;
  let saveable = true;
  let flushBehavior = async (reason) => {
    for (const cb of listeners.get('progressCommitted') ?? [])
      cb({ slot: 'progress:g:1', slotIndex: 1, generation: 2, tick: 77, json: '{"v":2}' });
    return { reason, exact: { ok: true, tick: 77 }, progress: { ok: true, tick: 77 } };
  };
  const fakePersistence = {
    gameId: 'games.test',
    status: () => ({ enabled }),
    canSave: () => saveable,
    on(type, cb) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(cb);
      return () => listeners.get(type).delete(cb);
    },
    flush: (reason) => flushBehavior(reason),
  };
  const { slice, host } = await sliceRig({ persistence: fakePersistence });
  slice.attach({ id: 'sim-ps8' });

  for (const cb of listeners.get('restorableSlots') ?? [])
    cb({ slots: [{ slot: 0, json: '{"format":"engine-progress-save"}' }] });
  assert.deepEqual(host.restorableReports, [
    [{ slot: 0, json: '{"format":"engine-progress-save"}' }],
  ]);

  // persistence.flush -> commits progress first, then settles committed{tick}.
  host.outbox = [{ type: 'persistence_flush', id: 11, reason: 'shop' }];
  slice.afterStep({ id: 'sim-ps8' }, 100);
  await turns();
  assert.deepEqual(host.committedWrites, [[{ slot: 1, json: '{"v":2}' }]]);
  assert.deepEqual(host.flushResults, [{ id: 11, committed: true, tick: 77, failReason: null }]);

  // Busy persistence reports failed{busy}; disabled reports failed{io}.
  saveable = false;
  host.outbox = [{ type: 'persistence_flush', id: 12, reason: 'busy' }];
  slice.afterStep({ id: 'sim-ps8' }, 120);
  await turns();
  assert.deepEqual(host.flushResults.at(-1), {
    id: 12,
    committed: false,
    tick: 0,
    failReason: 'busy',
  });
  saveable = true;
  enabled = false;
  host.outbox = [{ type: 'persistence_flush', id: 13, reason: 'disabled' }];
  slice.afterStep({ id: 'sim-ps8' }, 140);
  await turns();
  assert.deepEqual(host.flushResults.at(-1), {
    id: 13,
    committed: false,
    tick: 0,
    failReason: 'io',
  });

  // A flush from session 1 settling after session 2 attaches must NOT settle session 2's id.
  enabled = true;
  saveable = true;
  let releaseOldFlush;
  flushBehavior = () =>
    new Promise((resolve) => {
      releaseOldFlush = () =>
        resolve({ reason: 'old', exact: { ok: true, tick: 5 }, progress: { ok: true, tick: 5 } });
    });
  host.outbox = [{ type: 'persistence_flush', id: 1, reason: 'old' }];
  slice.afterStep({ id: 'sim-ps8' }, 150);
  slice.attach({ id: 'sim-ps8-next' });
  const beforeStale = host.flushResults.length;
  releaseOldFlush();
  await turns();
  assert.equal(
    host.flushResults.length,
    beforeStale,
    'stale session flush never settles new session',
  );

  // Slot retirement forwards after transaction completion.
  for (const cb of listeners.get('slotRetired') ?? []) cb({ slot: 'progress:g:0', slotIndex: 0 });
  assert.deepEqual(host.retiredSlots, [0]);

  // neutralStepDue reflects the Rust driver flag and fails closed if slice stops.
  host.neutralDue = true;
  assert.equal(slice.neutralStepDue(160), true);
  host.neutralDue = false;
  assert.equal(slice.neutralStepDue(160), false);
  assert.equal(slice.status().restorable_reports, 1);
  assert.equal(slice.status().commits, 1);
  assert.equal(slice.status().retirements, 1);
  assert.equal(slice.status().flushes, 4);
  log('PS-8 commit barrier, persistence.flush and neutralStepDue passed');
}

console.log('Ship telemetry host checks passed');
