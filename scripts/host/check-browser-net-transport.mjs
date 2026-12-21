import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import http from 'node:http';
import net from 'node:net';
import {
  DEFAULT_MAX_NET_FRAME_BYTES,
  ENGF_HEADER_BYTES,
  ENGF_MAGIC,
  ENGF_VERSION,
  NET_CHANNELS,
  createFramedSocketBridge,
  decodeEngfBinary,
  decodeEngfJson,
  encodeEngfBinary,
  encodeEngfJson,
} from '../../web/network-host.js';

// ---------------------------------------------------------------------------
// 1. Exact ENGF v1 binary golden vectors (byte-for-byte parity with Rust
//    engine_runtime::network::channel & engine_web::net_bridge)
// ---------------------------------------------------------------------------
assert.deepEqual([...ENGF_MAGIC], [0x45, 0x4e, 0x47, 0x46]);
assert.equal(ENGF_VERSION, 1);
assert.equal(ENGF_HEADER_BYTES, 18);
assert.equal(DEFAULT_MAX_NET_FRAME_BYTES, 8 * 1024 * 1024);

// Golden vector 1: matches Rust net_bridge::tests::binary_codec_matches_exact_engf_v1_golden_layout
const goldenSeq = 0x0102030405060708n;
const kilnBytes = new TextEncoder().encode('kiln');
const goldenFrame = encodeEngfBinary({
  channel: NET_CHANNELS.RELIABLE_CONTROL,
  seq: goldenSeq,
  payload: kilnBytes,
});
const expectedGolden = new Uint8Array([
  0x45,
  0x4e,
  0x47,
  0x46, // "ENGF"
  1, // version
  1, // reliable_control
  0x01,
  0x02,
  0x03,
  0x04,
  0x05,
  0x06,
  0x07,
  0x08, // seq (big-endian u64)
  0x00,
  0x00,
  0x00,
  0x04, // payload_len = 4 (big-endian u32)
  0x6b,
  0x69,
  0x6c,
  0x6e, // "kiln"
]);
assert.deepEqual([...goldenFrame], [...expectedGolden]);

// Positional signature matches object signature byte-for-byte.
const goldenPositional = encodeEngfBinary(NET_CHANNELS.RELIABLE_CONTROL, goldenSeq, kilnBytes);
assert.deepEqual([...goldenPositional], [...expectedGolden]);

const goldenDecoded = decodeEngfBinary(goldenFrame);
assert.equal(goldenDecoded.channel, NET_CHANNELS.RELIABLE_CONTROL);
assert.equal(goldenDecoded.seq, goldenSeq);
assert.deepEqual([...goldenDecoded.payload], [...kilnBytes]);

// Subarray slice with non-zero byteOffset must decode cleanly without shifting offsets.
const padded = new Uint8Array(4 + goldenFrame.byteLength + 3);
padded.set(goldenFrame, 4);
const subviewDecoded = decodeEngfBinary(padded.subarray(4, 4 + goldenFrame.byteLength));
assert.equal(subviewDecoded.channel, NET_CHANNELS.RELIABLE_CONTROL);
assert.equal(subviewDecoded.seq, goldenSeq);
assert.deepEqual([...subviewDecoded.payload], [...kilnBytes]);

