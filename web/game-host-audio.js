// Browser audio is a device adapter: Rust owns cues, admission, envelopes and clocks.
// Device callbacks release nodes; they never dispatch actions or change simulation.
const TICKS_PER_SECOND = 60;
const MAX_DEVICE_VOICES = 64;
const MAX_CONCURRENT_LOADS = 4;
const MAX_AUDIO_DIAGNOSTICS = 32;
const MAX_SOUND_BYTES = 32 * 1024 * 1024;
const MAX_CACHE_BYTES = 128 * 1024 * 1024;
const MUSIC_START_LEAD_SECONDS = 0.02;

export class AudioDevice {
  constructor({ onError = () => {}, assetUrl = (id) => `./assets/${id}` } = {}) {
    this.onAudioError = onError;
    this.assetUrl = assetUrl;
    this.audioBuffers = new Map();
    this.audioLoads = new Map();
    this.audioFetches = new Map();
    this.audioFailures = new Set();
    // Includes reservations for in-flight decodes, even after their generation retires.
    this.audioBytes = 0;
    this.generation = 0;
    this.voices = new Map();
    this.audioContext = null;
    this.audioEnabled = true;
    this.masterGain = null;
    this.lastTick = -1;
    this.audioStarted = false;
    this.listenerPosition = [0, 0, 0];
    this.audioDiagnostics = new Map();
    this.endedVoices = new Map();
  }
  configureAudio(scene, extraAssets = []) {
    this.generation++;
    for (const controller of this.audioFetches.values()) controller.abort();
    const retainedAudio = new Set(extraAssets);
    for (const entity of Object.values(scene.entities)) {
      const source = entity.components['engine.audio_source@1'];
      if (source) retainedAudio.add(source.asset);
      const mixer = entity.components['engine.audio_mixer@1'];
      for (const cue of Object.values(mixer?.cues || {})) {
        for (const variant of cue.variants) retainedAudio.add(variant.asset);
      }
    }
    for (const [id, buffer] of this.audioBuffers) {
      if (!retainedAudio.has(id)) {
        this.audioBytes -= decodedBufferBytes(buffer);
        this.audioBuffers.delete(id);
      }
    }
    this.stopVoices();
    this.lastTick = -1;
    this.audioFailures.clear();
    this.audioDiagnostics.clear();
  }
  resetAudio() {
    this.generation++;
    for (const controller of this.audioFetches.values()) controller.abort();
    this.stopVoices();
    this.lastTick = -1;
  }
  audioDeviceState() {
    return {
      generation: this.generation,
      voices: this.voices.size,
      audio_buffers: this.audioBuffers.size,
      audio_bytes: this.audioBytes,
      audio_loads: this.audioLoads.size,
      audio_context: this.audioContext?.state || 'locked',
      audio_diagnostics: [...this.audioDiagnostics.values()].map((entry) => ({ ...entry })),
      audio_voices: [...this.voices.entries()].map(([id, voice]) => ({
        id,
        bus: voice.bus || null,
        asset: voice.asset,
        gain: voice.gain.gain.value,
        ended: false,
      })),
    };
  }
  reportAudio(code, message, detail = '') {
    const key = `${code}:${detail}`;
    const previous = this.audioDiagnostics.get(key);
    if (previous) {
      previous.count++;
      return;
    }
    // Device errors are bounded evidence, not a second gameplay event stream.
    if (this.audioDiagnostics.size >= MAX_AUDIO_DIAGNOSTICS)
      this.audioDiagnostics.delete(this.audioDiagnostics.keys().next().value);
    this.audioDiagnostics.set(key, { code, message, detail, count: 1 });
    this.onAudioError(new Error(message));
  }
  requestAudio(id) {
    if (
      !this.audioBuffers.has(id) &&
      !this.audioFailures.has(id) &&
      !this.audioLoads.has(id) &&
      this.audioLoads.size < MAX_CONCURRENT_LOADS
    ) {
      this.loadAudio(id).catch((error) => this.reportAudio('asset_failed', error.message, id));
    }
  }
  async unlockAudio() {
    if (!this.audioEnabled) return;
    if (!this.audioContext) {
      const Context = window.AudioContext || window.webkitAudioContext;
      if (!Context) throw new Error('Web Audio is unavailable in this browser');
      this.audioContext = new Context();
      this.masterGain = this.audioContext.createGain();
      this.masterGain.connect(this.audioContext.destination);
    }
    if (this.audioContext.state === 'suspended') await this.audioContext.resume();
    this.audioStarted = this.audioContext.state === 'running';
  }
  async loadAudio(id) {
    if (this.audioBuffers.has(id)) return this.audioBuffers.get(id);
    if (!this.audioContext) return null;
    const generation = this.generation;
    if (this.audioLoads.has(id)) {
      await this.audioLoads.get(id).catch(() => {});
      if (generation !== this.generation) return null;
      // A previous world's decode may finish as null. The current audition must
      // request its own bytes instead of silently playing an empty frozen frame.
      return this.loadAudio(id);
    }
    if (this.audioFailures.has(id)) return null;
    if (this.audioLoads.size >= MAX_CONCURRENT_LOADS)
      throw new Error('Audio decode limit of 4 concurrent loads reached');
    const controller = new AbortController();
    this.audioFetches.set(id, controller);
    const pending = (async () => {
      const response = await fetch(this.assetUrl(id), { signal: controller.signal });
      if (!response.ok) throw new Error(`Audio ${id.slice(0, 12)} failed to load`);
      const bytes = await boundedBody(response, MAX_SOUND_BYTES);
      if (!globalThis.crypto?.subtle)
        throw new Error('Asset integrity verification requires HTTPS or localhost');
      const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
      const digestHex = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
      if (digestHex !== id)
        throw new Error(`Audio ${id.slice(0, 12)} failed its SHA256 integrity check`);
      if (generation !== this.generation) return null;
      // Only PCM/float WAV is part of the asset contract. Bound allocation before decode.
      const reservedBytes = wavDecodedBytes(bytes);
      if (reservedBytes > MAX_SOUND_BYTES) throw new Error('Decoded sound exceeds 32 MiB');
      if (this.audioBytes + reservedBytes > MAX_CACHE_BYTES)
        throw new Error('Decoded audio cache exceeds 128 MiB; shorten or remove sounds');
      this.audioBytes += reservedBytes;
      try {
        const audio = await this.audioContext.decodeAudioData(bytes);
        const decodedBytes = decodedBufferBytes(audio);
        if (
          decodedBytes > MAX_SOUND_BYTES ||
          this.audioBytes - reservedBytes + decodedBytes > MAX_CACHE_BYTES
        )
          throw new Error('Decoded audio exceeds the cache budget');
        if (generation !== this.generation) {
          this.audioBytes -= reservedBytes;
          return null;
        }
        this.audioBytes += decodedBytes - reservedBytes;
        this.audioBuffers.set(id, audio);
        return audio;
      } catch (error) {
        this.audioBytes -= reservedBytes;
        throw error;
      }
    })();
    this.audioLoads.set(id, pending);
    try {
      return await pending;
    } catch (error) {
      if (generation !== this.generation) return null;
      this.audioFailures.add(id);
      throw error;
    } finally {
      if (this.audioLoads.get(id) === pending) this.audioLoads.delete(id);
      if (this.audioFetches.get(id) === controller) this.audioFetches.delete(id);
    }
  }
  stopVoice(id) {
    const voice = this.voices.get(id);
    if (!voice) return;
    this.voices.delete(id);
    voice.source.onended = null;
    try {
      voice.source.stop();
    } catch {}
    disconnectVoice(voice);
  }
  trackVoice(id, voice) {
    this.voices.set(id, voice);
    voice.source.onended = () => {
      // A replaced node must never retire its successor or mark it completed.
      if (this.voices.get(id) !== voice) return;
      disconnectVoice(voice);
      this.voices.delete(id);
      this.endedVoices.set(id, voice.token);
    };
  }
  stopVoices() {
    for (const id of [...this.voices.keys()]) this.stopVoice(id);
    this.endedVoices.clear();
  }
  updateAudio(snapshot, options = {}) {
    try {
      this.renderAudio(snapshot, options);
    } catch (error) {
      this.stopVoices();
      this.reportAudio('device_failed', error?.message || String(error));
    }
  }
  renderAudio(snapshot, { running = false, playing = false, camera = null } = {}) {
    if (!playing) {
      this.stopVoices();
      return;
    }
    if (snapshot.tick < this.lastTick) this.stopVoices();
    this.lastTick = snapshot.tick;
    if (
      !running ||
      !this.audioEnabled ||
      !this.audioContext ||
      this.audioContext.state !== 'running'
    ) {
      this.stopVoices();
      return;
    }
    const alive = new Set();
    if (snapshot.audio_mix_error) this.reportAudio('projection_failed', snapshot.audio_mix_error);
    // Retire absent voices before admitting new ones, so a completed sound never
    // consumes the device budget for its replacement during this frame.
    const mixer = snapshot.audio_mix;
    const expected = new Set(
      !mixer?.paused ? (mixer?.voices || []).map((voice) => mixerVoiceKey(mixer, voice)) : [],
    );
    for (const [id, entity] of Object.entries(snapshot.scene.entities)) {
      if (
        entity.components['engine.audio_source@1'] &&
        entity.components['engine.audio_state@1']?.playing
      )
        expected.add(id);
    }
    for (const id of this.voices.keys()) if (!expected.has(id)) this.stopVoice(id);
    for (const id of this.endedVoices.keys()) if (!expected.has(id)) this.endedVoices.delete(id);
    this.updateListener(camera);
    this.updateMixer(mixer, alive);
    this.updateLegacySources(snapshot, alive);
    for (const id of [...this.voices.keys()]) if (!alive.has(id)) this.stopVoice(id);
  }
  updateListener(camera) {
    const listener = this.audioContext.listener;
    const { eye, forward, up } = cameraListener(camera || {});
    const time = this.audioContext.currentTime;
    this.listenerPosition = eye;
    setAudioPosition(listener, eye, time);
    if (listener.forwardX) {
      [listener.forwardX, listener.forwardY, listener.forwardZ].forEach((param, index) =>
        param.setValueAtTime(forward[index], time),
      );
      [listener.upX, listener.upY, listener.upZ].forEach((param, index) =>
        param.setValueAtTime(up[index], time),
      );
    } else listener.setOrientation?.(...forward, ...up);
  }
  updateLegacySources(snapshot, alive) {
    const poses = new Map(snapshot.entities.map((entity) => [entity.id, entity]));
    for (const [id, entity] of Object.entries(snapshot.scene.entities)) {
      const source = entity.components['engine.audio_source@1'],
        transport = entity.components['engine.audio_state@1'];
      if (!source || !transport?.playing) continue;
      alive.add(id);
      const token = `${source.asset}:${transport.generation}:${source.looped}:${source.spatial}`;
      let voice = this.voices.get(id);
      if (voice && voice.token !== token) {
        this.stopVoice(id);
        voice = null;
      }
      if (!voice) {
        const buffer = this.audioBuffers.get(source.asset);
        if (!buffer) {
          this.requestAudio(source.asset);
          continue;
        }
        if (this.endedVoices.get(id) === token) continue;
        const offset = transport.position_ticks / TICKS_PER_SECOND;
        if (!source.looped && offset >= buffer.duration) continue;
        if (this.voices.size >= MAX_DEVICE_VOICES) {
          this.reportAudio('device_voice_limit', 'Browser audio device limit of 64 voices reached');
          continue;
        }
        const audio = this.audioContext.createBufferSource(),
          gain = this.audioContext.createGain();
        audio.buffer = buffer;
        audio.loop = source.looped;
        audio.connect(gain);
        let panner = null;
        if (source.spatial) {
          panner = this.audioContext.createPanner();
          panner.panningModel = 'HRTF';
          panner.distanceModel = 'inverse';
          panner.refDistance = 1;
          panner.maxDistance = 10000;
          gain.connect(panner);
          panner.connect(this.masterGain);
        } else gain.connect(this.masterGain);
        voice = { source: audio, gain, panner, token, asset: source.asset };
        this.trackVoice(id, voice);
        audio.start(0, source.looped ? offset % buffer.duration : offset);
      }
      voice.gain.gain.setValueAtTime(source.gain, this.audioContext.currentTime);
      if (voice.panner)
        setAudioPosition(
          voice.panner,
          poses.get(id)?.translation || [0, 0, 0],
          this.audioContext.currentTime,
        );
    }
  }
  updateMixer(frame, alive) {
    if (!frame || frame.paused) return;
    const context = this.audioContext;
    const music = frame.voices.filter((voice) => voice.music_layer != null);
    const effects = frame.voices.filter((voice) => voice.music_layer == null);
    // Replacements relinquish their old slots before the group capacity check.
    // Unchanged active voices (including music) keep their nodes and phase.
    for (const intent of frame.voices) {
      const id = mixerVoiceKey(frame, intent);
      const voice = this.voices.get(id);
      if (voice && voice.token !== mixerVoiceToken(intent)) this.stopVoice(id);
    }
    // Music is admitted as a group: both asynchronous asset readiness and the
    // shared legacy/mixer device bound must permit every missing stem. Schedule
    // it before effects so array order cannot spend those reserved slots first.
    const musicAssetsReady = music.every((voice) => {
      const buffer = this.audioBuffers.get(voice.asset);
      return (
        buffer &&
        buffer.duration + 1 / context.sampleRate >= voice.duration_ticks / TICKS_PER_SECOND
      );
    });
    const missingMusic = music.filter(
      (voice) => !this.voices.has(mixerVoiceKey(frame, voice)),
    ).length;
    const musicCapacityReady = missingMusic <= MAX_DEVICE_VOICES - this.voices.size;
    const musicReady = musicAssetsReady && musicCapacityReady;
    if (musicAssetsReady && !musicCapacityReady)
      this.reportAudio('device_voice_limit', 'Browser audio device limit of 64 voices reached');
    const sampleTime = context.currentTime;
    // Schedule new music a little ahead of the device clock so constructing the
    // graph does not clamp each stem's start to a different already-past time.
    // This is device latency only; it never changes the logical transport.
    const musicStartTime = sampleTime + MUSIC_START_LEAD_SECONDS;
    for (const intent of [...music, ...effects]) {
      const startTime = intent.music_layer != null ? musicStartTime : sampleTime;
      const id = mixerVoiceKey(frame, intent);
      const deviceGain = mixerDeviceGain(intent, this.listenerPosition);
      alive.add(id);
      const token = mixerVoiceToken(intent);
      let voice = this.voices.get(id);
      if (!voice) {
        const buffer = this.audioBuffers.get(intent.asset);
        this.requestAudio(intent.asset);
        if (!buffer) continue;
        if (this.endedVoices.get(id) === token) continue;
        const duration = intent.duration_ticks / TICKS_PER_SECOND;
        const offset = intent.position_ticks / TICKS_PER_SECOND;
        if (this.voices.size >= MAX_DEVICE_VOICES) {
          this.reportAudio('device_voice_limit', 'Browser audio device limit of 64 voices reached');
          continue;
        }
        // A shorter looping file would silently change an authored music period.
        // Refuse that device voice and report it; never revise the simulation clock.
        if (intent.looped && buffer.duration + 1 / context.sampleRate < duration) {
          this.reportAudio(
            'duration_mismatch',
            `Audio ${intent.asset.slice(0, 12)} is shorter than its authored loop`,
            intent.asset,
          );
          continue;
        }
        if (intent.music_layer != null && !musicReady) continue;
        if (!intent.looped && offset >= Math.min(duration, buffer.duration)) continue;
        const source = context.createBufferSource();
        const gain = context.createGain();
        source.buffer = buffer;
        source.loop = intent.looped;
        if (intent.looped) {
          source.loopStart = 0;
          source.loopEnd = duration;
        }
        source.connect(gain);
        let panner = null;
        if (intent.spatial && intent.position) {
          panner = context.createPanner();
          panner.panningModel = 'HRTF';
          panner.distanceModel = intent.spatial.rolloff;
          panner.refDistance = intent.spatial.min_distance;
          panner.maxDistance = intent.spatial.max_distance;
          panner.rolloffFactor = 1;
          gain.connect(panner);
          panner.connect(this.masterGain);
        } else gain.connect(this.masterGain);
        voice = { source, gain, panner, token, asset: intent.asset, bus: intent.bus };
        this.trackVoice(id, voice);
        gain.gain.setValueAtTime(deviceGain, sampleTime);
        if (panner) setAudioPosition(panner, intent.position, sampleTime);
        if (intent.looped) source.start(startTime, offset % duration);
        else source.start(startTime, offset, Math.min(duration, buffer.duration) - offset);
      }
      // Envelopes and bus products are already resolved by Rust. Apply each sample
      // exactly once; browser callbacks never run a separate mixer policy.
      voice.gain.gain.setValueAtTime(deviceGain, sampleTime);
      if (voice.panner) setAudioPosition(voice.panner, intent.position, sampleTime);
    }
  }
}

