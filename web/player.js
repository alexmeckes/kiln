import { RendererRecovery } from './renderer-recovery.js';
import { PlaytestRecorder } from './playtest-recorder.js';
import { GameHost, SaveSlots } from './game-host.js';
import { ProgressSlots } from './progress-storage.js';
import { createDesktopStorage } from './desktop-storage.js';
import {
  configureGameCamera,
  RuntimeGeneration,
  WorldAssetPreloader,
  admitPreparedScene,
  sessionStatus,
  recoverableTransition,
  retainRenderAssets,
  updateMeshStreaming,
  verifyWorldPayload,
  verifyWorldIdentity,
  loadRenderAssets,
  readBounded,
  pixelDeviceFacts,
  resizeRenderer,
  PresentationClock,
  BrowserProfiler,
  FixedStepAccounting,
  observeFixedTick,
} from './player-runtime.js';

const worldPreloader = new WorldAssetPreloader({
  createResourceLedger: (encoded, decoded, concurrent) =>
    new WasmResourceLedger(encoded, decoded, concurrent),
  programDependencies: (bytes) => JSON.parse(WasmSimulation.material_program_dependencies(bytes)),
  renderContext: () => ({ renderer }),
});

// The ship shell has no dev chrome: the page lacks its controls and boot() never loads
// the dev panels. ship/ship.js adds the splash, fatal screen, audio unlock, back hook and
// device-pixel backing store.
const shell = document.documentElement.dataset.shell === 'ship' ? 'ship' : 'dev';
let chrome = null;
// ship/persistence.js: restore on boot, autosave, quarantine. Ship shell only.
let persistence = null;
// ship/platform-slice.js: the shared platform driver, consent sheet and analytics upload.
// Ship shell only, and only for an export that carries ./platform.json.
let platform = null;
// PX-16 web half: shared Rust frame pacer for ship rAF throttling. Ship shell only, never ?measure=1.
let pacer = null;
const query = new URLSearchParams(location.search);
const measuring = query.get('measure') === '1';
const canvas = document.getElementById('canvas');
const rendererRecovery = new RendererRecovery(canvas, { onContextLost: () => host.clearInput() });
let ArenaRenderer;
let recoveringRenderer = false;
const loading = document.getElementById('loading');
const errorPanel = document.getElementById('error');
const pauseButton = document.getElementById('pause');
const restartButton = document.getElementById('restart');
const soundButton = document.getElementById('sound');
const saveButton = document.getElementById('save');
const loadButton = document.getElementById('load');
const slotInput = document.getElementById('save-slot');
const saveStatus = document.getElementById('save-status');
const host = new GameHost(canvas, document.getElementById('game-ui'), {
  onError: fail,
  inspectAudio: (bytes) => JSON.parse(WasmSimulation.inspect_audio_asset(bytes)),
  decodeFlac: (bytes) => WasmSimulation.decode_flac_audio(bytes),
  decodeCompressed: (bytes) => WasmSimulation.decode_compressed_audio(bytes),
  onAudioError: audioWarning,
  presentUiViews: (simulation, report, scale, x, y, reportJson = null) =>
    simulation
      ? renderer?.set_ui_views?.(simulation, reportJson || JSON.stringify(report), scale, x, y)
      : renderer?.clear_ui_views?.(),
  projectWorldPoints: (points) =>
    renderer ? JSON.parse(renderer.project_world_points(JSON.stringify(points))) : [],
  pointerRay: (x, y) => (renderer ? JSON.parse(renderer.pointer_ray(x, y)) : null),
  pointerWorld: (x, y) => {
    if (!renderer || readCamera()?.projection !== '2d') return null;
    return JSON.parse(renderer.screen_to_world_2d(x, y, 0));
  },
});
host.audioEnabled = shell === 'ship'; // dev unlocks sound from its button, ship on the first tap
let simulation, renderer, wasm, scene, manifest, WasmSimulation, WasmResourceLedger;
// The grid UI follows the renderer's pixel receipt, which has a fit only after a frame was
// drawn with the current pipeline and surface: read it again after the first frame following
// boot, a resize, a scene swap, a pipeline prepare or a renderer replacement.
let pixelReceiptStale = true;
// Every tick goes through the recorder. The dev panel replaces this when boot() mounts it.
let playtest = { recorder: new PlaytestRecorder(), presented() {} };
const playtestOptions = {
  container: document.querySelector('nav'),
  simulation: () => simulation,
  canvas,
  metadata: () => ({
    path: manifest?.source_scene || 'scene.json',
    build: manifest?.application_build ?? null,
  }),
  restart: () => {
    if (!simulation || operationBusy || loadingAssets)
      throw new Error('Wait for the player to finish loading.');
    return restart();
  },
  camera: () => readCamera(),
};
const runtimeGeneration = new RuntimeGeneration();
const presentationClock = new PresentationClock();
const profiler = new BrowserProfiler();
const clockAccounting = new FixedStepAccounting();
let transitionLoading = false;
let faulted = false;
let operationBusy = false,
  saves,
  desktopStorage = null,
  progressPanel = null;
let running = true,
  loadingAssets = false,
  accumulator = 0,
  previous = 0,
  snapshot,
  snapshotHostSim = null,
  snapshotHostKey = undefined,
  snapshotHostMethod = null,
  cachedCameraRenderer = null,
  cachedCameraRevision = undefined,
  cachedCamera = null;

function readCamera() {
  if (!renderer) return null;
  if (typeof renderer.camera_revision === 'function') {
    const rev = renderer.camera_revision();
    if (
      cachedCameraRenderer === renderer &&
      cachedCameraRevision === rev &&
      cachedCamera !== null
    ) {
      return cachedCamera;
    }
    cachedCameraRenderer = renderer;
    cachedCameraRevision = rev;
    cachedCamera = JSON.parse(renderer.camera_json());
    return cachedCamera;
  }
  return JSON.parse(renderer.camera_json());
}
let tick = 0,
  frames = 0,
  droppedSeconds = 0;
