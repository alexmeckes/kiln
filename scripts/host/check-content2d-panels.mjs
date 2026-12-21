// Transport, guard and ownership checks. Real rendering is covered by browser acceptance.
import assert from 'node:assert/strict';
import { SpritesPanel } from '../../web/sprites-panel.js';
import { TilesPanel } from '../../web/tiles-panel.js';
import { mapPointerCell, matchesContentObservation } from '../../web/content2d-preview.js';

const guard = {
  connected: true,
  path: 'scenes/main.scene.json',
  documentId: 'scene',
  revision: 'observed-revision',
  catalog: 'observed-catalog',
  selected: 'entity',
};
const observation = {
  path: guard.path,
  document_id: guard.documentId,
  document_revision: guard.revision,
  validation_catalog: guard.catalog,
  entity: 'entity',
};
const animation = {
  frames: { idle: { uv_rect: [0, 0, 1, 1], pivot: [0.5, 0.5] } },
  clips: { idle: { frames: [{ frame: 'idle', duration_ticks: 6 }], looped: true } },
  initial_clip: 'idle',
  autoplay: true,
};
const levelMap = {
  tileset: {
    texture: 'atlas',
    atlas_columns: 2,
    atlas_rows: 1,
    tiles: { floor: { frame: 0, solid: true, tags: ['ground'] } },
  },
  size: [2, 2],
  cell_size: [1, 1],
  cells: ['floor', null, null, 'floor'],
  stamps: { room: { size: [1, 1], cells: ['floor'] } },
};
const reports = {
  sprites: {
    ...observation,
    candidate_component: { 'engine.sprite_animation@1': animation },
    preview: {
      ticks: 6,
      state: { clip: 'idle', position_ticks: 0, cycles: 1 },
      scene: { entities: { entity: { components: { 'engine.sprite@1': { texture: 'atlas' } } } } },
    },
  },
  tiles: {
    ...observation,
    candidate_component: { 'engine.level_map@1': levelMap },
    operations: [{ op: 'component.add', component: 'engine.level_map@1', value: levelMap }],
    summary: { solid_cells: 2 },
    preview: {
      scene: {
        entities: {
          entity: {
            components: {
              'engine.tilemap@1': {
                texture: 'atlas',
                atlas_columns: 2,
                atlas_rows: 1,
                columns: 2,
                tiles: [0, null, null, 0],
                filter: 'nearest',
              },
            },
          },
        },
      },
    },
  },
};

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

function element(attribute = '', name = '') {
  const context = {
    clearRect() {},
    drawImage() {},
    strokeRect() {},
    fillRect() {},
    beginPath() {},
    moveTo() {},
    lineTo() {},
    stroke() {},
  };
  return {
    dataset: { [attribute]: name },
    value: '',
    disabled: false,
    checked: true,
    width: 100,
    height: 100,
    addEventListener() {},
    setAttribute() {},
    append() {},
    replaceChildren(...children) {
      this.children = children;
      if (children.length && 'value' in children[0]) this.value = children[0].value;
    },
    getContext: () => context,
    getBoundingClientRect: () => ({ left: 10, top: 20, width: 200, height: 100 }),
    setPointerCapture() {},
    releasePointerCapture() {},
  };
}

