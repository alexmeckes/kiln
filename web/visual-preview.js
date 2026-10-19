// Studio-only transaction boundary. Rust owns field/target validation and layout;
// this host coordinates a synchronous draw/UI submission and original source guards.
export const visualPreviewContract = Object.freeze({
  version: 1,
  max_targets: 32,
  max_request_bytes: 65536,
  ui: ['text', 'color', 'background', 'font_size', 'rect', 'width', 'height'],
  materials: ['color', 'roughness', 'metallic', 'emissive'],
  semantics: 'Complete replacement; null overrides reverts. Never saved or authored.',
});

export class VisualPreview {
  constructor({ context, present }) {
    this.context = context;
    this.present = present;
    this.revision = 0;
    this.authoringGuard = null;
    this.owner = null;
  }
  observe() {
    const context = this.context();
    const status = context.simulation?.visual_overrides_json
      ? JSON.parse(context.simulation.visual_overrides_json())
      : { active: false, overrides: null, reason: null };
    return {
      ...status,
      runtime_generation: context.generation,
      preview_revision: this.revision,
      authoring_guard:
        this.owner === context.simulation && status.overrides ? this.authoringGuard : null,
    };
  }
  replace(request) {
    const context = this.context();
    if (!context.ready || !context.simulation)
      throw new Error('Start or restore a Studio playtest before visual preview.');
    if (context.busy) throw new Error('Another authoring or runtime operation is in progress.');
    if (context.recording) throw new Error('Stop the playtest recording before visual preview.');
    if (
      !request ||
      Object.keys(request).some(
        (key) => !['runtime_generation', 'preview_revision', 'overrides'].includes(key),
      ) ||
      !Object.hasOwn(request, 'overrides')
    )
      throw new Error('Expected runtime_generation, preview_revision and overrides.');
    if (
      request.runtime_generation !== context.generation ||
      request.preview_revision !== this.revision
    )
      throw new Error('Stale visual preview observation; inspect again and reconsider the edit.');
    const simulation = context.simulation;
    const previous = JSON.parse(simulation.visual_overrides_json());
    const encoded = request.overrides === null ? null : JSON.stringify(request.overrides);
    if (encoded === null) simulation.clear_visual_overrides();
    else simulation.set_visual_overrides(encoded); // All Rust validation precedes publication.
    try {
      // No await: no input, tick or runtime replacement can interleave with rollback.
      // Scalar materials reuse admitted pipelines/textures; there is no async GPU admission.
      this.present(simulation);
    } catch (error) {
      if (previous.active) simulation.set_visual_overrides(JSON.stringify(previous.overrides));
      else simulation.clear_visual_overrides();
      try {
        this.present(simulation);
      } catch {
        /* Keep the original device failure. */
      }
      throw error;
    }
    this.revision++;
    this.owner = simulation;
    this.authoringGuard = encoded === null ? null : structuredClone(context.authoringGuard);
    return {
      ...this.observe(),
      tick: simulation.current_tick(),
      scope:
        'Canvas submitted and DOM UI updated; no simulation step, authored write or GPU completion claim.',
    };
  }
}
