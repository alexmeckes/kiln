// Pure-Node verification for Wave 23 Studio Live Script-Check, Fuel Diagnostics & VM v2 Builtins.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  SCRIPT_BUILTIN_REFERENCE,
  SCRIPT_CHECK_MODES,
  SCRIPT_PRESETS,
  SCRIPT_SNIPPETS,
  ScriptPanel,
  findScriptSnippet,
  formatFuelBudget,
  isScriptCheckFallbackError,
  runLocalScriptQuickCheck,
  summarizeAllScenesScriptReport,
  summarizeScriptCheckReport,
  validateScriptSourceClient,
} from '../../web/script-panel.js';
import {
  ASSET_AUDIT_ENDPOINT,
  BUDGET_ENDPOINT,
  CONTEXT_ENDPOINT,
  FIND_ENDPOINT,
  HEALTH_ENDPOINT,
  PERF_AUDIT_ENDPOINT,
  PERF_FIX_ENDPOINT,
  ProjectApi,
  SCENE_TREE_ENDPOINT,
  SCHEMA_ENDPOINT,
  SCRIPT_CHECK_ENDPOINT,
  assetAudit,
  checkScript,
  componentSchema,
  fetchPerfAudit,
  fetchProjectContext,
  findEntities,
  perfFix,
  projectHealth,
  sceneBudget,
  sceneTree,
  scriptCheckAllScenes,
} from '../../web/project-api.js';

function makeMockElement(attrs = {}) {
  const listeners = new Map();
  const attributes = new Map();
  const children = [];
  return {
    dataset: { ...(attrs.dataset || {}) },
    style: {},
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
    setAttribute(name, value) {
      attributes.set(name, String(value));
    },
    getAttribute(name) {
      return attributes.get(name) ?? null;
    },
  };
}

function makeMockRoot(names) {
  const elements = new Map(
    names.map((name) => [name, makeMockElement({ dataset: { script: name } })]),
  );
  return {
    elements,
    ownerDocument: { createElement: () => makeMockElement() },
    querySelector(selector) {
      const match = selector.match(/\[data-script="([^"]+)"\]/);
      return match ? (elements.get(match[1]) ?? null) : null;
    },
  };
}

// 1. Wave 22 Script VM v2 snippets & builtins cheatsheet
assert.equal(SCRIPT_PRESETS.length, 4, 'SCRIPT_PRESETS must keep its 4 base presets');
assert.ok(SCRIPT_SNIPPETS.length >= 3, 'expected at least 3 VM v2 script snippets');

const allSnippetSource = SCRIPT_SNIPPETS.map((s) => s.source).join('\n');
const allRefBuiltins = SCRIPT_BUILTIN_REFERENCE.flatMap((g) => g.builtins).join('\n');
for (const builtin of [
  'entity_id',
  'get_entity_pos',
  'set_entity_pos',
  'distance',
  'find_nearest_entity',
  'set_rotation_euler',
  'play_cue',
  'rand_f32',
  'rand_range',
]) {
  assert.ok(
    allSnippetSource.includes(builtin),
    `SCRIPT_SNIPPETS missing VM v2 builtin: ${builtin}`,
  );
  assert.ok(
    allRefBuiltins.includes(builtin),
    `SCRIPT_BUILTIN_REFERENCE missing VM v2 builtin: ${builtin}`,
  );
}

for (const builtin of [
  'smoothstep',
  'move_toward',
  'atan2',
  'entity_count',
  'count_entities_in_radius',
  'find_entity_in_radius',
  'look_at',
]) {
  assert.ok(
    allRefBuiltins.includes(builtin),
    `SCRIPT_BUILTIN_REFERENCE missing Wave 23 VM v3 builtin: ${builtin}`,
  );
}

for (const builtin of [
  'dot',
  'normalize',
  'distance_2d',
  'deg_to_rad',
  'rad_to_deg',
  'is_pressed',
  'get_input_axis',
  'find_entity_by_label',
  'get_label',
  'distance_to',
  'move_toward_entity',
  'get_var_or',
]) {
  assert.ok(
    allRefBuiltins.includes(builtin),
    `SCRIPT_BUILTIN_REFERENCE missing Wave 24/27 VM v4/v5 builtin: ${builtin}`,
  );
}

assert.ok(
  SCRIPT_BUILTIN_REFERENCE.some((g) => g.category === 'Geometry & Hit-Test (VM v11)'),
  'SCRIPT_BUILTIN_REFERENCE missing Wave 41 VM v11 category',
);
for (const builtin of [
  'angle_diff(a, b)',
  'point_in_rect(px, py, rx, ry, rw, rh)',
  'point_in_circle(px, py, cx, cy, r)',
  'circles_overlap(x1, y1, r1, x2, y2, r2)',
  'aabb_overlap_2d(ax, ay, aw, ah, bx, by, bw, bh)',
  'closest_point_on_segment_2d(px, py, ax, ay, bx, by)',
]) {
  assert.ok(
    allRefBuiltins.includes(builtin),
    `SCRIPT_BUILTIN_REFERENCE missing Wave 41 VM v11 builtin: ${builtin}`,
  );
}

assert.ok(
  SCRIPT_BUILTIN_REFERENCE.some((g) => g.category === 'Visuals, HUD & Analytical Rays (VM v12)'),
  'SCRIPT_BUILTIN_REFERENCE missing Wave 46 VM v12 category',
);
for (const builtin of [
  'set_color(r, g, b)',
  'set_emissive(r, g, b)',
  'set_sprite_tint(r, g, b, a)',
  'set_ui_text(entity_id, text)',
  'ray_hits_sphere(ox, oy, oz, dx, dy, dz, cx, cy, cz, radius)',
  'ray_hits_aabb_2d(ox, oy, dx, dy, min_x, min_y, max_x, max_y)',
]) {
  assert.ok(
    allRefBuiltins.includes(builtin),
    `SCRIPT_BUILTIN_REFERENCE missing Wave 46 VM v12 builtin: ${builtin}`,
  );
}
const raySnippet = findScriptSnippet('visual_ray_beacon');
assert.ok(raySnippet, 'expected Wave 46 visual_ray_beacon snippet in SCRIPT_SNIPPETS');
for (const token of [
  'set_color',
  'set_emissive',
  'set_sprite_tint',
  'set_ui_text',
  'ray_hits_sphere',
  'ray_hits_aabb_2d',
]) {
  assert.ok(
    raySnippet.source.includes(token),
    `visual_ray_beacon snippet missing Wave 46 builtin: ${token}`,
  );
}

assert.ok(
  SCRIPT_BUILTIN_REFERENCE.some((g) => g.category === 'Camera Feel (VM v13)'),
  'SCRIPT_BUILTIN_REFERENCE missing Wave 47 VM v13 category',
);
assert.ok(
  allRefBuiltins.includes('trigger_camera_shake(intensity)'),
  'SCRIPT_BUILTIN_REFERENCE missing Wave 47 VM v13 builtin: trigger_camera_shake(intensity)',
);

