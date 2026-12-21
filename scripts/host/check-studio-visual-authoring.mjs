// Pure host verification for Wave 17 Studio visual authoring upgrades:
// 1) Interactive TileMap brush math, eyedropper, chunked & level-map stroke batching
// 2) ProgramDomain::Sprite WGSL shader presets & schema/stdlib validation
// 3) Live frame-timing sparkline & parallel-wave profiler formatting
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  LEVEL_MAP,
  CHUNKED_LEVEL_MAP,
  TilesPanel,
  normalizeBrushSize,
  expandBrushCells,
  worldToLevelMapCell,
  worldToChunkedMapCell,
  tileEntriesWithIndices,
  pickTileAtLevelMap,
  pickTileAtChunkedMap,
  buildTileStrokeBatch,
  applyChunkedStroke,
} from '../../web/tiles-panel.js';
import {
  SPRITE_SHADER_PRESETS,
  SpritesPanel,
  buildSpriteShaderProgram,
  validateSpriteShaderProgram,
} from '../../web/sprites-panel.js';
import {
  mountDebugger,
  formatProfilerSnapshot,
  computeSparklineBars,
} from '../../web/debug-panel.js';

// 1. TileMap brush footprint, world-to-cell coordinate math, eyedropper, and stroke batching.
assert.equal(normalizeBrushSize(1), 1);
assert.equal(normalizeBrushSize(3), 3);
assert.equal(normalizeBrushSize(99), 1);

assert.deepEqual(expandBrushCells([2, 2], 1, [8, 8]), [[2, 2]]);
assert.deepEqual(expandBrushCells([2, 2], 3, [8, 8]), [
  [1, 1],
  [2, 1],
  [3, 1],
  [1, 2],
  [2, 2],
  [3, 2],
  [1, 3],
  [2, 3],
  [3, 3],
]);
assert.deepEqual(
  expandBrushCells([0, 0], 3, [4, 4]),
  [
    [0, 0],
    [1, 0],
    [0, 1],
    [1, 1],
  ],
  '3x3 brush clips cleanly at top-left map corner',
);
assert.equal(
  expandBrushCells([0, 0], 3, null).length,
  9,
  'Unbounded chunked coordinates include negative neighbor cells',
);

const levelMap = {
  tileset: {
    texture: 'a'.repeat(64),
    atlas_columns: 4,
    atlas_rows: 2,
    tiles: {
      grass: { frame: 0, solid: false, tags: ['ground'] },
      wall: { frame: 1, solid: true, tags: ['wall'] },
    },
  },
  size: [6, 4],
  cell_size: [2, 2],
  cells: Array(24).fill(null),
  layer: 0,
};
levelMap.cells[1 * 6 + 2] = 'wall';
const entityTransform = { translation: [10, 20, 0], scale: [1, 1, 1] };
assert.deepEqual(worldToLevelMapCell([10.5, 19.5], entityTransform, levelMap), [0, 0]);
assert.deepEqual(worldToLevelMapCell([14.1, 16.1], entityTransform, levelMap), [2, 1]);
assert.equal(worldToLevelMapCell([9.9, 19.5], entityTransform, levelMap), null);
assert.equal(worldToLevelMapCell([10.5, 20.1], entityTransform, levelMap), null);
assert.equal(worldToLevelMapCell([22.0, 19.5], entityTransform, levelMap), null);
assert.deepEqual(
  worldToLevelMapCell([14.1, 16.1], { translation: [10, 20, 0], scale: [2, 2, 1] }, levelMap),
  [1, 0],
  'Entity XY scale applies cleanly to cell coordinates',
);

assert.equal(pickTileAtLevelMap(levelMap, [2, 1]), 'wall');
assert.equal(pickTileAtLevelMap(levelMap, [0, 0]), null);
assert.equal(pickTileAtLevelMap(levelMap, [99, 0]), null);
assert.deepEqual(
  tileEntriesWithIndices(levelMap.tileset).map(({ index, name }) => [index, name]),
  [
    [0, 'grass'],
    [1, 'wall'],
  ],
);

// Stroke deduplication across overlapping 3x3 drag points into one batched request.
const batch3x3 = buildTileStrokeBatch({
  mode: 'paint',
  tile: 'wall',
  cells: [
    [1, 1],
    [2, 1],
  ],
  brushSize: 3,
  bounds: [6, 4],
});
assert.equal(batch3x3.length, 12, 'Two adjacent 3x3 centers deduplicate 18 -> 12 unique cells');
assert(batch3x3.every((edit) => edit.op === 'paint' && edit.tile === 'wall'));

