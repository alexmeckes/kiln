import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  DEFAULT_LUT_PRESET,
  DEFAULT_TONE_MAPPING,
  EffectsPanel,
  LUT_PRESETS,
  POST_FX_BOUNDS,
  POST_FX_DEFAULTS,
  SHADOW_CASCADE_DEFAULTS,
  SKY_BOUNDS,
  SKY_DEFAULTS,
  SKY_PRESETS,
  TONE_MAPPING_MODES,
  applySkyPreset,
  buildPostFxPatch,
  hexToLinearRgb,
  linearRgbToHex,
  matchesEffectObservation,
  patchEnvironmentSettings,
  patchLutPreset,
  patchShadowCascadeSettings,
  patchSkySettings,
  patchToneMapping,
  readContactShadow,
  readEdgeGlow,
  readFogStartDistance,
  readFogSunScatter,
  readHemisphereAmbient,
  readLutPreset,
  readPostBloomKnee,
  readPostDither,
  readPostFx,
  readPostSharpen,
  readShadowCascadeSettings,
  readSkySettings,
  readSpecularAa,
  readToneMapping,
  validatePostFxValues,
} from '../../web/effects-panel.js';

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

// ---------------------------------------------------------------------------
// Wave 23: Studio 3D Sky Dome & Shadow Cascade Inspector helpers + DOM wiring
// ---------------------------------------------------------------------------
assert.deepEqual(Object.keys(SKY_PRESETS), [
  'daylight',
  'golden_hour',
  'twilight',
  'overcast',
  'starlit_night',
]);
assert.deepEqual(SKY_BOUNDS.sun_disc_size, [0, 15]);
assert.deepEqual(SKY_BOUNDS.sun_disc_intensity, [0, 20]);
assert.deepEqual(SKY_BOUNDS.star_intensity, [0, 4]);
assert.deepEqual(SKY_BOUNDS.shadow_cascades, [1, 2]);
assert.deepEqual(SKY_BOUNDS.cascade_split, [0.1, 0.9]);
assert.deepEqual(SKY_BOUNDS.cascade_blend, [0, 0.5]);
assert.equal(SKY_DEFAULTS.enabled, false);
assert.equal(SHADOW_CASCADE_DEFAULTS.cascades, 1);

// Default read & default omission on patch
assert.deepEqual(readSkySettings({}), {
  enabled: false,
  zenith_color: [0.12, 0.3, 0.68],
  horizon_color: [0.58, 0.76, 0.94],
  ground_color: [0.18, 0.16, 0.14],
  sun_disc_size: 1.5,
  sun_disc_intensity: 4.0,
  cloud_coverage: 0,
  cloud_density: 0.75,
  cloud_speed: 0,
  star_intensity: 0,
});
assert.deepEqual(patchSkySettings({}, SKY_DEFAULTS), {});
assert.deepEqual(
  patchSkySettings({ environment: { fog_density: 0.02, sky: SKY_PRESETS.twilight } }, SKY_DEFAULTS),
  { environment: { fog_density: 0.02 } },
);

// Clamping & preset application preserve sibling environment fields
const clampedSky = patchSkySettings(
  { environment: { ibl_specular: 1.2 } },
  {
    enabled: true,
    zenith_color: [-0.5, 0.5, 2.0],
    horizon_color: [0.2, 0.4, 0.6],
    ground_color: [0.1, 0.1, 0.1],
    sun_disc_size: 99,
    sun_disc_intensity: -5,
  },
);
assert.equal(clampedSky.environment.ibl_specular, 1.2);
assert.deepEqual(clampedSky.environment.sky.zenith_color, [0, 0.5, 1]);
assert.equal(clampedSky.environment.sky.sun_disc_size, 15);
assert.equal(clampedSky.environment.sky.sun_disc_intensity, 0);

for (const presetId of Object.keys(SKY_PRESETS)) {
  const patched = applySkyPreset({ hdr: 'auto' }, presetId);
  assert.equal(patched.hdr, 'auto');
  assert.equal(patched.environment.sky.enabled, true);
  assert.deepEqual(readSkySettings(patched), {
    enabled: true,
    zenith_color: [...SKY_PRESETS[presetId].zenith_color],
    horizon_color: [...SKY_PRESETS[presetId].horizon_color],
    ground_color: [...SKY_PRESETS[presetId].ground_color],
    sun_disc_size: SKY_PRESETS[presetId].sun_disc_size,
    sun_disc_intensity: SKY_PRESETS[presetId].sun_disc_intensity,
    cloud_coverage: SKY_PRESETS[presetId].cloud_coverage ?? 0,
    cloud_density: SKY_PRESETS[presetId].cloud_density ?? 0.75,
    cloud_speed: SKY_PRESETS[presetId].cloud_speed ?? 0,
    star_intensity: SKY_PRESETS[presetId].star_intensity ?? 0,
  });
}
assert.throws(() => applySkyPreset({}, 'mars_storm'), /Unknown sky preset/);

// Linear RGB <-> Hex round-trip
assert.equal(linearRgbToHex([0, 0.5, 1]), '#0080ff');
assert.deepEqual(hexToLinearRgb('#0080ff'), [0, 0.502, 1]);

// Shadow cascades: default omission, clamping, sibling pcf_radius preservation
assert.deepEqual(readShadowCascadeSettings({}), {
  cascades: 1,
  cascade_split: 0.35,
  cascade_blend: 0.1,
});
assert.deepEqual(patchShadowCascadeSettings({}, SHADOW_CASCADE_DEFAULTS), {});
const csmPatched = patchShadowCascadeSettings(
  { environment: { shadow: { pcf_radius: 2.0 } } },
  { cascades: 9, cascade_split: 0.01, cascade_blend: 0.9 },
);
assert.equal(csmPatched.environment.shadow.pcf_radius, 2.0);
assert.equal(csmPatched.environment.shadow.cascades, 2);
assert.equal(csmPatched.environment.shadow.cascade_split, 0.1);
assert.equal(csmPatched.environment.shadow.cascade_blend, 0.5);
const csmReset = patchShadowCascadeSettings(csmPatched, SHADOW_CASCADE_DEFAULTS);
assert.deepEqual(csmReset, { environment: { shadow: { pcf_radius: 2.0 } } });

// buildPostFxPatch composes sky & shadow_cascades cleanly
const combinedPatch = buildPostFxPatch(
  {},
  {
    ibl_specular: 1.2,
    sky: SKY_PRESETS.golden_hour,
    shadow_cascades: { cascades: 2, cascade_split: 0.4, cascade_blend: 0.15 },
  },
);
assert.equal(combinedPatch.environment.ibl_specular, 1.2);
assert.equal(combinedPatch.environment.sky.enabled, true);
assert.equal(combinedPatch.environment.sky.sun_disc_intensity, 7.5);
assert.equal(combinedPatch.environment.shadow.cascades, 2);
assert.equal(combinedPatch.environment.shadow.cascade_split, 0.4);
assert.equal(combinedPatch.environment.shadow.cascade_blend, 0.15);

