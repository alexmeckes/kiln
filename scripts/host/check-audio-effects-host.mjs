import assert from 'node:assert/strict';
import { AudioDevice } from '../../web/game-host-audio.js';
const param = () => ({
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
    this.destination = {};
    this.nodes = [];
    this.listener = {
      positionX: param(),
      positionY: param(),
      positionZ: param(),
      forwardX: param(),
      forwardY: param(),
      forwardZ: param(),
      upX: param(),
      upY: param(),
      upZ: param(),
    };
  }
  node(kind) {
    const node = {
      kind,
      connections: [],
      disconnected: false,
      connect(to) {
        this.connections.push(to);
      },
      disconnect() {
        this.disconnected = true;
        this.connections = [];
      },
    };
    this.nodes.push(node);
    return node;
  }
  createGain() {
    return Object.assign(this.node('gain'), { gain: param() });
  }
  createBufferSource() {
    return Object.assign(this.node('source'), {
      playbackRate: param(),
      starts: [],
      start(...args) {
        this.starts.push(args);
      },
      stop() {
        this.stopped = true;
      },
    });
  }
  createBiquadFilter() {
    return Object.assign(this.node('filter'), { frequency: param(), Q: param() });
  }
  createDynamicsCompressor() {
    return Object.assign(
      this.node('compressor'),
      Object.fromEntries(
        ['threshold', 'knee', 'ratio', 'attack', 'release'].map((k) => [k, param()]),
      ),
    );
  }
  createPanner() {
    return Object.assign(this.node('panner'), {
      positionX: param(),
      positionY: param(),
      positionZ: param(),
    });
  }
}
globalThis.window = { AudioContext: Context };
const device = new AudioDevice();
await device.unlockAudio();
const context = device.audioContext;
const asset = 'a'.repeat(64);
device.audioBuffers.set(asset, { duration: 2, length: 96000, numberOfChannels: 1 });
const intent = {
  id: 1,
  cue: 'test',
  asset,
  bus: 'master',
  position_ticks: 7,
  position_fraction: 128,
  pitch_q8: 384,
  duration_ticks: 120,
  looped: false,
  gain: 0.25,
  position: [1, 2, 3],
  spatial: { min_distance: 1, max_distance: 100, rolloff: 'linear' },
  music_layer: null,
  dsp: {
    low_pass_hz: 1000,
    high_pass_hz: 100,
    compressor: { threshold_db: -20, knee_db: 0, ratio: 4, attack: 0.01, release: 0.1 },
  },
};
const frame = {
  mixer: 'test',
  clock: 0,
  paused: false,
  voices: [intent],
  listener: { eye: [4, 5, 6], forward: [0, 0, -1], up: [0, 1, 0] },
};
const snapshot = { tick: 0, scene: { entities: {} }, entities: [], audio_mix: frame };
const update = () =>
  device.updateAudio(snapshot, { running: true, playing: true, camera: { target: [99, 99, 99] } });
update();
let voice = device.voices.get('mixer:test:1');
assert(voice);
assert.equal(voice.effects.length, 3);
assert.equal(voice.source.playbackRate.value, 1.5);
assert.equal(voice.source.starts[0][1], 7.5 / 60);
assert.deepEqual(device.listenerPosition, [4, 5, 6]);
assert.deepEqual(voice.gain.connections, [voice.effects[0].node]);
assert.deepEqual(voice.effects[2].node.connections, [voice.panner]);
const old = voice;
intent.dsp.low_pass_hz = 400;
intent.gain = 0.1;
snapshot.tick++;
update();
voice = device.voices.get('mixer:test:1');
assert.equal(voice, old, 'Occlusion update must retain playback');
assert.equal(voice.effects[1].node.frequency.value, 400);
assert.equal(voice.gain.gain.value, 0.1);
frame.paused = true;
snapshot.tick++;
update();
assert.equal(device.voices.size, 0);
assert(old.source.stopped);
assert(old.effects.every((e) => e.node.disconnected));
assert(old.panner.disconnected);
frame.paused = false;
snapshot.tick++;
intent.position_ticks = 10;
intent.position_fraction = 64;
update();
voice = device.voices.get('mixer:test:1');
assert.equal(voice.source.starts[0][1], 10.25 / 60);
device.stopVoices();
const boundary = context.nodes.length;
context.createDynamicsCompressor = () => {
  throw new Error('DSP allocation failure');
};
snapshot.tick++;
update();
assert.equal(device.voices.size, 0);
assert(
  context.nodes
    .slice(boundary)
    .filter((n) => n.kind === 'filter')
    .every((n) => n.disconnected),
);
assert(device.audioDeviceState().audio_diagnostics.some((d) => d.code === 'device_failed'));
// A pitched stream's source duration and device scheduling duration differ.
const streamDevice = new AudioDevice();
await streamDevice.unlockAudio();
const c = streamDevice.audioContext;
const manifest = 'f'.repeat(64);
const chunks = ['b'.repeat(64), 'c'.repeat(64)];
streamDevice.audioStreams.set(manifest, {
  sample_rate: 48000,
  channels: 1,
  segments: chunks.map((asset) => ({ asset, frames: 48000 })),
});
for (const id of chunks) {
  streamDevice.audioBuffers.set(id, { duration: 1, length: 48000, numberOfChannels: 1 });
  streamDevice.audioInfo.set(id, { frames: 48000, sample_rate: 48000, channels: 1 });
}
const streamed = {
  ...intent,
  asset: manifest,
  spatial: null,
  position: null,
  dsp: {},
  position_ticks: 30,
  position_fraction: 128,
  pitch_q8: 512,
  duration_ticks: 120,
  looped: true,
};
streamDevice.updateMixer({ mixer: 'stream', paused: false, voices: [streamed] }, new Set());
const v = streamDevice.voices.get('mixer:stream:1');
assert(v);
const sources = c.nodes.filter((n) => n.kind === 'source');
assert(sources.length >= 2);
assert(sources.every((n) => n.playbackRate.value === 2));
assert.equal(sources[0].starts[0][1], 30.5 / 60);
assert.equal(sources[1].starts[0][0], (1 - 30.5 / 60) / 2);
assert(v.nodes.size <= 4);
streamDevice.stopVoices();
assert(sources.every((n) => n.stopped));
console.log(
  JSON.stringify({
    passed: true,
    checks: [
      'fractional pitched offsets',
      'stable occlusion DSP updates',
      'explicit listener overrides camera',
      'pause disconnects complete graph',
      'partial allocation cleanup',
      'pitched stream scheduling and bounded source nodes',
    ],
  }),
);