const eraseBatch = buildTileStrokeBatch({
  mode: 'erase',
  tile: 'wall',
  cells: [[2, 1]],
  brushSize: 1,
  bounds: [6, 4],
});
assert.deepEqual(eraseBatch, [{ op: 'paint', cell: [2, 1], tile: null }]);
assert.throws(
  () =>
    buildTileStrokeBatch({
      mode: 'paint',
      tile: 'wall',
      cells: [
        [1, 1],
        [4, 2],
      ],
      brushSize: 3,
      bounds: [6, 4],
      maxEdits: 10,
    }),
  /at most 10 unique cells/,
);
assert.throws(
  () => buildTileStrokeBatch({ mode: 'eyedropper', cells: [[0, 0]] }),
  /paint or erase/,
);

// Chunked level map coordinate math & stroke batching.
const chunkedSource = {
  tileset: levelMap.tileset,
  chunk_size: [4, 4],
  cell_size: [1, 1],
  chunks: {
    '0,0': Array(16).fill(null),
  },
  chunk_assets: {
    '1,0': 'b'.repeat(64),
  },
  origin: [0, 0],
  initial_center: [0, 0],
  focus: null,
  load_radius: 1,
  keep_radius: 2,
  max_resident: 9,
  layer: 0,
  tint: [1, 1, 1, 1],
  filter: 'nearest',
  animation_autoplay: true,
};
const c0 = worldToChunkedMapCell([0.2, -0.2], chunkedSource);
assert.deepEqual(c0, { global: [0, 0], chunk: [0, 0], chunkKey: '0,0', local: [0, 0], index: 0 });
const cNeg = worldToChunkedMapCell([-0.1, 0.1], chunkedSource);
assert.deepEqual(cNeg, {
  global: [-1, -1],
  chunk: [-1, -1],
  chunkKey: '-1,-1',
  local: [3, 3],
  index: 15,
});

const paintedChunked = applyChunkedStroke(chunkedSource, {
  mode: 'paint',
  tile: 'grass',
  globalCells: [
    [0, 0],
    [3, 0],
  ],
  brushSize: 3,
});
assert.equal(chunkedSource.chunks['0,0'][0], null, 'Original chunked source stays immutable');
assert.equal(paintedChunked.candidate.chunks['0,0'][0], 'grass');
assert.equal(
  paintedChunked.candidate.chunks['-1,-1'][15],
  'grass',
  '3x3 brush across chunk border allocates inline neighbor chunk',
);
assert.equal(
  paintedChunked.skippedExternal,
  2,
  'External immutable chunk_assets at (1,0) are never overwritten',
);
assert.equal(Object.hasOwn(paintedChunked.candidate.chunks, '1,0'), false);
assert.equal(pickTileAtChunkedMap(paintedChunked.candidate, [-1, -1]), 'grass');
assert.equal(pickTileAtChunkedMap(paintedChunked.candidate, [4, 0]), null);

const erasedChunked = applyChunkedStroke(paintedChunked.candidate, {
  mode: 'erase',
  tile: 'grass',
  globalCells: [[0, 0]],
  brushSize: 1,
});
assert.equal(erasedChunked.candidate.chunks['0,0'][0], null);
assert.equal(erasedChunked.changedCells, 1);

// 2. ProgramDomain::Sprite WGSL shader presets & validation.
assert.equal(SPRITE_SHADER_PRESETS.length, 4);
const expectedPresetIds = ['hit_flash', 'noise_dissolve', 'holo_foil', 'pixel_wave'];
assert.deepEqual(
  SPRITE_SHADER_PRESETS.map((p) => p.id),
  expectedPresetIds,
);
for (const id of expectedPresetIds) {
  const built = buildSpriteShaderProgram(id);
  assert.equal(built.document.format, 'engine-material-program');
  assert.equal(built.document.version, 1);
  assert.equal(built.document.domain, 'sprite');
  const check = validateSpriteShaderProgram(built.document);
  assert.equal(check.valid, true, `Preset ${id} failed validation: ${check.errors.join(', ')}`);
  assert.deepEqual(JSON.parse(built.json), built.document);
}
assert(
  buildSpriteShaderProgram('noise_dissolve').document.source.includes('engine_fbm2d'),
  'Noise Dissolve preset uses Wave 16 engine_fbm2d stdlib helper',
);
assert(
  buildSpriteShaderProgram('holo_foil').document.source.includes('engine_palette_cos'),
  'Holo Foil preset uses Wave 16 engine_palette_cos stdlib helper',
);
assert(
  buildSpriteShaderProgram('pixel_wave').document.source.includes('engine_dither_bayer4'),
  'Pixel Wave preset uses Wave 16 engine_dither_bayer4 stdlib helper',
);