// EffectsPanel Sky Dome preset + Shadow Cascade DOM wiring
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxReset',
    'fxApply',
    'fxStatus',
    'skyEnabled',
    'skyZenith',
    'skyHorizon',
    'skyGround',
    'skySunSize',
    'skySunIntensity',
    'skyPresetDaylight',
    'skyPresetGoldenHour',
    'skyPresetTwilight',
    'skyPresetOvercast',
    'shadowCascades',
    'shadowCascadeSplit',
    'shadowCascadeBlend',
    'skyStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.skyEnabled.checked, false);
  assert.equal(controls.shadowCascades.value, '1');

  await controls.skyPresetGoldenHour.emit('click');
  assert.equal(controls.skyEnabled.checked, true);
  assert.equal(controls.skySunSize.value, '2.8');
  assert.match(controls.skyStatus.textContent, /Golden Hour/);

  controls.shadowCascades.value = '2';
  controls.shadowCascadeSplit.value = '0.45';
  controls.shadowCascadeBlend.value = '0.2';
  await controls.shadowCascades.emit('change');
  assert.match(controls.skyStatus.textContent, /CSM 2x/);

  await controls.fxApply.emit('click');
  assert.equal(committed.sky.enabled, true);
  assert.equal(committed.sky.sun_disc_intensity, 7.5);
  assert.equal(committed.shadow_cascades.cascades, 2);
  assert.equal(committed.shadow_cascades.cascade_split, 0.45);
  assert.equal(panel.observation().sky_preset, 'golden_hour');

  await controls.fxReset.emit('click');
  assert.equal(controls.skyEnabled.checked, false);
  assert.equal(controls.shadowCascades.value, '1');
}

// ---------------------------------------------------------------------------
// Wave 26: Studio Tone Mapping Selector (AgX / Reinhard / ACES / None)
// ---------------------------------------------------------------------------
assert.equal(DEFAULT_TONE_MAPPING, 'aces');
assert.deepEqual(Object.keys(TONE_MAPPING_MODES), ['aces', 'agx', 'reinhard', 'none']);
for (const mode of Object.values(TONE_MAPPING_MODES)) {
  assert.ok(mode.label.length > 0);
  assert.ok(mode.description.length > 0);
}

// readToneMapping defaults & fallback
assert.equal(readToneMapping({}), 'aces');
assert.equal(readToneMapping({ post: {} }), 'aces');
assert.equal(readToneMapping({ post: { tone_mapping: 'agx' } }), 'agx');
assert.equal(readToneMapping({ post: { tone_mapping: 'reinhard' } }), 'reinhard');
assert.equal(readToneMapping({ post: { tone_mapping: 'none' } }), 'none');
assert.equal(readToneMapping({ post: { tone_mapping: 'invalid_mode' } }), 'aces');

// patchToneMapping: default 'aces' omission, sibling preservation, immutability, error handling
const basePipeline = {
  hdr: 'auto',
  post: { exposure: 1.25, vignette: 0.2 },
  environment: { ibl_specular: 1.1 },
};
assert.deepEqual(patchToneMapping({}, 'aces'), {});
const agxPatched = patchToneMapping(basePipeline, 'agx');
assert.equal(basePipeline.post.tone_mapping, undefined, 'patchToneMapping must not mutate input');
assert.equal(agxPatched.post.tone_mapping, 'agx');
assert.equal(agxPatched.post.exposure, 1.25);
assert.equal(agxPatched.post.vignette, 0.2);
assert.equal(agxPatched.environment.ibl_specular, 1.1);

const reinhardPatched = patchToneMapping(agxPatched, 'reinhard');
assert.equal(reinhardPatched.post.tone_mapping, 'reinhard');
const nonePatched = patchToneMapping(reinhardPatched, 'none');
assert.equal(nonePatched.post.tone_mapping, 'none');
const resetToAces = patchToneMapping(nonePatched, 'aces');
assert.equal(resetToAces.post.tone_mapping, undefined);
assert.equal(resetToAces.post.exposure, 1.25);
assert.deepEqual(patchToneMapping({ post: { tone_mapping: 'agx' } }, 'aces'), {});
assert.throws(() => patchToneMapping({}, 'filmic_v99'), /Unknown tone mapping mode/);

// buildPostFxPatch integration with tone_mapping
const postFxWithAgx = buildPostFxPatch(
  { post: { exposure: 1.1 } },
  { vignette: 0.25, tone_mapping: 'agx' },
);
assert.equal(postFxWithAgx.post.tone_mapping, 'agx');
assert.equal(postFxWithAgx.post.vignette, 0.25);
assert.equal(postFxWithAgx.post.exposure, 1.1);
const postFxResetAces = buildPostFxPatch(postFxWithAgx, { vignette: 0.25, tone_mapping: 'aces' });
assert.equal(postFxResetAces.post.tone_mapping, undefined);
assert.equal(postFxResetAces.post.vignette, 0.25);

// EffectsPanel DOM sync, change, commit & reset for fxToneMapping
{
  const listeners = new Map();
  const makeCtrl = (name) => {
    const children = [];
    return {
      dataset: { effect: name },
      value: '',
      checked: false,
      disabled: false,
      textContent: '',
      innerHTML: '',
      children,
      append(...nodes) {
        children.push(...nodes);
      },
      addEventListener(type, fn) {
        if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
        listeners.get(`${name}:${type}`).push(fn);
      },
      async emit(type) {
        for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
      },
    };
  };
  const names = [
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
    'fxToneMapping',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: {
      ownerDocument: { createElement: () => ({ value: '', textContent: '' }) },
      querySelectorAll: () => Object.values(controls),
    },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxToneMapping.children.length, 4);
  assert.equal(controls.fxToneMapping.value, 'aces');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': { post: { tone_mapping: 'agx' } },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxToneMapping.value, 'agx');
  assert.match(controls.fxStatus.textContent, /Tone AGX/);

  controls.fxToneMapping.value = 'reinhard';
  await controls.fxToneMapping.emit('change');
  assert.match(controls.fxStatus.textContent, /Tone REINHARD/);

  await controls.fxApply.emit('click');
  assert.equal(committed.tone_mapping, 'reinhard');
  assert.equal(panel.observation().tone_mapping, 'reinhard');

  await controls.fxReset.emit('click');
  assert.equal(controls.fxToneMapping.value, 'aces');
  assert.match(controls.fxStatus.textContent, /Tone ACES/);
}

