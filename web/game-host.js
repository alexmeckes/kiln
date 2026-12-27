import { GameHostUi } from './game-host-ui.js';
import { ControllerDevice } from './controller-device.js';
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
      presentUiViews = null,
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
    this.presentUiViews = presentUiViews;
    this.hadUiViews = false;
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
    this.controllers = new ControllerDevice();
    window.addEventListener('gamepaddisconnected', (event) =>
      this.controllers.disconnect(event.gamepad.index),
    );
    this.controllerConnections = new Map();
    this.controllerSimulation = null;
    this.inputPreferences = { version: 1, overrides: [] };
    this.preferenceKey = null;
    this.controllerUiHeld = new Set();
    this.controllerUiAxes = new Set();
    this.rumbleCursor = null;
    this.rumbleActive = new Map();
    this.mapsPresent = false;
    const editing = (event) =>
      ['INPUT', 'TEXTAREA', 'SELECT'].includes(event.target?.tagName) ||
      event.target?.isContentEditable;
    window.addEventListener('keydown', (event) => {
      if (event.code === 'Escape') this.releasePointerLock();
      if (editing(event)) return;
      if (this.ui.modalActive() && this.ui.keyDown(event)) return;
      if (this.ui.modalActive()) {
        event.preventDefault();
        return;
      }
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
      if (this.ui.modalActive()) {
        event.preventDefault();
        return;
      }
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
      if (this.ui.modalActive()) return;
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
        if (!this.enabled || this.ui.modalActive()) return;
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
      this.ui.modalActive() ||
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
      (this.ui.modalActive() ||
        this.ui.focused ||
        this.ui.pointers.size ||
        this.ui.widgets.active())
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
    this.presentUiViews?.(null, this.ui.report, 1, 0, 0);
    this.hadUiViews = false;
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
      controllers: [...this.controllers.observations.values()],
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
  syncInputMaps(scene, simulation = null) {
    this.keyboardCodes.clear();
    this.gamepadButtons.clear();
    this.mapsPresent = false;
    this.wheelBound = false;
    this.pointerLockAllowed = false;
    const maps = simulation?.input_maps_json
      ? JSON.parse(simulation.input_maps_json())
      : Object.values(scene.entities).map((entity) => entity.components['engine.input_map@1']);
    for (const map of maps) {
      if (map) {
        this.mapsPresent = true;
        this.pointerLockAllowed ||= map.pointer_lock === true;
        for (const b of map.bindings) {
          if (b.kind === 'mouse_axis' && b.axis === 'wheel') this.wheelBound = true;
          if (b.kind === 'keyboard') this.keyboardCodes.add(b.code);
          if (b.kind === 'gamepad_button') this.gamepadButtons.add(`${b.gamepad}:${b.button}`);
          if (b.kind === 'gamepad_player_button')
            for (const [slot, state] of this.controllerConnections)
              if (state.player === b.player) this.gamepadButtons.add(`${slot}:${b.button}`);
        }
      }
    }
    if (!this.pointerLockAllowed) this.releasePointerLock();
  }
  clearInput(releasePointer = true, preserveUi = false) {
    if (releasePointer) this.releasePointerLock();
    this.pointerClient = null;
    this.captureResetPending = true;
    this.controllers.reset();
    this.controllerResetPending = true;
    this.rumbleCursor = null;
    this.rumbleActive.clear();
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
  sampleGamepads(simulation = null) {
    const pads = this.controllers.sample();
    if (simulation) this.syncControllers(simulation, pads);
    return pads;
  }
  syncControllers(simulation, pads) {
    if (!simulation.controller_connect) return;
    if (this.controllerSimulation !== simulation) {
      this.controllers.reset();
      this.controllerConnections.clear();
      this.rumbleCursor = null;
      this.rumbleActive.clear();
      this.controllerSimulation = simulation;
      simulation.set_input_preferences(JSON.stringify(this.inputPreferences));
    }
    if (this.controllerResetPending) {
      simulation.controller_reset();
      this.controllerResetPending = false;
    }
    for (const [slot, state] of this.controllerConnections) {
      if (this.controllers.identities.get(slot) !== state.identity) {
        simulation.controller_disconnect(JSON.stringify(state.connection));
        this.controllerConnections.delete(slot);
      }
    }
    for (const [slot, identity] of this.controllers.identities) {
      if (!this.controllerConnections.has(slot))
        this.controllerConnections.set(slot, {
          identity,
          connection: JSON.parse(simulation.controller_connect(slot)),
          player: null,
        });
      const state = this.controllerConnections.get(slot);
      simulation.controller_sample(JSON.stringify(state.connection), JSON.stringify(pads[slot]));
      // A fresh standard Start gesture explicitly joins; enumeration never claims.
      const start = (pads[slot].buttons[9] || 0) > 0.5;
      if (start && !state.joinHeld && state.player === null) {
        const claimed = new Set(
          [...this.controllerConnections.values()].map((state) => state.player),
        );
        const player = Array.from({ length: 8 }, (_, player) => player).find(
          (player) => !claimed.has(player),
        );
        if (player !== undefined) {
          this.claimController(slot, player);
          this.canvas.tabIndex = this.canvas.tabIndex >= 0 ? this.canvas.tabIndex : 0;
          this.canvas.focus?.({ preventScroll: true });
        }
      }
      state.joinHeld = start;
    }
  }
  controllerState() {
    return [...this.controllerConnections.entries()].map(([slot, { connection, player }]) => ({
      ...connection,
      player,
      capabilities: { ...this.controllers.observations.get(slot) },
    }));
  }
  claimController(slot, player) {
    const state = this.controllerConnections.get(slot);
    if (!state) throw new Error('Controller is not connected');
    this.controllerSimulation.controller_claim(JSON.stringify(state.connection), player);
    state.player = player;
    this.controllers.stop(slot);
  }
  releaseController(slot) {
    const state = this.controllerConnections.get(slot);
    if (!state) throw new Error('Controller is not connected');
    this.controllerSimulation.controller_release(JSON.stringify(state.connection));
    state.player = null;
    this.controllers.stop(slot);
  }
  configureInputPreferences(scope, storage = globalThis.localStorage) {
    if (typeof scope !== 'string' || !scope.length || scope.length > 256)
      throw new Error('Input preferences require a bounded application scope');
    const key = `engine.input-preferences.v1:${scope}`;
    const stored = storage?.getItem(key);
    if (stored && stored.length > 65536) throw new Error('Input preferences exceed 64 KiB');
    const candidate = stored ? JSON.parse(stored) : { version: 1, overrides: [] };
    if (this.controllerSimulation) this.setInputPreferences(candidate, false);
    else this.inputPreferences = candidate;
    this.preferenceKey = key;
    this.preferenceStorage = storage;
  }
  setInputPreferences(preferences, persist = true) {
    if (!this.controllerSimulation) throw new Error('Input preferences require an active runtime');
    const encoded = JSON.stringify(preferences);
    const conflicts = JSON.parse(this.controllerSimulation.set_input_preferences(encoded));
    this.inputPreferences = JSON.parse(encoded);
    this.controllers.reset();
    if (persist && this.preferenceKey) this.preferenceStorage?.setItem(this.preferenceKey, encoded);
    return conflicts;
  }
  async rumbleController(slot, intent) {
    const state = this.controllerConnections.get(slot);
    if (!state) return false;
    this.controllerSimulation.controller_validate_rumble(
      JSON.stringify({ connection: state.connection, ...intent }),
    );
    return this.controllers.rumble(slot, intent);
  }

  updateControllerFeedback(simulation, running) {
    if (!simulation?.controller_feedback) return;
    const report = JSON.parse(
      simulation.controller_feedback(
        BigInt(this.rumbleCursor ?? 0),
        JSON.stringify([...this.rumbleActive.values()]),
      ),
    );
    const baseline = this.rumbleCursor === null || !running || report.lost;
    this.rumbleCursor = report.cursor;
    for (const [slot, serial] of this.rumbleActive)
      if (baseline || !report.live.includes(serial)) {
        this.controllers.stop(slot);
        this.rumbleActive.delete(slot);
      }
    if (baseline) return;
    for (const intent of report.intents) {
      const entry = [...this.controllerConnections.entries()].find(
        ([, state]) => state.player === intent.player,
      );
      if (!entry) continue;
      const [slot] = entry;
      this.rumbleActive.set(slot, intent.serial);
      this.rumbleController(slot, {
        strong: intent.strong,
        weak: intent.weak,
        duration_ms: intent.duration_ms,
      }).catch(this.onError);
    }
  }
  sample(simulation = null) {
    this.releasePointerForUi();
    // Camera motion changes the world point even without a pointer event.
    // Sample using the same camera observation as this fixed input boundary.
    this.refreshPointer();
    const pads = this.sampleGamepads();
    const beforeUi = pads.map((pad) => [...pad.buttons]);
    const uiOwned = Boolean(this.ui.modalActive() || this.ui.focused || this.ui.navigationScroll);
    this.ui.gamepads(
      pads,
      performance.now(),
      (pad, button) => !this.gamepadButtons.has(`${pad}:${button}`),
    );
    pads.forEach((pad, slot) =>
      pad.buttons.forEach((value, button) => {
        const key = `${slot}:${button}`;
        if (beforeUi[slot][button] > 0.5 && (value === 0 || this.ui.modalActive()))
          this.controllerUiHeld.add(key);
        if (!(beforeUi[slot][button] > 0.5)) this.controllerUiHeld.delete(key);
        if (this.controllerUiHeld.has(key)) pad.buttons[button] = 0;
      }),
    );
    pads.forEach((pad, slot) =>
      pad.axes.forEach((value, axis) => {
        const key = `${slot}:${axis}`;
        if (Math.abs(value) <= 0.1) this.controllerUiAxes.delete(key);
        else if (uiOwned || this.ui.focused || this.ui.navigationScroll)
          this.controllerUiAxes.add(key);
        if (
          uiOwned ||
          this.ui.focused ||
          this.ui.navigationScroll ||
          this.controllerUiAxes.has(key)
        )
          pad.axes[axis] = 0;
      }),
    );
    if (this.ui.modalActive())
      for (const pad of pads) {
        pad.buttons.fill(0);
        pad.axes.fill(0);
      }
    if (simulation) this.syncControllers(simulation, pads);
    const sample = {
      // Preserve a complete press/release between fixed ticks for one sample.
      keys: (this.ui.widgets.active()
        ? []
        : [...new Set([...this.keys, ...this.keysPressed])]
      ).filter((code) => !this.ui.capturesKey(code)),
      mouse_buttons: this.ui.modalActive()
        ? []
        : [...new Set([...this.buttons, ...this.pointerButtons])],
      pointer_world: this.ui.modalActive() ? null : this.pointer,
      pointer_ray: this.ui.modalActive() ? null : this.ray,
      mouse_delta: this.ui.modalActive() ? [0, 0] : [...this.delta],
      wheel: this.ui.modalActive() ? 0 : this.wheel,
      gamepads: pads,
    };
    this.delta = [0, 0];
    this.wheel = 0;
    this.pointerButtons.clear();
    this.keysPressed.clear();
    return sample;
  }
  input(simulation, fallback = { actions: {} }, { platformBatch = null } = {}) {
    const sample = this.sample(simulation);
    const result = this.mapsPresent
      ? JSON.parse(simulation.map_input(JSON.stringify(sample)))
      : { actions: this.ui.modalActive() ? {} : { ...fallback.actions } };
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
    // D9 lane order: actions, kernel messages (the capture reset), the platform batch, then
    // the UI adapters into the capacity that remains. Without a platform host (the dev
    // player) the lane is the one it always was.
    const kernel = resetCapture
      ? [
          {
            channel: 'engine.input_capture_reset@1',
            entity: '00000000-0000-0000-0000-000000000000',
            payload: {},
          },
        ]
      : [];
    const platform = platformBatch
      ? platformBatch({ actions: result.actions, messages: kernel })
      : [];
    const lead = [...kernel, ...platform];
    const drag = this.ui.dragMessages();
    const encodedBytes = (value) => new TextEncoder().encode(JSON.stringify(value)).byteLength;
    const capacity = platformBatch
      ? Math.min(UI_ADAPTER_MESSAGES, 32 - lead.length)
      : 32 - lead.length;
    const budget = platformBatch
      ? Math.min(
          UI_ADAPTER_BYTES,
          ENVELOPE_BYTES - encodedBytes({ actions: result.actions, messages: lead }),
        )
      : 48 * 1024;
    const messages = [
      ...lead,
      ...drag,
      ...this.ui.widgets.messages(capacity - drag.length, budget - encodedBytes(drag)),
    ];
    this.captureResetPending = false;
    if (messages.length) result.messages = messages;
    return result;
  }
  reset() {
    this.resetAudio();
    this.ui.reset();
    this.presentUiViews?.(null, this.ui.report, 1, 0, 0);
    this.hadUiViews = false;
    this.clearInput();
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
    this.updateControllerFeedback(simulation, playing && running);
    if (!playing) {
      this.layer.hidden = true;
      if (this.hadUiViews) {
        this.presentUiViews?.(null, { ...this.ui.report, elements: {} }, 1, 0, 0);
        this.hadUiViews = false;
      }
      this.stopVoices();
      return;
    }
    this.layer.hidden = false;
    this.syncInputMaps(snapshot.scene, simulation);
    this.renderUi(snapshot.scene, simulation, alpha);
    this.updateAudio(snapshot, { running: audioRunning, playing, camera });
  }
  renderUi(scene, simulation, alpha = 1) {
    const previousModal = this.ui.report.routing?.active_modal;
    const previousLifetimes = this.ui.report.routing?.lifetimes;
    this.ui.render(scene, simulation, this.projectWorldPoints, alpha);
    if (this.presentUiViews) {
      if (this.ui.viewportElements?.length > 0) {
        const canvas = this.canvas.getBoundingClientRect(),
          layer = this.layer.getBoundingClientRect();
        const scale = (this.canvas.width || canvas.width) / (canvas.width || 1);
        this.presentUiViews(
          simulation,
          this.ui.report,
          scale,
          (layer.left - canvas.left) * scale,
          (layer.top - canvas.top) * scale,
          this.ui.lastReportJson || null,
        );
        this.hadUiViews = true;
      } else if (this.hadUiViews) {
        this.presentUiViews(null, this.ui.report, 1, 0, 0);
        this.hadUiViews = false;
      }
    }
    const currentLifetimes = this.ui.report.routing?.lifetimes;
    if (
      previousLifetimes &&
      Object.entries(previousLifetimes).some(
        ([id, generation]) => currentLifetimes?.[id] !== generation,
      )
    )
      this.pulses = {};
    if (this.ui.report.routing?.active_modal !== previousModal) {
      this.keys.clear();
      this.keysPressed.clear();
      this.buttons.clear();
      this.pointerButtons.clear();
      this.pulses = {};
      this.delta = [0, 0];
      this.wheel = 0;
    }
    this.releasePointerForUi();
  }
}
const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
// With a platform host the lane reserves 8 messages and 16 KiB of payload for it, so the UI
// adapters (drag, widgets) take at most 23 messages and 40 KiB of what is left (D9).
const UI_ADAPTER_MESSAGES = 23;
const UI_ADAPTER_BYTES = 40 * 1024;
// The kernel's 64 KiB envelope less room for the object around the messages.
const ENVELOPE_BYTES = 62 * 1024;
// A save counts as stored only after its transaction completes with strict durability,
// which asks the browser to flush to disk before oncomplete (a progress write is the
// platform commit basis, EI-033). ProgressSlots opens its own readwrite transaction
// through db(), so the request is made here for every caller. The handle stays the real
// IDBDatabase (close, versionchange and the rest unchanged): only this instance's
// transaction method is shadowed. A browser that does not know the option ignores it.
function requestStrictWrites(database) {
  const open = database.transaction.bind(database);
  database.transaction = (stores, mode, options) =>
    mode === 'readwrite'
      ? open(stores, mode, { ...options, durability: 'strict' })
      : open(stores, mode, options);
  return database;
}
export class SaveSlots {
  constructor(project, scene, storage = null) {
    this.prefix = `${project}:${scene}:`;
    this.database = null;
    this.storage = storage;
  }
  async db() {
    if (this.database) return this.database;
    const database = await new Promise((resolve, reject) => {
      const request = indexedDB.open('rust-engine-saves', 1);
      request.onupgradeneeded = () => request.result.createObjectStore('saves', { keyPath: 'id' });
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    this.database = requestStrictWrites(database);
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
      // Request errors bubble before rollback, while transaction.error may
      // still be null. Reject on abort so callers get the actual cause.
      transaction.onabort = () =>
        reject(transaction.error || new Error('Save transaction aborted'));
    });
  }
  // Read the guarded keys and issue all writes in one strict transaction. IndexedDB
  // delivers the reads in request order. Never await inside change (not even a digest).
  async update(keys, change) {
    const db = await this.db();
    return new Promise((resolve, reject) => {
      const transaction = db.transaction('saves', 'readwrite');
      const store = transaction.objectStore('saves');
      let failure, result;
      const reads = keys.map((id) => store.get(id));
      reads.at(-1).onsuccess = () => {
        try {
          result = change(store, ...reads.map((read) => read.result));
        } catch (error) {
          failure = error;
          transaction.abort();
        }
      };
      transaction.oncomplete = () => resolve(result);
      transaction.onabort = () =>
        reject(failure || transaction.error || new Error('Save transaction aborted'));
    });
  }
  async write(slot, json, pass = null) {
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
    if (pass) await pass.put(item);
    else await this.operation('readwrite', (store) => store.put(item));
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
