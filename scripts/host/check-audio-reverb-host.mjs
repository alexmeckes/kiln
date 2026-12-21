import assert from 'node:assert/strict';
import { Context } from '../dev/audio-test-context.mjs';
import { AudioDevice } from '../../web/game-host-audio.js';
Context.prototype.createBuffer = function (channels, length, rate) {
  const data = Array.from({ length: channels }, () => new Float32Array(length));
  return { length, numberOfChannels: channels, sampleRate: rate, getChannelData: (c) => data[c] };
};
Context.prototype.createConvolver = function () {
  return this.node('convolver');
};
globalThis.window = { AudioContext: Context };
const device = new AudioDevice();
await device.unlockAudio();
const context = device.audioContext;
const asset = 'a'.repeat(64);
device.audioBuffers.set(asset, { duration: 1, length: 48000, numberOfChannels: 1 });
const intent = {
  id: 1,
  asset,
  bus: 'master',
  duration_ticks: 60,
  position_ticks: 0,
  gain: 1,
  looped: false,
  dsp: { reverb: { wet: 0.5, decay_seconds: 0.8, pre_delay_seconds: 0.02, damping: 0.5, seed: 9 } },
};
const frame = { mixer: 'test', clock: 0, paused: false, voices: [intent] };
const snapshot = { tick: 0, scene: { entities: {} }, entities: [], audio_mix: frame };
const update = () => device.updateAudio(snapshot, { playing: true, running: true });
update();
let voice = device.voices.get('mixer:test:1');
assert(voice?.reverb);
assert.equal(voice.reverb.nodes.length, 5);
const convolution = voice.reverb.nodes.find((n) => n.kind === 'convolver');
assert.equal(convolution.buffer.length, 39360);
assert.equal(convolution.normalize, false);
assert(
  convolution.buffer
    .getChannelData(0)
    .slice(0, 960)
    .every((v) => v === 0),
);
const reference = [...convolution.buffer.getChannelData(0)];
voice.source.onended();
assert.equal(device.voices.size, 0);
assert.equal(device.reverbTails.size, 1);
assert(!convolution.disconnected);
context.currentTime = 1;
device.collectReverbTails();
assert.equal(device.reverbTails.size, 0);
assert(convolution.disconnected);
intent.id++;
update();
voice = device.voices.get('mixer:test:2');
assert.deepEqual(
  [...voice.reverb.nodes.find((n) => n.kind === 'convolver').buffer.getChannelData(0)],
  reference,
);
frame.voices = [];
snapshot.tick++;
update();
assert.equal(device.reverbTails.size, 1, 'Logical removal drains finite tail');
frame.paused = true;
update();
assert.equal(device.reverbTails.size, 0, 'Pause cuts all tails');
frame.paused = false;
for (let i = 0; i < 10; i++) {
  intent.id++;
  frame.voices = [{ ...intent }];
  update();
  device.voices.get(`mixer:test:${intent.id}`).source.onended();
}
assert.equal(device.reverbTails.size, 8);
assert(device.audioDeviceState().audio_diagnostics.some((d) => d.code === 'reverb_tail_limit'));
device.resetAudio();
assert.equal(device.reverbTails.size, 0);
frame.voices = Array.from({ length: 9 }, (_, i) => ({ ...intent, id: 100 + i }));
update();
assert.equal(device.audioDeviceState().reverb_voices, 8, 'Device rejects ninth active convolution');
device.stopVoices();
const before = context.nodes.length;
context.createConvolver = () => {
  throw new Error('Allocation failure');
};
frame.voices = [{ ...intent, id: 999 }];
update();
assert.equal(device.voices.size, 0);
assert(
  context.nodes
    .slice(before)
    .filter((n) => n.kind === 'gain')
    .every((n) => n.disconnected),
);
console.log(
  'Reverb deterministic impulse, bounds, tails, pause/reset and partial allocation cleanup passed.',
);