// Verify web/index.html Tone Mapping selector markers
const indexHtml = readFileSync(new URL('../../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'data-effect="fxToneMapping"',
  'value="aces"',
  'value="agx"',
  'value="reinhard"',
  'value="none"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 26 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 30: Studio Aerial-Perspective Fog Sun-Scatter Control (fxFogSunScatter)
// ---------------------------------------------------------------------------
assert.deepEqual(POST_FX_BOUNDS.fog_sun_scatter, [0, 2.0]);
assert.equal(POST_FX_DEFAULTS.fog.sun_scatter, 0);

// readFogSunScatter / readPostFx defaults & clamping to [0, 2.0]
assert.equal(readFogSunScatter({}), 0);
assert.equal(readFogSunScatter({ environment: { fog: { sun_scatter: 1.25 } } }), 1.25);
assert.equal(readFogSunScatter({ environment: { fog: { sun_scatter: -0.5 } } }), 0);
assert.equal(readFogSunScatter({ environment: { fog: { sun_scatter: 9.5 } } }), 2.0);
assert.equal(readFogSunScatter({ environment: { fog: { sun_scatter: Number.NaN } } }), 0);
assert.equal(readPostFx({ environment: { fog: { sun_scatter: 4.0 } } }).fog.sun_scatter, 2.0);
assert.equal(readPostFx({}).fog.sun_scatter, 0);

// Validation bounds enforcement
assert.equal(validatePostFxValues({ fog: { sun_scatter: 0 } }).ok, true);
assert.equal(validatePostFxValues({ fog: { sun_scatter: 2.0 } }).ok, true);
assert.equal(validatePostFxValues({ fog: { sun_scatter: -0.01 } }).ok, false);
assert.equal(validatePostFxValues({ fog: { sun_scatter: 2.01 } }).ok, false);
assert.equal(validatePostFxValues({ fog: { sun_scatter: Number.NaN } }).ok, false);

// Default 0 omission & non-zero patch serialization
const scatterZeroPatch = buildPostFxPatch(
  { environment: { fog_density: 0.02 } },
  { fog: { height_falloff: 0.3, base_height: 1.0, sun_scatter: 0 } },
);
assert.equal(scatterZeroPatch.environment.fog.height_falloff, 0.3);
assert.equal(scatterZeroPatch.environment.fog.base_height, 1.0);
assert.equal(
  'sun_scatter' in scatterZeroPatch.environment.fog,
  false,
  'sun_scatter == 0 must be omitted on serialization',
);

const scatterActivePatch = buildPostFxPatch(
  { environment: { fog_density: 0.02 } },
  { fog: { height_falloff: 0.25, base_height: 0, sun_scatter: 1.4 } },
);
assert.equal(scatterActivePatch.environment.fog.sun_scatter, 1.4);
assert.equal(scatterActivePatch.environment.fog_density, 0.02);

// Resetting sun_scatter back to 0 strips sun_scatter (and drops fog when all default)
const scatterClearedOnly = buildPostFxPatch(scatterActivePatch, {
  fog: { height_falloff: 0.25, base_height: 0, sun_scatter: 0 },
});
assert.equal('sun_scatter' in scatterClearedOnly.environment.fog, false);
assert.equal(scatterClearedOnly.environment.fog.height_falloff, 0.25);

const scatterAllReset = buildPostFxPatch(scatterActivePatch, POST_FX_DEFAULTS);
assert.equal(scatterAllReset.environment.fog, undefined);

// EffectsPanel DOM sync, input, apply & reset for fxFogSunScatter
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxFogFalloff',
    'fxFogSunScatter',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxFogSunScatter.value, '0');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              environment: { fog: { height_falloff: 0.3, sun_scatter: 1.65 } },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxFogFalloff.value, '0.3');
  assert.equal(controls.fxFogSunScatter.value, '1.65');
  assert.match(controls.fxStatus.textContent, /Sun Scatter 1\.65/);

  controls.fxFogSunScatter.value = '1.25';
  await controls.fxFogSunScatter.emit('input');
  assert.match(controls.fxStatus.textContent, /Sun Scatter 1\.25/);

  await controls.fxApply.emit('click');
  assert.equal(committed.fog.sun_scatter, 1.25);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxFogSunScatter.value, '0');
  assert.match(controls.fxStatus.textContent, /Sun Scatter 0\.00/);
}

// Verify web/index.html Wave 30 fxFogSunScatter slider markup
assert.ok(
  indexHtml.includes('data-effect="fxFogSunScatter"'),
  'web/index.html missing Wave 30 fxFogSunScatter control',
);

// ---------------------------------------------------------------------------
// Wave 32: Studio CAS-Lite Post Sharpen Slider (#fxSharpen / #fxSharpenVal)
// ---------------------------------------------------------------------------
assert.deepEqual(POST_FX_BOUNDS.sharpen, [0, 1]);
assert.equal(POST_FX_DEFAULTS.sharpen, 0);

// readPostSharpen / readPostFx defaults & clamping to [0, 1]
assert.equal(readPostSharpen({}), 0);
assert.equal(readPostSharpen({ post: { sharpen: 0.65 } }), 0.65);
assert.equal(readPostSharpen({ post: { sharpen: -0.4 } }), 0);
assert.equal(readPostSharpen({ post: { sharpen: 3.5 } }), 1);
assert.equal(readPostSharpen({ post: { sharpen: Number.NaN } }), 0);
assert.equal(readPostFx({ post: { sharpen: 2.2 } }).sharpen, 1);
assert.equal(readPostFx({}).sharpen, 0);

// Validation bounds enforcement
assert.equal(validatePostFxValues({ sharpen: 0 }).ok, true);
assert.equal(validatePostFxValues({ sharpen: 0.65 }).ok, true);
assert.equal(validatePostFxValues({ sharpen: 1 }).ok, true);
assert.equal(validatePostFxValues({ sharpen: -0.05 }).ok, false);
assert.equal(validatePostFxValues({ sharpen: 1.05 }).ok, false);
assert.equal(validatePostFxValues({ sharpen: Number.NaN }).ok, false);

// Default 0 omission & non-zero patch serialization
const sharpenZeroPatch = buildPostFxPatch({ post: { exposure: 1.05 } }, { sharpen: 0 });
assert.equal(
  'sharpen' in sharpenZeroPatch.post,
  false,
  'sharpen == 0 must be omitted on serialization',
);
assert.equal(sharpenZeroPatch.post.exposure, 1.05);

const sharpenActivePatch = buildPostFxPatch({ post: { exposure: 1.05 } }, { sharpen: 0.65 });
assert.equal(sharpenActivePatch.post.sharpen, 0.65);
assert.equal(sharpenActivePatch.post.exposure, 1.05);

const sharpenResetPatch = buildPostFxPatch(sharpenActivePatch, POST_FX_DEFAULTS);
assert.equal('sharpen' in sharpenResetPatch.post, false);

// EffectsPanel DOM sync, input, apply & reset for fxSharpen / fxSharpenVal
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxSharpen',
    'fxSharpenVal',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxSharpen.value, '0');
  assert.equal(controls.fxSharpenVal.textContent, '0.00');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              post: { sharpen: 0.65 },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxSharpen.value, '0.65');
  assert.equal(controls.fxSharpenVal.textContent, '0.65');
  assert.match(controls.fxStatus.textContent, /Sharpen 0\.65/);

  controls.fxSharpen.value = '0.8';
  await controls.fxSharpen.emit('input');
  assert.equal(controls.fxSharpenVal.textContent, '0.80');
  assert.match(controls.fxStatus.textContent, /Sharpen 0\.80/);

  await controls.fxApply.emit('click');
  assert.equal(committed.sharpen, 0.8);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxSharpen.value, '0');
  assert.equal(controls.fxSharpenVal.textContent, '0.00');
  assert.match(controls.fxStatus.textContent, /Sharpen 0\.00/);
}

