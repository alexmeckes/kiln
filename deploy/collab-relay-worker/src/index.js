// Zero-dependency Cloudflare Workers + Durable Object room-code relay for `kiln collab`.
// Authorization: Bearer <ticket> passes end-to-end opaquely to the host and is never logged.

const MAX_PENDING_PER_ROOM = 32;
const MAX_RELAY_BODY_BYTES = 32 * 1024 * 1024;
const MAX_RELAY_WAIT_MS = 25_000;
const PEER_RESPONSE_TIMEOUT_MS = 30_000;
const ROOM_IDLE_TTL_MS = 300_000;
const HOST_TOKEN_HEADER = 'x-kiln-relay-host-token';
const ROOM_CODE_RE = /^[A-Za-z0-9](?:[A-Za-z0-9_-]{2,30}[A-Za-z0-9])$/;
const TEXT_ENCODER = new TextEncoder();

function jsonResponse(status, payload) {
  return new Response(JSON.stringify(payload), {
    status,
    headers: {
      'Content-Type': 'application/json',
      'Cache-Control': 'no-store',
      'X-Content-Type-Options': 'nosniff',
    },
  });
}

function okResponse(result) {
  return jsonResponse(200, { ok: true, result });
}

function errorResponse(status, code, message) {
  return jsonResponse(status, { ok: false, error: { code, message, details: {} } });
}