const samples = [];
const marks = { navigation_start: 0, module_start: performance.now() };
let readyResolve, readyReject, sceneKnown;
const ready = new Promise((resolve, reject) => {
  readyResolve = resolve;
  readyReject = reject;
});
// Avoid an unhandled rejection when no measurement client consumes readiness.
ready.catch(() => {});
const sceneNamed = new Promise((resolve) => {
  sceneKnown = resolve;
});

function resetClock(reason, resetWall = false) {
  // Admitted debt survives normal lifecycle changes. Waiting wall time is
  // excluded below; presentation snaps independently of the fixed-step clock.
  const discard = reason === 'fault' || reason === 'overload';
  clockAccounting.discard(discard ? accumulator : 0, reason);
  if (discard) accumulator = 0;
  if (resetWall) {
    const now = performance.now();
    if (previous) clockAccounting.exclude((now - previous) / 1000);
    previous = now;
  }
}

function audioWarning(error) {
  // Device availability must not pause, fault or alter authoritative gameplay.
  // Full bounded diagnostics remain available through the read-only observer.
  if (!soundButton) return;
  soundButton.textContent = 'Sound warning';
  soundButton.title = error?.message || String(error);
  soundButton.dataset.warning = 'true';
}

function fail(error) {
  if (playtest.recorder.active)
    playtest.recorder.stop(`host fault: ${String(error).slice(0, 300)}`);
  resetClock('fault');
  pacer?.set_suspended(true);
  faulted = true;
  running = false;
  host.enabled = false;
  host.stopVoices();
  if (errorPanel) {
    errorPanel.hidden = false;
    errorPanel.textContent = `The game stopped: ${error.message || error}`;
  }
  chrome?.fatal(error);
  updateControls();
  if (loading) loading.hidden = true;
  readyReject(error);
}

function updateHost() {
  const hostMethod = simulation.player_host_state_json || simulation.game_host_state_json;
  snapshot = JSON.parse(
    simulation.player_host_state_json
      ? simulation.player_host_state_json()
      : simulation.game_host_state_json(),
  );
  snapshotHostSim = simulation;
  snapshotHostMethod = hostMethod;
  snapshotHostKey =
    typeof simulation.ui_layout_cache_key === 'function'
      ? simulation.ui_layout_cache_key()
      : undefined;
  tick = snapshot.tick;
  host.update(snapshot, {
    simulation,
    running: playing() && !loadingAssets && !operationBusy,
    playing: true,
    camera: readCamera(),
  });
}

function playerControls() {
  return simulation?.player_controls_json ? JSON.parse(simulation.player_controls_json()) : null;
}
function isPlayerPaused() {
  if (!simulation) return false;
  if (simulation.is_player_paused) return Boolean(simulation.is_player_paused());
  return Boolean(playerControls()?.paused);
}
function playing() {
  return running && !isPlayerPaused();
}
function setPaused(paused) {
  if (operationBusy || faulted || loadingAssets || !simulation) return;
  if (playerControls()) playtest.recorder.pause(simulation, paused);
  running = !paused;
  host.clearInput();
  host.stopVoices();
  resetClock('pause', true);
  updateControls();
  updateHost();
  canvas.focus();
}
function controlAction(action, value, repeat = false) {
  const controls = playerControls();
  if (!controls || action !== controls.pause_action || !(value > 0)) return false;
  if (!repeat && !document.hidden) {
    try {
      setPaused(playing());
    } catch (error) {
      fail(error);
    }
  }
  return true;
}
host.onControlAction = controlAction;
host.onControlSample = (sample, repeat) => {
  if (!simulation || !playerControls()) return false;
  try {
    const mapped = JSON.parse(simulation.map_input(JSON.stringify(sample)));
    return Object.entries(mapped.actions).some(([action, value]) =>
      controlAction(action, value, repeat),
    );
  } catch (error) {
    fail(error);
    return false;
  }
};
let pauseGamepadHeld = false;
function pollPauseGamepad() {
  if (!host.sampleGamepads || !simulation) return;
  const pads = host.sampleGamepads(simulation);
  if (!pads?.length) {
    pauseGamepadHeld = false;
    return;
  }
  const controls = playerControls();
  if (!controls) return;
  const mapped = JSON.parse(simulation.map_input(JSON.stringify({ gamepads: pads })));
  const held = (mapped.actions[controls.pause_action] || 0) > 0;
  if (held && !pauseGamepadHeld) controlAction(controls.pause_action, 1);
  pauseGamepadHeld = held;
}

