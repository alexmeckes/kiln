// Served only by performance-campaign.mjs alongside an immutable player export.
// This adapter supplies logical inputs; it never owns a simulation/render loop.
import { GameHost } from './game-host.js';
import { observePlayerRAF, postPlayerPacingFrame } from './performance-campaign-raf.mjs';
import { ArenaRenderer, WasmSimulation, default as initialize } from './pkg/engine_web.js';

export async function startCampaignProbe(config) {
  const pause = () => document.querySelector('#pause');
  const externalRAF = window.requestAnimationFrame.bind(window);
  const state = {
    ready: false,
    done: false,
    error: null,
    cursor: 0,
    completedTicks: 0,
    cycles: 0,
    activeMs: 0,
    running: false,
    saving: false,
    saved: false,
    frames: [],
    pacingFrames: [],
    pacingFrameSchema: 'post-player-raf-v1',
    pacingFrameScope:
      'Native RAF timestamps paired with completed ticks immediately after the player callback. Supplied callback timestamps are retained separately; observer frames remain unchanged.',
    resources: [],
    boundaries: [],
    cycleSnapshots: [],
    transitionSpans: [],
    clockStart: null,
    clockEnd: null,
    negativeControlApplied: false,
    operations: [],
    firstInput: null,
    firstDraw: null,
    hidden: false,
  };
  let host, simulation, renderer, memory;
  let previousPlayerFrame = null;
  let previous = null,
    previousRunning = false,
    previousScene = null;
  let resourceAt = 0,
    warmupEnd = Infinity;
  let handling = false;
  let pauseRequested = false;
  let pendingTransition = null;
  GameHost.prototype.input = function (owner) {
    host = this;
    simulation = owner;
    if (state.firstInput === null) state.firstInput = performance.now();
    if (state.cursor >= config.actions.length) return { actions: {} };
    return config.actions[state.cursor++];
  };
  const update = GameHost.prototype.update;
  GameHost.prototype.update = function (snapshot, options) {
    const result = update.call(this, snapshot, options);
    host = this;
    state.running = options.running;
    if (simulation) state.scene = JSON.parse(simulation.session_status_json()).active_scene;
    state.localTick = snapshot.tick;
    return result;
  };
  function observeDraw(owner, activeRenderer) {
    renderer = activeRenderer;
    if (owner !== simulation && JSON.parse(owner.session_status_json()).phase !== 'candidate') {
      simulation = owner;
    }
    if (!state.ready) {
      state.ready = true;
      state.firstDraw = performance.now();
      warmupEnd = state.firstDraw + config.warmupMs;
      initialize().then((exports) => {
        memory = exports.memory;
      });
    }
  }
  for (const name of ['draw', 'draw_interpolated']) {
    const original = ArenaRenderer.prototype[name];
    if (!original) continue;
    ArenaRenderer.prototype[name] = function (owner, ...args) {
      const result = original.call(this, owner, ...args);
      observeDraw(owner, this);
      return result;
    };
  }
  for (const name of ['take_prepared', 'activate_prepared', 'cancel_transition']) {
    const original = WasmSimulation.prototype[name];
    WasmSimulation.prototype[name] = function (...args) {
      const before = performance.now();
      const result = original.apply(this, args);
      if (name === 'take_prepared') {
        pendingTransition = { start_ms: before, from: state.scene };
        state.transitionSpans.push(pendingTransition);
      } else if (pendingTransition) {
        pendingTransition.end_ms = performance.now();
        pendingTransition.outcome = name;
        pendingTransition.to = JSON.parse(this.session_status_json()).active_scene;
        pendingTransition = null;
      }
      return result;
    };
  }
  const step = WasmSimulation.prototype.action_step;
  WasmSimulation.prototype.action_step = function (...args) {
    const result = step.apply(this, args);
    state.completedTicks += args[0];
    if (!state.saved && state.cursor >= 500 && !state.saving && !pauseRequested) {
      requestPause('save');
    } else if (state.cursor >= config.actions.length && !pauseRequested) {
      requestPause('cycle');
    }
    return result;
  };
  function requestPause(reason) {
    pauseRequested = true;
    // Do not reenter the host clock from inside a successful Wasm step. The
    // fixed-step loop must consume that tick before the control resets its clock.
    queueMicrotask(() => {
      if (pause().textContent === 'Pause') pause().click();
      if (reason === 'save') state.saving = true;
      state.operations.push({
        kind: `${reason}_pause_boundary`,
        start_ms: performance.now(),
        end_ms: performance.now(),
        cursor: state.cursor,
      });
      pauseRequested = false;
    });
  }
  function observePlayerCallback(nativeTimestamp, playerTimestamp) {
    if (!state.ready || state.done) return;
    try {
      if (state.pacingFrames.length >= 100000)
        throw new Error('Player pacing frame bound exceeded');
      const frame = postPlayerPacingFrame(
        previousPlayerFrame,
        {
          now_ms: nativeTimestamp,
          player_timestamp_ms: playerTimestamp,
          completed_ticks: state.completedTicks,
          measured: nativeTimestamp >= warmupEnd,
          running: state.running,
          saving: state.saving,
          cursor: state.cursor,
          cycle: state.cycles,
          scene: state.scene,
        },
        [...state.transitionSpans, ...state.operations],
      );
      state.pacingFrames.push(frame);
      previousPlayerFrame = frame;
    } catch (error) {
      stopWithError(error);
    }
  }
  function resource() {
    if (!renderer || !simulation) return null;
    return {
      at_ms: performance.now(),
      completed_ticks: state.completedTicks,
      measurement_started: state.clockStart !== null,
      measurement_started_ms: state.clockStart?.at_ms ?? null,
      session: JSON.parse(simulation.session_status_json()),
      renderer: JSON.parse(renderer.capabilities_json()),
      devices: host.deviceState(),
      wasm_linear_memory_bytes: memory?.buffer.byteLength ?? null,
      progress: window.enginePlayer?.progress?.() ?? null,
      profile: config.instrumented ? (window.enginePlayer?.profile?.() ?? null) : null,
      js_heap: performance.memory
        ? {
            used: performance.memory.usedJSHeapSize,
            total: performance.memory.totalJSHeapSize,
            limit: performance.memory.jsHeapSizeLimit,
          }
        : null,
    };
  }
  function stopWithError(error) {
    state.error = String(error.stack || error);
    state.done = true;
    if (pause().textContent === 'Pause') pause().click();
  }
  function observe(now) {
    try {
      observeFrame(now);
    } catch (error) {
      stopWithError(error);
    }
  }
  function observeFrame(now) {
    if (state.done) return;
    state.hidden ||= document.hidden;
    if (state.ready && previous !== null) {
      const interval = now - previous;
      const measured = now >= warmupEnd;
      if (measured && !state.clockStart) {
        state.clockStart = {
          at_ms: now,
          completed_ticks: state.completedTicks,
          clock: window.enginePlayer?.progress?.().clock ?? null,
        };
      }
      const overlaps = (span) => span.start_ms < now && (span.end_ms ?? now) > previous;
      const suspended = state.transitionSpans.some(overlaps) || state.operations.some(overlaps);
      const active = measured && state.running && previousRunning && !state.saving && !suspended;
      if (active) state.activeMs += interval;
      if (state.frames.length >= 100000) return stopWithError(new Error('Frame bound exceeded'));
      state.frames.push({
        now_ms: now,
        interval_ms: interval,
        active,
        measured,
        running: state.running,
        saving: state.saving,
        suspended,
        completed_ticks: state.completedTicks,
        cursor: state.cursor,
        cycle: state.cycles,
        scene: state.scene,
      });
      if (state.scene !== previousScene) {
        state.boundaries.push(resource());
        previousScene = state.scene;
      }
      if (now - resourceAt >= 1000) {
        state.resources.push(resource());
        resourceAt = now;
      }
      if (state.activeMs >= config.activeMs) {
        state.clockEnd = {
          at_ms: now,
          completed_ticks: state.completedTicks,
          clock: window.enginePlayer?.progress?.().clock ?? null,
        };
        if (pause().textContent === 'Pause') pause().click();
        state.done = true;
        state.finalSnapshot = JSON.parse(simulation.state_json());
        state.resources.push(resource());
        return;
      }
    }
    if (
      config.negativeControl === 'freeze' &&
      state.activeMs > 3000 &&
      !state.negativeControlApplied
    ) {
      state.negativeControlApplied = true;
      const until = performance.now() + 2000;
      while (performance.now() < until) {
        /* Deliberate negative control, retained in active intervals. */
      }
    }
    previous = now;
    previousRunning = state.running;
    externalRAF(observe);
  }
  window.campaignProbe = {
    progress: () => ({
      ready: state.ready,
      done: state.done,
      error: state.error,
      cursor: state.cursor,
      cycles: state.cycles,
      saving: state.saving,
      active_ms: state.activeMs,
      completed_ticks: state.completedTicks,
      measurement_started: state.clockStart !== null,
      measurement_started_ms: state.clockStart?.at_ms ?? null,
    }),
    beginOperation: (kind) => {
      if (handling) throw new Error('Benchmark operation overlaps');
      handling = true;
      state.operations.push({ kind, start_ms: performance.now(), before: resource() });
    },
    finishSave: () => {
      const operation = state.operations.at(-1);
      operation.end_ms = performance.now();
      operation.after = resource();
      state.saving = false;
      state.saved = true;
      handling = false;
    },
    completeCycle: () => {
      const snapshot = JSON.parse(simulation.state_json());
      state.cycleSnapshots.push(snapshot);
      state.cycles++;
      state.cursor = 0;
      return snapshot;
    },
    finishRestart: () => {
      const operation = state.operations.at(-1);
      operation.end_ms = performance.now();
      operation.after = resource();
      handling = false;
    },
    report: () => ({
      ...state,
      resources: state.resources,
      backend: renderer ? JSON.parse(renderer.capabilities_json()) : null,
      player: window.enginePlayer?.report?.() ?? null,
      profile: window.enginePlayer?.profile?.() ?? null,
      progress: window.enginePlayer?.progress?.() ?? null,
    }),
    snapshot: () => JSON.parse(simulation.state_json()),
  };
  let timestampOrigin = null;
  window.requestAnimationFrame = observePlayerRAF(
    externalRAF,
    observePlayerCallback,
    (timestamp) => {
      if (config.negativeControl !== 'half-rate') return timestamp;
      timestampOrigin ??= timestamp;
      state.negativeControlApplied = true;
      return timestampOrigin + (timestamp - timestampOrigin) * 0.5;
    },
  );
  externalRAF(observe);
  await import('./player.js');
  window.enginePlayer?.setProfiling?.(config.instrumented);
}