function disconnectVoice(voice) {
  voice.source.disconnect();
  voice.gain.disconnect();
  voice.panner?.disconnect();
}

function decodedBufferBytes(buffer) {
  return buffer.length * buffer.numberOfChannels * Float32Array.BYTES_PER_ELEMENT;
}

function mixerDeviceGain(intent, listener) {
  // Web Audio's inverse rolloff clamps at maxDistance, whereas the authored
  // spatial contract is silent beyond that boundary. Gate the device output;
  // the PannerNode still supplies directional filtering and in-range attenuation.
  if (
    intent.spatial &&
    intent.position &&
    Math.hypot(...intent.position.map((value, index) => value - listener[index])) >=
      intent.spatial.max_distance
  )
    return 0;
  return intent.gain;
}

function mixerVoiceToken(intent) {
  return `${intent.asset}:${intent.duration_ticks}:${intent.looped}:${JSON.stringify(intent.spatial)}`;
}

function mixerVoiceKey(frame, voice) {
  return `mixer:${frame.mixer}:${voice.id}`;
}

// Studio audition owns a separate device graph and no input/game listeners.
// It auditions a frozen Rust sample; this is not an autonomous JS simulation.
export class MixerPreviewAudio {
  constructor({ assetUrl, report = () => {} } = {}) {
    this.device = new AudioDevice({ assetUrl, onError: (error) => report(error.message) });
  }
  async audition(frame) {
    this.stop();
    const assets = [...new Set((frame?.voices || []).map((voice) => voice.asset))];
    this.device.configureAudio({ entities: {} }, assets);
    const generation = this.device.generation;
    await this.device.unlockAudio();
    if (generation !== this.device.generation) return this.observation();
    // decodeAudioData cannot be aborted. Retired auditions retain their reserved
    // slots until settlement; wait for those slots instead of rejecting a new
    // frozen audition which has no future animation frame to retry its loads.
    await Promise.allSettled([...this.device.audioLoads.values()]);
    if (generation !== this.device.generation) return this.observation();
    for (let index = 0; index < assets.length; index += MAX_CONCURRENT_LOADS) {
      await Promise.all(
        assets
          .slice(index, index + MAX_CONCURRENT_LOADS)
          .map((asset) => this.device.loadAudio(asset)),
      );
      if (generation !== this.device.generation) return this.observation();
    }
    this.device.updateAudio(
      { tick: frame?.clock || 0, audio_mix: frame, scene: { entities: {} }, entities: [] },
      { playing: true, running: true },
    );
    return this.observation();
  }
  stop() {
    this.device.resetAudio();
  }
  observation() {
    return this.device.audioDeviceState();
  }
}
function setAudioPosition(target, position, time) {
  if (target.positionX) {
    [target.positionX, target.positionY, target.positionZ].forEach((param, i) =>
      param.setValueAtTime(position[i], time),
    );
  } else target.setPosition?.(...position);
}