// Golden vector 2: empty heartbeat frame.
const emptyHb = encodeEngfBinary({
  channel: NET_CHANNELS.HEARTBEAT,
  seq: 0,
  payload: new Uint8Array(0),
});
assert.deepEqual([...emptyHb], [0x45, 0x4e, 0x47, 0x46, 1, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
assert.deepEqual(decodeEngfBinary(emptyHb.buffer), {
  channel: NET_CHANNELS.HEARTBEAT,
  seq: 0,
  payload: new Uint8Array(0),
});

// Golden vector 3: full 64-bit u64 seq > Number.MAX_SAFE_INTEGER + all 256 byte values.
const allBytes = Uint8Array.from({ length: 256 }, (_, i) => i);
const maxMinus7 = 0xfffffffffffffff8n;
const bigSeqFrame = encodeEngfBinary({
  channel: NET_CHANNELS.UNRELIABLE_SNAPSHOT,
  seq: maxMinus7,
  payload: allBytes,
});
const bigSeqDecoded = decodeEngfBinary(bigSeqFrame);
assert.equal(bigSeqDecoded.channel, NET_CHANNELS.UNRELIABLE_SNAPSHOT);
assert.equal(bigSeqDecoded.seq, maxMinus7);
assert.deepEqual([...bigSeqDecoded.payload], [...allBytes]);

// ---------------------------------------------------------------------------
// 2. All 4 NetChannel wire IDs round-trip identically
// ---------------------------------------------------------------------------
for (const [channel, wireId] of [
  [NET_CHANNELS.RELIABLE_CONTROL, 1],
  [NET_CHANNELS.UNRELIABLE_INPUT, 2],
  [NET_CHANNELS.UNRELIABLE_SNAPSHOT, 3],
  [NET_CHANNELS.HEARTBEAT, 4],
]) {
  const payload = new Uint8Array([wireId, 0x00, 0x7f, 0xff]);
  const bin = encodeEngfBinary({ channel, seq: 42 + wireId, payload });
  assert.equal(bin[5], wireId);
  const decodedBin = decodeEngfBinary(bin);
  assert.equal(decodedBin.channel, channel);
  assert.equal(decodedBin.seq, 42 + wireId);
  assert.deepEqual([...decodedBin.payload], [...payload]);

  const json = encodeEngfJson({ channel, seq: 42 + wireId, payload });
  const decodedJson = decodeEngfJson(json);
  assert.equal(decodedJson.channel, channel);
  assert.equal(decodedJson.seq, 42 + wireId);
  assert.deepEqual([...decodedJson.payload], [...payload]);
}

// ---------------------------------------------------------------------------
// 3. Max payload bounds & corrupt binary frame rejection
// ---------------------------------------------------------------------------
assert.throws(
  () =>
    encodeEngfBinary(
      { channel: NET_CHANNELS.UNRELIABLE_INPUT, seq: 1, payload: new Uint8Array(9) },
      8,
    ),
  /exceeds limit 8/,
);
assert.throws(() => decodeEngfBinary(bigSeqFrame, 64), /exceeds limit 64/);
assert.throws(() => decodeEngfBinary(new Uint8Array(17)), /shorter than header/);
assert.throws(() => decodeEngfBinary('not-bytes'), /Uint8Array/);
assert.throws(
  () => encodeEngfBinary({ channel: 'bogus', seq: 1, payload: new Uint8Array(0) }),
  /Unknown NetChannel/,
);
assert.throws(
  () => encodeEngfBinary({ channel: NET_CHANNELS.HEARTBEAT, seq: -1, payload: new Uint8Array(0) }),
  /sequence/,
);
assert.throws(
  () =>
    encodeEngfBinary({ channel: NET_CHANNELS.HEARTBEAT, seq: 1, payload: new Uint8Array(0) }, 0),
  /positive integer/,
);

const badMagic = goldenFrame.slice();
badMagic[0] = 0x58; // 'X'
assert.throws(() => decodeEngfBinary(badMagic), /magic/);

const badVersion = goldenFrame.slice();
badVersion[4] = 99;
assert.throws(() => decodeEngfBinary(badVersion), /version 99/);

const badChannel = goldenFrame.slice();
badChannel[5] = 77;
assert.throws(() => decodeEngfBinary(badChannel), /wire id 77/);

const truncated = goldenFrame.slice(0, goldenFrame.byteLength - 1);
assert.throws(() => decodeEngfBinary(truncated), /does not match header payload_len/);

const trailing = new Uint8Array(goldenFrame.byteLength + 1);
trailing.set(goldenFrame, 0);
assert.throws(() => decodeEngfBinary(trailing), /does not match header payload_len/);

// ---------------------------------------------------------------------------
// 4. Base64 JSON framing exact match & strict validation
// ---------------------------------------------------------------------------
assert.equal(
  encodeEngfJson({ channel: NET_CHANNELS.HEARTBEAT, seq: 0, payload: new Uint8Array(0) }),
  '{"version":1,"channel":"heartbeat","seq":0,"payload_b64":""}',
);
// Test padding lengths 0, 1, 2, 3, 4, 5 and all 256 byte values.
for (const len of [0, 1, 2, 3, 4, 5, 256]) {
  const bytes = Uint8Array.from({ length: len }, (_, i) => i & 0xff);
  const text = encodeEngfJson({
    channel: NET_CHANNELS.UNRELIABLE_SNAPSHOT,
    seq: Number.MAX_SAFE_INTEGER,
    payload: bytes,
  });
  const parsed = decodeEngfJson(text);
  assert.equal(parsed.channel, NET_CHANNELS.UNRELIABLE_SNAPSHOT);
  assert.equal(parsed.seq, Number.MAX_SAFE_INTEGER);
  assert.deepEqual([...parsed.payload], [...bytes]);
}
// BigInt u64 > MAX_SAFE_INTEGER JSON encoding matches Rust serde_json output.
assert.equal(
  encodeEngfJson({
    channel: NET_CHANNELS.RELIABLE_CONTROL,
    seq: maxMinus7,
    payload: kilnBytes,
  }),
  '{"version":1,"channel":"reliable_control","seq":18446744073709551608,"payload_b64":"a2lsbg=="}',
);

assert.throws(
  () =>
    encodeEngfJson(
      { channel: NET_CHANNELS.RELIABLE_CONTROL, seq: 1, payload: new Uint8Array(9) },
      8,
    ),
  /exceeds limit 8/,
);
assert.throws(
  () => decodeEngfJson('{"version":2,"channel":"heartbeat","seq":0,"payload_b64":""}'),
  /version 2/,
);
assert.throws(
  () => decodeEngfJson('{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"!!!"}'),
  /Invalid base64/,
);
assert.throws(
  () => decodeEngfJson('{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"AB=="}'),
  /Non-canonical/,
);
assert.throws(
  () => decodeEngfJson('{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"AAB="}'),
  /Non-canonical/,
);
assert.throws(
  () => decodeEngfJson('{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"AA==AAAA"}'),
  /final quantum/,
);
assert.throws(
  () => decodeEngfJson('{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"AA=A"}'),
  /Invalid base64 padding/,
);
assert.throws(
  () => decodeEngfJson('{"version":1,"channel":"heartbeat","seq":0,"payload_b64":"","extra":1}'),
  /Unknown BrowserFramed JSON field/,
);
assert.throws(
  () => decodeEngfJson('{"version":1,"channel":"heartbeat","seq":-5,"payload_b64":""}'),
  /safe integer/,
);
assert.throws(
  () => decodeEngfJson(encodeEngfJson(NET_CHANNELS.HEARTBEAT, 1, new Uint8Array(16)), 8),
  /exceeds limit 8/,
);

// ---------------------------------------------------------------------------
// 5. Mock WebSocket bridge (binary mode: buffering, flush on open, inbound
//    queue, corrupt frame rejection, bounds, close)
// ---------------------------------------------------------------------------
function createMockSocket(initialReadyState = 0) {
  const listeners = new Map();
  const sent = [];
  let closedArgs = null;
  const socket = {
    readyState: initialReadyState,
    binaryType: 'blob',
    sent,
    get closedArgs() {
      return closedArgs;
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener(type, fn) {
      listeners.get(type)?.delete(fn);
    },
    emit(type, event) {
      for (const fn of [...(listeners.get(type) ?? [])]) fn(event);
    },
    send(data) {
      sent.push(data);
    },
    close(code, reason) {
      socket.readyState = 3;
      closedArgs = { code, reason };
      socket.emit('close', { code, reason });
    },
    listenerCount(type) {
      return listeners.get(type)?.size ?? 0;
    },
  };
  return socket;
}

const ws = createMockSocket(0); // CONNECTING
const receivedCallback = [];
const errors = [];
const bridge = createFramedSocketBridge(ws, {
  mode: 'binary',
  maxPayloadBytes: 64,
  maxQueue: 2,
  onPacket: (pkt) => receivedCallback.push(pkt),
  onError: (err) => errors.push(err),
});
assert.equal(ws.binaryType, 'arraybuffer');
assert.equal(bridge.status().connected, false);

// Outbound messages buffer while CONNECTING, enforcing maxQueue=2.
assert.equal(
  bridge.send({ channel: NET_CHANNELS.RELIABLE_CONTROL, seq: 1, payload: new Uint8Array([1, 2]) }),
  false,
);
assert.equal(
  bridge.send({ channel: NET_CHANNELS.UNRELIABLE_INPUT, seq: 2, payload: new Uint8Array([3, 4]) }),
  false,
);
assert.equal(bridge.status().outboundPending, 2);
assert.equal(ws.sent.length, 0);
assert.throws(
  () => bridge.send({ channel: NET_CHANNELS.HEARTBEAT, seq: 3, payload: new Uint8Array(0) }),
  /outbound queue full/,
);

// Socket opens -> automatically flushes buffered ENGF binary frames in FIFO order.
ws.readyState = 1;
ws.emit('open', {});
assert.equal(bridge.status().connected, true);
assert.equal(bridge.status().outboundPending, 0);
assert.equal(ws.sent.length, 2);
assert.equal(decodeEngfBinary(ws.sent[0]).seq, 1);
assert.equal(decodeEngfBinary(ws.sent[1]).seq, 2);

// Subsequent sends go directly onto the open socket.
assert.equal(
  bridge.send({ channel: NET_CHANNELS.HEARTBEAT, seq: 3, payload: new Uint8Array(0) }),
  true,
);
assert.equal(ws.sent.length, 3);
assert.equal(bridge.status().sentFrames, 3);

// Inbound binary frames (ArrayBuffer and Uint8Array) + corrupt frame rejection.
const in1 = encodeEngfBinary({
  channel: NET_CHANNELS.UNRELIABLE_SNAPSHOT,
  seq: 10,
  payload: new Uint8Array([9, 8, 7]),
});
const in2 = encodeEngfBinary({
  channel: NET_CHANNELS.RELIABLE_CONTROL,
  seq: 11,
  payload: kilnBytes,
});
ws.emit('message', { data: in1.buffer });
ws.emit('message', { data: new Uint8Array([1, 2, 3]) }); // corrupt -> onError
ws.emit('message', { data: in2 });
ws.emit('message', { data: in2 }); // queue full (maxQueue=2) -> onError

assert.equal(errors.length, 2);
assert.equal(bridge.status().droppedInbound, 2);
assert.equal(bridge.status().receivedFrames, 2);
assert.equal(bridge.status().inboundPending, 2);
assert.equal(receivedCallback.length, 2);

const drained = bridge.drainInbound();
assert.equal(drained.length, 2);
assert.equal(drained[0].seq, 10);
assert.deepEqual([...drained[0].payload], [9, 8, 7]);
assert.equal(drained[1].seq, 11);
assert.deepEqual([...drained[1].payload], [...kilnBytes]);
assert.equal(bridge.recv(), null);

bridge.close(1000, 'done');
assert.equal(bridge.status().closed, true);
assert.equal(ws.listenerCount('message'), 0);
assert.deepEqual(ws.closedArgs, { code: 1000, reason: 'done' });
assert.throws(
  () => bridge.send({ channel: NET_CHANNELS.HEARTBEAT, seq: 4, payload: new Uint8Array(0) }),
  /closed/,
);

// ---------------------------------------------------------------------------
// 6. JSON mode + mock WasmFramedChannel delegation
// ---------------------------------------------------------------------------
const jsonSocket = createMockSocket(1);
const wasmInbound = [];
const wasmOutbound = [
  encodeEngfJson({ channel: NET_CHANNELS.UNRELIABLE_INPUT, seq: 77, payload: kilnBytes }),
];
let wasmConnected = true;
let wasmClosed = false;
const mockWasmChannel = {
  push_inbound_json(text) {
    wasmInbound.push(decodeEngfJson(text));
  },
  take_outbound_json() {
    return wasmOutbound.length > 0 ? wasmOutbound.shift() : undefined;
  },
  recv_json() {
    if (wasmInbound.length === 0) return undefined;
    const pkt = wasmInbound.shift();
    return JSON.stringify({ channel: pkt.channel, seq: pkt.seq, payload: [...pkt.payload] });
  },
  inbound_len: () => wasmInbound.length,
  outbound_len: () => wasmOutbound.length,
  set_connected(v) {
    wasmConnected = v;
  },
  close() {
    wasmClosed = true;
  },
};

const jsonBridge = createFramedSocketBridge(jsonSocket, {
  mode: 'json',
  wasmChannel: mockWasmChannel,
});
assert.equal(jsonBridge.flush(), 1);
assert.equal(jsonSocket.sent.length, 1);
assert.equal(decodeEngfJson(jsonSocket.sent[0]).seq, 77);

const serverJson = encodeEngfJson({
  channel: NET_CHANNELS.RELIABLE_CONTROL,
  seq: 88,
  payload: new Uint8Array([0xca, 0xfe]),
});
jsonSocket.emit('message', { data: serverJson });
assert.equal(jsonBridge.status().inboundPending, 1);
const fromWasm = jsonBridge.recv();
assert.equal(fromWasm.channel, NET_CHANNELS.RELIABLE_CONTROL);
assert.equal(fromWasm.seq, 88);
assert.deepEqual([...fromWasm.payload], [0xca, 0xfe]);

jsonBridge.close();
assert.equal(wasmClosed, true);
assert.equal(wasmConnected, true); // closed directly via bridge.close()

// ---------------------------------------------------------------------------
// 7. Wave 24: Real loopback RFC 6455 WebSocket server + native WebSocket
//    client bridged via createFramedSocketBridge (binary ENGF v1 + JSON)
// ---------------------------------------------------------------------------
const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';

function encodeUnmaskedWsFrame(opcode, payloadBytes) {
  const len = payloadBytes.byteLength;
  let header;
  if (len < 126) {
    header = Buffer.alloc(2);
    header[0] = 0x80 | opcode;
    header[1] = len;
  } else if (len < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x80 | opcode;
    header[1] = 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x80 | opcode;
    header[1] = 127;
    header.writeBigUInt64BE(BigInt(len), 2);
  }
  return Buffer.concat([header, Buffer.from(payloadBytes)]);
}

function tryDecodeMaskedClientFrame(buffer) {
  if (buffer.length < 2) return null;
  const fin = (buffer[0] & 0x80) !== 0;
  const opcode = buffer[0] & 0x0f;
  const masked = (buffer[1] & 0x80) !== 0;
  let payloadLen = buffer[1] & 0x7f;
  let offset = 2;
  if (payloadLen === 126) {
    if (buffer.length < 4) return null;
    payloadLen = buffer.readUInt16BE(2);
    offset = 4;
  } else if (payloadLen === 127) {
    if (buffer.length < 10) return null;
    payloadLen = Number(buffer.readBigUInt64BE(2));
    offset = 10;
  }
  if (!masked) throw new Error('RFC 6455 client frame must be masked');
  if (buffer.length < offset + 4 + payloadLen) return null;
  const maskKey = buffer.subarray(offset, offset + 4);
  const maskedData = buffer.subarray(offset + 4, offset + 4 + payloadLen);
  const payload = Buffer.alloc(payloadLen);
  for (let i = 0; i < payloadLen; i++) {
    payload[i] = maskedData[i] ^ maskKey[i & 3];
  }
  return {
    fin,
    opcode,
    payload,
    rest: buffer.subarray(offset + 4 + payloadLen),
  };
}

function startLoopbackEngfWsServer() {
  const receivedOnServer = [];
  const sockets = new Set();
  const server = http.createServer((_req, res) => {
    res.writeHead(426, { 'Content-Type': 'text/plain' });
    res.end('Upgrade Required');
  });

  server.on('upgrade', (req, socket) => {
    const key = req.headers['sec-websocket-key'];
    const accept = crypto
      .createHash('sha1')
      .update(String(key) + WS_GUID)
      .digest('base64');
    socket.write(
      [
        'HTTP/1.1 101 Switching Protocols',
        'Upgrade: websocket',
        'Connection: Upgrade',
        `Sec-WebSocket-Accept: ${accept}`,
        '',
        '',
      ].join('\r\n'),
    );
    sockets.add(socket);
    let pending = Buffer.alloc(0);

    socket.on('data', (chunk) => {
      pending = Buffer.concat([pending, chunk]);
      while (true) {
        const frame = tryDecodeMaskedClientFrame(pending);
        if (!frame) break;
        pending = frame.rest;
        if (frame.opcode === 0x8) {
          socket.write(encodeUnmaskedWsFrame(0x8, Buffer.alloc(0)));
          socket.end();
          break;
        }
        if (frame.opcode === 0x9) {
          socket.write(encodeUnmaskedWsFrame(0xa, frame.payload));
          continue;
        }
        if (frame.opcode === 0x2) {
          const decoded = decodeEngfBinary(
            new Uint8Array(
              frame.payload.buffer,
              frame.payload.byteOffset,
              frame.payload.byteLength,
            ),
          );
          receivedOnServer.push({ wire: 'binary', ...decoded });
          const echoSeq = typeof decoded.seq === 'bigint' ? decoded.seq + 1n : decoded.seq + 1000;
          const reply = encodeEngfBinary({
            channel: decoded.channel,
            seq: echoSeq,
            payload: decoded.payload,
          });
          socket.write(encodeUnmaskedWsFrame(0x2, reply));
        } else if (frame.opcode === 0x1) {
          const text = frame.payload.toString('utf8');
          const decoded = decodeEngfJson(text);
          receivedOnServer.push({ wire: 'json', ...decoded });
          const reply = encodeEngfJson({
            channel: decoded.channel,
            seq: decoded.seq + 2000,
            payload: decoded.payload,
          });
          socket.write(encodeUnmaskedWsFrame(0x1, Buffer.from(reply, 'utf8')));
        }
      }
    });
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => sockets.delete(socket));
  });

  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      resolve({
        url: `ws://127.0.0.1:${address.port}/ws`,
        receivedOnServer,
        async close() {
          for (const s of sockets) s.destroy();
          await new Promise((done) => server.close(() => done()));
        },
      });
    });
  });
}

