// Fetch/credential lifecycle only. Ownership, prediction, replay and authoritative
// checkpoints remain in the compiled Rust simulation. One host per simulation.
const MAX_REPLY_BYTES = 8 * 1024 * 1024 + 256 * 1024;
const MAX_REQUEST_BYTES = 16 * 1024;

async function readBounded(response, limit) {
  const length = Number(response.headers.get('content-length'));
  if (Number.isFinite(length) && length > limit) {
    await response.body?.cancel();
    throw new Error('Network response exceeds its bound');
  }
  const reader = response.body?.getReader();
  if (!reader) throw new Error('Network response has no body');
  const chunks = [];
  let bytes = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      bytes += value.byteLength;
      if (bytes > limit) throw new Error('Network response exceeds its bound');
      chunks.push(value);
    }
  } catch (error) {
    await reader.cancel().catch(() => {});
    throw error;
  } finally {
    reader.releaseLock();
  }
  const buffer = new Uint8Array(bytes);
  let offset = 0;
  for (const chunk of chunks) {
    buffer.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return buffer;
}

export class NetworkHost {
  #simulation;
  #fetch;
  #endpoint;
  #mode;
  #ticket = null;
  #peer = null;
  #generation = null;
  #epoch = 0;
  #abort = null;
  #assetAborts = new Set();
  #busy = false;
  #timer = null;
  #running = false;
  #lastReport = null;
  #frameReceivedAt = 0;

  constructor(
    simulation,
    {
      endpoint = '/net',
      fetchImpl = (...args) => globalThis.fetch(...args),
      mode = 'checkpoint',
    } = {},
  ) {
    const base = globalThis.location?.href || 'http://127.0.0.1/';
    const url = new URL(endpoint, base);
    if (url.origin !== new URL(base).origin || url.username || url.password) {
      throw new Error('Network endpoint must use the current origin');
    }
    if (!['checkpoint', 'view'].includes(mode)) throw new Error('Unknown replication mode');
    this.#mode = mode;
    this.#simulation = simulation;
    this.#endpoint = url.href;
    this.#fetch = fetchImpl;
  }

  status() {
    return {
      mode: this.#mode,
      connected: this.#generation !== null,
      peer: this.#peer,
      generation: this.#generation,
      running: this.#running,
      busy: this.#busy,
      report: this.#lastReport,
    };
  }

  async #exclusive(operation) {
    if (this.#busy) throw new Error('A network operation is already in progress');
    this.#busy = true;
    const epoch = this.#epoch;
    try {
      return await operation(epoch);
    } finally {
      this.#busy = false;
    }
  }

