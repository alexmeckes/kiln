// Bounded device-only WSOLA. Logical phase comes exclusively from Rust.
// Work at <=24kHz, <=5 source seconds and <=4x expansion. Both stereo channels
// use one alignment chosen from the higher-energy channel, preserving relative phase.
export function stretchKey(intent) {
  return `${intent.asset}:${intent.duration_ticks}:${intent.pitch_q8 ?? 256}:${intent.speed_q8}`;
}
export function stretchFactor(intent) {
  return intent.speed_q8 == null ? 1 : (intent.pitch_q8 ?? 256) / intent.speed_q8;
}
export function stretchBytes(buffer, intent) {
  return (
    Math.ceil(
      Math.min(buffer.duration, intent.duration_ticks / 60) *
        Math.min(buffer.sampleRate, 24000) *
        stretchFactor(intent),
    ) *
    buffer.numberOfChannels *
    4
  );
}
export async function stretchBuffer(context, buffer, intent, canceled = () => false) {
  const factor = stretchFactor(intent),
    duration = intent.duration_ticks / 60;
  if (
    !Number.isFinite(factor) ||
    factor < 0.25 ||
    factor > 4 ||
    duration <= 0 ||
    duration > 5 ||
    ![1, 2].includes(buffer.numberOfChannels)
  )
    throw new Error('Independent speed needs mono/stereo clips<=5s and stretch0.25..4');
  const rate = Math.min(buffer.sampleRate, 24000);
  if (!Number.isFinite(rate) || rate < 8000) throw new Error('Invalid stretch sample rate');
  const length = Math.floor(Math.min(buffer.duration, duration) * rate);
  if (length < 32) throw new Error('Stretch clip is too short');
  const input = Array.from({ length: buffer.numberOfChannels }, (_, channel) => {
    const original = buffer.getChannelData(channel),
      result = new Float32Array(length);
    for (let i = 0; i < length; i++) {
      const position = (i * buffer.sampleRate) / rate,
        index = Math.floor(position),
        fraction = position - index;
      result[i] =
        original[index] +
        (original[Math.min(index + 1, original.length - 1)] - original[index]) * fraction;
      if (!Number.isFinite(result[i])) throw new Error('Nonfinite stretch sample');
    }
    return result;
  });
  const frames = Math.ceil(length * factor),
    output = context.createBuffer(input.length, frames, rate);
  const window = Math.min(512, 2 ** Math.floor(Math.log2(length))),
    hop = window / 4,
    search = Math.min(64, hop);
  const weights = new Float32Array(frames);
  const channels = input.map((_, c) => output.getChannelData(c));
  const energy = input.map((channel) => channel.reduce((sum, value) => sum + value * value, 0));
  const reference = input[energy.length === 2 && energy[1] > energy[0] ? 1 : 0];
  let previous = 0,
    operations = 0,
    block = 0;
  for (let out = 0; out < frames; out += hop) {
    if (block++ % 32 === 0) {
      await new Promise((resolve) => setTimeout(resolve, 0));
      if (canceled()) throw new Error('Stretch canceled');
    }
    const expected = Math.min(length - window, Math.round(out / factor));
    let selected = expected;
    if (out > 0 && out + window < frames) {
      let best = -Infinity;
      for (
        let candidate = Math.max(0, expected - search);
        candidate <= Math.min(length - window, expected + search);
        candidate += 4
      ) {
        let dot = 0,
          a2 = 0,
          b2 = 0;
        for (let i = 0; i < window - hop; i += 8) {
          const a = reference[Math.min(length - 1, previous + hop + i)];
          const b = reference[candidate + i];
          dot += a * b;
          a2 += a * a;
          b2 += b * b;
          operations++;
        }
        const score = dot / Math.sqrt(Math.max(1e-20, a2 * b2));
        if (score > best) {
          best = score;
          selected = candidate;
        }
      }
    }
    if (operations > 12000000) throw new Error('Stretch work bound exceeded');
    for (let i = 0; i < window && out + i < frames; i++) {
      // Positive half-sample Hann prevents zero-weight endpoint holes.
      const weight = 0.5 - 0.5 * Math.cos((2 * Math.PI * (i + 0.5)) / window);
      weights[out + i] += weight;
      for (let c = 0; c < input.length; c++)
        channels[c][out + i] += input[c][Math.min(length - 1, selected + i)] * weight;
    }
    previous = selected;
  }
  for (let i = 0; i < frames; i++) for (const channel of channels) channel[i] /= weights[i];
  return output;
}