function updateControls() {
  if (shell === 'ship') return;
  pauseButton.disabled =
    recoveringRenderer || operationBusy || loadingAssets || faulted || !simulation;
  pauseButton.textContent = playing() ? 'Pause' : 'Resume';
  pauseButton.setAttribute('aria-pressed', String(!playing()));
  restartButton.disabled =
    operationBusy || (loadingAssets && !transitionLoading) || !WasmSimulation || !scene;
  saveButton.disabled = operationBusy || loadingAssets || faulted || !simulation || !saves;
  loadButton.disabled =
    operationBusy || (loadingAssets && !transitionLoading) || !simulation || !saves;
  slotInput.disabled = operationBusy;
  progressPanel?.update();
}
function saveMessage(message, error = false) {
  if (!saveStatus) return;
  saveStatus.hidden = false;
  saveStatus.dataset.error = String(error);
  saveStatus.textContent = String(message).slice(0, 600);
}
async function playerOperation(operation) {
  if (recoveringRenderer) throw new Error('Wait for GPU recovery to finish');
  if (operationBusy) throw new Error('Another player operation is still in progress');
  if (loadingAssets && !transitionLoading)
    throw new Error('Wait for the current game assets to finish loading');
  runtimeGeneration.invalidate();
  worldPreloader.cancel({ clear: true });
  if (transitionLoading) {
    const status = sessionStatus(simulation);
    simulation.cancel_transition(status.epoch);
    transitionLoading = false;
    // Cancellation also revokes pending GPU candidates. A save can take this
    // path without installing another scene that would otherwise prune them.
    loadingAssets = false;
    retainRenderAssets(renderer, [simulation]);
  }
  const wasRunning = running;
  resetClock('load', true);
  operationBusy = true;
  running = false;
  host.enabled = false;
  host.clearInput();
  updateControls();
  try {
    const resume = await operation();
    running = resume ?? wasRunning;
  } catch (error) {
    running = wasRunning && !faulted;
    throw error;
  } finally {
    operationBusy = false;
    resetClock('load', true);
    updateControls();
    if (simulation && !faulted) {
      updateHost();
      worldPreloader.refresh(simulation);
    }
  }
}
// A candidate that cannot be built says something about the save; one whose assets cannot be
// fetched or uploaded says nothing about it, so a restore must not set the save aside.
function assetFailure(error) {
  const failure = error instanceof Error ? error : new Error(String(error));
  failure.assetFailure = true;
  return failure;
}
async function prepareSimulation(json = null, preparationHash = null) {
  let candidate;
  let stage = 'candidate';
  try {
    if (
      json !== null &&
      (typeof json !== 'string' ||
        json.length > 8 * 1024 * 1024 ||
        new TextEncoder().encode(json).length > 8 * 1024 * 1024)
    )
      throw new Error('Saved game must be a JSON string of at most 8 MiB');
    candidate =
      json === null
        ? profiler.span(
            'load.candidate_construct',
            () => new WasmSimulation(JSON.stringify(scene), 1),
          )
        : preparationHash !== null
          ? profiler.span('load.progress_candidate', () =>
              simulation.progress_candidate(json, preparationHash),
            )
          : profiler.span('load.saved_candidate', () => simulation.saved_candidate(json));
    candidate.set_profiling?.(profiler.enabled);
    verifyWorldIdentity(candidate, manifest);
    const token = runtimeGeneration.begin(candidate);
    retainRenderAssets(renderer, [simulation, candidate]);
    stage = 'assets';
    await profiler.spanAsync('load.assets', () =>
      loadRenderAssets(renderer, candidate, undefined, token),
    );
    if (!token.isCurrent()) throw new DOMException('Superseded load', 'AbortError');
    const restored = JSON.parse(
      candidate.player_host_state_json
        ? candidate.player_host_state_json()
        : candidate.game_host_state_json(),
    );
    return { candidate, restored };
  } catch (error) {
    candidate?.free();
    retainRenderAssets(renderer, [simulation]);
    throw stage === 'assets' ? assetFailure(error) : error;
  }
}
function installSimulation({ candidate, restored }) {
  const previousSimulation = simulation;
  const previousSnapshot = snapshot;
  const wasFaulted = faulted;
  try {
    // Profiling may have changed while this candidate awaited its assets.
    candidate.set_profiling?.(profiler.enabled);
    // Configure and draw the candidate before releasing the prior runtime. Admission
    // errors can therefore reject a save without replacing valid gameplay state.
    configureGameCamera(renderer, candidate);
    if (previousSimulation)
      profiler.span('load.first_draw_submission', () => renderer.draw(candidate));
    host.reset();
    host.configure(restored.scene);
    host.update(restored, {
      simulation: candidate,
      running: false,
      playing: true,
      camera: readCamera(),
    });
  } catch (error) {
    candidate.free();
    if (previousSimulation && !wasFaulted) {
      try {
        configureGameCamera(renderer, previousSimulation);
        if (previousSnapshot) host.configure(previousSnapshot.scene);
      } catch {
        /* Preserve the original admission error; the draw loop reports device failure. */
      }
    }
    throw error;
  }
  simulation = candidate;
  // The session starts with the launch facts; the previous simulation's session ends here.
  platform?.attach(candidate);
  pixelReceiptStale = true;
  snapshot = restored;
  tick = restored.tick;
  faulted = false;
  loadingAssets = false;
  pacer?.set_suspended(Boolean(document.hidden));
  if (errorPanel) errorPanel.hidden = true;
  previousSimulation?.free();
  try {
    retainRenderAssets(renderer, [simulation]);
    worldPreloader.refresh(simulation);
  } catch (error) {
    error.runtimeCommitted = true;
    fail(error);
    throw error;
  }
}
function preparePendingTransition() {
  const owner = simulation,
    status = sessionStatus(owner);
  if (status.phase === 'failed') {
    if (!recoverableTransition(status))
      throw new Error(status.failure?.message || 'World runtime fault');
    saveMessage(
      `Transition failed: ${status.failure?.message || 'Destination preparation failed'}`,
      true,
    );
    owner.cancel_transition(status.epoch);
    return status;
  }
  if (status.phase !== 'prepared' || transitionLoading) return status;
  const token = runtimeGeneration.begin(owner);
  transitionLoading = true;
  loadingAssets = true;
  host.enabled = false;
  host.clearInput();
  host.stopVoices();
  updateControls();
  admitPreparedScene({
    owner,
    renderer,
    token,
    preloader: worldPreloader,
    recoverRenderer: (error, retained, token) =>
      rendererRecovery.lost(renderer) ? recoverPlayerRenderer(retained, token) : null,
    onActivated: () => {
      snapshot = JSON.parse(
        owner.player_host_state_json
          ? owner.player_host_state_json()
          : owner.game_host_state_json(),
      );
      host.configure(snapshot.scene, snapshot);
      if (errorPanel) errorPanel.hidden = true;
      saveMessage('Scene transition complete.');
      worldPreloader.refresh(owner);
    },
  })
    .catch((error) => {
      if (token.isCurrent() && simulation === owner) {
        if (error.transitionCommitted) fail(error);
        else
          saveMessage(
            `Transition rejected; current scene retained: ${error.message || error}`,
            true,
          );
      }
    })
    .finally(() => {
      if (!token.isCurrent() || simulation !== owner) return;
      transitionLoading = false;
      loadingAssets = false;
      resetClock('transition', true);
      updateControls();
      if (!faulted) updateHost();
    });
  return status;
}