  async #request(request, epoch) {
    const body = JSON.stringify(request);
    if (new TextEncoder().encode(body).length > MAX_REQUEST_BYTES) {
      throw new Error('Network request exceeds 16 KiB');
    }
    const controller = new AbortController();
    this.#abort = controller;
    const timeout = setTimeout(() => controller.abort(), 5000);
    try {
      const response = await this.#fetch(this.#endpoint, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body,
        cache: 'no-store',
        credentials: 'omit',
        redirect: 'error',
        signal: controller.signal,
      });
      if (epoch !== this.#epoch) throw new Error('Network operation was superseded');
      const buffer = await readBounded(response, MAX_REPLY_BYTES);
      if (epoch !== this.#epoch) throw new Error('Network operation was superseded');
      const reply = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(buffer));
      if (!response.ok || reply.ok !== true) {
        throw new Error(reply.error?.message || 'Network request failed');
      }
      return reply.result;
    } finally {
      clearTimeout(timeout);
      if (this.#abort === controller) this.#abort = null;
    }
  }

  async connect(peer, ticket, { lead = 2 } = {}) {
    if (this.#running) throw new Error('Stop the network pump before reconnecting');
    return this.#exclusive(async (epoch) => {
      const identity = JSON.parse(this.#simulation.network_identity_json());
      const frame = await this.#request(
        { action: this.#mode === 'view' ? 'join_view' : 'join', peer, ticket, identity },
        epoch,
      );
      this.#simulation.connect_network_frame(JSON.stringify(frame), lead);
      this.#peer = peer;
      this.#ticket = ticket;
      this.#generation = frame.generation;
      this.#lastReport = null;
      this.#frameReceivedAt = performance.now();
      return this.status();
    });
  }

  #requireConnection() {
    if (this.#generation === null) throw new Error('Connect before sending network input');
  }

  // Predict returns the exact retryable packet. A transport failure must retry
  // this packet unchanged, or poll/reconnect; never manufacture a new sequence.
  predict(actions) {
    this.#requireConnection();
    if (this.#busy) throw new Error('Wait for the current network operation before predicting');
    return JSON.parse(this.#simulation.predict_network_actions(JSON.stringify(actions)));
  }

  async send(packet) {
    this.#requireConnection();
    if (packet.peer !== this.#peer || packet.generation !== this.#generation) {
      throw new Error('Packet does not belong to this connection');
    }
    return this.#exclusive((epoch) =>
      this.#request({ action: 'input', ticket: this.#ticket, packet }, epoch),
    );
  }

  async poll() {
    this.#requireConnection();
    return this.#exclusive(async (epoch) => {
      const request = {
        action: this.#mode === 'view' ? 'poll_view' : 'poll_update',
        peer: this.#peer,
        ticket: this.#ticket,
        generation: this.#generation,
      };
      if (this.#mode === 'checkpoint')
        request.acknowledged = this.#simulation.network_acknowledged_frame();
      const frame = await this.#request(request, epoch);
      this.#lastReport = JSON.parse(this.#simulation.receive_network_update(JSON.stringify(frame)));
      if (!this.#lastReport.ignored) this.#frameReceivedAt = performance.now();
      return {
        update: frame,
        frame: JSON.parse(this.#simulation.network_authoritative_frame_json()),
        report: this.#lastReport,
      };
    });
  }

  // Only reviewed content from the admitted projection can be fetched. Keep
  // tickets in headers, never URLs, logs, render data or public host status.
  async loadViewAsset(id) {
    this.#requireConnection();
    if (this.#mode !== 'view' || !/^[a-f0-9]{64}$/.test(id))
      throw new Error('A view asset requires a lowercase SHA256 identifier');
    const frame = JSON.parse(this.#simulation.network_authoritative_frame_json());
    if (!frame.assets.includes(id)) throw new Error('Asset is not in the admitted view allowlist');
    // A foreground world admission may overlap one optional detail download.
    // Both remain independent of the serialized input/lease request lane.
    if (this.#assetAborts.size >= 2) throw new Error('View asset request capacity is full');
    const epoch = this.#epoch;
    const operation = async () => {
      const controller = new AbortController();
      this.#assetAborts.add(controller);
      const timeout = setTimeout(() => controller.abort(), 5000);
      try {
        const response = await this.#fetch(new URL(`/assets/${id}`, this.#endpoint).href, {
          headers: {
            Authorization: `Bearer ${this.#ticket}`,
            'X-Network-Peer': this.#peer,
            'X-Network-Generation': String(this.#generation),
          },
          cache: 'no-store',
          credentials: 'omit',
          redirect: 'error',
          signal: controller.signal,
        });
        const bytes = await readBounded(response, 32 * 1024 * 1024);
        if (epoch !== this.#epoch) throw new Error('Network operation was superseded');
        if (!response.ok) throw new Error('View asset request failed');
        const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
        const actual = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
        if (actual !== id) throw new Error('View asset failed its SHA256 integrity check');
        if (epoch !== this.#epoch) throw new Error('Network operation was superseded');
        return { bytes, contentType: response.headers.get('content-type') };
      } finally {
        clearTimeout(timeout);
        this.#assetAborts.delete(controller);
      }
    };
    return operation();
  }

  async travelCandidate(epoch) {
    this.#requireConnection();
    if (this.#mode !== 'view') throw new Error('World travel requires view replication');
    return this.#exclusive((generation) =>
      this.#request(
        {
          action: 'prepared_world_view',
          peer: this.#peer,
          ticket: this.#ticket,
          generation: this.#generation,
          epoch,
        },
        generation,
      ),
    );
  }

  // Call only after admitting the candidate's public assets and presentation.
  // The server activates once every currently connected peer has acknowledged.
  async readyForTravel(epoch) {
    this.#requireConnection();
    if (this.#mode !== 'view') throw new Error('World travel requires view replication');
    return this.#exclusive((generation) =>
      this.#request(
        {
          action: 'ready_for_world',
          peer: this.#peer,
          ticket: this.#ticket,
          generation: this.#generation,
          epoch,
        },
        generation,
      ),
    );
  }

  // Call once per render frame before drawing. Clock observations never enter
  // simulation state. A delayed packet holds the last known remote pose.
  samplePresentation(now = performance.now()) {
    this.#requireConnection();
    if (!Number.isFinite(now)) throw new Error('Render clock must be finite');
    if (this.#mode === 'view') return false;
    this.#simulation.set_network_render_elapsed(
      Math.min(0.25, Math.max(0, (now - this.#frameReceivedAt) / 1000)),
    );
  }

  async step(actions) {
    if (this.#mode === 'view') {
      const frame = JSON.parse(this.#simulation.network_authoritative_frame_json());
      if (frame.world && frame.world.phase !== 'active') return this.poll();
    }
    const packet = this.predict(actions);
    await this.send(packet);
    return this.poll();
  }

  start({ actions, onFrame = () => {}, onError = () => {} }) {
    this.#requireConnection();
    if (this.#running || this.#busy) throw new Error('Network host is already active');
    this.#running = true;
    const pump = async () => {
      if (!this.#running) return;
      const started = performance.now();
      try {
        const result = await this.step(actions());
        if (this.#running) onFrame(result);
      } catch (error) {
        this.stop();
        onError(error);
      }
      if (this.#running)
        this.#timer = setTimeout(pump, Math.max(0, 1000 / 60 - (performance.now() - started)));
    };
    this.#timer = setTimeout(pump, 0);
  }

  stop() {
    this.#running = false;
    if (this.#timer !== null) clearTimeout(this.#timer);
    this.#timer = null;
  }

  async disconnect() {
    this.stop();
    // Invalidate a response before aborting its device request. A late fetch may
    // still complete, but cannot replace a disconnected simulation.
    this.#epoch += 1;
    this.#abort?.abort();
    for (const controller of this.#assetAborts) controller.abort();
    const previous = { peer: this.#peer, ticket: this.#ticket, generation: this.#generation };
    this.#peer = this.#ticket = this.#generation = null;
    this.#simulation.disconnect_network();
    this.#lastReport = null;
    if (previous.generation !== null) {
      await this.#request({ action: 'disconnect', ...previous }, this.#epoch);
    }
  }
}