const pursuitSnippet = findScriptSnippet('label_pursuit_guard');
assert.ok(pursuitSnippet, 'expected Wave 27 label_pursuit_guard snippet in SCRIPT_SNIPPETS');
for (const token of [
  'find_entity_by_label',
  'distance_to',
  'move_toward_entity',
  'look_at',
  'get_var_or',
]) {
  assert.ok(
    pursuitSnippet.source.includes(token),
    `label_pursuit_guard snippet missing builtin: ${token}`,
  );
}
const pursuitCheck = runLocalScriptQuickCheck({ source: pursuitSnippet.source, fuel_limit: 2048 });
assert.equal(pursuitCheck.valid, true, 'label_pursuit_guard must pass local quick-check');
assert.ok(pursuitCheck.builtins_used.includes('find_entity_by_label'));
assert.ok(pursuitCheck.builtins_used.includes('move_toward_entity'));

for (const snippet of SCRIPT_SNIPPETS) {
  assert.equal(findScriptSnippet(snippet.id)?.id, snippet.id);
  const validation = validateScriptSourceClient({
    enabled: true,
    source: snippet.source,
    fuel_limit: 2048,
    params: {},
  });
  assert.equal(
    validation.ok,
    true,
    `snippet ${snippet.id} failed validation: ${validation.errors}`,
  );
  const dryRun = runLocalScriptQuickCheck({ source: snippet.source, fuel_limit: 2048 });
  assert.equal(dryRun.valid, true, `snippet ${snippet.id} failed quick check`);
  assert.ok(dryRun.cues.length >= 1, `snippet ${snippet.id} should exercise play_cue`);
}

// 2. formatFuelBudget edge cases & utilization thresholds
const okFuel = formatFuelBudget(400, 2000);
assert.equal(okFuel.percent, 20);
assert.equal(okFuel.level, 'ok');
assert.equal(okFuel.overBudget, false);
assert.equal(okFuel.label, '400 / 2000 fuel (20%)');

const warnFuel = formatFuelBudget(1600, 2000);
assert.equal(warnFuel.percent, 80);
assert.equal(warnFuel.level, 'warn');

const errFuel = formatFuelBudget(1950, 2000);
assert.equal(errFuel.percent, 98);
assert.equal(errFuel.level, 'error');

const overFuel = formatFuelBudget(3000, 2000);
assert.equal(overFuel.percent, 100);
assert.equal(overFuel.rawPercent, 150);
assert.equal(overFuel.overBudget, true);
assert.equal(overFuel.level, 'error');

// 3. summarizeScriptCheckReport against Rust ScriptDryRunReport shapes
const passReport = summarizeScriptCheckReport({
  valid: true,
  diagnostics: [],
  source_bytes: 312,
  fuel_limit: 2048,
  ticks_run: 20,
  total_fuel_used: 4800,
  max_tick_fuel: 256,
  events: [{ tick: 10, name: 'citadel.charge', value: 1 }],
  signals: ['pulse'],
  cues: [{ entity_id: 'beacon', cue: 'chime', tick: 10 }],
});
assert.equal(passReport.valid, true);
assert.equal(passReport.badge, 'PASS');
assert.equal(passReport.level, 'ok');
assert.equal(passReport.eventsCount, 1);
assert.equal(passReport.signalsCount, 1);
assert.equal(passReport.cuesCount, 1);
assert.equal(passReport.fuel.used, 256);
assert.match(passReport.summary, /^PASS · 20 ticks · 256 \/ 2048 fuel/);

const failReport = summarizeScriptCheckReport({
  valid: false,
  diagnostics: ["Unexpected '}' at line 4, col 3", 'Fuel exhausted at line 9'],
  source_bytes: 120,
  fuel_limit: 128,
  ticks_run: 1,
  total_fuel_used: 128,
  max_tick_fuel: 128,
  events: [],
  signals: [],
  cues: [],
});
assert.equal(failReport.valid, false);
assert.equal(failReport.badge, 'FAIL');
assert.equal(failReport.level, 'error');
assert.equal(failReport.diagnostics[0].line, 4);
assert.equal(failReport.diagnostics[0].column, 3);
assert.equal(failReport.diagnostics[1].line, 9);
assert.equal(failReport.diagnostics[1].column, null);

const sceneReport = summarizeScriptCheckReport({
  valid: true,
  scripts: [
    {
      entity_id: 'sentinel',
      label: 'Sentinel',
      report: {
        valid: true,
        diagnostics: [],
        source_bytes: 100,
        fuel_limit: 2048,
        ticks_run: 10,
        total_fuel_used: 600,
        max_tick_fuel: 64,
        events: [],
        signals: ['pulse'],
        cues: [],
      },
    },
    {
      entity_id: 'beacon',
      label: 'Beacon',
      report: {
        valid: true,
        diagnostics: [],
        source_bytes: 140,
        fuel_limit: 2048,
        ticks_run: 10,
        total_fuel_used: 800,
        max_tick_fuel: 96,
        events: [{ tick: 10, name: 'citadel.charge', value: 1 }],
        signals: [],
        cues: [{ entity_id: 'beacon', cue: 'hum', tick: 10 }],
      },
    },
  ],
});
assert.equal(sceneReport.valid, true);
assert.equal(sceneReport.eventsCount, 1);
assert.equal(sceneReport.signalsCount, 1);
assert.equal(sceneReport.cuesCount, 1);
assert.equal(sceneReport.fuel.used, 96);

// 4. runLocalScriptQuickCheck diagnostics & deterministic output
const quickOk = runLocalScriptQuickCheck(
  {
    source: [
      'let id = entity_id();',
      'let r = rand_range(7, 1.0, 5.0);',
      'play_cue("spark");',
      'emit_signal("ready");',
      'emit_event("rolled", r);',
    ].join('\n'),
    fuel_limit: 1024,
    params: '{"boost": 2}',
  },
  { ticks: 15 },
);
assert.equal(quickOk.valid, true);
assert.equal(quickOk.ticks_run, 15);
assert.equal(quickOk.events.length, 1);
assert.deepEqual(quickOk.signals, ['ready']);
assert.equal(quickOk.cues.length, 1);
assert.ok(quickOk.builtins_used.includes('entity_id'));
assert.ok(quickOk.builtins_used.includes('rand_range'));
assert.ok(quickOk.builtins_used.includes('play_cue'));

const quickBadSyntax = runLocalScriptQuickCheck({
  source: 'let = 1;\nif true {\n  play_cue("boom");\n',
  fuel_limit: 1024,
  params: '{bad-json',
});
assert.equal(quickBadSyntax.valid, false);
assert.ok(quickBadSyntax.diagnostics.length >= 3);
assert.ok(quickBadSyntax.diagnostics_detail.some((d) => d.line === 1 && d.column === 1));
assert.ok(quickBadSyntax.diagnostics_detail.some((d) => d.line === 2));

// 5. ScriptPanel interactive Check & Dry-Run + Snippet DOM wiring
const root = makeMockRoot([
  'entity',
  'preset',
  'loadPreset',
  'snippet',
  'insertSnippet',
  'enabled',
  'fuel',
  'source',
  'params',
  'budget',
  'check',
  'checkBadge',
  'fuelBar',
  'fuelText',
  'checkCounts',
  'diagnostics',
  'cheatsheet',
  'apply',
  'status',
]);
const panel = new ScriptPanel({
  root,
  context: () => ({
    scene: { entities: { e1: { label: 'Sentinel', components: {} } } },
    selected: 'e1',
  }),
  apply: async () => {},
  onError: (err) => {
    throw err;
  },
});
assert.equal(root.elements.get('snippet').children.length, SCRIPT_SNIPPETS.length);
assert.match(root.elements.get('cheatsheet').textContent, /find_nearest_entity/);
assert.match(root.elements.get('cheatsheet').textContent, /rand_range/);