function waitForPackets(bridgeObj, expectedCount, timeoutMs = 5000) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error(`Timed out waiting for ${expectedCount} looped WS packets`)),
      timeoutMs,
    );
    const poll = () => {
      if (bridgeObj.status().receivedFrames >= expectedCount) {
        clearTimeout(timer);
        resolve(bridgeObj.drainInbound());
        return;
      }
      setTimeout(poll, 5);
    };
    poll();
  });
}

function encodeMaskedClientWsFrame(opcode, payloadBytes) {
  const payload = Buffer.from(payloadBytes);
  const len = payload.byteLength;
  let header;
  if (len < 126) {
    header = Buffer.alloc(2);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | len;
  } else if (len < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x80 | opcode;
    header[1] = 0x80 | 127;
    header.writeBigUInt64BE(BigInt(len), 2);
  }
  const maskKey = crypto.randomBytes(4);
  const masked = Buffer.alloc(len);
  for (let i = 0; i < len; i++) {
    masked[i] = payload[i] ^ maskKey[i & 3];
  }
  return Buffer.concat([header, maskKey, masked]);
}

function tryDecodeUnmaskedServerFrame(buffer) {
  if (buffer.length < 2) return null;
  const opcode = buffer[0] & 0x0f;
  const masked = (buffer[1] & 0x80) !== 0;
  if (masked) throw new Error('RFC 6455 server frame must be unmasked');
  let payloadLen = buffer[1] & 0x7f;
  let offset = 2;
  if (payloadLen === 126) {
    if (buffer.length < 4) return null;
    payloadLen = buffer.readUInt16BE(2);
    offset = 4;
  } else if (payloadLen === 127) {
    if (buffer.length < 10) return null;
    payloadLen = Number(buffer.readBigUInt64BE(2));
    offset = 10;
  }
  if (buffer.length < offset + payloadLen) return null;
  return {
    opcode,
    payload: buffer.subarray(offset, offset + payloadLen),
    rest: buffer.subarray(offset + payloadLen),
  };
}

