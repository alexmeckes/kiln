import { GameHostUi } from './game-host-ui.js';
import { AudioDevice } from './game-host-audio.js';
export { cameraListener, wavDecodedBytes } from './game-host-audio.js';

// Browser devices, UI and local storage adapt the engine's serialized contracts.
// Simulation decisions, input mapping and playback clocks remain in Rust.
export class GameHost extends AudioDevice {
  constructor(
    canvas,
    layer,
    {
      onError = () => {},
      onAudioError = () => {},
      assetUrl = (id) => `./assets/${id}`,
      pointerWorld = () => null,
      pointerRay = () => null,
      inspectAudio = null,
      decodeFlac = null,
      decodeCompressed = null,
    } = {},
  ) {
    super({ onError: onAudioError, assetUrl, inspectAudio, decodeFlac, decodeCompressed });
    const audioError = (error) =>
      this.reportAudio('context_failed', error?.message || String(error));
    this.canvas = canvas;
    this.layer = layer;
    this.onError = onError;
    this.assetUrl = assetUrl;
    this.pointerWorld = pointerWorld;
    this.pointerRay = pointerRay;
    this.pointer = null;
    this.ray = null;
    this.pointerCanvas = null;
    this.pointerClient = null;
    this.captureResetPending = false;
    this.pointerButtons = new Set();
    this.keys = new Set();
    this.keysPressed = new Set();
    this.buttons = new Set();
    this.delta = [0, 0];
    this.wheel = 0;
    this.pulses = {};
    this.ui = new GameHostUi(layer, {
      pulse: (action, value) => this.pulse(action, value),
      unlock: () => this.unlockAudio().catch(audioError),
      onError,
    });
    this.nodes = this.ui.nodes;
    this.enabled = false;
    this.keyboardCodes = new Set();
    this.gamepadButtons = new Set();
    this.mapsPresent = false;
    const editing = (event) =>
      ['INPUT', 'TEXTAREA', 'SELECT'].includes(event.target?.tagName) ||
      event.target?.isContentEditable;
    window.addEventListener('keydown', (event) => {
      if (editing(event)) return;
      // The player may route a registered pause command while gameplay input is
      // disabled. Rust still maps the physical sample to its logical action.
      if (this.onControlSample?.({ keys: [event.code] }, event.repeat)) {
        this.keys.delete(event.code);
        this.keysPressed.delete(event.code);
        event.preventDefault();
        return;
      }
      if (!this.enabled) return;
      if (this.ui.keyDown(event)) {
        this.keys.delete(event.code);
        this.keysPressed.delete(event.code);
        return;
      }
      // A repeat arriving after capture loss must not resurrect a cleared key.
      // Only a fresh keydown can establish ownership of a held gameplay key.
      if (event.repeat && !this.keys.has(event.code)) return;
      this.keys.add(event.code);
      if (!event.repeat) this.keysPressed.add(event.code);
      if (!event.repeat) this.unlockAudio().catch(audioError);
      if (this.keyboardCodes.has(event.code)) event.preventDefault();
    });
    window.addEventListener('keyup', (event) => {
      this.ui.keyUp(event);
      this.keys.delete(event.code);
    });
    canvas.addEventListener('pointerdown', (event) => {
      if (this.enabled && !event.defaultPrevented) {
        this.ui.leaveFocus();
        this.updatePointer(event);
        this.buttons.add(event.button);
        this.pointerButtons.add(event.button);
        canvas.setPointerCapture?.(event.pointerId);
        if (event.pointerType === 'touch') event.preventDefault();
        this.unlockAudio().catch(audioError);
      }
    });
    window.addEventListener('pointerup', (event) => {
      if (!event.defaultPrevented) this.buttons.delete(event.button);
    });
    window.addEventListener('pointercancel', (event) => {
      if (event.defaultPrevented) return;
      this.buttons.clear();
      this.pointerButtons.clear();
      this.pointer = null;
      this.ray = null;
      this.pointerCanvas = null;
      this.pointerClient = null;
    });
    canvas.addEventListener('lostpointercapture', () => this.buttons.clear());
    canvas.addEventListener('pointerleave', () => {
      this.pointerCanvas = null;
      this.pointerClient = null;
      this.pointer = null;
      this.ray = null;
    });
    canvas.addEventListener('pointermove', (event) => {
      if (this.enabled && !event.defaultPrevented) {
        const previous = this.pointerClient;
        if (this.updatePointer(event) && previous) {
          for (let axis = 0; axis < 2; axis++)
            this.delta[axis] = clamp(
              this.delta[axis] + this.pointerClient[axis] - previous[axis],
              -10000,
              10000,
            );
        }
      }
    });
    canvas.addEventListener(
      'wheel',
      (event) => {
        if (!this.enabled) return;
        this.wheel = clamp(
          this.wheel + wheelPixels(event, this.canvas.getBoundingClientRect?.().height),
          -10000,
          10000,
        );
        if (this.wheelBound) event.preventDefault();
      },
      { passive: false },
    );
    canvas.addEventListener('contextmenu', (event) => {
      if (this.enabled) event.preventDefault();
    });
    window.addEventListener('blur', () => {
      this.pointerCanvas = null;
      this.clearInput();
    });
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) {
        this.pointerCanvas = null;
        this.clearInput();
        this.stopVoices();
      }
    });
  }
  get enabled() {
    return this._enabled;
  }
  set enabled(value) {
    const enabled = Boolean(value);
    if (this._enabled && !enabled) this.clearInput();
    this._enabled = enabled;
    this.ui.setEnabled(enabled);
  }
  uiState() {
    return this.ui.state();
  }
  updatePointer(event) {
    const rect = this.canvas.getBoundingClientRect?.();
    if (
      !rect?.width ||
      !rect?.height ||
      !Number.isFinite(event.clientX) ||
      !Number.isFinite(event.clientY)
    )
      return false;
    this.pointerClient = [event.clientX, event.clientY];
    const nx = (event.clientX - rect.left) / rect.width,
      ny = (event.clientY - rect.top) / rect.height;
    this.pointerCanvas = [nx, ny];
    this.refreshPointer();
    return true;
  }
  refreshPointer() {
    if (!this.enabled || !this.pointerCanvas) {
      this.pointer = null;
      this.ray = null;
      return;
    }
    try {
      const point = this.pointerWorld(...this.pointerCanvas);
      this.pointer = point && point.slice(0, 2).every(Number.isFinite) ? point.slice(0, 2) : null;
      this.ray = this.pointerRay(...this.pointerCanvas);
    } catch (error) {
      this.pointer = null;
      this.ray = null;
      this.onError(error);
    }
  }
  configure(scene, transition = null) {
    if (transition) this.transitionAudio(transition);
    else this.configureAudio(scene);
    this.ui.reset();
    this.clearInput();
    this.keyboardCodes.clear();
    this.mapsPresent = false;
    this.syncInputMaps(scene);
  }
  // Bounded read-only device counters; no mutation bridge or simulation state.
  deviceState() {
    return {
      ...this.audioDeviceState(),
      held_keys: this.keys.size,
      held_buttons: this.buttons.size,
      queued_pulses: Object.keys(this.pulses).length,
      ui_pointers: this.ui.pointers.size,
    };
  }
  syncInputMaps(scene) {
    this.keyboardCodes.clear();
    this.gamepadButtons.clear();
    this.mapsPresent = false;
    this.wheelBound = false;
    for (const entity of Object.values(scene.entities)) {
      const map = entity.components['engine.input_map@1'];
      if (map) {
        this.mapsPresent = true;
        for (const b of map.bindings) {
          if (b.kind === 'mouse_axis' && b.axis === 'wheel') this.wheelBound = true;
          if (b.kind === 'keyboard') this.keyboardCodes.add(b.code);
          if (b.kind === 'gamepad_button') this.gamepadButtons.add(`${b.gamepad}:${b.button}`);
        }
      }
    }
  }
  clearInput() {
    this.pointerClient = null;
    this.captureResetPending = true;
    this.ui.clearInput();
    this.keys.clear();
    this.keysPressed.clear();
    this.buttons.clear();
    this.pointerButtons.clear();
    this.pointer = null;
    this.ray = null;
    this.delta = [0, 0];
    this.wheel = 0;
    this.pulses = {};
  }
  pulse(action, value = 1) {
    if (this.onControlAction?.(action, value)) return;
    this.pulses[action] = value;
  }
  sampleGamepads() {
    return Array.from(navigator.getGamepads?.() || [])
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
  }
  sample() {
    // Camera motion changes the world point even without a pointer event.
    // Sample using the same camera observation as this fixed input boundary.
    this.refreshPointer();
    const pads = this.sampleGamepads();
    this.ui.gamepads(
      pads,
      performance.now(),
      (pad, button) => !this.gamepadButtons.has(`${pad}:${button}`),
    );
    const sample = {
      // Preserve a complete press/release between fixed ticks for one sample.
      keys: (this.ui.widgets.active()
        ? []
        : [...new Set([...this.keys, ...this.keysPressed])]
      ).filter((code) => !this.ui.capturesKey(code)),
      mouse_buttons: [...new Set([...this.buttons, ...this.pointerButtons])],
      pointer_world: this.pointer,
      pointer_ray: this.ray,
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
    const sample = this.sample();
    const result = this.mapsPresent
      ? JSON.parse(simulation.map_input(JSON.stringify(sample)))
      : { actions: { ...fallback.actions } };
    const controls = this.ui.controls();
    if (controls.controls.length) {
      if (!simulation.map_ui_input)
        throw new Error('This runtime does not provide UI control mapping');
      const mapped = JSON.parse(simulation.map_ui_input(JSON.stringify(controls)));
      for (const [action, value] of Object.entries(mapped.actions))
        result.actions[action] = clamp((result.actions[action] || 0) + value, -1, 1);
    }
    for (const [action, value] of Object.entries(this.pulses))
      result.actions[action] = clamp((result.actions[action] || 0) + value, -1, 1);
    this.pulses = {};
    const resetCapture = this.captureResetPending && simulation.has_input_contexts?.();
    const messages = this.ui.widgets.messages(resetCapture ? 31 : 32);
    if (resetCapture) {
      messages.unshift({
        channel: 'engine.input_capture_reset@1',
        entity: '00000000-0000-0000-0000-000000000000',
        payload: {},
      });
    }
    this.captureResetPending = false;
    if (messages.length) result.messages = messages;
    return result;
  }
  reset() {
    this.resetAudio();
    this.clearInput();
    this.ui.reset();
  }
  update(
    snapshot,
    { simulation, running = false, audioRunning = running, playing = false, camera = null } = {},
  ) {
    this.enabled = playing && running;
    if (!playing) {
      this.layer.hidden = true;
      this.stopVoices();
      return;
    }
    this.layer.hidden = false;
    this.syncInputMaps(snapshot.scene);
    this.renderUi(snapshot.scene, simulation);
    this.updateAudio(snapshot, { running: audioRunning, playing, camera });
  }
  renderUi(scene, simulation) {
    this.ui.render(scene, simulation);
  }
}
const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
export class SaveSlots {
  constructor(project, scene, storage = null) {
    this.prefix = `${project}:${scene}:`;
    this.database = null;
    this.storage = storage;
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
    // Native storage has Promise-backed operations and commits before resolving.
    // IndexedDB retains its transaction-completion boundary below.
    if (this.storage) return operation(this.storage);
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

// Match native logical-pixel units, independent of framebuffer pixel density.
// A physical notch has no portable magnitude; line-mode observations use 24 px.
export function wheelPixels(event, viewportHeight) {
  const mode = event.deltaMode ?? 0;
  const factor = mode === 0 ? 1 : mode === 1 ? 24 : mode === 2 ? viewportHeight : 0;
  const value = event.deltaY * factor;
  return Number.isFinite(value) ? clamp(value, -10000, 10000) : 0;
}