export function cameraListener(camera) {
  const { yaw = 0, pitch = 0, distance = 0, target = [0, 0, 0] } = camera;
  const radial = [
    Math.sin(yaw) * Math.cos(pitch),
    Math.sin(pitch),
    Math.cos(yaw) * Math.cos(pitch),
  ];
  return {
    eye: target.map((v, i) => v + radial[i] * distance),
    forward: radial.map((v) => -v),
    up: [-Math.sin(yaw) * Math.sin(pitch), Math.cos(pitch), -Math.cos(yaw) * Math.sin(pitch)],
  };
}
async function boundedBody(response, limit) {
  if (Number(response.headers.get('content-length')) > limit)
    throw new Error('Audio exceeds 32 MiB');
  if (!response.body) throw new Error('Audio response has no body');
  const reader = response.body.getReader(),
    parts = [];
  let size = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > limit) throw new Error('Audio exceeds 32 MiB');
      parts.push(value);
    }
  } catch (error) {
    await reader.cancel().catch(() => {});
    throw error;
  }
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const part of parts) {
    bytes.set(part, offset);
    offset += part.length;
  }
  return bytes.buffer;
}
export function wavDecodedBytes(buffer) {
  const bytes = new Uint8Array(buffer),
    view = new DataView(buffer),
    tag = (offset) => String.fromCharCode(...bytes.subarray(offset, offset + 4));
  if (
    bytes.length < 44 ||
    tag(0) !== 'RIFF' ||
    tag(8) !== 'WAVE' ||
    view.getUint32(4, true) + 8 !== bytes.length
  )
    throw new Error('Expected a complete WAV sound');
  let channels = 0,
    rate = 0,
    align = 0,
    dataBytes = 0;
  for (let offset = 12; offset + 8 <= bytes.length;) {
    const length = view.getUint32(offset + 4, true),
      end = offset + 8 + length;
    if (end > bytes.length) throw new Error('Truncated WAV chunk');
    if (tag(offset) === 'fmt ') {
      if (length < 16) throw new Error('Invalid WAV format');
      const format = view.getUint16(offset + 8, true);
      channels = view.getUint16(offset + 10, true);
      rate = view.getUint32(offset + 12, true);
      align = view.getUint16(offset + 20, true);
      if (
        ![1, 3].includes(format) ||
        channels < 1 ||
        channels > 8 ||
        rate < 8000 ||
        rate > 192000 ||
        !align
      )
        throw new Error('Unsupported WAV format');
    }
    if (tag(offset) === 'data') dataBytes += length;
    offset = end + (length % 2);
  }
  if (!align || !dataBytes || dataBytes % align) throw new Error('Invalid WAV sample data');
  // Web Audio resamples at the device rate (up to192kHz budgeted here).
  return Math.ceil(((dataBytes / align) * 192000) / rate) * channels * 4;
}
