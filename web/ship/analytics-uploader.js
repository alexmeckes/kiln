// First-party analytics upload for the ship shell (WEB-6). The simulation emits
// `analytics.event` effects, the Rust driver forwards them while its `analytics` facet is
// `allowed`, and this uploader moves them to the endpoint named by the bindings. It is
// plain JavaScript over injected devices (fetch, timers, storage, the page's events), so
// check-ship-telemetry-host.mjs drives it on a fake clock.
//
// Guarantees:
// - An event is persisted to the queue before `accept()` resolves, and leaves the queue only
//   after a 2xx response that names its id.
// - Ids are fixed when the event is accepted, so a retry sends the same id and the endpoint
//   can deduplicate.
// - Nothing is sent while consent is not allowed, offline or without a valid endpoint.
//   Events accepted before a later denial stay queued until consent returns or `clear()`.
// - The queue stops accepting at 10,000 events or 4 MiB and counts `overflow`; nothing
//   below the cap is ever dropped.

export const BATCH_EVENTS = 50;
export const BATCH_BYTES = 64 * 1024;
export const FLUSH_INTERVAL_MS = 30_000;
export const RETRY_MIN_MS = 5_000;
export const RETRY_MAX_MS = 5 * 60_000;
export const QUEUE_EVENTS = 10_000;
export const QUEUE_BYTES = 4 * 1024 * 1024;
export const REQUEST_TIMEOUT_MS = 20_000;
export const ENDPOINT_BYTES = 512;
// The object around the events: version, install id and send time.
const ENVELOPE_OVERHEAD = 200;

const encoder = new TextEncoder();
const byteLength = (text) => encoder.encode(text).byteLength;

// `https://` always; `http://127.0.0.1` and `http://localhost` only in the `dev` profile and
// the `lab` channel (the precedent is `consent.debug_geography`). A `panel`, `internal` or
// `store` export refuses every other endpoint.
export function checkEndpoint(endpoint, { profile = 'release', channel = 'store' } = {}) {
  if (typeof endpoint !== 'string' || !endpoint) return { ok: false, reason: 'no endpoint' };
  if (byteLength(endpoint) > ENDPOINT_BYTES)
    return { ok: false, reason: 'endpoint over 512 bytes' };
  let url;
  try {
    url = new URL(endpoint);
  } catch {
    return { ok: false, reason: 'endpoint is not a URL' };
  }
  if (url.username || url.password) return { ok: false, reason: 'endpoint carries credentials' };
  if (url.protocol === 'https:') return { ok: true, url: url.href };
  const local = url.protocol === 'http:' && ['127.0.0.1', 'localhost'].includes(url.hostname);
  if (local && (profile === 'dev' || channel === 'lab')) return { ok: true, url: url.href };
  return {
    ok: false,
    reason: local
      ? 'http endpoints are accepted in the dev profile and the lab channel only'
      : 'endpoint must be https',
  };
}

export class AnalyticsUploader {
  // store: { putEvents(records), deleteEvents(ids), allEvents(), clearEvents() } (async)
  // isAllowed(): whether the driver's `analytics` facet is allowed
  constructor({
    endpoint,
    profile,
    channel,
    store,
    installId,
    isAllowed,
    fetch: fetchImpl = globalThis.fetch?.bind(globalThis),
    now = () => Date.now(),
    setTimer = (callback, ms) => setTimeout(callback, ms),
    clearTimer = (id) => clearTimeout(id),
    isOnline = () => globalThis.navigator?.onLine !== false,
    log = () => {},
  }) {
    this.check = checkEndpoint(endpoint, { profile, channel });
    this.store = store;
    this.installId = installId;
    this.isAllowed = isAllowed;
    this.fetch = fetchImpl;
    this.now = now;
    this.setTimer = setTimer;
    this.clearTimer = clearTimer;
    this.isOnline = isOnline;
    this.log = log;
    this.queue = [];
    this.ids = new Set();
    this.bytes = 0;
    this.counter = 0;
    this.writes = [];
    this.writing = false;
    this.sending = null;
    this.timer = null;
    this.timerFull = false;
    this.retryTimer = null;
    this.failures = 0;
    this.generation = 0;
    this.overflowLogged = false;
    this.counts = {
      accepted: 0,
      sent: 0,
      batches: 0,
      failed: 0,
      overflow: 0,
      persist_failures: 0,
      duplicates: 0,
    };
    this.lastStatus = null;
    if (!this.check.ok) this.log(`analytics uploads are off: ${this.check.reason}`);
  }

