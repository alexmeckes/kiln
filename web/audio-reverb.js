// Finite, deterministic device impulse: no Math.random or gameplay sampler.
// Convolver buffers must match the context rate. At192kHz each stereo buffer is
// bounded to3,225,600 bytes; eight active plus eight tails stay below50MiB.
export function createReverb(context, config, importedImpulse = null, room = null) {
  const { wet, decay_seconds: decay, pre_delay_seconds: preDelay, damping, seed } = config;
  if (
    ![wet, decay, preDelay, damping].every(Number.isFinite) ||
    wet < 0 ||
    wet > 1 ||
    decay < 0.05 ||
    decay > 2 ||
    preDelay < 0 ||
    preDelay > 0.1 ||
    damping < 0 ||
    damping > 1 ||
    !Number.isInteger(seed) ||
    seed < 0 ||
    seed > 0xffffffff
  )
    throw new Error('Invalid bounded reverb intent');
  const nodes = [];
  try {
    const rate = context.sampleRate,
      delay = Math.round(preDelay * rate),
      length =
        config.impulse && importedImpulse
          ? Math.ceil((importedImpulse.length * rate) / importedImpulse.sampleRate)
          : Math.ceil(decay * rate);
    if (!Number.isFinite(rate) || rate < 8000 || rate > 192000)
      throw new Error('Reverb supports device rates8..192kHz');
    if (
      config.impulse &&
      (!importedImpulse ||
        importedImpulse.numberOfChannels < 1 ||
        importedImpulse.numberOfChannels > 2 ||
        importedImpulse.length / importedImpulse.sampleRate > 2 ||
        Math.fround(decay) !== Math.fround(0.8) ||
        damping !== 0.5 ||
        seed !== 0)
    )
      throw new Error('Invalid imported impulse or nondefault generator settings');
    const reflections = room?.reflections || [];
    if (
      reflections.length > 6 ||
      reflections.some(
        (r) =>
          !Number.isFinite(r.delay_seconds) ||
          r.delay_seconds < 0 ||
          r.delay_seconds > 1 ||
          !Number.isFinite(r.gain) ||
          r.gain < 0 ||
          r.gain > 1 / 6 + 1e-6,
      )
    )
      throw new Error('Invalid bounded room reflections');
    const frames = Math.max(
      delay + length,
      ...reflections.map((r) => Math.round(r.delay_seconds * rate) + 1),
    );
    const impulse = context.createBuffer(2, frames, rate);
    for (let channel = 0; channel < 2; channel++) {
      const data = impulse.getChannelData(channel);
      if (config.impulse) {
        const source = importedImpulse.getChannelData(
          Math.min(channel, importedImpulse.numberOfChannels - 1),
        );
        for (let i = 0; i < length; i++) {
          const position = (i * importedImpulse.sampleRate) / rate,
            index = Math.floor(position),
            fraction = position - index;
          const a = source[Math.min(index, source.length - 1)],
            b = source[Math.min(index + 1, source.length - 1)];
          const value = a + (b - a) * fraction;
          if (!Number.isFinite(value)) throw new Error('Nonfinite impulse samples');
          data[delay + i] = value;
        }
        continue;
      }

      let state = (seed ^ Math.imul(channel + 1, 0x9e3779b9)) >>> 0,
        smooth = 0;
      for (let i = 0; i < length; i++) {
        state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
        const noise = state / 2147483648 - 1;
        smooth += (noise - smooth) * (1 - damping * 0.95);
        // -60dB amplitude at authored decay; zero beyond this finite impulse.
        data[delay + i] = smooth * Math.exp((-6.907755 * i) / length) * Math.sqrt(12 / length);
      }
    }
    for (const reflection of reflections) {
      const index = Math.round(reflection.delay_seconds * rate);
      for (let channel = 0; channel < 2; channel++)
        impulse.getChannelData(channel)[index] += reflection.gain;
    }
    const input = context.createGain();
    nodes.push(input);
    const dry = context.createGain();
    nodes.push(dry);
    const convolver = context.createConvolver();
    nodes.push(convolver);
    const wetGain = context.createGain();
    nodes.push(wetGain);
    const output = context.createGain();
    nodes.push(output);
    dry.gain.setValueAtTime(1 - wet, context.currentTime);
    wetGain.gain.setValueAtTime(wet, context.currentTime);
    convolver.normalize = false;
    convolver.buffer = impulse;
    input.connect(dry);
    dry.connect(output);
    input.connect(convolver);
    convolver.connect(wetGain);
    wetGain.connect(output);
    return {
      input,
      output,
      nodes,
      convolver,
      dry,
      wetGain,
      signature: roomSignature(config, room),
      duration: frames / rate + 0.01,
    };
  } catch (error) {
    for (const node of nodes) node.disconnect();
    throw error;
  }
}

function roomSignature(config, room) {
  return JSON.stringify([config, room]);
}
// Room changes replace only the finite impulse; source phase and topology survive.
// The old device convolution history is deliberately not checkpoint authority.
export function updateRoomReverb(context, reverb, intent) {
  if (!intent.spatial?.room_mask || !reverb) return;
  const signature = roomSignature(intent.dsp.reverb, intent.room ?? null);
  if (signature === reverb.signature) return;
  const candidate = createReverb(context, intent.dsp.reverb, null, intent.room);
  try {
    reverb.convolver.buffer = candidate.convolver.buffer;
    reverb.dry.gain.setValueAtTime(1 - intent.dsp.reverb.wet, context.currentTime);
    reverb.wetGain.gain.setValueAtTime(intent.dsp.reverb.wet, context.currentTime);
    reverb.signature = signature;
    reverb.duration = candidate.duration;
  } finally {
    for (const node of candidate.nodes) node.disconnect();
  }
}
