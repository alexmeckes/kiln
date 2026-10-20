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
      projectWorldPoints = null,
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
    this.projectWorldPoints = projectWorldPoints;
    this.pointer = null;
    this.ray = null;
    this.pointerCanvas = null;
    this.pointerClient = null;
    this.captureResetPending = false;
    this.pointerLocked = false;
    this.pointerLockAllowed = false;
    this.pointerLockError = null;
    this.pointerLockGeneration = 0;
    this.pointerLockRequest = null;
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
      if (event.code === 'Escape') this.releasePointerLock();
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
        this.releasePointerForUi();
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
        if (
          event.button === 0 &&
          event.pointerType !== 'touch' &&
          this.pointerLockAllowed &&
          !this.pointerLocked &&
          this.requestPointerLock()
        ) {
          this.unlockAudio().catch(audioError);
          return; // Consume acquisition immediately, including asynchronous grants.
        }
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
      if (this.pointerLocked) return;
      this.pointerCanvas = null;
      this.pointerClient = null;
      this.pointer = null;
      this.ray = null;
    });
    canvas.addEventListener('pointermove', (event) => {
      if (this.enabled && !event.defaultPrevented) {
        if (this.pointerLocked) {
          // Captured motion is relative and does not stop at the viewport edge.
          // OS/browser acceleration and relative units remain device-specific.
          for (const [axis, value] of [event.movementX, event.movementY].entries())
            if (Number.isFinite(value))
              this.delta[axis] = clamp(this.delta[axis] + value, -10000, 10000);
          return;
        }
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
    document.addEventListener('pointerlockchange', () => {
      const locked = document.pointerLockElement === this.canvas;
      const pending = this.pointerLockRequest;
      if (
        locked &&
        (!this.enabled ||
          !this.pointerLockAllowed ||
          (!this.pointerLocked &&
            (!pending || pending.cancelled || pending.generation !== this.pointerLockGeneration)))
      ) {
        this.releasePointerLock();
        return;
      }
      if (locked) this.pointerLockRequest = null;
      else {
        this.pointerLockGeneration++;
        this.pointerLockRequest = null;
      }
      if (locked !== this.pointerLocked) {
        if (!locked) this.pointerCanvas = null;
        // Acquisition/release are device ownership boundaries, just like blur.
        // Clearing here prevents the click that acquired capture from firing.
        this.pointerLocked = locked;
        this.clearInput(false, true);
        if (locked) this.pointerCanvas = [0.5, 0.5];
      }
    });
    document.addEventListener('pointerlockerror', () => {
      if (!this.pointerLockRequest?.cancelled)
        this.pointerLockError = 'Pointer lock was refused by the browser';
      this.pointerLockRequest = null;
      this.clearInput();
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
  requestPointerLock() {
    if (
      !this.enabled ||
      !this.pointerLockAllowed ||
      this.pointerLocked ||
      this.pointerLockError ||
      this.ui.focused ||
      this.ui.pointers.size ||
      this.ui.widgets.active()
    )
      return false;
    // A cancelled request can still grant later. Do not issue a replacement
    // until its completion/error event settles ownership of this canvas.
    if (this.pointerLockRequest) return !this.pointerLockRequest.cancelled;
    if (!this.canvas.requestPointerLock || !document.exitPointerLock) {
      this.pointerLockError = 'This browser does not support pointer lock';
      return false;
    }
    const pending = { generation: this.pointerLockGeneration, cancelled: false };
    this.pointerLockRequest = pending;
    this.clearInput(false);
    try {
      const request = this.canvas.requestPointerLock();
      request?.then?.(
        () => {
          if (
            this.pointerLockRequest === pending &&
            (pending.cancelled || pending.generation !== this.pointerLockGeneration)
          )
            this.releasePointerLock();
        },
        () => {
          if (this.pointerLockRequest === pending) this.pointerLockRequest = null;
          if (!pending.cancelled)
            this.pointerLockError = 'Pointer lock requires an accepted user gesture';
        },
      );
      return true;
    } catch {
      this.pointerLockRequest = null;
      this.pointerLockError = 'Pointer lock requires an accepted user gesture';
      return false;
    }
  }
  releasePointerForUi() {
    if (
      (this.pointerLocked || (this.pointerLockRequest && !this.pointerLockRequest.cancelled)) &&
      (this.ui.focused || this.ui.pointers.size || this.ui.widgets.active())
    ) {
      this.releasePointerLock();
      this.clearInput(false, true); // Retain the UI focus/edit that took ownership.
    }
  }
  releasePointerLock() {
    this.pointerLockGeneration++;
    if (this.pointerLockRequest) this.pointerLockRequest.cancelled = true;
    if (document.pointerLockElement === this.canvas) document.exitPointerLock?.();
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
    if (this.pointerLocked) {
      this.pointerCanvas = [0.5, 0.5];
      this.refreshPointer();
      return true;
    }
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
    this.pointerLockError = null;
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
      pointer_locked: this.pointerLocked,
      pointer_lock_allowed: this.pointerLockAllowed,
      pointer_lock_supported: Boolean(this.canvas.requestPointerLock && document.exitPointerLock),
      pointer_lock_error: this.pointerLockError,
      pointer_lock_pending: Boolean(this.pointerLockRequest && !this.pointerLockRequest.cancelled),
    };
  }
  syncInputMaps(scene) {
    this.keyboardCodes.clear();
    this.gamepadButtons.clear();
    this.mapsPresent = false;
    this.wheelBound = false;
    this.pointerLockAllowed = false;
    for (const entity of Object.values(scene.entities)) {
      const map = entity.components['engine.input_map@1'];
      if (map) {
        this.mapsPresent = true;
        this.pointerLockAllowed ||= map.pointer_lock === true;
        for (const b of map.bindings) {
          if (b.kind === 'mouse_axis' && b.axis === 'wheel') this.wheelBound = true;
          if (b.kind === 'keyboard') this.keyboardCodes.add(b.code);
          if (b.kind === 'gamepad_button') this.gamepadButtons.add(`${b.gamepad}:${b.button}`);
        }
      }
    }
    if (!this.pointerLockAllowed) this.releasePointerLock();
  }
  clearInput(releasePointer = true, preserveUi = false) {
    if (releasePointer) this.releasePointerLock();
    this.pointerClient = null;
    this.captureResetPending = true;
    if (!preserveUi) this.ui.clearInput();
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
    this.releasePointerForUi();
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
    {
      simulation,
      running = false,
      audioRunning = running,
      playing = false,
      camera = null,
      alpha = 1,
    } = {},
  ) {
    this.enabled = playing && running;
    if (!playing) {
      this.layer.hidden = true;
      this.stopVoices();
      return;
    }
    this.layer.hidden = false;
    this.syncInputMaps(snapshot.scene);
    this.renderUi(snapshot.scene, simulation, alpha);
    this.updateAudio(snapshot, { running: audioRunning, playing, camera });
  }
  renderUi(scene, simulation, alpha = 1) {
    this.ui.render(scene, simulation, this.projectWorldPoints, alpha);
    this.releasePointerForUi();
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
