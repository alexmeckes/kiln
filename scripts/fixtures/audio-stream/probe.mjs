import init, { WasmSimulation } from '/pkg/engine_web.js';
import { AudioDevice } from '/game-host-audio.js';
const check = (condition, message) => {
  if (!condition) throw new Error(message);
};
window.ready = (async () => {
  await init();
  const source = await (await fetch('/world.json')).text();
  const flac = new Uint8Array(await (await fetch('/tone.flac')).arrayBuffer());
  const metadata = JSON.parse(WasmSimulation.inspect_audio_asset(flac));
  const decodedSamples = WasmSimulation.decode_flac_audio(flac);
  const pcm = Array.from(
    new Uint32Array(decodedSamples.buffer, decodedSamples.byteOffset, decodedSamples.length),
  );
  const sim = new WasmSimulation(source, 17);
  sim.action_step(30, '{"actions":{}}');
  const context = new OfflineAudioContext(1, 48000 * 10, 48000);
  const device = new AudioDevice({
    inspectAudio: (bytes) => JSON.parse(WasmSimulation.inspect_audio_asset(bytes)),
    decodeFlac: (bytes) => WasmSimulation.decode_flac_audio(bytes),
  });
  device.audioContext = context;
  device.masterGain = context.createGain();
  device.masterGain.connect(context.destination);
  let snapshot = JSON.parse(sim.game_host_state_json());
  const frame = snapshot.audio_mix;
  const asset = frame.voices[0].asset;
  await device.loadAudio(asset);
  check(device.audioBuffers.size === 0, 'Loading a manifest eagerly decodes the entire track');
  async function prepare() {
    for (let i = 0; i < 8; i++) {
      const voice = device.voices.get(`mixer:${frame.mixer}:1`);
      const intent = voice
        ? { ...frame.voices[0], position_ticks: voice.nextPosition * 60 }
        : frame.voices[0];
      if (device.streamReady(intent)) return;
      await Promise.allSettled([...device.audioLoads.values()]);
    }
    throw new Error('Stream never became ready');
  }
  await prepare();
  device.updateMixer(frame, new Set());
  device.lastMix = frame;
  check(device.voices.size === 1, 'Music not started');
  const first = [...device.voices.values()][0];
  for (const edge of [5, 6, 5, 6]) {
    const status = JSON.parse(sim.session_status_json());
    sim.prepare_transition(
      `ad000000-0000-4000-8000-${String(edge).padStart(12, '0')}`,
      status.epoch,
    );
    const candidate = sim.take_prepared(JSON.parse(sim.session_status_json()).epoch);
    sim.activate_prepared(candidate);
    snapshot = JSON.parse(sim.game_host_state_json());
    device.transitionAudio(snapshot);
    check([...device.voices.values()][0] === first, 'Persistent world music replaced its graph');
    sim.action_step(1, '{"actions":{}}');
    snapshot = JSON.parse(sim.game_host_state_json());
    device.lastMix = snapshot.audio_mix;
  }
  const final_state = JSON.parse(sim.state_json());
  const restored = sim.saved_candidate(sim.save_game('audio'));
  restored.action_step(7, '{"actions":{}}');
  sim.action_step(7, '{"actions":{}}');
  check(restored.state_json() === sim.state_json(), 'Save continuation diverged');
  const continued = JSON.parse(sim.state_json());
  restored.free();
  sim.free();
  // Offline Web Audio executes the actual source nodes. Scheduled suspensions
  // let the host load lookahead windows without deriving simulation from sound.
  let peakBytes = 0;
  const suspensions = [];
  for (let time = 0.25; time < 10; time += 0.25) {
    suspensions.push(
      context.suspend(time).then(async () => {
        device.streamWanted.clear();
        await prepare();
        device.updateMixer(frame, new Set());
        device.trimStreamBuffers();
        peakBytes = Math.max(peakBytes, device.audioBytes);
        check(device.audioBytes < 8 * 24000 * 4, 'Retained the entire streamed track');
        await context.resume();
      }),
    );
  }
  const output = await context.startRendering();
  await Promise.all(suspensions);
  const samples = output.getChannelData(0);
  const rms = [];
  for (let second = 1; second < 10; second++) {
    // Check 20ms across each expected device chunk boundary, not only centers.
    let sum = 0;
    const boundary = Math.round((second - 0.5 + 0.02) * 48000);
    for (let i = boundary - 480; i < boundary + 480; i++) sum += samples[i] ** 2;
    rms.push(Math.sqrt(sum / 960));
  }
  check(
    rms.every((value) => value > 0.05 && value < 0.11),
    `Silent/discontinuous chunk boundary: ${rms}`,
  );
  const state = device.audioDeviceState();
  device.resetAudio();
  check(device.voices.size === 0, 'Reset retained nodes');
  return {
    metadata,
    pcm,
    final_state,
    continued,
    peak_bytes: peakBytes,
    boundary_rms: rms,
    device: state,
  };
})();