  // Reads what an earlier page load left in the queue.
  async load() {
    let records = [];
    try {
      records = await this.store.allEvents();
    } catch (error) {
      this.counts.persist_failures++;
      this.log(`analytics queue unreadable: ${error?.message ?? error}`);
    }
    records.sort((a, b) => a.at - b.at || a.n - b.n);
    for (const record of records) {
      if (this.ids.has(record.id)) continue;
      this.queue.push(record);
      this.ids.add(record.id);
      this.bytes += record.bytes;
    }
    this.counter = records.reduce((top, record) => Math.max(top, record.n + 1), 0);
    this.schedule();
  }

  // event: { id, session, name, params }. Resolves true once the event is persisted (or, with
  // unreadable storage, held in memory), false on overflow or withdrawal before persistence.
  accept(event) {
    if (this.store.consentExpired) return Promise.resolve(false);
    if (this.ids.has(event.id)) {
      this.counts.duplicates++;
      return Promise.resolve(true);
    }
    const body = {
      id: event.id,
      session: event.session,
      name: event.name,
      params: event.params ?? {},
      at: this.now(),
    };
    const bytes = byteLength(JSON.stringify(body)) + 1;
    if (this.queue.length >= QUEUE_EVENTS || this.bytes + bytes > QUEUE_BYTES) {
      this.counts.overflow++;
      if (!this.overflowLogged) {
        this.overflowLogged = true;
        this.log(`analytics queue full at ${this.queue.length} events: new events are dropped`);
      }
      return Promise.resolve(false);
    }
    const record = { id: body.id, at: body.at, n: this.counter++, bytes, body };
    this.queue.push(record);
    this.ids.add(record.id);
    this.bytes += bytes;
    this.counts.accepted++;
    const persisted = new Promise((resolve) => this.writes.push({ record, resolve }));
    if (!this.writing) {
      this.writing = true;
      queueMicrotask(() => this.commit());
    }
    this.schedule();
    return persisted;
  }

  // One transaction for every event accepted in the same turn.
  async commit() {
    const writes = this.writes.splice(0);
    this.writing = false;
    if (!writes.length) return;
    try {
      await this.store.putEvents(writes.map((write) => write.record));
    } catch (error) {
      this.counts.persist_failures++;
      this.log(`analytics queue not persisted: ${error?.message ?? error}`);
    }
    if (this.store.consentExpired) this.discardPending();
    for (const write of writes) write.resolve(!this.store.consentExpired);
  }

  // Whether a flush could run now.
  ready() {
    return (
      this.check.ok &&
      !this.store.consentExpired &&
      this.isAllowed() &&
      this.isOnline() &&
      Boolean(this.fetch)
    );
  }

  // Arms the 30 s timer while there is something to send and nothing to wait for; a full
  // batch does not wait for it.
  schedule() {
    if (this.retryTimer !== null || this.sending) return;
    if (!this.queue.length || !this.ready()) return;
    const full = this.queue.length >= BATCH_EVENTS;
    if (this.timer !== null) {
      if (!full || this.timerFull) return;
      this.clearTimer(this.timer);
    }
    this.timerFull = full;
    this.timer = this.setTimer(
      () => {
        this.timer = null;
        this.flush();
      },
      full ? 0 : FLUSH_INTERVAL_MS,
    );
  }

  // The driver's consent facet changed, or the page came back online.
  consentChanged() {
    this.schedule();
  }
  online() {
    if (this.retryTimer !== null) {
      this.clearTimer(this.retryTimer);
      this.retryTimer = null;
    }
    this.failures = 0;
    this.schedule();
  }

  // The page is hidden: one batch now, with keepalive so the browser finishes it.
  hidden() {
    return this.flush({ keepalive: true, single: true });
  }

  // Sends batches until the queue is empty or one fails.
  flush({ keepalive = false, single = false } = {}) {
    if (this.sending) return this.sending;
    if (!this.ready() || !this.queue.length || this.retryTimer !== null) return Promise.resolve();
    if (this.timer !== null) {
      this.clearTimer(this.timer);
      this.timer = null;
    }
    this.sending = this.drain({ keepalive, single }).finally(() => {
      this.sending = null;
      this.schedule();
    });
    return this.sending;
  }

