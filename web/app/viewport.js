// Viewport interaction, tile brush painting, keyboard shortcuts, and toolbar/dialog wiring.
import { $, TRANSFORM, SHAPE, clone, pretty, download } from './state.js';
import { getUiComponentEntry } from '../ui-overlay.js';
import {
  LEVEL_MAP,
  CHUNKED_LEVEL_MAP,
  worldToLevelMapCell,
  worldToChunkedMapCell,
  pickTileAtLevelMap,
  pickTileAtChunkedMap,
  buildTileStrokeBatch,
  applyChunkedStroke,
} from '../tiles-panel.js';

export function createViewport(deps) {
  const {
    state,
    canvas,
    keys,
    presentationClock,
    gameHost,
    tilesPanel,
    uiBoundsOverlay,
    playtest,
  } = deps;
  const live = (...a) => deps.live(...a);
  const api = (...a) => deps.api(...a);
  const busy = (...a) => deps.busy(...a);
  const savedStatus = (...a) => deps.savedStatus(...a);
  const ensureEditable = (...a) => deps.ensureEditable(...a);
  const record = (...a) => deps.record(...a);
  const notify = (...a) => deps.notify(...a);
  const fail = (...a) => deps.fail(...a);
  const commit = (...a) => deps.commit(...a);
  const undo = (...a) => deps.undo(...a);
  const select = (...a) => deps.select(...a);
  const renderTree = (...a) => deps.renderTree(...a);
  const renderScenes = (...a) => deps.renderScenes(...a);
  const renderInspector = (...a) => deps.renderInspector(...a);
  const activateScene = (...a) => deps.activateScene(...a);
  const loadProjectScene = (...a) => deps.loadProjectScene(...a);
  const refreshProject = (...a) => deps.refreshProject(...a);
  const reconcilePending = (...a) => deps.reconcilePending(...a);
  const componentDialog = (...a) => deps.componentDialog(...a);
  const createEntity = (...a) => deps.createEntity(...a);
  const importAsset = (...a) => deps.importAsset(...a);
  const deleteEntity = (...a) => deps.deleteEntity(...a);
  const startGame = (...a) => deps.startGame(...a);
  const stopGame = (...a) => deps.stopGame(...a);
  const setStudioPaused = (...a) => deps.setStudioPaused(...a);
  const studioRunning = (...a) => deps.studioRunning(...a);
  const studioControlAction = (...a) => deps.studioControlAction(...a);
  const stepStudioFrame = (...a) => deps.stepStudioFrame(...a);
  const updateTransport = (...a) => deps.updateTransport(...a);
  const syncState = (...a) => deps.syncState(...a);
  const frameSelection = (...a) => deps.frameSelection(...a);
  const frameAll = (...a) => deps.frameAll(...a);
  const parentLocalDelta = (...a) => deps.parentLocalDelta(...a);
  const resetClock = (...a) => deps.resetClock(...a);
  const setDash = (...a) => deps.setDash(...a);
  const toggleUiOverlay = (...a) => deps.toggleUiOverlay(...a);
  const commitUiNudge = (...a) => deps.commitUiNudge(...a);
  const fieldOperation = (...a) => deps.fieldOperation(...a);
  const addComponent = (...a) => deps.addComponent(...a);
  const loadGameJson = (...a) => deps.loadGameJson(...a);

  let dragging = null;

  const coords = (event) => {
    const r = canvas.getBoundingClientRect();
    return [(event.clientX - r.left) / r.width, (event.clientY - r.top) / r.height];
  };
  canvas.addEventListener('contextmenu', (e) => e.preventDefault());
  function selectedTileMapTarget() {
    const candidates = [state.selected, tilesPanel.brushState().mapId].filter(Boolean);
    for (const id of candidates) {
      const entity = state.scene?.entities?.[id];
      if (!entity?.components) continue;
      if (entity.components[LEVEL_MAP]) {
        return { id, kind: 'level', entity, component: entity.components[LEVEL_MAP] };
      }
      if (entity.components[CHUNKED_LEVEL_MAP]) {
        return { id, kind: 'chunked', entity, component: entity.components[CHUNKED_LEVEL_MAP] };
      }
    }
    return null;
  }
  function viewportTileCell(nx, ny, target) {
    if (!state.renderer?.screen_to_world_2d || !target) return null;
    const planeZ = target.entity.components?.[TRANSFORM]?.translation?.[2] ?? 0;
    let world;
    try {
      world = JSON.parse(state.renderer.screen_to_world_2d(nx, ny, planeZ));
    } catch {
      return null;
    }
    if (!Array.isArray(world) || world.length < 2) return null;
    if (target.kind === 'chunked') {
      return worldToChunkedMapCell(world, target.component)?.global ?? null;
    }
    return worldToLevelMapCell(world, target.entity.components?.[TRANSFORM], target.component);
  }
  async function commitViewportTileStroke(stroke) {
    if (!stroke || stroke.cells.size === 0) return;
    ensureEditable();
    const observed = {
      path: state.path,
      revision: state.revision,
      catalog: state.catalog,
      scene: state.scene,
      projectId: state.project?.project_id,
      entityId: stroke.targetId,
    };
    const entity = state.scene?.entities?.[stroke.targetId];
    if (!entity?.components) return;
    if (stroke.kind === 'chunked') {
      const source = entity.components[CHUNKED_LEVEL_MAP];
      if (!source) return;
      const applied = applyChunkedStroke(source, {
        mode: stroke.mode,
        tile: stroke.tile,
        globalCells: [...stroke.cells.values()],
        brushSize: stroke.brushSize,
      });
      if (applied.changedCells === 0) return;
      if (state.connected) {
        let prepared;
        busy(true, 'Preparing chunked tile stroke…');
        try {
          prepared = await api('/api/tiles', {
            action: 'chunk_prepare',
            scene: observed.path,
            map: observed.entityId,
            document_revision: observed.revision,
            validation_catalog: observed.catalog,
            candidate: applied.candidate,
          });
        } finally {
          busy(false);
        }
        if (
          state.path !== observed.path ||
          state.revision !== observed.revision ||
          state.catalog !== observed.catalog ||
          state.scene !== observed.scene ||
          state.project?.project_id !== observed.projectId ||
          prepared.document_revision !== observed.revision ||
          prepared.validation_catalog !== observed.catalog
        ) {
          throw new Error('The scene changed during tile stroke preparation. Try painting again.');
        }
        if (prepared.operations?.length) {
          await commit(prepared.operations, 'Paint chunked level map');
        }
        return;
      }
      const nextScene = clone(state.scene);
      nextScene.entities[stroke.targetId].components[CHUNKED_LEVEL_MAP] = applied.candidate;
      await commit([{ op: 'scene.replace', value: nextScene }], 'Paint chunked level map');
      return;
    }
    const source = entity.components[LEVEL_MAP];
    if (!source) return;
    const edits = buildTileStrokeBatch({
      mode: stroke.mode,
      tile: stroke.tile,
      cells: [...stroke.cells.values()],
      brushSize: stroke.brushSize,
      bounds: source.size,
    });
    if (!edits.length) return;
    if (state.connected) {
      let prepared;
      busy(true, 'Preparing tile stroke…');
      try {
        prepared = await api('/api/tiles', {
          action: 'prepare',
          scene: observed.path,
          map: observed.entityId,
          document_revision: observed.revision,
          validation_catalog: observed.catalog,
          edits,
        });
      } finally {
        busy(false);
      }
      if (
        state.path !== observed.path ||
        state.revision !== observed.revision ||
        state.catalog !== observed.catalog ||
        state.scene !== observed.scene ||
        state.project?.project_id !== observed.projectId ||
        prepared.document_revision !== observed.revision ||
        prepared.validation_catalog !== observed.catalog
      ) {
        throw new Error('The scene changed during tile stroke preparation. Try painting again.');
      }
      if (prepared.operations?.length) {
        await commit(prepared.operations, 'Paint level map');
      }
      return;
    }
    const nextScene = clone(state.scene);
    const nextMap = nextScene.entities[stroke.targetId].components[LEVEL_MAP];
    const [cols] = nextMap.size;
    for (const edit of edits) {
      nextMap.cells[edit.cell[1] * cols + edit.cell[0]] = edit.tile;
    }
    await commit([{ op: 'scene.replace', value: nextScene }], 'Paint level map');
  }
  canvas.addEventListener('pointerdown', (event) => {
    if (!state.renderer || !live()) return;
    canvas.focus();
    const [nx, ny] = coords(event);
    if (
      event.button === 0 &&
      uiBoundsOverlay.enabled &&
      !state.playing &&
      state.tool !== 'tile-brush' &&
      state.scene
    ) {
      const rect = canvas.getBoundingClientRect();
      const px = event.clientX - rect.left;
      const py = event.clientY - rect.top;
      uiBoundsOverlay.render(state.scene, state.selected);
      const hit = uiBoundsOverlay.hitTest(px, py);
      if (hit) {
        select(hit.entityId);
        dragging = {
          pointerId: event.pointerId,
          button: event.button,
          start: [nx, ny],
          last: [nx, ny],
          startPx: [px, py],
          axis: '',
          changed: false,
          uiDrag: { entityId: hit.entityId, dx: 0, dy: 0 },
        };
        canvas.setPointerCapture(event.pointerId);
        return;
      }
    }
    if (event.button === 0 && state.tool === 'tile-brush' && !state.playing) {
      const target = selectedTileMapTarget();
      if (!target) {
        notify(
          'Select an entity with engine.level_map@1 or engine.chunked_level_map@1 to paint tiles.',
        );
        return;
      }
      const cell = viewportTileCell(nx, ny, target);
      if (!cell) {
        notify('Switch projection to 2D and click inside the tilemap bounds to paint.');
        return;
      }
      const brush = tilesPanel.brushState();
      if (brush.mode === 'eyedropper') {
        const sampled =
          target.kind === 'chunked'
            ? pickTileAtChunkedMap(target.component, cell)
            : pickTileAtLevelMap(target.component, cell);
        tilesPanel.selectTileFromEyedropper(sampled);
        notify(sampled ? `Picked tile "${sampled}"` : 'Sampled empty tile (Erase)');
        return;
      }
      dragging = {
        pointerId: event.pointerId,
        button: event.button,
        start: [nx, ny],
        last: [nx, ny],
        axis: '',
        changed: true,
        tileStroke: {
          targetId: target.id,
          kind: target.kind,
          mode: brush.mode,
          tile: brush.tile,
          brushSize: brush.brushSize,
          cells: new Map([[cell.join(','), cell]]),
        },
      };
      canvas.setPointerCapture(event.pointerId);
      return;
    }
    let axis = '';
    if (event.button === 0 && state.tool === 'move' && state.selected && !state.playing)
      axis = state.renderer.gizmo_hit(live(), nx, ny);
    dragging = {
      pointerId: event.pointerId,
      button: event.button,
      start: [nx, ny],
      last: [nx, ny],
      axis,
      changed: false,
      before: state.selected
        ? clone(state.scene.entities[state.selected]?.components[TRANSFORM]?.translation)
        : null,
    };
    canvas.setPointerCapture(event.pointerId);
  });
  canvas.addEventListener('pointermove', (event) => {
    if (!dragging || event.pointerId !== dragging.pointerId || !state.renderer) return;
    const [nx, ny] = coords(event),
      dx = nx - dragging.last[0],
      dy = ny - dragging.last[1];
    if (dragging.uiDrag) {
      const rect = canvas.getBoundingClientRect();
      const px = event.clientX - rect.left;
      const py = event.clientY - rect.top;
      let dxPx = px - dragging.startPx[0];
      let dyPx = py - dragging.startPx[1];
      if (event.shiftKey) {
        dxPx = Math.round(dxPx / 4) * 4;
        dyPx = Math.round(dyPx / 4) * 4;
      }
      if (Math.hypot(dxPx, dyPx) >= 2) dragging.changed = true;
      dragging.uiDrag.dx = dxPx;
      dragging.uiDrag.dy = dyPx;
      uiBoundsOverlay.setDragPreview(dragging.uiDrag);
      if (state.scene) uiBoundsOverlay.render(state.scene, state.selected);
      dragging.last = [nx, ny];
      return;
    }
    if (dragging.tileStroke) {
      const target = selectedTileMapTarget();
      if (target && target.id === dragging.tileStroke.targetId) {
        const cell = viewportTileCell(nx, ny, target);
        if (cell) dragging.tileStroke.cells.set(cell.join(','), cell);
      }
      dragging.last = [nx, ny];
      return;
    }
    if (Math.abs(nx - dragging.start[0]) + Math.abs(ny - dragging.start[1]) > 0.004)
      dragging.changed = true;
    if (dragging.button === 2) {
      state.renderer.orbit(-dx * 5, -dy * 4);
    } else if (dragging.button === 1) {
      state.renderer.pan(dx, dy);
    } else if (dragging.axis && dragging.before) {
      try {
        state.editor.load_scene(JSON.stringify(state.scene));
        const delta = parentLocalDelta(
          state.selected,
          JSON.parse(
            state.renderer.axis_drag(state.editor, dragging.axis, ...dragging.start, nx, ny),
          ),
        );
        const candidate = clone(state.scene);
        const next = dragging.before.map((v, i) => v + delta[i]);
        if (event.shiftKey) for (let i = 0; i < 3; i++) next[i] = Math.round(next[i] * 2) / 2;
        candidate.entities[state.selected].components[TRANSFORM].translation = next;
        state.editor.load_scene(JSON.stringify(candidate));
        dragging.value = next;
      } catch (error) {
        fail(error);
        dragging.axis = '';
      }
    }
    dragging.last = [nx, ny];
  });
  canvas.addEventListener('pointerup', (event) => {
    if (!dragging) return;
    const finished = dragging;
    dragging = null;
    if (canvas.hasPointerCapture(event.pointerId)) canvas.releasePointerCapture(event.pointerId);
    if (finished.uiDrag) {
      uiBoundsOverlay.setDragPreview(null);
      if (finished.changed) {
        commitUiNudge(finished.uiDrag.entityId, finished.uiDrag.dx, finished.uiDrag.dy).catch(fail);
      } else if (uiBoundsOverlay.enabled && state.scene) {
        uiBoundsOverlay.render(state.scene, state.selected);
      }
      return;
    }
    if (finished.tileStroke) {
      commitViewportTileStroke(finished.tileStroke).catch(fail);
      return;
    }
    if (finished.axis && finished.changed && finished.value) {
      state.editor.load_scene(JSON.stringify(state.scene));
      commit([fieldOperation(TRANSFORM, 'translation', finished.value)], 'Move entity').catch(fail);
    } else if (finished.button === 0 && !finished.changed) {
      const [x, y] = coords(event);
      if (!state.playing) select(state.renderer.pick(live(), x, y));
    }
  });
  canvas.addEventListener('pointercancel', () => {
    dragging = null;
    uiBoundsOverlay.setDragPreview(null);
    state.editor?.load_scene(JSON.stringify(state.scene));
    if (uiBoundsOverlay.enabled && state.scene) uiBoundsOverlay.render(state.scene, state.selected);
  });
  canvas.addEventListener(
    'wheel',
    (event) => {
      event.preventDefault();
      if (!state.playing || !gameHost.mapsPresent) state.renderer?.zoom(event.deltaY * 0.001);
    },
    { passive: false },
  );
  const movement = {
    KeyW: 'up',
    ArrowUp: 'up',
    KeyS: 'down',
    ArrowDown: 'down',
    KeyA: 'left',
    ArrowLeft: 'left',
    KeyD: 'right',
    ArrowRight: 'right',
  };
  function editing(event) {
    return (
      ['INPUT', 'TEXTAREA', 'SELECT'].includes(event.target?.tagName) ||
      event.target?.isContentEditable
    );
  }
  window.addEventListener('keydown', (event) => {
    if (editing(event)) return;
    if ((event.metaKey || event.ctrlKey) && event.code === 'KeyZ') {
      event.preventDefault();
      undo(event.shiftKey).catch(fail);
      return;
    }
    if (state.playing) {
      if (!gameHost.mapsPresent && movement[event.code]) {
        event.preventDefault();
        keys.add(movement[event.code]);
      }
      if (!gameHost.mapsPresent && event.code === 'Space') {
        event.preventDefault();
        if (!event.repeat) setDash(true);
      }
    } else {
      if (event.code === 'KeyF') frameSelection();
      if (event.code === 'KeyW') setTool('move');
      if (event.code === 'KeyQ') setTool('select');
      if (event.code === 'KeyB') setTool('tile-brush');
      if (event.code === 'KeyU') toggleUiOverlay();
      if (
        uiBoundsOverlay.enabled &&
        state.selected &&
        getUiComponentEntry(state.scene?.entities?.[state.selected]) &&
        (event.code === 'ArrowLeft' ||
          event.code === 'ArrowRight' ||
          event.code === 'ArrowUp' ||
          event.code === 'ArrowDown')
      ) {
        event.preventDefault();
        const step = event.shiftKey ? 10 : 1;
        const dx = event.code === 'ArrowLeft' ? -step : event.code === 'ArrowRight' ? step : 0;
        const dy = event.code === 'ArrowUp' ? -step : event.code === 'ArrowDown' ? step : 0;
        commitUiNudge(state.selected, dx, dy).catch(fail);
        return;
      }
      if (event.code === 'Delete' || event.code === 'Backspace') {
        event.preventDefault();
        deleteEntity().catch(fail);
      }
    }
  });
  window.addEventListener('keyup', (event) => {
    if (movement[event.code]) keys.delete(movement[event.code]);
  });
  function suspend() {
    gameHost.stopVoices();
    keys.clear();
    setDash(false);
    state.running = false;
    resetClock('pause', true);
    updateTransport();
  }
  window.addEventListener('blur', suspend);
  document.addEventListener('visibilitychange', () => {
    presentationClock.sample(live(), 0, false);
    if (document.hidden) suspend();
    resetClock('visibility', true);
  });
  for (const button of document.querySelectorAll('[data-move]')) {
    button.addEventListener('pointerdown', (event) => {
      event.preventDefault();
      button.setPointerCapture(event.pointerId);
      keys.add(button.dataset.move);
    });
    for (const type of ['pointerup', 'pointercancel', 'lostpointercapture'])
      button.addEventListener(type, () => keys.delete(button.dataset.move));
  }
  $('touch-dash').addEventListener('pointerdown', () => {
    setDash(true);
  });
  function setTool(tool) {
    state.tool = tool;
    state.renderer?.set_gizmos(!state.playing && tool === 'move');
    $('select-tool').classList.toggle('active', tool === 'select');
    $('move-tool').classList.toggle('active', tool === 'move');
    $('tile-brush-tool')?.classList.toggle('active', tool === 'tile-brush');
    tilesPanel?.setViewportBrushActive?.(tool === 'tile-brush');
  }
  $('play-button').addEventListener('click', () => startGame().catch(fail));
  $('stop-button').addEventListener('click', () => stopGame());
  $('pause-button').addEventListener('click', () => {
    gameHost.unlockAudio().catch(fail);
    try {
      setStudioPaused(studioRunning());
    } catch (error) {
      fail(error);
    }
  });
  $('step-button').addEventListener('click', () => stepStudioFrame().catch(fail));
  $('select-tool').addEventListener('click', () => setTool('select'));
  $('move-tool').addEventListener('click', () => setTool('move'));
  $('tile-brush-tool')?.addEventListener('click', () =>
    setTool(state.tool === 'tile-brush' ? 'select' : 'tile-brush'),
  );
  $('ui-overlay-tool')?.addEventListener('click', () => toggleUiOverlay());
  $('frame-button').addEventListener('click', frameSelection);
  $('projection').addEventListener('change', () =>
    state.renderer.set_projection($('projection').value),
  );
  $('grid-button').addEventListener('click', () => {
    state.grid = !state.grid;
    state.renderer.set_grid(state.grid);
    $('grid-button').classList.toggle('active', state.grid);
  });
  $('entity-search').addEventListener('input', renderTree);
  $('undo-button').addEventListener('click', () => undo().catch(fail));
  $('redo-button').addEventListener('click', () => undo(true).catch(fail));
  $('delete-button').addEventListener('click', () => deleteEntity().catch(fail));
  $('duplicate-button').addEventListener('click', () => {
    if (!state.selected) return;
    const entity = clone(state.scene.entities[state.selected]);
    entity.label += ' copy';
    if (entity.components[TRANSFORM]) entity.components[TRANSFORM].translation[0] += 1;
    const id = crypto.randomUUID();
    commit([{ op: 'entity.create', entity_id: id, entity }], 'Duplicate entity')
      .then(() => select(id))
      .catch(fail);
  });
  $('entity-name').addEventListener('change', () =>
    commit(
      [
        {
          op: 'entity.rename',
          entity_id: state.selected,
          expected: state.scene.entities[state.selected].label,
          value: $('entity-name').value,
        },
      ],
      'Rename entity',
    ).catch(fail),
  );
  $('entity-parent').addEventListener('change', () =>
    commit(
      [
        {
          op: 'entity.reparent',
          entity_id: state.selected,
          expected: state.scene.entities[state.selected].parent,
          value: $('entity-parent').value || null,
        },
      ],
      'Reparent entity',
    ).catch(fail),
  );
  $('add-component-button').addEventListener('click', () => {
    addComponent($('component-type').value).catch(fail);
  });
  for (const button of document.querySelectorAll('[data-create]'))
    button.addEventListener('click', () => createEntity(button.dataset.create).catch(fail));
  $('import-asset').addEventListener('click', () => $('asset-file').click());
  $('asset-file').addEventListener('change', () => {
    importAsset($('asset-file').files[0]).catch(fail);
    $('asset-file').value = '';
  });
  $('checkpoint-button').addEventListener('click', () => {
    try {
      syncState();
      state.checkpoint = { json: live().checkpoint_json(), mode: state.playing };
      $('restore-button').disabled = false;
      record('checkpoint', `Captured tick ${state.snapshot.tick}`);
    } catch (error) {
      fail(error);
    }
  });
  $('restore-button').addEventListener('click', async () => {
    try {
      if (state.checkpoint.mode !== state.playing)
        throw new Error('Checkpoint belongs to a different editor/play world.');
      if (state.playing) await loadGameJson(state.checkpoint.json, true);
      else live().restore_checkpoint(state.checkpoint.json);
      state.running = false;
      syncState();
      updateTransport();
      record('restored', `Restored tick ${state.snapshot.tick}`);
    } catch (error) {
      fail(error);
    }
  });
  for (const button of document.querySelectorAll('[data-bottom]'))
    button.addEventListener('click', () => {
      for (const tab of document.querySelectorAll('[data-bottom]'))
        tab.classList.toggle('active', tab === button);
      for (const panel of document.querySelectorAll('.bottom-content'))
        panel.classList.toggle('active', panel.id === button.dataset.bottom + '-panel');
    });
  $('apply-source').addEventListener('click', () => {
    try {
      const value = JSON.parse($('scene-source').value);
      commit([{ op: 'scene.replace', value }], 'Replace scene source').catch(fail);
    } catch (error) {
      fail(error);
    }
  });
  $('download-scene').addEventListener('click', () =>
    download(state.path.split('/').at(-1) || 'scene.json', pretty(state.scene), 'application/json'),
  );
  $('import-scene-button').addEventListener('click', () => $('scene-file').click());
  $('scene-file').addEventListener('change', async () => {
    try {
      const file = $('scene-file').files[0];
      if (!file) return;
      if (file.size > 8 * 1024 * 1024) throw new Error('Scene exceeds 8 MiB');
      const value = JSON.parse(await file.text());
      value.id = state.scene.id;
      await commit([{ op: 'scene.replace', value }], 'Import scene');
    } catch (error) {
      fail(error);
    } finally {
      $('scene-file').value = '';
    }
  });
  $('refresh-project').addEventListener('click', async () => {
    try {
      if (state.pending) {
        if (state.busy) throw new Error('An operation is already in progress.');
        busy(true, 'Reconciling transaction…');
        try {
          await reconcilePending();
        } finally {
          busy(false);
          savedStatus();
        }
      } else {
        ensureEditable();
        await refreshProject();
        if (state.path) await loadProjectScene(state.path);
      }
      notify('Project refreshed');
    } catch (error) {
      fail(error);
    }
  });
  $('new-scene').addEventListener('click', () => {
    if (!state.connected)
      return notify('Start the local project service to create persistent scenes.', true);
    $('new-scene-dialog').showModal();
  });
  $('new-scene-form').addEventListener('submit', async (event) => {
    event.preventDefault();
    try {
      ensureEditable();
      const path = $('new-scene-path').value;
      await api('/api/scene/create', { path, template: $('new-scene-template').value });
      $('new-scene-dialog').close();
      await refreshProject();
      await loadProjectScene(path);
    } catch (error) {
      fail(error);
    }
  });
  $('agent-button').addEventListener('click', () => {
    $('agent-capabilities').textContent = pretty(
      state.project?.capabilities || {
        mode: 'static',
        persistent_editing: false,
        wasm_inspection: true,
      },
    );
    $('contract-dialog').showModal();
  });
  for (const button of document.querySelectorAll('[data-close]'))
    button.addEventListener('click', () => $(button.dataset.close).close());

  return {
    coords,
    selectedTileMapTarget,
    viewportTileCell,
    commitViewportTileStroke,
    editing,
    suspend,
    setTool,
  };
}
