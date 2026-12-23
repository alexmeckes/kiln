// Scene tree, schema-driven inspector, asset library, and entity authoring.
import {
  $,
  TRANSFORM,
  SHAPE,
  clone,
  pretty,
  human,
  componentName,
  symbol,
  node,
  linearToSrgb,
  srgbToLinear,
  quaternionToEuler,
  eulerToQuaternion,
  defaults,
  componentDefault,
} from './state.js';
import { WasmSimulation } from '../pkg/engine_web.js';
import { loadAssetBytes } from '../player-runtime.js';

export function createInspector(deps) {
  const {
    state,
    runtimeGeneration,
    effectsPanel,
    scriptPanel,
    spritesPanel,
    tilesPanel,
    audioPanel,
    uiBoundsOverlay,
    entitySearch,
  } = deps;
  const api = (...a) => deps.api(...a);
  const busy = (...a) => deps.busy(...a);
  const ensureEditable = (...a) => deps.ensureEditable(...a);
  const record = (...a) => deps.record(...a);
  const notify = (...a) => deps.notify(...a);
  const fail = (...a) => deps.fail(...a);
  const commit = (...a) => deps.commit(...a);
  const refreshProject = (...a) => deps.refreshProject(...a);
  const loadAssets = (...a) => deps.loadAssets(...a);
  const pruneStudioAssets = (...a) => deps.pruneStudioAssets(...a);
  const runtimeAssetUrl = (...a) => deps.runtimeAssetUrl(...a);
  const frameSelection = (...a) => deps.frameSelection(...a);

  function select(id) {
    state.selected = id || '';
    state.renderer?.select(state.selected);
    renderTree();
    renderInspector();
    scriptPanel.syncFromScene();
    effectsPanel.syncPostFxFromScene(state.scene, state.selected);
    if (uiBoundsOverlay.enabled && state.scene) uiBoundsOverlay.render(state.scene, state.selected);
  }
  function renderTree() {
    if (!state.scene) return;
    const query = $('entity-search').value.toLowerCase();
    const fragment = document.createDocumentFragment();
    const entries = Object.entries(state.scene.entities);
    const visit = (parent, depth, seen) => {
      for (const [id, entity] of entries) {
        if ((entity.parent || null) !== parent || seen.has(id)) continue;
        seen.add(id);
        if (!query || entity.label.toLowerCase().includes(query) || id.includes(query)) {
          const row = node('button', `tree-row ${state.selected === id ? 'selected' : ''}`);
          row.style.paddingLeft = `${10 + Math.min(depth, 12) * 12}px`;
          row.dataset.entityId = id;
          row.append(
            node('span', 'entity-symbol', symbol(entity)),
            node('span', 'entity-label', entity.label),
          );
          if (entity.components['engine.rigid_body@1'])
            row.append(node('span', 'entity-marker', 'RB'));
          else if (entity.components['game.player@1'])
            row.append(node('span', 'entity-marker', 'GAME'));
          row.title = id;
          row.addEventListener('click', () => select(id));
          row.addEventListener('dblclick', frameSelection);
          fragment.append(row);
        }
        visit(id, depth + 1, seen);
      }
    };
    visit(null, 0, new Set());
    $('entity-tree').replaceChildren(fragment);
    $('entity-count').textContent = entries.length;
  }
  function fieldOperation(component, key, value) {
    return {
      op: 'component.set',
      entity_id: state.selected,
      component,
      pointer: '/' + key.replace(/~/g, '~0').replace(/\//g, '~1'),
      expected: clone(state.scene.entities[state.selected].components[component][key]),
      value,
    };
  }

  function componentDialog(type, add = false) {
    $('component-json-title').textContent = type;
    $('component-json-data').value = pretty(
      add ? componentDefault(type) : state.scene.entities[state.selected].components[type],
    );
    $('component-json-schema').textContent = pretty(state.schema.components?.[type] || {});
    $('component-json-dialog').dataset.type = type;
    $('component-json-dialog').dataset.entity = state.selected;
    $('component-json-dialog').dataset.add = String(add);
    $('component-json-dialog').showModal();
  }

  async function addComponent(key) {
    if (!key) return;
    const entity = state.scene.entities[state.selected],
      pending = new Map();
    const add = (type) => {
      if (entity.components[type] || pending.has(type)) return;
      if (!defaults[type] && type === key) {
        componentDialog(type, true);
        return;
      }
      pending.set(type, componentDefault(type));
      for (const dependency of state.schema.components?.[type]?.requires || []) add(dependency);
    };
    add(key);
    if (!pending.has(key)) return;
    const requiredKind = state.schema.components?.[key]?.body_kind;
    const operations = [];
    if (requiredKind) {
      if (pending.has('engine.body@1')) pending.get('engine.body@1').kind = requiredKind;
      else if (entity.components['engine.body@1']?.kind !== requiredKind)
        operations.push(fieldOperation('engine.body@1', 'kind', requiredKind));
    }
    for (const [component, value] of pending)
      operations.push({ op: 'component.add', entity_id: state.selected, component, value });
    await commit(operations, `Add ${key} and required components`);
  }

  function renderInspector() {
    const entity = state.scene?.entities[state.selected];
    $('inspector-empty').hidden = Boolean(entity);
    $('inspector').hidden = !entity;
    $('inspector-mode').textContent = state.playing ? 'AUTHORED / READ ONLY' : 'AUTHORED';
    $('duplicate-button').disabled = !entity || state.playing;
    $('delete-button').disabled = !entity || state.playing;
    if (!entity) return;
    $('entity-name').value = entity.label;
    $('entity-name').disabled = state.playing;
    $('entity-id').textContent = state.selected;
    $('entity-icon').textContent = symbol(entity);
    const parent = $('entity-parent');
    parent.replaceChildren(new Option('Scene root', ''));
    for (const [id, candidate] of Object.entries(state.scene.entities))
      if (id !== state.selected) parent.add(new Option(candidate.label, id));
    parent.value = entity.parent || '';
    parent.disabled = state.playing;
    const fragment = document.createDocumentFragment();
    const components = Object.entries(entity.components).sort(([a], [b]) =>
      a === TRANSFORM ? -1 : b === TRANSFORM ? 1 : a.localeCompare(b),
    );
    for (const [key, value] of components) {
      const section = node('section', 'component');
      const header = node('div', 'component-header');
      header.append(
        node('span', '', key.startsWith('game.') ? '◈' : '◇'),
        node('span', '', componentName(key)),
        node('span', 'component-key', key),
      );
      const remove = node('button', '', '×');
      remove.title = 'Remove component';
      remove.disabled = state.playing;
      const editJson = node('button', '', '{}');
      editJson.title = 'Edit component JSON and optional fields';
      editJson.disabled = state.playing;
      editJson.addEventListener('click', () => componentDialog(key));
      header.append(editJson);
      remove.addEventListener('click', () =>
        commit(
          [
            {
              op: 'component.remove',
              entity_id: state.selected,
              component: key,
              expected: clone(value),
            },
          ],
          `Remove ${key}`,
        ).catch(fail),
      );
      header.append(remove);
      section.append(header);
      const body = node('div', 'component-body');
      for (const [property, original] of Object.entries(value)) {
        const row = node('div', 'property');
        row.append(node('label', '', human(property)));
        const descriptor = state.schema.components?.[key]?.fields?.[property] || {};
        const submit = (next) =>
          commit([fieldOperation(key, property, next)], `Set ${entity.label} · ${property}`).catch(
            fail,
          );
        if (
          Array.isArray(original) &&
          original.every((v) => typeof v === 'number') &&
          original.length >= 2 &&
          original.length <= 4
        ) {
          if (property === 'color' && original.length === 3) {
            const color = node('input');
            color.type = 'color';
            color.value =
              '#' +
              original
                .map((n) =>
                  Math.round(linearToSrgb(Math.max(0, Math.min(1, n))) * 255)
                    .toString(16)
                    .padStart(2, '0'),
                )
                .join('');
            color.disabled = state.playing;
            color.addEventListener('change', () =>
              submit(
                [1, 3, 5].map((i) => srgbToLinear(parseInt(color.value.slice(i, i + 2), 16) / 255)),
              ),
            );
            row.append(color);
          } else {
            const vector = node('div', 'vector');
            const values = property === 'rotation' ? quaternionToEuler(original) : original;
            const fields = [];
            values.forEach((v, i) => {
              const label = node('label');
              label.append(node('span', '', 'XYZW'[i]));
              const input = node('input');
              input.type = 'number';
              input.step = property === 'rotation' ? '1' : '0.1';
              input.value = Number(v.toFixed(4));
              input.disabled = state.playing;
              input.setAttribute('aria-label', `${property} ${'XYZW'[i]}`);
              fields.push(input);
              label.append(input);
              vector.append(label);
            });
            fields.forEach((input) =>
              input.addEventListener('change', () => {
                const result = fields.map((f) => Number(f.value));
                if (result.some((n) => !Number.isFinite(n)))
                  return fail('Vector values must be finite.');
                submit(property === 'rotation' ? eulerToQuaternion(result) : result);
              }),
            );
            row.append(vector);
          }
        } else if (typeof original === 'boolean') {
          const input = node('input');
          input.type = 'checkbox';
          input.checked = original;
          input.disabled = state.playing;
          input.addEventListener('change', () => submit(input.checked));
          row.append(input);
        } else if (typeof original === 'number') {
          const input = node('input');
          input.type = 'number';
          input.step = Number.isInteger(original) ? '1' : '0.1';
          input.value = original;
          input.disabled = state.playing;
          if (descriptor.minimum !== undefined) input.min = descriptor.minimum;
          if (descriptor.maximum !== undefined) input.max = descriptor.maximum;
          input.addEventListener('change', () => {
            const n = Number(input.value);
            if (Number.isFinite(n)) submit(n);
            else fail('Value must be finite.');
          });
          row.append(input);
        } else if (
          Array.isArray(descriptor.enum) ||
          (property === 'kind' && key === SHAPE) ||
          (property === 'kind' && key === 'engine.rigid_body@1') ||
          (property === 'shape' && key === 'engine.collider@1')
        ) {
          const input = node('select');
          const options =
            descriptor.enum ||
            (key === SHAPE
              ? ['box', 'sphere']
              : property === 'shape'
                ? ['box', 'sphere']
                : ['dynamic', 'fixed', 'kinematic']);
          for (const option of options) input.add(new Option(option, option));
          input.value = original;
          input.disabled = state.playing;
          input.addEventListener('change', () => submit(input.value));
          row.append(input);
        } else if (typeof original === 'string') {
          const input = node('input');
          input.value = original;
          input.disabled = state.playing;
          input.title = original;
          input.addEventListener('change', () => submit(input.value));
          row.append(input);
        } else {
          const input = node('textarea');
          input.value = JSON.stringify(original);
          input.disabled = state.playing;
          input.addEventListener('change', () => {
            try {
              submit(JSON.parse(input.value));
            } catch (error) {
              fail(error);
            }
          });
          row.append(input);
        }
        body.append(row);
      }
      if (key === TRANSFORM)
        body.append(node('p', 'component-help', 'Local transform · rotations shown in degrees'));
      section.append(body);
      fragment.append(section);
    }
    $('component-list').replaceChildren(fragment);
    const types = $('component-type');
    types.replaceChildren();
    for (const key of Object.keys(state.schema.components || defaults).filter(
      (key) => !entity.components[key] && state.schema.components?.[key]?.scope !== 'runtime',
    ))
      types.add(new Option(componentName(key), key));
    types.disabled = state.playing;
    $('add-component-button').disabled = state.playing || !types.options.length;
    $('runtime-inspector').hidden = !state.playing;
  }
  // Asset authoring and game transport.
  function renderAssets() {
    const container = $('asset-list');
    container.replaceChildren();
    $('asset-count').textContent = state.assets.size;
    if (!state.assets.size) {
      container.append(
        node(
          'p',
          'empty-note',
          'Import a mesh, texture, WAV/FLAC/MP3/AAC/Opus sound, audio stream or material program to reuse it in this project.',
        ),
      );
      return;
    }
    for (const [id, asset] of state.assets) {
      const kind = asset.kind || 'mesh',
        button = node('button', 'asset-card');
      button.append(
        node('span', 'asset-icon', kind === 'texture' ? '▧' : kind === 'audio' ? '♫' : '⬡'),
        node('span', 'asset-name', asset.name || id.slice(0, 12)),
        node('small', '', `${kind.toUpperCase()} · ${Math.round((asset.bytes || 0) / 1024)} KB`),
      );
      const actions = {
        mesh: 'Instantiate mesh',
        texture: 'Apply texture to selected entity',
        audio: 'Attach audio to selected entity',
        material_program: 'Apply material program to selected entity',
      };
      button.title = `${id} · ${actions[kind] || 'Unsupported asset kind'}`;
      button.disabled = state.playing;
      button.addEventListener('click', () => useAsset(id, kind).catch(fail));
      container.append(button);
    }
  }
  async function useAsset(id, kind) {
    if (kind === 'mesh') return spawnMesh(id);
    if (kind === 'material_program') return applyMaterialProgram(id);
    if (!['texture', 'audio'].includes(kind)) throw new Error(`Unsupported asset kind: ${kind}`);
    ensureEditable();
    if (!state.selected) throw new Error('Select an entity first.');
    const entity = state.scene.entities[state.selected],
      key = kind === 'texture' ? 'engine.material@1' : 'engine.audio_source@1';
    const value =
      kind === 'texture'
        ? { ...clone(entity.components[key] || defaults[key]), color_texture: id }
        : {
            asset: id,
            gain: 0.6,
            looped: false,
            spatial: Boolean(entity.components[TRANSFORM]),
            autoplay: true,
            duration_ticks: null,
          };
    const operations = [];
    if (entity.components[key])
      operations.push({
        op: 'component.remove',
        entity_id: state.selected,
        component: key,
        expected: clone(entity.components[key]),
      });
    operations.push({ op: 'component.add', entity_id: state.selected, component: key, value });
    await commit(operations, `Apply ${kind} asset`);
  }
  async function applyMaterialProgram(assetId) {
    ensureEditable();
    if (!state.connected) throw new Error('Material preparation requires a connected project.');
    if (!state.selected) throw new Error('Select an entity first.');
    const observed = {
      path: state.path,
      revision: state.revision,
      catalog: state.catalog,
      scene: state.scene,
      projectId: state.project?.project_id,
      entityId: state.selected,
    };
    let prepared;
    busy(true, 'Preparing material…');
    try {
      prepared = await api('/api/material', {
        action: 'prepare',
        scene: observed.path,
        entity_id: observed.entityId,
        source: { kind: 'asset', asset_id: assetId },
        parameters: {},
        document_revision: observed.revision,
        validation_catalog: observed.catalog,
      });
    } finally {
      busy(false);
    }
    // Preparation never grants authority over a newer observation. Keep the
    // original guards even if external edits arrived while the request ran.
    if (
      state.path !== observed.path ||
      state.revision !== observed.revision ||
      state.catalog !== observed.catalog ||
      state.scene !== observed.scene ||
      state.project?.project_id !== observed.projectId ||
      state.selected !== observed.entityId ||
      prepared.document_revision !== observed.revision ||
      prepared.validation_catalog !== observed.catalog
    ) {
      throw new Error(
        'The project, scene or selection changed. Inspect it before applying the material.',
      );
    }
    await commit(prepared.operations, 'Apply material program');
  }
  function transform(position = [0, 0.5, 0], scale = [1, 1, 1]) {
    return { translation: position, rotation: [0, 0, 0, 1], scale };
  }
  async function createEntity(kind) {
    const id = crypto.randomUUID(),
      number = Object.keys(state.scene.entities).length;
    const components = { [TRANSFORM]: transform() };
    if (kind !== 'empty')
      components[SHAPE] = { kind: kind === 'sphere' ? 'sphere' : 'box', color: [0.35, 0.57, 0.88] };
    if (kind === 'rigid') {
      components[TRANSFORM] = transform([0, 5, 0]);
      components['engine.rigid_body@1'] = clone(defaults['engine.rigid_body@1']);
      components['engine.collider@1'] = clone(defaults['engine.collider@1']);
    }
    if (kind === 'floor') {
      components[TRANSFORM] = transform([0, -0.3, 0], [20, 0.6, 20]);
      components[SHAPE].color = [0.16, 0.2, 0.29];
      components['engine.rigid_body@1'] = {
        ...clone(defaults['engine.rigid_body@1']),
        kind: 'fixed',
      };
      components['engine.collider@1'] = clone(defaults['engine.collider@1']);
    }
    await commit(
      [
        {
          op: 'entity.create',
          entity_id: id,
          entity: { label: `${human(kind)} ${number + 1}`, parent: null, components },
        },
      ],
      `Create ${kind}`,
    );
    select(id);
  }
  async function spawnMesh(assetId) {
    ensureEditable();
    const observed = {
      path: state.path,
      revision: state.revision,
      scene: state.scene,
      projectId: state.project?.project_id,
      catalog: state.catalog,
    };
    if (!state.loadedAssets.has(assetId)) {
      await loadAssets({
        entities: { asset: { components: { 'engine.mesh@1': { asset: assetId } } } },
      });
    }
    if (
      state.path !== observed.path ||
      state.revision !== observed.revision ||
      state.scene !== observed.scene ||
      state.project?.project_id !== observed.projectId ||
      state.catalog !== observed.catalog
    ) {
      throw new Error(
        'The project or scene changed while loading the asset. Inspect it before trying again.',
      );
    }
    if (state.assets.get(assetId)?.metadata?.skins > 0) return spawnCharacter(assetId);
    const id = crypto.randomUUID();
    await commit(
      [
        {
          op: 'entity.create',
          entity_id: id,
          entity: {
            label: state.assets.get(assetId)?.name || 'Mesh',
            parent: null,
            components: { [TRANSFORM]: transform([0, 0, 0]), 'engine.mesh@1': { asset: assetId } },
          },
        },
      ],
      'Instantiate mesh',
    );
    select(id);
    frameSelection();
  }
  async function spawnCharacter(assetId) {
    ensureEditable();
    if (!state.connected) throw new Error('Character preparation requires a connected project.');
    const observed = {
      path: state.path,
      revision: state.revision,
      scene: state.scene,
      projectId: state.project?.project_id,
      catalog: state.catalog,
    };
    const rootId = crypto.randomUUID();
    let prepared;
    busy(true, 'Preparing character…');
    try {
      const inspection = await api('/api/character', { operation: 'inspect', asset_id: assetId });
      prepared = await api('/api/character', {
        operation: 'prepare',
        asset_id: assetId,
        root_id: rootId,
        autoplay: inspection.summary.clips[0]?.name ?? 'rest',
      });
      record('character', JSON.stringify(inspection.summary));
    } finally {
      busy(false);
    }
    if (
      state.path !== observed.path ||
      state.revision !== observed.revision ||
      state.scene !== observed.scene ||
      state.project?.project_id !== observed.projectId ||
      state.catalog !== observed.catalog
    ) {
      throw new Error(
        'The scene changed while preparing the character. Inspect it before trying again.',
      );
    }
    await commit(
      Object.entries(prepared.entities).map(([entity_id, entity]) => ({
        op: 'entity.create',
        entity_id,
        entity,
      })),
      'Instantiate character',
    );
    select(rootId);
    frameSelection();
  }
  async function importAsset(file) {
    ensureEditable();
    if (!file) return;
    if (file.size > 32 * 1024 * 1024) throw new Error('Assets are limited to 32 MiB.');
    const extension = file.name.split('.').at(-1).toLowerCase(),
      kind =
        extension === 'glb'
          ? 'mesh'
          : ['png', 'jpg', 'jpeg'].includes(extension)
            ? 'texture'
            : ['wav', 'flac', 'audio'].includes(extension)
              ? 'audio'
              : extension === 'material'
                ? 'material_program'
                : null;
    if (!kind)
      throw new Error(
        'Import GLB meshes, PNG/JPEG textures, WAV/FLAC/MP3/AAC/Opus audio, .audio streams or .material programs.',
      );
    busy(true, `Importing ${kind}…`);
    try {
      const bytes = new Uint8Array(await file.arrayBuffer()),
        hash = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), (v) =>
          v.toString(16).padStart(2, '0'),
        ).join('');
      const metadata =
        kind === 'mesh'
          ? JSON.parse(state.renderer.import_glb(hash, bytes))
          : kind === 'texture'
            ? JSON.parse(state.renderer.import_texture(hash, bytes))
            : kind === 'material_program'
              ? JSON.parse(await state.renderer.import_material_program(hash, bytes))
              : {};
      let asset = { asset_id: hash, name: file.name, kind, bytes: bytes.length, metadata };
      if (state.connected) {
        const response = await fetch('/api/assets/import', {
          method: 'POST',
          headers: {
            'Content-Type':
              kind === 'mesh'
                ? 'model/gltf-binary'
                : kind === 'material_program'
                  ? 'application/json'
                  : kind === 'audio'
                    ? extension === 'flac'
                      ? 'audio/flac'
                      : extension === 'audio'
                        ? 'application/json'
                        : 'audio/wav'
                    : extension === 'png'
                      ? 'image/png'
                      : 'image/jpeg',
          },
          body: bytes,
        });
        const result = await response.json();
        if (!response.ok || !result.ok)
          throw new Error(result.error?.message || 'Asset import failed');
        asset = { ...asset, ...result.result };
      } else if (kind === 'audio') {
        throw new Error(
          'Audio imports require a project service so the sound remains available to the game.',
        );
      }
      if (kind !== 'audio') state.loadedAssets.add(hash);
      state.assets.set(hash, asset);
      renderAssets();
      for (const warning of metadata.warnings || []) record('asset warning', warning);
      record('asset imported', `${file.name} · ${kind}`);
      notify(
        kind === 'mesh'
          ? 'Click the asset to instantiate.'
          : 'Select an entity and click the asset to apply it.',
      );
    } finally {
      busy(false);
    }
  }
  // Registered pause authority shared with the standalone player.

  async function deleteEntity() {
    if (!state.selected) return;
    const id = state.selected;
    await commit(
      [
        {
          op: 'entity.delete',
          entity_id: id,
          expected: clone(state.scene.entities[id]),
          children: 'cascade',
        },
      ],
      'Delete entity',
    );
    select('');
  }

  function mountInspectorListeners() {
    $('component-json-form').addEventListener('submit', async (event) => {
      event.preventDefault();
      try {
        ensureEditable();
        const dialog = $('component-json-dialog'),
          entity_id = dialog.dataset.entity,
          component = dialog.dataset.type,
          value = JSON.parse($('component-json-data').value);
        const operations = [];
        if (dialog.dataset.add !== 'true')
          operations.push({
            op: 'component.remove',
            entity_id,
            component,
            expected: clone(state.scene.entities[entity_id].components[component]),
          });
        operations.push({ op: 'component.add', entity_id, component, value });
        await commit(operations, `Set ${component}`);
        dialog.close();
      } catch (error) {
        fail(error);
      }
    });
  }
  return {
    select,
    renderTree,
    fieldOperation,
    componentDialog,
    addComponent,
    renderInspector,
    renderAssets,
    useAsset,
    applyMaterialProgram,
    transform,
    createEntity,
    spawnMesh,
    spawnCharacter,
    importAsset,
    deleteEntity,
    mountInspectorListeners,
  };
}