function createLoopbackWebSocket(url) {
  const parsed = new URL(url);
  const listeners = new Map();
  const key = crypto.randomBytes(16).toString('base64');
  const expectedAccept = crypto
    .createHash('sha1')
    .update(key + WS_GUID)
    .digest('base64');

  let upgraded = false;
  let pending = Buffer.alloc(0);
  const emit = (type, event) => {
    for (const fn of [...(listeners.get(type) ?? [])]) fn(event);
  };

  const tcp = net.createConnection({ host: parsed.hostname, port: Number(parsed.port) });
  const ws = {
    readyState: 0,
    binaryType: 'blob',
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener(type, fn) {
      listeners.get(type)?.delete(fn);
    },
    send(data) {
      if (ws.readyState !== 1) throw new Error('WebSocket is not open');
      if (typeof data === 'string') {
        tcp.write(encodeMaskedClientWsFrame(0x1, Buffer.from(data, 'utf8')));
      } else {
        const bytes =
          data instanceof Uint8Array
            ? data
            : new Uint8Array(data.buffer ?? data, data.byteOffset ?? 0, data.byteLength);
        tcp.write(encodeMaskedClientWsFrame(0x2, bytes));
      }
    },
    close() {
      if (ws.readyState >= 2) return;
      ws.readyState = 2;
      if (upgraded && !tcp.destroyed) {
        tcp.write(encodeMaskedClientWsFrame(0x8, Buffer.alloc(0)));
      }
      tcp.end();
    },
  };

  tcp.on('connect', () => {
    tcp.write(
      [
        `GET ${parsed.pathname || '/'} HTTP/1.1`,
        `Host: ${parsed.host}`,
        'Upgrade: websocket',
        'Connection: Upgrade',
        `Sec-WebSocket-Key: ${key}`,
        'Sec-WebSocket-Version: 13',
        '',
        '',
      ].join('\r\n'),
    );
  });

  tcp.on('data', (chunk) => {
    pending = Buffer.concat([pending, chunk]);
    if (!upgraded) {
      const headerEnd = pending.indexOf('\r\n\r\n');
      if (headerEnd === -1) return;
      const head = pending.subarray(0, headerEnd).toString('utf8');
      pending = pending.subarray(headerEnd + 4);
      if (
        !head.startsWith('HTTP/1.1 101') ||
        !head.includes(`Sec-WebSocket-Accept: ${expectedAccept}`)
      ) {
        tcp.destroy();
        emit('error', new Error('WebSocket upgrade handshake rejected'));
        return;
      }
      upgraded = true;
      ws.readyState = 1;
      emit('open', {});
    }
    while (upgraded) {
      const frame = tryDecodeUnmaskedServerFrame(pending);
      if (!frame) break;
      pending = frame.rest;
      if (frame.opcode === 0x8) {
        ws.readyState = 3;
        tcp.end();
        emit('close', {});
        break;
      }
      if (frame.opcode === 0x2) {
        const copy = new Uint8Array(frame.payload);
        emit('message', { data: copy.buffer });
      } else if (frame.opcode === 0x1) {
        emit('message', { data: frame.payload.toString('utf8') });
      }
    }
  });

  tcp.on('close', () => {
    ws.readyState = 3;
    emit('close', {});
  });
  tcp.on('error', (err) => emit('error', err));
  return ws;
}

