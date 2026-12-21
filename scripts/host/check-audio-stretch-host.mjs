import assert from 'node:assert/strict';
import { stretchBuffer } from '../../web/audio-stretch.js';
import { createReverb, updateRoomReverb } from '../../web/audio-reverb.js';
import { Context } from '../dev/audio-test-context.mjs';
import { AudioDevice } from '../../web/game-host-audio.js';
Context.prototype.createBuffer = function (channels, length, rate) {
  const data = Array.from({ length: channels }, () => new Float32Array(length));
  return {
    length,
    numberOfChannels: channels,
    sampleRate: rate,
    duration: length / rate,
    getChannelData: (c) => data[c],
  };
};
Context.prototype.createConvolver = function () {
  return this.node('convolver');
};
const context = new Context(),
  source = context.createBuffer(2, 24000, 24000);
for (let i = 0; i < source.length; i++) {
  source.getChannelData(0)[i] = 0.3 * Math.sin((2 * Math.PI * 440 * i) / 24000);
  source.getChannelData(1)[i] = -source.getChannelData(0)[i];
}
function frequency(buffer) {
  const a = buffer.getChannelData(0);
  let crossings = 0;
  for (let i = 2401; i < a.length - 2400; i++) if (a[i - 1] <= 0 && a[i] > 0) crossings++;
  return (crossings * buffer.sampleRate) / (a.length - 4800);
}
for (const [pitch, speed] of [
  [256, 128],
  [256, 512],
  [512, 256],
  [128, 256],
]) {
  const result = await stretchBuffer(context, source, {
    duration_ticks: 60,
    pitch_q8: pitch,
    speed_q8: speed,
  });
  assert.equal(result.length, Math.ceil((source.length * pitch) / speed));
  assert(Math.abs(frequency(result) - 440) < 12, `WSOLA frequency ${frequency(result)}`);
  assert(result.getChannelData(0).every(Number.isFinite));
  for (let i = 0; i < result.length; i++)
    assert(result.getChannelData(0)[i] === -result.getChannelData(1)[i]);
}
await assert.rejects(() =>
  stretchBuffer(context, source, { duration_ticks: 301, pitch_q8: 256, speed_q8: 128 }),
);
await assert.rejects(() =>
  stretchBuffer(context, source, { duration_ticks: 60, pitch_q8: 256, speed_q8: 128 }, () => true),
);
const impulse = context.createBuffer(1, 2400, 24000);
impulse.getChannelData(0)[120] = 0.75;
const config = {
  impulse: 'b'.repeat(64),
  wet: 1,
  decay_seconds: 0.8,
  pre_delay_seconds: 0.02,
  damping: 0.5,
  seed: 0,
};
const reverb = createReverb(context, config, impulse);
assert.equal(reverb.convolver.buffer.getChannelData(0)[1200], 0.75);
assert.deepEqual(
  reverb.convolver.buffer.getChannelData(0),
  reverb.convolver.buffer.getChannelData(1),
);
assert.throws(() => createReverb(context, config));
// Rust f32 defaults may arrive through a serde_json Value widened to JSON f64.
const widened = createReverb(context, { ...config, decay_seconds: Math.fround(0.8) }, impulse);
for (const node of widened.nodes) node.disconnect();
assert.throws(() => createReverb(context, { ...config, decay_seconds: 0.801 }, impulse));
const roomConfig = { wet: 0.3, decay_seconds: 0.1, pre_delay_seconds: 0, damping: 0.5, seed: 0 };
const room = { entity: 'room', reflections: [{ delay_seconds: 0.5, gain: 0.1 }] };
const roomGraph = createReverb(context, roomConfig, null, room);
assert(Math.abs(roomGraph.convolver.buffer.getChannelData(0)[24000] - 0.1) < 1e-7);
const convolver = roomGraph.convolver;
updateRoomReverb(context, roomGraph, {
  spatial: { room_mask: 1 },
  dsp: { reverb: { ...roomConfig, wet: 0 } },
  room: null,
});
assert.equal(roomGraph.convolver, convolver);
assert.equal(roomGraph.wetGain.gain.value, 0);
globalThis.window = { AudioContext: Context };
const device = new AudioDevice();
await device.unlockAudio();
const asset = 'a'.repeat(64);
device.audioBuffers.set(asset, source);
device.audioBytes = source.length * 8;
const intent = {
  id: 1,
  asset,
  duration_ticks: 60,
  position_ticks: 15,
  position_fraction: 0,
  pitch_q8: 256,
  speed_q8: 128,
  gain: 1,
  looped: true,
};
const snapshot = {
  tick: 1,
  scene: { entities: {} },
  entities: [],
  audio_mix: { mixer: 'test', clock: 1, paused: false, voices: [intent] },
};
device.updateAudio(snapshot, { playing: true, running: true });
assert.equal(device.voices.size, 0);
await Promise.all(device.stretchLoads.values());
device.updateAudio(snapshot, { playing: true, running: true });
assert.equal(device.voices.size, 1);
const voice = device.voices.values().next().value;
assert.equal(voice.source.loopEnd, 2);
assert.equal(voice.source.starts[0][1], 0.5);
device.configureAudio({ entities: {} });
assert.equal(device.stretchedBuffers.size, 0);
assert.equal(device.audioBytes, 0);
console.log(
  'Independent speed preserves pitch/stereo, bounds work, resumes phase and retires cache; imported impulses and room updates pass.',
);
// Cancellation must retire temporary reservations even when a new world removes
// the source buffer before asynchronous work has yielded back.
const canceled = new AudioDevice();
await canceled.unlockAudio();
canceled.audioBuffers.set(asset, source);
canceled.audioBytes = source.length * 8;
canceled.prepareStretch(intent);
const pending = [...canceled.stretchLoads.values()];
assert(canceled.audioBytes > source.length * 8);
canceled.configureAudio({ entities: {} });
await Promise.all(pending);
assert.equal(canceled.audioBytes, 0);
assert.equal(canceled.stretchedBuffers.size, 0);
assert.equal(canceled.stretchLoads.size, 0);
