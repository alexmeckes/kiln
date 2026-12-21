// Project discovery, content-addressed asset loading, scene activation, and guarded transactions.
import { $, clone, pretty, node } from './state.js';
import { prepareMeasuredUiFonts } from '../game-host-ui.js';
import { SaveSlots } from '../game-host.js';
import { WasmSimulation } from '../pkg/engine_web.js';
import { loadAssetBytes, loadRenderAssets, retainRenderAssets } from '../player-runtime.js';
import { matchesEffectObservation } from '../effects-panel.js';
import { matchesContentObservation } from '../content2d-preview.js';

export function createTransactions(deps) {
  const {
    state,
    runtimeGeneration,
    worldPreloader,
    profiler,
    gameHost,
    effectsPanel,
    perfAudit,
    entitySearch,
    scriptPanel,
    spritesPanel,
    tilesPanel,
    audioPanel,
    uiBoundsOverlay,
    playtest,
    playMode,
  } = deps;
  const api = (...a) => deps.api(...a);
  const busy = (...a) => deps.busy(...a);
  const savedStatus = (...a) => deps.savedStatus(...a);
  const ensureEditable = (...a) => deps.ensureEditable(...a);
  const scenePath = (...a) => deps.scenePath(...a);
  const record = (...a) => deps.record(...a);
  const notify = (...a) => deps.notify(...a);
  const fail = (...a) => deps.fail(...a);
  const renderAssets = (...a) => deps.renderAssets(...a);
  const renderTree = (...a) => deps.renderTree(...a);
  const renderInspector = (...a) => deps.renderInspector(...a);
  const updateExportTarget = (...a) => deps.updateExportTarget(...a);
  const invalidateRuntimeWork = (...a) => deps.invalidateRuntimeWork(...a);
  const pruneStudioAssets = (...a) => deps.pruneStudioAssets(...a);
  const importedAsset = (...a) => deps.importedAsset(...a);
  const runtimeAssetUrl = (...a) => deps.runtimeAssetUrl(...a);
  const syncState = (...a) => deps.syncState(...a);
  const frameAll = (...a) => deps.frameAll(...a);
  const updateTransport = (...a) => deps.updateTransport(...a);
  const refreshPrefabs = (...a) => deps.refreshPrefabs(...a);
  const stopGame = (...a) => deps.stopGame(...a);
  const drawSubmitted = (...a) => deps.drawSubmitted(...a);

  // Project discovery and content-addressed asset loading.
  async function refreshProject(observedProject = null) {
    if (!state.connected) return;
    const generation = ++state.projectRefreshGeneration;
    const previousAssets = new Map(state.assets);
    const project = observedProject ?? (await api('/api/project'));
    if (generation !== state.projectRefreshGeneration) return;
    state.project = project;
    $('project-name').textContent = project.name || 'Local project';
    renderScenes();
    try {
      const result = project.assets ?? (await api('/api/assets'));
      if (generation !== state.projectRefreshGeneration) return;
      const listed = Array.isArray(result) ? result : result.assets;
      if (!Array.isArray(listed)) throw new Error('Invalid project asset listing');
      for (const asset of listed) {
        const id = asset.asset_id || asset.id;
        // Content IDs preserve renderer import data, including GLB skin metadata.
        state.assets.set(id, { ...state.assets.get(id), ...asset });
        previousAssets.delete(id);
      }
      for (const [id, previous] of previousAssets) {
        // An import may have completed while the project request was in flight.
        if (state.assets.get(id) !== previous) continue;
        state.assets.delete(id);
        state.loadedAssets.delete(id);
      }
      renderAssets();
    } catch (error) {
      record('assets', error.message);
    }
  }
  function renderScenes() {
    const fragment = document.createDocumentFragment();
    const scenes = state.project?.scenes || [
      { path: state.path || 'scene.json', label: state.scene?.label || 'Scene' },
    ];
    for (const scene of scenes) {
      const button = node('button', `scene-row ${scene.path === state.path ? 'active' : ''}`);
      button.append(node('i', '', '◇'), node('span', '', scene.path));
      button.title = scene.label || scene.path;
      button.addEventListener('click', () => loadProjectScene(scene.path).catch(fail));
      fragment.append(button);
    }
    $('scene-list').replaceChildren(fragment);
  }
  async function loadAssets(scene, options = {}) {
    const ids = new Map();
    for (const entity of Object.values(scene.entities)) {
      for (const name of ['engine.instance_set@1', 'engine.instance_burst@1']) {
        const population = entity.components[name];
        if (population?.mesh) ids.set(population.mesh, 'mesh');
        if (population?.table) ids.set(population.table, 'instance_table');
      }
      if (entity.components['engine.surface@1']?.program)
        ids.set(entity.components['engine.surface@1'].program, 'material_program');
      if (entity.components['engine.mesh@1']?.asset)
        ids.set(entity.components['engine.mesh@1'].asset, 'mesh');
      for (const name of ['engine.sprite@1', 'engine.tilemap@1'])
        if (entity.components[name]?.texture) ids.set(entity.components[name].texture, 'texture');
      if (entity.components['engine.particle_emitter@1']?.texture?.asset)
        ids.set(entity.components['engine.particle_emitter@1'].texture.asset, 'texture');
      const material = entity.components['engine.material@1'];
      for (const field of [
        'color_texture',
        'normal_texture',
        'metallic_roughness_texture',
        'emissive_texture',
        'occlusion_texture',
      ]) {
        if (material?.[field]) ids.set(material[field], 'texture');
      }
    }
    for (const [id, kind] of ids) {
      if (state.loadedAssets.has(id)) {
        for (const texture of state.assets.get(id)?.metadata?.texture_ids || [])
          ids.set(texture, 'texture');
        continue;
      }
      const url = state.connected ? `/assets/${id}` : `./assets/${id}`;
      const bytes = new Uint8Array(await loadAssetBytes(id, url, options.signal));
      if (options.isCurrent && !options.isCurrent())
        throw new DOMException('Superseded asset load', 'AbortError');
      const method = {
        mesh: 'import_glb',
        texture: 'import_texture',
        material_program: 'import_material_program',
        instance_table: 'import_instance_table',
      }[kind];
      const metadata = JSON.parse(await state.renderer[method](id, bytes));
      if (options.isCurrent && !options.isCurrent())
        throw new DOMException('Superseded asset load', 'AbortError');
      for (const texture of metadata.texture_ids || []) ids.set(texture, 'texture');
      state.loadedAssets.add(id);
      state.assets.set(id, {
        ...state.assets.get(id),
        asset_id: id,
        kind,
        metadata,
        bytes: bytes.byteLength,
      });
      for (const warning of metadata.warnings || []) record('asset warning', warning);
    }
    renderAssets();
  }
  async function activateScene(scene, revision = '', preserveHistory = false, canPublish = null) {
    audioPanel.invalidate();
    const token = runtimeGeneration.begin(state.editor);
    const candidate = WasmSimulation.editor(JSON.stringify(scene), 1);
    try {
      await loadAssets(scene, token);
      await loadRenderAssets(state.renderer, candidate, runtimeAssetUrl, token);
      await state.renderer.prepare_scene_render_pipeline?.(candidate);
      if (!token.isCurrent()) throw new DOMException('Superseded scene load', 'AbortError');
      // A draft or guarded edit can begin while the external scene's assets load.
      if (canPublish && !canPublish())
        throw new DOMException('External scene observation superseded', 'AbortError');
      profiler.span('editor.first_draw_submission', () => drawSubmitted(candidate));
    } catch (error) {
      candidate.free();
      // A newer candidate owns admission after superseding this token. Its
      // programs may still be compiling and must not be pruned by old cleanup.
      if (token.isCurrent()) pruneStudioAssets();
      if (canPublish && error.name === 'AbortError') return false;
      throw error;
    }
    stopGame(false, [candidate]);
    state.editor?.free();
    state.editor = candidate;
    pruneStudioAssets();
    state.scene = clone(scene);
    state.revision = revision;
    const catalog = JSON.parse(candidate.catalog_json());
    state.actions = catalog.actions || {};
    state.applicationIdentity = catalog.application_identity ?? null;
    state.saves = new SaveSlots(state.project?.project_id || location.pathname, scene.id);
    gameHost.configure(scene);
    state.assetError = false;
    state.checkpoint = null;
    $('restore-button').disabled = true;
    if (!preserveHistory) {
      state.undo = [];
      state.redo = [];
    }
    state.selected = state.scene.entities[state.selected]
      ? state.selected
      : Object.keys(state.scene.entities).find(
          (id) => state.scene.entities[id].components['game.player@1'],
        ) ||
        Object.keys(state.scene.entities)[0] ||
        '';
    state.snapshot = JSON.parse(candidate.snapshot_json());
    $('scene-title').textContent = scene.label;
    $('scene-source').value = pretty(scene);
    state.sourceDirty = false;
    state.renderer.select(state.selected);
    renderTree();
    renderInspector();
    renderScenes();
    scriptPanel.syncFromScene();
    effectsPanel.syncPostFxFromScene(state.scene, state.selected);
    syncState();
    savedStatus();
    return true;
  }

  async function applySpriteShaderPreset({ preset, json, parameters, entityId }) {
    ensureEditable();
    const targetId = entityId || state.selected;
    if (!targetId || !state.scene?.entities?.[targetId]) {
      throw new Error('Select a sprite entity before applying a shader preset.');
    }
    const observed = {
      path: state.path,
      revision: state.revision,
      catalog: state.catalog,
      scene: state.scene,
      projectId: state.project?.project_id,
      entityId: targetId,
    };
    const bytes = new TextEncoder().encode(json);
    const hash = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), (v) =>
      v.toString(16).padStart(2, '0'),
    ).join('');
    busy(true, `Importing ${preset.label} shader…`);
    let assetId = hash;
    try {
      if (state.renderer?.import_material_program) {
        await state.renderer.import_material_program(hash, bytes);
      }
      if (state.connected) {
        const response = await fetch('/api/assets/import', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: bytes,
        });
        const result = await response.json();
        if (!response.ok || !result.ok) {
          throw new Error(result.error?.message || 'Sprite shader asset import failed');
        }
        assetId = result.result?.asset_id || hash;
        state.assets.set(assetId, {
          asset_id: assetId,
          name: `${preset.id}.material`,
          kind: 'material_program',
          bytes: bytes.length,
          ...result.result,
        });
      } else {
        state.assets.set(assetId, {
          asset_id: assetId,
          name: `${preset.id}.material`,
          kind: 'material_program',
          bytes: bytes.length,
        });
      }
      state.loadedAssets.add(assetId);
      renderAssets();
    } finally {
      busy(false);
    }
    if (
      state.path !== observed.path ||
      state.revision !== observed.revision ||
      state.catalog !== observed.catalog ||
      state.scene !== observed.scene ||
      state.project?.project_id !== observed.projectId
    ) {
      throw new Error('The scene changed while importing the sprite shader. Retry applying.');
    }
    if (state.connected) {
      let prepared;
      busy(true, 'Preparing sprite shader…');
      try {
        prepared = await api('/api/material', {
          action: 'prepare',
          scene: observed.path,
          entity_id: observed.entityId,
          source: { kind: 'asset', asset_id: assetId },
          parameters,
          document_revision: observed.revision,
          validation_catalog: observed.catalog,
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
        throw new Error('The scene changed during shader preparation. Retry applying.');
      }
      await commit(prepared.operations, `Apply ${preset.label} sprite shader`);
      return;
    }
    const existing = state.scene.entities[targetId].components['engine.surface@1'];
    const operations = [];
    if (existing !== undefined) {
      operations.push({
        op: 'component.remove',
        entity_id: targetId,
        component: 'engine.surface@1',
        expected: clone(existing),
      });
    }
    operations.push({
      op: 'component.add',
      entity_id: targetId,
      component: 'engine.surface@1',
      value: { program: assetId, parameters },
    });
    await commit(operations, `Apply ${preset.label} sprite shader`);
  }

  async function loadProjectScene(path) {
    ensureEditable();
    busy(true, 'Opening scene…');
    try {
      const loaded = await api(scenePath(path));
      await activateScene(loaded.scene, loaded.document_revision);
      state.path = path;
      state.catalog = loaded.validation_catalog;
      if (loaded.schedule_plan) state.schedulePlan = loaded.schedule_plan;
      renderScenes();
      record('scene opened', path);
      frameAll();
    } finally {
      busy(false);
      savedStatus();
    }
  }
  // Guarded document edits. Preserve uncertain requests until they reconcile.
  function applyLocally(scene, operations) {
    const candidate = clone(scene);
    for (const operation of operations) {
      const entity = candidate.entities[operation.entity_id];
      switch (operation.op) {
        case 'entity.create':
          if (entity) throw new Error('Entity already exists');
          candidate.entities[operation.entity_id] = clone(operation.entity);
          break;
        case 'entity.delete': {
          const removed = new Set([operation.entity_id]);
          let changed = true;
          while (changed) {
            changed = false;
            for (const [id, e] of Object.entries(candidate.entities))
              if (removed.has(e.parent) && !removed.has(id)) {
                removed.add(id);
                changed = true;
              }
          }
          if (removed.size > 1 && operation.children !== 'cascade')
            throw new Error('Entity has children');
          for (const id of removed) delete candidate.entities[id];
          break;
        }
        case 'entity.rename':
          entity.label = operation.value;
          break;
        case 'entity.reparent':
          entity.parent = operation.value;
          break;
        case 'component.add':
          entity.components[operation.component] = clone(operation.value);
          break;
        case 'component.remove':
          delete entity.components[operation.component];
          break;
        case 'component.set': {
          const parts = operation.pointer
            .split('/')
            .slice(1)
            .map((p) => p.replace(/~1/g, '/').replace(/~0/g, '~'));
          let target = entity.components[operation.component];
          for (const part of parts.slice(0, -1)) target = target[part];
          target[parts.at(-1)] = clone(operation.value);
          break;
        }
        case 'scene.replace':
          return clone(operation.value);
        default:
          throw new Error(`Unsupported local operation ${operation.op}`);
      }
    }
    return candidate;
  }
  const pendingKey = () =>
    state.project?.project_id ? `engine.pending:${state.project.project_id}` : null;
  function rememberPending(pending) {
    if (pending) pending.project_id = state.project?.project_id;
    state.pending = pending;
    try {
      const key = pendingKey();
      if (key) {
        if (pending) sessionStorage.setItem(key, JSON.stringify(pending));
        else sessionStorage.removeItem(key);
      }
    } catch {
      record(
        'storage',
        'Pending transaction is retained in this tab; browser session storage is unavailable.',
      );
    }
  }
  async function reconcilePending() {
    const pending = state.pending;
    if (!pending) return;
    if (pending.project_id !== state.project?.project_id)
      throw new Error('Pending transaction belongs to another project.');
    if (!pending.receipt) {
      try {
        pending.receipt = await api(pending.endpoint, pending.payload);
        rememberPending(pending);
      } catch (error) {
        // Rejected validation has a known outcome. I/O failures may follow a durable commit.
        const rejected = [
          'revision_conflict',
          'value_conflict',
          'undo_conflict',
          'validation_failed',
          'document_identity_conflict',
          'document_scope',
          'entity_exists',
          'entity_not_found',
          'entity_has_children',
          'component_exists',
          'component_not_found',
          'field_not_found',
          'invalid_entity',
          'invalid_parent',
          'invalid_pointer',
          'invalid_request_id',
          'invalid_transaction_id',
          'invalid_scene',
          'operation_limit',
          'unsupported_request',
          'asset_not_found',
          'asset_hash_mismatch',
          'asset_kind_mismatch',
          'material_program_invalid',
          'material_parameters_invalid',
          'character_invalid',
          'character_import_failed',
          'invalid_asset_id',
          'path_outside_project',
          'prefab_conflict',
          'prefab_revision_conflict',
          'prefab_override_conflict',
          'prefab_not_found',
          'prefab_validation',
          'invalid_prefab',
          'invalid_prefab_path',
          'invalid_prefab_request',
          'prefab_selection',
          'missing_entity',
          'prefab_shear',
          'prefab_template',
          'prefab_id_collision',
        ];
        if (rejected.includes(error.code)) rememberPending(null);
        throw error;
      }
    }
    if (!pending.historyRecorded) {
      const receipt = pending.receipt;
      if (pending.kind === 'edit') {
        state.undo.push({
          transaction_id: receipt.transaction_id,
          before: pending.before,
          label: pending.label,
        });
        state.redo = [];
      } else if (pending.kind !== 'source') {
        const source = pending.kind === 'redo' ? state.redo : state.undo,
          target = pending.kind === 'redo' ? state.undo : state.redo;
        if (source.at(-1)?.transaction_id === pending.payload.transaction_id) source.pop();
        target.push({ transaction_id: receipt.transaction_id, label: pending.label });
      }
      pending.historyRecorded = true;
      rememberPending(pending);
    }
    const loaded = await api(scenePath(pending.payload.scene || pending.payload.path));
    await activateScene(loaded.scene, loaded.document_revision, true);
    state.path = pending.payload.scene || pending.payload.path;
    state.catalog = loaded.validation_catalog;
    if (loaded.schedule_plan) state.schedulePlan = loaded.schedule_plan;
    record(
      'transaction',
      `${pending.label} · ${pending.receipt.transaction_id || pending.receipt.request_id}`,
    );
    rememberPending(null);
  }
  async function commit(operations, label = 'Scene edited') {
    ensureEditable();
    busy(true, 'Validating & saving…');
    const before = clone(state.scene);
    try {
      const candidate = applyLocally(before, operations);
      const check = WasmSimulation.editor(JSON.stringify(candidate), 1);
      check.free();
      if (state.connected) {
        const request = {
          protocol_version: '1.0',
          request_id: crypto.randomUUID(),
          method: 'project.apply',
          params: {
            documents: { [before.id]: state.revision },
            validation_catalog: state.catalog,
            operations: operations.map((op) => ({ ...op, document_id: before.id })),
          },
        };
        rememberPending({
          kind: 'edit',
          endpoint: '/api/apply',
          payload: { path: state.path, request },
          before,
          label,
        });
        await reconcilePending();
      } else {
        state.undo.push({ before, after: candidate, label });
        await activateScene(candidate, '', true);
        state.dirty = true;
        state.redo = [];
        record('local edit', `${label} · download JSON to persist`);
      }
      $('scene-source').value = pretty(state.scene);
    } catch (error) {
      state.editor.load_scene(JSON.stringify(state.scene));
      renderInspector();
      if (state.pending)
        throw new Error(
          `${state.pending.receipt ? 'The edit was saved; the view could not reload.' : 'The transaction outcome is uncertain.'} Refresh retries the same request safely. ${error.message}`,
        );
      throw error;
    } finally {
      busy(false);
      savedStatus();
    }
  }
  async function undo(redo = false) {
    ensureEditable();
    const source = redo ? state.redo : state.undo;
    const target = redo ? state.undo : state.redo;
    const entry = source.at(-1);
    if (!entry) return;
    busy(true, redo ? 'Redoing…' : 'Undoing…');
    try {
      if (state.connected) {
        rememberPending({
          kind: redo ? 'redo' : 'undo',
          endpoint: '/api/undo',
          payload: {
            path: state.path,
            transaction_id: entry.transaction_id,
            request_id: crypto.randomUUID(),
          },
          label: entry.label,
        });
        await reconcilePending();
      } else {
        const scene = redo ? entry.after : entry.before;
        await activateScene(scene, '', true);
        source.pop();
        target.push(entry);
        state.dirty = true;
      }
      record(redo ? 'redo' : 'undo', entry.label);
    } finally {
      busy(false);
      savedStatus();
    }
  }

  return {
    refreshProject,
    renderScenes,
    loadAssets,
    activateScene,
    applySpriteShaderPreset,
    loadProjectScene,
    applyLocally,
    pendingKey,
    rememberPending,
    reconcilePending,
    commit,
    undo,
  };
}
