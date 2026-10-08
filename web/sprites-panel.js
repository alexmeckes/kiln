// Clip clocks and sampled frames come from Project.sprites, never browser timers.
import { loadAssetBytes } from './player-runtime.js';
import {
  contentControls,
  loadAtlasImage,
  matchesContentObservation,
  populateOptions,
} from './content2d-preview.js';

export class SpritesPanel {
  constructor({
    root,
    api,
    context,
    createRenderer,
    createSimulation,
    publish,
    onError,
    loadImage = loadAtlasImage,
  }) {
    Object.assign(this, {
      root,
      api,
      context,
      createRenderer,
      createSimulation,
      publish,
      onError,
      loadImage,
    });
    this.controls = contentControls(root, 'sprite');
    this.epoch = 0;
    this.report = null;
    this.sourceObservation = null;
    this.authored = new Map();
    this.renderer = null;
    this.rendererPromise = null;
    this.importedTexture = null;
    this.atlas = null;
    this.atlasId = null;
    this.publishing = false;
    this.controls.refresh.addEventListener('click', () => this.run(() => this.refresh()));
    this.controls.entity.addEventListener('change', () => this.select());
    this.controls.candidate.addEventListener('input', () => {
      this.invalidate();
      this.populateClips();
    });
    for (const name of ['clip', 'ticks'])
      this.controls[name].addEventListener('input', () => {
        this.invalidate();
        this.controls.status.textContent = 'Preview again to see the changed clip or tick.';
      });
    this.controls.frame.addEventListener('change', () => this.drawAtlas());
    this.controls.preview.addEventListener('click', () => this.run(() => this.preview()));
    this.controls.step.addEventListener('click', () => {
      this.controls.ticks.value = Math.min(600, Number(this.controls.ticks.value) + 1);
      this.run(() => this.preview());
    });
    this.controls.restart.addEventListener('click', () => {
      this.controls.ticks.value = 0;
      this.run(() => this.preview());
    });
    this.controls.apply.addEventListener('click', () => this.run(() => this.apply()));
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
    if (!context.connected) throw new Error('Sprite authoring requires the project service.');
    this.controls.status.textContent = 'Reading sprite animations…';
    const report = await this.api('/api/sprites', { action: 'inspect', scene: context.path });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent = 'The scene changed. Refresh sprite animations again.';
      return;
    }
    this.sourceObservation = report;
    this.authored = new Map(report.sprites.map((sprite) => [sprite.id, sprite]));
    populateOptions(
      this.root,
      this.controls.entity,
      report.sprites.map((sprite) => [sprite.id, sprite.label]),
      context.selected,
    );
    this.select();
  }

  select() {
    this.invalidate();
    const source = this.authored.get(this.controls.entity.value);
    const candidate =
      source?.component ||
      (source
        ? {
            frames: {
              default: {
                uv_rect: source.sprite.uv_rect || [0, 0, 1, 1],
                pivot: source.sprite.anchor || [0.5, 0.5],
              },
            },
            clips: { idle: { frames: [{ frame: 'default', duration_ticks: 60 }], looped: true } },
            initial_clip: 'idle',
            autoplay: true,
          }
        : null);
    this.controls.candidate.value = candidate ? JSON.stringify(candidate, null, 2) : '';
    this.controls.ticks.value = 0;
    this.atlas?.close?.();
    this.atlas = null;
    this.atlasId = null;
    this.populateClips();
    for (const name of ['preview', 'step', 'restart']) this.controls[name].disabled = !source;
    this.controls.status.textContent = source
      ? 'Choose a clip and preview a fixed tick. Edits apply through the shared scene journal.'
      : 'No sprites in this scene. Add engine.sprite@1 in the inspector to begin.';
    this.clearCanvas(this.controls.canvas);
    this.clearCanvas(this.controls.atlas);
  }

  populateClips() {
    try {
      const source = JSON.parse(this.controls.candidate.value);
      populateOptions(
        this.root,
        this.controls.clip,
        Object.keys(source.clips || {}).map((name) => [name, name]),
        this.controls.clip.value || source.initial_clip,
      );
      populateOptions(
        this.root,
        this.controls.frame,
        Object.keys(source.frames || {}).map((name) => [name, name]),
        this.controls.frame.value,
      );
      this.drawAtlas();
    } catch {
      // Text may be incomplete while typing. Rust validates the next preview request.
    }
  }

  clearCanvas(canvas) {
    // The clip canvas belongs to WebGPU/WebGL; its previous valid frame stays visible.
    if (canvas === this.controls.canvas) return;
    canvas.getContext('2d')?.clearRect(0, 0, canvas.width, canvas.height);
  }

  drawAtlas() {
    const canvas = this.controls.atlas;
    const context = canvas.getContext('2d');
    if (!context || !this.atlas) return;
    canvas.width = 320;
    canvas.height = Math.max(80, Math.min(220, (320 * this.atlas.height) / this.atlas.width));
    context.clearRect(0, 0, canvas.width, canvas.height);
    context.imageSmoothingEnabled = false;
    context.drawImage(this.atlas, 0, 0, canvas.width, canvas.height);
    let frame;
    try {
      frame = JSON.parse(this.controls.candidate.value).frames[this.controls.frame.value];
    } catch {
      return;
    }
    if (!Array.isArray(frame?.uv_rect) || frame.uv_rect.length !== 4) return;
    const [left, top, right, bottom] = frame.uv_rect;
    context.strokeStyle = '#7dd3fc';
    context.lineWidth = 2;
    context.strokeRect(
      left * canvas.width + 1,
      top * canvas.height + 1,
      (right - left) * canvas.width - 2,
      (bottom - top) * canvas.height - 2,
    );
  }

  async preview() {
    this.invalidate();
    const epoch = this.epoch;
    const context = this.context();
    if (!matchesContentObservation(this.sourceObservation, context))
      throw new Error(
        'The candidate belongs to an older scene observation. Refresh and reconsider the edit.',
      );
    const report = await this.api('/api/sprites', {
      action: 'preview',
      scene: context.path,
      entity: this.controls.entity.value,
      document_revision: this.sourceObservation.document_revision,
      validation_catalog: this.sourceObservation.validation_catalog,
      candidate: JSON.parse(this.controls.candidate.value),
      clip: this.controls.clip.value,
      ticks: Number(this.controls.ticks.value),
    });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed during preview. Refresh before applying.';
      return;
    }
    this.rendererPromise ||= this.createRenderer(this.controls.canvas);
    const renderer = await this.rendererPromise;
    if (epoch !== this.epoch) return;
    this.renderer = renderer;
    const sprite = report.preview.scene.entities[report.entity].components['engine.sprite@1'];
    if (sprite.texture !== this.importedTexture) {
      const bytes = await loadAssetBytes(sprite.texture, `/assets/${sprite.texture}`);
      if (epoch !== this.epoch) return;
      renderer.retain_render_assets(JSON.stringify({ meshes: [], textures: [] }));
      this.importedTexture = null;
      renderer.import_texture(sprite.texture, new Uint8Array(bytes));
      this.importedTexture = sprite.texture;
    }
    if (sprite.texture !== this.atlasId) {
      const image = await this.loadImage(sprite.texture);
      if (epoch !== this.epoch) {
        image.close?.();
        return;
      }
      this.atlas?.close?.();
      this.atlas = image;
      this.atlasId = sprite.texture;
    }
    if (!matchesContentObservation(report, this.context())) return;
    // Rust returns a sampled static scene without startup systems or animation ownership.
    const simulation = this.createSimulation(report.preview.scene);
    try {
      renderer.set_grid(false);
      renderer.set_projection('2d');
      renderer.resize(
        this.controls.canvas.clientWidth || 320,
        this.controls.canvas.clientHeight || 200,
      );
      renderer.frame_scene(simulation);
      renderer.draw(simulation);
    } finally {
      simulation.free();
    }
    this.drawAtlas();
    this.report = report;
    this.controls.apply.disabled = false;
    this.controls.status.textContent = `Tick ${report.preview.ticks} · ${JSON.stringify(report.preview.state)}`;
  }

  async apply() {
    const report = this.report;
    if (this.publishing) return;
    if (!matchesContentObservation(report, this.context())) {
      this.invalidate();
      throw new Error('Sprite preview is stale. Refresh and preview before applying.');
    }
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
      can_apply: Boolean(
        !this.publishing && matchesContentObservation(this.report, this.context()),
      ),
      renderer: this.renderer ? JSON.parse(this.renderer.capabilities_json()) : null,
    };
  }
}