async function restart() {
  return playerOperation(async () => {
    installSimulation(await prepareSimulation());
    if (saveStatus) saveStatus.hidden = true;
    return true;
  });
}
function selectedSlot() {
  const slot = slotInput.value.trim();
  saves.key(slot);
  return slot;
}
async function saveSlot() {
  host.clearInput();
  return playerOperation(async () => {
    if (faulted) throw new Error('Restart or load a valid save before saving');
    const slot = selectedSlot();
    const json = profiler.span('save.serialize', () => simulation.save_game(slot));
    const result = await profiler.spanAsync('save.storage', () => saves.write(slot, json));
    const destination = desktopStorage ? 'Stored on this device.' : 'Stored in this browser.';
    saveMessage(`Saved “${slot}” at tick ${result.tick}. ${destination}`);
  });
}
async function loadSlot() {
  return playerOperation(async () => {
    const slot = selectedSlot();
    const json = await profiler.spanAsync('load.storage', () => saves.read(slot));
    installSimulation(await prepareSimulation(json));
    saveMessage(`Loaded “${slot}” at tick ${tick}. Paused; Resume to continue.`);
    return false;
  });
}

async function loadReviewedProgress(json, preparationHash, owner) {
  return playerOperation(async () => {
    if (simulation !== owner) throw new Error('The game changed. Review progress again.');
    installSimulation(await prepareSimulation(json, preparationHash));
    return false;
  });
}

document.getElementById('progress-saves')?.addEventListener('click', () => {
  progressPanel?.update();
  document.getElementById('progress-dialog').showModal();
});
document.getElementById('progress-close')?.addEventListener('click', () => {
  document.getElementById('progress-dialog').close();
});

async function recoverPlayerRenderer(retained = [], token = { isCurrent: () => true }) {
  recoveringRenderer = true;
  host.enabled = false;
  host.clearInput();
  const oldRenderer = renderer;
  const owner = simulation;
  try {
    await worldPreloader.stager?.detach?.(oldRenderer);
    await rendererRecovery.recover({
      create: () => ArenaRenderer.create(canvas, query.get('backend') || 'auto'),
      admit: async (candidate, recovery) => {
        resizeRenderer(canvas, candidate);
        for (const source of [...new Set([owner, ...retained])].filter(Boolean)) {
          await loadRenderAssets(candidate, source, undefined, {
            ...token,
            signal: recovery.signal,
          });
        }
        if (!token.isCurrent() || simulation !== owner)
          throw new DOMException('Superseded GPU recovery', 'AbortError');
        configureGameCamera(candidate, owner);
        candidate.draw(owner);
      },
      publish: (candidate) => {
        if (!token.isCurrent() || simulation !== owner)
          throw new DOMException('Superseded GPU recovery', 'AbortError');
        renderer = candidate;
        pixelReceiptStale = true;
        oldRenderer.free();
      },
    });
    resetClock('gpu-recovery', true);
    touchPacer();
    if (!retained.length) worldPreloader.refresh(owner);
    updateHost();
    return renderer;
  } finally {
    recoveringRenderer = false;
  }
}

function touchPacer(now = performance.now()) {
  if (!pacer) return;
  const t = now / 1000;
  if (Number.isFinite(t)) pacer.touch(t);
}
function observePacer(t, uiChanged) {
  if (!pacer) return;
  if (simulation) pacer.observe(t, simulation, uiChanged);
  else pacer.observe_idle?.(t, uiChanged);
}
function pollGamepadActivity(now) {
  if (!pacer || typeof navigator === 'undefined' || !navigator.getGamepads) return;
  const pads = navigator.getGamepads() || [];
  for (const pad of pads) {
    if (!pad) continue;
    const active =
      pad.buttons?.some((button) => button?.pressed || (button?.value ?? 0) > 0.1) ||
      pad.axes?.some((axis) => Number.isFinite(axis) && Math.abs(axis) > 0.2);
    if (active) {
      touchPacer(now);
      return;
    }
  }
}
function mountPacerSignals() {
  const onActivity = () => touchPacer();
  for (const type of ['keydown', 'pointerdown', 'pointerup', 'wheel']) {
    window.addEventListener?.(type, onActivity, { capture: true, passive: true });
  }
  window.addEventListener?.(
    'pointermove',
    (event) => {
      if (event.buttons > 0 || host.pointerLocked) touchPacer();
    },
    { capture: true, passive: true },
  );
  if (typeof navigator !== 'undefined' && navigator.getBattery) {
    navigator
      .getBattery()
      .then((battery) => {
        const apply = () =>
          pacer?.set_environment(Boolean(battery && !battery.charging && battery.level <= 0.2));
        apply();
        battery.addEventListener?.('chargingchange', apply);
        battery.addEventListener?.('levelchange', apply);
      })
      .catch(() => {});
  }
}

