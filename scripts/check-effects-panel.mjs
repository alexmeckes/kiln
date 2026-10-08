import assert from 'node:assert/strict';
import { EffectsPanel, matchesEffectObservation } from '../web/effects-panel.js';

const guard = {
  path: 'scene.json',
  documentId: 'scene',
  revision: 'first',
  catalog: 'schema',
  connected: true,
  selected: 'emitter',
};
const report = {
  path: 'scene.json',
  document_id: 'scene',
  document_revision: 'first',
  validation_catalog: 'schema',
  entity: 'emitter',
  candidate_component: { 'engine.particle_emitter@1': { seed: 1 } },
  preview: {
    scene: {
      entities: {
        emitter: { components: { 'engine.particle_emitter@1': { dimension: 'xy', capacity: 8 } } },
      },
    },
    state: { emitted: 3, dropped: 0, expired: 0 },
    ticks: 12,
    peak_live: 3,
    instances: [],
  },
};
assert(matchesEffectObservation(report, guard));
for (const key of ['path', 'documentId', 'revision', 'catalog'])
  assert(!matchesEffectObservation(report, { ...guard, [key]: 'changed' }));

function fixture() {
  const controls = Object.fromEntries(
    [
      'refresh',
      'emitter',
      'candidate',
      'ticks',
      'seed',
      'burst',
      'preview',
      'step',
      'restart',
      'apply',
      'status',
      'canvas',
    ].map((name) => [
      name,
      { dataset: { effect: name }, addEventListener() {}, value: '', disabled: true },
    ]),
  );
  controls.emitter.value = 'emitter';
  controls.candidate.value = '{}';
  controls.ticks.value = '12';
  controls.seed.value = '1';
  controls.burst.value = '3';
  let resolveRequest,
    draws = 0,
    writes = 0;
  const context = { ...guard };
  const renderer = {
    retain_render_assets() {},
    set_grid() {},
    set_projection() {},
    resize() {},
    frame_bounds() {},
    draw_particles_preview_json() {
      draws++;
    },
    capabilities_json() {
      return '{}';
    },
  };
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => context,
    api: () =>
      new Promise((resolve) => {
        resolveRequest = resolve;
      }),
    createRenderer: async () => renderer,
    publish: async () => {
      writes++;
    },
    onError: () => {},
  });
  panel.sourceObservation = report;
  return {
    panel,
    controls,
    context,
    resolve: (value) => resolveRequest(value),
    draws: () => draws,
    writes: () => writes,
  };
}
{
  const f = fixture(),
    pending = f.panel.preview();
  f.panel.invalidate(); // New candidate while native preview is still in flight.
  f.resolve(report);
  await pending;
  assert.equal(f.draws(), 0);
  assert.equal(f.panel.observation().can_apply, false);
}
{
  const f = fixture(),
    pending = f.panel.preview();
  f.context.revision = 'second';
  f.resolve(report);
  await pending;
  assert.equal(f.draws(), 0);
  assert.equal(f.panel.observation().can_apply, false);
}
{
  const f = fixture(),
    pending = f.panel.preview();
  f.resolve(report);
  await pending;
  assert.equal(f.draws(), 1);
  assert.equal(f.panel.observation().can_apply, true);
  f.context.catalog = 'new-application';
  await assert.rejects(() => f.panel.apply(), /stale/);
  assert.equal(f.writes(), 0);
}
console.log(
  JSON.stringify({ ok: true, checks: 12, scope: 'effect-preview-guards-and-delayed-responses' }),
);
