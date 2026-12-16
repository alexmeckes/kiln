// Brushes produce requests; Rust owns tile edits, collision derivation and validation.
import {
  contentControls,
  drawAtlasFrame,
  loadAtlasImage,
  mapPointerCell,
  matchesContentObservation,
  populateOptions,
} from './content2d-preview.js';

export const LEVEL_MAP = 'engine.level_map@1';
export const CHUNKED_LEVEL_MAP = 'engine.chunked_level_map@1';
export const MAX_DRAFT_EDITS = 256;
export const MAX_SOURCE_CHUNKS = 128;
export const BRUSH_MODES = ['paint', 'erase', 'eyedropper', 'fill', 'rectangle', 'stamp'];
export const BRUSH_SIZES = [1, 3];
const CELL_PIXELS = 28;
const MIN_LAYER = -10000;
const MAX_LAYER = 10000;

export function normalizeBrushSize(size) {
  return Number(size) === 3 ? 3 : 1;
}

/** Expand a center cell into a deterministic row-major 1x1 or 3x3 brush footprint. */
export function expandBrushCells(center, brushSize = 1, bounds = null) {
  if (!Array.isArray(center) || center.length !== 2) return [];
  const cx = Math.trunc(Number(center[0]));
  const cy = Math.trunc(Number(center[1]));
  if (!Number.isFinite(cx) || !Number.isFinite(cy)) return [];
  const radius = normalizeBrushSize(brushSize) === 3 ? 1 : 0;
  const hasBounds =
    Array.isArray(bounds) &&
    bounds.length === 2 &&
    Number.isFinite(bounds[0]) &&
    Number.isFinite(bounds[1]) &&
    bounds[0] > 0 &&
    bounds[1] > 0;
  const cells = [];
  for (let dy = -radius; dy <= radius; dy++) {
    for (let dx = -radius; dx <= radius; dx++) {
      const x = cx + dx;
      const y = cy + dy;
      if (hasBounds && (x < 0 || y < 0 || x >= bounds[0] || y >= bounds[1])) continue;
      cells.push([x, y]);
    }
  }
  return cells;
}

/** Map a world XY point into an engine.level_map@1 integer cell (+X columns, -Y rows). */
export function worldToLevelMapCell(worldPoint, entityTransform, map) {
  if (!Array.isArray(worldPoint) || worldPoint.length < 2 || !map) return null;
  const [wx, wy] = worldPoint;
  const [cols, rows] = map.size || [];
  const [cellW, cellH] = map.cell_size || [];
  if (
    !Number.isFinite(wx) ||
    !Number.isFinite(wy) ||
    !Number.isInteger(cols) ||
    !Number.isInteger(rows) ||
    cols <= 0 ||
    rows <= 0 ||
    !Number.isFinite(cellW) ||
    !Number.isFinite(cellH) ||
    cellW <= 0 ||
    cellH <= 0
  ) {
    return null;
  }
  const translation = entityTransform?.translation || [0, 0, 0];
  const scale = entityTransform?.scale || [1, 1, 1];
  const stepX = cellW * (Number.isFinite(scale[0]) && scale[0] !== 0 ? scale[0] : 1);
  const stepY = cellH * (Number.isFinite(scale[1]) && scale[1] !== 0 ? scale[1] : 1);
  const col = Math.floor((wx - (translation[0] || 0)) / stepX);
  const row = Math.floor(((translation[1] || 0) - wy) / stepY);
  return col >= 0 && row >= 0 && col < cols && row < rows ? [col, row] : null;
}

/** Map a world XY point into an engine.chunked_level_map@1 global cell & chunk coordinate. */
export function worldToChunkedMapCell(worldPoint, map) {
  if (!Array.isArray(worldPoint) || worldPoint.length < 2 || !map) return null;
  const [wx, wy] = worldPoint;
  const [originX, originY] = map.origin || [0, 0];
  const [chunkW, chunkH] = map.chunk_size || [];
  const [cellW, cellH] = map.cell_size || [];
  if (
    !Number.isFinite(wx) ||
    !Number.isFinite(wy) ||
    !Number.isFinite(originX) ||
    !Number.isFinite(originY) ||
    !Number.isInteger(chunkW) ||
    !Number.isInteger(chunkH) ||
    chunkW <= 0 ||
    chunkH <= 0 ||
    !Number.isFinite(cellW) ||
    !Number.isFinite(cellH) ||
    cellW <= 0 ||
    cellH <= 0
  ) {
    return null;
  }
  const gx = Math.floor((wx - originX) / cellW);
  const gy = Math.floor((originY - wy) / cellH);
  const cx = Math.floor(gx / chunkW);
  const cy = Math.floor(gy / chunkH);
  const lx = gx - cx * chunkW;
  const ly = gy - cy * chunkH;
  return {
    global: [gx, gy],
    chunk: [cx, cy],
    chunkKey: `${cx},${cy}`,
    local: [lx, ly],
    index: ly * chunkW + lx,
  };
}

