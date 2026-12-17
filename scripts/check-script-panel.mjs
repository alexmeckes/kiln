// Pure-Node verification for Wave 23 Studio Live Script-Check, Fuel Diagnostics & VM v2 Builtins.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  SCRIPT_BUILTIN_REFERENCE,
  SCRIPT_PRESETS,
  SCRIPT_SNIPPETS,
  ScriptPanel,
  findScriptSnippet,
  formatFuelBudget,
  runLocalScriptQuickCheck,
  summarizeScriptCheckReport,
  validateScriptSourceClient,
} from '../web/script-panel.js';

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
assert.equal(remoteSummary.fuel.level, 'warn');
assert.equal(root.elements.get('fuelBar').dataset.level, 'warn');
assert.equal(root.elements.get('fuelBar').style.width, '78%');

// 6. Verify Studio HTML & CSS markers for Wave 23 Sky Dome & Script-Check UI
const indexHtml = readFileSync(new URL('../web/index.html', import.meta.url), 'utf8');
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
  'id="script-check-card"',
  'data-script="checkBadge"',
  'data-script="fuelBar"',
  'data-script="diagnostics"',
  'data-script="cheatsheet"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 23 marker: ${marker}`);
}

const styleCss = readFileSync(new URL('../web/style.css', import.meta.url), 'utf8');
for (const marker of [
  '.effect-sky-section',
  '.effect-sky-presets',
  '.script-check-card',
  '.script-check-badge',
  '.script-fuel-bar',
  '.script-diagnostics',
]) {
  assert.ok(styleCss.includes(marker), `web/style.css missing Wave 23 marker: ${marker}`);
}

console.log(
  JSON.stringify({
    ok: true,
    cases: [
      'vm v2 snippets & builtins cheatsheet',
      'fuel budget formatting & thresholds',
      'rust script-check report summarization',
      'local quick-check diagnostics & bounds',
      'script panel check & dry-run dom wiring',
      'studio html & css markers',
    ],
  }),
);