function fixture(kind) {
  const names =
    kind === 'sprites'
      ? [
          'refresh',
          'entity',
          'candidate',
          'clip',
          'ticks',
          'frame',
          'preview',
          'step',
          'restart',
          'apply',
          'canvas',
          'atlas',
          'status',
        ]
      : [
          'refresh',
          'map',
          'candidate',
          'tool',
          'tile',
          'stamp',
          'transparent',
          'x',
          'y',
          'width',
          'height',
          'preview',
          'add',
          'back',
          'clear',
          'apply',
          'canvas',
          'palette',
          'operations',
          'status',
          'cell',
        ];
  const attribute = kind === 'sprites' ? 'sprite' : 'tile';
  const controls = Object.fromEntries(names.map((name) => [name, element(attribute, name)]));
  const root = {
    querySelectorAll: () => Object.values(controls),
    ownerDocument: { createElement: () => element(), createTextNode: (text) => text },
  };
  const context = { ...guard };
  const requests = [],
    writes = [],
    errors = [];
  let draws = 0,
    freed = 0,
    publishFailure = null;
  const renderer = {
    retain_render_assets() {},
    import_texture() {},
    set_grid() {},
    set_projection() {},
    resize() {},
    frame_scene() {},
    draw() {
      draws++;
    },
    capabilities_json: () => '{}',
  };
  const options = {
    root,
    context: () => context,
    api: (path, request) => {
      const pending = deferred();
      requests.push({ path, request, ...pending });
      return pending.promise;
    },
    publish: async (report) => {
      writes.push(report);
      if (publishFailure) throw publishFailure;
    },
    createRenderer: async () => renderer,
    createSimulation: () => ({
      free() {
        freed++;
      },
    }),
    loadImage: async () => ({ width: 64, height: 32 }),
    onError: (error) => errors.push(error),
  };
  const panel = kind === 'sprites' ? new SpritesPanel(options) : new TilesPanel(options);
  panel.sourceObservation = observation;
  panel.atlas = { width: 64, height: 32 };
  panel.atlasId = 'atlas';
  panel.importedTexture = 'atlas';
  controls.candidate.value = JSON.stringify(kind === 'sprites' ? animation : levelMap);
  if (kind === 'sprites') {
    controls.entity.value = 'entity';
    controls.clip.value = 'idle';
    controls.ticks.value = '6';
    controls.frame.value = 'idle';
  } else {
    controls.map.value = 'entity';
    controls.tool.value = 'paint';
    controls.tile.value = 'floor';
    controls.stamp.value = 'room';
    controls.width.value = '1';
    controls.height.value = '1';
  }
  return {
    panel,
    controls,
    context,
    requests,
    writes,
    errors,
    draws: () => draws,
    freed: () => freed,
    failPublish(error) {
      publishFailure = error;
    },
  };
}

assert(matchesContentObservation(observation, guard));
for (const key of ['path', 'documentId', 'revision', 'catalog'])
  assert(!matchesContentObservation(observation, { ...guard, [key]: 'different' }));
const canvas = element();
assert.deepEqual(mapPointerCell({ clientX: 110, clientY: 70 }, canvas, [4, 2]), [2, 1]);
assert.equal(mapPointerCell({ clientX: 210, clientY: 70 }, canvas, [4, 2]), null);
assert.equal(mapPointerCell({ clientX: 9, clientY: 70 }, canvas, [4, 2]), null);