/** Deterministic indexed view over a tileset's named tile definitions. */
export function tileEntriesWithIndices(tileset) {
  return Object.entries(tileset?.tiles || {}).map(([name, tile], index) => ({
    index,
    name,
    tile,
  }));
}

/** Eyedropper lookup on an engine.level_map@1 component. */
export function pickTileAtLevelMap(map, cell) {
  if (!map || !Array.isArray(cell) || cell.length !== 2) return null;
  const [x, y] = cell;
  const [cols, rows] = map.size || [];
  if (x < 0 || y < 0 || x >= cols || y >= rows) return null;
  return map.cells?.[y * cols + x] ?? null;
}

/** Eyedropper lookup on an engine.chunked_level_map@1 component using a global cell coordinate. */
export function pickTileAtChunkedMap(source, globalCell) {
  if (!source || !Array.isArray(globalCell) || globalCell.length !== 2) return null;
  const [gx, gy] = globalCell;
  const [chunkW, chunkH] = source.chunk_size || [];
  if (!chunkW || !chunkH) return null;
  const cx = Math.floor(gx / chunkW);
  const cy = Math.floor(gy / chunkH);
  const key = `${cx},${cy}`;
  const cells = source.chunks?.[key];
  if (!Array.isArray(cells)) return null;
  const lx = gx - cx * chunkW;
  const ly = gy - cy * chunkH;
  return cells[ly * chunkW + lx] ?? null;
}

/** Deduplicate and batch a paint/erase stroke into bounded TileEdit operations. */
export function buildTileStrokeBatch({
  mode = 'paint',
  tile = null,
  cells = [],
  brushSize = 1,
  bounds = null,
  maxEdits = MAX_DRAFT_EDITS,
}) {
  if (mode !== 'paint' && mode !== 'erase') {
    throw new Error(`Stroke batching expects paint or erase mode, received ${mode}.`);
  }
  const effectiveTile = mode === 'erase' ? null : tile || null;
  const unique = new Map();
  for (const center of cells) {
    for (const expanded of expandBrushCells(center, brushSize, bounds)) {
      const key = `${expanded[0]},${expanded[1]}`;
      if (!unique.has(key)) {
        if (unique.size >= maxEdits) {
          throw new Error(
            `A brush stroke supports at most ${maxEdits} unique cells. Apply or use a rectangle/fill for larger regions.`,
          );
        }
        unique.set(key, expanded);
      }
    }
  }
  return [...unique.values()].map((cell) => ({ op: 'paint', cell, tile: effectiveTile }));
}

/** Apply a batched paint/erase stroke onto a cloned engine.chunked_level_map@1 candidate. */
export function applyChunkedStroke(
  source,
  { mode = 'paint', tile = null, globalCells = [], brushSize = 1 },
) {
  if (!source || !Array.isArray(source.chunk_size)) {
    throw new Error('Chunked stroke requires a valid engine.chunked_level_map@1 source.');
  }
  if (mode !== 'paint' && mode !== 'erase') {
    throw new Error(`Chunked stroke expects paint or erase mode, received ${mode}.`);
  }
  const effectiveTile = mode === 'erase' ? null : tile || null;
  const candidate = structuredClone(source);
  candidate.chunks ||= {};
  const externalChunks = candidate.chunk_assets || {};
  const [chunkW, chunkH] = candidate.chunk_size;
  const chunkLen = chunkW * chunkH;
  const touchedChunks = new Set();
  const visitedGlobal = new Set();
  let changedCells = 0;
  let skippedExternal = 0;
  for (const center of globalCells) {
    for (const [gx, gy] of expandBrushCells(center, brushSize, null)) {
      const globalKey = `${gx},${gy}`;
      if (visitedGlobal.has(globalKey)) continue;
      visitedGlobal.add(globalKey);
      const cx = Math.floor(gx / chunkW);
      const cy = Math.floor(gy / chunkH);
      if (cx < -32768 || cx > 32767 || cy < -32768 || cy > 32767) continue;
      const chunkKey = `${cx},${cy}`;
      if (Object.hasOwn(externalChunks, chunkKey)) {
        skippedExternal++;
        continue;
      }
      let chunkCells = candidate.chunks[chunkKey];
      if (!chunkCells) {
        if (effectiveTile === null) continue;
        const totalChunks =
          Object.keys(candidate.chunks).length + Object.keys(externalChunks).length;
        if (totalChunks >= MAX_SOURCE_CHUNKS) {
          throw new Error(`Chunked level maps support at most ${MAX_SOURCE_CHUNKS} source chunks.`);
        }
        chunkCells = Array(chunkLen).fill(null);
        candidate.chunks[chunkKey] = chunkCells;
      }
      const lx = gx - cx * chunkW;
      const ly = gy - cy * chunkH;
      const idx = ly * chunkW + lx;
      if (chunkCells[idx] !== effectiveTile) {
        chunkCells[idx] = effectiveTile;
        changedCells++;
        touchedChunks.add(chunkKey);
      }
    }
  }
  return {
    candidate,
    changedCells,
    touchedChunks: [...touchedChunks].sort(),
    skippedExternal,
  };
}