function draw(now) {
  if (!faulted && renderer && (recoveringRenderer || rendererRecovery.lost(renderer))) {
    // An in-flight transition owns its prepared candidate and readmits that same
    // object through recoverRenderer below. Do not invalidate its generation.
    if (!recoveringRenderer && !transitionLoading && !operationBusy && !loadingAssets) {
      recoverPlayerRenderer().catch(fail);
    }
    requestAnimationFrame(draw);
    return;
  }
  if (faulted) {
    requestAnimationFrame(draw);
    return;
  }
  const t = now / 1000;
  if (pacer) {
    try {
      pollGamepadActivity(now);
      if (Number.isFinite(t) && !pacer.vsync(t)) {
        observePacer(t, undefined);
        requestAnimationFrame(draw);
        return;
      }
    } catch (error) {
      if (!rendererRecovery.lost(renderer)) fail(error);
      requestAnimationFrame(draw);
      return;
    }
  }
  const recordFrame = measuring || profiler.enabled;
  const started = recordFrame ? performance.now() : 0;
  const elapsed = previous ? Math.max(0, (now - previous) / 1000) : 0;
  previous = now;
  let frameSteps = 0;
  const frame = recordFrame
    ? {
        frame: frames,
        tick,
        interval_ms: elapsed * 1000,
        simulation_ms: 0,
        host_query_ms: 0,
        host_update_ms: 0,
        camera_ms: 0,
        render_submit_ms: 0,
        steps: 0,
        submissions: 0,
        dropped_seconds: 0,
      }
    : null;
  // Visible, playing time this frame admitted: what autosave counts. Paused, hidden and
  // loading frames add none.
  let activeMs = 0;
  try {
    pollPauseGamepad();
    const isPlayingBeforeSteps = playing();
    if (
      (isPlayingBeforeSteps || simulation?.needs_paused_steps?.()) &&
      !document.hidden &&
      !loadingAssets &&
      !operationBusy
    ) {
      let admitted = Math.min(elapsed, 0.1);
      if (pacer) {
        const cap = pacer.tick_cap(t) / 60;
        if (accumulator + elapsed > cap) pacer.overloaded();
        admitted = Math.max(0, Math.min(elapsed, cap - accumulator));
      }
      const frameDropped = Math.max(0, elapsed - admitted);
      if (frame) frame.dropped_seconds = frameDropped;
      droppedSeconds += frameDropped;
      clockAccounting.admit(elapsed, admitted);
      accumulator += admitted;
      if (isPlayingBeforeSteps) activeMs = admitted * 1000;
      const before = frame ? performance.now() : 0;
      while (accumulator >= 1 / 60) {
        if (simulation.needs_chunk_pages?.()) {
          resetClock('assets');
          break;
        }
        try {
          simulation.set_profiling?.(profiler.enabled);
          const pausedSample = !playing();
          observeFixedTick(
            simulation,
            () => {
              const hostMs = Math.floor(performance.now());
              let input;
              if (pausedSample) {
                input = { actions: {}, messages: [] };
                const batch = platform?.beforeStep(simulation, input, hostMs) ?? [];
                if (batch.length) input.messages = batch;
              } else {
                // D9: the platform batch follows the actions and kernel messages and
                // precedes the UI adapters.
                input = host.input(
                  simulation,
                  undefined,
                  platform
                    ? { platformBatch: (lead) => platform.beforeStep(simulation, lead, hostMs) }
                    : undefined,
                );
              }
              const controls = playerControls();
              if (controls) delete input.actions[controls.pause_action];
              try {
                playtest.recorder.step(simulation, input);
              } catch (error) {
                platform?.stepFailed();
                throw error;
              }
              platform?.afterStep(simulation, hostMs);
            },
            () => {
              frameSteps++;
              if (frame) frame.steps = frameSteps;
              clockAccounting.consume(pausedSample);
              accumulator -= 1 / 60;
            },
            pausedSample,
          );
        } catch (error) {
          const failed = sessionStatus(simulation);
          if (!recoverableTransition(failed)) throw error;
          preparePendingTransition();
          resetClock('transition');
          break;
        }
        if (!playing() && !simulation.needs_paused_steps?.()) {
          resetClock('pause', true);
          updateControls();
          break;
        }
        if (sessionStatus(simulation).phase !== 'active') {
          resetClock('transition');
          break;
        }
      }
      if (frame) frame.simulation_ms = performance.now() - before;
    } else {
      clockAccounting.exclude(elapsed);
      // PS-8: deliver queued platform facts/results to a kernel-paused world via a single
      // neutral paused step per host frame (K3: gameplay stays frozen, tick does not advance).
      if (
        !document.hidden &&
        !loadingAssets &&
        !operationBusy &&
        simulation &&
        platform?.neutralStepDue &&
        !simulation.needs_chunk_pages?.() &&
        sessionStatus(simulation).phase === 'active' &&
        isPlayerPaused()
      ) {
        const hostMs = Math.floor(performance.now());
        if (platform.neutralStepDue(hostMs)) {
          const before = frame ? performance.now() : 0;
          simulation.set_profiling?.(profiler.enabled);
          const input = { actions: {}, messages: [] };
          const batch = platform.beforeStep(simulation, input, hostMs);
          if (batch.length) {
            input.messages = batch;
            try {
              playtest.recorder.step(simulation, input);
            } catch (error) {
              platform.stepFailed();
              throw error;
            }
            platform.afterStep(simulation, hostMs);
            frameSteps++;
            if (frame) frame.steps = frameSteps;
          }
          if (frame) frame.simulation_ms = performance.now() - before;
        }
      }
    }
    // Between ticks: every step of this frame is done and none has begun. Autosave only
    // reads the simulation.
    persistence?.tick(activeMs);
    const transitionStatus = preparePendingTransition();
    const queryStart = frame ? performance.now() : 0;
    const hostMethod = simulation.player_host_state_json || simulation.game_host_state_json;
    const hostKey =
      typeof simulation.ui_layout_cache_key === 'function'
        ? simulation.ui_layout_cache_key()
        : undefined;
    if (
      frameSteps > 0 ||
      !snapshot ||
      snapshotHostSim !== simulation ||
      snapshotHostMethod !== hostMethod ||
      hostKey === undefined ||
      snapshotHostKey !== hostKey
    ) {
      snapshot = JSON.parse(
        simulation.player_host_state_json
          ? simulation.player_host_state_json()
          : simulation.game_host_state_json(),
      );
      snapshotHostSim = simulation;
      snapshotHostMethod = hostMethod;
      snapshotHostKey = hostKey;
    }
    if (frame) frame.host_query_ms = performance.now() - queryStart;
    tick = snapshot.tick;
    if (frame) frame.tick = tick;
    const isPlaying = playing();
    const alpha = presentationClock.sample(
      simulation,
      accumulator,
      isPlaying && !document.hidden && !loadingAssets && transitionStatus.phase === 'active',
    );
    const cameraStart = frame ? performance.now() : 0;
    if (renderer.set_scene_camera_interpolated)
      renderer.set_scene_camera_interpolated(simulation, alpha);
    else renderer.set_scene_camera?.(simulation);
    if (frame) frame.camera_ms = performance.now() - cameraStart;
    const hostStart = frame ? performance.now() : 0;
    host.update(snapshot, {
      simulation,
      alpha,
      running: isPlaying && !loadingAssets,
      audioRunning: isPlaying && (!loadingAssets || transitionLoading),
      playing: true,
      camera: readCamera(),
    });
    if (frame) frame.host_update_ms = performance.now() - hostStart;
    const missing =
      (renderer.has_missing_resources
        ? renderer.has_missing_resources(simulation)
        : JSON.parse(renderer.missing_assets(simulation)).length +
            JSON.parse(renderer.missing_textures(simulation)).length +
            JSON.parse(renderer.missing_material_programs?.(simulation) || '[]').length +
            JSON.parse(renderer.missing_instance_tables?.(simulation) || '[]').length +
            Number(renderer.render_pipeline_ready?.(simulation) === false) >
          0) || Boolean(simulation.needs_chunk_pages?.());
    if (missing && !loadingAssets) {
      const owner = simulation;
      const token = runtimeGeneration.begin(owner);
      loadingAssets = true;
      updateControls();
      loadRenderAssets(renderer, owner, undefined, token)
        .then(() => {
          if (!token.isCurrent() || simulation !== owner) return;
          pixelReceiptStale = true;
          loadingAssets = false;
          resetClock('assets', true);
          updateControls();
        })
        .catch(async (error) => {
          if (!token.isCurrent() || simulation !== owner) return;
          if (!rendererRecovery.lost(renderer)) {
            fail(error);
            return;
          }
          try {
            await recoverPlayerRenderer([], token);
            loadingAssets = false;
            updateControls();
          } catch (failure) {
            fail(failure);
          }
        });
    }
    if (!missing && !loadingAssets && !transitionLoading && renderer.streaming_mesh_assets) {
      const owner = simulation;
      const targetRenderer = renderer;
      updateMeshStreaming(targetRenderer, owner, undefined, {
        isCurrent: () =>
          renderer === targetRenderer &&
          simulation === owner &&
          !recoveringRenderer &&
          !loadingAssets &&
          !transitionLoading,
      });
    }
    if (!missing) {
      const renderStart = frame ? performance.now() : 0;
      if (renderer.draw_interpolated) renderer.draw_interpolated(simulation, alpha);
      else renderer.draw(simulation);
      playtest.presented();
      if (pixelReceiptStale) {
        pixelReceiptStale = false;
        host.ui.deviceFacts = pixelDeviceFacts(renderer, canvas);
      }
      if (frame) {
        frame.submissions++;
        frame.render_submit_ms = performance.now() - renderStart;
      }
      if (!marks.first_frame_submitted) {
        marks.first_frame_submitted = performance.now();
        if (loading) loading.hidden = true;
        readyResolve({
          scene_id: transitionStatus.active_scene || scene.id,
          build_id: manifest.application_build?.build_id || null,
          backend: JSON.parse(renderer.capabilities_json()).backend,
        });
      }
    }
    observePacer(t, !missing ? Boolean(host.ui?.lastChanged) : undefined);
    frames++;
    if (frame) frame.total_cpu_ms = performance.now() - started;
  } catch (error) {
    if (!rendererRecovery.lost(renderer)) fail(error);
  } finally {
    if (frame) {
      frame.total_cpu_ms = performance.now() - started;
      profiler.record(frame);
      if (measuring && samples.length < 7200) samples.push(frame);
    }
  }
  requestAnimationFrame(draw);
}

