// Frame loop, GPU renderer recovery, Studio telemetry/profile hooks, and window.engineStudio API.
import { $, clone } from './state.js';
import { ArenaRenderer } from '../pkg/engine_web.js';
import { VisualPreview, visualPreviewContract } from '../visual-preview.js';
import {
  sessionStatus,
  recoverableTransition,
  updateMeshStreaming,
  loadRenderAssets,
  configureGameCamera,
  observeFixedTick,
} from '../player-runtime.js';

export function createLoop(deps) {
  const {
    state,
    query,
    canvas,
    loadedBuildId,
    playMode,
    ready,
    runtimeGeneration,
    worldPreloader,
    presentationClock,
    profiler,
    clockAccounting,
    rendererRecovery,
    gameHost,
    playtest,
    navigationOverlay,
    uiBoundsOverlay,
    effectsPanel,
    perfAudit,
    entitySearch,
    scriptPanel,
    spritesPanel,
    tilesPanel,
    audioPreview,
    audioPanel,
  } = deps;
  const live = (...a) => deps.live(...a);
  const record = (...a) => deps.record(...a);
  const fail = (...a) => deps.fail(...a);
  const commit = (...a) => deps.commit(...a);
  const select = (...a) => deps.select(...a);
  const loadProjectScene = (...a) => deps.loadProjectScene(...a);
  const startGame = (...a) => deps.startGame(...a);
  const stopGame = (...a) => deps.stopGame(...a);
  const setStudioPaused = (...a) => deps.setStudioPaused(...a);
  const studioControlsBusy = (...a) => deps.studioControlsBusy(...a);
  const studioRunning = (...a) => deps.studioRunning(...a);
  const pollStudioPauseGamepad = (...a) => deps.pollStudioPauseGamepad(...a);
  const actionFrame = (...a) => deps.actionFrame(...a);
  const inputFrame = (...a) => deps.inputFrame(...a);
  const updateTransport = (...a) => deps.updateTransport(...a);
  const importedAsset = (...a) => deps.importedAsset(...a);
  const runtimeAssetUrl = (...a) => deps.runtimeAssetUrl(...a);
  const stepWorld = (...a) => deps.stepWorld(...a);
  const stepWorldTape = (...a) => deps.stepWorldTape(...a);
  const prepareStudioTransition = (...a) => deps.prepareStudioTransition(...a);
  const runStudioTransition = (...a) => deps.runStudioTransition(...a);
  const pruneStudioAssets = (...a) => deps.pruneStudioAssets(...a);
  const syncState = (...a) => deps.syncState(...a);
  const resize = (...a) => deps.resize(...a);
  const saveGame = (...a) => deps.saveGame(...a);
  const loadGame = (...a) => deps.loadGame(...a);
  const loadGameJson = (...a) => deps.loadGameJson(...a);
  const refreshPrefabs = (...a) => deps.refreshPrefabs(...a);
  const instantiatePrefab = (...a) => deps.instantiatePrefab(...a);
  const runScenario = (...a) => deps.runScenario(...a);
  const toggleUiOverlay = (...a) => deps.toggleUiOverlay(...a);
  const commitUiNudge = (...a) => deps.commitUiNudge(...a);
  const studioControls = (...a) => deps.studioControls(...a);
  const previewDebugFrame = (...a) => deps.previewDebugFrame(...a);

  let droppedSeconds = 0;
  let recoveringRenderer = false;
  let rendererRecoveryFailed = false;
  let lastTime = 0;
  let accumulator = 0;

  function setLastTime(value) {
    lastTime = value;
  }

  function resetClock(reason, resetWall = false) {
    // Admitted debt survives normal lifecycle changes. Waiting wall time is
    // excluded below; presentation snaps independently of the fixed-step clock.
    const discard = reason === 'fault' || reason === 'overload';
    clockAccounting.discard(discard ? accumulator / 1000 : 0, reason);
    if (discard) accumulator = 0;
    if (resetWall) {
      const now = performance.now();
      if (lastTime) clockAccounting.exclude((now - lastTime) / 1000);
      lastTime = now;
    }
  }

  // Observation ends after the renderer returns from submission, not GPU completion or display.
  function drawSubmitted(simulation, alpha = 1) {
    if (state.renderer.draw_interpolated) state.renderer.draw_interpolated(simulation, alpha);
    else state.renderer.draw(simulation);
    if (simulation === state.game) playtest.presented();
    const at = performance.now();
    state.submittedFrames++;
    state.firstSubmittedAt ??= at;
    state.lastSubmittedAt = at;
    navigationOverlay.update(simulation, state.renderer);
    if (uiBoundsOverlay.enabled && !state.playing && state.scene) {
      uiBoundsOverlay.render(state.scene, state.selected);
    } else if (uiBoundsOverlay.enabled && state.playing) {
      uiBoundsOverlay.canvas.hidden = true;
    }
  }
  const visualPreview = new VisualPreview({
    context: () => ({
      ready: state.ready,
      simulation: state.playing ? state.game : null,
      generation: runtimeGeneration.generation,
      busy: state.busy || state.pending || studioControlsBusy(),
      recording: playtest.recorder.active,
      authoringGuard: {
        path: state.path,
        document_revision: state.revision,
        validation_catalog: state.catalog,
      },
    }),
    present: (simulation) => {
      // Validate the actual viewport/scroll report before drawing. The ordinary
      // host update then uses precisely this Rust path, including measured text.
      gameHost.renderUi(state.hostSnapshot.scene, simulation);
      drawSubmitted(simulation);
    },
  });
  function studioProgress() {
    return {
      ready: state.ready,
      connected: state.connected,
      application_identity: state.applicationIdentity,
      loaded_build_id: loadedBuildId,
      scene_path: state.path,
      scene_revision: state.revision,
      playing: state.playing,
      running: studioRunning(),
      exact_preview: Boolean(state.exactPreview),
      visual_preview: visualPreview.observe(),
      busy: state.busy,
      pending: Boolean(state.pending),
      asset_loading: Boolean(state.assetLoading),
      asset_error: state.assetError,
      submitted_frames: state.submittedFrames,
      session: live() ? sessionStatus(live()) : null,
      devices: gameHost.deviceState(),
      runtime_generation: runtimeGeneration.generation,
      transition_loading: state.transitionLoading,
      preloading: worldPreloader.status(),
      interpolation: presentationClock.status(),
      tick: live()?.current_tick?.() ?? null,
      dropped_seconds: droppedSeconds,
      clock: clockAccounting.report(accumulator / 1000),
      first_submitted_at_ms: state.firstSubmittedAt,
      last_submitted_at_ms: state.lastSubmittedAt,
      browser_time_origin_ms: performance.timeOrigin,
      observed_at_ms: performance.now(),
      build: state.build
        ? {
            build_id: state.build.build_id,
            source_hash: state.build.source_hash,
            identities: state.build.identities ? { ...state.build.identities } : null,
            status: state.build.status,
          }
        : null,
    };
  }
  function studioProfile(options) {
    const runtime = live()?.runtime_profile_json ? JSON.parse(live().runtime_profile_json()) : null;
    const applicationIdentity =
      runtime?.identity?.application_identity ?? state.applicationIdentity;
    // The compiled application identifies simulation compatibility. The stamp
    // identifies this Studio script; polling describes the selected publication.
    // Neither supplies a measured hash of the loaded Wasm bytes.
    return {
      ...profiler.report(options),
      clock: clockAccounting.report(accumulator / 1000),
      identity: {
        build_id: loadedBuildId,
        source_hash: null,
        simulation_identity: applicationIdentity,
        attribution:
          'Packaged Studio identity and compiled simulation identity; loaded Wasm bytes are not verified',
        runtime_generation: runtimeGeneration.generation,
        scene_path: state.path,
        session: live() ? sessionStatus(live()) : null,
      },
      selected_publication: state.build
        ? {
            build_id: state.build.build_id,
            source_hash: state.build.source_hash,
            identities: state.build.identities ? { ...state.build.identities } : null,
            status: state.build.status,
          }
        : null,
      runtime,
      renderer: state.renderer ? JSON.parse(state.renderer.capabilities_json()) : null,
      devices: gameHost.deviceState(),
    };
  }
  async function beginRendererRecovery(retained = [], token = { isCurrent: () => true }) {
    recoveringRenderer = true;
    state.rendererRecovering = true;
    gameHost.enabled = false;
    gameHost.clearInput();
    const owner = live();
    const previousRenderer = state.renderer;
    const camera = previousRenderer.camera_json();
    await worldPreloader.stager?.detach?.(previousRenderer);
    return rendererRecovery
      .recover({
        create: () => ArenaRenderer.create(canvas, query.get('backend') || 'auto'),
        admit: async (candidate, recovery) => {
          candidate.resize(Math.max(1, canvas.width), Math.max(1, canvas.height));
          for (const simulation of [...new Set([state.editor, state.game, ...retained])].filter(
            Boolean,
          )) {
            await loadRenderAssets(candidate, simulation, runtimeAssetUrl, {
              ...token,
              signal: recovery.signal,
            });
          }
          if (!token.isCurrent() || live() !== owner)
            throw new DOMException('Superseded GPU recovery', 'AbortError');
          candidate.set_camera(camera);
          candidate.set_grid(state.playing ? false : state.grid);
          candidate.set_gizmos(!state.playing && state.tool === 'move');
          candidate.select(state.selected || '');
          candidate.draw(live());
        },
        publish: (candidate) => {
          if (!token.isCurrent() || live() !== owner)
            throw new DOMException('Superseded GPU recovery', 'AbortError');
          state.renderer = candidate;
          previousRenderer.free();
        },
      })
      .then(() => {
        recoveringRenderer = false;
        resetClock('gpu-recovery', true);
        if (!retained.length) worldPreloader.refresh(owner);
        updateTransport();
        return state.renderer;
      })
      .catch((error) => {
        if (token.isCurrent()) {
          rendererRecoveryFailed = true;
          state.running = false;
        }
        throw error;
      })
      .finally(() => {
        recoveringRenderer = false;
        state.rendererRecovering = false;
        updateTransport();
      });
  }

  function animate(now) {
    if (
      state.renderer &&
      (rendererRecoveryFailed || recoveringRenderer || rendererRecovery.lost(state.renderer))
    ) {
      if (
        !rendererRecoveryFailed &&
        !recoveringRenderer &&
        !state.transitionLoading &&
        !state.runtimeLoading &&
        !state.assetLoading
      ) {
        beginRendererRecovery().catch((error) => {
          rendererRecoveryFailed = true;
          state.running = false;
          fail(error);
          updateTransport();
        });
      }
      lastTime = now;
      requestAnimationFrame(animate);
      return;
    }
    const started = performance.now();
    const interval = Math.max(0, now - lastTime);
    const frame = {
      interval_ms: interval,
      simulation_ms: 0,
      host_query_ms: 0,
      host_update_ms: 0,
      camera_ms: 0,
      render_submit_ms: 0,
      total_cpu_ms: 0,
      steps: 0,
      submissions: 0,
      dropped_seconds: 0,
    };
    lastTime = now;
    let admitted = false;
    try {
      if (state.renderer && live()) {
        resize();
        const elapsed = Math.min(interval, 100);
        if (
          !state.assetError &&
          !state.assetLoading &&
          !state.transitionLoading &&
          !state.runtimeLoading
        ) {
          const missing =
            JSON.parse(state.renderer.missing_assets(live())).length +
            JSON.parse(state.renderer.missing_textures(live())).length +
            JSON.parse(state.renderer.missing_material_programs?.(live()) || '[]').length +
            Number(state.renderer.render_pipeline_ready?.(live()) === false) +
            Number(live().needs_chunk_pages?.() || false);
          if (!missing) {
            const owner = live(),
              renderer = state.renderer;
            updateMeshStreaming(renderer, owner, runtimeAssetUrl, {
              isCurrent: () =>
                live() === owner &&
                state.renderer === renderer &&
                !state.assetLoading &&
                !state.transitionLoading &&
                !state.runtimeLoading,
              simulations: () => [state.editor, state.game],
            });
          }
          if (missing) {
            const owner = live(),
              token = runtimeGeneration.begin(owner);
            state.assetLoading = loadRenderAssets(state.renderer, owner, runtimeAssetUrl, {
              ...token,
              onImport: importedAsset,
            })
              .catch((error) => {
                if (!token.isCurrent() || live() !== owner) return;
                if (rendererRecovery.lost(state.renderer)) {
                  beginRendererRecovery([], token).catch(fail);
                  return;
                }
                state.assetError = true;
                state.running = false;
                fail(error);
                updateTransport();
              })
              .finally(() => {
                if (!token.isCurrent() || live() !== owner) return;
                state.assetLoading = null;
                resetClock('assets');
              });
          }
        }
        if (
          !state.assetLoading &&
          !state.assetError &&
          !state.transitionLoading &&
          !state.runtimeLoading
        ) {
          if (!state.exactPreview) pollStudioPauseGamepad();
          if (
            !state.exactPreview &&
            (studioRunning() || state.game?.needs_paused_steps?.()) &&
            state.playing &&
            !document.hidden
          ) {
            const simulationStarted = performance.now();
            state.game.set_profiling?.(profiler.enabled);
            frame.dropped_seconds += Math.max(0, interval - elapsed) / 1000;
            clockAccounting.admit(interval / 1000, elapsed / 1000);
            admitted = true;
            accumulator += Math.max(0, elapsed);
            let steps = 0;
            while (accumulator >= 1000 / 60 && steps < 5) {
              if (state.game.needs_chunk_pages?.()) {
                resetClock('assets');
                break;
              }
              try {
                const pausedSample = !studioRunning();
                observeFixedTick(
                  state.game,
                  () =>
                    playtest.recorder.step(
                      state.game,
                      pausedSample ? { actions: {}, messages: [] } : actionFrame(),
                    ),
                  () => {
                    frame.steps++;
                    clockAccounting.consume(pausedSample);
                    accumulator -= 1000 / 60;
                  },
                  pausedSample,
                );
              } catch (error) {
                const failed = sessionStatus(state.game);
                if (!recoverableTransition(failed)) throw error;
                state.game.cancel_transition(failed.epoch);
                state.running = false;
                resetClock('transition');
                fail(error);
                updateTransport();
                break;
              }
              steps++;
              if (studioControls()?.paused && !state.game.needs_paused_steps?.()) {
                resetClock('pause', true);
                updateTransport();
                break;
              }
              if (sessionStatus(state.game).phase !== 'active') {
                resetClock('transition');
                break;
              }
            }
            if (steps === 5 && accumulator >= 1000 / 60) {
              frame.dropped_seconds += accumulator / 1000;
              resetClock('overload');
            }
            frame.simulation_ms = performance.now() - simulationStarted;
            if (sessionStatus(state.game).phase !== 'active')
              prepareStudioTransition().catch((error) => {
                state.running = false;
                fail(error);
                updateTransport();
              });
          }
          // Gameplay can introduce another asset on this tick; preload before its first draw.
          if (
            !JSON.parse(state.renderer.missing_assets(live())).length &&
            !JSON.parse(state.renderer.missing_textures(live())).length &&
            !JSON.parse(state.renderer.missing_material_programs?.(live()) || '[]').length &&
            state.renderer.render_pipeline_ready?.(live()) !== false
          ) {
            const alpha = presentationClock.sample(
              live(),
              accumulator / 1000,
              state.playing &&
                studioRunning() &&
                !document.hidden &&
                sessionStatus(live()).phase === 'active',
            );
            const cameraStarted = performance.now();
            if (state.playing) {
              if (state.renderer.set_scene_camera_interpolated)
                state.renderer.set_scene_camera_interpolated(live(), alpha);
              else state.renderer.set_scene_camera(live());
            }
            frame.camera_ms = performance.now() - cameraStarted;
            state.presentationAlpha = alpha;
            if (state.playing && state.hostSnapshot)
              gameHost.renderUi(state.hostSnapshot.scene, live(), alpha);
            const renderStarted = performance.now();
            drawSubmitted(live(), alpha);
            frame.render_submit_ms = performance.now() - renderStarted;
            frame.submissions++;
          }
        }
        state.frames++;
        if (now - state.lastUi > 120) {
          syncState(frame);
          $('frame-stat').textContent =
            `${state.snapshot?.entities.length || 0} ENTITIES · ${state.frames} FRAMES`;
          if ($('debug-panel')?.classList.contains('active')) {
            deps.refreshDebugProfiler?.();
          }
          state.lastUi = now;
        }
      }
    } catch (error) {
      if (!rendererRecovery.lost(state.renderer)) {
        state.running = false;
        state.assetError = true;
        fail(error);
        updateTransport();
      }
    } finally {
      frame.total_cpu_ms = performance.now() - started;
      if (!admitted) {
        clockAccounting.exclude(interval / 1000);
      }
      droppedSeconds += frame.dropped_seconds;
      profiler.record(frame);
    }
    requestAnimationFrame(animate);
  }
  if (!playMode)
    window.engineStudio = {
      ready,
      simulateDeviceLoss: () => state.renderer.simulate_device_loss(),
      rendererRecovery: () => ({
        attempts: rendererRecovery.attempts,
        recovering: recoveringRenderer,
        failed: rendererRecoveryFailed,
        status: JSON.parse(state.renderer.render_status_json()),
      }),
      previewDebugFrame,
      visualPreviewContract: () => structuredClone(visualPreviewContract),
      visualPreview: () => visualPreview.observe(),
      previewVisuals: (request) => visualPreview.replace(request),
      progress: studioProgress,
      uiState: () => gameHost.uiState(),
      navigationOverlay: () => navigationOverlay.observation(),
      uiOverlay: () => uiBoundsOverlay.observation(),
      effects: () => effectsPanel.observation(),
      script: () => scriptPanel.observation(),
      perfAudit: () => perfAudit.observation(),
      entitySearch: () => entitySearch.observation(),
      sprites: () => spritesPanel.observation(),
      tiles: () => tilesPanel.observation(),
      audio: () => ({ ...audioPanel.observation(), device: audioPreview.observation() }),
      profile: studioProfile,
      setProfiling: (enabled) => {
        profiler.setEnabled(enabled);
        live()?.set_profiling?.(profiler.enabled);
        return profiler.enabled;
      },
      resetProfile: () => {
        profiler.reset();
        live()?.reset_profile?.();
      },
      renderPresentation: (alpha) => JSON.parse(live().render_presentation_json(alpha)),
      capabilities: () => ({
        project: state.project?.capabilities,
        renderer: state.renderer ? JSON.parse(state.renderer.capabilities_json()) : null,
      }),
      snapshot: () => JSON.parse(live().snapshot_json()),
      state: () => JSON.parse(live().state_json()),
      session: () => sessionStatus(live()),
      transition: async (edge, epoch) => {
        if (state.runtimeLoading || state.runtimeStepping || state.transitionLoading)
          throw new Error('Another runtime control operation is in progress');
        if (!state.playing) throw new Error('Start a world session before transitioning');
        state.running = false;
        state.game.prepare_transition(edge, epoch);
        await prepareStudioTransition();
        return JSON.parse(state.game.state_json());
      },
      cancelTransition: () => {
        if (state.runtimeLoading || state.runtimeStepping)
          throw new Error('Another runtime control operation is in progress');
        const status = sessionStatus(state.game);
        runtimeGeneration.invalidate();
        state.game.cancel_transition(status.epoch);
        state.transitionLoading = false;
        state.transitionPromise = null;
        pruneStudioAssets();
        updateTransport();
        return sessionStatus(state.game);
      },
      actionTape: (frames) => {
        state.running = false;
        return stepWorldTape(frames);
      },
      catalog: () => JSON.parse(live().catalog_json()),
      actionStep: (ticks, actions = {}) => {
        if (!Number.isInteger(ticks) || ticks < 0 || ticks > 3600)
          throw new Error('A browser step requires 0..3600 ticks');
        state.running = false;
        if (live().is_world?.()) return stepWorld(ticks, actions);
        live().action_step(ticks, JSON.stringify({ actions }));
        syncState();
        updateTransport();
        return JSON.parse(live().state_json());
      },
      scene: () => clone(state.scene),
      apply: commit,
      select,
      loadScene: loadProjectScene,
      play: startGame,
      stop: stopGame,
      pause: () => setStudioPaused(true),
      step: (ticks, input = {}) => {
        state.running = false;
        live().step(ticks, JSON.stringify(input));
        syncState();
        updateTransport();
        return state.snapshot;
      },
      checkpoint: () => live().checkpoint_json(),
      restore: (json) => {
        if (state.playing) return loadGameJson(json, true);
        live().restore_checkpoint(json);
        gameHost.reset();
        syncState();
        return state.snapshot;
      },
      save: saveGame,
      load: loadGame,
      listSaves: () => state.saves.list(),
      saveJson: (label) =>
        profiler.span('save.serialize', () => live().save_game(label || 'agent')),
      loadSaveJson: loadGameJson,
      hostState: () => JSON.parse(live().host_state_json()),
      mapInput: (sample) => JSON.parse(live().map_input(JSON.stringify(sample))),
      inputActions: (actions) => {
        for (const [key, value] of Object.entries(actions)) gameHost.pulse(key, value);
      },
      refreshPrefabs,
      instantiatePrefab,
      runScenario,
    };

  return {
    resetClock,
    setLastTime,
    drawSubmitted,
    visualPreview,
    studioProgress,
    studioProfile,
    beginRendererRecovery,
    animate,
  };
}
