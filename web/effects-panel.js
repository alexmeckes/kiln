// Studio is a client of Project.effects. It never implements particle simulation.
import { loadAssetBytes } from './player-runtime.js';
const EMITTER = 'engine.particle_emitter@1';

export function matchesEffectObservation(report, context) {
  return Boolean(
    report &&
    context &&
    report.path === context.path &&
    report.document_id === context.documentId &&
    report.document_revision === context.revision &&
    report.validation_catalog === context.catalog,
  );
}

export class EffectsPanel {
  constructor({ root, api, context, createRenderer, publish, onError }) {
    Object.assign(this, { root, api, context, createRenderer, publish, onError });
    this.controls = Object.fromEntries(
      [...root.querySelectorAll('[data-effect]')].map((element) => [
        element.dataset.effect,
        element,
      ]),
    );
    this.epoch = 0;
    this.report = null;
    this.renderer = null;
    this.rendererPromise = null;
    this.authored = new Map();
    this.sourceObservation = null;
    this.importedTexture = null;
    this.controls.refresh.addEventListener('click', () => this.refresh().catch(onError));
    this.controls.emitter.addEventListener('change', () => this.select());
    for (const name of ['candidate', 'ticks', 'seed', 'burst'])
      this.controls[name].addEventListener('input', () => this.invalidate());
    this.controls.preview.addEventListener('click', () => this.preview().catch(onError));
    this.controls.step.addEventListener('click', () => {
      this.controls.ticks.value = Math.min(600, Number(this.controls.ticks.value) + 1);
      this.invalidate();
      this.preview().catch(onError);
    });
    this.controls.restart.addEventListener('click', () => {
      this.controls.ticks.value = 0;
      this.invalidate();
      this.preview().catch(onError);
    });
    this.controls.apply.addEventListener('click', () => this.apply().catch(onError));
  }

  invalidate() {
    this.epoch++;
    this.report = null;
    this.controls.apply.disabled = true;
  }

  async refresh() {
    this.invalidate();
    const epoch = this.epoch,
      context = this.context();
    if (!context.connected) throw new Error('Effect preview requires the project service.');
    this.controls.status.textContent = 'Reading authored emitters…';
    const report = await this.api('/api/effects', { action: 'inspect', scene: context.path });
    if (epoch !== this.epoch) return;
    if (!matchesEffectObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed. Refresh emitters to use its new revision.';
      return;
    }
    this.sourceObservation = report;
    this.authored = new Map(report.emitters.map((emitter) => [emitter.id, emitter]));
    this.controls.emitter.replaceChildren(
      ...report.emitters.map((emitter) => {
        const option = this.root.ownerDocument.createElement('option');
        option.value = emitter.id;
        option.textContent = emitter.label;
        return option;
      }),
    );
    if (this.authored.has(context.selected)) this.controls.emitter.value = context.selected;
    this.select();
  }

  select() {
    this.invalidate();
    const source = this.authored.get(this.controls.emitter.value);
    this.controls.candidate.value = source ? JSON.stringify(source.component, null, 2) : '';
    this.controls.seed.value = source?.component.seed ?? 1;
    this.controls.burst.value = source?.component.burst || 32;
    this.controls.status.textContent = source
      ? 'Edit a candidate, then preview it. Seed and burst controls affect only this preview.'
      : 'No emitters in this scene. Add engine.particle_emitter@1 in the inspector.';
    this.controls.preview.disabled = !source;
    this.controls.step.disabled = !source;
    this.controls.restart.disabled = !source;
  }

  async preview() {
    this.invalidate();
    const epoch = this.epoch,
      context = this.context();
    if (!matchesEffectObservation(this.sourceObservation, context)) {
      throw new Error(
        'The candidate belongs to an older scene observation. Refresh emitters and reconsider the edit.',
      );
    }
    const emitter = this.controls.emitter.value;
    const request = {
      action: 'preview',
      document_revision: this.sourceObservation.document_revision,
      validation_catalog: this.sourceObservation.validation_catalog,
      scene: context.path,
      emitter,
      ticks: Number(this.controls.ticks.value),
      seed: Number(this.controls.seed.value),
      burst: Number(this.controls.burst.value),
      candidate: JSON.parse(this.controls.candidate.value),
    };
    this.controls.status.textContent = 'Running an isolated fixed-tick preview…';
    const report = await this.api('/api/effects', request);
    if (epoch !== this.epoch) return;
    if (!matchesEffectObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed during preview. Refresh before applying.';
      return;
    }
    this.rendererPromise ||= this.createRenderer(this.controls.canvas);
    const renderer = await this.rendererPromise;
    if (epoch !== this.epoch) return;
    this.renderer = renderer;
    const source = report.preview.scene.entities[emitter].components[EMITTER];
    if (source.texture && source.texture.asset !== this.importedTexture) {
      const id = source.texture.asset;
      const bytes = await loadAssetBytes(id, `/assets/${id}`);
      if (epoch !== this.epoch) return;
      renderer.retain_render_assets(JSON.stringify({ meshes: [], textures: [] }));
      this.importedTexture = null;
      renderer.import_texture(id, new Uint8Array(bytes));
      this.importedTexture = id;
    }
    if (!source.texture) {
      renderer.retain_render_assets(JSON.stringify({ meshes: [], textures: [] }));
      this.importedTexture = null;
    }
    if (!matchesEffectObservation(report, this.context())) return;
    renderer.set_grid(false);
    renderer.set_projection(source.dimension === 'xy' ? '2d' : 'perspective');
    const instances = report.preview.instances;
    const min = [Infinity, Infinity, Infinity],
      max = [-Infinity, -Infinity, -Infinity];
    for (const particle of instances)
      for (let axis = 0; axis < 3; axis++) {
        min[axis] = Math.min(min[axis], particle.position[axis] - particle.size / 2);
        max[axis] = Math.max(max[axis], particle.position[axis] + particle.size / 2);
      }
    // The empty frame has no particle bounds. Use a neutral preview volume.
    renderer.resize(
      this.controls.canvas.clientWidth || 320,
      this.controls.canvas.clientHeight || 180,
    );
    renderer.frame_bounds(
      JSON.stringify(instances.length ? min : [-1, -1, -1]),
      JSON.stringify(instances.length ? max : [1, 1, 1]),
    );
    renderer.draw_particles_preview_json(JSON.stringify(instances));
    this.report = report;
    this.controls.apply.disabled = false;
    const stats = report.preview.state;
    this.controls.status.textContent = `Tick ${report.preview.ticks} · ${instances.length}/${source.capacity} live · peak ${report.preview.peak_live} · emitted ${stats.emitted} · dropped ${stats.dropped} · expired ${stats.expired}`;
  }

  async apply() {
    const report = this.report;
    if (!matchesEffectObservation(report, this.context())) {
      this.invalidate();
      throw new Error('Effect preview is stale. Refresh and preview again before applying.');
    }
    await this.publish(report);
    await this.refresh();
  }

  observation() {
    return {
      report: this.report,
      can_apply: Boolean(this.report && matchesEffectObservation(this.report, this.context())),
      renderer: this.renderer ? JSON.parse(this.renderer.capabilities_json()) : null,
    };
  }
}