pauseButton?.addEventListener('click', () => {
  try {
    setPaused(playing());
  } catch (error) {
    fail(error);
  }
});
restartButton?.addEventListener('click', () => {
  restart().catch((error) =>
    saveMessage(
      `Restart failed: ${error.message || error}. ${error.runtimeCommitted ? 'Replacement committed; presentation stopped.' : 'Current game retained.'}`,
      true,
    ),
  );
});
saveButton?.addEventListener('click', () => {
  saveSlot().catch((error) => saveMessage(`Save failed: ${error.message || error}`, true));
});
loadButton?.addEventListener('click', () => {
  loadSlot().catch((error) =>
    saveMessage(
      `Load failed: ${error.message || error}. ${error.runtimeCommitted ? 'Replacement committed; presentation stopped.' : 'Current game retained.'}`,
      true,
    ),
  );
});
soundButton?.addEventListener('click', async () => {
  try {
    host.audioEnabled = !host.audioEnabled || !host.audioStarted;
    if (host.audioEnabled) await host.unlockAudio();
    else host.stopVoices();
    soundButton.setAttribute('aria-pressed', String(host.audioEnabled));
    soundButton.textContent = host.audioEnabled ? 'Mute sound' : 'Enable sound';
    soundButton.title = '';
    delete soundButton.dataset.warning;
  } catch (error) {
    host.reportAudio('context_failed', error?.message || String(error));
  }
});
document
  .getElementById('fullscreen')
  ?.addEventListener('click', () =>
    document.getElementById('game').requestFullscreen?.().catch(fail),
  );
document.addEventListener('visibilitychange', () => {
  presentationClock.sample(simulation, 0, false);
  resetClock('visibility', true);
  pacer?.set_suspended(Boolean(document.hidden));
  if (document.hidden) persistence?.flush('hidden');
});
new ResizeObserver(() => {
  // The ship chrome sizes the backing store itself, at full device resolution.
  if (renderer && !chrome) {
    resizeRenderer(canvas, renderer);
    pixelReceiptStale = true;
    if (simulation) renderer.set_scene_camera?.(simulation);
  }
}).observe(canvas);

