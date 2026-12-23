// Export targets, scenario checks, save slots, prefabs, and atomic build reload polling.
import { $, clone, pretty, node, download } from './state.js';
import { WasmSimulation } from '../pkg/engine_web.js';
import {
  hydrateRigClips,
  loadRenderAssets,
  retainRenderAssets,
  sessionStatus,
} from '../player-runtime.js';

export function createExportAndSaves(deps) {
  const {
    state,
    loadedBuildId,
    runtimeGeneration,
    worldPreloader,
    profiler,
    gameHost,
    progressPanel,
  } = deps;
  const live = (...a) => deps.live(...a);
  const api = (...a) => deps.api(...a);
  const busy = (...a) => deps.busy(...a);
  const savedStatus = (...a) => deps.savedStatus(...a);
  const ensureEditable = (...a) => deps.ensureEditable(...a);
  const scenePath = (...a) => deps.scenePath(...a);
  const record = (...a) => deps.record(...a);
  const notify = (...a) => deps.notify(...a);
  const fail = (...a) => deps.fail(...a);
  const commit = (...a) => deps.commit(...a);
  const activateScene = (...a) => deps.activateScene(...a);
  const refreshProject = (...a) => deps.refreshProject(...a);
  const invalidateRuntimeWork = (...a) => deps.invalidateRuntimeWork(...a);
  const pruneStudioAssets = (...a) => deps.pruneStudioAssets(...a);
  const importedAsset = (...a) => deps.importedAsset(...a);
  const runtimeAssetUrl = (...a) => deps.runtimeAssetUrl(...a);
  const installGame = (...a) => deps.installGame(...a);
  const updateTransport = (...a) => deps.updateTransport(...a);
  const syncState = (...a) => deps.syncState(...a);
  const resize = (...a) => deps.resize(...a);
  const select = (...a) => deps.select(...a);
  const rememberPending = (...a) => deps.rememberPending(...a);
  const reconcilePending = (...a) => deps.reconcilePending(...a);
  const transform = (...a) => deps.transform(...a);
  const editing = (...a) => deps.editing(...a);

  function exportTargets() {
    const discovered = state.project?.capabilities?.export_targets?.targets;
    if (Array.isArray(discovered)) return discovered;
    // Older project services retain their existing web export contract. Desktop
    // availability must be advertised by the service that will perform the build.
    return [
      { target: 'web', label: 'Web', available: true },
      { target: 'macos', label: 'macOS app', available: false },
      { target: 'windows', label: 'Windows app', available: false },
    ];
  }

  function selectedExportTarget() {
    return exportTargets().find((target) => target.target === $('export-target').value);
  }

  function updateExportTarget() {
    const target = selectedExportTarget();
    const desktop = $('export-target').value !== 'web';
    $('export-desktop-options').hidden = !desktop;
    $('export-desktop-options').disabled = !desktop;
    $('export-submit').disabled = !target?.available || state.busy;
    const notes = [];
    if (!target?.available) {
      notes.push(target?.reason || 'This project service does not support this export target.');
    }
    if (target?.runtime_requirement) notes.push(target.runtime_requirement);
    if (desktop) notes.push('Desktop packages are unsigned.');
    $('export-target-status').textContent = notes.join(' ');
  }

  function exportRequest() {
    const target = selectedExportTarget();
    if (!target?.available) {
      throw new Error(target?.reason || 'This export target is unavailable on this host.');
    }
    const request = { path: state.path, output: $('export-path').value };
    if (target.target !== 'web') {
      const appId = $('export-app-id').value.trim();
      if (!appId) throw new Error('Enter a stable app identifier such as com.example.my-game.');
      Object.assign(request, {
        target: target.target,
        app_id: appId,
        app_version: $('export-app-version').value.trim(),
        backend: $('export-backend').value,
      });
      const appName = $('export-app-name').value.trim();
      if (appName) request.app_name = appName;
    }
    return request;
  }

  $('export-target').addEventListener('change', updateExportTarget);
  $('export-button').addEventListener('click', () => {
    if (!state.connected)
      return notify('Persistent exports require the local project service.', true);
    $('export-result').textContent = '';
    if (!$('export-app-name').value) $('export-app-name').value = state.project?.name || '';
    updateExportTarget();
    $('export-dialog').showModal();
  });
  $('export-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    try {
      ensureEditable();
      const request = exportRequest();
      busy(true, 'Exporting saved game…');
      updateExportTarget();
      const result = await api('/api/export', request);
      const desktop = request.target && request.target !== 'web';
      $('export-result').textContent = pretty({
        output: result.output,
        scene: state.path,
        scene_revision: result.manifest?.scene_revision,
        ...(desktop
          ? {
              launch_path: result.launch_path,
              app_id: request.app_id,
              version: request.app_version,
            }
          : {}),
        message: desktop
          ? 'Desktop app exported. Save slots stay on this device under the app identifier.'
          : 'Ready to serve on a static host. Open index.html to play.',
      });
      record('export', result.output);
      notify(
        desktop
          ? 'Desktop game exported with its scene, assets and runtime.'
          : 'Web game exported with its scene, assets and hash manifest.',
      );
    } catch (error) {
      fail(error);
    } finally {
      busy(false);
      updateExportTarget();
      savedStatus();
    }
  });
  async function runScenario(compare = false) {
    if (!state.connected) throw new Error('Native scenarios require the project service.');
    const ticks = Number($('test-ticks').value),
      seed = Number($('test-seed').value);
    if (
      !Number.isInteger(ticks) ||
      ticks < 1 ||
      ticks > 10000 ||
      !Number.isInteger(seed) ||
      seed < 0 ||
      seed > 4294967295
    )
      throw new Error('HTTP scenarios support 1–10,000 ticks and a 32-bit seed.');
    const path = state.path,
      revision = state.revision,
      scene = structuredClone(state.scene),
      world = Object.values(scene.entities).some((entity) => entity.components['engine.world@1']);
    $('test-summary').textContent = world ? 'Running saved world…' : 'Running saved scene…';
    // Resolve once before native execution. Comparing its revision afterward
    // rejects edits to any destination, not just changes to the open root file.
    const graph = world ? await api('/api/world', { path, op: 'bundle' }) : null;
    const assertions = [
      { path: world ? '/session_tick' : '/tick', op: 'eq', value: ticks },
      { path: world ? '/active/fault' : '/fault', op: 'eq', value: null },
    ];
    const result = await api('/api/scenario', {
      path,
      ticks,
      seed,
      assertions,
      ...(world ? { mode: 'session' } : {}),
    });
    if (
      result.document_revision !== revision ||
      state.path !== path ||
      state.revision !== revision ||
      (world &&
        (graph.document_revision !== revision ||
          graph.world_revision !== result.world_revision ||
          graph.world_id !== result.world_id))
    )
      throw new Error(
        'The saved scene or world changed. Refresh the project before comparing runs.',
      );
    let match = null;
    if (compare) {
      const runtimeSource = structuredClone(graph?.bundle || scene);
      await hydrateRigClips(runtimeSource, runtimeAssetUrl);
      const run = new WasmSimulation(JSON.stringify(runtimeSource), seed);
      try {
        if (world) {
          const initial = sessionStatus(run);
          if (
            initial.world_revision !== graph.world_revision ||
            initial.world_id !== graph.world_id
          )
            throw new Error('The resolved world differs from the Wasm runtime identity.');
          // Scenario comparison has no device admission stage. Match native
          // session execution by activating each candidate between logical ticks.
          for (let tick = 0; tick < ticks; tick++) {
            run.action_step(1, '{"actions":{}}');
            const status = sessionStatus(run);
            if (status.phase === 'prepared') run.activate_prepared(run.take_prepared(status.epoch));
            else if (status.phase !== 'active')
              throw new Error(status.failure?.message || 'World scenario did not remain active.');
          }
        } else {
          for (let remaining = ticks; remaining > 0; remaining -= Math.min(remaining, 3600))
            run.action_step(Math.min(remaining, 3600), '{"actions":{}}');
        }
        match = JSON.parse(run.state_json()).state_hash === result.state_hash;
      } finally {
        run.free();
      }
    }
    const passed = result.passed && match !== false;
    $('test-summary').textContent = !passed
      ? 'FAILED · inspect assertion evidence'
      : match === true
        ? 'PASSED · assertions and native/Wasm state match'
        : 'PASSED · all assertions';
    $('test-report').textContent = pretty({
      ...result,
      snapshot: undefined,
      native_wasm_match: match,
    });
    record(
      passed ? 'scenario' : 'error',
      `${ticks} ticks · ${String(result.state_hash).slice(0, 16)}${match === true ? ' · native/Wasm match' : ''}`,
    );
    return result;
  }
  $('test-button').addEventListener('click', () => runScenario().catch(fail));
  $('compare-button').addEventListener('click', () => runScenario(true).catch(fail));

  // Save slots and prefab operations reuse the validated runtime/project contracts.
  async function saveGame(slot = 'quick') {
    gameHost.clearInput();
    if (!state.playing) throw new Error('Start the game before saving.');
    const json = profiler.span('save.serialize', () => state.game.save_game(slot));
    const result = await profiler.spanAsync('save.storage', () => state.saves.write(slot, json));
    record('save', `${slot} · tick ${result.tick}`);
    notify(`Saved ${slot} at tick ${result.tick}`);
    return result;
  }
  async function loadGame(slot = 'quick') {
    if (!state.playing) throw new Error('Start the game before loading a save.');
    return loadGameJson(await profiler.spanAsync('load.storage', () => state.saves.read(slot)));
  }
  async function loadGameJson(json, checkpoint = false, preparationHash = null) {
    if (!state.playing) throw new Error('Start the game before loading a save.');
    if (state.runtimeLoading || state.runtimeStepping)
      throw new Error('Another runtime operation is in progress.');
    const owner = state.game;
    invalidateRuntimeWork();
    const token = runtimeGeneration.begin(owner);
    const wasRunning = state.running;
    let candidate;
    state.runtimeLoading = true;
    state.running = false;
    gameHost.enabled = false;
    try {
      if (checkpoint) {
        candidate = profiler.span(
          'load.candidate_construct',
          () => new WasmSimulation(owner.scene_json(), 1),
        );
        profiler.span('load.restore', () => candidate.restore_checkpoint(json));
      } else if (preparationHash !== null) {
        candidate = profiler.span('load.progress_candidate', () =>
          owner.progress_candidate(json, preparationHash),
        );
      } else {
        candidate = profiler.span('load.saved_candidate', () => owner.saved_candidate(json));
      }
      candidate.set_profiling?.(profiler.enabled);
      retainRenderAssets(state.renderer, [state.editor, owner, candidate]);
      await profiler.spanAsync('load.assets', () =>
        loadRenderAssets(state.renderer, candidate, runtimeAssetUrl, {
          ...token,
          onImport: importedAsset,
        }),
      );
      if (!token.isCurrent() || state.game !== owner)
        throw new DOMException('Superseded save load', 'AbortError');
      const accepted = candidate;
      candidate = null;
      installGame(accepted, false);
      record('load', `Restored tick ${state.snapshot.tick}`);
      notify('Game restored and paused. Resume to continue.');
      return JSON.parse(state.game.state_json());
    } catch (error) {
      candidate?.free();
      if (token.isCurrent() && state.game === owner && !error.runtimeCommitted) {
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

  async function renderSaves() {
    const container = $('save-list');
    container.replaceChildren();
    for (const save of await state.saves.list()) {
      const row = node('div', 'save-row'),
        load = node('button', '', 'Load'),
        remove = node('button', '', 'Delete');
      row.append(
        node(
          'span',
          '',
          `${save.slot} · tick ${save.tick} · ${new Date(save.updated_at).toLocaleString()}`,
        ),
        load,
        remove,
      );
      load.addEventListener('click', () =>
        loadGame(save.slot)
          .then(() => $('save-game-dialog').close())
          .catch(fail),
      );
      remove.addEventListener('click', () =>
        state.saves.remove(save.slot).then(renderSaves).catch(fail),
      );
      container.append(row);
    }
    if (!container.children.length)
      container.append(
        node('p', 'muted', 'No saves for this game yet. Saves are stored in this browser.'),
      );
  }
  async function showSaves() {
    if (!state.playing) throw new Error('Start the game first.');
    await renderSaves();
    progressPanel.update();
    $('save-game-dialog').showModal();
  }
  $('save-game-button').addEventListener('click', () => showSaves().catch(fail));
  $('load-game-button').addEventListener('click', () => showSaves().catch(fail));
  $('save-game-form').addEventListener('submit', (event) => {
    event.preventDefault();
    saveGame($('save-slot').value).then(renderSaves).catch(fail);
  });
  $('download-save').addEventListener('click', () => {
    try {
      download('game.save.json', state.game.save_game('download'), 'application/json');
    } catch (error) {
      fail(error);
    }
  });
  $('import-save').addEventListener('click', () => $('save-file').click());
  $('save-file').addEventListener('change', async () => {
    try {
      const file = $('save-file').files[0];
      if (!file) return;
      if (file.size > 8 * 1024 * 1024) throw new Error('Save exceeds 8 MiB');
      await loadGameJson(await file.text());
      $('save-game-dialog').close();
    } catch (error) {
      fail(error);
    } finally {
      $('save-file').value = '';
    }
  });
  async function toggleGameSound() {
    gameHost.audioEnabled = !gameHost.audioEnabled;
    try {
      if (gameHost.audioEnabled) await gameHost.unlockAudio();
      else gameHost.stopVoices();
    } catch (error) {
      gameHost.audioEnabled = false;
      gameHost.stopVoices();
      fail(error);
    } finally {
      $('sound-button').textContent = gameHost.audioEnabled ? 'Mute sound' : 'Enable sound';
      $('sound-button').setAttribute('aria-pressed', String(gameHost.audioEnabled));
    }
  }
  $('sound-button').addEventListener('click', toggleGameSound);
  async function refreshPrefabs() {
    if (!state.connected) return;
    const result = await api('/api/prefabs');
    state.prefabs = result.prefabs || result;
    const list = $('prefab-list');
    list.replaceChildren();
    for (const prefab of state.prefabs) {
      if (prefab.error) {
        record('prefab', `${prefab.path}: ${JSON.stringify(prefab.error)}`);
        continue;
      }
      const button = node('button', 'asset-card prefab-card');
      button.append(
        node('span', 'asset-icon', '◇'),
        node('span', 'asset-name', prefab.label || prefab.path),
        node('small', '', prefab.path),
      );
      button.title = 'Place a linked prefab instance';
      button.disabled = state.playing;
      button.addEventListener('click', () => instantiatePrefab(prefab).catch(fail));
      list.append(button);
    }
    if (!state.prefabs.length)
      list.append(
        node(
          'p',
          'empty-note',
          'Select an entity and create a prefab. Instances can follow later source changes through a guarded update.',
        ),
      );
  }
  async function prefabOperation(operation, payload, label, sceneEdit) {
    ensureEditable();
    busy(true, label + '…');
    try {
      const before = clone(state.scene);
      rememberPending({
        kind: sceneEdit ? 'edit' : 'source',
        endpoint: `/api/prefabs/${operation}`,
        payload: { ...payload, request_id: crypto.randomUUID() },
        before,
        label,
      });
      await reconcilePending();
      await refreshPrefabs();
      return state.scene;
    } finally {
      busy(false);
      savedStatus();
    }
  }
  async function instantiatePrefab(prefab) {
    const id = crypto.randomUUID();
    await prefabOperation(
      'instantiate',
      {
        scene: state.path,
        expected_revision: state.revision,
        source: prefab.path,
        instance: {
          id,
          template_id: prefab.id || prefab.template_id,
          parent: null,
          transform: transform([0, 0, 0]),
          source: prefab.path,
          overrides: [],
        },
      },
      'Instantiate prefab',
      true,
    );
    select(id);
  }
  $('capture-prefab').addEventListener('click', () => {
    try {
      ensureEditable();
      if (!state.connected || !state.selected)
        throw new Error('Select an entity in a connected project first.');
      $('prefab-label').value = state.scene.entities[state.selected].label;
      $('prefab-dialog').showModal();
    } catch (error) {
      fail(error);
    }
  });
  $('prefab-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    try {
      await prefabOperation(
        'capture',
        {
          path: $('prefab-path').value,
          expected_revision: null,
          expected_scene_revision: state.revision,
          scene: state.path,
          entity_ids: [state.selected],
          template_id: crypto.randomUUID(),
          label: $('prefab-label').value,
        },
        'Create prefab',
        false,
      );
      $('prefab-dialog').close();
    } catch (error) {
      fail(error);
    }
  });
  $('rebase-prefab').addEventListener('click', async () => {
    try {
      let id = state.selected;
      while (id && !state.scene.entities[id]?.components['engine.prefab_instance@1'])
        id = state.scene.entities[id]?.parent;
      const link = state.scene.entities[id]?.components['engine.prefab_instance@1'];
      if (!link?.source) throw new Error('Select a linked prefab instance or one of its children.');
      await prefabOperation(
        'rebase',
        {
          scene: state.path,
          expected_revision: state.revision,
          instance_id: id,
          source: link.source,
        },
        'Update prefab instance',
        true,
      );
    } catch (error) {
      fail(error);
    }
  });
  $('refresh-prefabs').addEventListener('click', () => refreshPrefabs().catch(fail));
  // Build publication is atomic; reload only when pending edits are safe.
  function reloadReadyBuild() {
    if (state.pending || state.busy)
      throw new Error('Finish the current project transaction before loading the rebuilt game.');
    if (state.sourceDirty)
      throw new Error('Save or discard changes in Scene JSON before reloading the game.');
    const url = new URL(location.href);
    url.searchParams.set('scene', state.path);
    if (state.build?.build_id) url.searchParams.set('build', state.build.build_id);
    location.replace(url);
  }
  $('reload-build').addEventListener('click', () => {
    try {
      reloadReadyBuild();
    } catch (error) {
      fail(error);
    }
  });
  $('scene-source').addEventListener('input', () => {
    state.sourceDirty = true;
  });
  function buildNeedsReload(status) {
    if (status.status !== 'ready') return false;
    if (loadedBuildId) return status.build_id !== loadedBuildId;
    // Unpackaged SDK previews have no publication stamp. Only a changed compiled
    // simulation can establish their staleness; never adopt a polled bundle ID.
    const current = state.applicationIdentity;
    const selected = status.identities?.simulation ?? status.source_hash;
    return Boolean(current && selected && selected !== current);
  }
  function sceneRefreshAllowed() {
    return (
      !state.pending &&
      !state.busy &&
      !state.sourceDirty &&
      !state.runtimeLoading &&
      !state.rendererRecovering &&
      !editing({ target: document.activeElement })
    );
  }
  async function reconcileExternalScene() {
    const { path, revision, editor } = state;
    const isCurrent = () =>
      state.path === path &&
      state.revision === revision &&
      state.editor === editor &&
      sceneRefreshAllowed();
    const loaded = await api(scenePath(path));
    if (!isCurrent()) return false;
    if (loaded.document_revision !== revision) {
      if (state.playing) {
        // Remember the observed revision without replacing a live game. On Stop,
        // read the file again: a later edit or undo may already have superseded it.
        state.externalScene = { path, revision: loaded.document_revision };
        return true;
      }
      const accepted = await activateScene(
        loaded.scene,
        loaded.document_revision,
        false,
        () => !state.playing && isCurrent(),
      );
      if (!accepted) return false;
      state.catalog = loaded.validation_catalog;
      record('scene reloaded', 'Loaded external source changes');
    }
    state.externalScene = null;
    return true;
  }
  async function pollBuild() {
    if (!state.connected || !state.project?.manifest) return;
    try {
      const status = await api('/api/reload');
      state.build = status;
      const el = $('build-status');
      el.dataset.status = status.status;
      el.textContent =
        status.status === 'failed'
          ? 'Build failed · the last successful game is still running'
          : status.status === 'ready'
            ? `Build ready · ${status.build_id.slice(0, 12)}`
            : status.status === 'stale'
              ? 'Source changed · waiting for a successful build'
              : `Build ${status.status}`;
      $('build-diagnostics').textContent =
        (status.diagnostics || [])
          .filter((d) => d.level === 'error' || d.level === 'warning')
          .map((d) => d.rendered || `${d.level}: ${d.message}`)
          .join('\n') || (status.error ? pretty(status.error) : '');
      const buildChanged = buildNeedsReload(status);
      if (buildChanged && sceneRefreshAllowed()) {
        $('reload-build').hidden = false;
        reloadReadyBuild();
        return;
      }
      if (
        state.externalScene &&
        (state.externalScene.path !== state.path || state.externalScene.revision === state.revision)
      )
        state.externalScene = null;
      if (!state.reload) state.reload = status.content_revision;
      const contentChanged = status.content_revision !== state.reload;
      if (
        status.status === 'ready' &&
        sceneRefreshAllowed() &&
        (contentChanged || (state.externalScene && !state.playing))
      ) {
        if ((await reconcileExternalScene()) && contentChanged) {
          await refreshProject();
          await refreshPrefabs();
          state.reload = status.content_revision;
        }
      }
      $('reload-build').hidden = !buildChanged && !state.externalScene;
      if (status.status === 'ready' && !buildChanged && state.externalScene) {
        el.textContent = state.playing
          ? 'Scene changed · stop to load the saved scene'
          : 'Scene changed · waiting for local edits to finish';
      }
    } catch (error) {
      record('build service', error.message);
    } finally {
      setTimeout(pollBuild, 2000);
    }
  }

  return {
    exportTargets,
    selectedExportTarget,
    updateExportTarget,
    exportRequest,
    runScenario,
    saveGame,
    loadGame,
    loadGameJson,
    renderSaves,
    showSaves,
    toggleGameSound,
    refreshPrefabs,
    prefabOperation,
    instantiatePrefab,
    reloadReadyBuild,
    buildNeedsReload,
    sceneRefreshAllowed,
    reconcileExternalScene,
    pollBuild,
  };
}
