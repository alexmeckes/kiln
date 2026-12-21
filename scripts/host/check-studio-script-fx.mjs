// Deterministic host check for Wave 21 Studio Script Editor, Post-FX/3D Atmosphere & Curve Inspector.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  SCRIPT_COMPONENT,
  SCRIPT_LIMITS,
  SCRIPT_PRESETS,
  ScriptPanel,
  buildScriptApplyOperations,
  buildScriptComponent,
  estimateScriptBudget,
  validateScriptSourceClient,
} from '../../web/script-panel.js';
import {
  CURVE_PRESETS,
  EffectsPanel,
  POST_FX_DEFAULTS,
  RENDER_PIPELINE_COMPONENT,
  buildPostFxPatch,
  buildRenderPipelineApplyOperations,
  extractPostFxValues,
  renderCurvePath,
  sampleCubicBezier,
  sampleCurvePreset,
  validatePostFxValues,
} from '../../web/effects-panel.js';

function makeMockElement(attrs = {}) {
  const listeners = new Map();
  const attributes = new Map();
  const children = [];
  return {
    dataset: { ...(attrs.dataset || {}) },
    value: attrs.value ?? '',
    checked: attrs.checked ?? false,
    disabled: false,
    textContent: '',
    innerHTML: '',
    children,
    ownerDocument: {
      createElement: () => makeMockElement(),
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(type) || []) {
        await fn({ type, target: this });
      }
    },
    append(...nodes) {
      children.push(...nodes);
    },
    replaceChildren(...nodes) {
      children.length = 0;
      children.push(...nodes);
    },
    setAttribute(name, value) {
      attributes.set(name, String(value));
    },
    getAttribute(name) {
      return attributes.get(name) ?? null;
    },
  };
}

function makeMockRoot(selectorAttr, names) {
  const elements = new Map(
    names.map((name) => [name, makeMockElement({ dataset: { [selectorAttr]: name } })]),
  );
  return {
    elements,
    ownerDocument: { createElement: () => makeMockElement() },
    querySelector(selector) {
      const match = selector.match(/\[data-[a-z]+="([^"]+)"\]/);
      return match ? (elements.get(match[1]) ?? null) : null;
    },
    querySelectorAll() {
      return [...elements.values()];
    },
  };
}

// 1. Script presets & client validation
assert.equal(SCRIPT_PRESETS.length, 4, 'expected 4 built-in Studio script presets');
const presetIds = SCRIPT_PRESETS.map((p) => p.id);
assert.deepEqual(presetIds, [
  'orbiting_turret',
  'boss_wave_director',
  'dash_stamina',
  'patrol_guard',
]);

for (const preset of SCRIPT_PRESETS) {
  const built = buildScriptComponent(preset.id);
  assert.equal(built.enabled, true);
  assert.equal(built.fuel_limit, preset.fuel_limit);
  assert.ok(built.source.length > 40, `preset ${preset.id} should have non-trivial source`);
  const validation = validateScriptSourceClient(built);
  assert.equal(validation.ok, true, `preset ${preset.id} failed validation: ${validation.errors}`);
  assert.equal(validation.budget.withinByteLimit, true);
  assert.equal(validation.budget.withinFuelLimit, true);
}

const overridden = buildScriptComponent('orbiting_turret', {
  enabled: false,
  fuel_limit: 512,
  params: { radius: 5.0, anchor: [1, 2, 3] },
});
assert.equal(overridden.enabled, false);
assert.equal(overridden.fuel_limit, 512);
assert.deepEqual(overridden.params.anchor, [1, 2, 3]);

// Bounds & syntax error checks
assert.equal(
  validateScriptSourceClient({
    enabled: true,
    source: 'a'.repeat(SCRIPT_LIMITS.maxSourceBytes + 1),
    fuel_limit: 1024,
    params: {},
  }).ok,
  false,
  'source over 16384 bytes must fail',
);
assert.equal(
  validateScriptSourceClient({ enabled: true, source: 'let x = 1;', fuel_limit: 32, params: {} })
    .ok,
  false,
  'fuel_limit below 64 must fail',
);
assert.equal(
  validateScriptSourceClient({
    enabled: true,
    source: 'let x = 1;',
    fuel_limit: 20000,
    params: {},
  }).ok,
  false,
  'fuel_limit above 16384 must fail',
);
assert.equal(
  validateScriptSourceClient({
    enabled: true,
    source: 'let x = 1;',
    fuel_limit: 1024.5,
    params: {},
  }).ok,
  false,
  'non-integer fuel_limit must fail',
);

