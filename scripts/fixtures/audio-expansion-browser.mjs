import { AudioDevice } from '/game-host-audio.js';
const check = (value, message) => {
  if (!value) throw new Error(message);
};
async function run() {
  const native = await (await fetch('/fixture.json')).json();
  check(native.ok, 'native fixture failed');
  async function render(frame, amplitude = 0.8) {
    const context = new OfflineAudioContext(1, 48000, 48000);
    const device = new AudioDevice();
    device.audioContext = context;
    device.masterGain = context.createGain();
    device.masterGain.connect(context.destination);
    const buffer = context.createBuffer(1, 96000, 48000),
      data = buffer.getChannelData(0);
    for (let i = 0; i < data.length; i++)
      data[i] = amplitude * Math.sin((2 * Math.PI * 2000 * i) / 48000);
    for (const voice of frame.voices) device.audioBuffers.set(voice.asset, buffer);
    device.updateListener(null, frame.listener);
    device.updateMixer(frame, new Set());
    const state = device.audioDeviceState();
    check(state.voices === frame.voices.length, 'device did not admit full fixture');
    const output = await context.startRendering();
    const channel = output.getChannelData(0);
    let sum = 0,
      peak = 0,
      crossings = 0;
    const first = 4800,
      last = 12000;
    for (let i = first; i < last; i++) {
      check(Number.isFinite(channel[i]), 'nonfinite DSP output');
      sum += channel[i] ** 2;
      peak = Math.max(peak, Math.abs(channel[i]));
      if (i > first && channel[i - 1] <= 0 && channel[i] > 0) crossings++;
    }
    const result = {
      rms: Math.sqrt(sum / (last - first)),
      peak,
      frequency: crossings / ((last - first) / 48000),
      device: state,
    };
    device.stopVoices();
    check(device.voices.size === 0, 'device nodes retained after stop');
    return result;
  }
  const metrics = {};
  for (const [name, frame] of Object.entries(native.result.device_frames))
    metrics[name] = await render(frame);
  check(Math.abs(metrics.plain.frequency - 2000) < 20, 'baseline oscillator frequency');
  check(Math.abs(metrics.fast.frequency - 4000) < 20, '2x pitch output');
  check(Math.abs(metrics.slow.frequency - 1000) < 20, '0.5x pitch output');
  check(metrics.lowpass.rms < metrics.plain.rms * 0.1, 'low-pass did not suppress2kHz');
  check(metrics.highpass.rms < metrics.plain.rms * 0.2, 'high-pass did not suppress2kHz');
  metrics.compressed_soft = await render(native.result.device_frames.compressed, 0.2);
  check(
    metrics.compressed.rms / metrics.compressed_soft.rms < 2,
    'compressor failed to reduce the 4:1 input dynamic range',
  );
  const initial = native.result.initial;
  const clear = native.result.samples.find((s) => s.mix.voices[0].occlusion_gain === 1).mix;
  const onlyVaried = (frame) => ({
    ...frame,
    voices: frame.voices.filter((v) => v.cue === 'varied'),
  });
  metrics.occluded = await render(onlyVaried(initial));
  metrics.unoccluded = await render(onlyVaried(clear));
  check(
    metrics.occluded.rms < metrics.unoccluded.rms * 0.8,
    'resolved occlusion did not reduce actual output',
  );
  check(metrics.occluded.device.audio_voices[0].dsp_nodes === 3, 'bounded full DSP chain missing');
  // Exercise the production stream scheduler across a real rendered chunk boundary.
  const streamContext = new OfflineAudioContext(1, 52800, 48000);
  const streamDevice = new AudioDevice();
  streamDevice.audioContext = streamContext;
  streamDevice.masterGain = streamContext.createGain();
  streamDevice.masterGain.connect(streamContext.destination);
  const manifest = 'f'.repeat(64),
    chunks = ['b'.repeat(64), 'c'.repeat(64)];
  streamDevice.audioStreams.set(manifest, {
    sample_rate: 48000,
    channels: 1,
    segments: chunks.map((asset) => ({ asset, frames: 48000 })),
  });
  for (let part = 0; part < 2; part++) {
    const buffer = streamContext.createBuffer(1, 48000, 48000),
      data = buffer.getChannelData(0);
    for (let i = 0; i < data.length; i++)
      data[i] = 0.8 * Math.sin((2 * Math.PI * (2000 + part * 1000) * i) / 48000);
    streamDevice.audioBuffers.set(chunks[part], buffer);
    streamDevice.audioInfo.set(chunks[part], { frames: 48000, sample_rate: 48000, channels: 1 });
  }
  const streamFrame = structuredClone(native.result.device_frames.fast);
  Object.assign(streamFrame.voices[0], {
    asset: manifest,
    duration_ticks: 120,
    position_fraction: 128,
  });
  streamDevice.updateMixer(streamFrame, new Set());
  const suspended = streamContext.suspend(0.25);
  const rendering = streamContext.startRendering();
  await suspended;
  streamFrame.voices[0].position_ticks = 30;
  streamDevice.updateMixer(streamFrame, new Set());
  await streamContext.resume();
  const streamOutput = (await rendering).getChannelData(0);
  const frequency = (first, last) => {
    let n = 0;
    for (let i = first + 1; i < last; i++) if (streamOutput[i - 1] <= 0 && streamOutput[i] > 0) n++;
    return n / ((last - first) / 48000);
  };
  metrics.stream = {
    first_frequency: frequency(4800, 12000),
    second_frequency: frequency(28800, 36000),
  };
  check(Math.abs(metrics.stream.first_frequency - 4000) < 20, 'pitched stream first chunk output');
  check(
    Math.abs(metrics.stream.second_frequency - 6000) < 20,
    'pitched stream boundary scheduling/output',
  );
  streamDevice.stopVoices();
  const report = {
    passed: true,
    scope:
      'Actual Chromium OfflineAudioContext output through production AudioDevice; no hardware latency or audible speaker assertion',
    metrics,
  };
  document.querySelector('pre').textContent = JSON.stringify(report, null, 2);
  return report;
}
window.ready = run();