function clampLayer(value) {
  const n = Math.trunc(Number(value));
  if (!Number.isFinite(n)) return 0;
  return Math.max(MIN_LAYER, Math.min(MAX_LAYER, n));
}

export class TilesPanel {
  constructor({
    root,
    api,
    context,
    publish,
    onError,
    onViewportBrushToggle = null,
    loadImage = loadAtlasImage,
  }) {
    Object.assign(this, {
      root,
      api,
      context,
      publish,
      onError,
      onViewportBrushToggle,
      loadImage,
    });
    this.controls = contentControls(root, 'tile');
    this.modeButtons =
      typeof root.querySelectorAll === 'function'
        ? [...root.querySelectorAll('[data-tile-mode]')]
        : [];
    this.epoch = 0;
    this.report = null;
    this.sourceObservation = null;
    this.authored = new Map();
    this.edits = [];
    this.displayed = null;
    this.displayedKind = 'level';
    this.activeChunkKey = null;
    this.hoverCell = null;
    this.viewportBrushActive = false;
    this.atlas = null;
    this.atlasId = null;
    this.gesture = null;
    this.publishing = false;
    this.controls.refresh.addEventListener('click', () => this.run(() => this.refresh()));
    this.controls.map.addEventListener('change', () => this.select());
    this.controls.tool?.addEventListener('change', () => this.syncBrushModeUi());
    this.controls.tile?.addEventListener('change', () => this.syncPaletteHighlight());
    this.controls.brushSize?.addEventListener('change', () => {
      if (this.displayed) this.redrawCurrent();
    });
    this.controls.layer?.addEventListener('change', () => this.applyLayerToCandidate());
    this.controls.chunk?.addEventListener('change', () => {
      this.activeChunkKey = this.controls.chunk.value || null;
      if (this.displayedKind === 'chunked' && this.displayed) this.drawChunkedPreview();
    });
    this.controls.viewportBrush?.addEventListener('click', () => {
      this.setViewportBrushActive(!this.viewportBrushActive);
      this.onViewportBrushToggle?.(this.viewportBrushActive);
    });
    for (const button of this.modeButtons) {
      button.addEventListener('click', () => {
        const mode = button.dataset?.tileMode;
        if (!mode) return;
        this.controls.tool.value = mode;
        this.syncBrushModeUi();
      });
    }
    this.controls.candidate.addEventListener('input', () => {
      this.invalidate();
      this.displayed = null;
      this.controls.status.textContent = 'Preview the edited map definition before painting.';
    });
    this.controls.preview.addEventListener('click', () => this.run(() => this.preview()));
    this.controls.add.addEventListener('click', () => this.run(() => this.addFromControls()));
    this.controls.back.addEventListener('click', () => {
      this.edits.pop();
      this.run(() => this.preview());
    });
    this.controls.clear.addEventListener('click', () => {
      this.edits = [];
      this.run(() => this.preview());
    });
    this.controls.apply.addEventListener('click', () => this.run(() => this.apply()));
    this.controls.canvas.addEventListener('pointerdown', (event) => this.pointerDown(event));
    this.controls.canvas.addEventListener('pointermove', (event) => this.pointerMove(event));
    this.controls.canvas.addEventListener('pointerup', (event) => this.pointerUp(event));
    this.controls.canvas.addEventListener('pointerleave', () => {
      this.hoverCell = null;
      if (this.displayed) this.redrawCurrent();
    });
    this.controls.canvas.addEventListener('pointercancel', () => {
      this.gesture = null;
      this.hoverCell = null;
    });
    this.controls.canvas.addEventListener('lostpointercapture', () => {
      this.gesture = null;
    });
    this.syncBrushModeUi();
  }

  setViewportBrushActive(active) {
    this.viewportBrushActive = Boolean(active);
    if (this.controls.viewportBrush) {
      this.controls.viewportBrush.setAttribute?.(
        'aria-pressed',
        this.viewportBrushActive ? 'true' : 'false',
      );
      this.controls.viewportBrush.classList?.toggle('active', this.viewportBrushActive);
    }
  }