const overridden = buildSpriteShaderProgram('hit_flash', { flash: 0.4, emission_boost: 99 });
assert.equal(overridden.parameters.flash, 0.4);
assert.equal(overridden.parameters.emission_boost, 3, 'Slider override clamps cleanly to spec max');
assert.equal(overridden.document.parameters.flash.default, 0.4);

assert.equal(
  validateSpriteShaderProgram({
    format: 'engine-material-program',
    version: 1,
    domain: 'surface',
    source:
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput { return sprite_default(input); }',
  }).valid,
  false,
);
assert.equal(
  validateSpriteShaderProgram({
    format: 'engine-material-program',
    version: 1,
    domain: 'sprite',
    vertex: { max_displacement: 1.0 },
    source:
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput { return sprite_default(input); }',
  }).valid,
  false,
);
assert.equal(
  validateSpriteShaderProgram({
    format: 'engine-material-program',
    version: 1,
    domain: 'sprite',
    source:
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput { for (var i = 0; i < 2; i++) {} return sprite_default(input); }',
  }).valid,
  false,
);
assert.equal(
  validateSpriteShaderProgram({
    format: 'engine-material-program',
    version: 1,
    domain: 'sprite',
    parameters: { bad: { type: 'float', default: Number.NaN } },
    source:
      'fn sprite_effect(input: SpriteInput) -> SpriteOutput { return sprite_default(input); }',
  }).valid,
  false,
);

// 3. Live frame-timing sparkline & parallel-wave profiler formatting.
const emptyProf = formatProfilerSnapshot(null);
assert.equal(emptyProf.enabled, false);
assert.equal(emptyProf.observedFrames, 0);
assert.equal(emptyProf.frameSummary, 'n/a');
assert.equal(emptyProf.breakdownText, 'n/a');
assert.equal(emptyProf.dirtyRowsText, 'n/a');
assert.equal(emptyProf.validationModeText, 'n/a');
assert.equal(emptyProf.parallelWaveText, 'n/a');

// Older runtime omitting optional Wave 16 fields degrades gracefully to n/a.
const legacyProf = formatProfilerSnapshot({
  enabled: true,
  observed_frames: 42,
  series: {
    total_cpu_ms: { p50_ms: 1.25, p95_ms: 2.5, max_ms: 4.1 },
    simulation_ms: { p50_ms: 0.45 },
    render_submit_ms: { p50_ms: 0.7 },
  },
  samples: [{ total_cpu_ms: 1.1 }, { total_cpu_ms: 1.4 }, { total_cpu_ms: 18.2 }],
  runtime: { enabled: true },
});
assert.equal(legacyProf.enabled, true);
assert.equal(legacyProf.observedFrames, 42);
assert.equal(legacyProf.frameSummary, 'p50 1.25 ms · p95 2.50 ms · max 4.10 ms');
assert.equal(legacyProf.breakdownText, 'sim 0.45 ms · render 0.70 ms');
assert.equal(legacyProf.dirtyRowsText, 'n/a');
assert.equal(legacyProf.validationModeText, 'n/a');
assert.equal(legacyProf.parallelWaveText, 'n/a');

const fullProf = formatProfilerSnapshot({
  enabled: true,
  observed_frames: 120,
  series: {
    total_cpu_ms: { p50_ms: 0.92, p95_ms: 1.48, max_ms: 2.05 },
  },
  samples: [{ total_cpu_ms: 0.9 }, { total_cpu_ms: 1.5 }],
  runtime: {
    validation_mode: 'direct_live',
    presentation: {
      mode: 'dirty_rows',
      rows: 1024,
      dirty_rows_last_step: 64,
      transform_patched_last_step: 60,
      full_rebuilt_last_step: 4,
    },
    parallel_waves: {
      waves_executed: 4,
      parallel_waves_run: 2,
      systems_run_in_parallel: 6,
      parallel_enabled: true,
    },
  },
});
assert.equal(fullProf.dirtyRowsText, 'dirty_rows · 64/1024 dirty · 60 patch / 4 full');
assert.equal(fullProf.validationModeText, 'direct_live');
assert.equal(fullProf.parallelWaveText, '4 waves · 2 parallel · 6 par-sys · enabled');