// Insert VM v2 snippet and run local Check & Dry-Run
root.elements.get('source').value = '';
root.elements.get('snippet').value = 'deterministic_loot_roll';
await root.elements.get('insertSnippet').emit('click');
assert.match(root.elements.get('source').value, /set_rotation_euler/);
assert.match(root.elements.get('source').value, /rand_f32/);

await root.elements.get('check').emit('click');
assert.equal(root.elements.get('checkBadge').textContent, 'PASS');
assert.equal(root.elements.get('checkBadge').dataset.state, 'pass');
assert.match(root.elements.get('fuelBar').style.width, /^\d+%$/);
assert.match(root.elements.get('checkCounts').textContent, /2 cues/);
assert.match(root.elements.get('diagnostics').textContent, /No diagnostics/);
assert.equal(panel.observation().lastCheck.summary.valid, true);

// Inject syntax error and verify FAIL badge + line/col diagnostic output
root.elements.get('source').value = 'if true {\n  play_cue("broken");\n';
await root.elements.get('check').emit('click');
assert.equal(root.elements.get('checkBadge').textContent, 'FAIL');
assert.equal(root.elements.get('checkBadge').dataset.state, 'fail');
assert.match(root.elements.get('diagnostics').textContent, /L1:9 Unclosed/);

// Custom remote checkScript hook works seamlessly
const remotePanel = new ScriptPanel({
  root,
  context: () => ({ scene: { entities: {} }, selected: null }),
  apply: async () => {},
  checkScript: async () => ({
    valid: true,
    diagnostics: [],
    source_bytes: 42,
    fuel_limit: 512,
    ticks_run: 60,
    total_fuel_used: 12000,
    max_tick_fuel: 400,
    events: [{ tick: 1, name: 'ok', value: 1 }],
    signals: ['go'],
    cues: [],
  }),
  onError: (err) => {
    throw err;
  },
});
const remoteSummary = await remotePanel.runCheck({ ticks: 60 });
assert.equal(remoteSummary.badge, 'PASS');
assert.equal(remoteSummary.mode, SCRIPT_CHECK_MODES.SERVER);
assert.equal(remoteSummary.fuel.level, 'warn');
assert.equal(root.elements.get('fuelBar').dataset.level, 'warn');
assert.equal(root.elements.get('fuelBar').style.width, '78%');
assert.equal(root.elements.get('checkBadge').dataset.mode, 'server');

// 5b. Wave 24: ProjectApi.checkScript + POST /api/script-check + 404/offline graceful fallback
{
  const apiCalls = [];
  const mockFetch = async (url, options) => {
    apiCalls.push({ url, options, body: JSON.parse(options.body) });
    if (url.endsWith('/404')) {
      return new Response('Not Found', { status: 404, statusText: 'Not Found' });
    }
    return new Response(
      JSON.stringify({
        ok: true,
        result: {
          valid: true,
          diagnostics: [],
          source_bytes: 18,
          fuel_limit: 2048,
          ticks_run: 60,
          total_fuel_used: 3600,
          max_tick_fuel: 60,
          events: [{ tick: 1, name: 'ping', value: 1 }],
          signals: ['ready'],
          cues: [],
        },
      }),
      { status: 200, headers: { 'Content-Type': 'application/json' } },
    );
  };

  const api = new ProjectApi({ baseUrl: 'http://127.0.0.1:4173', fetchImpl: mockFetch });
  const serverReport = await api.checkScript({
    source: 'emit_signal("ready");',
    dryRunTicks: 60,
    fuelLimit: 2048,
  });
  assert.equal(serverReport.valid, true);
  assert.equal(apiCalls[0].url, `http://127.0.0.1:4173${SCRIPT_CHECK_ENDPOINT}`);
  assert.equal(apiCalls[0].options.method, 'POST');
  assert.deepEqual(apiCalls[0].body, {
    source: 'emit_signal("ready");',
    dry_run_ticks: 60,
    fuel_limit: 2048,
  });

  // scenePath request format
  await api.checkScript({
    scenePath: 'scenes/citadel.scene.json',
    dryRunTicks: 30,
    fuelLimit: 1024,
  });
  assert.deepEqual(apiCalls[1].body, {
    scene_path: 'scenes/citadel.scene.json',
    dry_run_ticks: 30,
    fuel_limit: 1024,
  });

  // HTTP 404 error carries status=404 -> triggers graceful fallback
  let err404 = null;
  try {
    await checkScript({
      source: 'let x = 1;',
      endpoint: 'http://127.0.0.1:4173/404',
      fetchImpl: mockFetch,
    });
  } catch (err) {
    err404 = err;
  }
  assert.ok(err404 && err404.status === 404);
  assert.equal(isScriptCheckFallbackError(err404), true);

  // Offline fetch failure carries offline=true -> triggers graceful fallback
  let errOffline = null;
  try {
    await checkScript({
      source: 'let x = 1;',
      fetchImpl: async () => {
        throw new TypeError('Failed to fetch');
      },
    });
  } catch (err) {
    errOffline = err;
  }
  assert.ok(errOffline && errOffline.offline === true);
  assert.equal(isScriptCheckFallbackError(errOffline), true);

  // ScriptPanel wired to live server report (valid + syntax error) and 404/offline/disconnected fallbacks
  const liveRoot = makeMockRoot([
    'entity',
    'preset',
    'loadPreset',
    'snippet',
    'insertSnippet',
    'enabled',
    'fuel',
    'source',
    'params',
    'budget',
    'check',
    'checkBadge',
    'checkMode',
    'fuelBar',
    'fuelText',
    'checkCounts',
    'diagnostics',
    'cheatsheet',
    'apply',
    'status',
  ]);

  let serverBehavior = 'valid';
  let serverInvocations = 0;
  let connected = true;
  const livePanel = new ScriptPanel({
    root: liveRoot,
    context: () => ({ scene: { entities: {} }, selected: null, connected }),
    apply: async () => {},
    checkScript: async ({ source, fuel_limit, dry_run_ticks }) => {
      serverInvocations += 1;
      if (serverBehavior === '404') {
        return checkScript({
          source,
          dryRunTicks: dry_run_ticks,
          fuelLimit: fuel_limit,
          endpoint: 'http://127.0.0.1:4173/404',
          fetchImpl: mockFetch,
        });
      }
      if (serverBehavior === 'offline') {
        return checkScript({
          source,
          dryRunTicks: dry_run_ticks,
          fuelLimit: fuel_limit,
          fetchImpl: async () => {
            throw new TypeError('network down');
          },
        });
      }
      if (serverBehavior === 'syntax_error') {
        return checkScript({
          source,
          dryRunTicks: dry_run_ticks,
          fuelLimit: fuel_limit,
          fetchImpl: async () =>
            new Response(
              JSON.stringify({
                ok: true,
                result: {
                  valid: false,
                  diagnostics: ['Unexpected token at line 2, col 5'],
                  source_bytes: 24,
                  fuel_limit: 2048,
                  ticks_run: 0,
                  total_fuel_used: 0,
                  max_tick_fuel: 0,
                  events: [],
                  signals: [],
                  cues: [],
                },
              }),
              { status: 200, headers: { 'Content-Type': 'application/json' } },
            ),
        });
      }
      return api.checkScript({ source, dryRunTicks: dry_run_ticks, fuelLimit: fuel_limit });
    },
    onError: (err) => {
      throw err;
    },
  });

  // Live server valid report -> Server VM mode
  const s1 = await livePanel.runCheck();
  assert.equal(s1.valid, true);
  assert.equal(s1.mode, SCRIPT_CHECK_MODES.SERVER);
  assert.equal(liveRoot.elements.get('checkBadge').dataset.mode, 'server');
  assert.equal(liveRoot.elements.get('checkMode').textContent, 'Server VM');
  assert.match(liveRoot.elements.get('status').textContent, /Server VM/);

  // Live server syntax error -> Server VM FAIL report
  serverBehavior = 'syntax_error';
  const s2 = await livePanel.runCheck();
  assert.equal(s2.valid, false);
  assert.equal(s2.mode, SCRIPT_CHECK_MODES.SERVER);
  assert.equal(liveRoot.elements.get('checkBadge').textContent, 'FAIL');
  assert.match(liveRoot.elements.get('diagnostics').textContent, /L2:5 Unexpected token/);

  // Server 404 -> graceful fallback to Local Quick-Check
  serverBehavior = '404';
  const s3 = await livePanel.runCheck();
  assert.equal(s3.valid, true);
  assert.equal(s3.mode, SCRIPT_CHECK_MODES.LOCAL);
  assert.equal(liveRoot.elements.get('checkBadge').dataset.mode, 'local');
  assert.equal(liveRoot.elements.get('checkMode').textContent, 'Local Quick-Check');
  assert.ok(livePanel.observation().lastCheck.fallbackReason);
  assert.match(liveRoot.elements.get('diagnostics').textContent, /Fallback to Local Quick-Check/);

  // Network offline -> graceful fallback to Local Quick-Check
  serverBehavior = 'offline';
  const s4 = await livePanel.runCheck();
  assert.equal(s4.valid, true);
  assert.equal(s4.mode, SCRIPT_CHECK_MODES.LOCAL);

  // Disconnected -> skips server entirely
  const callsBeforeOffline = serverInvocations;
  connected = false;
  const s5 = await livePanel.runCheck();
  assert.equal(serverInvocations, callsBeforeOffline);
  assert.equal(s5.mode, SCRIPT_CHECK_MODES.LOCAL);
}