const loopback = await startLoopbackEngfWsServer();
const activeSockets = [];
try {
  // 7a. Binary ENGF v1 over real TCP RFC 6455 WebSocket loopback across all 4 NetChannels
  const binWs = createLoopbackWebSocket(loopback.url);
  activeSockets.push(binWs);
  const binErrors = [];
  const binBridge = createFramedSocketBridge(binWs, {
    mode: 'binary',
    onError: (err) => binErrors.push(err),
  });
  // Queue while CONNECTING -> auto-flushes on real RFC 6455 open!
  const sentPackets = [
    { channel: NET_CHANNELS.RELIABLE_CONTROL, seq: 1, payload: kilnBytes },
    { channel: NET_CHANNELS.UNRELIABLE_INPUT, seq: 2, payload: new Uint8Array([1, 2, 3, 4]) },
    { channel: NET_CHANNELS.UNRELIABLE_SNAPSHOT, seq: maxMinus7, payload: allBytes },
    { channel: NET_CHANNELS.HEARTBEAT, seq: 4, payload: new Uint8Array(0) },
  ];
  for (const pkt of sentPackets) {
    binBridge.send(pkt);
  }
  const binReplies = await waitForPackets(binBridge, sentPackets.length);
  assert.equal(binErrors.length, 0);
  assert.equal(binReplies.length, 4);
  assert.equal(binReplies[0].channel, NET_CHANNELS.RELIABLE_CONTROL);
  assert.equal(binReplies[0].seq, 1001);
  assert.deepEqual([...binReplies[0].payload], [...kilnBytes]);
  assert.equal(binReplies[2].channel, NET_CHANNELS.UNRELIABLE_SNAPSHOT);
  assert.equal(binReplies[2].seq, maxMinus7 + 1n);
  assert.deepEqual([...binReplies[2].payload], [...allBytes]);
  assert.equal(binReplies[3].channel, NET_CHANNELS.HEARTBEAT);
  assert.equal(binReplies[3].seq, 1004);
  assert.equal(binReplies[3].payload.byteLength, 0);
  binBridge.close(1000, 'binary-done');

  // 7b. JSON ENGF v1 over real TCP RFC 6455 WebSocket loopback
  const textWs = createLoopbackWebSocket(loopback.url);
  activeSockets.push(textWs);
  const textErrors = [];
  const textBridge = createFramedSocketBridge(textWs, {
    mode: 'json',
    onError: (err) => textErrors.push(err),
  });
  textBridge.send({
    channel: NET_CHANNELS.RELIABLE_CONTROL,
    seq: 7,
    payload: new Uint8Array([0x00, 0x7f, 0xfe, 0xff]),
  });
  const textReplies = await waitForPackets(textBridge, 1);
  assert.equal(textErrors.length, 0);
  assert.equal(textReplies.length, 1);
  assert.equal(textReplies[0].channel, NET_CHANNELS.RELIABLE_CONTROL);
  assert.equal(textReplies[0].seq, 2007);
  assert.deepEqual([...textReplies[0].payload], [0x00, 0x7f, 0xfe, 0xff]);
  textBridge.close(1000, 'json-done');

  assert.equal(loopback.receivedOnServer.length, 5);
  assert.equal(loopback.receivedOnServer.filter((p) => p.wire === 'binary').length, 4);
  assert.equal(loopback.receivedOnServer.filter((p) => p.wire === 'json').length, 1);
} finally {
  for (const ws of activeSockets) {
    try {
      if (ws.readyState === 0 || ws.readyState === 1) {
        ws.close();
      }
    } catch {
      // ignore close errors during teardown
    }
  }
  await loopback.close();
}

console.log(
  JSON.stringify({
    passed: true,
    cases: [
      'engf v1 binary golden vectors',
      'all 4 net channels binary+json',
      'payload bounds and corrupt binary rejection',
      'rfc4648 base64 json round-trip and strict validation',
      'mock websocket binary queue/flush/error/close',
      'json mode wasmChannel bridge delegation',
      'live loopback rfc6455 websocket binary+json round-trip',
    ],
  }),
);
