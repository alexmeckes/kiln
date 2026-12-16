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

// ---------------------------------------------------------------------------
// Cross-platform ENGF v1 binary & JSON framing (byte-exact with
// engine_runtime::network::channel::BrowserFramedTransport)
// ---------------------------------------------------------------------------

export const ENGF_MAGIC = Object.freeze([0x45, 0x4e, 0x47, 0x46]); // "ENGF"
export const ENGF_VERSION = 1;
export const ENGF_HEADER_BYTES = 18;
export const DEFAULT_MAX_NET_FRAME_BYTES = 8 * 1024 * 1024;
export const DEFAULT_MAX_NET_QUEUE = 1024;

export const NET_CHANNELS = Object.freeze({
  RELIABLE_CONTROL: 'reliable_control',
  UNRELIABLE_INPUT: 'unreliable_input',
  UNRELIABLE_SNAPSHOT: 'unreliable_snapshot',
  HEARTBEAT: 'heartbeat',
});

const CHANNEL_TO_WIRE = Object.freeze({
  [NET_CHANNELS.RELIABLE_CONTROL]: 1,
  [NET_CHANNELS.UNRELIABLE_INPUT]: 2,
  [NET_CHANNELS.UNRELIABLE_SNAPSHOT]: 3,
  [NET_CHANNELS.HEARTBEAT]: 4,
});

const WIRE_TO_CHANNEL = Object.freeze({
  1: NET_CHANNELS.RELIABLE_CONTROL,
  2: NET_CHANNELS.UNRELIABLE_INPUT,
  3: NET_CHANNELS.UNRELIABLE_SNAPSHOT,
  4: NET_CHANNELS.HEARTBEAT,
});

const MAX_U64 = 0xffffffffffffffffn;
const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);
const B64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const ALLOWED_JSON_KEYS = new Set(['version', 'channel', 'seq', 'payload_b64']);

function resolvePayloadLimit(maxPayloadBytes) {
  if (!Number.isInteger(maxPayloadBytes) || maxPayloadBytes <= 0) {
    throw new Error('ENGF maxPayloadBytes must be a positive integer');
  }
  return Math.min(maxPayloadBytes, DEFAULT_MAX_NET_FRAME_BYTES);
}

function resolveChannelWireId(channel) {
  if (typeof channel !== 'string' || !Object.hasOwn(CHANNEL_TO_WIRE, channel)) {
    throw new Error(`Unknown NetChannel '${String(channel)}'`);
  }
  return CHANNEL_TO_WIRE[channel];
}

function normalizeSeq(seq) {
  if (typeof seq === 'bigint') {
    if (seq < 0n || seq > MAX_U64) {
      throw new Error('ENGF sequence must be within 0..=2^64-1');
    }
    return seq;
  }
  if (typeof seq === 'number' && Number.isSafeInteger(seq) && seq >= 0) {
    return BigInt(seq);
  }
  throw new Error('ENGF sequence must be a non-negative safe integer or u64 BigInt');
}