// Verify web/index.html Wave 32 #fxSharpen & #fxSharpenVal slider markup
for (const marker of ['id="fxSharpen"', 'data-effect="fxSharpen"', 'id="fxSharpenVal"']) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 32 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 33: Studio 8-Bit IGN Triangular-PDF Debanding Toggle (#fxDither)
// ---------------------------------------------------------------------------
assert.equal(POST_FX_DEFAULTS.dither, false);
assert.equal(readPostDither({}), false);
assert.equal(readPostDither({ post: { dither: true } }), true);
assert.equal(readPostDither({ post: { dither: false } }), false);
assert.equal(readPostFx({}).dither, false);
assert.equal(readPostFx({ post: { dither: true } }).dither, true);

assert.equal(validatePostFxValues({ dither: false }).ok, true);
assert.equal(validatePostFxValues({ dither: true }).ok, true);
assert.equal(validatePostFxValues({ dither: 'yes' }).ok, false);

// Default false omission & true serialization + reset stripping
const ditherOffPatch = buildPostFxPatch({ post: { exposure: 1.05 } }, { dither: false });
assert.equal(
  'dither' in ditherOffPatch.post,
  false,
  'dither == false must be omitted on serialization',
);
assert.equal(ditherOffPatch.post.exposure, 1.05);

const ditherOnPatch = buildPostFxPatch({ post: { exposure: 1.05 } }, { dither: true });
assert.equal(ditherOnPatch.post.dither, true);
assert.equal(ditherOnPatch.post.exposure, 1.05);

const ditherResetPatch = buildPostFxPatch(ditherOnPatch, POST_FX_DEFAULTS);
assert.equal('dither' in ditherResetPatch.post, false);

// EffectsPanel DOM sync, change, apply & reset for fxDither
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxDither',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxDither.checked, false);

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              post: { dither: true },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxDither.checked, true);
  assert.match(controls.fxStatus.textContent, /Dither on/);

  controls.fxDither.checked = false;
  await controls.fxDither.emit('change');
  assert.match(controls.fxStatus.textContent, /Dither off/);

  controls.fxDither.checked = true;
  await controls.fxDither.emit('change');
  await controls.fxApply.emit('click');
  assert.equal(committed.dither, true);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxDither.checked, false);
  assert.match(controls.fxStatus.textContent, /Dither off/);
}

// Verify web/index.html Wave 33 #fxDither checkbox markup
for (const marker of ['id="fxDither"', 'data-effect="fxDither"']) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 33 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 34: Studio Soft-Knee HDR Bloom Slider (#fxBloomKnee / #fxBloomKneeVal)
// ---------------------------------------------------------------------------
assert.deepEqual(POST_FX_BOUNDS.bloomKnee, [0, 1]);
assert.equal(POST_FX_DEFAULTS.bloomKnee, 0);

// readPostBloomKnee / readPostFx defaults & clamping to [0, 1]
assert.equal(readPostBloomKnee({}), 0);
assert.equal(readPostBloomKnee({ post: { bloom: { knee: 0.5 } } }), 0.5);
assert.equal(readPostBloomKnee({ post: { bloom: { knee: -0.3 } } }), 0);
assert.equal(readPostBloomKnee({ post: { bloom: { knee: 4.0 } } }), 1);
assert.equal(readPostBloomKnee({ post: { bloom: { knee: Number.NaN } } }), 0);
assert.equal(readPostFx({ post: { bloom: { knee: 2.5 } } }).bloomKnee, 1);
assert.equal(readPostFx({}).bloomKnee, 0);

// Validation bounds enforcement
assert.equal(validatePostFxValues({ bloomKnee: 0 }).ok, true);
assert.equal(validatePostFxValues({ bloomKnee: 0.5 }).ok, true);
assert.equal(validatePostFxValues({ bloomKnee: 1 }).ok, true);
assert.equal(validatePostFxValues({ bloom: { knee: 0.35 } }).ok, true);
assert.equal(validatePostFxValues({ bloomKnee: -0.05 }).ok, false);
assert.equal(validatePostFxValues({ bloomKnee: 1.05 }).ok, false);
assert.equal(validatePostFxValues({ bloomKnee: Number.NaN }).ok, false);

// Default 0 omission & non-zero serialization preserving sibling bloom fields
const kneeZeroPatch = buildPostFxPatch(
  { post: { bloom: { enabled: true, threshold: 1.0, strength: 0.35 } } },
  { bloomKnee: 0 },
);
assert.equal(
  'knee' in kneeZeroPatch.post.bloom,
  false,
  'bloom.knee == 0 must be omitted on serialization',
);
assert.equal(kneeZeroPatch.post.bloom.enabled, true);
assert.equal(kneeZeroPatch.post.bloom.threshold, 1.0);

const kneeActivePatch = buildPostFxPatch(
  { post: { bloom: { enabled: true, threshold: 1.0 } } },
  { bloomKnee: 0.5 },
);
assert.equal(kneeActivePatch.post.bloom.knee, 0.5);
assert.equal(kneeActivePatch.post.bloom.enabled, true);
assert.equal(kneeActivePatch.post.bloom.threshold, 1.0);

// Resetting bloomKnee to 0 strips knee while keeping sibling bloom settings
const kneeResetWithSiblings = buildPostFxPatch(kneeActivePatch, POST_FX_DEFAULTS);
assert.equal('knee' in kneeResetWithSiblings.post.bloom, false);
assert.equal(kneeResetWithSiblings.post.bloom.enabled, true);

// Resetting bloomKnee on a knee-only bloom object drops empty post.bloom
const kneeOnlyReset = buildPostFxPatch({ post: { bloom: { knee: 0.5 } } }, POST_FX_DEFAULTS);
assert.equal(kneeOnlyReset.post.bloom, undefined);

// EffectsPanel DOM sync, input, apply & reset for fxBloomKnee / fxBloomKneeVal
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxBloomKnee',
    'fxBloomKneeVal',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxBloomKnee.value, '0');
  assert.equal(controls.fxBloomKneeVal.textContent, '0.00');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              post: { bloom: { enabled: true, knee: 0.5 } },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxBloomKnee.value, '0.5');
  assert.equal(controls.fxBloomKneeVal.textContent, '0.50');
  assert.match(controls.fxStatus.textContent, /Bloom Knee 0\.50/);

  controls.fxBloomKnee.value = '0.75';
  await controls.fxBloomKnee.emit('input');
  assert.equal(controls.fxBloomKneeVal.textContent, '0.75');
  assert.match(controls.fxStatus.textContent, /Bloom Knee 0\.75/);

  await controls.fxApply.emit('click');
  assert.equal(committed.bloomKnee, 0.75);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxBloomKnee.value, '0');
  assert.equal(controls.fxBloomKneeVal.textContent, '0.00');
  assert.match(controls.fxStatus.textContent, /Bloom Knee 0\.00/);
}