// 5b. Wave 28 VM v6 builtins in cheatsheet + ProjectApi.perfAudit / fetchPerfAudit
{
  const allRefBuiltins = SCRIPT_BUILTIN_REFERENCE.flatMap((group) => group.builtins);
  for (const expected of [
    'rand_int(min, max)',
    'vec_length(v)',
    'reflect(v, normal)',
    'angle_between(a, b)',
    'cooldown_ready(name, interval_ticks)',
    'ease_in(t)',
    'ease_out(t)',
    'ease_in_out(t)',
    'sign(x)',
    'wrap(x, lo, hi)',
    'move_toward_angle(current_rad, target_rad, max_delta)',
    'inverse_lerp(a, b, x)',
    'remap(x, in_lo, in_hi, out_lo, out_hi)',
    'damp(current, target, rate, dt)',
    'lerp_angle(a, b, t)',
    'ping_pong(t, length)',
    'fract(x)',
    'get_parent([entity_id])',
    'get_children_count([entity_id])',
    'has_component([entity_id,] kind)',
    'get_entity_rotation(entity_id)',
    'get_entity_scale(entity_id)',
    'is_active([entity_id])',
    'count_entities_with_component(kind)',
    'find_nearest_with_component(kind[, max_dist])',
    'lerp_vec2(a, b, t)',
    'lerp_vec3(a, b, t)',
    'move_toward_vec2(current, target, max_delta)',
    'move_toward_vec3(current, target, max_delta)',
  ]) {
    assert.ok(
      allRefBuiltins.includes(expected),
      `SCRIPT_BUILTIN_REFERENCE missing Wave 28/32/33/35/38 VM v6–v10 builtin: ${expected}`,
    );
  }

  assert.equal(PERF_AUDIT_ENDPOINT, '/api/perf-audit');

  // Valid "ok" envelope via ProjectApi.perfAudit
  const recordedCalls = [];
  const okApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      recordedCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            status: 'ok',
            advisory_count: 0,
            checks: [
              { id: 'desktop_release_profile', status: 'ok' },
              { id: 'wasm_release_profile', status: 'ok' },
              { id: 'physics_solver_stripping', status: 'ok' },
            ],
          },
        }),
      };
    },
  });
  const okAudit = await okApi.perfAudit();
  assert.equal(recordedCalls.length, 1);
  assert.equal(recordedCalls[0].url, 'http://127.0.0.1:4199/api/perf-audit');
  assert.equal(recordedCalls[0].init.method, 'GET');
  assert.equal(recordedCalls[0].init.cache, 'no-store');
  assert.equal(okAudit.status, 'ok');
  assert.equal(okAudit.advisory_count, 0);
  assert.equal(okAudit.checks.length, 3);

  // Valid "advisory" envelope via standalone fetchPerfAudit
  const advAudit = await fetchPerfAudit({
    baseUrl: 'http://127.0.0.1:4199',
    fetchImpl: async () => ({
      ok: true,
      status: 200,
      json: async () => ({
        ok: true,
        result: {
          status: 'advisory',
          advisory_count: 2,
          checks: [
            { id: 'desktop_release_profile', status: 'advisory' },
            { id: 'wasm_release_profile', status: 'advisory' },
            { id: 'physics_solver_stripping', status: 'ok' },
          ],
        },
      }),
    }),
  });
  assert.equal(advAudit.status, 'advisory');
  assert.equal(advAudit.advisory_count, 2);

  // HTTP 404 structured error preserves status & code
  await assert.rejects(
    () =>
      fetchPerfAudit({
        fetchImpl: async () => ({
          ok: false,
          status: 404,
          statusText: 'Not Found',
          json: async () => ({
            ok: false,
            error: { code: 'not_found', message: 'Endpoint not enabled' },
          }),
        }),
      }),
    (err) => err.status === 404 && err.code === 'not_found',
  );

  // Non-JSON HTTP 500 preserves status
  await assert.rejects(
    () =>
      fetchPerfAudit({
        fetchImpl: async () => ({
          ok: false,
          status: 500,
          json: async () => {
            throw new SyntaxError('invalid json');
          },
        }),
      }),
    (err) => err.status === 500,
  );

  // Network offline sets error.offline = true
  await assert.rejects(
    () =>
      fetchPerfAudit({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );

  // Missing fetchImpl sets error.offline = true
  await assert.rejects(
    () => fetchPerfAudit({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 5c. Wave 31: ProjectApi.context / fetchProjectContext (`GET /api/context`)
{
  assert.equal(CONTEXT_ENDPOINT, '/api/context');

  const recordedContextCalls = [];
  const contextApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      recordedContextCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            project: { name: 'Sky Citadel', entry_scene: 'scenes/citadel.scene.json' },
            entry_scene: {
              path: 'scenes/citadel.scene.json',
              entity_count: 9,
              script_entity_count: 2,
              truncated: false,
              entities: [],
            },
            performance_readiness: { status: 'ok', advisory_count: 0, checks: [] },
          },
        }),
      };
    },
  });

  // Default GET /api/context with no query parameters
  const defaultCtx = await contextApi.context();
  assert.equal(recordedContextCalls.length, 1);
  assert.equal(recordedContextCalls[0].url, 'http://127.0.0.1:4199/api/context');
  assert.equal(recordedContextCalls[0].init.method, 'GET');
  assert.equal(recordedContextCalls[0].init.cache, 'no-store');
  assert.equal(defaultCtx.project.name, 'Sky Citadel');
  assert.equal(defaultCtx.entry_scene.script_entity_count, 2);

  // Query param encoding for scene + maxEntities
  await contextApi.context({ scene: 'scenes/alt level.scene.json', maxEntities: 12 });
  assert.equal(
    recordedContextCalls[1].url,
    'http://127.0.0.1:4199/api/context?scene=scenes%2Falt+level.scene.json&max_entities=12',
  );

  // Standalone fetchProjectContext with only maxEntities
  await fetchProjectContext({
    baseUrl: 'http://127.0.0.1:4199',
    maxEntities: 32,
    fetchImpl: async (url, init) => {
      recordedContextCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({ ok: true, result: { ok: true } }),
      };
    },
  });
  assert.equal(recordedContextCalls[2].url, 'http://127.0.0.1:4199/api/context?max_entities=32');

  // HTTP 404 structured error preserves status & code
  await assert.rejects(
    () =>
      fetchProjectContext({
        scene: 'scenes/missing.scene.json',
        fetchImpl: async () => ({
          ok: false,
          status: 404,
          statusText: 'Not Found',
          json: async () => ({
            ok: false,
            error: { code: 'scene_not_found', message: 'Scene not found' },
          }),
        }),
      }),
    (err) => err.status === 404 && err.code === 'scene_not_found',
  );

  // Non-JSON HTTP 500 preserves status
  await assert.rejects(
    () =>
      fetchProjectContext({
        fetchImpl: async () => ({
          ok: false,
          status: 500,
          json: async () => {
            throw new SyntaxError('invalid json');
          },
        }),
      }),
    (err) => err.status === 500,
  );

  // Network offline sets error.offline = true
  await assert.rejects(
    () =>
      fetchProjectContext({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );

  // Missing fetchImpl sets error.offline = true
  await assert.rejects(
    () => fetchProjectContext({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 5d. Wave 34: ProjectApi.scriptCheckAllScenes & ProjectApi.findEntities
{
  assert.equal(FIND_ENDPOINT, '/api/find');

  const calls = [];
  const abortController = new AbortController();
  const api = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      calls.push({ url, init, body: init.body ? JSON.parse(init.body) : null });
      if (url.includes('/api/script-check')) {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            ok: true,
            result: {
              mode: 'all_scenes',
              ok: true,
              scenes_checked: 2,
              scenes_truncated: false,
              total_scripts: 3,
              passed_scripts: 3,
              failed_scripts: 0,
              scenes: [],
            },
          }),
        };
      }
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            query: { label: 'Sentinel', component: 'engine.script@1', scene: null, limit: 16 },
            scenes_scanned: 1,
            scenes_truncated: false,
            total_matches: 1,
            truncated: false,
            matches: [
              {
                scene: 'scenes/citadel.scene.json',
                id: '40000000-0000-4000-8000-000000000008',
                label: 'Orbiting Sentinel Crystal',
                components: ['engine.script@1'],
              },
            ],
          },
        }),
      };
    },
  });

  // ProjectApi.scriptCheckAllScenes POSTs { all_scenes: true, dry_run_ticks, fuel_limit }
  const allScenesReport = await api.scriptCheckAllScenes({
    dryRunTicks: 30,
    fuelLimit: 4096,
    signal: abortController.signal,
  });
  assert.equal(calls[0].url, 'http://127.0.0.1:4199/api/script-check');
  assert.equal(calls[0].init.method, 'POST');
  assert.equal(calls[0].init.signal, abortController.signal);
  assert.deepEqual(calls[0].body, {
    all_scenes: true,
    dry_run_ticks: 30,
    fuel_limit: 4096,
  });
  assert.equal(allScenesReport.mode, 'all_scenes');
  assert.equal(allScenesReport.passed_scripts, 3);

  // scriptCheckAllScenes 404, non-JSON 500, offline & missing fetchImpl
  await assert.rejects(
    () =>
      scriptCheckAllScenes({
        fetchImpl: async () => ({
          ok: false,
          status: 404,
          statusText: 'Not Found',
          json: async () => ({ ok: false, error: { code: 'not_found', message: 'Missing route' } }),
        }),
      }),
    (err) => err.status === 404 && err.code === 'not_found',
  );
  await assert.rejects(
    () =>
      scriptCheckAllScenes({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => scriptCheckAllScenes({ fetchImpl: null }),
    (err) => err.offline === true,
  );

  // ProjectApi.findEntities default GET /api/find
  const defaultFind = await api.findEntities();
  assert.equal(calls[1].url, 'http://127.0.0.1:4199/api/find');
  assert.equal(calls[1].init.method, 'GET');
  assert.equal(calls[1].init.cache, 'no-store');
  assert.equal(defaultFind.total_matches, 1);

  // ProjectApi.findEntities URL-encoded query parameters + signal
  await api.findEntities({
    label: 'Sentinel Crystal',
    component: 'engine.script@1',
    scene: 'scenes/citadel.scene.json',
    limit: 16,
    signal: abortController.signal,
  });
  assert.equal(
    calls[2].url,
    'http://127.0.0.1:4199/api/find?label=Sentinel+Crystal&component=engine.script%401&scene=scenes%2Fcitadel.scene.json&limit=16',
  );
  assert.equal(calls[2].init.signal, abortController.signal);

  // findEntities 404, non-JSON 500, offline & missing fetchImpl
  await assert.rejects(
    () =>
      findEntities({
        scene: 'scenes/missing.scene.json',
        fetchImpl: async () => ({
          ok: false,
          status: 404,
          statusText: 'Not Found',
          json: async () => ({
            ok: false,
            error: { code: 'find_scene_not_found', message: 'Scene not found' },
          }),
        }),
      }),
    (err) => err.status === 404 && err.code === 'find_scene_not_found',
  );
  await assert.rejects(
    () =>
      findEntities({
        fetchImpl: async () => ({
          ok: false,
          status: 500,
          json: async () => {
            throw new SyntaxError('invalid json');
          },
        }),
      }),
    (err) => err.status === 500,
  );
  await assert.rejects(
    () =>
      findEntities({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => findEntities({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 5e. Wave 35: ProjectApi.assetAudit / assetAudit (`GET /api/asset-audit`)
{
  assert.equal(ASSET_AUDIT_ENDPOINT, '/api/asset-audit');

  const auditCalls = [];
  const abortController = new AbortController();
  const auditApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      auditCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            status: 'ok',
            scenes_scanned: 2,
            assets_scanned: 5,
            total_asset_bytes: 12345,
            missing_count: 0,
            orphan_count: 1,
            largest_assets: [],
          },
        }),
      };
    },
  });

  const defaultAudit = await auditApi.assetAudit();
  assert.equal(auditCalls[0].url, 'http://127.0.0.1:4199/api/asset-audit');
  assert.equal(auditCalls[0].init.method, 'GET');
  assert.equal(auditCalls[0].init.cache, 'no-store');
  assert.equal(defaultAudit.status, 'ok');
  assert.equal(defaultAudit.total_asset_bytes, 12345);

  await auditApi.assetAudit({ top: 5, signal: abortController.signal });
  assert.equal(auditCalls[1].url, 'http://127.0.0.1:4199/api/asset-audit?top=5');
  assert.equal(auditCalls[1].init.signal, abortController.signal);

  await assert.rejects(
    () =>
      assetAudit({
        top: 0,
        fetchImpl: async () => ({
          ok: false,
          status: 400,
          statusText: 'Bad Request',
          json: async () => ({
            ok: false,
            error: { code: 'invalid_asset_audit_options', message: 'top must be 1..=50' },
          }),
        }),
      }),
    (err) => err.status === 400 && err.code === 'invalid_asset_audit_options',
  );
  await assert.rejects(
    () =>
      assetAudit({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => assetAudit({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 5f. Wave 36: ProjectApi.health / projectHealth (`GET /api/health`)
{
  assert.equal(HEALTH_ENDPOINT, '/api/health');

  const healthCalls = [];
  const abortController = new AbortController();
  const healthApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      healthCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            passed: true,
            status: 'ok',
            issue_count: 0,
            advisory_count: 0,
            issues: [],
            scripts: { ok: true, total_scripts: 2, passed_scripts: 2, failed_scripts: 0 },
            assets: { status: 'ok', missing_count: 0, orphan_count: 0, total_asset_bytes: 0 },
          },
        }),
      };
    },
  });

  const defaultHealth = await healthApi.health();
  assert.equal(healthCalls[0].url, 'http://127.0.0.1:4199/api/health');
  assert.equal(healthCalls[0].init.method, 'GET');
  assert.equal(healthCalls[0].init.cache, 'no-store');
  assert.equal(defaultHealth.passed, true);
  assert.equal(defaultHealth.status, 'ok');

  await healthApi.health({ dryRunTicks: 15, signal: abortController.signal });
  assert.equal(healthCalls[1].url, 'http://127.0.0.1:4199/api/health?dry_run_ticks=15');
  assert.equal(healthCalls[1].init.signal, abortController.signal);

  await assert.rejects(
    () =>
      projectHealth({
        dryRunTicks: 999,
        fetchImpl: async () => ({
          ok: false,
          status: 400,
          statusText: 'Bad Request',
          json: async () => ({
            ok: false,
            error: { code: 'invalid_health_options', message: 'dry_run_ticks out of bounds' },
          }),
        }),
      }),
    (err) => err.status === 400 && err.code === 'invalid_health_options',
  );
  await assert.rejects(
    () =>
      projectHealth({
        fetchImpl: async () => ({
          ok: false,
          status: 404,
          statusText: 'Not Found',
          json: async () => ({ ok: false, error: { code: 'not_found', message: 'Missing route' } }),
        }),
      }),
    (err) => err.status === 404 && err.code === 'not_found',
  );
  await assert.rejects(
    () =>
      projectHealth({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => projectHealth({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 5g. Wave 37: ProjectApi.sceneTree (`GET /api/scene-tree`) + Check All Scenes ScriptPanel flow
{
  assert.equal(SCENE_TREE_ENDPOINT, '/api/scene-tree');

  const treeCalls = [];
  const abortController = new AbortController();
  const treeApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      treeCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            scene: 'scenes/hub.scene.json',
            entity_count: 10,
            root_count: 3,
            max_depth_seen: 4,
            cycles_detected: 0,
            dangling_parents: 0,
            truncated: false,
            roots: [],
          },
        }),
      };
    },
  });

  const defaultTree = await treeApi.sceneTree();
  assert.equal(treeCalls[0].url, 'http://127.0.0.1:4199/api/scene-tree');
  assert.equal(treeCalls[0].init.method, 'GET');
  assert.equal(treeCalls[0].init.cache, 'no-store');
  assert.equal(defaultTree.scene, 'scenes/hub.scene.json');

  await treeApi.sceneTree({
    scene: 'scenes/citadel.scene.json',
    maxDepth: 4,
    maxNodes: 50,
    signal: abortController.signal,
  });
  assert.equal(
    treeCalls[1].url,
    'http://127.0.0.1:4199/api/scene-tree?scene=scenes%2Fcitadel.scene.json&max_depth=4&max_nodes=50',
  );
  assert.equal(treeCalls[1].init.signal, abortController.signal);

  await assert.rejects(
    () =>
      sceneTree({
        scene: '../escape.scene.json',
        fetchImpl: async () => ({
          ok: false,
          status: 403,
          statusText: 'Forbidden',
          json: async () => ({
            ok: false,
            error: { code: 'path_outside_project', message: 'Outside project root' },
          }),
        }),
      }),
    (err) => err.status === 403 && err.code === 'path_outside_project',
  );
  await assert.rejects(
    () =>
      sceneTree({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => sceneTree({ fetchImpl: null }),
    (err) => err.offline === true,
  );

  // Pure summarizeAllScenesScriptReport: all-pass, partial-failure, 0-scripts, offline
  const allPass = summarizeAllScenesScriptReport({
    mode: 'all_scenes',
    ok: true,
    scenes_checked: 2,
    scenes_truncated: false,
    total_scripts: 3,
    passed_scripts: 3,
    failed_scripts: 0,
    scenes: [
      { scene: 'scenes/a.scene.json', ok: true, scripts: [] },
      { scene: 'scenes/b.scene.json', ok: true, scripts: [] },
    ],
  });
  assert.equal(allPass.valid, true);
  assert.equal(allPass.badge, 'PASS');
  assert.equal(allPass.summaryText, 'PASS · 3/3 scripts across 2 scenes');

  const zeroScripts = summarizeAllScenesScriptReport({
    mode: 'all_scenes',
    ok: true,
    scenes_checked: 1,
    scenes_truncated: false,
    total_scripts: 0,
    passed_scripts: 0,
    failed_scripts: 0,
    scenes: [{ scene: 'scenes/empty.scene.json', ok: true, scripts: [] }],
  });
  assert.equal(zeroScripts.valid, true);
  assert.equal(zeroScripts.summaryText, 'PASS · 0 scripts across 1 scene');

  const partialFail = summarizeAllScenesScriptReport({
    mode: 'all_scenes',
    ok: false,
    scenes_checked: 2,
    scenes_truncated: false,
    total_scripts: 2,
    passed_scripts: 1,
    failed_scripts: 1,
    scenes: [
      {
        scene: 'scenes/broken.scene.json',
        ok: false,
        scripts: [
          {
            entity_id: 'e-bad',
            label: '<script>alert(1)</script> Turret',
            report: { valid: false, diagnostics: ['<img src=x onerror=alert(1)> syntax error'] },
          },
        ],
      },
    ],
  });
  assert.equal(partialFail.valid, false);
  assert.equal(partialFail.badge, 'FAIL');
  assert.equal(partialFail.failures.length, 1);
  assert.equal(partialFail.summaryText, 'FAIL · 1/2 scripts failed across 2 scenes');

  const offlineSummary = summarizeAllScenesScriptReport(null);
  assert.equal(offlineSummary.badge, 'OFFLINE');
  assert.equal(offlineSummary.tone, 'offline');

  // ScriptPanel #script-check-all-btn DOM wiring, XSS-safe textContent-only rendering & 404/offline fallback
  const makeSafeNode = (attrs = {}) => {
    const base = makeMockElement(attrs);
    let innerHtmlWrites = 0;
    Object.defineProperty(base, 'innerHTML', {
      get() {
        return '';
      },
      set() {
        innerHtmlWrites += 1;
        throw new Error('checkAllResults must never assign innerHTML');
      },
    });
    Object.defineProperty(base, 'innerHtmlWrites', {
      get() {
        return innerHtmlWrites;
      },
    });
    base.replaceChildren = (...nodes) => {
      base.children.length = 0;
      base.children.push(...nodes);
    };
    return base;
  };
  const safeDoc = {
    createElement: () => makeSafeNode(),
  };
  const allRoot = makeMockRoot([
    'entity',
    'preset',
    'loadPreset',
    'snippet',
    'insertSnippet',
    'enabled',
    'fuel',
    'source',
    'params',
    'budget',
    'check',
    'checkAll',
    'checkBadge',
    'checkCounts',
    'diagnostics',
    'cheatsheet',
    'apply',
    'status',
  ]);
  const safeResultsEl = makeSafeNode({ dataset: { script: 'checkAllResults' } });
  safeResultsEl.ownerDocument = safeDoc;
  allRoot.elements.set('checkAllResults', safeResultsEl);

  let allScenesMode = 'fail';
  let allScenesTicksSeen = null;
  const allPanel = new ScriptPanel({
    root: allRoot,
    context: () => ({ scene: { entities: {} }, selected: null, connected: true }),
    apply: async () => {},
    onCheckAllScenes: async ({ dryRunTicks }) => {
      allScenesTicksSeen = dryRunTicks;
      if (allScenesMode === '404') {
        const err = new Error('404: Not Found');
        err.status = 404;
        throw err;
      }
      if (allScenesMode === 'offline') {
        const err = new TypeError('Failed to fetch');
        err.offline = true;
        throw err;
      }
      if (allScenesMode === 'pass') {
        return {
          mode: 'all_scenes',
          ok: true,
          scenes_checked: 2,
          scenes_truncated: false,
          total_scripts: 2,
          passed_scripts: 2,
          failed_scripts: 0,
          scenes: [],
        };
      }
      return {
        mode: 'all_scenes',
        ok: false,
        scenes_checked: 2,
        scenes_truncated: false,
        total_scripts: 2,
        passed_scripts: 1,
        failed_scripts: 1,
        scenes: [
          {
            scene: 'scenes/citadel.scene.json',
            ok: false,
            scripts: [
              {
                entity_id: 'e-1',
                label: '<script>alert(1)</script> Beacon',
                report: { valid: false, diagnostics: ['<img src=x onerror=alert(1)> bad token'] },
              },
            ],
          },
        ],
      };
    },
    onError: (err) => {
      throw err;
    },
  });

  await allRoot.elements.get('checkAll').emit('click');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(allScenesTicksSeen, 10);
  assert.equal(allRoot.elements.get('checkBadge').textContent, 'FAIL');
  assert.equal(safeResultsEl.hidden, false);
  assert.equal(safeResultsEl.innerHtmlWrites, 0);
  assert.equal(
    safeResultsEl.children[1].children[0].textContent,
    'scenes/citadel.scene.json · <script>alert(1)</script> Beacon: <img src=x onerror=alert(1)> bad token',
  );

  allScenesMode = 'pass';
  const passSummary = await allPanel.runCheckAllScenes();
  assert.equal(passSummary.valid, true);
  assert.equal(allRoot.elements.get('checkBadge').textContent, 'PASS');

  allScenesMode = '404';
  const res404 = await allPanel.runCheckAllScenes();
  assert.equal(res404.badge, 'OFFLINE');
  assert.match(allPanel.observation().lastAllScenesCheck.error, /404: Not Found/);

  allScenesMode = 'offline';
  const resOff = await allPanel.runCheckAllScenes();
  assert.equal(resOff.badge, 'OFFLINE');
  assert.match(allPanel.observation().lastAllScenesCheck.error, /Failed to fetch/);
}

// 5h. Wave 38: ProjectApi.budget / sceneBudget (`GET /api/budget`)
{
  assert.equal(BUDGET_ENDPOINT, '/api/budget');

  const budgetCalls = [];
  const abortController = new AbortController();
  const budgetApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      budgetCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            passed: true,
            status: 'ok',
            scenes_scanned: 1,
            scenes_truncated: false,
            warnings_count: 0,
            exceeded_count: 0,
            limits: {
              local_lights: 16,
              local_shadow_faces: 12,
              scripts: 256,
              render_views: 4,
              post_effects: 4,
            },
            scenes: [],
          },
        }),
      };
    },
  });

  const defaultBudget = await budgetApi.budget();
  assert.equal(budgetCalls[0].url, 'http://127.0.0.1:4199/api/budget');
  assert.equal(budgetCalls[0].init.method, 'GET');
  assert.equal(budgetCalls[0].init.cache, 'no-store');
  assert.equal(defaultBudget.passed, true);
  assert.equal(defaultBudget.status, 'ok');

  await budgetApi.budget({ scene: 'scenes/citadel.scene.json', signal: abortController.signal });
  assert.equal(
    budgetCalls[1].url,
    'http://127.0.0.1:4199/api/budget?scene=scenes%2Fcitadel.scene.json',
  );
  assert.equal(budgetCalls[1].init.signal, abortController.signal);

  await assert.rejects(
    () =>
      sceneBudget({
        scene: '../escape.scene.json',
        fetchImpl: async () => ({
          ok: false,
          status: 403,
          statusText: 'Forbidden',
          json: async () => ({
            ok: false,
            error: { code: 'path_outside_project', message: 'Outside project root' },
          }),
        }),
      }),
    (err) => err.status === 403 && err.code === 'path_outside_project',
  );
  await assert.rejects(
    () =>
      sceneBudget({
        scene: 'scenes/missing.scene.json',
        fetchImpl: async () => ({
          ok: false,
          status: 404,
          statusText: 'Not Found',
          json: async () => ({
            ok: false,
            error: { code: 'budget_scene_not_found', message: 'Scene not found' },
          }),
        }),
      }),
    (err) => err.status === 404 && err.code === 'budget_scene_not_found',
  );
  await assert.rejects(
    () =>
      sceneBudget({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => sceneBudget({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 5i. Wave 40: ProjectApi.schema / componentSchema (`GET /api/schema`)
{
  assert.equal(SCHEMA_ENDPOINT, '/api/schema');

  const schemaCalls = [];
  const abortController = new AbortController();
  const schemaApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      schemaCalls.push({ url, init });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            mode: url.includes('component=') ? 'component' : 'list',
            count: 2,
            components: [
              { kind: 'engine.material@1', description: 'PBR surface material' },
              { kind: 'engine.light@1', description: '3D light source' },
            ],
          },
        }),
      };
    },
  });

  const listResult = await schemaApi.schema();
  assert.equal(schemaCalls[0].url, 'http://127.0.0.1:4199/api/schema');
  assert.equal(schemaCalls[0].init.method, 'GET');
  assert.equal(schemaCalls[0].init.cache, 'no-store');
  assert.equal(listResult.mode, 'list');
  assert.equal(listResult.count, 2);

  await schemaApi.schema({ filter: 'light', signal: abortController.signal });
  assert.equal(schemaCalls[1].url, 'http://127.0.0.1:4199/api/schema?filter=light');
  assert.equal(schemaCalls[1].init.signal, abortController.signal);

  const compResult = await schemaApi.schema({ component: 'engine.material@1' });
  assert.equal(
    schemaCalls[2].url,
    'http://127.0.0.1:4199/api/schema?component=engine.material%401',
  );
  assert.equal(compResult.mode, 'component');

  await assert.rejects(
    () =>
      componentSchema({
        component: 'engine.materail@1',
        fetchImpl: async () => ({
          ok: false,
          status: 404,
          statusText: 'Not Found',
          json: async () => ({
            ok: false,
            error: {
              code: 'unknown_component_schema',
              message: 'Unknown component schema',
              details: { suggestions: ['engine.material@1'] },
            },
          }),
        }),
      }),
    (err) =>
      err.status === 404 &&
      err.code === 'unknown_component_schema' &&
      err.details?.suggestions?.[0] === 'engine.material@1',
  );
  await assert.rejects(
    () =>
      componentSchema({
        fetchImpl: async () => ({
          ok: false,
          status: 403,
          statusText: 'Forbidden',
          json: async () => ({
            ok: false,
            error: { code: 'forbidden_origin', message: 'Cross-origin denied' },
          }),
        }),
      }),
    (err) => err.status === 403 && err.code === 'forbidden_origin',
  );
  await assert.rejects(
    () =>
      componentSchema({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => componentSchema({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 5j. Wave 43: ProjectApi.perfFix (`POST /api/perf-fix`), sceneBudget & string sceneTree shorthand
{
  assert.equal(PERF_FIX_ENDPOINT, '/api/perf-fix');

  const fixCalls = [];
  const abortController = new AbortController();
  const fixApi = new ProjectApi({
    baseUrl: 'http://127.0.0.1:4199/',
    fetchImpl: async (url, init) => {
      fixCalls.push({ url, init, body: init?.body ? JSON.parse(init.body) : null });
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          result: {
            dry_run: Boolean(init?.body && JSON.parse(init.body).dry_run),
            changed: true,
            file: 'Cargo.toml',
            changes: ['Set opt-level = 3'],
          },
        }),
      };
    },
  });

  const dryRes = await fixApi.perfFix(true);
  assert.equal(fixCalls[0].url, 'http://127.0.0.1:4199/api/perf-fix');
  assert.equal(fixCalls[0].init.method, 'POST');
  assert.deepEqual(fixCalls[0].body, { dry_run: true });
  assert.equal(dryRes.dry_run, true);
  assert.equal(dryRes.changed, true);

  await fixApi.perfFix({ dryRun: false, signal: abortController.signal });
  assert.deepEqual(fixCalls[1].body, { dry_run: false });
  assert.equal(fixCalls[1].init.signal, abortController.signal);

  await fixApi.sceneTree('scenes/citadel.scene.json');
  assert.equal(
    fixCalls[2].url,
    'http://127.0.0.1:4199/api/scene-tree?scene=scenes%2Fcitadel.scene.json',
  );

  await fixApi.sceneBudget('scenes/citadel.scene.json');
  assert.equal(
    fixCalls[3].url,
    'http://127.0.0.1:4199/api/budget?scene=scenes%2Fcitadel.scene.json',
  );

  await assert.rejects(
    () =>
      perfFix({
        fetchImpl: async () => ({
          ok: false,
          status: 403,
          statusText: 'Forbidden',
          json: async () => ({
            ok: false,
            error: { code: 'forbidden_origin', message: 'Cross-origin denied' },
          }),
        }),
      }),
    (err) => err.status === 403 && err.code === 'forbidden_origin',
  );
  await assert.rejects(
    () =>
      perfFix({
        fetchImpl: async () => {
          throw new TypeError('Failed to fetch');
        },
      }),
    (err) => err.offline === true,
  );
  await assert.rejects(
    () => perfFix({ fetchImpl: null }),
    (err) => err.offline === true,
  );
}

// 6. Verify Studio HTML, CSS & app.js markers for Wave 23/24 Sky Dome & Script-Check UI
const appJs = readFileSync(new URL('../../web/app.js', import.meta.url), 'utf8');
for (const marker of [
  "from './project-api.js'",
  'checkScript:',
  'onCheckAllScenes:',
  'apiScriptCheckAllScenes',
]) {
  assert.ok(appJs.includes(marker), `web/app.js missing Wave 24/37 marker: ${marker}`);
}
const indexHtml = readFileSync(new URL('../../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'id="effects-sky-section"',
  'data-effect="skyEnabled"',
  'data-effect="skyPresetDaylight"',
  'data-effect="skyPresetGoldenHour"',
  'data-effect="skyPresetTwilight"',
  'data-effect="skyPresetOvercast"',
  'data-effect="shadowCascades"',
  'data-effect="shadowCascadeSplit"',
  'data-effect="shadowCascadeBlend"',
  'data-script="snippet"',
  'data-script="insertSnippet"',
  'data-script="check"',
  'id="script-check-all-btn"',
  'data-script="checkAll"',
  'Check All Scenes',
  'id="script-check-card"',
  'data-script="checkBadge"',
  'data-script="fuelBar"',
  'data-script="diagnostics"',
  'data-script="cheatsheet"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 23/37 marker: ${marker}`);
}

const styleCss = readFileSync(new URL('../../web/style.css', import.meta.url), 'utf8');
for (const marker of [
  '.effect-sky-section',
  '.effect-sky-presets',
  '.script-check-card',
  '.script-check-badge',
  '.script-fuel-bar',
  '.script-diagnostics',
  '.script-check-all-btn',
  '.script-check-all-results',
]) {
  assert.ok(styleCss.includes(marker), `web/style.css missing Wave 23/37 marker: ${marker}`);
}

console.log(
  JSON.stringify({
    ok: true,
    cases: [
      'vm v2 snippets & vm v2/v3/v4/v5/v6/v7/v8/v9/v10/v11/v12/v13 builtins cheatsheet',
      'fuel budget formatting & thresholds',
      'rust script-check report summarization',
      'local quick-check diagnostics & bounds',
      'script panel check & dry-run dom wiring',
      'project-api post /api/script-check & 404/offline fallback',
      'project-api get /api/perf-audit ok/advisory/error/offline handling',
      'project-api get /api/context query encoding & error/offline handling',
      'project-api scriptCheckAllScenes & findEntities query/error/offline handling',
      'project-api get /api/asset-audit query & error/offline handling',
      'project-api get /api/health query & error/offline handling',
      'project-api get /api/scene-tree & studio Check All Scenes script button',
      'project-api get /api/budget query & error/offline handling',
      'project-api get /api/schema query & error/offline handling',
      'project-api post /api/perf-fix & sceneBudget/sceneTree shorthands',
      'studio html, css & app.js markers',
    ],
  }),
);
