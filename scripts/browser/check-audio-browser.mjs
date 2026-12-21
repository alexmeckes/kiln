// Real Web Audio graph output and gesture/lifecycle acceptance. No project writes.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert(options.has('output'), 'Use --output NEW_DIRECTORY [--web PATH] [--headed]');
const output = resolve(String(options.get('output')));
const web = resolve(String(options.get('web') || resolve(root, 'web')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const hash = (value) => createHash('sha256').update(value).digest('hex');
const sampleRate = 48000,
  sampleCount = sampleRate * 2;
const wav = Buffer.alloc(44 + sampleCount * 2);
wav.write('RIFF', 0);
wav.writeUInt32LE(wav.length - 8, 4);
wav.write('WAVEfmt ', 8);
wav.writeUInt32LE(16, 16);
wav.writeUInt16LE(1, 20);
wav.writeUInt16LE(1, 22);
wav.writeUInt32LE(sampleRate, 24);
wav.writeUInt32LE(sampleRate * 2, 28);
wav.writeUInt16LE(2, 32);
wav.writeUInt16LE(16, 34);
wav.write('data', 36);
wav.writeUInt32LE(sampleCount * 2, 40);
for (let sample = 0; sample < sampleCount; sample++)
  wav.writeInt16LE(
    Math.round(Math.sin((sample * 2 * Math.PI * 440) / sampleRate) * 8192),
    44 + sample * 2,
  );
const asset = hash(wav);
const pageSource = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><title>Audio acceptance</title>
<button id="audition">Audition isolated Rust mix frame</button><output id="status">Ready</output>
<script type="module">
import { AudioDevice, MixerPreviewAudio } from '/game-host-audio.js';
const asset = '${asset}';
const voice = (id, extras = {}) => ({ id, cue: 'test', asset, bus: 'effects', position_ticks: 0, duration_ticks: 120, looped: false, gain: 1, spatial: null, position: null, music_layer: null, ...extras });
const frame = (voices) => ({ mixer: 'fixture', clock: 0, paused: false, buses: {master: 1, effects: 1}, voices });
const statistics = (output, begin = 0.1, end = 0.9) => {
  const result = [];
  for (let channel = 0; channel < output.numberOfChannels; channel++) {
    const samples = output.getChannelData(channel);
    let sum = 0, peak = 0, count = 0;
    for (let index = Math.floor(begin * output.sampleRate); index < Math.min(samples.length, Math.floor(end * output.sampleRate)); index++) {
      sum += samples[index] * samples[index]; peak = Math.max(peak, Math.abs(samples[index])); count++;
    }
    result.push({ rms: Math.sqrt(sum / count), peak, count });
  }
  return result;
};
window.audioProbe = {
  async render({ gain = 1, extra = {}, overlap = false, cancel = false, changes = [] } = {}) {
    const context = new OfflineAudioContext(2, 48000, 48000);
    const device = new AudioDevice({ onError: error => { throw error; } });
    device.audioContext = context;
    device.masterGain = context.createGain(); device.masterGain.connect(context.destination);
    const sound = context.createBuffer(1, 96000, 48000);
    for (let index = 0; index < sound.length; index++) sound.getChannelData(0)[index] = Math.sin(index * 2 * Math.PI * 440 / 48000) * 0.25;
    device.audioBuffers.set(asset, sound);
    const intents = [voice(1, { gain, ...extra })];
    if (overlap) intents.push(voice(2, { gain, ...extra }));
    if (cancel) {
      const inverse = context.createBuffer(1, sound.length, sound.sampleRate);
      inverse.getChannelData(0).set(sound.getChannelData(0).map(value => -value));
      device.audioBuffers.set('b'.repeat(64), inverse);
      intents[0].music_layer = 'base'; intents[0].looped = true;
      intents.push(voice(2, { gain, asset: 'b'.repeat(64), music_layer: 'combat', looped: true }));
    }
    device.updateMixer(frame(intents), new Set());
    // Offline suspension delivers actual device clock samples; all gain values
    // here are already resolved intent, not a JavaScript envelope simulation.
    const updates = changes.map(({ at, gain: nextGain }) => context.suspend(at).then(async () => {
      device.updateMixer(frame(intents.map(intent => ({ ...intent, gain: nextGain }))), new Set());
      await context.resume();
    }));
    const output = await context.startRendering();
    await Promise.all(updates);
    const result = { channels: statistics(output), early: statistics(output, 0.05, 0.2), middle: statistics(output, 0.3, 0.45), late: statistics(output, 0.6, 0.9), device: device.audioDeviceState() };
    device.stopVoices();
    return result;
  },
  preview: new MixerPreviewAudio({ report: message => { window.audioErrors.push(message); } }),
  frame: frame([voice(1, { duration_ticks: 30 })]),
};
window.audioErrors = [];
document.querySelector('#audition').onclick = async () => {
  try { await window.audioProbe.preview.audition(window.audioProbe.frame); document.querySelector('#status').textContent = 'Playing'; }
  catch (error) { window.audioErrors.push(error.message); document.querySelector('#status').textContent = 'Failed'; }
};
window.ready = true;
</script>`;
const server = await staticServer(web, {
  compression: false,
  routes: new Map([
    ['/__audio.html', { body: pageSource, type: 'text/html' }],
    [`/assets/${asset}`, { body: wav, type: 'audio/wav' }],
  ]),
});
const report = {
  format: 'audio-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  host_sha256: hash(await readFile(resolve(web, 'game-host-audio.js'))),
  harness_sha256: hash(await readFile(fileURLToPath(import.meta.url))),
  fixture_asset: asset,
  scope:
    'Chromium real OfflineAudioContext node graphs and PCM samples, plus trusted-click AudioContext decode/start/completion/pause/resume/isolated audition. No physical speaker, perceptual quality, exact cross-browser samples, hardware/mobile or timing-latency claim.',
  checks: [],
  measurements: {},
};
let browser;
try {
  browser = await launchBrowser({ headed: options.has('headed') });
  report.browser = browser.version();
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${server.url}/__audio.html`);
  await page.waitForFunction(() => window.ready === true);
  const render = (options) =>
    withTimeout(
      page.evaluate((options) => window.audioProbe.render(options), options),
      15000,
      'Offline Web Audio render',
    );
  const baseline = await render({});
  const muted = await render({ gain: 0 });
  const quiet = await render({ gain: 0.25 });
  const overlap = await render({ overlap: true });
  assert(baseline.channels[0].rms > 0.1, 'Device graph produces nonzero PCM');
  assert.equal(muted.channels[0].peak, 0, 'Zero resolved gain produces silence');
  assert(Math.abs(quiet.channels[0].rms / baseline.channels[0].rms - 0.25) < 1e-6);
  assert(Math.abs(overlap.channels[0].rms / baseline.channels[0].rms - 2) < 1e-6);
  report.measurements.mix = { baseline, muted, quiet, overlap };
  report.checks.push('nonzero output, mute, resolved gain once, overlapping voices');

  const cancelled = await render({ cancel: true });
  assert(
    cancelled.channels[0].peak < 1e-7,
    'Inverse music stems cancel only when their clocks and offsets align',
  );
  report.measurements.synchronized_music = cancelled;
  report.checks.push('music stem sample alignment on one device clock');
  const envelope = await render({
    changes: [
      { at: 0.25, gain: 0 },
      { at: 0.5, gain: 0.5 },
    ],
  });
  assert(envelope.early[0].rms > 0.1);
  assert.equal(envelope.middle[0].peak, 0);
  assert(Math.abs(envelope.late[0].rms / envelope.early[0].rms - 0.5) < 1e-6);
  report.measurements.envelope = envelope;
  report.checks.push('device applies sampled duck/fade gains without restarting playback');
  const beforeMusicStart = await render({
    extra: { music_layer: 'bed', looped: true },
    changes: [{ at: 0.01, gain: 0 }],
  });
  assert.equal(
    beforeMusicStart.channels[0].peak,
    0,
    'A newer mix sample before the scheduled music start cannot be overwritten by initial gain',
  );
  report.measurements.pre_start_gain = beforeMusicStart;

  const spatial = { min_distance: 1, max_distance: 10, rolloff: 'linear' };
  const near = await render({ extra: { spatial, position: [0, 0, -1] } });
  const far = await render({ extra: { spatial, position: [0, 0, -11] } });
  const right = await render({ extra: { spatial, position: [3, 0, -1] } });
  assert(near.channels[0].rms > 0.02);
  assert.equal(far.channels[0].peak, 0);
  assert(
    right.channels[1].rms > right.channels[0].rms,
    'World position creates rightward device panning',
  );
  const inverseNear = await render({
    extra: { spatial: { ...spatial, rolloff: 'inverse' }, position: [0, 0, -1] },
  });
  const inverseMiddle = await render({
    extra: { spatial: { ...spatial, rolloff: 'inverse' }, position: [0, 0, -5] },
  });
  const inverseFar = await render({
    extra: { spatial: { ...spatial, rolloff: 'inverse' }, position: [0, 0, -11] },
  });
  assert(Math.abs(inverseMiddle.channels[0].rms / inverseNear.channels[0].rms - 0.2) < 1e-5);
  assert.equal(
    inverseFar.channels[0].peak,
    0,
    'Inverse attenuation is also silent beyond authored maximum',
  );
  report.measurements.spatial = { near, far, right, inverseNear, inverseMiddle, inverseFar };
  report.checks.push('distance attenuation and stereo spatial positioning');

  await page.click('#audition');
  await page.waitForFunction(() => document.querySelector('#status').textContent === 'Playing');
  const playing = await page.evaluate(() => window.audioProbe.preview.observation());
  assert.equal(playing.audio_context, 'running');
  assert.equal(playing.voices, 1);
  assert.equal(playing.audio_buffers, 1);
  await page.waitForFunction(() => window.audioProbe.preview.observation().voices === 0);
  const ended = await page.evaluate(() => window.audioProbe.preview.observation());
  const stopped = await page.evaluate(async () => {
    const preview = window.audioProbe.preview;
    const frame = structuredClone(window.audioProbe.frame);
    frame.voices[0].looped = true;
    await preview.audition(frame);
    const started = preview.observation();
    preview.stop();
    const stopped = preview.observation();
    await preview.device.audioContext.suspend();
    await preview.device.unlockAudio();
    await preview.audition(frame);
    const resumed = preview.observation();
    preview.stop();
    await preview.device.audioContext.close();
    return { started, stopped, resumed, closed: preview.observation() };
  });
  assert.equal(stopped.started.voices, 1);
  assert.equal(stopped.stopped.voices, 0);
  assert.equal(stopped.resumed.voices, 1);
  assert.equal(stopped.resumed.audio_context, 'running');
  assert.equal(stopped.closed.audio_context, 'closed');
  assert.equal(stopped.closed.voices, 0);
  report.measurements.live_context = { playing, ended, ...stopped };
  report.checks.push('trusted gesture unlock and SHA256-verified real WAV decode');
  report.checks.push('natural completion, stop, context suspend/resume and teardown');
  assert.deepEqual(await page.evaluate(() => window.audioErrors), []);
  assert.deepEqual(errors, []);
  assert(!server.requests.some((request) => request.path.startsWith('/api/')));
  report.requests = server.requests;
  report.passed = true;
} catch (error) {
  report.error = error.stack || String(error);
  throw error;
} finally {
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  await browser?.close();
  await server.close();
}
console.log(JSON.stringify({ passed: report.passed, output, checks: report.checks }, null, 2));