const spark = computeSparklineBars([1.0, 8.0, 20.0, Number.NaN, -5], {
  width: 240,
  height: 44,
  budgetMs: 16.67,
});
assert.equal(spark.bars.length, 3, 'Invalid NaN/negative frame samples are ignored');
assert.equal(spark.bars[0].overBudget, false);
assert.equal(spark.bars[2].overBudget, true);
assert(spark.budgetY > 0 && spark.budgetY < 44);

// 4. Panel wiring checks: TilesPanel chunked_prepare + SpritesPanel shader apply + mountDebugger profiler.
function mockElement(dataset = {}) {
  const listeners = new Map();
  const classes = new Set();
  return {
    dataset,
    value: '',
    textContent: '',
    disabled: false,
    checked: true,
    width: 240,
    height: 44,
    children: [],
    classList: {
      toggle(name, force) {
        if (force === undefined) {
          if (classes.has(name)) classes.delete(name);
          else classes.add(name);
        } else if (force) classes.add(name);
        else classes.delete(name);
      },
      contains: (name) => classes.has(name),
    },
    addEventListener(type, fn) {
      listeners.set(type, fn);
    },
    trigger(type, event = {}) {
      return listeners.get(type)?.(event);
    },
    setAttribute(k, v) {
      this[`attr:${k}`] = v;
    },
    append(...nodes) {
      this.children.push(...nodes);
    },
    replaceChildren(...nodes) {
      this.children = nodes;
      if (nodes.length && 'value' in nodes[0]) this.value = nodes[0].value;
    },
    getContext: () => ({
      clearRect() {},
      drawImage() {},
      strokeRect() {},
      fillRect() {},
      beginPath() {},
      moveTo() {},
      lineTo() {},
      stroke() {},
    }),
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 112, height: 112 }),
    setPointerCapture() {},
    releasePointerCapture() {},
  };
}

// Verify SpritesPanel shader preset selection & guarded applyShader callback.
{
  const controls = Object.fromEntries(
    [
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
      'shaderPreset',
      'shaderMeta',
      'shaderParams',
      'shaderSource',
      'shaderCopy',
      'shaderApply',
    ].map((name) => [name, mockElement({ sprite: name })]),
  );
  controls.entity.value = 'sprite-entity-1';
  const applied = [];
  const panel = new SpritesPanel({
    root: {
      querySelectorAll: (selector) => (selector === '[data-sprite]' ? Object.values(controls) : []),
      ownerDocument: {
        createElement: () => mockElement(),
        createTextNode: (text) => text,
      },
    },
    api: async () => ({}),
    context: () => ({ selected: 'sprite-entity-1' }),
    createRenderer: async () => ({}),
    createSimulation: () => ({ free() {} }),
    publish: async () => {},
    applyShader: async (payload) => {
      applied.push(payload);
    },
    onError: (err) => {
      throw err;
    },
  });
  panel.selectShaderPreset('noise_dissolve');
  assert(controls.shaderSource.textContent.includes('engine_fbm2d'));
  await panel.applyShaderPreset();
  assert.equal(applied.length, 1);
  assert.equal(applied[0].entityId, 'sprite-entity-1');
  assert.equal(applied[0].document.domain, 'sprite');
}

// Verify TilesPanel chunked refresh + layer editing + eyedropper + chunk_prepare guards.
{
  const controls = Object.fromEntries(
    [
      'refresh',
      'map',
      'tool',
      'brushSize',
      'layer',
      'chunk',
      'tile',
      'stamp',
      'transparent',
      'viewportBrush',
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
      'candidate',
    ].map((name) => [name, mockElement({ tile: name })]),
  );
  const requests = [];
  let viewportActive = false;
  const ctx = {
    connected: true,
    path: 'scenes/world.scene.json',
    documentId: 'scene-id',
    revision: 'rev-1',
    catalog: 'cat-1',
    selected: 'chunk-map-1',
    selectedEntity: { label: 'World Chunks', components: { [CHUNKED_LEVEL_MAP]: chunkedSource } },
    sceneEntities: {
      'chunk-map-1': { label: 'World Chunks', components: { [CHUNKED_LEVEL_MAP]: chunkedSource } },
    },
  };
  const panel = new TilesPanel({
    root: {
      querySelectorAll: (selector) => (selector === '[data-tile]' ? Object.values(controls) : []),
      ownerDocument: {
        createElement: () => mockElement(),
        createTextNode: (text) => text,
      },
    },
    api: async (path, request) => {
      requests.push({ path, request });
      if (request.action === 'inspect') {
        return {
          path: ctx.path,
          document_id: ctx.documentId,
          document_revision: ctx.revision,
          validation_catalog: ctx.catalog,
          maps: [],
        };
      }
      return {
        path: ctx.path,
        document_id: ctx.documentId,
        document_revision: ctx.revision,
        validation_catalog: ctx.catalog,
        entity: 'chunk-map-1',
        candidate_component: { [CHUNKED_LEVEL_MAP]: request.candidate },
        operations: [{ op: 'component.add', component: CHUNKED_LEVEL_MAP }],
        summary: { chunk_count: 2 },
      };
    },
    context: () => ctx,
    publish: async () => {},
    onViewportBrushToggle: (active) => {
      viewportActive = active;
    },
    loadImage: async () => ({ width: 64, height: 32 }),
    onError: (err) => {
      throw err;
    },
  });
  await panel.refresh();
  assert.equal(controls.map.value, 'chunk-map-1');
  controls.layer.value = '5';
  controls.layer.trigger('change');
  assert.equal(JSON.parse(controls.candidate.value).layer, 5);
  await panel.preview();
  assert.equal(requests[1].request.action, 'chunk_prepare');
  assert.equal(requests[1].request.document_revision, 'rev-1');
  assert.equal(requests[1].request.validation_catalog, 'cat-1');
  assert.equal(panel.observation().can_apply, true);
  controls.viewportBrush.trigger('click');
  assert.equal(viewportActive, true);
  assert.equal(panel.observation().viewport_brush, true);
}

