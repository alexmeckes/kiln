// Game transport, Studio controls, world transitions, and camera/canvas resizing.
import { $, TRANSFORM, clone, pretty } from './state.js';
import { WasmSimulation } from '../pkg/engine_web.js';
import { SaveSlots } from '../game-host.js';
import {
  admitPreparedScene,
  sessionStatus,
  recoverableTransition,
  retainRenderAssets,
  hydrateRigClips,
  loadRenderAssets,
  configureGameCamera,
} from '../player-runtime.js';

export function createRuntime(deps) {
  const {
    state,
    canvas,
    keys,
    runtimeGeneration,
    worldPreloader,
    presentationClock,
    profiler,
    clockAccounting,
    rendererRecovery,
    gameHost,
    progressPanel,
    playtest,
    navigationOverlay,
    uiBoundsOverlay,
    playMode,
  } = deps;
  const live = (...a) => deps.live(...a);
  const record = (...a) => deps.record(...a);
  const notify = (...a) => deps.notify(...a);
  const fail = (...a) => deps.fail(...a);
  const savedStatus = (...a) => deps.savedStatus(...a);
  const resetClock = (...a) => deps.resetClock(...a);
  const drawSubmitted = (...a) => deps.drawSubmitted(...a);
  const beginRendererRecovery = (...a) => deps.beginRendererRecovery(...a);
  const loadAssets = (...a) => deps.loadAssets(...a);
  const renderInspector = (...a) => deps.renderInspector(...a);
  const renderAssets = (...a) => deps.renderAssets(...a);
  const renderSaves = (...a) => deps.renderSaves(...a);
  const setTool = (...a) => deps.setTool(...a);
  const api = (...a) => deps.api(...a);
  const transform = (...a) => deps.transform(...a);

  let dash = false;
  function setDash(value) {
    dash = Boolean(value);
  }

  function studioControls() {
    return state.playing && state.game?.player_controls_json
      ? JSON.parse(state.game.player_controls_json())
      : null;
  }
  function studioRunning() {
    return state.running && !studioControls()?.paused;
  }
  function studioControlsBusy() {
    return Boolean(
      state.runtimeLoading ||
      state.runtimeStepping ||
      state.assetLoading ||
      state.transitionLoading ||
      state.assetError ||
      state.rendererRecovering,
    );
  }
  function setStudioPaused(paused) {
    if (!state.playing || studioControlsBusy()) return;
    if (studioControls()) playtest.recorder.pause(state.game, paused);
    state.exactPreview = false;
    state.running = !paused;
    keys.clear();
    dash = false;
    gameHost.clearInput();
    gameHost.stopVoices();
    resetClock('pause', true);
    syncState();
    updateTransport();
    canvas.focus();
  }

  function studioControlAction(action, value, repeat = false) {
    const controls = studioControls();
    if (!controls || action !== controls.pause_action || !(value > 0)) return false;
    if (!repeat && !document.hidden) setStudioPaused(studioRunning());
    return true;
  }
  gameHost.onControlAction = studioControlAction;
  gameHost.onControlSample = (sample, repeat) => {
    if (!studioControls()) return false;
    try {
      const mapped = JSON.parse(state.game.map_input(JSON.stringify(sample)));
      return Object.entries(mapped.actions).some(([action, value]) =>
        studioControlAction(action, value, repeat),
      );
    } catch (error) {
      fail(error);
      return false;
    }
  };
  let studioPauseGamepadHeld = false;
  function pollStudioPauseGamepad() {
    const controls = studioControls();
    if (!controls) return;
    const mapped = JSON.parse(
      state.game.map_input(JSON.stringify({ gamepads: gameHost.sampleGamepads() })),
    );
    const held = (mapped.actions[controls.pause_action] || 0) > 0;
    if (held && !studioPauseGamepadHeld) studioControlAction(controls.pause_action, 1);
    studioPauseGamepadHeld = held;
  }
  async function stepStudioFrame() {
    if (!state.playing || studioControlsBusy()) return;
    const paused = studioControls()?.paused;
    try {
      if (paused) playtest.recorder.pause(state.game, false);
      if (state.game.is_world?.()) await stepWorldTape([actionFrame()]);
      else playtest.recorder.step(state.game, actionFrame());
    } finally {
      if (paused && sessionStatus(state.game).phase === 'active')
        playtest.recorder.pause(state.game, true);
    }
    syncState();
    updateTransport();
  }
  function actionFrame() {
    const fallback = inputFrame(),
      actions = {};
    for (const [key, value] of Object.entries(fallback))
      if (state.actions[key]) actions[key] = typeof value === 'boolean' ? Number(value) : value;
    const frame = gameHost.input(state.game, { actions });
    const controls = studioControls();
    if (controls) delete frame.actions[controls.pause_action];
    return frame;
  }
  function inputFrame() {
    let x = Number(keys.has('right')) - Number(keys.has('left')),
      z = Number(keys.has('down')) - Number(keys.has('up'));
    const length = Math.hypot(x, z);
    if (length > 1) {
      x /= length;
      z /= length;
    }
    const yaw = state.renderer ? JSON.parse(state.renderer.camera_json()).yaw : 0;
    const frame = {
      move_x: x * Math.cos(yaw) + z * Math.sin(yaw),
      move_z: -x * Math.sin(yaw) + z * Math.cos(yaw),
      dash,
    };
    dash = false;
    return frame;
  }
  function updateTransport() {
    $('play-button').disabled = state.runtimeLoading;
    $('play-button').textContent = state.playing ? '▶ Restart' : '▶ Play';
    $('pause-button').disabled = !state.playing || studioControlsBusy();
    $('pause-button').textContent = studioRunning() ? 'Ⅱ' : '▶';
    $('step-button').disabled = !state.playing || studioRunning() || studioControlsBusy();
    $('stop-button').disabled = !state.playing;
    $('mode-label').textContent = state.playing ? (studioRunning() ? 'RUNNING' : 'PAUSED') : 'EDIT';
    $('view-label').textContent = state.playing ? 'GAME VIEW' : 'SCENE VIEW';
    $('game-hud').hidden = !state.playing || !state.snapshot?.player_id;
    $('interaction-hint').textContent = state.playing
      ? gameHost.mapsPresent
        ? 'Game input bindings active'
        : 'WASD / arrows move · Space dash · Right drag orbit'
      : 'Right drag orbit · Middle drag pan · Scroll zoom · F frame · Q select / W move';
    for (const button of document.querySelectorAll(
      '[data-create],#import-asset,#add-component-button',
    ))
      button.disabled = state.playing;
    $('save-game-button').disabled = !state.playing;
    $('load-game-button').disabled = !state.playing;
    gameHost.enabled = state.playing && studioRunning() && !studioControlsBusy();
    if (!studioRunning()) gameHost.stopVoices();
    savedStatus();
  }
  function invalidateRuntimeWork() {
    navigationOverlay.clear();
    runtimeGeneration.invalidate();
    worldPreloader.cancel({ clear: true });
    if (state.game?.is_world?.()) {
      const status = sessionStatus(state.game);
      if (status.phase === 'prepared' || recoverableTransition(status))
        state.game.cancel_transition(status.epoch);
    }
    state.transitionLoading = false;
    state.transitionPromise = null;
    state.assetLoading = null;
  }
  function pruneStudioAssets(additional = []) {
    const simulations = [state.editor, state.game, ...additional].filter(Boolean);
    retainRenderAssets(state.renderer, simulations);
    if (!state.renderer?.render_asset_ids) return;
    const retained = new Set(
      simulations.flatMap((simulation) => {
        const ids = JSON.parse(state.renderer.render_asset_ids(simulation));
        return [...ids.meshes, ...ids.textures, ...(ids.programs || [])];
      }),
    );
    for (const id of state.loadedAssets) if (!retained.has(id)) state.loadedAssets.delete(id);
  }
  function importedAsset({ id, kind, metadata, bytes }) {
    state.loadedAssets.add(id);
    state.assets.set(id, { ...state.assets.get(id), asset_id: id, kind, metadata, bytes });
  }
  const runtimeAssetUrl = (id) => (state.connected ? `/assets/${id}` : `./assets/${id}`);

  function installGame(candidate, running) {
    const previous = state.game;
    let actions, saves;
    try {
      // Reconcile the observation flag after asynchronous asset admission.
      candidate.set_profiling?.(profiler.enabled);
      configureGameCamera(state.renderer, candidate);
      profiler.span('load.first_draw_submission', () => drawSubmitted(candidate));
      const observed = JSON.parse(candidate.game_host_state_json());
      actions = JSON.parse(candidate.catalog_json()).actions || {};
      const source = JSON.parse(candidate.scene_json());
      saves = new SaveSlots(
        state.project?.project_id || location.pathname,
        source.format === 'engine-world' ? `world:${source.root_scene}` : source.id,
      );
      gameHost.reset();
      gameHost.configure(observed.scene);
      gameHost.update(observed, {
        simulation: candidate,
        running: false,
        playing: true,
        camera: JSON.parse(state.renderer.camera_json()),
      });
    } catch (error) {
      candidate.free();
      if (previous) {
        try {
          configureGameCamera(state.renderer, previous);
          gameHost.configure(JSON.parse(previous.game_host_state_json()).scene);
        } catch {
          /* Preserve the admission failure; the draw loop reports device loss. */
        }
      }
      throw error;
    }
    state.game = candidate;
    state.exactPreview = false;
    state.playing = true;
    state.running = running;
    state.assetError = false;
    state.assetLoading = null;
    state.transitionLoading = false;
    state.actions = actions;
    state.saves = saves;
    previous?.free();
    try {
      pruneStudioAssets();
      worldPreloader.refresh(state.game);
      resetClock('runtime', true);
      state.eventKeys.clear();
      keys.clear();
      dash = false;
      syncState();
      updateTransport();
      renderInspector();
    } catch (error) {
      state.running = false;
      state.assetError = true;
      error.runtimeCommitted = true;
      throw error;
    }
  }
  async function startGame() {
    if (state.runtimeLoading) return;
    const wasRunning = state.running;
    invalidateRuntimeWork();
    const token = runtimeGeneration.begin(state.game);
    let candidate;
    state.runtimeLoading = true;
    state.running = false;
    gameHost.enabled = false;
    updateTransport();
    try {
      let source = state.scene;
      const world = Object.values(source.entities).some(
        (entity) => entity.components['engine.world@1'],
      );
      if (world) {
        if (!state.connected)
          throw new Error('World play requires a project service or a world export');
        source = (await api('/api/world', { path: state.path, op: 'bundle' })).bundle;
      } else {
        source = clone(source);
      }
      await hydrateRigClips(source, runtimeAssetUrl, token.signal);
      if (!token.isCurrent()) throw new DOMException('Superseded game start', 'AbortError');
      candidate = profiler.span(
        'start.candidate_construct',
        () => new WasmSimulation(JSON.stringify(source), 1),
      );
      candidate.set_profiling?.(profiler.enabled);
      retainRenderAssets(state.renderer, [state.editor, state.game, candidate]);
      await profiler.spanAsync('start.assets', () =>
        loadRenderAssets(state.renderer, candidate, runtimeAssetUrl, {
          ...token,
          onImport: importedAsset,
        }),
      );
      if (!token.isCurrent()) throw new DOMException('Superseded game start', 'AbortError');
      const accepted = candidate;
      candidate = null;
      installGame(accepted, true);
      state.checkpoint = null;
      $('restore-button').disabled = true;
      gameHost.unlockAudio().catch(fail);
      record('play', 'Started a separate runtime from the authored scene');
      canvas.focus();
    } catch (error) {
      candidate?.free();
      if (token.isCurrent() && !error.runtimeCommitted) {
        state.running = wasRunning;
        pruneStudioAssets();
        worldPreloader.refresh(state.game);
        syncState();
      }
      throw error;
    } finally {
      if (token.isCurrent()) {
        state.runtimeLoading = false;
        updateTransport();
      }
    }
  }
  async function stepWorld(ticks, actions) {
    return stepWorldTape(Array.from({ length: ticks }, () => ({ actions })));
  }
  async function stepWorldTape(frames) {
    if (!Array.isArray(frames) || frames.length > 3600)
      throw new Error('An action tape permits at most 3600 frames');
    if (state.runtimeStepping || state.runtimeLoading)
      throw new Error('Another runtime control operation is in progress');
    const owner = state.game;
    state.runtimeStepping = owner;
    try {
      if (sessionStatus(owner).phase !== 'active') await prepareStudioTransition();
      for (const frame of frames) {
        if (state.game !== owner) throw new Error('World step was superseded by another runtime');
        try {
          playtest.recorder.step(owner, frame);
        } catch (error) {
          const failed = sessionStatus(owner);
          if (recoverableTransition(failed)) owner.cancel_transition(failed.epoch);
          throw error;
        }
        if (sessionStatus(owner).phase !== 'active') await prepareStudioTransition();
      }
      if (state.game !== owner) throw new Error('World step was superseded by another runtime');
      syncState();
      return JSON.parse(owner.state_json());
    } finally {
      if (state.runtimeStepping === owner) state.runtimeStepping = null;
      // Pause and Step stay disabled while stepping, so refresh them only once it has ended.
      updateTransport();
    }
  }
  function prepareStudioTransition() {
    if (state.transitionPromise) return state.transitionPromise;
    const pending = runStudioTransition();
    state.transitionPromise = pending;
    const clear = () => {
      if (state.transitionPromise === pending) state.transitionPromise = null;
    };
    pending.then(clear, clear);
    return pending;
  }
  async function runStudioTransition() {
    const owner = state.game,
      status = sessionStatus(owner);
    if (status.phase === 'failed') {
      if (!recoverableTransition(status))
        throw new Error(status.failure?.message || 'World runtime fault');
      owner.cancel_transition(status.epoch);
      throw new Error(
        `Transition rejected: ${status.failure?.message || 'Destination preparation failed'}`,
      );
    }
    if (status.phase !== 'prepared' || state.transitionLoading) return;
    const token = runtimeGeneration.begin(owner);
    state.transitionLoading = true;
    gameHost.enabled = false;
    gameHost.clearInput();
    try {
      await admitPreparedScene({
        owner,
        renderer: state.renderer,
        token,
        assetUrl: runtimeAssetUrl,
        retained: [state.editor],
        preloader: worldPreloader,
        onImport: importedAsset,
        submit: drawSubmitted,
        recoverRenderer: (error, retained, token) =>
          rendererRecovery.lost(state.renderer) ? beginRendererRecovery(retained, token) : null,
        onActivated: () => {
          const active = JSON.parse(owner.game_host_state_json());
          gameHost.configure(active.scene, active);
          worldPreloader.refresh(owner);
        },
      });
      if (!token.isCurrent() || state.game !== owner) return;
      pruneStudioAssets();
      syncState();
    } finally {
      if (token.isCurrent() && state.game === owner) {
        state.transitionLoading = false;
        resetClock('transition', true);
        updateTransport();
      }
    }
  }
  function stopGame(refresh = true, retained = []) {
    invalidateRuntimeWork();
    state.runtimeLoading = false;
    state.transitionLoading = false;
    state.assetLoading = null;
    gameHost.reset();
    gameHost.enabled = false;
    state.running = false;
    state.exactPreview = false;
    state.playing = false;
    state.game?.free();
    state.game = null;
    pruneStudioAssets(retained);
    state.renderer?.set_grid(state.grid);
    state.renderer?.set_gizmos(state.tool === 'move');
    state.renderer?.select(state.selected);
    keys.clear();
    dash = false;
    resetClock('stop');
    if (refresh && state.editor) {
      syncState();
      updateTransport();
      renderInspector();
      renderAssets();
      record('stop', 'Returned to authored state');
    }
  }
  function syncState(frame = null) {
    if (!live()) return;
    $('projection').value = JSON.parse(state.renderer.camera_json()).projection;
    $('projection').disabled = state.playing;
    $('grid-button').disabled = state.playing;
    const queryStarted = performance.now();
    state.snapshot = JSON.parse(live().snapshot_json());
    state.hostSnapshot = JSON.parse(live().game_host_state_json());
    if (frame) frame.host_query_ms += performance.now() - queryStarted;
    const hostStarted = performance.now();
    gameHost.update(state.hostSnapshot, {
      simulation: live(),
      alpha: state.presentationAlpha ?? 1,
      running: studioRunning() && !studioControlsBusy(),
      audioRunning: studioRunning() && (!studioControlsBusy() || state.transitionLoading),
      playing: state.playing,
      camera: JSON.parse(state.renderer.camera_json()),
    });
    if (frame) frame.host_update_ms += performance.now() - hostStarted;
    const s = state.snapshot;
    $('tick-label').textContent = `TICK ${s.tick}`;
    $('game-status').textContent =
      s.status === 'won' ? 'COMPLETE' : s.status === 'lost' ? 'DEFEATED' : 'LIVE';
    $('game-score').textContent = `SCORE ${s.score}`;
    $('game-health').textContent = `HEALTH ${s.player_health}`;
    $('game-dash').textContent =
      s.dash_ready_tick > s.tick
        ? `DASH ${((s.dash_ready_tick - s.tick) / 60).toFixed(1)}s`
        : 'DASH READY';
    if (state.playing && s.player_id && s.status !== 'running') {
      state.running = false;
      updateTransport();
    }
    for (const event of s.events || []) {
      const key = JSON.stringify(event);
      if (!state.eventKeys.has(key)) {
        state.eventKeys.add(key);
        record(event.kind, event.message, event.tick);
      }
    }
    if (state.eventKeys.size > 500) state.eventKeys = new Set((s.events || []).map(JSON.stringify));
    if (state.playing && state.selected)
      $('runtime-entity').textContent = pretty(
        s.entities.find((e) => e.id === state.selected) || null,
      );
  }
  function frameSelection() {
    if (state.renderer && state.selected) state.renderer.frame_entity(live(), state.selected);
  }
  function frameAll() {
    if (state.renderer && live()) state.renderer.frame_scene(live());
  }
  // Viewport interaction. Translate world-space drags into authored local space.
  function parentLocalDelta(id, delta) {
    const chain = [];
    let parent = state.scene.entities[id]?.parent;
    while (parent) {
      const entity = state.scene.entities[parent];
      if (!entity) break;
      chain.unshift(entity.components[TRANSFORM] || transform([0, 0, 0]));
      parent = entity.parent;
    }
    let result = [...delta];
    for (const t of chain) {
      const [qx, qy, qz, qw] = t.rotation,
        q = [-qx, -qy, -qz];
      const cross = (a, b) => [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
      ];
      const uv = cross(q, result),
        uuv = cross(q, uv);
      result = result.map((v, i) => (v + 2 * (qw * uv[i] + uuv[i])) / t.scale[i]);
    }
    return result;
  }
  function resize() {
    if (!state.renderer) return;
    const rect = canvas.getBoundingClientRect(),
      ratio = Math.min(devicePixelRatio || 1, 2),
      max = JSON.parse(state.renderer.capabilities_json()).max_texture_dimension || 8192;
    const w = Math.min(max, Math.max(1, Math.round(rect.width * ratio))),
      h = Math.min(max, Math.max(1, Math.round(rect.height * ratio)));
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
      state.renderer.resize(w, h);
    }
  }
  new ResizeObserver(() => {
    try {
      resize();
    } catch (error) {
      fail(error);
    }
  }).observe($('viewport'));

  return {
    studioControls,
    studioRunning,
    studioControlsBusy,
    setStudioPaused,
    studioControlAction,
    pollStudioPauseGamepad,
    stepStudioFrame,
    actionFrame,
    inputFrame,
    updateTransport,
    invalidateRuntimeWork,
    pruneStudioAssets,
    importedAsset,
    runtimeAssetUrl,
    installGame,
    startGame,
    stepWorld,
    stepWorldTape,
    prepareStudioTransition,
    runStudioTransition,
    stopGame,
    syncState,
    frameSelection,
    frameAll,
    parentLocalDelta,
    resize,
    setDash,
  };
}