  batch() {
    const events = [];
    let bytes = ENVELOPE_OVERHEAD;
    for (const record of this.queue) {
      if (events.length >= BATCH_EVENTS || bytes + record.bytes > BATCH_BYTES) break;
      events.push(record);
      bytes += record.bytes;
    }
    return events;
  }

  async drain({ keepalive, single }) {
    while (this.queue.length && this.ready()) {
      const generation = this.generation;
      const records = this.batch();
      const ok = await this.send(records, generation, keepalive);
      if (!ok) return;
      if (single) return;
    }
  }

  // True when the endpoint named at least one id.
  async send(records, generation, keepalive) {
    const payload = JSON.stringify({
      v: 1,
      install: this.installId,
      sent_at: this.now(),
      events: records.map((record) => record.body),
    });
    let named = null;
    let status = 'network';
    const abort = typeof AbortController === 'function' ? new AbortController() : null;
    const timeout = abort ? this.setTimer(() => abort.abort(), REQUEST_TIMEOUT_MS) : null;
    try {
      const response = await this.store.startUpload(() => {
        if (generation !== this.generation || !this.ready()) return;
        return this.fetch(this.check.url, {
          method: 'POST',
          headers: { 'content-type': 'text/plain;charset=UTF-8' },
          body: payload,
          credentials: 'omit',
          referrerPolicy: 'no-referrer',
          cache: 'no-store',
          keepalive,
          signal: abort?.signal,
        });
      });
      if (!response) {
        if (this.store.consentExpired) this.discardPending();
        return false;
      }
      status = response.status;
      if (response.ok) {
        const answer = await response.json();
        if (Array.isArray(answer?.accepted))
          named = new Set(answer.accepted.filter((id) => typeof id === 'string'));
        else status = 'unnamed';
      }
    } catch (error) {
      status = error?.name === 'AbortError' ? 'timeout' : 'network';
    } finally {
      if (timeout !== null) this.clearTimer(timeout);
    }
    this.lastStatus = status;
    this.counts.batches++;
    const delivered = named ? records.filter((record) => named.has(record.id)) : [];
    if (!delivered.length) {
      this.failed();
      return false;
    }
    this.failures = 0;
    this.counts.sent += delivered.length;
    // A clear() since this batch left already emptied the queue and the store.
    if (generation === this.generation) await this.remove(delivered);
    return true;
  }

  async remove(records) {
    const gone = new Set(records.map((record) => record.id));
    this.queue = this.queue.filter((record) => !gone.has(record.id));
    for (const record of records) {
      this.ids.delete(record.id);
      this.bytes -= record.bytes;
    }
    try {
      await this.store.deleteEvents([...gone]);
    } catch (error) {
      this.counts.persist_failures++;
      this.log(`analytics queue not trimmed: ${error?.message ?? error}`);
    }
  }

  // Backoff 5 s, 10 s, ... to 5 min. Offline waits for the `online` event instead.
  failed() {
    this.counts.failed++;
    this.failures++;
    if (!this.isOnline()) return;
    const wait = Math.min(RETRY_MIN_MS * 2 ** (this.failures - 1), RETRY_MAX_MS);
    this.retryTimer = this.setTimer(() => {
      this.retryTimer = null;
      this.flush();
    }, wait);
  }

  // The player withdrew consent: unsent events are deleted, not held for a later grant.
  discardPending() {
    this.generation++;
    // The store orders transactions already submitted. Cancel this turn's batch before
    // its microtask can submit a new put after the clear transaction.
    for (const write of this.writes.splice(0)) write.resolve(false);
    this.queue = [];
    this.ids.clear();
    this.bytes = 0;
    for (const id of [this.timer, this.retryTimer]) if (id !== null) this.clearTimer(id);
    this.timer = this.retryTimer = null;
    this.failures = 0;
  }

  async clear() {
    this.discardPending();
    try {
      await this.store.clearEvents();
    } catch (error) {
      this.counts.persist_failures++;
      this.log(`analytics queue not cleared: ${error?.message ?? error}`);
    }
  }

  stats() {
    return {
      ...this.counts,
      queued: this.queue.length,
      queued_bytes: this.bytes,
      sending: Boolean(this.sending),
      failures: this.failures,
      last_status: this.lastStatus,
      allowed: Boolean(this.isAllowed()),
      endpoint_ok: this.check.ok,
      endpoint_reason: this.check.ok ? null : this.check.reason,
    };
  }
}
