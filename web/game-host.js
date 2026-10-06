// Browser devices, UI and local storage adapt the engine's serialized contracts.
// Simulation decisions, input mapping and playback clocks remain in Rust.
export class GameHost {
  constructor(
    canvas,
    layer,
    { onError = () => {}, assetUrl = (id) => `./assets/${id}`, pointerWorld = () => null } = {},
  ) {
    this.canvas = canvas;
    this.layer = layer;
    this.onError = onError;
    this.assetUrl = assetUrl;
    this.pointerWorld = pointerWorld;
    this.pointer = null;
    this.pointerButtons = new Set();
    this.keys = new Set();
    this.keysPressed = new Set();
    this.buttons = new Set();
    this.delta = [0, 0];
    this.wheel = 0;
    this.pulses = {};
    this.nodes = new Map();
    this.audioBuffers = new Map();
    this.audioLoads = new Map();
    this.audioFailures = new Set();
    this.audioBytes = 0;
    this.generation = 0;
    this.voices = new Map();
    this.audioContext = null;
    this.enabled = false;
    this.audioEnabled = true;
    this.masterGain = null;
    this.lastTick = -1;
    this.keyboardCodes = new Set();
    this.mapsPresent = false;
    this.audioStarted = false;
    const editing = (event) =>
      ['INPUT', 'TEXTAREA', 'SELECT'].includes(event.target?.tagName) ||
      event.target?.isContentEditable;
    window.addEventListener('keydown', (event) => {
      if (!this.enabled || editing(event)) return;
      this.keys.add(event.code);
      if (!event.repeat) this.keysPressed.add(event.code);
      if (!event.repeat) this.unlockAudio().catch(onError);
      if (this.keyboardCodes.has(event.code)) event.preventDefault();
    });
    window.addEventListener('keyup', (event) => this.keys.delete(event.code));
    canvas.addEventListener('pointerdown', (event) => {
      if (this.enabled) {
        this.updatePointer(event);
        this.buttons.add(event.button);
        this.pointerButtons.add(event.button);
        canvas.setPointerCapture?.(event.pointerId);
        if (event.pointerType === 'touch') event.preventDefault();
        this.unlockAudio().catch(onError);
      }
    });
    window.addEventListener('pointerup', (event) => this.buttons.delete(event.button));
    window.addEventListener('pointercancel', () => {
      this.buttons.clear();
      this.pointerButtons.clear();
      this.pointer = null;
    });
    canvas.addEventListener('lostpointercapture', () => this.buttons.clear());
    canvas.addEventListener('pointermove', (event) => {
      if (this.enabled) {
        this.updatePointer(event);
        this.delta[0] = clamp(this.delta[0] + (event.movementX || 0), -10000, 10000);
        this.delta[1] = clamp(this.delta[1] + (event.movementY || 0), -10000, 10000);
      }
    });
    canvas.addEventListener(
      'wheel',
      (event) => {
        if (this.enabled) this.wheel = clamp(this.wheel + event.deltaY, -10000, 10000);
      },
      { passive: true },
    );
    window.addEventListener('blur', () => this.clearInput());
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) {
        this.clearInput();
        this.stopVoices();
      }
    });
  }
  updatePointer(event) {
    const rect = this.canvas.getBoundingClientRect?.();
    if (
      !rect?.width ||
      !rect?.height ||
      !Number.isFinite(event.clientX) ||
      !Number.isFinite(event.clientY)
    )
      return;
    const nx = (event.clientX - rect.left) / rect.width,
      ny = (event.clientY - rect.top) / rect.height;
    try {
      const point = this.pointerWorld(nx, ny);
      this.pointer = point && point.slice(0, 2).every(Number.isFinite) ? point.slice(0, 2) : null;
    } catch (error) {
      this.pointer = null;
      this.onError(error);
    }
  }
  configure(scene) {
    this.generation++;
    const retainedAudio = new Set(
      Object.values(scene.entities)
        .map((entity) => entity.components['engine.audio_source@1']?.asset)
        .filter(Boolean),
    );
    for (const [id, buffer] of this.audioBuffers) {
      if (!retainedAudio.has(id)) {
        this.audioBytes -= buffer.length * buffer.numberOfChannels * 4;
        this.audioBuffers.delete(id);
      }
    }
    this.clearInput();
    this.stopVoices();
    this.lastTick = -1;
    this.keyboardCodes.clear();
    this.mapsPresent = false;
    this.audioFailures.clear();
    this.syncInputMaps(scene);
  }
  // Bounded read-only device counters; no mutation bridge or simulation state.
  deviceState() {
    return {
      generation: this.generation,
      voices: this.voices.size,
      audio_buffers: this.audioBuffers.size,
      audio_bytes: this.audioBytes,
      audio_loads: this.audioLoads.size,
      held_keys: this.keys.size,
      held_buttons: this.buttons.size,
      queued_pulses: Object.keys(this.pulses).length,
    };
  }
  syncInputMaps(scene) {
    this.keyboardCodes.clear();
    this.mapsPresent = false;
    for (const entity of Object.values(scene.entities)) {
      const map = entity.components['engine.input_map@1'];
      if (map) {
        this.mapsPresent = true;
        for (const b of map.bindings) if (b.kind === 'keyboard') this.keyboardCodes.add(b.code);
      }
    }
  }
  clearInput() {
    this.keys.clear();
    this.keysPressed.clear();
    this.buttons.clear();
    this.pointerButtons.clear();
    this.pointer = null;
    this.delta = [0, 0];
    this.wheel = 0;
    this.pulses = {};
  }
  pulse(action, value = 1) {
    this.pulses[action] = value;
  }
  sample() {
    const pads = Array.from(navigator.getGamepads?.() || [])
      .slice(0, 8)
      .map((pad) =>
        pad
          ? {
              buttons: Array.from(pad.buttons)
                .slice(0, 32)
                .map((b) => clamp(b.value, 0, 1)),
              axes: Array.from(pad.axes)
                .slice(0, 16)
                .map((n) => clamp(n, -1, 1)),
            }
          : { buttons: [], axes: [] },
      );
    const sample = {
      // Preserve a complete press/release between fixed ticks for one sample.
      keys: [...new Set([...this.keys, ...this.keysPressed])],
      mouse_buttons: [...new Set([...this.buttons, ...this.pointerButtons])],
      pointer_world: this.pointer,
      mouse_delta: [...this.delta],
      wheel: this.wheel,
      gamepads: pads,
    };
    this.delta = [0, 0];
    this.wheel = 0;
    this.pointerButtons.clear();
    this.keysPressed.clear();
    return sample;
  }
  input(simulation, fallback = { actions: {} }) {
    const result = this.mapsPresent
      ? JSON.parse(simulation.map_input(JSON.stringify(this.sample())))
      : fallback;
    for (const [action, value] of Object.entries(this.pulses))
      result.actions[action] = clamp((result.actions[action] || 0) + value, -1, 1);
    this.pulses = {};
    return result;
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
    if (this.audioLoads.has(id)) return this.audioLoads.get(id);
    if (this.audioFailures.has(id)) return null;
    const generation = this.generation;
    const pending = (async () => {
      const response = await fetch(this.assetUrl(id));
      if (!response.ok) throw new Error(`Audio ${id.slice(0, 12)} failed to load`);
      const bytes = await boundedBody(response, 32 * 1024 * 1024);
      if (!globalThis.crypto?.subtle)
        throw new Error('Asset integrity verification requires HTTPS or localhost');
      const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
      const actual = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
      if (actual !== id)
        throw new Error(`Audio ${id.slice(0, 12)} failed its SHA256 integrity check`);
      if (generation !== this.generation) return null;
      // Only PCM/float WAV is part of the asset contract. Bound allocation before decode.
      const estimate = wavDecodedBytes(bytes);
      if (estimate > 32 * 1024 * 1024) throw new Error('Decoded sound exceeds 32 MiB');
      if (this.audioBytes + estimate > 128 * 1024 * 1024)
        throw new Error('Decoded audio cache exceeds 128 MiB; shorten or remove sounds');
      this.audioBytes += estimate;
      try {
        const audio = await this.audioContext.decodeAudioData(bytes),
          actual = audio.length * audio.numberOfChannels * 4;
        if (actual > 32 * 1024 * 1024 || this.audioBytes - estimate + actual > 128 * 1024 * 1024)
          throw new Error('Decoded audio exceeds the cache budget');
        if (generation !== this.generation) {
          this.audioBytes -= estimate;
          return null;
        }
        this.audioBytes += actual - estimate;
        this.audioBuffers.set(id, audio);
        return audio;
      } catch (error) {
        this.audioBytes -= estimate;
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
    }
  }
  stopVoice(id) {
    const voice = this.voices.get(id);
    if (!voice) return;
    try {
      voice.source.stop();
    } catch {}
    voice.source.disconnect();
    voice.gain.disconnect();
    voice.panner?.disconnect();
    this.voices.delete(id);
  }
  stopVoices() {
    for (const id of [...this.voices.keys()]) this.stopVoice(id);
  }
  reset() {
    this.generation++;
    this.clearInput();
    this.stopVoices();
    this.lastTick = -1;
    this.nodes.forEach((node) => node.remove());
    this.nodes.clear();
  }
  update(snapshot, { running = false, playing = false, camera = null } = {}) {
    this.enabled = playing && running;
    if (!playing) {
      this.layer.hidden = true;
      this.stopVoices();
      return;
    }
    this.layer.hidden = false;
    this.syncInputMaps(snapshot.scene);
    this.renderUi(snapshot.scene);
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
    const poses = new Map(snapshot.entities.map((entity) => [entity.id, entity]));
    const alive = new Set();
    if (camera) {
      const listener = this.audioContext.listener,
        { eye, forward, up } = cameraListener(camera),
        time = this.audioContext.currentTime;
      setAudioPosition(listener, eye, time);
      if (listener.forwardX) {
        [listener.forwardX, listener.forwardY, listener.forwardZ].forEach((p, i) =>
          p.setValueAtTime(forward[i], time),
        );
        [listener.upX, listener.upY, listener.upZ].forEach((p, i) => p.setValueAtTime(up[i], time));
      } else listener.setOrientation?.(...forward, ...up);
    }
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
          if (
            !this.audioFailures.has(source.asset) &&
            !this.audioLoads.has(source.asset) &&
            this.audioLoads.size < 4
          )
            this.loadAudio(source.asset).catch(this.onError);
          continue;
        }
        const offset = transport.position_ticks / 60;
        if (!source.looped && offset >= buffer.duration) continue;
        if (this.voices.size >= 64) continue;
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
        voice = { source: audio, gain, panner, token };
        this.voices.set(id, voice);
        audio.onended = () => {
          if (this.voices.get(id) === voice) {
            audio.disconnect();
            gain.disconnect();
            panner?.disconnect();
            this.voices.delete(id);
          }
        };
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
    for (const id of [...this.voices.keys()]) if (!alive.has(id)) this.stopVoice(id);
  }
  renderUi(scene) {
    const alive = new Set();
    for (const [id, entity] of Object.entries(scene.entities)) {
      const ui = entity.components['engine.ui@1'];
      if (!ui) continue;
      alive.add(id);
      const runtime = entity.components['engine.ui_state@1'];
      let node = this.nodes.get(id);
      const tag = ui.kind === 'button' ? 'BUTTON' : 'DIV';
      if (node && node.tagName !== tag) {
        node.remove();
        this.nodes.delete(id);
        node = null;
      }
      if (!node) {
        node = document.createElement(tag);
        node.className = `game-ui-element game-ui-${ui.kind}`;
        node.dataset.entityId = id;
        node.addEventListener('click', () => {
          if (this.enabled && node.dataset.action) this.pulse(node.dataset.action);
          this.unlockAudio().catch(this.onError);
        });
        this.nodes.set(id, node);
        this.layer.append(node);
      }
      node.hidden = !(runtime?.visible ?? ui.visible);
      node.textContent = runtime?.text ?? ui.text;
      node.dataset.action = ui.action || '';
      if (ui.kind === 'button') node.disabled = !this.enabled;
      const [x, y, w, h] = ui.rect;
      const style = node.style;
      style.width = `${w}px`;
      style.height = `${h}px`;
      style.color = rgba(ui.color);
      style.background = rgba(ui.background);
      style.fontSize = `${ui.font_size}px`;
      style.zIndex = String(ui.z_index);
      style.left = 'auto';
      style.top = 'auto';
      style.right = 'auto';
      style.bottom = 'auto';
      style.transform = '';
      if (ui.fit_viewport) {
        const rect = fittedUiRect(ui, this.layer.clientWidth, this.layer.clientHeight);
        style.left = `${rect[0]}px`;
        style.top = `${rect[1]}px`;
        style.width = `${rect[2]}px`;
        style.height = `${rect[3]}px`;
      } else if (ui.anchor === 'center') {
        style.left = `calc(50% + ${x}px)`;
        style.top = `calc(50% + ${y}px)`;
        style.transform = 'translate(-50%,-50%)';
      } else {
        style[ui.anchor.endsWith('right') ? 'right' : 'left'] = `${x}px`;
        style[ui.anchor.startsWith('bottom') ? 'bottom' : 'top'] = `${y}px`;
      }
    }
    for (const [id, node] of this.nodes)
      if (!alive.has(id)) {
        node.remove();
        this.nodes.delete(id);
      }
  }
}
const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
const rgba = (color) =>
  `rgba(${color
    .slice(0, 3)
    .map((n) => Math.round(clamp(n, 0, 1) * 255))
    .join(',')},${clamp(color[3], 0, 1)})`;
