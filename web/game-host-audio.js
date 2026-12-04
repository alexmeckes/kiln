import { stretchBuffer, stretchBytes, stretchFactor, stretchKey } from './audio-stretch.js';
import { createReverb, updateRoomReverb } from './audio-reverb.js';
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
  constructor({
    onError = () => {},
    assetUrl = (id) => `./assets/${id}`,
    inspectAudio = null,
    decodeFlac = null,
    decodeCompressed = null,
  } = {}) {
    this.onAudioError = onError;
    this.assetUrl = assetUrl;
    this.inspectAudio = inspectAudio;
    this.decodeFlac = decodeFlac;
    this.decodeCompressed = decodeCompressed;
    this.stretchedBuffers = new Map();
    this.stretchLoads = new Map();
    this.stretchFailures = new Set();
    this.audioStreams = new Map();
    this.audioInfo = new Map();
    this.streamWanted = new Set();
    this.streamChunks = new Set();
    this.audioBuffers = new Map();
    this.audioLoads = new Map();
    this.audioFetches = new Map();
    this.audioFailures = new Set();
    // Includes reservations for in-flight decodes, even after their generation retires.
    this.audioBytes = 0;
    this.generation = 0;
    this.voices = new Map();
    this.reverbTails = new Set();
    this.reverbTimer = null;
    this.audioContext = null;
    this.audioEnabled = true;
    this.masterGain = null;
    this.lastTick = -1;
    this.audioStarted = false;
    this.listenerPosition = [0, 0, 0];
    this.audioDiagnostics = new Map();
    this.endedVoices = new Map();
    this.lastMix = null;
  }
  configureAudio(scene, extraAssets = [], retainedVoices = new Set()) {
    this.clearReverbTails();
    this.generation++;
    for (const buffer of this.stretchedBuffers.values())
      this.audioBytes -= decodedBufferBytes(buffer);
    this.stretchedBuffers.clear();
    this.stretchFailures.clear();
    for (const controller of this.audioFetches.values()) controller.abort();
    const retainedAudio = new Set(extraAssets);
    for (const id of retainedVoices) {
      const voice = this.voices.get(id);
      if (voice) retainedAudio.add(voice.asset);
    }
    for (const entity of Object.values(scene.entities)) {
      const source = entity.components['engine.audio_source@1'];
      if (source) retainedAudio.add(source.asset);
      const mixer = entity.components['engine.audio_mixer@1'];
      for (const cue of Object.values(mixer?.cues || {})) {
        for (const variant of cue.variants) retainedAudio.add(variant.asset);
        if (cue.dsp?.reverb?.impulse) retainedAudio.add(cue.dsp.reverb.impulse);
      }
    }
    for (const id of this.audioStreams.keys())
      if (!retainedAudio.has(id)) this.audioStreams.delete(id);
    this.streamChunks = new Set(
      [...this.audioStreams.values()].flatMap((stream) =>
        stream.segments.map((segment) => segment.asset),
      ),
    );
    for (const id of this.streamChunks) retainedAudio.add(id);
    for (const [id, buffer] of this.audioBuffers) {
      if (!retainedAudio.has(id)) {
        this.audioBytes -= decodedBufferBytes(buffer);
        this.audioBuffers.delete(id);
        this.audioInfo.delete(id);
      }
    }
    for (const id of this.voices.keys()) if (!retainedVoices.has(id)) this.stopVoice(id);
    this.endedVoices.clear();
    this.lastMix = null;
    this.lastTick = -1;
    this.audioFailures.clear();
    this.audioDiagnostics.clear();
  }
  transitionAudio(snapshot) {
    const before = this.lastMix,
      after = snapshot.audio_mix;
    const retained = new Set();
    if (
      before?.persistent_root &&
      after?.persistent_root &&
      !after.paused &&
      before.mixer === after.mixer &&
      before.source_hash === after.source_hash &&
      before.clock === after.clock
    ) {
      for (const intent of after.voices) {
        if (intent.music_layer == null) continue;
        const prior = before.voices.find((voice) => voice.id === intent.id);
        const id = mixerVoiceKey(after, intent);
        if (
          prior &&
          prior.position_ticks === intent.position_ticks &&
          (prior.position_fraction || 0) === (intent.position_fraction || 0) &&
          mixerVoiceToken(prior) === mixerVoiceToken(intent) &&
          this.voices.get(id)?.token === mixerVoiceToken(intent)
        )
          retained.add(id);
      }
    }
    this.configureAudio(snapshot.scene, [], retained);
    this.lastMix = after;
    this.lastTick = snapshot.tick;
  }
  resetAudio() {
    this.lastMix = null;
    this.generation++;
    for (const controller of this.audioFetches.values()) controller.abort();
    this.stopVoices();
    this.lastTick = -1;
  }
  audioDeviceState() {
    return {
      generation: this.generation,
      voices: this.voices.size,
      reverb_voices: [...this.voices.values()].filter((v) => v.reverb).length,
      reverb_tails: this.reverbTails.size,
      audio_buffers: this.audioBuffers.size,
      audio_streams: this.audioStreams.size,
      stream_nodes: [...this.voices.values()].reduce((n, voice) => n + (voice.nodes?.size || 0), 0),
      audio_bytes: this.audioBytes,
      audio_loads: this.audioLoads.size,
      stretch_buffers: this.stretchedBuffers.size,
      stretch_loads: this.stretchLoads.size,
      audio_context: this.audioContext?.state || 'locked',
      audio_diagnostics: [...this.audioDiagnostics.values()].map((entry) => ({ ...entry })),
      audio_voices: [...this.voices.entries()].map(([id, voice]) => ({
        id,
        bus: voice.bus || null,
        asset: voice.asset,
        gain: voice.gain.gain.value,
        ended: false,
        playback_rate: voice.pitch || 1,
        dsp_nodes: voice.effects?.length || 0,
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
      !this.audioStreams.has(id) &&
      !this.audioFailures.has(id) &&
      !this.audioLoads.has(id) &&
      this.audioLoads.size < MAX_CONCURRENT_LOADS
    ) {
      this.loadAudio(id).catch((error) => this.reportAudio('asset_failed', error.message, id));
    }
  }
  prepareStretch(intent) {
    const buffer = this.audioBuffers.get(intent.asset);
    if (intent.speed_q8 == null) return buffer;
    const key = stretchKey(intent);
    if (this.stretchedBuffers.has(key)) return this.stretchedBuffers.get(key);
    if (!buffer || this.stretchLoads.has(key) || this.stretchFailures.has(key)) return null;
    if (this.stretchLoads.size >= 2) return null;
    // Reserve output, WSOLA source/weights and scratch before allocating. Completed
    // derived buffers share the ordinary cache budget and are LRU-evicted only idle.
    const bytes = stretchBytes(buffer, intent);
    const reserve = bytes * 6 + 16;
    const pinned = new Set([...this.voices.values()].map((v) => v.stretchKey).filter(Boolean));
    for (const [old, value] of this.stretchedBuffers) {
      if (this.audioBytes + reserve <= MAX_CACHE_BYTES && this.stretchedBuffers.size < 32) break;
      if (!pinned.has(old)) {
        this.audioBytes -= decodedBufferBytes(value);
        this.stretchedBuffers.delete(old);
      }
    }
    if (
      !Number.isFinite(reserve) ||
      reserve <= 0 ||
      reserve > MAX_SOUND_BYTES ||
      this.audioBytes + reserve > MAX_CACHE_BYTES ||
      this.stretchedBuffers.size >= 32
    ) {
      this.reportAudio('stretch_capacity', 'Independent speed exceeds bounded audio cache', key);
      return null;
    }
    this.audioBytes += reserve;
    const generation = this.generation;
    const pending = stretchBuffer(
      this.audioContext,
      buffer,
      intent,
      () => generation !== this.generation,
    )
      .then((value) => {
        if (generation !== this.generation) return;
        this.audioBytes += decodedBufferBytes(value);
        this.stretchedBuffers.set(key, value);
      })
      .catch((error) => {
        if (generation === this.generation) {
          this.stretchFailures.add(key);
          this.reportAudio('stretch_failed', error.message, key);
        }
      })
      .finally(() => {
        this.audioBytes -= reserve;
        this.stretchLoads.delete(key);
      });
    this.stretchLoads.set(key, pending);
    return null;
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
    if (this.audioStreams.has(id)) return this.audioStreams.get(id);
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
      const metadata = this.inspectAudio?.(new Uint8Array(bytes));
      if (metadata?.format === 'engine-audio-stream') {
        if (this.audioStreams.size >= 128)
          throw new Error('Audio stream manifest limit of 128 reached');
        this.audioStreams.set(id, metadata);
        for (const segment of metadata.segments) this.streamChunks.add(segment.asset);
        return metadata;
      }
      const reservedBytes = metadata?.decoded_bytes ?? wavDecodedBytes(bytes);
      if (reservedBytes > MAX_SOUND_BYTES) throw new Error('Decoded sound exceeds 32 MiB');
      if (this.audioBytes + reservedBytes > MAX_CACHE_BYTES)
        throw new Error('Decoded audio cache exceeds 128 MiB; shorten or remove sounds');
      this.audioBytes += reservedBytes;
      try {
        let audio;
        if (['flac', 'mp3', 'aac', 'opus'].includes(metadata?.codec)) {
          const decoder =
            this.decodeCompressed || (metadata.codec === 'flac' ? this.decodeFlac : null);
          if (!decoder) throw new Error('Shared compressed audio decoder is unavailable');
          const samples = decoder(new Uint8Array(bytes));
          if (samples.length !== metadata.frames * metadata.channels)
            throw new Error('Compressed decode frame count mismatch');
          audio = this.audioContext.createBuffer(
            metadata.channels,
            metadata.frames,
            metadata.sample_rate,
          );
          for (let channel = 0; channel < metadata.channels; channel++) {
            const output = audio.getChannelData(channel);
            for (let frame = 0; frame < metadata.frames; frame++)
              output[frame] = samples[frame * metadata.channels + channel];
          }
        } else audio = await this.audioContext.decodeAudioData(bytes);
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
        if (metadata) this.audioInfo.set(id, metadata);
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
  clearReverbTails() {
    if (this.reverbTimer !== null) clearTimeout(this.reverbTimer);
    this.reverbTimer = null;
    for (const tail of this.reverbTails) disconnectVoice(tail.voice);
    this.reverbTails.clear();
  }
  collectReverbTails() {
    if (this.reverbTimer !== null) clearTimeout(this.reverbTimer);
    this.reverbTimer = null;
    const now = this.audioContext?.currentTime || 0;
    for (const tail of this.reverbTails) {
      if (now >= tail.until) {
        disconnectVoice(tail.voice);
        this.reverbTails.delete(tail);
      }
    }
    if (this.reverbTails.size) {
      const remaining = Math.min(...[...this.reverbTails].map((t) => t.until - now));
      this.reverbTimer = setTimeout(
        () => this.collectReverbTails(),
        Math.max(20, remaining * 1000),
      );
    }
  }
  retainReverbTail(voice) {
    // Sources are already disconnected. Keep only the finite output graph alive.
    if (this.reverbTails.size === 8) {
      const oldest = this.reverbTails.values().next().value;
      disconnectVoice(oldest.voice);
      this.reverbTails.delete(oldest);
      this.reportAudio('reverb_tail_limit', 'Oldest reverb tail retired at the eight-tail limit');
    }
    this.reverbTails.add({ voice, until: this.audioContext.currentTime + voice.reverb.duration });
    this.collectReverbTails();
  }
  impulseReady(intent) {
    const id = intent.dsp?.reverb?.impulse;
    if (!id) return true;
    this.requestAudio(id);
    const buffer = this.audioBuffers.get(id);
    if (
      this.audioStreams.has(id) ||
      (buffer && (buffer.length / buffer.sampleRate > 2 || buffer.numberOfChannels > 2))
    ) {
      this.reportAudio(
        'impulse_bounds',
        'Imported impulse must be a finite mono/stereo audio file of at most2seconds',
        id,
      );
      return false;
    }
    return !!buffer;
  }
  reverbCapacity(intent) {
    return !intent.dsp?.reverb || [...this.voices.values()].filter((v) => v.reverb).length < 8;
  }
  stopVoice(id, { tail = false } = {}) {
    const voice = this.voices.get(id);
    if (!voice) return;
    this.voices.delete(id);
    for (const source of voice.nodes?.keys() || [voice.source]) {
      source.onended = null;
      try {
        source.stop();
      } catch {}
      source.disconnect();
    }
    if (tail && voice.reverb) this.retainReverbTail(voice);
    else disconnectVoice(voice);
  }
  trackVoice(id, voice) {
    this.voices.set(id, voice);
    voice.source.onended = () => {
      // A replaced node must never retire its successor or mark it completed.
      if (this.voices.get(id) !== voice) return;
      this.stopVoice(id, { tail: true });
      this.endedVoices.set(id, voice.token);
    };
  }
  stopVoices() {
    this.clearReverbTails();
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
    this.collectReverbTails();
    if (snapshot.audio_mix?.paused) this.clearReverbTails();
    this.streamWanted.clear();
    const alive = new Set();
    if (snapshot.audio_mix_error) this.reportAudio('projection_failed', snapshot.audio_mix_error);
    // Retire absent voices before admitting new ones, so a completed sound never
    // consumes the device budget for its replacement during this frame.
    const mixer = snapshot.audio_mix;
    this.lastMix = mixer;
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
    for (const id of this.voices.keys())
      if (!expected.has(id)) this.stopVoice(id, { tail: !mixer?.paused });
    for (const id of this.endedVoices.keys()) if (!expected.has(id)) this.endedVoices.delete(id);
    this.updateListener(camera, mixer?.listener);
    this.updateMixer(mixer, alive);
    this.updateLegacySources(snapshot, alive);
    for (const id of [...this.voices.keys()]) if (!alive.has(id)) this.stopVoice(id);
    this.trimStreamBuffers();
  }
  updateListener(camera, explicit = null) {
    const listener = this.audioContext.listener;
    const { eye, forward, up } = explicit || cameraListener(camera || {});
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
    let poses = null;
    const poseFor = (id) => {
      if (!poses) poses = new Map((snapshot.entities || []).map((entity) => [entity.id, entity]));
      return poses.get(id)?.translation || [0, 0, 0];
    };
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
      const stream = this.audioStreams.get(source.asset);
      if (stream) {
        const intent = {
          asset: source.asset,
          position_ticks: transport.position_ticks,
          duration_ticks:
            (stream.segments.reduce((n, segment) => n + segment.frames, 0) / stream.sample_rate) *
            TICKS_PER_SECOND,
          looped: source.looped,
          gain: source.gain,
          bus: null,
          spatial: source.spatial
            ? { rolloff: 'inverse', min_distance: 1, max_distance: 10000 }
            : null,
          position: poseFor(id),
        };
        this.updateStreamVoice(id, intent, token, this.audioContext.currentTime, true);
        continue;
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
      if (voice.panner) setAudioPosition(voice.panner, poseFor(id), this.audioContext.currentTime);
    }
  }
  streamPosition(stream, seconds) {
    let frame = Math.floor(seconds * stream.sample_rate + 1e-5);
    for (let index = 0; index < stream.segments.length; index++) {
      const segment = stream.segments[index];
      if (frame < segment.frames) return { index, segment, offset: frame / stream.sample_rate };
      frame -= segment.frames;
    }
    return null;
  }
  streamReady(intent) {
    const stream = this.audioStreams.get(intent.asset);
    const duration = intent.duration_ticks / TICKS_PER_SECOND;
    const streamDuration =
      stream.segments.reduce((n, segment) => n + segment.frames, 0) / stream.sample_rate;
    if (duration < 1 || duration > streamDuration + 1 / stream.sample_rate) {
      this.reportAudio(
        'duration_mismatch',
        'Stream playback requires an authored duration between one second and the complete stream duration',
        intent.asset,
      );
      return false;
    }
    let position = sourceSeconds(intent);
    if (intent.looped) position %= duration;
    if (position >= duration) return false;
    let ready = true;
    // Three windows cover a short final segment and a loop boundary. Only
    // requested windows and scheduled nodes pin decoded chunks in the cache.
    for (let count = 0; count < 3; count++) {
      const part = this.streamPosition(stream, position);
      if (!part) return false;
      const id = part.segment.asset;
      this.streamWanted.add(id);
      this.requestAudio(id);
      const metadata = this.audioInfo.get(id);
      if (this.audioStreams.has(id)) {
        this.reportAudio(
          'stream_segment_mismatch',
          'Audio streams cannot contain nested manifests',
          id,
        );
        return false;
      }
      if (!this.audioBuffers.has(id)) ready = false;
      else if (
        !metadata ||
        metadata.frames !== part.segment.frames ||
        metadata.channels !== stream.channels ||
        metadata.sample_rate !== stream.sample_rate
      ) {
        this.reportAudio(
          'stream_segment_mismatch',
          'Decoded segment does not match its stream manifest',
          id,
        );
        return false;
      }
      position += part.segment.frames / stream.sample_rate - part.offset;
      if (position >= duration - 1e-7) {
        if (!intent.looped) break;
        position = 0;
      }
    }
    return ready;
  }
  trimStreamBuffers() {
    const pinned = new Set(this.streamWanted);
    for (const voice of this.voices.values()) {
      if (voice.nodes) for (const id of voice.nodes.values()) pinned.add(id);
      else pinned.add(voice.asset);
    }
    for (const id of this.streamChunks) {
      const buffer = this.audioBuffers.get(id);
      if (buffer && !pinned.has(id)) {
        this.audioBytes -= decodedBufferBytes(buffer);
        this.audioBuffers.delete(id);
        this.audioInfo.delete(id);
      }
    }
  }
  updateStreamVoice(id, intent, token, startTime, canStart) {
    const context = this.audioContext;
    const stream = this.audioStreams.get(intent.asset);
    let voice = this.voices.get(id);
    const ready = this.streamReady(
      voice
        ? { ...intent, position_ticks: voice.nextPosition * TICKS_PER_SECOND, position_fraction: 0 }
        : intent,
    );
    if (voice && voice.nextTime + 0.05 < context.currentTime && !voice.finished) {
      this.reportAudio(
        'stream_underrun',
        'Audio stream ran out of prepared chunks; resuming at current logical position',
        intent.asset,
      );
      this.stopVoice(id);
      voice = null;
    }
    if (!voice) {
      if (!ready || !canStart || !this.impulseReady(intent) || this.endedVoices.get(id) === token)
        return;
      if (
        !this.reverbCapacity(intent) ||
        this.voices.size >= MAX_DEVICE_VOICES ||
        [...this.voices.values()].filter((v) => v.nodes).length >= 16
      ) {
        this.reportAudio(
          'stream_voice_limit',
          'Audio supports at most 16 stream voices within the 64 voice device pool',
        );
        return;
      }
      const gain = context.createGain();
      const { panner, effects, reverb } = connectVoiceOutput(
        context,
        gain,
        intent,
        this.masterGain,
        this.audioBuffers.get(intent.dsp?.reverb?.impulse),
      );
      const duration = intent.duration_ticks / TICKS_PER_SECOND;
      voice = {
        gain,
        panner,
        effects,
        reverb,
        pitch: playbackRate(intent),
        token,
        asset: intent.asset,
        bus: intent.bus,
        nodes: new Map(),
        nextTime: startTime,
        nextPosition: intent.looped ? sourceSeconds(intent) % duration : sourceSeconds(intent),
        finished: false,
      };
      this.voices.set(id, voice);
    }
    voice.gain.gain.setValueAtTime(
      mixerDeviceGain(intent, this.listenerPosition),
      context.currentTime,
    );
    updateVoiceDsp(context, voice, intent);
    if (voice.panner) setAudioPosition(voice.panner, intent.position, context.currentTime);
    const duration = intent.duration_ticks / TICKS_PER_SECOND;
    while (!voice.finished && voice.nodes.size < 4 && voice.nextTime < context.currentTime + 0.5) {
      const part = this.streamPosition(stream, voice.nextPosition);
      if (!part) break;
      this.streamWanted.add(part.segment.asset);
      this.requestAudio(part.segment.asset);
      const buffer = this.audioBuffers.get(part.segment.asset);
      const metadata = this.audioInfo.get(part.segment.asset);
      if (
        !buffer ||
        metadata?.frames !== part.segment.frames ||
        metadata?.channels !== stream.channels ||
        metadata?.sample_rate !== stream.sample_rate
      )
        break;
      const length = Math.min(
        part.segment.frames / stream.sample_rate - part.offset,
        duration - voice.nextPosition,
      );
      const source = context.createBufferSource();
      source.buffer = buffer;
      if (playbackRate(intent) !== 1)
        source.playbackRate.setValueAtTime(playbackRate(intent), context.currentTime);
      source.connect(voice.gain);
      voice.nodes.set(source, part.segment.asset);
      source.onended = () => {
        source.disconnect();
        voice.nodes.delete(source);
        if (this.voices.get(id) !== voice) return;
        if (voice.finished && voice.nodes.size === 0) {
          this.stopVoice(id, { tail: true });
          this.endedVoices.set(id, token);
        }
      };
      source.start(Math.max(context.currentTime, voice.nextTime), part.offset, length);
      voice.nextTime += length / playbackRate(intent);
      voice.nextPosition += length;
      if (voice.nextPosition >= duration - 1e-7) {
        if (intent.looped) voice.nextPosition = 0;
        else voice.finished = true;
      }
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
    // Request all stems even when the first is not ready. Readiness has no side
    // effects on the Rust music clock.
    for (const intent of music) {
      this.impulseReady(intent);
      this.requestAudio(intent.asset);
      if (this.audioStreams.has(intent.asset) && !this.voices.has(mixerVoiceKey(frame, intent)))
        this.streamReady(intent);
    }
    const musicAssetsReady = music.every((voice) => {
      if (!this.impulseReady(voice)) return false;
      if (this.audioStreams.has(voice.asset))
        return this.voices.has(mixerVoiceKey(frame, voice)) || this.streamReady(voice);
      const buffer = this.audioBuffers.get(voice.asset);
      return (
        buffer &&
        buffer.duration + 1 / context.sampleRate >= voice.duration_ticks / TICKS_PER_SECOND
      );
    });
    const missingMusic = music.filter(
      (voice) => !this.voices.has(mixerVoiceKey(frame, voice)),
    ).length;
    const missingStreams = music.filter(
      (voice) =>
        this.audioStreams.has(voice.asset) && !this.voices.has(mixerVoiceKey(frame, voice)),
    ).length;
    const streamCount = [...this.voices.values()].filter((voice) => voice.nodes).length;
    const activeReverb = [...this.voices.values()].filter((v) => v.reverb).length;
    const missingReverb = music.filter(
      (v) => v.dsp?.reverb && !this.voices.has(mixerVoiceKey(frame, v)),
    ).length;
    const musicCapacityReady =
      missingMusic <= MAX_DEVICE_VOICES - this.voices.size &&
      missingStreams + streamCount <= 16 &&
      activeReverb + missingReverb <= 8;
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
      if (this.audioStreams.has(intent.asset)) {
        if (intent.speed_q8 != null) {
          this.reportAudio(
            'stretch_stream',
            'Independent speed does not support streams',
            intent.asset,
          );
          continue;
        }
        this.updateStreamVoice(
          id,
          intent,
          token,
          startTime,
          intent.music_layer == null || musicReady,
        );
        continue;
      }
      if (!voice) {
        this.requestAudio(intent.asset);
        const buffer = this.prepareStretch(intent);
        if (!buffer || !this.impulseReady(intent)) continue;
        if (this.endedVoices.get(id) === token) continue;
        const factor = stretchFactor(intent);
        const duration = (intent.duration_ticks / TICKS_PER_SECOND) * factor;
        const offset = sourceSeconds(intent) * factor;
        if (!this.reverbCapacity(intent) || this.voices.size >= MAX_DEVICE_VOICES) {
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
        const { panner, effects, reverb } = connectVoiceOutput(
          context,
          gain,
          intent,
          this.masterGain,
          this.audioBuffers.get(intent.dsp?.reverb?.impulse),
        );
        const pitch = playbackRate(intent);
        if (pitch !== 1) source.playbackRate.setValueAtTime(pitch, sampleTime);
        voice = {
          source,
          gain,
          panner,
          effects,
          reverb,
          pitch,
          stretchKey: intent.speed_q8 == null ? null : stretchKey(intent),
          token,
          asset: intent.asset,
          bus: intent.bus,
        };
        this.trackVoice(id, voice);
        gain.gain.setValueAtTime(deviceGain, sampleTime);
        if (panner) setAudioPosition(panner, intent.position, sampleTime);
        if (intent.looped) source.start(startTime, offset % duration);
        else source.start(startTime, offset, Math.min(duration, buffer.duration) - offset);
      }
      // Envelopes and bus products are already resolved by Rust. Apply each sample
      // exactly once; browser callbacks never run a separate mixer policy.
      voice.gain.gain.setValueAtTime(deviceGain, sampleTime);
      updateVoiceDsp(context, voice, intent);
      if (voice.panner) setAudioPosition(voice.panner, intent.position, sampleTime);
    }
  }
}

function playbackRate(intent) {
  return (intent.pitch_q8 ?? 256) / 256;
}
function sourceSeconds(intent) {
  return (intent.position_ticks + (intent.position_fraction || 0) / 256) / TICKS_PER_SECOND;
}
// A voice owns at most two filters, one compressor and one finite reverb graph.
// No device observations enter simulation. Connect only after the
// complete graph exists; allocation failures disconnect every partial node.
function connectVoiceOutput(context, gain, intent, destination, importedImpulse = null) {
  const effects = [];
  let panner = null;
  let reverb = null;
  try {
    for (const [field, type] of [
      ['high_pass_hz', 'highpass'],
      ['low_pass_hz', 'lowpass'],
    ]) {
      if (intent.dsp?.[field] == null) continue;
      const node = context.createBiquadFilter();
      effects.push({ field, node });
      node.type = type;
      node.Q.setValueAtTime(0, context.currentTime);
      node.frequency.setValueAtTime(
        Math.min(intent.dsp[field], context.sampleRate * 0.49),
        context.currentTime,
      );
    }
    if (intent.dsp?.compressor) {
      const node = context.createDynamicsCompressor();
      effects.push({ field: 'compressor', node });
      const c = intent.dsp.compressor;
      for (const [field, value] of Object.entries({
        threshold: c.threshold_db,
        knee: c.knee_db,
        ratio: c.ratio,
        attack: c.attack,
        release: c.release,
      }))
        node[field].setValueAtTime(value, context.currentTime);
    }
    if (intent.spatial && intent.position) {
      panner = context.createPanner();
      panner.panningModel = 'HRTF';
      panner.distanceModel = intent.spatial.rolloff;
      panner.refDistance = intent.spatial.min_distance;
      panner.maxDistance = intent.spatial.max_distance;
      panner.rolloffFactor = 1;
    }
    let tail = gain;
    for (const { node } of effects) {
      tail.connect(node);
      tail = node;
    }
    if (intent.dsp?.reverb) {
      reverb = createReverb(context, intent.dsp.reverb, importedImpulse, intent.room);
      tail.connect(reverb.input);
      tail = reverb.output;
    }
    if (panner) {
      tail.connect(panner);
      tail = panner;
    }
    tail.connect(destination);
    return { panner, effects, reverb };
  } catch (error) {
    gain.disconnect();
    for (const { node } of effects) node.disconnect();
    panner?.disconnect();
    for (const node of reverb?.nodes || []) node.disconnect();
    throw error;
  }
}
function updateVoiceDsp(context, voice, intent) {
  updateRoomReverb(context, voice.reverb, intent);
  for (const { field, node } of voice.effects || []) {
    if (field === 'compressor') continue;
    node.frequency.setValueAtTime(
      Math.min(intent.dsp[field], context.sampleRate * 0.49),
      context.currentTime,
    );
  }
}

function disconnectVoice(voice) {
  voice.source?.disconnect();
  voice.gain.disconnect();
  voice.panner?.disconnect();
  for (const effect of voice.effects || []) effect.node.disconnect();
  for (const node of voice.reverb?.nodes || []) node.disconnect();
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
  return `${intent.asset}:${intent.duration_ticks}:${intent.looped}:${JSON.stringify(intent.spatial)}:${playbackRate(intent)}:${intent.speed_q8 ?? 'coupled'}:${JSON.stringify([intent.dsp?.low_pass_hz != null, intent.dsp?.high_pass_hz != null, intent.dsp?.compressor || null, (intent.spatial?.room_mask ? 'room' : intent.dsp?.reverb) || null])}`;
}

function mixerVoiceKey(frame, voice) {
  return `mixer:${frame.mixer}:${voice.id}`;
}

// Studio audition owns a separate device graph and no input/game listeners.
// It auditions a frozen Rust sample; this is not an autonomous JS simulation.
export class MixerPreviewAudio {
  constructor({ assetUrl, inspectAudio, decodeFlac, decodeCompressed, report = () => {} } = {}) {
    this.device = new AudioDevice({
      assetUrl,
      inspectAudio,
      decodeFlac,
      decodeCompressed,
      onError: (error) => report(error.message),
    });
  }
  async audition(frame) {
    this.stop();
    const assets = [
      ...new Set(
        (frame?.voices || []).flatMap((voice) => [
          voice.asset,
          ...(voice.dsp?.reverb?.impulse ? [voice.dsp.reverb.impulse] : []),
        ]),
      ),
    ];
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
    // Frozen auditions have no ordinary frame loop to retry asynchronous WSOLA.
    for (const intent of frame?.voices || []) {
      if (intent.speed_q8 == null) continue;
      this.device.prepareStretch(intent);
      await Promise.allSettled(this.device.stretchLoads.values());
      if (generation !== this.device.generation) return this.observation();
    }
    // Resolve only the current stream windows. Later chunks are requested by
    // the bounded device pump, including for an isolated frozen audition.
    for (let attempt = 0; attempt < 64; attempt++) {
      const streams = (frame?.voices || []).filter((voice) =>
        this.device.audioStreams.has(voice.asset),
      );
      const readiness = streams.map((voice) => this.device.streamReady(voice));
      if (readiness.every(Boolean)) break;
      const pending = [...this.device.audioLoads.values()];
      if (!pending.length) break;
      await Promise.allSettled(pending);
      if (generation !== this.device.generation) return this.observation();
    }
    this.device.updateAudio(
      { tick: frame?.clock || 0, audio_mix: frame, scene: { entities: {} }, entities: [] },
      { playing: true, running: true },
    );
    if (this.device.audioStreams.size) {
      this.timer = setInterval(() => {
        if (generation !== this.device.generation) return;
        this.device.updateAudio(
          { tick: frame?.clock || 0, audio_mix: frame, scene: { entities: {} }, entities: [] },
          { playing: true, running: true },
        );
      }, 50);
      this.timer.unref?.();
    }
    return this.observation();
  }
  stop() {
    clearInterval(this.timer);
    this.timer = null;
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
  if (Number(response.headers.get('content-length')) > limit) {
    await response.body?.cancel().catch(() => {});
    throw new Error('Audio exceeds 32 MiB');
  }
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
