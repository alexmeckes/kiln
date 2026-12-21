// Device graph/lifecycle contract. Actual Web Audio output has its own browser check.
import assert from 'node:assert/strict';
import { AudioDevice, MixerPreviewAudio } from '../../web/game-host-audio.js';

const parameter = () => ({
  value: 0,
  setValueAtTime(value) {
    this.value = value;
  },
});
class DeviceContext {
  constructor() {
    this.state = 'running';
    this.currentTime = 12.5;
    this.sampleRate = 48000;
    this.destination = {};
    this.listener = Object.fromEntries(
      ['position', 'forward', 'up'].flatMap((name) =>
        ['X', 'Y', 'Z'].map((axis) => [name + axis, parameter()]),
      ),
    );
    this.sources = [];
  }
  createGain() {
    return { gain: parameter(), connect() {}, disconnect() {} };
  }
  createPanner() {
    return {
      positionX: parameter(),
      positionY: parameter(),
      positionZ: parameter(),
      connect() {},
      disconnect() {},
    };
  }
  createBufferSource() {
    const source = {
      starts: [],
      stopped: false,
      disconnected: false,
      connect() {},
      disconnect() {
        this.disconnected = true;
      },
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
globalThis.window = { AudioContext: DeviceContext };
const asset = 'a'.repeat(64),
  secondAsset = 'b'.repeat(64);
const buffer = { duration: 2, length: 96000, numberOfChannels: 1 };
const errors = [];
const device = new AudioDevice({ onError: (error) => errors.push(error.message) });
await device.unlockAudio();
device.audioBuffers.set(asset, buffer);
device.audioBytes = buffer.length * 4;
const voice = (id, extra = {}) => ({
  id,
  cue: 'effect',
  bus: 'effects',
  asset,
  position_ticks: 30,
  duration_ticks: 120,
  looped: false,
  gain: 0.25,
  position: null,
  spatial: null,
  music_layer: null,
  ...extra,
});
const frame = (voices, extra = {}) => ({
  mixer: 'test',
  clock: 30,
  paused: false,
  voices,
  buses: { master: 1, effects: 0.25 },
  ...extra,
});
const update = (mix, tick = mix.clock, extra = {}) =>
  device.updateAudio(
    { tick, scene: { entities: {} }, entities: [], audio_mix: mix },
    { playing: true, running: true, ...extra },
  );

update(frame([voice(1), voice(2)]));
assert.equal(device.voices.size, 2, 'Overlapping cue voices retain distinct identities');
assert.deepEqual(
  device.audioContext.sources.map((source) => source.starts),
  [[[12.5, 0.5, 1.5]], [[12.5, 0.5, 1.5]]],
);
assert(device.audioContext.sources.every((source) => !source.loop));
assert([...device.voices.values()].every((node) => node.gain.gain.value === 0.25));
update(frame([voice(1, { gain: 0.125 }), voice(2, { gain: 0 })]));
assert.equal(device.audioContext.sources.length, 2, 'Gain changes do not restart voices');
assert.equal(
  device.voices.get('mixer:test:1').gain.gain.value,
  0.125,
  'Rust bus gain is applied only once',
);
assert.equal(device.voices.get('mixer:test:2').gain.gain.value, 0);
const first = device.voices.get('mixer:test:1');
first.source.onended();
update(frame([voice(1)]));
assert.equal(device.voices.size, 0, 'Device completion cannot retrigger a frozen intent');
assert.equal(device.audioContext.sources.length, 2);
update(frame([voice(3)]));
assert.equal(device.voices.size, 1);
update(frame([voice(3)], { paused: true }));
assert.equal(device.voices.size, 0, 'Mixer pause retires its graph');
update(frame([voice(3, { position_ticks: 45 })]));
assert.deepEqual(device.audioContext.sources.at(-1).starts, [[12.5, 0.75, 1.25]]);
update(frame([voice(3)]), 3);
assert.equal(
  device.audioContext.sources.length,
  5,
  'Rewinding simulation reconstructs device playback',
);
update(frame([]));
assert.equal(device.voices.size, 0);

// Silent music stems still start together. Readiness never drives the Rust clock.
device.requestAudio = () => {};
const stems = [
  voice(4, { looped: true, music_layer: 'base' }),
  voice(5, { asset: secondAsset, looped: true, music_layer: 'combat', gain: 0 }),
];
update(frame(stems), 40);
assert.equal(device.voices.size, 0, 'No partial music group while another stem is decoding');
device.audioBuffers.set(secondAsset, buffer);
device.audioBytes += buffer.length * 4;
update(frame(stems), 41);
assert.equal(device.voices.size, 2);
assert([...device.voices.values()].every((node) => node.source.starts[0][0] === 12.52));
assert([...device.voices.values()].every((node) => node.source.loopEnd === 2));
device.stopVoices();
device.audioBuffers.set(secondAsset, { ...buffer, duration: 1 });
update(frame(stems), 41);
assert.equal(device.voices.size, 0, 'An invalid short music stem cannot start a partial group');
device.audioBuffers.set(secondAsset, buffer);
device.audioDiagnostics.clear();
errors.length = 0;
update(
  frame([
    voice(6, {
      spatial: { min_distance: 2, max_distance: 8, rolloff: 'linear' },
      position: [3, 4, 5],
    }),
  ]),
  42,
);
assert.equal(device.voices.get('mixer:test:6').panner.positionX.value, 3);
assert.equal(device.voices.get('mixer:test:6').panner.distanceModel, 'linear');
assert.equal(device.voices.get('mixer:test:6').panner.refDistance, 2);

update(frame(Array.from({ length: 65 }, (_, index) => voice(index + 10))), 43);
assert.equal(device.voices.size, 64);
assert.equal(device.audioDeviceState().audio_diagnostics[0].code, 'device_voice_limit');
update(frame(Array.from({ length: 65 }, (_, index) => voice(index + 10))), 43);
assert.equal(errors.length, 1, 'Repeated device limit reports are bounded and deduplicated');
update(frame([voice(80, { looped: true, duration_ticks: 121 })]), 44);
assert.equal(device.voices.size, 0);
assert(
  device.audioDeviceState().audio_diagnostics.some((error) => error.code === 'duration_mismatch'),
);

// Shared legacy/mixer capacity is a device boundary. New music must fit as a
// whole group, independent of incoming array order; settled stems keep phase.
const combined = new AudioDevice();
await combined.unlockAudio();
combined.audioBuffers.set(asset, buffer);
const legacyEntities = (count) =>
  Object.fromEntries(
    Array.from({ length: count }, (_, index) => [
      `legacy-${index}`,
      {
        components: {
          'engine.audio_source@1': { asset, gain: 0.1, looped: true, spatial: false },
          'engine.audio_state@1': { playing: true, position_ticks: 0, generation: 0 },
        },
      },
    ]),
  );
const combinedUpdate = (count, voices, tick = 1) =>
  combined.updateAudio(
    { tick, scene: { entities: legacyEntities(count) }, entities: [], audio_mix: frame(voices) },
    { playing: true, running: true },
  );
const group = Array.from({ length: 3 }, (_, index) =>
  voice(500 + index, { looped: true, music_layer: `stem-${index}` }),
);
combinedUpdate(62, []);
assert.equal(combined.voices.size, 62);
combinedUpdate(62, group);
assert.equal(combined.voices.size, 62, 'Two spare slots cannot start any of three music stems');
assert(
  combined
    .audioDeviceState()
    .audio_diagnostics.some((entry) => entry.code === 'device_voice_limit'),
);
const oldLegacyNode = combined.voices.get('legacy-0');
combinedUpdate(60, [voice(700), ...group]);
assert.equal(combined.voices.size, 64, 'Retired legacy slots are reusable during this frame');
assert.equal(combined.voices.get('legacy-0'), oldLegacyNode);
const startedGroup = group.map((intent) => combined.voices.get(`mixer:test:${intent.id}`));
assert(startedGroup.every(Boolean));
assert(
  startedGroup.every((node) => node.source.starts[0][0] === startedGroup[0].source.starts[0][0]),
);
combinedUpdate(60, [voice(701), ...group], 2);
assert.equal(combined.voices.size, 64);
assert(
  startedGroup.every(
    (node, index) => combined.voices.get(`mixer:test:${group[index].id}`) === node,
  ),
  'Effect slot churn must not restart existing music',
);
combined.stopVoices();
combinedUpdate(61, []);
combinedUpdate(61, [voice(702), ...group]);
assert.equal(combined.voices.size, 64);
assert(
  group.every((intent) => combined.voices.has(`mixer:test:${intent.id}`)),
  'Music reservation precedes effects even when effect intent is first',
);
assert(!combined.voices.has('mixer:test:702'));
combinedUpdate(
  61,
  group.map((intent) => ({ ...intent, gain: 0 })),
  3,
);
assert(
  group.every((intent) => combined.voices.get(`mixer:test:${intent.id}`).gain.gain.value === 0),
);
assert.equal(combined.voices.size, 64, 'Silent reserved layers retain their device slots');
combined.stopVoices();

// Reconfiguration retains dormant cue variants but releases all old device nodes.
update(frame([voice(81)]), 45);
device.configureAudio({
  entities: {
    mixer: {
      components: { 'engine.audio_mixer@1': { cues: { effect: { variants: [{ asset }] } } } },
    },
  },
});
assert.equal(device.voices.size, 0);
assert(device.audioBuffers.has(asset));
assert(!device.audioBuffers.has(secondAsset));
assert.equal(device.audioDeviceState().audio_diagnostics.length, 0);
assert(device.audioContext.sources.every((source) => source.disconnected));

// Audition stopping during an asynchronous load cannot play its stale snapshot.
const preview = new MixerPreviewAudio();
let finish, markLoadStarted;
const loadStarted = new Promise((resolve) => {
  markLoadStarted = resolve;
});
preview.device.loadAudio = () =>
  new Promise((resolve) => {
    finish = resolve;
    markLoadStarted();
  });
const pending = preview.audition(frame([voice(1)]));
await loadStarted;
preview.stop();
finish(buffer);
await pending;
assert.equal(preview.observation().voices, 0);

// An empty audition can still await user-gesture resume. Its late completion
// must not retire the newer audition's graph when there are no assets to load.
const emptyPreview = new MixerPreviewAudio();
let releaseUnlock;
emptyPreview.device.unlockAudio = () =>
  new Promise((resolve) => {
    releaseUnlock = resolve;
  });
const oldEmpty = emptyPreview.audition(frame([]));
await Promise.resolve();
const oldUnlock = releaseUnlock;
emptyPreview.device.unlockAudio = async () => {};
let activeFrame;
emptyPreview.device.updateAudio = (snapshot) => {
  activeFrame = snapshot.audio_mix;
};
emptyPreview.device.loadAudio = async () => buffer;
await emptyPreview.audition(frame([voice(99)]));
oldUnlock();
await oldEmpty;
assert.equal(activeFrame.voices[0].id, 99, 'Late empty audition cannot replace its successor');

const waitingPreview = new MixerPreviewAudio();
waitingPreview.device.unlockAudio = async () => {};
const releaseRetired = [];
for (let index = 0; index < 4; index++) {
  const key = `retired-${index}`;
  const pending = new Promise((resolve) => releaseRetired.push(resolve));
  waitingPreview.device.audioLoads.set(
    key,
    pending.finally(() => waitingPreview.device.audioLoads.delete(key)),
  );
}
let newLoads = 0,
  waitingFrame;
waitingPreview.device.loadAudio = async () => {
  newLoads++;
  assert.equal(waitingPreview.device.audioLoads.size, 0);
  return buffer;
};
waitingPreview.device.updateAudio = (snapshot) => {
  waitingFrame = snapshot.audio_mix;
};
const waiting = waitingPreview.audition(frame([voice(100)]));
await Promise.resolve();
await Promise.resolve();
assert.equal(newLoads, 0, 'Unabortable decodes retain their slots until settlement');
for (const release of releaseRetired) release(null);
await waiting;
assert.equal(newLoads, 1);
assert.equal(
  waitingFrame.voices[0].id,
  100,
  'Successor frozen audition waits instead of failing transient capacity',
);

device.stopVoices();
device.audioContext.createBufferSource = () => {
  throw new Error('Synthetic device allocation failure');
};
assert.doesNotThrow(() => update(frame([voice(200)]), 80));
assert.equal(device.voices.size, 0);
assert(device.audioDeviceState().audio_diagnostics.some((entry) => entry.code === 'device_failed'));

console.log(
  JSON.stringify(
    {
      passed: true,
      checks: [
        'overlap and exact resolved gain',
        'no callbacks to simulation',
        'pause and rewind continuation',
        'synchronized silent music stems',
        'atomic music capacity across legacy voices, effects and slot churn',
        'spatial device settings',
        'bounded observable device refusals',
        'dormant asset retention and retirement',
        'cancelled isolated audition',
        'late empty audition ownership and bounded decoder reuse',
        'nonfatal device graph faults',
      ],
      scope: 'Actual host adapter with mock Web Audio nodes; no claim about real output.',
    },
    null,
    2,
  ),
);