const tooManyParams = Object.fromEntries(Array.from({ length: 33 }, (_, i) => [`p${i}`, i]));
assert.equal(
  validateScriptSourceClient({
    enabled: true,
    source: 'let x = 1;',
    fuel_limit: 1024,
    params: tooManyParams,
  }).ok,
  false,
  'more than 32 params must fail',
);
assert.equal(
  validateScriptSourceClient({
    enabled: true,
    source: 'let x = 1;',
    fuel_limit: 1024,
    params: { bad: { nested: true } },
  }).ok,
  false,
  'nested object param must fail',
);
const braceError = validateScriptSourceClient({
  enabled: true,
  source: 'if true {\n  let x = 1;\n',
  fuel_limit: 1024,
  params: {},
});
assert.equal(braceError.ok, false);
assert.equal(braceError.line, 1);
assert.match(braceError.errors[0], /Unclosed/);

const stringError = validateScriptSourceClient({
  enabled: true,
  source: 'let s = "unterminated\n',
  fuel_limit: 1024,
  params: {},
});
assert.equal(stringError.ok, false);
assert.match(stringError.errors[0], /Unterminated string/);

const budgetWarn = estimateScriptBudget('x'.repeat(14_000), 4096);
assert.equal(budgetWarn.level, 'warn');
const budgetErr = estimateScriptBudget('x'.repeat(17_000), 4096);
assert.equal(budgetErr.level, 'error');

// Guarded script apply operations
const mockScene = {
  id: 'scene-script',
  entities: {
    turret: { label: 'Turret', components: {} },
    boss: {
      label: 'Boss',
      components: {
        [SCRIPT_COMPONENT]: buildScriptComponent('boss_wave_director'),
      },
    },
  },
};
const addOps = buildScriptApplyOperations(
  mockScene,
  'turret',
  buildScriptComponent('orbiting_turret'),
);
assert.equal(addOps.length, 1);
assert.equal(addOps[0].op, 'component.add');
assert.equal(addOps[0].component, SCRIPT_COMPONENT);

const updateOps = buildScriptApplyOperations(
  mockScene,
  'boss',
  buildScriptComponent('boss_wave_director', { fuel_limit: 8192 }),
);
assert.equal(updateOps.length, 1);
assert.equal(updateOps[0].op, 'component.set');
assert.equal(updateOps[0].pointer, '/fuel_limit');
assert.equal(updateOps[0].expected, 4096);
assert.equal(updateOps[0].value, 8192);

const noopOps = buildScriptApplyOperations(
  mockScene,
  'boss',
  buildScriptComponent('boss_wave_director'),
);
assert.equal(noopOps.length, 0);

// 2. Post-FX & 3D Atmosphere helpers
const defaultPatch = buildPostFxPatch({}, POST_FX_DEFAULTS);
assert.equal(defaultPatch.post.ssao, undefined, 'default SSAO should be omitted');
assert.equal(defaultPatch.post.vignette, undefined, 'zero vignette should be omitted');
assert.equal(defaultPatch.environment, undefined, 'default environment FX should stay omitted');

const richValues = {
  vignette: 0.35,
  chromatic_aberration: 0.12,
  film_grain: 0.08,
  crt_scanlines: 0.25,
  ssao: { enabled: true, radius: 0.85, bias: 0.03, intensity: 1.35 },
  fog: { height_falloff: 0.45, base_height: 2.5 },
  ibl_specular: 1.4,
  pcf_radius: 2.25,
};
const richPatch = buildPostFxPatch(
  {
    hdr: 'auto',
    environment: { fog_density: 0.02, fog_color: [0.1, 0.12, 0.18] },
    post: { exposure: 1.1 },
  },
  richValues,
);
assert.equal(richPatch.hdr, 'auto');
assert.equal(richPatch.post.exposure, 1.1);
assert.equal(richPatch.post.vignette, 0.35);
assert.equal(richPatch.post.chromatic_aberration, 0.12);
assert.equal(richPatch.post.film_grain, 0.08);
assert.equal(richPatch.post.crt_scanlines, 0.25);
assert.deepEqual(richPatch.post.ssao, richValues.ssao);
assert.equal(richPatch.environment.fog_density, 0.02);
assert.deepEqual(richPatch.environment.fog, richValues.fog);
assert.equal(richPatch.environment.ibl_specular, 1.4);
assert.equal(richPatch.environment.shadow.pcf_radius, 2.25);
assert.deepEqual(extractPostFxValues(richPatch), richValues);