for (const kind of ['sprites', 'tiles']) {
  const report = reports[kind];
  {
    const f = fixture(kind);
    f.context.revision = 'changed-before-request';
    await assert.rejects(() => f.panel.preview(), /older scene observation/);
    assert.equal(f.requests.length, 0, 'A draft never substitutes fresh revision guards.');
  }
  {
    const f = fixture(kind),
      pending = f.panel.preview();
    f.panel.invalidate();
    f.requests[0].resolve(report);
    await pending;
    assert.equal(f.panel.observation().can_apply, false);
    assert.equal(f.draws(), 0, 'A superseded candidate never reaches its renderer.');
  }
  {
    const f = fixture(kind),
      pending = f.panel.preview();
    f.context.catalog = 'different-build';
    f.requests[0].resolve(report);
    await pending;
    assert.equal(f.panel.observation().can_apply, false);
    assert.equal(f.draws(), 0);
  }
  {
    const f = fixture(kind),
      pending = f.panel.preview();
    f.requests[0].resolve(report);
    await pending;
    assert.equal(f.panel.observation().can_apply, true);
    assert.equal(f.requests[0].request.document_revision, observation.document_revision);
    assert.equal(f.requests[0].request.validation_catalog, observation.validation_catalog);
    if (kind === 'sprites') {
      assert.equal(f.draws(), 1);
      assert.equal(f.freed(), 1, 'Detached preview simulation is released after drawing.');
    }
    f.context.revision = 'different-after-preview';
    await assert.rejects(() => f.panel.apply(), /stale/);
    assert.equal(f.writes.length, 0);
  }
  {
    const f = fixture(kind),
      pending = f.panel.preview();
    f.requests[0].reject(new Error('validation: invalid frame or cell'));
    await assert.rejects(() => pending, /invalid frame or cell/);
    assert.equal(f.panel.observation().can_apply, false);
    assert.equal(f.writes.length, 0);
  }
  {
    const f = fixture(kind),
      pending = f.panel.preview();
    f.requests[0].resolve(report);
    await pending;
    f.failPublish(new Error('Uncertain transaction: refresh retries the original request.'));
    await assert.rejects(() => f.panel.apply(), /Uncertain transaction/);
    assert.equal(f.writes[0], report);
    assert.equal(
      f.requests.length,
      1,
      'Uncertain publication must not refresh/discard original guards.',
    );
    assert.equal(f.panel.sourceObservation, observation);
  }
  {
    const f = fixture(kind),
      pending = f.panel.preview();
    const image = deferred();
    let closed = 0;
    f.panel.atlasId = null;
    f.panel.loadImage = () => image.promise;
    f.requests[0].resolve(report);
    // Allow renderer and image decoding promises to become active.
    await new Promise((resolve) => setImmediate(resolve));
    f.panel.invalidate();
    image.resolve({
      width: 64,
      height: 32,
      close() {
        closed++;
      },
    });
    await pending;
    assert.equal(closed, 1, 'Superseded decoded atlas is released.');
    assert.equal(f.panel.observation().can_apply, false);
  }
}
{
  const f = fixture('tiles');
  f.controls.tool.value = 'rectangle';
  assert.deepEqual(f.panel.editAt([3, 4], [1, 2]), {
    op: 'rectangle',
    origin: [1, 2],
    size: [3, 3],
    tile: 'floor',
  });
  f.controls.tool.value = 'stamp';
  assert.deepEqual(f.panel.editAt([1, 0]), {
    op: 'stamp',
    origin: [1, 0],
    stamp: 'room',
    transparent: true,
  });
  f.panel.edits = Array(256).fill({ op: 'paint', cell: [0, 0], tile: null });
  await assert.rejects(
    () => f.panel.appendEdits([{ op: 'paint', cell: [1, 1], tile: null }]),
    /256/,
  );
  assert.equal(f.requests.length, 0);
}
{
  const f = fixture('sprites');
  f.panel.authored.set('entity', {
    id: 'entity',
    component: null,
    sprite: { uv_rect: [0, 0, 0.5, 1], anchor: [0.5, 0] },
  });
  f.panel.select();
  const source = JSON.parse(f.controls.candidate.value);
  assert.deepEqual(source.frames.default.uv_rect, [0, 0, 0.5, 1]);
  assert.deepEqual(source.frames.default.pivot, [0.5, 0]);
  assert.equal(f.controls.preview.disabled, false, 'Static sprites can author their first clip.');
}
{
  const f = fixture('tiles');
  f.context.selectedEntity = { label: 'Empty anchor', components: { 'engine.transform3d@1': {} } };
  f.context.defaultTexture = 'imported-atlas';
  const pending = f.panel.refresh();
  f.requests[0].resolve({ ...observation, maps: [] });
  await pending;
  const source = JSON.parse(f.controls.candidate.value);
  assert.equal(source.tileset.texture, 'imported-atlas');
  assert.equal(source.cells.length, 96);
  assert.equal(
    f.controls.preview.disabled,
    false,
    'Empty entities prepare complete first-map ownership atomically.',
  );
}
{
  const f = fixture('tiles'),
    pending = f.panel.preview();
  f.requests[0].resolve({ ...reports.tiles, operations: [] });
  await pending;
  assert.equal(f.panel.observation().can_apply, false);
  await assert.rejects(() => f.panel.apply(), /no source changes/);
  assert.equal(f.writes.length, 0);
}
{
  const f = fixture('sprites');
  f.panel.createRenderer = async () => ({
    set_grid() {},
    set_projection() {},
    resize() {},
    frame_scene() {},
    draw() {
      throw new Error('GPU draw failed');
    },
    capabilities_json: () => '{}',
  });
  const pending = f.panel.preview();
  f.requests[0].resolve(reports.sprites);
  await assert.rejects(() => pending, /GPU draw failed/);
  assert.equal(f.freed(), 1, 'A failed preview draw still releases its isolated simulation.');
  assert.equal(f.panel.observation().can_apply, false);
}
console.log(
  JSON.stringify({ ok: true, scope: '2d-authoring-guards-delays-errors-and-isolated-previews' }),
);
