import init, { WasmSimulation } from '/pkg/engine_web.js';
import { AudioDevice } from '/game-host-audio.js';
await init();
const check = (value, message) => {
  if (!value) throw new Error(message);
};
const energy = (data, a, b) =>
  data.slice(Math.floor(a * 48000), Math.floor(b * 48000)).reduce((sum, v) => sum + v * v, 0);
function frequency(data, start, end) {
  let n = 0;
  for (let i = Math.floor(start * 48000) + 1; i < Math.floor(end * 48000); i++)
    if (data[i - 1] <= 0 && data[i] > 0) n++;
  return n / (end - start);
}
async function render(intent, { tone = true, impulse = false, room = false } = {}) {
  const context = new OfflineAudioContext(2, 144000, 48000),
    device = new AudioDevice();
  device.audioContext = context;
  device.masterGain = context.createGain();
  device.masterGain.connect(context.destination);
  const buffer = context.createBuffer(1, tone ? 48000 : 800, 48000),
    samples = buffer.getChannelData(0);
  if (tone)
    for (let i = 0; i < samples.length; i++)
      samples[i] = 0.2 * Math.sin((2 * Math.PI * 440 * i) / 48000);
  else samples[0] = 1;
  device.audioBuffers.set(intent.asset, buffer);
  if (impulse) {
    const ir = context.createBuffer(1, 4800, 48000);
    ir.getChannelData(0)[2400] = 0.75;
    device.audioBuffers.set(intent.dsp.reverb.impulse, ir);
  }
  if (intent.speed_q8 != null) {
    device.prepareStretch(intent);
    await Promise.all(device.stretchLoads.values());
  }
  device.updateMixer(
    { mixer: 'device-proof', clock: 0, paused: false, voices: [intent] },
    new Set(),
  );
  check(device.voices.size === 1, 'Device admission failed');
  const output = await context.startRendering(),
    data = output.getChannelData(0);
  check(data.every(Number.isFinite), 'Nonfinite device samples');
  const metrics = {
    frequency: frequency(data, 0.15, 0.4),
    first: energy(data, 0, 0.04),
    reflection: energy(data, 0.045, 0.08),
    tail: energy(data, 0.1, 0.3),
    late: energy(data, 1.2, 1.7),
    after: energy(data, 2.2, 2.8),
    peak: Math.max(...data.slice(0, 48000).map(Math.abs)),
  };
  device.stopVoices();
  check(device.voices.size === 0 && device.reverbTails.size === 0, 'Graph leak');
  return metrics;
}
document.querySelector('#run').onclick = async () => {
  const report = document.querySelector('#report');
  report.textContent = 'Rendering expanded audio…';
  try {
    const fixture = await (await fetch('/audio-complete-data.json')).json();
    const metrics = {},
      base = {
        ...fixture.initial.voices.find((v) => v.cue === 'fast'),
        position_ticks: 0,
        position_fraction: 0,
        duration_ticks: 60,
        pitch_q8: 256,
        speed_q8: null,
        dsp: {},
        gain: 1,
        looped: false,
        spatial: null,
        position: null,
      };
    metrics.slow = await render({ ...base, speed_q8: 128 });
    metrics.fast = await render({ ...base, speed_q8: 512 });
    metrics.pitched = await render({ ...base, pitch_q8: 512, speed_q8: 256 });
    check(
      Math.abs(metrics.slow.frequency - 440) < 12 && Math.abs(metrics.fast.frequency - 440) < 12,
      'Speed changed pitch',
    );
    check(Math.abs(metrics.pitched.frequency - 880) < 24, 'Independent pitch incorrect');
    check(
      metrics.slow.late > 10 && metrics.fast.late === 0 && metrics.pitched.late === 0,
      'Independent duration incorrect',
    );
    const imported = fixture.initial.voices.find((v) => v.cue === 'fast').dsp;
    metrics.impulse = await render(
      {
        ...base,
        duration_ticks: 1,
        dsp: { ...imported, reverb: { ...imported.reverb, wet: 1, pre_delay_seconds: 0 } },
      },
      { tone: false, impulse: true },
    );
    check(
      metrics.impulse.first < 1e-10 &&
        metrics.impulse.reflection > 0.1 &&
        metrics.impulse.tail < 1e-10,
      'Imported impulse timing incorrect',
    );
    const room = fixture.initial.voices.find((v) => v.room);
    metrics.room = await render(
      {
        ...base,
        duration_ticks: 1,
        room: room.room,
        dsp: { reverb: { ...room.dsp.reverb, wet: 1 } },
      },
      { tone: false, room: true },
    );
    check(metrics.room.tail > 1e-8 && metrics.room.after < 1e-10, 'Room tail missing or unbounded');
    metrics.codecs = [];
    for (const codec of ['mp3', 'aac', 'opus']) {
      const bytes = new Uint8Array(await (await fetch(`/tone.${codec}`)).arrayBuffer());
      const metadata = JSON.parse(WasmSimulation.inspect_audio_asset(bytes));
      const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
        .map((v) => v.toString(16).padStart(2, '0'))
        .join('');
      const context = new OfflineAudioContext(2, 24000, 48000),
        device = new AudioDevice({
          assetUrl: () => `/tone.${codec}`,
          inspectAudio: (b) => JSON.parse(WasmSimulation.inspect_audio_asset(b)),
          decodeCompressed: (b) => WasmSimulation.decode_compressed_audio(b),
        });
      device.audioContext = context;
      device.masterGain = context.createGain();
      device.masterGain.connect(context.destination);
      await device.loadAudio(digest);
      device.updateMixer(
        {
          mixer: codec,
          clock: 0,
          paused: false,
          voices: [{ ...base, asset: digest, duration_ticks: 14 }],
        },
        new Set(),
      );
      check(device.voices.size === 1, `${codec} admission failed`);
      const result = await context.startRendering(),
        data = result.getChannelData(0);
      const hz = frequency(data, 0.06, 0.18);
      check(
        Math.abs(hz - 440) < 20 && energy(data, 0.06, 0.18) > 0.5,
        `${codec} decoded silence/wrong tone`,
      );
      metrics.codecs.push({ codec, metadata, frequency: hz, energy: energy(data, 0.06, 0.18) });
      device.stopVoices();
    }
    report.textContent = JSON.stringify(
      {
        passed: true,
        scope:
          'Real OfflineAudioContext through production AudioDevice: imported IR, room response, independent pitch/duration, shared MP3/AAC/Opus decoding',
        metrics,
      },
      null,
      2,
    );
  } catch (error) {
    report.textContent = JSON.stringify(
      { passed: false, error: String(error.stack || error) },
      null,
      2,
    );
  }
};