  syncBrushModeUi() {
    const mode = this.controls.tool?.value || 'paint';
    for (const button of this.modeButtons) {
      const active = button.dataset?.tileMode === mode;
      button.classList?.toggle('active', active);
      button.setAttribute?.('aria-pressed', active ? 'true' : 'false');
    }
  }

  syncPaletteHighlight() {
    const selected = this.controls.tile?.value || '';
    for (const child of this.controls.palette?.children || []) {
      child.classList?.toggle('active', child.dataset?.tileName === selected);
    }
  }

  brushSize() {
    return normalizeBrushSize(this.controls.brushSize?.value ?? 1);
  }

  brushState() {
    const mode = this.controls.tool?.value || 'paint';
    return {
      mode: mode === 'erase' || mode === 'eyedropper' ? mode : 'paint',
      tile: mode === 'erase' ? null : this.selectedTile(),
      brushSize: this.brushSize(),
      layer: clampLayer(this.controls.layer?.value ?? 0),
      mapId: this.controls.map?.value || null,
    };
  }

  selectTileFromEyedropper(name) {
    if (this.controls.tile) this.controls.tile.value = name || '';
    if (this.controls.tool && this.controls.tool.value === 'eyedropper') {
      this.controls.tool.value = name ? 'paint' : 'erase';
      this.syncBrushModeUi();
    }
    this.syncPaletteHighlight();
    if (this.controls.status) {
      this.controls.status.textContent = name
        ? `Eyedropper picked tile "${name}". Switched to Paint brush.`
        : 'Eyedropper sampled an empty cell. Switched to Erase brush.';
    }
  }

  applyLayerToCandidate() {
    if (!this.controls.layer || !this.controls.candidate?.value) return;
    try {
      const parsed = JSON.parse(this.controls.candidate.value);
      const nextLayer = clampLayer(this.controls.layer.value);
      this.controls.layer.value = String(nextLayer);
      if (parsed.layer === nextLayer) return;
      parsed.layer = nextLayer;
      this.controls.candidate.value = JSON.stringify(parsed, null, 2);
      this.invalidate();
      this.controls.status.textContent = `Layer updated to ${nextLayer}. Prepare preview to validate and apply.`;
    } catch {
      // Leave incomplete candidate text untouched until valid JSON.
    }
  }

  async run(operation) {
    try {
      await operation();
    } catch (error) {
      this.controls.status.textContent = error.message;
      this.onError(error);
    }
  }

  invalidate() {
    this.epoch++;
    this.report = null;
    this.controls.apply.disabled = true;
  }