function toUint8Array(value, label) {
  if (value instanceof Uint8Array) return value;
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (ArrayBuffer.isView(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  }
  throw new Error(`${label} must be a Uint8Array, ArrayBuffer, or ArrayBufferView`);
}

function normalizePacketArgs(packetOrChannel, seqOrLimit, maybePayload, maybeLimit) {
  if (typeof packetOrChannel === 'string') {
    return {
      channel: packetOrChannel,
      seq: seqOrLimit,
      payload: maybePayload,
      maxPayloadBytes: maybeLimit ?? DEFAULT_MAX_NET_FRAME_BYTES,
    };
  }
  if (!packetOrChannel || typeof packetOrChannel !== 'object') {
    throw new Error('ENGF packet must be an object { channel, seq, payload }');
  }
  return {
    channel: packetOrChannel.channel,
    seq: packetOrChannel.seq,
    payload: packetOrChannel.payload,
    maxPayloadBytes: seqOrLimit ?? DEFAULT_MAX_NET_FRAME_BYTES,
  };
}

function encodeBase64(bytes) {
  const parts = [];
  for (let i = 0; i < bytes.byteLength; i += 3) {
    const b0 = bytes[i];
    const has1 = i + 1 < bytes.byteLength;
    const has2 = i + 2 < bytes.byteLength;
    const b1 = has1 ? bytes[i + 1] : 0;
    const b2 = has2 ? bytes[i + 2] : 0;
    const triple = (b0 << 16) | (b1 << 8) | b2;
    parts.push(
      B64_ALPHABET[(triple >> 18) & 0x3f],
      B64_ALPHABET[(triple >> 12) & 0x3f],
      has1 ? B64_ALPHABET[(triple >> 6) & 0x3f] : '=',
      has2 ? B64_ALPHABET[triple & 0x3f] : '=',
    );
  }
  return parts.join('');
}

function base64CharValue(code) {
  if (code >= 65 && code <= 90) return code - 65; // A-Z
  if (code >= 97 && code <= 122) return code - 97 + 26; // a-z
  if (code >= 48 && code <= 57) return code - 48 + 52; // 0-9
  if (code === 43) return 62; // +
  if (code === 47) return 63; // /
  return -1;
}

function decodeBase64(input) {
  if (typeof input !== 'string') {
    throw new Error('Base64 payload must be a string');
  }
  if (input.length % 4 !== 0) {
    throw new Error('Invalid base64 payload length');
  }
  if (input.length === 0) {
    return new Uint8Array(0);
  }
  let outLen = (input.length / 4) * 3;
  if (input.charCodeAt(input.length - 1) === 61) outLen -= 1;
  if (input.charCodeAt(input.length - 2) === 61) outLen -= 1;
  const out = new Uint8Array(outLen);
  let offset = 0;
  for (let i = 0; i < input.length; i += 4) {
    const lastChunk = i + 4 === input.length;
    const a = base64CharValue(input.charCodeAt(i));
    const b = base64CharValue(input.charCodeAt(i + 1));
    if (a < 0 || b < 0) throw new Error('Invalid base64 character');
    const cCode = input.charCodeAt(i + 2);
    const dCode = input.charCodeAt(i + 3);
    const padC = cCode === 61;
    const padD = dCode === 61;
    if ((padC || padD) && !lastChunk) {
      throw new Error('Base64 padding is only valid in the final quantum');
    }
    if (padC && !padD) {
      throw new Error('Invalid base64 padding');
    }
    const c = padC ? 0 : base64CharValue(cCode);
    const d = padD ? 0 : base64CharValue(dCode);
    if (c < 0 || d < 0) throw new Error('Invalid base64 character');
    if (padC && (b & 0x0f) !== 0) {
      throw new Error('Non-canonical base64 padding bits');
    }
    if (!padC && padD && (c & 0x03) !== 0) {
      throw new Error('Non-canonical base64 padding bits');
    }
    out[offset++] = (a << 2) | (b >> 4);
    if (!padC) out[offset++] = ((b << 4) | (c >> 2)) & 0xff;
    if (!padD) out[offset++] = ((c << 6) | d) & 0xff;
  }
  return out;
}

/**
 * Encodes a logical NetPacket (`{ channel, seq, payload }`) into the compact
 * 18-byte-header `ENGF` v1 binary frame matching `engine_runtime::network::channel`.
 */
export function encodeEngfBinary(packetOrChannel, seqOrLimit, maybePayload, maybeLimit) {
  const { channel, seq, payload, maxPayloadBytes } = normalizePacketArgs(
    packetOrChannel,
    seqOrLimit,
    maybePayload,
    maybeLimit,
  );
  const wireChannel = resolveChannelWireId(channel);
  const seqBig = normalizeSeq(seq);
  const bytes = toUint8Array(payload, 'ENGF payload');
  const limit = resolvePayloadLimit(maxPayloadBytes);
  if (bytes.byteLength > limit) {
    throw new Error(`Browser binary payload length ${bytes.byteLength} exceeds limit ${limit}`);
  }
  const out = new Uint8Array(ENGF_HEADER_BYTES + bytes.byteLength);
  out[0] = ENGF_MAGIC[0];
  out[1] = ENGF_MAGIC[1];
  out[2] = ENGF_MAGIC[2];
  out[3] = ENGF_MAGIC[3];
  out[4] = ENGF_VERSION;
  out[5] = wireChannel;
  const view = new DataView(out.buffer, out.byteOffset, out.byteLength);
  view.setBigUint64(6, seqBig, false);
  view.setUint32(14, bytes.byteLength, false);
  out.set(bytes, ENGF_HEADER_BYTES);
  return out;
}

/**
 * Validates and decodes a compact `ENGF` v1 binary frame into `{ channel, seq, payload }`.
 */
export function decodeEngfBinary(input, maxPayloadBytes = DEFAULT_MAX_NET_FRAME_BYTES) {
  const bytes = toUint8Array(input, 'ENGF binary frame');
  const limit = resolvePayloadLimit(maxPayloadBytes);
  if (bytes.byteLength < ENGF_HEADER_BYTES) {
    throw new Error(
      `Browser binary frame length ${bytes.byteLength} is shorter than header ${ENGF_HEADER_BYTES}`,
    );
  }
  if (
    bytes[0] !== ENGF_MAGIC[0] ||
    bytes[1] !== ENGF_MAGIC[1] ||
    bytes[2] !== ENGF_MAGIC[2] ||
    bytes[3] !== ENGF_MAGIC[3]
  ) {
    throw new Error('Invalid BrowserFramed binary magic');
  }
  const version = bytes[4];
  if (version !== ENGF_VERSION) {
    throw new Error(`Unsupported BrowserFramed version ${version}`);
  }
  const wireChannel = bytes[5];
  if (!Object.hasOwn(WIRE_TO_CHANNEL, wireChannel)) {
    throw new Error(`Unknown NetChannel wire id ${wireChannel}`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const seqBig = view.getBigUint64(6, false);
  const payloadLen = view.getUint32(14, false);
  if (payloadLen > limit) {
    throw new Error(`Browser binary frame payload length ${payloadLen} exceeds limit ${limit}`);
  }
  if (bytes.byteLength !== ENGF_HEADER_BYTES + payloadLen) {
    throw new Error(
      `Browser binary frame length ${bytes.byteLength} does not match header payload_len ${payloadLen}`,
    );
  }
  return {
    channel: WIRE_TO_CHANNEL[wireChannel],
    seq: seqBig <= MAX_SAFE_BIGINT ? Number(seqBig) : seqBig,
    payload: bytes.slice(ENGF_HEADER_BYTES),
  };
}

/**
 * Encodes a logical NetPacket (`{ channel, seq, payload }`) into a versioned
 * `BrowserJsonFrame` string with strict RFC 4648 base64 payload encoding.
 */
export function encodeEngfJson(packetOrChannel, seqOrLimit, maybePayload, maybeLimit) {
  const { channel, seq, payload, maxPayloadBytes } = normalizePacketArgs(
    packetOrChannel,
    seqOrLimit,
    maybePayload,
    maybeLimit,
  );
  resolveChannelWireId(channel);
  const seqBig = normalizeSeq(seq);
  const bytes = toUint8Array(payload, 'ENGF payload');
  const limit = resolvePayloadLimit(maxPayloadBytes);
  if (bytes.byteLength > limit) {
    throw new Error(`Browser JSON payload length ${bytes.byteLength} exceeds limit ${limit}`);
  }
  const payloadB64 = encodeBase64(bytes);
  if (seqBig <= MAX_SAFE_BIGINT) {
    return JSON.stringify({
      version: ENGF_VERSION,
      channel,
      seq: Number(seqBig),
      payload_b64: payloadB64,
    });
  }
  return `{"version":${ENGF_VERSION},"channel":${JSON.stringify(channel)},"seq":${seqBig.toString()},"payload_b64":${JSON.stringify(payloadB64)}}`;
}

/**
 * Validates and decodes a `BrowserJsonFrame` text string into `{ channel, seq, payload }`.
 */
export function decodeEngfJson(text, maxPayloadBytes = DEFAULT_MAX_NET_FRAME_BYTES) {
  if (typeof text !== 'string') {
    throw new Error('Browser JSON frame must be a string');
  }
  const limit = resolvePayloadLimit(maxPayloadBytes);
  const maxB64 = Math.ceil(limit / 3) * 4;
  if (text.length > maxB64 + 256) {
    throw new Error('Browser JSON frame exceeds bounded size');
  }
  let frame;
  try {
    frame = JSON.parse(text);
  } catch (error) {
    throw new Error(`Browser JSON decode failed: ${error.message}`);
  }
  if (!frame || typeof frame !== 'object' || Array.isArray(frame)) {
    throw new Error('Browser JSON frame must be an object');
  }
  const keys = Object.keys(frame);
  for (const key of keys) {
    if (!ALLOWED_JSON_KEYS.has(key)) {
      throw new Error(`Unknown BrowserFramed JSON field '${key}'`);
    }
  }
  if (keys.length !== ALLOWED_JSON_KEYS.size) {
    throw new Error('Browser JSON frame is missing required fields');
  }
  if (frame.version !== ENGF_VERSION) {
    throw new Error(`Unsupported BrowserFramed JSON version ${frame.version}`);
  }
  resolveChannelWireId(frame.channel);
  if (typeof frame.seq !== 'number' || !Number.isSafeInteger(frame.seq) || frame.seq < 0) {
    throw new Error('Browser JSON frame seq must be a non-negative safe integer');
  }
  const payload = decodeBase64(frame.payload_b64);
  if (payload.byteLength > limit) {
    throw new Error(
      `Browser JSON decoded payload length ${payload.byteLength} exceeds limit ${limit}`,
    );
  }
  return {
    channel: frame.channel,
    seq: frame.seq,
    payload,
  };
}

/**
 * Bridges a browser WebSocket or WebRTC DataChannel onto bounded `ENGF` v1 binary
 * or JSON queues, optionally forwarding directly to a Rust `WasmFramedChannel`.
 */
export function createFramedSocketBridge(
  socket,
  {
    mode = 'binary',
    maxPayloadBytes = DEFAULT_MAX_NET_FRAME_BYTES,
    maxQueue = DEFAULT_MAX_NET_QUEUE,
    wasmChannel = null,
    onPacket = null,
    onError = null,
  } = {},
) {
  if (!socket || typeof socket.send !== 'function') {
    throw new Error('createFramedSocketBridge requires a socket with send()');
  }
  if (mode !== 'binary' && mode !== 'json') {
    throw new Error("Framed socket bridge mode must be 'binary' or 'json'");
  }
  if (!Number.isInteger(maxQueue) || maxQueue <= 0 || maxQueue > 65536) {
    throw new Error('Framed socket bridge maxQueue must be within 1..=65536');
  }
  const limit = resolvePayloadLimit(maxPayloadBytes);
  if (mode === 'binary' && 'binaryType' in socket) {
    try {
      socket.binaryType = 'arraybuffer';
    } catch {
      // Some mocks or RTCDataChannels expose read-only binaryType.
    }
  }

  const inbound = [];
  const outbound = [];
  let closed = false;
  let sentFrames = 0;
  let receivedFrames = 0;
  let droppedInbound = 0;

  const isSocketOpen = () => {
    if (closed) return false;
    if (typeof socket.readyState === 'number') return socket.readyState === 1;
    if (typeof socket.readyState === 'string') return socket.readyState === 'open';
    return true;
  };

  const reportError = (err) => {
    droppedInbound += 1;
    if (typeof onError === 'function') {
      onError(err);
    }
  };

  const handleMessage = (event) => {
    if (closed) return;
    const data = event && typeof event === 'object' && 'data' in event ? event.data : event;
    try {
      let packet;
      if (typeof data === 'string') {
        packet = decodeEngfJson(data, limit);
        if (wasmChannel) {
          wasmChannel.push_inbound_json(data);
        }
      } else if (data instanceof ArrayBuffer || ArrayBuffer.isView(data)) {
        const bytes = toUint8Array(data, 'Inbound wire frame');
        packet = decodeEngfBinary(bytes, limit);
        if (wasmChannel) {
          wasmChannel.push_inbound_binary(bytes);
        }
      } else {
        throw new Error('Unsupported WebSocket/DataChannel message payload type');
      }
      if (!wasmChannel) {
        if (inbound.length >= maxQueue) {
          throw new Error(`Framed socket bridge inbound queue full (limit ${maxQueue})`);
        }
        inbound.push(packet);
      }
      receivedFrames += 1;
      if (typeof onPacket === 'function') {
        onPacket(packet);
      }
    } catch (err) {
      reportError(err);
    }
  };

  const flush = () => {
    if (closed) return 0;
    if (wasmChannel) {
      while (outbound.length < maxQueue) {
        const wireFrame =
          mode === 'binary' ? wasmChannel.take_outbound_binary() : wasmChannel.take_outbound_json();
        if (wireFrame === undefined || wireFrame === null) break;
        outbound.push(wireFrame);
      }
    }
    if (!isSocketOpen()) return 0;
    let sent = 0;
    while (outbound.length > 0 && isSocketOpen()) {
      const frame = outbound.shift();
      socket.send(frame);
      sentFrames += 1;
      sent += 1;
    }
    return sent;
  };

  const handleOpen = () => {
    if (wasmChannel && typeof wasmChannel.set_connected === 'function') {
      wasmChannel.set_connected(true);
    }
    flush();
  };

  const handleClose = () => {
    if (wasmChannel && typeof wasmChannel.set_connected === 'function') {
      wasmChannel.set_connected(false);
    }
  };

  if (typeof socket.addEventListener === 'function') {
    socket.addEventListener('message', handleMessage);
    socket.addEventListener('open', handleOpen);
    socket.addEventListener('close', handleClose);
  }

  const detach = () => {
    if (typeof socket.removeEventListener === 'function') {
      socket.removeEventListener('message', handleMessage);
      socket.removeEventListener('open', handleOpen);
      socket.removeEventListener('close', handleClose);
    }
  };

  const send = (packet) => {
    if (closed) {
      throw new Error('Framed socket bridge is closed');
    }
    const wireFrame =
      mode === 'binary' ? encodeEngfBinary(packet, limit) : encodeEngfJson(packet, limit);
    if (outbound.length === 0 && isSocketOpen()) {
      socket.send(wireFrame);
      sentFrames += 1;
      return true;
    }
    if (outbound.length >= maxQueue) {
      throw new Error(`Framed socket bridge outbound queue full (limit ${maxQueue})`);
    }
    outbound.push(wireFrame);
    return false;
  };

  const recv = () => {
    if (wasmChannel) {
      const raw = wasmChannel.recv_json();
      if (raw === undefined || raw === null) return null;
      const parsed = JSON.parse(raw);
      return {
        channel: parsed.channel,
        seq: parsed.seq,
        payload: new Uint8Array(parsed.payload),
      };
    }
    return inbound.length > 0 ? inbound.shift() : null;
  };

  const drainInbound = () => {
    const drained = [];
    while (true) {
      const next = recv();
      if (next === null) break;
      drained.push(next);
    }
    return drained;
  };

  const status = () => ({
    mode,
    connected: isSocketOpen(),
    closed,
    inboundPending: wasmChannel ? wasmChannel.inbound_len() : inbound.length,
    outboundPending: outbound.length + (wasmChannel ? wasmChannel.outbound_len() : 0),
    sentFrames,
    receivedFrames,
    droppedInbound,
  });

  const close = (code, reason) => {
    if (closed) return;
    closed = true;
    detach();
    if (wasmChannel && typeof wasmChannel.close === 'function') {
      wasmChannel.close();
    }
    if (typeof socket.close === 'function') {
      socket.close(code, reason);
    }
  };

  return {
    send,
    flush,
    recv,
    drainInbound,
    receiveMessage: handleMessage,
    status,
    detach,
    close,
  };
}