function setAudioPosition(target, position, time) {
  if (target.positionX) {
    [target.positionX, target.positionY, target.positionZ].forEach((param, i) =>
      param.setValueAtTime(position[i], time),
    );
  } else target.setPosition?.(...position);
}

// Same pixel-layout contract as engine_features::layout_ui. Viewport fitting
// changes presentation only; simulation still decides UI text, visibility and actions.
export function fittedUiRect(ui, width, height) {
  width = Math.max(1, width || 1);
  height = Math.max(1, height || 1);
  const [x, y, authoredW, authoredH] = ui.rect;
  const centered = ui.anchor === 'center';
  const w = Math.max(1, Math.min(authoredW, width - (centered ? 0 : 2 * Math.max(0, x))));
  const h = Math.max(1, Math.min(authoredH, height - (centered ? 0 : 2 * Math.max(0, y))));
  const left = centered ? (width - w) / 2 + x : ui.anchor.endsWith('right') ? width - x - w : x;
  const top = centered ? (height - h) / 2 + y : ui.anchor.startsWith('bottom') ? height - y - h : y;
  return [clamp(left, 0, width - w), clamp(top, 0, height - h), w, h];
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

export class SaveSlots {
  constructor(project, scene) {
    this.prefix = `${project}:${scene}:`;
    this.database = null;
  }
  async db() {
    if (this.database) return this.database;
    this.database = await new Promise((resolve, reject) => {
      const request = indexedDB.open('rust-engine-saves', 1);
      request.onupgradeneeded = () => request.result.createObjectStore('saves', { keyPath: 'id' });
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    return this.database;
  }
  key(slot) {
    if (!/^[a-zA-Z0-9_-]{1,64}$/.test(slot))
      throw new Error('Save slot must contain 1–64 letters, digits, underscores or hyphens');
    return this.prefix + slot;
  }
  async operation(mode, operation) {
    const db = await this.db();
    return new Promise((resolve, reject) => {
      const transaction = db.transaction('saves', mode);
      const request = operation(transaction.objectStore('saves'));
      let result;
      request.onsuccess = () => {
        result = request.result;
      };
      transaction.oncomplete = () => resolve(result);
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () =>
        reject(transaction.error || new Error('Save transaction aborted'));
    });
  }
  async write(slot, json) {
    if (new TextEncoder().encode(json).length > 8 * 1024 * 1024)
      throw new Error('Save exceeds 8 MiB');
    const save = JSON.parse(json);
    const item = {
      id: this.key(slot),
      slot,
      label: save.label,
      format: save.format,
      world_id: save.format === 'engine-session-save' ? save.world_id : undefined,
      active_scene: save.format === 'engine-session-save' ? save.active_scene : undefined,
      session_tick: save.format === 'engine-session-save' ? save.session_tick : undefined,
      tick: save.checkpoint.tick,
      build: save.checkpoint.catalog_hash,
      updated_at: new Date().toISOString(),
      json,
    };
    await this.operation('readwrite', (store) => store.put(item));
    return { ...item, json: undefined };
  }
  async read(slot) {
    const item = await this.operation('readonly', (store) => store.get(this.key(slot)));
    if (!item) throw new Error(`No save exists in slot ${slot}`);
    return item.json;
  }
  async list() {
    const items = await this.operation('readonly', (store) => store.getAll());
    return items
      .filter((item) => item.id.startsWith(this.prefix))
      .map(({ json, ...metadata }) => metadata)
      .sort((a, b) => b.updated_at.localeCompare(a.updated_at));
  }
  async remove(slot) {
    await this.operation('readwrite', (store) => store.delete(this.key(slot)));
  }
}
