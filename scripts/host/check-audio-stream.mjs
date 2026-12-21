// Stream scheduling/device ownership; actual decoding/output has a browser proof.
import assert from 'node:assert/strict';
import { AudioDevice } from '../../web/game-host-audio.js';
const parameter = () => ({
  value: 0,
  setValueAtTime(value) {
    this.value = value;
  },
});
class Context {
  constructor() {
    this.currentTime = 0;
    this.sampleRate = 48000;
    this.state = 'running';
    this.listener = { setPosition() {}, setOrientation() {} };
    this.destination = {};
    this.sources = [];
  }
  createGain() {
    return { gain: parameter(), connect() {}, disconnect() {} };
  }
  createBufferSource() {
    const source = {
      starts: [],
      stopped: false,
      connect() {},
      disconnect() {},
      start(...args) {
        this.starts.push(args);
      },
      stop() {
        this.stopped = true;
      },
    };
    this.sources.push(source);
    return source;
  }
}
globalThis.window = { AudioContext: Context };
const device = new AudioDevice();
await device.unlockAudio();
const asset = 'f'.repeat(64);
const chunks = Array.from({ length: 8 }, (_, i) => String(i).repeat(64));
const stream = {
  format: 'engine-audio-stream',
  version: 1,
  sample_rate: 24000,
  channels: 1,
  segments: chunks.map((asset) => ({ asset, frames: 24000 })),
};
device.audioStreams.set(asset, stream);
device.streamChunks = new Set(chunks);
const requests = new Set();
device.requestAudio = (id) => requests.add(id);
const load = (id) => {
  if (device.audioBuffers.has(id)) return;
  const buffer = { duration: 1, length: 24000, numberOfChannels: 1 };
  device.audioBuffers.set(id, buffer);
  device.audioInfo.set(id, { frames: 24000, sample_rate: 24000, channels: 1 });
  device.audioBytes += 96000;
};
const intent = {
  id: 1,
  asset,
  bus: 'music',
  position_ticks: 0,
  duration_ticks: 480,
  looped: true,
  gain: 0.5,
  music_layer: 'base',
  spatial: null,
  position: null,
};
const frame = {
  mixer: 'test',
  source_hash: 'a'.repeat(64),
  persistent_root: true,
  clock: 0,
  paused: false,
  voices: [intent],
};
const snapshot = { tick: 0, scene: { entities: {} }, entities: [], audio_mix: frame };
const update = () => device.updateAudio(snapshot, { running: true, playing: true });
update();
assert.equal(device.voices.size, 0);
assert.deepEqual([...requests], [asset, ...chunks.slice(0, 3)]);
chunks.slice(0, 3).forEach(load);
update();
assert.equal(device.voices.size, 1);
const initial = device.voices.get('mixer:test:1');
assert.deepEqual(device.audioContext.sources[0].starts, [[0.02, 0, 1]]);
// Exact device scheduling across chunk boundaries; 4 nodes per stream is a hard bound.
let peakBytes = 0;
for (let tick = 1; tick <= 1200; tick++) {
  device.audioContext.currentTime = tick / 60;
  intent.position_ticks = tick % 480;
  frame.clock = tick;
  snapshot.tick = tick;
  for (const source of device.audioContext.sources) {
    const [when, , duration] = source.starts[0] || [];
    if (!source.ended && when + duration <= device.audioContext.currentTime) {
      source.ended = true;
      source.onended?.();
    }
  }
  requests.clear();
  update();
  for (const id of requests) if (chunks.includes(id)) load(id);
  update();
  assert(device.voices.get('mixer:test:1').nodes.size <= 4);
  peakBytes = Math.max(peakBytes, device.audioBytes);
}
assert(peakBytes <= 5 * 96000, `Unbounded stream cache ${peakBytes}`);
assert.equal(
  device.voices.get('mixer:test:1'),
  initial,
  'Looping does not replace the logical device voice',
);
const sources = device.audioContext.sources;
for (let i = 1; i < sources.length; i++)
  assert(
    Math.abs(sources[i].starts[0][0] - sources[i - 1].starts[0][0] - 1) < 1e-9,
    'Gap/overlap between chunk nodes',
  );
device.transitionAudio(snapshot);
assert.equal(
  device.voices.get('mixer:test:1'),
  initial,
  'Compatible persistent music retains the same graph',
);
const changed = structuredClone(snapshot);
changed.audio_mix.source_hash = 'b'.repeat(64);
device.transitionAudio(changed);
assert.equal(device.voices.size, 0, 'Changed mixer identity cannot retain a graph');
device.audioStreams.set(asset, stream);
chunks.forEach(load);
update();
assert.equal(device.voices.size, 1);
device.resetAudio();
assert.equal(device.voices.size, 0, 'Restore/restart retires stream nodes');
assert(sources.every((source) => source.ended || source.stopped));
// Decoded dependencies must match the manifest even after integrity verification.
load(chunks[0]);
device.audioInfo.get(chunks[0]).frames = 23999;
intent.position_ticks = 0;
update();
assert.equal(device.voices.size, 0);
assert(
  device.audioDeviceState().audio_diagnostics.some((d) => d.code === 'stream_segment_mismatch'),
);
// A network stall is device evidence, never a mutation of the frozen intent.
device.resetAudio();
device.audioDiagnostics.clear();
device.audioStreams.set(asset, stream);
device.audioInfo.get(chunks[0]).frames = 24000;
chunks.slice(0, 3).forEach(load);
intent.position_ticks = 0;
const savedIntent = JSON.stringify(frame);
update();
for (const source of [...device.voices.values()][0].nodes.keys()) source.onended();
device.audioContext.currentTime += 4;
for (const id of chunks) {
  device.audioBuffers.delete(id);
  device.audioInfo.delete(id);
}
device.audioBytes = 0;
update();
assert.equal(device.voices.size, 0);
assert(device.audioDeviceState().audio_diagnostics.some((d) => d.code === 'stream_underrun'));
assert.equal(JSON.stringify(frame), savedIntent, 'Underrun changed simulation intent');
// Capacity rejection is atomic for a score containing too many streamed stems.
chunks.forEach(load);
const fullScore = {
  ...frame,
  voices: Array.from({ length: 17 }, (_, i) => ({ ...intent, id: i + 1 })),
};
device.updateMixer(fullScore, new Set());
assert.equal(device.voices.size, 0);

console.log(
  JSON.stringify(
    {
      passed: true,
      peak_decoded_bytes: peakBytes,
      chunks: chunks.length,
      checks: [
        'bounded lookahead',
        'scheduled contiguous chunks',
        'loop continuity',
        'persistent transition identity',
        'reset retirement',
        'dependency mismatch',
        'underrun preserves intent',
        'atomic streamed score capacity',
      ],
    },
    null,
    2,
  ),
);