// Verify mountDebugger profiler controls and self-contained zero-import debug-panel.js contract.
{
  const debugSource = readFileSync(new URL('../../web/debug-panel.js', import.meta.url), 'utf8');
  assert.equal(
    /^\s*import\s+/m.test(debugSource),
    false,
    'debug-panel.js must remain standalone (zero imports) for capture-batch.mjs',
  );
  const byId = new Map();
  globalThis.document = {
    getElementById(id) {
      if (!byId.has(id)) byId.set(id, mockElement({ id }));
      return byId.get(id);
    },
    querySelectorAll: () => [],
  };
  let profilingEnabled = false;
  let resets = 0;
  const ctrl = mountDebugger({
    api: async () => ({}),
    scenePath: () => 'scenes/main.scene.json',
    projectId: () => 'proj',
    preview: async () => {},
    onError: (err) => {
      throw err;
    },
    readProfile: () => ({
      enabled: profilingEnabled,
      observed_frames: profilingEnabled ? 10 : 0,
      series: profilingEnabled ? { total_cpu_ms: { p50_ms: 1.5, p95_ms: 2.0, max_ms: 2.5 } } : {},
      samples: profilingEnabled ? [{ total_cpu_ms: 1.5 }] : [],
      runtime: { validation_mode: 'direct_live' },
    }),
    setProfiling: (next) => {
      profilingEnabled = next;
    },
    resetProfile: () => {
      resets++;
    },
  });
  assert.equal(byId.get('debug-prof-validation').textContent, 'direct_live');
  assert.equal(byId.get('debug-prof-waves').textContent, 'n/a');
  byId.get('debug-profiler-toggle').trigger('click');
  assert.equal(profilingEnabled, true);
  assert(byId.get('debug-prof-frame').textContent.includes('p50 1.50 ms'));
  byId.get('debug-profiler-reset').trigger('click');
  assert.equal(resets, 1);
  assert.equal(ctrl.refreshProfiler().enabled, true);
}

// Verify web/index.html declares all new Studio visual authoring controls.
{
  const html = readFileSync(new URL('../../web/index.html', import.meta.url), 'utf8');
  for (const marker of [
    'id="tile-brush-tool"',
    'data-tile-mode="paint"',
    'data-tile-mode="erase"',
    'data-tile-mode="eyedropper"',
    'data-tile="brushSize"',
    'data-tile="layer"',
    'data-tile="viewportBrush"',
    'data-sprite="shaderPreset"',
    'data-sprite="shaderParams"',
    'data-sprite="shaderSource"',
    'data-sprite="shaderCopy"',
    'data-sprite="shaderApply"',
    'id="debug-profiler-card"',
    'id="debug-profiler-sparkline"',
    'id="debug-prof-frame"',
    'id="debug-prof-presentation"',
    'id="debug-prof-validation"',
    'id="debug-prof-waves"',
  ]) {
    assert(html.includes(marker), `web/index.html missing required control marker: ${marker}`);
  }
  assert.equal(LEVEL_MAP, 'engine.level_map@1');
}

console.log(
  JSON.stringify({
    ok: true,
    scope: 'studio-visual-authoring-tile-brush-sprite-shaders-and-live-profiler',
  }),
);