// Verify web/index.html Wave 34 #fxBloomKnee & #fxBloomKneeVal slider markup
for (const marker of ['id="fxBloomKnee"', 'data-effect="fxBloomKnee"', 'id="fxBloomKneeVal"']) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 34 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 39: Studio Procedural 3D Sky Dome Clouds Sliders (#fxSkyCloud*)
// ---------------------------------------------------------------------------
assert.deepEqual(SKY_BOUNDS.cloud_coverage, [0, 1]);
assert.deepEqual(SKY_BOUNDS.cloud_density, [0, 2]);
assert.deepEqual(SKY_BOUNDS.cloud_speed, [0, 2]);
assert.equal(SKY_DEFAULTS.cloud_coverage, 0);
assert.equal(SKY_DEFAULTS.cloud_density, 0.75);
assert.equal(SKY_DEFAULTS.cloud_speed, 0);

// Clamping on readSkySettings
const clampedClouds = readSkySettings({
  environment: {
    sky: {
      enabled: true,
      cloud_coverage: 5.0,
      cloud_density: -1.0,
      cloud_speed: 9.0,
    },
  },
});
assert.equal(clampedClouds.cloud_coverage, 1);
assert.equal(clampedClouds.cloud_density, 0);
assert.equal(clampedClouds.cloud_speed, 2);

// Default omission on patchSkySettings (coverage 0, density 0.75, speed 0 omitted)
const skyEnabledDefaultClouds = patchSkySettings(
  {},
  { enabled: true, cloud_coverage: 0, cloud_density: 0.75, cloud_speed: 0 },
);
assert.equal('cloud_coverage' in skyEnabledDefaultClouds.environment.sky, false);
assert.equal('cloud_density' in skyEnabledDefaultClouds.environment.sky, false);
assert.equal('cloud_speed' in skyEnabledDefaultClouds.environment.sky, false);

// Non-default serialization & clamping
const skyWithClouds = patchSkySettings(
  {},
  { enabled: true, cloud_coverage: 0.55, cloud_density: 1.25, cloud_speed: 0.4 },
);
assert.equal(skyWithClouds.environment.sky.cloud_coverage, 0.55);
assert.equal(skyWithClouds.environment.sky.cloud_density, 1.25);
assert.equal(skyWithClouds.environment.sky.cloud_speed, 0.4);

// Resetting clouds back to defaults strips cloud keys (and removes sky if all default)
const skyCloudsStripped = patchSkySettings(skyWithClouds, {
  cloud_coverage: 0,
  cloud_density: 0.75,
  cloud_speed: 0,
});
assert.equal(skyCloudsStripped.environment.sky.enabled, true);
assert.equal('cloud_coverage' in skyCloudsStripped.environment.sky, false);
assert.equal('cloud_density' in skyCloudsStripped.environment.sky, false);
assert.equal('cloud_speed' in skyCloudsStripped.environment.sky, false);

const skyFullyReset = patchSkySettings(skyWithClouds, SKY_DEFAULTS);
assert.deepEqual(skyFullyReset, {});

// EffectsPanel DOM sync, input, apply & reset for #fxSkyCloud* sliders
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'skyEnabled',
    'fxSkyCloudCoverage',
    'fxSkyCloudCoverageVal',
    'fxSkyCloudDensity',
    'fxSkyCloudDensityVal',
    'fxSkyCloudSpeed',
    'fxSkyCloudSpeedVal',
    'skyStatus',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxSkyCloudCoverage.value, '0');
  assert.equal(controls.fxSkyCloudDensity.value, '0.75');
  assert.equal(controls.fxSkyCloudSpeed.value, '0');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              environment: {
                sky: {
                  enabled: true,
                  cloud_coverage: 0.6,
                  cloud_density: 1.15,
                  cloud_speed: 0.35,
                },
              },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxSkyCloudCoverage.value, '0.6');
  assert.equal(controls.fxSkyCloudCoverageVal.textContent, '0.60');
  assert.equal(controls.fxSkyCloudDensity.value, '1.15');
  assert.equal(controls.fxSkyCloudDensityVal.textContent, '1.15');
  assert.equal(controls.fxSkyCloudSpeed.value, '0.35');
  assert.equal(controls.fxSkyCloudSpeedVal.textContent, '0.35');
  assert.match(controls.skyStatus.textContent, /clouds 60%/);

  controls.fxSkyCloudCoverage.value = '0.45';
  await controls.fxSkyCloudCoverage.emit('input');
  assert.equal(controls.fxSkyCloudCoverageVal.textContent, '0.45');

  await controls.fxApply.emit('click');
  assert.equal(committed.sky.cloud_coverage, 0.45);
  assert.equal(committed.sky.cloud_density, 1.15);
  assert.equal(committed.sky.cloud_speed, 0.35);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxSkyCloudCoverage.value, '0');
  assert.equal(controls.fxSkyCloudDensity.value, '0.75');
  assert.equal(controls.fxSkyCloudSpeed.value, '0');
}

// Verify web/index.html Wave 39 #fxSkyCloud* slider markup
for (const marker of [
  'id="fxSkyCloudCoverage"',
  'id="fxSkyCloudCoverageVal"',
  'id="fxSkyCloudDensity"',
  'id="fxSkyCloudDensityVal"',
  'id="fxSkyCloudSpeed"',
  'id="fxSkyCloudSpeedVal"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 39 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 40: Studio Sky Dome Starfield Slider (#fxSkyStars) & Starlit Night Preset
// ---------------------------------------------------------------------------
assert.deepEqual(SKY_BOUNDS.star_intensity, [0, 4]);
assert.equal(SKY_DEFAULTS.star_intensity, 0);
assert.equal(SKY_PRESETS.starlit_night.star_intensity, 2.2);
assert.equal(SKY_PRESETS.starlit_night.cloud_coverage, 0.25);

// Clamping on readSkySettings
assert.equal(readSkySettings({ environment: { sky: { star_intensity: 9.0 } } }).star_intensity, 4);
assert.equal(readSkySettings({ environment: { sky: { star_intensity: -2.0 } } }).star_intensity, 0);
assert.equal(readSkySettings({ environment: { sky: { starIntensity: 1.8 } } }).star_intensity, 1.8);

// Default omission & non-default serialization + reset stripping
const skyNoStars = patchSkySettings({}, { enabled: true, star_intensity: 0 });
assert.equal('star_intensity' in skyNoStars.environment.sky, false);

const skyWithStars = patchSkySettings({}, { enabled: true, star_intensity: 2.5 });
assert.equal(skyWithStars.environment.sky.star_intensity, 2.5);

const skyStarsStripped = patchSkySettings(skyWithStars, { star_intensity: 0 });
assert.equal(skyStarsStripped.environment.sky.enabled, true);
assert.equal('star_intensity' in skyStarsStripped.environment.sky, false);

// Starlit Night preset serialization & switching back to Daylight resets stars/clouds
const starlitPatched = applySkyPreset({}, 'starlit_night');
assert.equal(starlitPatched.environment.sky.enabled, true);
assert.equal(starlitPatched.environment.sky.star_intensity, 2.2);
assert.equal(starlitPatched.environment.sky.cloud_coverage, 0.25);
const backToDaylight = applySkyPreset(starlitPatched, 'daylight');
assert.equal('star_intensity' in backToDaylight.environment.sky, false);
assert.equal('cloud_coverage' in backToDaylight.environment.sky, false);

// EffectsPanel DOM sync, preset click, input, apply & reset for #fxSkyStars
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'skyEnabled',
    'fxSkyCloudCoverage',
    'fxSkyCloudCoverageVal',
    'fxSkyStars',
    'fxSkyStarsVal',
    'skyPresetStarlitNight',
    'skyStatus',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxSkyStars.value, '0');
  assert.equal(controls.fxSkyStarsVal.textContent, '0.0');

  await controls.skyPresetStarlitNight.emit('click');
  assert.equal(controls.skyEnabled.checked, true);
  assert.equal(controls.fxSkyStars.value, '2.2');
  assert.equal(controls.fxSkyStarsVal.textContent, '2.2');
  assert.equal(controls.fxSkyCloudCoverage.value, '0.25');
  assert.equal(panel.observation().sky_preset, 'starlit_night');

  controls.fxSkyStars.value = '3.4';
  await controls.fxSkyStars.emit('input');
  assert.equal(controls.fxSkyStarsVal.textContent, '3.4');
  assert.match(controls.skyStatus.textContent, /stars 3\.4x/);

  await controls.fxApply.emit('click');
  assert.equal(committed.sky.star_intensity, 3.4);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxSkyStars.value, '0');
  assert.equal(controls.fxSkyStarsVal.textContent, '0.0');
}