for (const badInput of [
  { vignette: 1.5 },
  { chromatic_aberration: -0.1 },
  { film_grain: Number.NaN },
  { crt_scanlines: 2 },
  { ssao: { enabled: 'yes' } },
  { ssao: { radius: 0.01 } },
  { ssao: { intensity: 3.0 } },
  { fog: { height_falloff: 2.5 } },
  { ibl_specular: 4.5 },
  { pcf_radius: -0.5 },
]) {
  assert.equal(
    validatePostFxValues(badInput).ok,
    false,
    `expected invalid: ${JSON.stringify(badInput)}`,
  );
  assert.throws(() => buildPostFxPatch({}, badInput));
}

const pipelineScene = {
  entities: {
    world: { label: 'World', components: {} },
    lit: {
      label: 'Lit',
      components: {
        [RENDER_PIPELINE_COMPONENT]: { post: { exposure: 1 }, environment: { fog_density: 0.01 } },
      },
    },
  },
};
const pipeAdd = buildRenderPipelineApplyOperations(pipelineScene, 'world', richPatch);
assert.equal(pipeAdd.length, 1);
assert.equal(pipeAdd[0].op, 'component.add');
assert.equal(pipeAdd[0].component, RENDER_PIPELINE_COMPONENT);

const pipeSet = buildRenderPipelineApplyOperations(pipelineScene, 'lit', richPatch);
assert.equal(pipeSet.length, 2);
assert.deepEqual(
  pipeSet.map((op) => op.pointer),
  ['/post', '/environment'],
);
assert.equal(pipeSet[0].op, 'component.set');

// 3. Ease / Particle Curves
const expectedCurves = ['linear', 'ease_in', 'ease_out', 'ease_in_out', 'punch_out', 'bell'];
assert.deepEqual(Object.keys(CURVE_PRESETS), expectedCurves);

for (const id of expectedCurves) {
  const preset = CURVE_PRESETS[id];
  const start = sampleCurvePreset(id, 0);
  const end = sampleCurvePreset(id, 1);
  assert.ok(Math.abs(start.x) < 1e-6 && Math.abs(start.y) < 1e-6, `${id} must start at (0, 0)`);
  assert.ok(Math.abs(end.x - 1) < 1e-6, `${id} must end at x=1`);
  if (preset.monotonic) {
    assert.ok(Math.abs(end.y - 1) < 1e-6, `${id} must end at y=1`);
    let prevY = -Infinity;
    for (let i = 0; i <= 50; i++) {
      const sample = sampleCurvePreset(id, i / 50);
      assert.ok(sample.y >= prevY - 1e-9, `${id} must be non-decreasing at step ${i}`);
      prevY = sample.y;
    }
  } else {
    assert.ok(Math.abs(end.y) < 1e-6, `${id} bell must end at y=0`);
    const mid = sampleCurvePreset(id, 0.5);
    assert.ok(Math.abs(mid.y - 1) < 1e-5, `bell peak at t=0.5 should be 1.0 (got ${mid.y})`);
  }
  const svg = renderCurvePath(id, { width: 220, height: 72, steps: 20 });
  assert.equal(svg.points.length, 21);
  assert.ok(svg.d.startsWith('M '), `${id} SVG path must start with M`);
  assert.ok(svg.d.includes(' L '), `${id} SVG path must contain L segments`);
}

assert.throws(() => sampleCubicBezier([[0, 0]], 0.5));

// 4. ScriptPanel DOM mount & apply wiring
const scriptRoot = makeMockRoot('script', [
  'entity',
  'preset',
  'loadPreset',
  'enabled',
  'fuel',
  'source',
  'params',
  'budget',
  'apply',
  'status',
]);
let appliedScript = null;
const scriptPanel = new ScriptPanel({
  root: scriptRoot,
  context: () => ({ scene: mockScene, selected: 'turret', connected: true }),
  apply: async (payload) => {
    appliedScript = payload;
  },
  onError: (error) => {
    throw error;
  },
});
scriptPanel.syncFromScene();
assert.equal(scriptRoot.elements.get('preset').children.length, 4);
assert.match(scriptRoot.elements.get('entity').textContent, /Turret/);
assert.equal(scriptRoot.elements.get('apply').disabled, false);

scriptRoot.elements.get('preset').value = 'dash_stamina';
await scriptRoot.elements.get('preset').emit('change');
assert.match(scriptRoot.elements.get('source').value, /action_pressed\("dash"\)/);