function bytesToBase64(bytes) {
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

function base64ToBytes(encoded) {
  if (!encoded) {
    return new Uint8Array(0);
  }
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function generateHostToken() {
  const random = new Uint8Array(32);
  crypto.getRandomValues(random);
  return Array.from(random, (b) => b.toString(16).padStart(2, '0')).join('');
}

async function constantTimeEqual(expected, candidate) {
  if (typeof expected !== 'string' || typeof candidate !== 'string') {
    return false;
  }
  const [aHash, bHash] = await Promise.all([
    crypto.subtle.digest('SHA-256', TEXT_ENCODER.encode(expected)),
    crypto.subtle.digest('SHA-256', TEXT_ENCODER.encode(candidate)),
  ]);
  const a = new Uint8Array(aHash);
  const b = new Uint8Array(bHash);
  let diff = expected.length ^ candidate.length;
  for (let i = 0; i < a.length; i += 1) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

export class CollabRoom {
  constructor() {
    this.hostToken = null;
    this.lastActivity = 0;
    this.queue = [];
    this.pullWaiters = new Set();
    this.peerWaiters = new Map();
  }

  isActive() {
    if (!this.hostToken) {
      return false;
    }
    if (Date.now() - this.lastActivity >= ROOM_IDLE_TTL_MS) {
      this.resetRoom('Relay room expired due to inactivity');
      return false;
    }
    return true;
  }

  resetRoom(reason) {
    this.hostToken = null;
    this.lastActivity = 0;
    this.queue = [];
    for (const waiter of this.pullWaiters) {
      clearTimeout(waiter.timer);
      waiter.resolve({ closed: true });
    }
    this.pullWaiters.clear();
    for (const peer of this.peerWaiters.values()) {
      clearTimeout(peer.timer);
      peer.resolve({ unavailable: true, reason });
    }
    this.peerWaiters.clear();
  }

  async verifyHost(request) {
    if (!this.isActive()) {
      return errorResponse(404, 'room_not_found', 'Relay room not found');
    }
    const token = request.headers.get(HOST_TOKEN_HEADER);
    if (!token || !(await constantTimeEqual(this.hostToken, token))) {
      return errorResponse(401, 'unauthorized', 'Valid relay host token required');
    }
    return null;
  }

  async fetch(request) {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method;

    const roomMatch = /^\/relay\/v1\/rooms\/([^/]+)\/(.+)$/.exec(path);
    if (roomMatch) {
      const [, roomCode, action] = roomMatch;
      if (method === 'POST' && action === 'register') {
        return this.handleRegister(roomCode);
      }
      if (method === 'POST' && action === 'unregister') {
        return this.handleUnregister(request);
      }
      if (method === 'GET' && action === 'pull') {
        return this.handlePull(request, url);
      }
      const respondMatch = /^respond\/([^/]+)$/.exec(action);
      if (method === 'POST' && respondMatch) {
        return this.handleRespond(request, respondMatch[1]);
      }
      return errorResponse(404, 'not_found', 'Unknown relay room control endpoint');
    }

    const peerMatch = /^\/r\/([^/]+)(\/collab\/v1\/.*)$/.exec(path);
    if (peerMatch) {
      return this.handlePeerForward(request, peerMatch[2], url.search);
    }

    return errorResponse(404, 'not_found', 'Unknown relay route');
  }

  handleRegister(roomCode) {
    if (this.isActive()) {
      return errorResponse(409, 'room_already_registered', 'Relay room code is already registered');
    }
    this.hostToken = generateHostToken();
    this.lastActivity = Date.now();
    return okResponse({
      room_code: roomCode,
      host_token: this.hostToken,
      join_path: `/r/${roomCode}`,
    });
  }

  async handleUnregister(request) {
    const authErr = await this.verifyHost(request);
    if (authErr) {
      return authErr;
    }
    this.resetRoom('Host disconnected from relay room');
    return okResponse({ unregistered: true });
  }

  async handlePull(request, url) {
    const authErr = await this.verifyHost(request);
    if (authErr) {
      return authErr;
    }
    this.lastActivity = Date.now();
    if (this.queue.length > 0) {
      return okResponse({ request: this.queue.shift() });
    }
    const rawWait = url.searchParams.get('wait_ms');
    let waitMs = 0;
    if (rawWait !== null) {
      if (!/^\d+$/.test(rawWait)) {
        return errorResponse(400, 'invalid_request', 'wait_ms must be an unsigned integer');
      }
      waitMs = Math.min(Number(rawWait), MAX_RELAY_WAIT_MS);
    }
    if (waitMs === 0) {
      return okResponse({ request: null });
    }
    const outcome = await new Promise((resolve) => {
      const waiter = {
        resolve,
        timer: setTimeout(() => {
          this.pullWaiters.delete(waiter);
          resolve({ request: null });
        }, waitMs),
      };
      this.pullWaiters.add(waiter);
    });
    if (outcome.closed) {
      return errorResponse(404, 'room_not_found', 'Relay room closed');
    }
    return okResponse({ request: outcome.request ?? null });
  }

  async handleRespond(request, reqId) {
    const authErr = await this.verifyHost(request);
    if (authErr) {
      return authErr;
    }
    this.lastActivity = Date.now();
    let payload;
    try {
      payload = await request.json();
    } catch {
      return errorResponse(400, 'invalid_request', 'Invalid relay response JSON');
    }
    if (
      !payload ||
      typeof payload.status !== 'number' ||
      !Number.isInteger(payload.status) ||
      payload.status < 100 ||
      payload.status > 599 ||
      typeof payload.content_type !== 'string' ||
      !payload.content_type ||
      /[\r\n\0]/.test(payload.content_type) ||
      typeof payload.body_base64 !== 'string'
    ) {
      return errorResponse(400, 'invalid_request', 'Invalid relay response payload');
    }
    let bodyBytes;
    try {
      bodyBytes = base64ToBytes(payload.body_base64);
    } catch {
      return errorResponse(400, 'invalid_base64', 'Invalid base64 response body');
    }
    if (bodyBytes.byteLength > MAX_RELAY_BODY_BYTES) {
      return errorResponse(413, 'size_limit', 'Response body exceeds maximum relay limit');
    }
    const peer = this.peerWaiters.get(reqId);
    if (!peer) {
      return errorResponse(404, 'request_not_found', 'Pending peer request not found');
    }
    clearTimeout(peer.timer);
    this.peerWaiters.delete(reqId);
    peer.resolve({
      response: {
        status: payload.status,
        contentType: payload.content_type,
        body: bodyBytes,
      },
    });
    return okResponse({ delivered: true });
  }

  async handlePeerForward(request, forwardedPath, search) {
    if (!this.isActive()) {
      return errorResponse(404, 'room_not_found', 'Relay room not found');
    }
    const method = request.method;
    if (method !== 'GET' && method !== 'POST' && method !== 'PUT') {
      return errorResponse(405, 'method_not_allowed', 'Relay supports GET, POST, and PUT');
    }
    if (
      this.queue.length >= MAX_PENDING_PER_ROOM ||
      this.peerWaiters.size >= MAX_PENDING_PER_ROOM * 2
    ) {
      return errorResponse(429, 'relay_queue_full', 'Relay room pending request queue is full');
    }

    let bodyBytes = new Uint8Array(0);
    if (method === 'POST' || method === 'PUT') {
      const contentLength = Number(request.headers.get('content-length') || '0');
      if (contentLength > MAX_RELAY_BODY_BYTES) {
        return errorResponse(413, 'size_limit', 'Request body exceeds maximum relay limit');
      }
      bodyBytes = new Uint8Array(await request.arrayBuffer());
      if (bodyBytes.byteLength > MAX_RELAY_BODY_BYTES) {
        return errorResponse(413, 'size_limit', 'Request body exceeds maximum relay limit');
      }
    }

    this.lastActivity = Date.now();
    const reqId = crypto.randomUUID();
    const pending = {
      req_id: reqId,
      method,
      path_and_query: `${forwardedPath}${search}`,
      authorization: request.headers.get('authorization') ?? undefined,
      content_type: request.headers.get('content-type') ?? undefined,
      body_base64: bytesToBase64(bodyBytes),
    };

    const peerPromise = new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.peerWaiters.delete(reqId);
        this.queue = this.queue.filter((item) => item.req_id !== reqId);
        resolve({ timeout: true });
      }, PEER_RESPONSE_TIMEOUT_MS);
      this.peerWaiters.set(reqId, { resolve, timer });
    });

    const nextPuller = this.pullWaiters.values().next().value;
    if (nextPuller) {
      this.pullWaiters.delete(nextPuller);
      clearTimeout(nextPuller.timer);
      nextPuller.resolve({ request: pending });
    } else {
      this.queue.push(pending);
    }

    const result = await peerPromise;
    if (result.unavailable) {
      return errorResponse(503, 'relay_room_unavailable', result.reason);
    }
    if (result.timeout) {
      return errorResponse(504, 'relay_host_timeout', 'Host did not respond before timeout');
    }
    return new Response(result.response.body, {
      status: result.response.status,
      headers: {
        'Content-Type': result.response.contentType,
        'Cache-Control': 'no-store',
        'X-Content-Type-Options': 'nosniff',
      },
    });
  }
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const path = url.pathname;
    if (request.method === 'GET' && path === '/relay/v1/health') {
      return jsonResponse(200, { ok: true, rooms: 0 });
    }

    const match =
      /^\/relay\/v1\/rooms\/([^/]+)\/.+$/.exec(path) || /^\/r\/([^/]+)\/collab\/v1\/.*$/.exec(path);
    if (!match) {
      return errorResponse(404, 'not_found', 'Unknown relay route');
    }
    const roomCode = match[1];
    if (!ROOM_CODE_RE.test(roomCode)) {
      return errorResponse(400, 'invalid_room_code', 'Invalid relay room code');
    }
    const stub = env.COLLAB_ROOMS.get(env.COLLAB_ROOMS.idFromName(roomCode));
    return stub.fetch(request);
  },
};
