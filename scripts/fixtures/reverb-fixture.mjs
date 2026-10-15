import { AudioDevice } from './game-host-audio.js';
const report = document.querySelector('#report'),
  button = document.querySelector('#run');
const check = (v, message) => {
  if (!v) throw new Error(message);
};
async function render(frame, cutAt = null) {
  const context = new OfflineAudioContext(2, 60000, 48000),
    device = new AudioDevice();
  device.audioContext = context;
  device.masterGain = context.createGain();
  device.masterGain.connect(context.destination);
  const buffer = context.createBuffer(1, 800, 48000);
  buffer.getChannelData(0)[0] = 1;
  for (const intent of frame.voices) device.audioBuffers.set(intent.asset, buffer);
  device.updateMixer(frame, new Set());
  check(device.voices.size === 1, 'Cue was not admitted');
  const state = device.audioDeviceState();
  let cut;
  if (cutAt !== null)
    cut = context.suspend(cutAt).then(() => {
      device.stopVoices();
      return context.resume();
    });
  const output = await context.startRendering();
  if (cut) await cut;
  const data = output.getChannelData(0);
  const energy = (a, b) => {
    let sum = 0;
    for (let i = Math.floor(a * 48000); i < Math.floor(b * 48000); i++) {
      check(Number.isFinite(data[i]), 'Nonfinite output');
      sum += data[i] * data[i];
    }
    return sum;
  };
  const metrics = {
    head: energy(0, 0.03),
    early: energy(0.045, 0.1),
    late: energy(0.1, 0.3),
    after: energy(0.95, 1.2),
    energy: energy(0, 1.2),
    state,
  };
  device.stopVoices();
  check(device.reverbTails.size === 0 && device.voices.size === 0, 'Stop leaked device graphs');
  return metrics;
}
button.onclick = async () => {
  button.disabled = true;
  report.textContent = 'Rendering actual reverb impulse responses…';
  try {
    const fixture = await (await fetch('./native.json')).json();
    const metrics = {};
    for (const [name, frame] of Object.entries(fixture.frames)) metrics[name] = await render(frame);
    metrics.cut = await render(fixture.frames.wet, 0.08);
    check(metrics.dry.late === 0, 'Dry source has a tail');
    check(metrics.wet.head < 1e-12, 'Predelay leaked early audio');
    check(metrics.wet.late > 1e-7, 'Wet reverb has no post-source output');
    check(metrics.wet.after < 1e-12, 'Finite impulse exceeded duration');
    check(metrics.short.late < metrics.wet.late * 0.1, 'Short decay did not reduce late energy');
    check(
      metrics.damped.energy < metrics.wet.energy * 0.2,
      'Damping did not reduce high-frequency noise',
    );
    check(
      Math.abs(metrics.bypass.energy - metrics.dry.energy) < 1e-6,
      'Zero wet altered dry output',
    );
    check(metrics.cut.late === 0, 'Explicit stop did not silence tail');
    report.textContent = JSON.stringify(
      { passed: true, device: 'real OfflineAudioContext through production AudioDevice', metrics },
      null,
      2,
    );
  } catch (error) {
    report.textContent = JSON.stringify(
      { passed: false, error: String(error.stack || error) },
      null,
      2,
    );
  } finally {
    button.disabled = false;
  }
};