  async refresh() {
    this.invalidate();
    const epoch = this.epoch;
    const context = this.context();
    if (!context.connected) throw new Error('Tile authoring requires the project service.');
    this.controls.status.textContent = 'Reading level maps…';
    const report = await this.api('/api/tiles', { action: 'inspect', scene: context.path });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent = 'The scene changed. Refresh maps again.';
      return;
    }
    this.sourceObservation = report;
    const maps = report.maps.map((map) => ({ ...map, kind: 'level' }));
    const seen = new Set(maps.map((map) => map.id));
    for (const [id, entity] of Object.entries(context.sceneEntities || {})) {
      if (seen.has(id)) continue;
      if (entity?.components?.[CHUNKED_LEVEL_MAP]) {
        maps.push({
          id,
          label: `${entity.label || id} (chunked)`,
          component: entity.components[CHUNKED_LEVEL_MAP],
          kind: 'chunked',
        });
        seen.add(id);
      }
    }
    const selection = context.selectedEntity;
    const components = selection?.components || {};
    if (
      !seen.has(context.selected) &&
      components['engine.transform3d@1'] &&
      Object.keys(components).every((key) =>
        ['engine.transform3d@1', 'engine.presentation@1'].includes(key),
      )
    ) {
      maps.push({
        id: context.selected,
        label: `${selection.label} (new map)`,
        component: null,
        kind: 'level',
      });
    }
    this.authored = new Map(maps.map((map) => [map.id, map]));
    populateOptions(
      this.root,
      this.controls.map,
      maps.map((map) => [map.id, map.label]),
      context.selected,
    );
    this.select();
  }

  select() {
    this.invalidate();
    this.edits = [];
    this.displayed = null;
    this.activeChunkKey = null;
    this.hoverCell = null;
    this.gesture = null;
    const source = this.authored.get(this.controls.map.value);
    this.displayedKind = source?.kind === 'chunked' ? 'chunked' : 'level';
    const candidate =
      source?.component ||
      (source
        ? {
            tileset: {
              texture: this.context().defaultTexture || '',
              atlas_columns: 1,
              atlas_rows: 1,
              tiles: { ground: { frame: 0, solid: false, tags: ['ground'] } },
            },
            size: [12, 8],
            cell_size: [1, 1],
            cells: Array(96).fill(null),
            stamps: {},
          }
        : null);
    this.controls.candidate.value = candidate ? JSON.stringify(candidate, null, 2) : '';
    if (this.controls.layer) {
      this.controls.layer.value = String(candidate?.layer ?? 0);
      this.controls.layer.disabled = !source;
    }
    if (this.controls.chunk) {
      const chunkKeys =
        this.displayedKind === 'chunked' ? Object.keys(candidate?.chunks || {}).sort() : [];
      populateOptions(
        this.root,
        this.controls.chunk,
        chunkKeys.map((key) => [key, `Chunk ${key}`]),
        chunkKeys[0],
      );
      this.activeChunkKey = chunkKeys[0] || null;
      this.controls.chunk.disabled = chunkKeys.length === 0;
    }
    for (const name of ['preview', 'add', 'back', 'clear']) this.controls[name].disabled = !source;
    this.controls.palette.replaceChildren();
    this.controls.operations.textContent = 'No draft edits.';
    const canvas = this.controls.canvas;
    canvas.getContext('2d')?.clearRect(0, 0, canvas.width, canvas.height);
    this.controls.status.textContent = source
      ? this.displayedKind === 'chunked'
        ? 'Chunked map selected. Prepare preview to load its tile palette and paint inline chunks.'
        : 'Preview the map to load its tile palette. Painting is a draft until you apply it.'
      : 'To create a map, select an empty transformed entity and refresh maps. Import a texture in Assets, then edit the map definition and prepare it.';
  }

  selectedTile() {
    return this.controls.tile.value || null;
  }

  editAt(cell, end = cell) {
    const tool = this.controls.tool.value;
    const tile = tool === 'erase' ? null : this.selectedTile();
    switch (tool) {
      case 'fill':
        return { op: 'fill', cell, tile };
      case 'rectangle': {
        const origin = [Math.min(cell[0], end[0]), Math.min(cell[1], end[1])];
        return {
          op: 'rectangle',
          origin,
          size: [Math.abs(end[0] - cell[0]) + 1, Math.abs(end[1] - cell[1]) + 1],
          tile,
        };
      }
      case 'stamp':
        return {
          op: 'stamp',
          origin: cell,
          stamp: this.controls.stamp.value,
          transparent: this.controls.transparent.checked,
        };
      default:
        return { op: 'paint', cell, tile };
    }
  }

  async appendEdits(edits) {
    if (this.displayedKind === 'chunked') {
      const candidate = JSON.parse(this.controls.candidate.value);
      const chunkKey = this.activeChunkKey || Object.keys(candidate.chunks || {})[0];
      if (!chunkKey) throw new Error('Chunked map has no inline chunk to edit.');
      const [cx, cy] = chunkKey.split(',').map(Number);
      const [cw, ch] = candidate.chunk_size;
      const globalCells = edits
        .filter((edit) => Array.isArray(edit.cell))
        .map((edit) => [cx * cw + edit.cell[0], cy * ch + edit.cell[1]]);
      const mode = this.controls.tool.value === 'erase' ? 'erase' : 'paint';
      const applied = applyChunkedStroke(candidate, {
        mode,
        tile: this.selectedTile(),
        globalCells,
        brushSize: 1,
      });
      this.controls.candidate.value = JSON.stringify(applied.candidate, null, 2);
      await this.preview();
      return;
    }
    if (this.edits.length + edits.length > MAX_DRAFT_EDITS)
      throw new Error(
        `A draft supports ${MAX_DRAFT_EDITS} brush operations. Apply or clear it before painting more.`,
      );
    this.edits.push(...edits);
    await this.preview();
  }

  async addFromControls() {
    const cell = [Number(this.controls.x.value), Number(this.controls.y.value)];
    const tool = this.controls.tool.value;
    if (tool === 'eyedropper') {
      this.sampleAtGridCell(cell);
      return;
    }
    if (tool === 'paint' || tool === 'erase') {
      const bounds = this.displayedGridSize();
      const batch = buildTileStrokeBatch({
        mode: tool,
        tile: this.selectedTile(),
        cells: [cell],
        brushSize: this.brushSize(),
        bounds,
      });
      await this.appendEdits(batch);
      return;
    }
    const end = [
      cell[0] + Number(this.controls.width.value) - 1,
      cell[1] + Number(this.controls.height.value) - 1,
    ];
    const edit =
      tool === 'rectangle'
        ? {
            op: 'rectangle',
            origin: cell,
            size: [Number(this.controls.width.value), Number(this.controls.height.value)],
            tile: this.selectedTile(),
          }
        : this.editAt(cell, end);
    await this.appendEdits([edit]);
  }

  displayedGridSize() {
    if (!this.displayed) return null;
    return this.displayedKind === 'chunked' ? this.displayed.chunk_size : this.displayed.size;
  }

  sampleAtGridCell(cell) {
    if (!this.displayed) return;
    let sampled = null;
    if (this.displayedKind === 'chunked') {
      const chunkKey = this.activeChunkKey || Object.keys(this.displayed.chunks || {})[0];
      const cells = chunkKey ? this.displayed.chunks?.[chunkKey] : null;
      const [cw] = this.displayed.chunk_size;
      sampled = cells ? (cells[cell[1] * cw + cell[0]] ?? null) : null;
    } else {
      sampled = pickTileAtLevelMap(this.displayed, cell);
    }
    this.selectTileFromEyedropper(sampled);
  }

  pointerDown(event) {
    const gridSize = this.displayedGridSize();
    if (event.button !== 0 || !gridSize || this.publishing) return;
    const cell = mapPointerCell(event, this.controls.canvas, gridSize);
    if (!cell) return;
    event.preventDefault();
    this.showCell(cell);
    if (this.controls.tool.value === 'eyedropper') {
      this.sampleAtGridCell(cell);
      return;
    }
    this.controls.canvas.setPointerCapture(event.pointerId);
    this.gesture = {
      id: event.pointerId,
      start: cell,
      end: cell,
      cells: new Map([[cell.join(','), cell]]),
    };
  }

  pointerMove(event) {
    const gridSize = this.displayedGridSize();
    if (!gridSize) return;
    const cell = mapPointerCell(event, this.controls.canvas, gridSize);
    if (!cell) return;
    this.hoverCell = cell;
    this.showCell(cell);
    if (!this.gesture || this.gesture.id !== event.pointerId) {
      this.redrawCurrent();
      return;
    }
    this.gesture.end = cell;
    // Capture visited cells only. Flood fill, rectangles and stamps are server operations.
    const tool = this.controls.tool.value;
    if (tool === 'paint' || tool === 'erase') {
      if (this.gesture.cells.size >= MAX_DRAFT_EDITS && !this.gesture.cells.has(cell.join(',')))
        this.gesture.overflow = true;
      else this.gesture.cells.set(cell.join(','), cell);
    }
    this.redrawCurrent();
  }

  pointerUp(event) {
    const gesture = this.gesture;
    if (!gesture || gesture.id !== event.pointerId) return;
    this.gesture = null;
    this.controls.canvas.releasePointerCapture(event.pointerId);
    if (gesture.overflow) {
      this.run(async () => {
        throw new Error(
          `A paint stroke supports ${MAX_DRAFT_EDITS} visited cells. Use a rectangle or fill for larger regions.`,
        );
      });
      return;
    }
    const tool = this.controls.tool.value;
    if (tool === 'paint' || tool === 'erase') {
      this.run(async () => {
        const edits = buildTileStrokeBatch({
          mode: tool,
          tile: this.selectedTile(),
          cells: [...gesture.cells.values()],
          brushSize: this.brushSize(),
          bounds: this.displayedGridSize(),
          maxEdits: MAX_DRAFT_EDITS,
        });
        await this.appendEdits(edits);
      });
      return;
    }
    const edits = [this.editAt(gesture.start, gesture.end)];
    this.run(() => this.appendEdits(edits));
  }

  showCell([x, y]) {
    this.controls.x.value = x;
    this.controls.y.value = y;
    let name = null;
    if (this.displayedKind === 'chunked') {
      const chunkKey = this.activeChunkKey || Object.keys(this.displayed.chunks || {})[0];
      const [cw] = this.displayed.chunk_size;
      name = chunkKey ? this.displayed.chunks?.[chunkKey]?.[y * cw + x] : null;
    } else {
      name = this.displayed.cells[y * this.displayed.size[0] + x];
    }
    const tile = this.displayed.tileset.tiles[name];
    this.controls.cell.textContent = `Cell ${x}, ${y}: ${name || 'empty'}${tile?.solid ? ' · solid' : ''}${tile?.tags?.length ? ` · ${tile.tags.join(', ')}` : ''}`;
  }

  async preview() {
    this.invalidate();
    const epoch = this.epoch;
    const context = this.context();
    if (!matchesContentObservation(this.sourceObservation, context))
      throw new Error(
        'The map draft belongs to an older scene observation. Refresh and reconsider the edit.',
      );
    const parsedCandidate = JSON.parse(this.controls.candidate.value);
    if (this.displayedKind === 'chunked') {
      this.controls.operations.textContent = 'Chunked candidate edit (single guarded commit).';
      this.controls.status.textContent = 'Preparing chunked level map…';
      const report = await this.api('/api/tiles', {
        action: 'chunk_prepare',
        scene: context.path,
        map: this.controls.map.value,
        document_revision: this.sourceObservation.document_revision,
        validation_catalog: this.sourceObservation.validation_catalog,
        candidate: parsedCandidate,
      });
      if (epoch !== this.epoch) return;
      if (!matchesContentObservation(report, this.context())) {
        this.controls.status.textContent =
          'The scene changed during preparation. Refresh before applying.';
        return;
      }
      const chunked = report.candidate_component[CHUNKED_LEVEL_MAP];
      if (chunked.tileset.texture !== this.atlasId) {
        const atlas = await this.loadImage(chunked.tileset.texture);
        if (epoch !== this.epoch) {
          atlas.close?.();
          return;
        }
        this.atlas?.close?.();
        this.atlas = atlas;
        this.atlasId = chunked.tileset.texture;
      }
      if (!matchesContentObservation(report, this.context())) return;
      this.displayed = chunked;
      this.lastTilemap = null;
      const chunkKeys = Object.keys(chunked.chunks || {}).sort();
      if (!this.activeChunkKey || !chunked.chunks?.[this.activeChunkKey]) {
        this.activeChunkKey = chunkKeys[0] || null;
      }
      if (this.controls.chunk) {
        populateOptions(
          this.root,
          this.controls.chunk,
          chunkKeys.map((key) => [key, `Chunk ${key}`]),
          this.activeChunkKey,
        );
        this.controls.chunk.disabled = chunkKeys.length === 0;
      }
      if (this.controls.layer) this.controls.layer.value = String(chunked.layer ?? 0);
      this.renderPalette(chunked);
      this.drawChunkedPreview();
      this.report = report;
      this.controls.apply.disabled = report.operations.length === 0;
      this.controls.status.textContent = `Chunked ${chunked.chunk_size[0]} × ${chunked.chunk_size[1]} · layer ${chunked.layer ?? 0} · ${JSON.stringify(report.summary)}. Apply records one undoable scene edit.`;
      return;
    }
    this.controls.operations.textContent = this.edits.length
      ? JSON.stringify(this.edits, null, 2)
      : 'No draft edits.';
    this.controls.status.textContent = 'Preparing tiles, collision and semantic tags…';
    const report = await this.api('/api/tiles', {
      action: 'prepare',
      scene: context.path,
      map: this.controls.map.value,
      document_revision: this.sourceObservation.document_revision,
      validation_catalog: this.sourceObservation.validation_catalog,
      candidate: parsedCandidate,
      edits: structuredClone(this.edits),
    });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed during preparation. Refresh before applying.';
      return;
    }
    const map = report.candidate_component[LEVEL_MAP];
    if (map.tileset.texture !== this.atlasId) {
      const atlas = await this.loadImage(map.tileset.texture);
      if (epoch !== this.epoch) {
        atlas.close?.();
        return;
      }
      this.atlas?.close?.();
      this.atlas = atlas;
      this.atlasId = map.tileset.texture;
    }
    if (!matchesContentObservation(report, this.context())) return;
    this.displayed = map;
    if (this.controls.layer) this.controls.layer.value = String(map.layer ?? 0);
    this.renderPalette(map);
    this.lastTilemap = report.preview.scene.entities[report.entity].components['engine.tilemap@1'];
    this.drawMap(this.lastTilemap);
    this.report = report;
    this.controls.apply.disabled = report.operations.length === 0;
    this.controls.status.textContent = `${map.size[0]} × ${map.size[1]} cells · layer ${map.layer ?? 0} · ${this.edits.length} draft operations · ${JSON.stringify(report.summary)}. Apply records one undoable scene edit.`;
  }

  renderPalette(map) {
    const entries = tileEntriesWithIndices(map.tileset);
    const previous = this.controls.tile.value;
    populateOptions(
      this.root,
      this.controls.tile,
      [
        ['', 'Erase / empty'],
        ...entries.map(({ index, name, tile }) => [
          name,
          `#${index} ${name}${tile.solid ? ' · solid' : ''}${tile.tags?.length ? ` · ${tile.tags.join(', ')}` : ''}`,
        ]),
      ],
      previous,
    );
    populateOptions(
      this.root,
      this.controls.stamp,
      Object.keys(map.stamps || {}).map((name) => [name, name]),
      this.controls.stamp.value,
    );
    this.controls.palette.replaceChildren(
      ...entries.map(({ index, name, tile }) => {
        const button = this.root.ownerDocument.createElement('button');
        button.type = 'button';
        button.dataset.tileName = name;
        button.title = `#${index} ${name} (frame ${tile.frame})${tile.solid ? ' · solid' : ''}${tile.tags?.length ? ` · ${tile.tags.join(', ')}` : ''}`;
        button.setAttribute('aria-label', `Paint ${name}`);
        const canvas = this.root.ownerDocument.createElement('canvas');
        canvas.width = 32;
        canvas.height = 32;
        const context = canvas.getContext('2d');
        context.imageSmoothingEnabled = false;
        drawAtlasFrame(
          context,
          this.atlas,
          tile.frame,
          0,
          0,
          32,
          32,
          map.tileset.atlas_columns,
          map.tileset.atlas_rows,
        );
        button.append(canvas, this.root.ownerDocument.createTextNode(`#${index} ${name}`));
        button.addEventListener('click', () => {
          this.controls.tile.value = name;
          if (this.controls.tool.value === 'erase' || this.controls.tool.value === 'eyedropper') {
            this.controls.tool.value = 'paint';
            this.syncBrushModeUi();
          }
          this.syncPaletteHighlight();
        });
        return button;
      }),
    );
    this.syncPaletteHighlight();
  }

  redrawCurrent() {
    if (this.displayedKind === 'chunked') {
      this.drawChunkedPreview();
    } else if (this.lastTilemap) {
      this.drawMap(this.lastTilemap);
    }
  }

  drawChunkedPreview() {
    if (!this.displayed) return;
    const chunkKey = this.activeChunkKey || Object.keys(this.displayed.chunks || {})[0];
    const [columns, rows] = this.displayed.chunk_size;
    const cells = chunkKey ? this.displayed.chunks?.[chunkKey] || [] : [];
    const tiles = cells.map((name) =>
      name && this.displayed.tileset.tiles[name] ? this.displayed.tileset.tiles[name].frame : null,
    );
    this.drawGrid(
      columns,
      rows,
      tiles,
      this.displayed.tileset.atlas_columns,
      this.displayed.tileset.atlas_rows,
      this.displayed.filter,
    );
  }

  drawMap(tilemap) {
    const [columns, rows] = this.displayed.size;
    this.drawGrid(
      columns,
      rows,
      tilemap.tiles,
      tilemap.atlas_columns,
      tilemap.atlas_rows,
      tilemap.filter,
    );
  }

  drawGrid(columns, rows, tiles, atlasColumns, atlasRows, filter) {
    const canvas = this.controls.canvas;
    canvas.width = columns * CELL_PIXELS;
    canvas.height = rows * CELL_PIXELS;
    const context = canvas.getContext('2d');
    context.imageSmoothingEnabled = filter === 'linear';
    context.fillStyle = '#121820';
    context.fillRect(0, 0, canvas.width, canvas.height);
    tiles.forEach((frame, index) => {
      if (frame === null || frame === undefined) return;
      drawAtlasFrame(
        context,
        this.atlas,
        frame,
        (index % columns) * CELL_PIXELS,
        Math.floor(index / columns) * CELL_PIXELS,
        CELL_PIXELS,
        CELL_PIXELS,
        atlasColumns,
        atlasRows,
      );
    });
    context.strokeStyle = '#7d91a344';
    context.lineWidth = 1;
    context.beginPath();
    for (let x = 0; x <= columns; x++) {
      context.moveTo(x * CELL_PIXELS + 0.5, 0);
      context.lineTo(x * CELL_PIXELS + 0.5, canvas.height);
    }
    for (let y = 0; y <= rows; y++) {
      context.moveTo(0, y * CELL_PIXELS + 0.5);
      context.lineTo(canvas.width, y * CELL_PIXELS + 0.5);
    }
    context.stroke();
    if (this.hoverCell) {
      const tool = this.controls.tool?.value || 'paint';
      const footprint =
        tool === 'paint' || tool === 'erase'
          ? expandBrushCells(this.hoverCell, this.brushSize(), [columns, rows])
          : [this.hoverCell];
      context.strokeStyle =
        tool === 'erase' ? '#f87171cc' : tool === 'eyedropper' ? '#fbbf24cc' : '#38bdf8cc';
      context.lineWidth = 2;
      for (const [fx, fy] of footprint) {
        context.strokeRect(
          fx * CELL_PIXELS + 1,
          fy * CELL_PIXELS + 1,
          CELL_PIXELS - 2,
          CELL_PIXELS - 2,
        );
      }
    }
  }

  async apply() {
    const report = this.report;
    if (this.publishing) return;
    if (!matchesContentObservation(report, this.context())) {
      this.invalidate();
      throw new Error('Tile preview is stale. Refresh and prepare the draft before applying.');
    }
    if (!report.operations.length) throw new Error('This preview has no source changes to apply.');
    this.publishing = true;
    this.controls.apply.disabled = true;
    try {
      await this.publish(report);
      await this.refresh();
    } finally {
      this.publishing = false;
    }
  }

  observation() {
    return {
      report: this.report,
      edits: structuredClone(this.edits),
      brush: this.brushState(),
      viewport_brush: this.viewportBrushActive,
      can_apply: Boolean(
        !this.publishing &&
        this.report?.operations.length &&
        matchesContentObservation(this.report, this.context()),
      ),
    };
  }
}
