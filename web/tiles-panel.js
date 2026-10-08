// Brushes produce requests; Rust owns tile edits, collision derivation and validation.
import {
  contentControls,
  drawAtlasFrame,
  loadAtlasImage,
  mapPointerCell,
  matchesContentObservation,
  populateOptions,
} from './content2d-preview.js';

const LEVEL_MAP = 'engine.level_map@1';
const MAX_DRAFT_EDITS = 256;
const CELL_PIXELS = 28;

export class TilesPanel {
  constructor({ root, api, context, publish, onError, loadImage = loadAtlasImage }) {
    Object.assign(this, { root, api, context, publish, onError, loadImage });
    this.controls = contentControls(root, 'tile');
    this.epoch = 0;
    this.report = null;
    this.sourceObservation = null;
    this.authored = new Map();
    this.edits = [];
    this.displayed = null;
    this.atlas = null;
    this.atlasId = null;
    this.gesture = null;
    this.publishing = false;
    this.controls.refresh.addEventListener('click', () => this.run(() => this.refresh()));
    this.controls.map.addEventListener('change', () => this.select());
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
    this.controls.canvas.addEventListener('pointercancel', () => {
      this.gesture = null;
    });
    this.controls.canvas.addEventListener('lostpointercapture', () => {
      this.gesture = null;
    });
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
    const maps = [...report.maps];
    const selection = context.selectedEntity;
    const components = selection?.components || {};
    if (
      components['engine.transform3d@1'] &&
      Object.keys(components).every((key) =>
        ['engine.transform3d@1', 'engine.presentation@1'].includes(key),
      )
    ) {
      maps.push({ id: context.selected, label: `${selection.label} (new map)`, component: null });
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
    this.gesture = null;
    const source = this.authored.get(this.controls.map.value);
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
    for (const name of ['preview', 'add', 'back', 'clear']) this.controls[name].disabled = !source;
    this.controls.palette.replaceChildren();
    this.controls.operations.textContent = 'No draft edits.';
    const canvas = this.controls.canvas;
    canvas.getContext('2d')?.clearRect(0, 0, canvas.width, canvas.height);
    this.controls.status.textContent = source
      ? 'Preview the map to load its tile palette. Painting is a draft until you apply it.'
      : 'To create a map, select an empty transformed entity and refresh maps. Import a texture in Assets, then edit the map definition and prepare it.';
  }

  selectedTile() {
    return this.controls.tile.value || null;
  }

  editAt(cell, end = cell) {
    const tile = this.selectedTile();
    switch (this.controls.tool.value) {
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
    if (this.edits.length + edits.length > MAX_DRAFT_EDITS)
      throw new Error(
        `A draft supports ${MAX_DRAFT_EDITS} brush operations. Apply or clear it before painting more.`,
      );
    this.edits.push(...edits);
    await this.preview();
  }

  async addFromControls() {
    const cell = [Number(this.controls.x.value), Number(this.controls.y.value)];
    const end = [
      cell[0] + Number(this.controls.width.value) - 1,
      cell[1] + Number(this.controls.height.value) - 1,
    ];
    const edit =
      this.controls.tool.value === 'rectangle'
        ? {
            op: 'rectangle',
            origin: cell,
            size: [Number(this.controls.width.value), Number(this.controls.height.value)],
            tile: this.selectedTile(),
          }
        : this.editAt(cell, end);
    await this.appendEdits([edit]);
  }

  pointerDown(event) {
    if (event.button !== 0 || !this.displayed || this.publishing) return;
    const cell = mapPointerCell(event, this.controls.canvas, this.displayed.size);
    if (!cell) return;
    event.preventDefault();
    this.controls.canvas.setPointerCapture(event.pointerId);
    this.gesture = {
      id: event.pointerId,
      start: cell,
      end: cell,
      cells: new Map([[cell.join(','), cell]]),
    };
    this.showCell(cell);
  }

  pointerMove(event) {
    if (!this.displayed) return;
    const cell = mapPointerCell(event, this.controls.canvas, this.displayed.size);
    if (!cell) return;
    this.showCell(cell);
    if (!this.gesture || this.gesture.id !== event.pointerId) return;
    this.gesture.end = cell;
    // Capture visited cells only. Flood fill, rectangles and stamps are server operations.
    if (this.controls.tool.value === 'paint') {
      if (this.gesture.cells.size >= MAX_DRAFT_EDITS && !this.gesture.cells.has(cell.join(',')))
        this.gesture.overflow = true;
      else this.gesture.cells.set(cell.join(','), cell);
    }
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
    const edits =
      this.controls.tool.value === 'paint'
        ? [...gesture.cells.values()].map((cell) => this.editAt(cell))
        : [this.editAt(gesture.start, gesture.end)];
    this.run(() => this.appendEdits(edits));
  }

  showCell([x, y]) {
    this.controls.x.value = x;
    this.controls.y.value = y;
    const name = this.displayed.cells[y * this.displayed.size[0] + x];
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
      candidate: JSON.parse(this.controls.candidate.value),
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
    this.renderPalette(map);
    this.drawMap(report.preview.scene.entities[report.entity].components['engine.tilemap@1']);
    this.report = report;
    this.controls.apply.disabled = report.operations.length === 0;
    this.controls.status.textContent = `${map.size[0]} × ${map.size[1]} cells · ${this.edits.length} draft operations · ${JSON.stringify(report.summary)}. Apply records one undoable scene edit.`;
  }

  renderPalette(map) {
    const tiles = Object.entries(map.tileset.tiles);
    const previous = this.controls.tile.value;
    populateOptions(
      this.root,
      this.controls.tile,
      [
        ['', 'Erase / empty'],
        ...tiles.map(([name, tile]) => [
          name,
          `${name}${tile.solid ? ' · solid' : ''}${tile.tags?.length ? ` · ${tile.tags.join(', ')}` : ''}`,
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
      ...tiles.map(([name, tile]) => {
        const button = this.root.ownerDocument.createElement('button');
        button.type = 'button';
        button.title = `${name}${tile.solid ? ' · solid' : ''}${tile.tags?.length ? ` · ${tile.tags.join(', ')}` : ''}`;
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
        button.append(canvas, this.root.ownerDocument.createTextNode(name));
        button.addEventListener('click', () => {
          this.controls.tile.value = name;
        });
        return button;
      }),
    );
  }

  drawMap(tilemap) {
    const canvas = this.controls.canvas;
    const [columns, rows] = this.displayed.size;
    canvas.width = columns * CELL_PIXELS;
    canvas.height = rows * CELL_PIXELS;
    const context = canvas.getContext('2d');
    context.imageSmoothingEnabled = tilemap.filter === 'linear';
    context.fillStyle = '#121820';
    context.fillRect(0, 0, canvas.width, canvas.height);
    tilemap.tiles.forEach((frame, index) => {
      if (frame === null) return;
      drawAtlasFrame(
        context,
        this.atlas,
        frame,
        (index % columns) * CELL_PIXELS,
        Math.floor(index / columns) * CELL_PIXELS,
        CELL_PIXELS,
        CELL_PIXELS,
        tilemap.atlas_columns,
        tilemap.atlas_rows,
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
      can_apply: Boolean(
        !this.publishing &&
        this.report?.operations.length &&
        matchesContentObservation(this.report, this.context()),
      ),
    };
  }
}
