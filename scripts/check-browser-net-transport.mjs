import assert from 'node:assert/strict';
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
} from '../web/network-host.js';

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
    ],
  }),
);