// Verify web/index.html Wave 40 #fxSkyStars & Starlit Night preset markup
for (const marker of [
  'id="fxSkyStars"',
  'id="fxSkyStarsVal"',
  'data-effect="skyPresetStarlitNight"',
  'Starlit Night',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 40 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 41: Foreground Fog Start Distance Slider (#fxFogStart)
// ---------------------------------------------------------------------------
assert.deepEqual(POST_FX_BOUNDS.fog_start_distance, [0, 10000]);
assert.equal(POST_FX_DEFAULTS.fog.start_distance, 0);

// readFogStartDistance & readPostFx clamping / defaults
assert.equal(readFogStartDistance({}), 0);
assert.equal(readFogStartDistance({ environment: { fog: { start_distance: 25 } } }), 25);
assert.equal(readFogStartDistance({ environment: { fog: { start_distance: -10 } } }), 0);
assert.equal(readFogStartDistance({ environment: { fog: { start_distance: 99999 } } }), 10000);
assert.equal(readPostFx({ environment: { fog: { start_distance: 42 } } }).fog.start_distance, 42);

// Validation bounds
assert.equal(validatePostFxValues({ fog: { start_distance: 15 } }).ok, true);
assert.equal(validatePostFxValues({ fog: { start_distance: -1 } }).ok, false);
assert.equal(validatePostFxValues({ fog: { start_distance: 10001 } }).ok, false);

// Default omission & non-zero serialization + reset stripping
const fogStartDefaultPatch = buildPostFxPatch({}, { fog: { start_distance: 0 } });
assert.equal(fogStartDefaultPatch.environment, undefined);

const fogStartNonZeroPatch = buildPostFxPatch({}, { fog: { start_distance: 18 } });
assert.equal(fogStartNonZeroPatch.environment.fog.start_distance, 18);

const fogStartZeroWithFalloff = buildPostFxPatch(fogStartNonZeroPatch, {
  fog: { height_falloff: 0.3, start_distance: 0 },
});
assert.equal(fogStartZeroWithFalloff.environment.fog.height_falloff, 0.3);
assert.equal('start_distance' in fogStartZeroWithFalloff.environment.fog, false);

const fogAllReset = buildPostFxPatch(fogStartNonZeroPatch, POST_FX_DEFAULTS);
assert.equal(fogAllReset.environment.fog, undefined);

// EffectsPanel DOM sync, input, apply & reset for #fxFogStart
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxFogStart',
    'fxFogStartVal',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxFogStart.value, '0');
  assert.equal(controls.fxFogStartVal.textContent, '0');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              environment: { fog: { start_distance: 35 } },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxFogStart.value, '35');
  assert.equal(controls.fxFogStartVal.textContent, '35');
  assert.match(controls.fxStatus.textContent, /Fog Start 35/);

  controls.fxFogStart.value = '60';
  await controls.fxFogStart.emit('input');
  assert.equal(controls.fxFogStartVal.textContent, '60');

  await controls.fxApply.emit('click');
  assert.equal(committed.fog.start_distance, 60);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxFogStart.value, '0');
  assert.equal(controls.fxFogStartVal.textContent, '0');
}