{
  // Observation/profiling controls never mutate authoritative gameplay. Detailed
  // legacy evidence remains available only with ?measure=1.
  window.enginePlayer = Object.freeze({
    ready,
    simulateDeviceLoss: () => renderer.simulate_device_loss(),
    rendererRecovery: () => ({
      attempts: rendererRecovery.attempts,
      recovering: recoveringRenderer,
      status: JSON.parse(renderer.render_status_json()),
    }),
    uiState: () => host.uiState(),
    controllers: () => host.controllerState(),
    claimController: (slot, player) => host.claimController(slot, player),
    releaseController: (slot) => host.releaseController(slot),
    inputPreferences: () => structuredClone(host.inputPreferences),
    setInputPreferences: (preferences) => host.setInputPreferences(preferences),
    progress: () => ({
      ...(persistence ? { persistence: persistence.status() } : {}),
      ...(pacer ? { pacer: JSON.parse(pacer.report_json()) } : {}),
      frames,
      tick: simulation?.current_tick?.() ?? tick,
      dropped_seconds: droppedSeconds,
      clock: clockAccounting.report(accumulator),
      runtime_generation: runtimeGeneration.generation,
      session: simulation ? sessionStatus(simulation) : null,
      controls: { running: playing(), registered: playerControls() },
      transition_loading: transitionLoading,
      preloading: worldPreloader.status(),
      interpolation: presentationClock.status(),
      devices: host.deviceState(),
    }),
    profile: (options) => ({
      ...profiler.report(options),
      ...(pacer ? { pacer: JSON.parse(pacer.report_json()) } : {}),
      clock: clockAccounting.report(accumulator),
      identity: {
        build_id: manifest?.application_build?.build_id ?? null,
        source_hash: manifest?.application_build?.source_hash ?? null,
        runtime_generation: runtimeGeneration.generation,
        world_id: manifest?.world_id ?? null,
        world_revision: manifest?.world_revision ?? null,
        scene_revision: manifest?.scene_revision ?? null,
        tick: simulation?.current_tick?.() ?? tick,
        session: simulation ? sessionStatus(simulation) : null,
        controls: { running: playing(), registered: playerControls() },
      },
      runtime: simulation?.runtime_profile_json
        ? JSON.parse(simulation.runtime_profile_json())
        : null,
      renderer: renderer ? JSON.parse(renderer.capabilities_json()) : null,
      devices: host.deviceState(),
    }),
    // Ship shell: the platform slice's test hook (status, event ids, effect log), or null.
    platform: () => platform?.hook() ?? null,
    // The tape of a ?record=1 session: every input frame, platform messages included.
    recording: () => (playtest.recorder.tape ? playtest.recorder.capture('telemetry') : null),
    setProfiling: (enabled) => {
      profiler.setEnabled(enabled);
      simulation?.set_profiling?.(profiler.enabled);
      return profiler.enabled;
    },
    resetProfile: () => {
      profiler.reset();
      simulation?.reset_profile?.();
    },
    ...(measuring
      ? {
          snapshot: () => JSON.parse(simulation.state_json()),
          report: () => ({
            marks: { ...marks },
            frames,
            tick,
            session: simulation ? sessionStatus(simulation) : null,
            controls: { running: playing(), registered: playerControls() },
            devices: host.deviceState(),
            world_id: scene?.format === 'engine-world' ? scene.root_scene : null,
            dropped_seconds: droppedSeconds,
            sample_capacity: 7200,
            sample_scope:
              'First retained frames only; use profile() cumulative metrics for the full enabled interval',
            samples: samples.map((sample) => ({ ...sample })),
            backend: renderer ? JSON.parse(renderer.capabilities_json()) : null,
            wasm_linear_memory_bytes: wasm?.memory?.buffer?.byteLength ?? null,
            scene_revision: manifest?.scene_revision,
            build_id: manifest?.application_build?.build_id || null,
            resources: performance.getEntriesByType('resource').map((entry) => entry.toJSON()),
          }),
        }
      : {}),
  });
}

const progressOptions = {
  runtime: () => simulation,
  project: () => (desktopStorage ? `desktop:${desktopStorage.appId}` : 'standalone'),
  storage: () => desktopStorage,
  busy: () => operationBusy || loadingAssets || !simulation,
  load: loadReviewedProgress,
};

// GameHostUi consumes Escape for a modal and for a focused or scrolling navigation
// element. The browser's back is delivered as that same Escape under that condition.
function uiConsumesBack() {
  const { ui } = host;
  return ui.modalActive() || Boolean(ui.enabled && (ui.focused || ui.navigationScroll));
}
function sendBack() {
  // Like a keyboard Escape it targets the focused element, so a focused native widget
  // handles it (cancelling its pending edit) exactly as it handles the key.
  const target = document.activeElement ?? window;
  const init = { code: 'Escape', key: 'Escape', bubbles: true, cancelable: true };
  for (const type of ['keydown', 'keyup']) target.dispatchEvent(new KeyboardEvent(type, init));
}
function shipApi() {
  const maximum = () => JSON.parse(renderer.capabilities_json()).max_texture_dimension || 8192;
  return {
    canvas,
    uiRoot: document.getElementById('game-ui'),
    host,
    ready: sceneNamed,
    firstFrame: ready,
    restart,
    audio: { unlock: () => host.unlockAudio(), stop: () => host.stopVoices() },
    uiConsumesBack,
    sendBack,
    persistence,
    // Created after the page mounts, so read when needed.
    get platform() {
      return platform;
    },
    display: {
      limit: () => (renderer ? maximum() : 0),
      apply(width, height) {
        canvas.width = width;
        canvas.height = height;
        renderer.resize(width, height);
        pixelReceiptStale = true;
        if (simulation) renderer.set_scene_camera?.(simulation);
      },
    },
  };
}