await scriptRoot.elements.get('apply').emit('click');
assert.ok(appliedScript, 'ScriptPanel Apply should invoke guarded apply handler');
assert.equal(appliedScript.entityId, 'turret');
assert.equal(appliedScript.operations[0].op, 'component.add');
assert.equal(scriptPanel.observation().lastApplied.entityId, 'turret');

// 5. EffectsPanel Post-FX & Curve DOM wiring
const effectRoot = makeMockRoot('effect', [
  'refresh',
  'emitter',
  'ticks',
  'seed',
  'burst',
  'preview',
  'step',
  'restart',
  'apply',
  'canvas',
  'candidate',
  'status',
  'fxVignette',
  'fxChromatic',
  'fxGrain',
  'fxScanlines',
  'fxSsaoEnabled',
  'fxSsaoRadius',
  'fxSsaoIntensity',
  'fxFogFalloff',
  'fxIblSpecular',
  'fxReset',
  'fxApply',
  'fxStatus',
  'curvePreset',
  'curvePath',
  'curveReadout',
]);
let appliedPostFx = null;
const effectsPanel = new EffectsPanel({
  root: effectRoot,
  api: async () => ({}),
  context: () => ({ connected: true, path: 'scene.json', selected: 'lit' }),
  createRenderer: async () => ({}),
  publish: async () => {},
  applyPostFx: async (values) => {
    appliedPostFx = values;
    return { entityId: 'lit' };
  },
  onError: (error) => {
    throw error;
  },
});
assert.equal(effectRoot.elements.get('curvePreset').children.length, 6);
assert.ok(effectRoot.elements.get('curvePath').getAttribute('d').startsWith('M '));

effectRoot.elements.get('curvePreset').value = 'bell';
await effectRoot.elements.get('curvePreset').emit('change');
assert.match(effectRoot.elements.get('curveReadout').textContent, /Bell/);
assert.equal(effectsPanel.observation().curve, 'bell');

effectRoot.elements.get('fxVignette').value = '0.4';
effectRoot.elements.get('fxSsaoEnabled').checked = true;
effectRoot.elements.get('fxSsaoRadius').value = '0.9';
effectRoot.elements.get('fxFogFalloff').value = '0.35';
effectRoot.elements.get('fxIblSpecular').value = '1.2';
await effectRoot.elements.get('fxVignette').emit('input');
await effectRoot.elements.get('fxApply').emit('click');
assert.ok(appliedPostFx, 'EffectsPanel Apply Post-FX should invoke applyPostFx');
assert.equal(appliedPostFx.vignette, 0.4);
assert.equal(appliedPostFx.ssao.enabled, true);
assert.equal(appliedPostFx.ssao.radius, 0.9);
assert.equal(appliedPostFx.fog.height_falloff, 0.35);
assert.equal(appliedPostFx.ibl_specular, 1.2);

await effectRoot.elements.get('fxReset').emit('click');
assert.equal(effectRoot.elements.get('fxVignette').value, '0');
assert.equal(effectRoot.elements.get('fxSsaoEnabled').checked, false);

// 6. Studio HTML / JS / CSS integration markers
const indexHtml = readFileSync(new URL('../../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'data-bottom="script"',
  'id="script-panel"',
  'data-script="source"',
  'data-script="params"',
  'data-script="apply"',
  'id="effects-postfx-card"',
  'data-effect="fxSsaoEnabled"',
  'data-effect="fxFogFalloff"',
  'data-effect="fxIblSpecular"',
  'id="effects-curve-card"',
  'data-effect="curvePreset"',
  'data-effect="curvePath"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing marker: ${marker}`);
}

const appJs =
  readFileSync(new URL('../../web/app.js', import.meta.url), 'utf8') +
  '\n' +
  readFileSync(new URL('../../web/app/loop.js', import.meta.url), 'utf8');
for (const marker of [
  "from './script-panel.js'",
  'new ScriptPanel(',
  'applyPostFx:',
  'buildPostFxPatch',
  'script: () => scriptPanel.observation()',
]) {
  assert.ok(appJs.includes(marker), `web/app.js missing marker: ${marker}`);
}

const styleCss = readFileSync(new URL('../../web/style.css', import.meta.url), 'utf8');
for (const marker of ['.effect-postfx-grid', '.effect-curve-svg', '.script-workspace']) {
  assert.ok(styleCss.includes(marker), `web/style.css missing marker: ${marker}`);
}

console.log('Studio Script Editor, Post-FX/3D Atmosphere & Curve Inspector checks passed.');