// Verify web/index.html Wave 41 #fxFogStart slider markup
for (const marker of ['id="fxFogStart"', 'id="fxFogStartVal"', 'data-effect="fxFogStart"']) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 41 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 43: Color-Grading LUT Preset Selector (#fxLutPreset / post.lut_preset)
// ---------------------------------------------------------------------------
assert.equal(DEFAULT_LUT_PRESET, 'none');
assert.deepEqual(Object.keys(LUT_PRESETS), [
  'none',
  'cinematic_warm',
  'cool_noir',
  'vibrant_arcade',
  'golden_hour',
  'crisp_daylight',
]);
assert.equal(readLutPreset({}), 'none');
assert.equal(readLutPreset({ post: { lut_preset: 'cool_noir' } }), 'cool_noir');
assert.equal(readLutPreset({ post: { lut_preset: 'bogus_lut' } }), 'none');

// Default 'none' omission, non-default serialization, clearing explicit post.lut, reset stripping
assert.deepEqual(patchLutPreset({}, 'none'), {});
const lutPatched = patchLutPreset(
  { post: { exposure: 1.1, lut: { asset: 'abc', size: 16 } } },
  'cinematic_warm',
);
assert.equal(lutPatched.post.lut_preset, 'cinematic_warm');
assert.equal(lutPatched.post.exposure, 1.1);
assert.equal(
  'lut' in lutPatched.post,
  false,
  'selecting lut_preset must clear conflicting post.lut',
);

const lutReset = patchLutPreset(lutPatched, 'none');
assert.equal('lut_preset' in lutReset.post, false);
assert.equal(lutReset.post.exposure, 1.1);
assert.deepEqual(patchLutPreset({ post: { lut_preset: 'golden_hour' } }, 'none'), {});
assert.throws(() => patchLutPreset({}, 'sepia_99'), /Unknown LUT preset/);

const postFxWithLut = buildPostFxPatch({}, { vignette: 0.15, lut_preset: 'vibrant_arcade' });
assert.equal(postFxWithLut.post.lut_preset, 'vibrant_arcade');
const postFxResetLut = buildPostFxPatch(postFxWithLut, { vignette: 0.15, lut_preset: 'none' });
assert.equal('lut_preset' in postFxResetLut.post, false);

// EffectsPanel DOM sync, change, commit & reset for #fxLutPreset
{
  const listeners = new Map();
  const makeCtrl = (name) => {
    const children = [];
    return {
      dataset: { effect: name },
      value: '',
      checked: false,
      disabled: false,
      textContent: '',
      innerHTML: '',
      children,
      append(...nodes) {
        children.push(...nodes);
      },
      addEventListener(type, fn) {
        if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
        listeners.get(`${name}:${type}`).push(fn);
      },
      async emit(type) {
        for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
      },
    };
  };
  const names = [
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
    'fxLutPreset',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: {
      ownerDocument: { createElement: () => ({ value: '', textContent: '' }) },
      querySelectorAll: () => Object.values(controls),
    },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxLutPreset.children.length, 6);
  assert.equal(controls.fxLutPreset.value, 'none');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': { post: { lut_preset: 'crisp_daylight' } },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxLutPreset.value, 'crisp_daylight');
  assert.match(controls.fxStatus.textContent, /LUT crisp_daylight/);

  controls.fxLutPreset.value = 'golden_hour';
  await controls.fxLutPreset.emit('change');
  assert.match(controls.fxStatus.textContent, /LUT golden_hour/);

  await controls.fxApply.emit('click');
  assert.equal(committed.lut_preset, 'golden_hour');
  assert.equal(panel.observation().lut_preset, 'golden_hour');

  await controls.fxReset.emit('click');
  assert.equal(controls.fxLutPreset.value, 'none');
}

// Verify web/index.html Wave 43 #fxLutPreset markup
for (const marker of [
  'id="fxLutPreset"',
  'data-effect="fxLutPreset"',
  'value="cinematic_warm"',
  'value="cool_noir"',
  'value="vibrant_arcade"',
  'value="golden_hour"',
  'value="crisp_daylight"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 43 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 45: Hemisphere Ambient GI & Geometric Specular AA (#fxHemisphereAmbient, #fxSpecularAa)
// ---------------------------------------------------------------------------
assert.deepEqual(POST_FX_BOUNDS.hemisphere_ambient, [0, 1]);
assert.deepEqual(POST_FX_BOUNDS.specular_aa, [0, 1]);
assert.equal(POST_FX_DEFAULTS.hemisphere_ambient, 0);
assert.equal(POST_FX_DEFAULTS.specular_aa, 0);

// Readers & clamping
assert.equal(readHemisphereAmbient({}), 0);
assert.equal(readSpecularAa({}), 0);
assert.equal(readHemisphereAmbient({ environment: { hemisphere_ambient: 0.65 } }), 0.65);
assert.equal(readSpecularAa({ environment: { specular_aa: 0.8 } }), 0.8);
assert.equal(readHemisphereAmbient({ environment: { hemisphere_ambient: 3.5 } }), 1);
assert.equal(readHemisphereAmbient({ environment: { hemisphere_ambient: -0.2 } }), 0);
assert.equal(readSpecularAa({ environment: { specular_aa: 4.0 } }), 1);
assert.equal(readSpecularAa({ environment: { specular_aa: -1.0 } }), 0);
assert.equal(
  readPostFx({ environment: { hemisphere_ambient: 0.5, specular_aa: 0.4 } }).hemisphere_ambient,
  0.5,
);
assert.equal(
  readPostFx({ environment: { hemisphere_ambient: 0.5, specular_aa: 0.4 } }).specular_aa,
  0.4,
);

// Validation bounds
assert.equal(validatePostFxValues({ hemisphere_ambient: 0.7, specular_aa: 0.5 }).ok, true);
assert.equal(validatePostFxValues({ hemisphere_ambient: -0.1 }).ok, false);
assert.equal(validatePostFxValues({ hemisphere_ambient: 1.5 }).ok, false);
assert.equal(validatePostFxValues({ specular_aa: -0.1 }).ok, false);
assert.equal(validatePostFxValues({ specular_aa: 1.2 }).ok, false);

// patchEnvironmentSettings: 0 defaults omitted, clamping, sibling preservation, reset cleanup
assert.deepEqual(patchEnvironmentSettings({}, { hemisphere_ambient: 0, specular_aa: 0 }), {});
const envPatched = patchEnvironmentSettings(
  { environment: { ibl_specular: 1.2 } },
  { hemisphere_ambient: 0.75, specular_aa: 0.5 },
);
assert.equal(envPatched.environment.ibl_specular, 1.2);
assert.equal(envPatched.environment.hemisphere_ambient, 0.75);
assert.equal(envPatched.environment.specular_aa, 0.5);

const envReset = patchEnvironmentSettings(envPatched, { hemisphere_ambient: 0, specular_aa: 0 });
assert.deepEqual(envReset, { environment: { ibl_specular: 1.2 } });
assert.deepEqual(
  patchEnvironmentSettings(
    { environment: { hemisphere_ambient: 0.5, specular_aa: 0.5 } },
    { hemisphere_ambient: 0, specular_aa: 0 },
  ),
  {},
);

// buildPostFxPatch integration
const envFxPatch = buildPostFxPatch({}, { hemisphere_ambient: 0.85, specular_aa: 0.6 });
assert.equal(envFxPatch.environment.hemisphere_ambient, 0.85);
assert.equal(envFxPatch.environment.specular_aa, 0.6);
const envFxReset = buildPostFxPatch(envFxPatch, POST_FX_DEFAULTS);
assert.equal('hemisphere_ambient' in envFxReset.environment, false);
assert.equal('specular_aa' in envFxReset.environment, false);

// EffectsPanel DOM sync, input, apply & reset for #fxHemisphereAmbient and #fxSpecularAa
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxHemisphereAmbient',
    'fxHemisphereAmbientVal',
    'fxSpecularAa',
    'fxSpecularAaVal',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxHemisphereAmbient.value, '0');
  assert.equal(controls.fxHemisphereAmbientVal.textContent, '0.00');
  assert.equal(controls.fxSpecularAa.value, '0');
  assert.equal(controls.fxSpecularAaVal.textContent, '0.00');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              environment: { hemisphere_ambient: 0.7, specular_aa: 0.45 },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxHemisphereAmbient.value, '0.7');
  assert.equal(controls.fxHemisphereAmbientVal.textContent, '0.70');
  assert.equal(controls.fxSpecularAa.value, '0.45');
  assert.equal(controls.fxSpecularAaVal.textContent, '0.45');
  assert.match(controls.fxStatus.textContent, /Hemi GI 0\.70 · Spec AA 0\.45/);

  controls.fxHemisphereAmbient.value = '0.9';
  controls.fxSpecularAa.value = '0.65';
  await controls.fxHemisphereAmbient.emit('input');
  await controls.fxSpecularAa.emit('input');
  assert.equal(controls.fxHemisphereAmbientVal.textContent, '0.90');
  assert.equal(controls.fxSpecularAaVal.textContent, '0.65');

  await controls.fxApply.emit('click');
  assert.equal(committed.hemisphere_ambient, 0.9);
  assert.equal(committed.specular_aa, 0.65);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxHemisphereAmbient.value, '0');
  assert.equal(controls.fxHemisphereAmbientVal.textContent, '0.00');
  assert.equal(controls.fxSpecularAa.value, '0');
  assert.equal(controls.fxSpecularAaVal.textContent, '0.00');
}