// Web exports carry no app id yet, so saves are keyed by the directory the page is served from.
function shipAppId() {
  return manifest.app_id || new URL('./', location.href).pathname;
}
async function mountShipShell() {
  const { ShipPersistence } = await import('./ship/persistence.js');
  let shipSaves = null;
  persistence = new ShipPersistence({
    simulation: () => simulation,
    prepare: prepareSimulation,
    install: installSimulation,
    operate: playerOperation,
    // Never while a load or restore is replacing the simulation.
    canSave: () => Boolean(simulation) && !operationBusy,
    saves: () => (shipSaves ??= new SaveSlots('ship', shipAppId())),
    progress: (gameId) => new ProgressSlots(`ship:${shipAppId()}`, gameId),
    appId: () => shipAppId(),
    buildId: () => manifest.application_build?.build_id ?? null,
  });
  chrome = (await import('./ship/ship.js')).mountShip(shipApi());
  // Best effort: the browser may end the page before the transactions complete. Hidden
  // (above) is the reliable trigger.
  window.addEventListener('pagehide', () => persistence.flush('pagehide'));
}

async function hydrateRigClips(parsed) {
  const sceneList =
    parsed && parsed.format === 'engine-world' && parsed.scenes && typeof parsed.scenes === 'object'
      ? Object.values(parsed.scenes)
      : parsed && parsed.entities && typeof parsed.entities === 'object'
        ? [parsed]
        : [];
  const rigs = [];
  const ids = new Set();
  for (const s of sceneList) {
    if (!s || !s.entities || typeof s.entities !== 'object') continue;
    for (const entity of Object.values(s.entities)) {
      const rig = entity?.components?.['engine.rig@1'];
      if (
        rig &&
        typeof rig === 'object' &&
        rig.clips == null &&
        typeof rig.clips_asset === 'string'
      ) {
        rigs.push(rig);
        ids.add(rig.clips_asset);
      }
    }
  }
  if (ids.size === 0) return;
  const cache = new Map();
  await Promise.all(
    [...ids].map(async (id) => {
      if (!/^[0-9a-f]{64}$/.test(id)) throw new Error(`Invalid rig clips_asset id: ${id}`);
      const response = await fetch(`./assets/${id}.rig`);
      if (!response.ok) throw new Error(`Exported rig clips asset ${id} is missing`);
      const bytes = await readBounded(response, 16 * 1024 * 1024);
      const asset = JSON.parse(new TextDecoder().decode(bytes));
      if (!asset || asset.format !== 'engine-rig-clips' || asset.version !== 1 || !asset.clips) {
        throw new Error(`Invalid rig clips asset ${id}`);
      }
      cache.set(id, asset.clips);
    }),
  );
  for (const rig of rigs) {
    rig.clips = cache.get(rig.clips_asset);
  }
}

async function boot() {
  if (shell === 'ship') {
    await mountShipShell();
  } else {
    playtest = (await import('./playtest-panel.js')).mountPlaytest(playtestOptions);
    const { ProgressPanel } = await import('./progress-panel.js');
    progressPanel = new ProgressPanel(document.getElementById('progress-panel'), progressOptions);
  }
  const imported = await import('./pkg/engine_web.js');
  ArenaRenderer = imported.ArenaRenderer;
  WasmSimulation = imported.WasmSimulation;
  WasmResourceLedger = imported.WasmResourceLedger;
  marks.glue_ready = performance.now();
  const manifestPromise = fetch('./export-manifest.json').then(async (response) => {
    if (!response.ok) throw new Error('Exported manifest is missing');
    return JSON.parse(new TextDecoder().decode(await readBounded(response, 1024 * 1024)));
  });
  const scenePromise = manifestPromise.then(async (description) => {
    const path = description.entry_kind === 'world' ? description.entry_world : 'scene.json';
    if (path !== 'world.json' && path !== 'scene.json')
      throw new Error('Unsupported exported entry path');
    const response = await fetch(`./${path}`);
    if (!response.ok) throw new Error(`Exported ${path} is missing`);
    const bytes = await readBounded(response, 64 * 1024 * 1024);
    if (description.entry_kind === 'world') await verifyWorldPayload(bytes, description);
    const parsed = JSON.parse(new TextDecoder().decode(bytes));
    await hydrateRigClips(parsed);
    return parsed;
  });
  wasm = await imported.default();
  imported.initialize();
  marks.wasm_ready = performance.now();
  [scene, manifest] = await Promise.all([scenePromise, manifestPromise]);
  desktopStorage = createDesktopStorage();
  host.configureInputPreferences(desktopStorage?.appId || manifest.app_id || location.pathname);
  saves = new SaveSlots(
    desktopStorage ? `desktop:${desktopStorage.appId}` : `standalone:${location.pathname}`,
    scene.format === 'engine-world' ? `world:${scene.root_scene}` : scene.id,
    desktopStorage,
  );
  document.title = scene.label || 'Game';
  sceneKnown({ label: document.title });
  const title = document.getElementById('game-title');
  if (title) title.textContent = document.title;
  renderer = await imported.ArenaRenderer.create(canvas, query.get('backend') || 'auto');
  marks.renderer_ready = performance.now();
  if (chrome) chrome.fit();
  else resizeRenderer(canvas, renderer);
  if (shell === 'ship') {
    if (!measuring && imported.WasmFramePacer) {
      pacer = new imported.WasmFramePacer();
      pacer.set_suspended(Boolean(document.hidden));
      mountPacerSignals();
    }
    const { createShipPlatform } = await import('./ship/platform-slice.js');
    platform = await createShipPlatform({
      HostClass: imported.WasmPlatformHost,
      manifest,
      appId: shipAppId(),
      persistence,
      log: (line) => console.info(`[platform] ${line}`),
    });
  }
  // Ship: the best saved game, else a fresh one. Dev: always a fresh one.
  if (persistence) await persistence.restore();
  else await restart();
  // Test hook: ?record=1 starts the recorder before the first step, so the tape holds every
  // platform message of the session.
  if (platform && query.get('record') === '1' && simulation) playtest.recorder.start(simulation);
  marks.assets_ready = performance.now();
  if (pauseButton) {
    pauseButton.disabled = false;
    restartButton.disabled = false;
  }
  canvas.focus();
  requestAnimationFrame(draw);
}
boot().catch(fail);