// Verify web/index.html Wave 45 #fxHemisphereAmbient & #fxSpecularAa markers
for (const marker of [
  'id="fxHemisphereAmbient"',
  'id="fxHemisphereAmbientVal"',
  'data-effect="fxHemisphereAmbient"',
  'id="fxSpecularAa"',
  'id="fxSpecularAaVal"',
  'data-effect="fxSpecularAa"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 45 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Wave 48: Ground Contact Shadow Attenuation (#fxContactShadow)
// ---------------------------------------------------------------------------
assert.deepEqual(POST_FX_BOUNDS.contact_shadow, [0, 1]);
assert.equal(POST_FX_DEFAULTS.contact_shadow, 0);

// Reader & clamping
assert.equal(readContactShadow({}), 0);
assert.equal(readContactShadow({ environment: { contact_shadow: 0.65 } }), 0.65);
assert.equal(readContactShadow({ environment: { contactShadow: 0.4 } }), 0.4);
assert.equal(readContactShadow({ environment: { contact_shadow: 3.5 } }), 1);
assert.equal(readContactShadow({ environment: { contact_shadow: -0.5 } }), 0);
assert.equal(readPostFx({ environment: { contact_shadow: 0.75 } }).contact_shadow, 0.75);

// Validation bounds
assert.equal(validatePostFxValues({ contact_shadow: 0.8 }).ok, true);
assert.equal(validatePostFxValues({ contact_shadow: -0.05 }).ok, false);
assert.equal(validatePostFxValues({ contact_shadow: 1.25 }).ok, false);

// patchEnvironmentSettings & buildPostFxPatch: omit 0 default, preserve siblings, reset cleanly
assert.deepEqual(patchEnvironmentSettings({}, { contact_shadow: 0 }), {});
const contactPatched = patchEnvironmentSettings(
  { environment: { ibl_specular: 1.2, specular_aa: 0.5 } },
  { contact_shadow: 0.7 },
);
assert.equal(contactPatched.environment.ibl_specular, 1.2);
assert.equal(contactPatched.environment.specular_aa, 0.5);
assert.equal(contactPatched.environment.contact_shadow, 0.7);
const contactReset = patchEnvironmentSettings(contactPatched, { contact_shadow: 0 });
assert.deepEqual(contactReset, { environment: { ibl_specular: 1.2, specular_aa: 0.5 } });
assert.deepEqual(
  patchEnvironmentSettings({ environment: { contact_shadow: 0.6 } }, { contact_shadow: 0 }),
  {},
);

const contactFxPatch = buildPostFxPatch({}, { contact_shadow: 0.85 });
assert.equal(contactFxPatch.environment.contact_shadow, 0.85);
const contactFxReset = buildPostFxPatch(contactFxPatch, POST_FX_DEFAULTS);
assert.equal('contact_shadow' in (contactFxReset.environment ?? {}), false);

// EffectsPanel DOM sync, input, apply & reset for #fxContactShadow
{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxContactShadow',
    'fxContactShadowVal',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxContactShadow.value, '0');
  assert.equal(controls.fxContactShadowVal.textContent, '0.00');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              environment: { contact_shadow: 0.65 },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxContactShadow.value, '0.65');
  assert.equal(controls.fxContactShadowVal.textContent, '0.65');
  assert.match(controls.fxStatus.textContent, /Contact 0\.65/);

  controls.fxContactShadow.value = '0.9';
  await controls.fxContactShadow.emit('input');
  assert.equal(controls.fxContactShadowVal.textContent, '0.90');

  await controls.fxApply.emit('click');
  assert.equal(committed.contact_shadow, 0.9);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxContactShadow.value, '0');
  assert.equal(controls.fxContactShadowVal.textContent, '0.00');
}

// Verify web/index.html Wave 48 #fxContactShadow markers
for (const marker of [
  'id="fxContactShadow"',
  'id="fxContactShadowVal"',
  'data-effect="fxContactShadow"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 48 marker: ${marker}`);
}

// ---------------------------------------------------------------------------
// Opt-in Stylized Ambient Edge Glow (#fxEdgeGlow)
// ---------------------------------------------------------------------------
assert.deepEqual(POST_FX_BOUNDS.edge_glow, [0, 1]);
assert.equal(POST_FX_DEFAULTS.edge_glow, 0);

assert.equal(readEdgeGlow({}), 0);
assert.equal(readEdgeGlow({ environment: { edge_glow: 0.65 } }), 0.65);
assert.equal(readEdgeGlow({ environment: { edgeGlow: 0.4 } }), 0.4);
assert.equal(readEdgeGlow({ environment: { edge_glow: 3.5 } }), 1);
assert.equal(readEdgeGlow({ environment: { edge_glow: -0.5 } }), 0);
assert.equal(readPostFx({ environment: { edge_glow: 0.75 } }).edge_glow, 0.75);

assert.equal(validatePostFxValues({ edge_glow: 0.8 }).ok, true);
assert.equal(validatePostFxValues({ edge_glow: -0.05 }).ok, false);
assert.equal(validatePostFxValues({ edge_glow: 1.25 }).ok, false);

assert.deepEqual(patchEnvironmentSettings({}, { edge_glow: 0 }), {});
const edgeGlowPatched = patchEnvironmentSettings(
  { environment: { ibl_specular: 1.2, contact_shadow: 0.5 } },
  { edge_glow: 0.7 },
);
assert.equal(edgeGlowPatched.environment.ibl_specular, 1.2);
assert.equal(edgeGlowPatched.environment.contact_shadow, 0.5);
assert.equal(edgeGlowPatched.environment.edge_glow, 0.7);
const edgeGlowReset = patchEnvironmentSettings(edgeGlowPatched, { edge_glow: 0 });
assert.deepEqual(edgeGlowReset, { environment: { ibl_specular: 1.2, contact_shadow: 0.5 } });
assert.deepEqual(
  patchEnvironmentSettings({ environment: { edge_glow: 0.6 } }, { edge_glow: 0 }),
  {},
);

const edgeGlowFxPatch = buildPostFxPatch({}, { edge_glow: 0.85 });
assert.equal(edgeGlowFxPatch.environment.edge_glow, 0.85);
const edgeGlowFxReset = buildPostFxPatch(edgeGlowFxPatch, POST_FX_DEFAULTS);
assert.equal('edge_glow' in (edgeGlowFxReset.environment ?? {}), false);

{
  const listeners = new Map();
  const makeCtrl = (name) => ({
    dataset: { effect: name },
    value: '',
    checked: false,
    disabled: false,
    textContent: '',
    addEventListener(type, fn) {
      if (!listeners.has(`${name}:${type}`)) listeners.set(`${name}:${type}`, []);
      listeners.get(`${name}:${type}`).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(`${name}:${type}`) || []) await fn({ type, target: this });
    },
  });
  const names = [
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
    'fxEdgeGlow',
    'fxEdgeGlowVal',
    'fxReset',
    'fxApply',
    'fxStatus',
  ];
  const controls = Object.fromEntries(names.map((n) => [n, makeCtrl(n)]));
  let committed = null;
  const panel = new EffectsPanel({
    root: { querySelectorAll: () => Object.values(controls) },
    context: () => guard,
    api: async () => ({}),
    createRenderer: async () => ({}),
    publish: async () => {},
    applyPostFx: async (values) => {
      committed = values;
      return values;
    },
    onError: (err) => {
      throw err;
    },
  });
  assert.equal(controls.fxEdgeGlow.value, '0');
  assert.equal(controls.fxEdgeGlowVal.textContent, '0.00');

  panel.syncPostFxFromScene(
    {
      entities: {
        world: {
          components: {
            'engine.render_pipeline@1': {
              environment: { edge_glow: 0.65 },
            },
          },
        },
      },
    },
    'world',
  );
  assert.equal(controls.fxEdgeGlow.value, '0.65');
  assert.equal(controls.fxEdgeGlowVal.textContent, '0.65');
  assert.match(controls.fxStatus.textContent, /Edge Glow 0\.65/);

  controls.fxEdgeGlow.value = '0.9';
  await controls.fxEdgeGlow.emit('input');
  assert.equal(controls.fxEdgeGlowVal.textContent, '0.90');

  await controls.fxApply.emit('click');
  assert.equal(committed.edge_glow, 0.9);

  await controls.fxReset.emit('click');
  assert.equal(controls.fxEdgeGlow.value, '0');
  assert.equal(controls.fxEdgeGlowVal.textContent, '0.00');
}

for (const marker of ['id="fxEdgeGlow"', 'id="fxEdgeGlowVal"', 'data-effect="fxEdgeGlow"']) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing edge_glow marker: ${marker}`);
}

console.log(
  JSON.stringify({
    ok: true,
    checks: 235,
    scope:
      'effect-preview-guards-sky-dome-clouds-stars-shadow-cascades-tone-mapping-lut-preset-hemisphere-gi-specular-aa-contact-shadow-fog-sun-scatter-fog-start-sharpen-dither-and-bloom-knee',
  }),
);
