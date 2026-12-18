// Pure-Node verification for Wave 29 Kiln Studio Live Perf Readiness Toolbar Pill (`GET /api/perf-audit`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  PERF_PILL_CLASSES,
  createPerfAuditController,
  formatByteSize,
  summarizePerfAudit,
  summarizeProjectHealth,
} from '../web/perf-audit-ui.js';

function makeClassList() {
  const classes = new Set();
  return {
    add: (...names) => names.forEach((n) => classes.add(n)),
    remove: (...names) => names.forEach((n) => classes.delete(n)),
    toggle(name, force) {
      if (force === undefined) {
        if (classes.has(name)) {
          classes.delete(name);
          return false;
        }
        classes.add(name);
        return true;
      }
      if (force) classes.add(name);
      else classes.delete(name);
      return Boolean(force);
    },
    contains: (name) => classes.has(name),
    toArray: () => [...classes].sort(),
  };
}

function makeMockNode(tag = 'div', doc = null) {
  const listeners = new Map();
  const attributes = new Map();
  const children = [];
  let innerHtmlWrites = 0;
  const node = {
    tagName: tag.toUpperCase(),
    className: '',
    classList: makeClassList(),
    dataset: {},
    hidden: false,
    disabled: false,
    textContent: '',
    children,
    ownerDocument: doc,
    get innerHTML() {
      return '';
    },
    set innerHTML(_v) {
      innerHtmlWrites += 1;
      throw new Error('perf-audit-ui must never assign innerHTML');
    },
    get innerHtmlWrites() {
      return innerHtmlWrites;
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
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    async emit(type) {
      for (const fn of listeners.get(type) || []) {
        await fn({ type, target: this });
      }
    },
  };
  return node;
}

function makeMockDocument() {
  const doc = {
    createElement(tag) {
      return makeMockNode(tag, doc);
    },
  };
  return doc;
}

// 1. summarizePerfAudit across ok, 1 advisory, multi-advisory, and offline/malformed payloads
const okSummary = summarizePerfAudit({
  status: 'ok',
  advisory_count: 0,
  checks: [
    {
      id: 'desktop_release_profile',
      status: 'ok',
      file: 'Cargo.toml',
      summary: 'opt-level=3 enabled',
    },
  ],
});
assert.equal(okSummary.tone, 'ok');
assert.equal(okSummary.pillLabel, 'Perf: OPT-3');
assert.equal(okSummary.advisoryCount, 0);
assert.equal(okSummary.checks.length, 1);

const oneAdv = summarizePerfAudit({
  status: 'advisory',
  advisory_count: 1,
  checks: [
    {
      id: 'physics_solver_stripping',
      status: 'advisory',
      file: 'engine.toml',
      summary: 'Both solvers enabled',
      recommendation: 'Disable unused solver',
    },
  ],
});
assert.equal(oneAdv.tone, 'advisory');
assert.equal(oneAdv.pillLabel, 'Perf: 1 advisory');
assert.equal(oneAdv.advisoryCount, 1);

const multiAdv = summarizePerfAudit({
  status: 'advisory',
  advisory_count: 3,
  checks: [
    {
      id: 'desktop_release_profile',
      status: 'advisory',
      file: 'Cargo.toml',
      summary: 'opt-level=s',
    },
    { id: 'wasm_release_profile', status: 'advisory', file: 'Cargo.toml', summary: 'missing' },
    { id: 'physics_solver_stripping', status: 'advisory', file: 'engine.toml', summary: 'both on' },
  ],
});
assert.equal(multiAdv.tone, 'advisory');
assert.equal(multiAdv.pillLabel, 'Perf: 3 advisories');
assert.equal(multiAdv.advisoryCount, 3);

for (const malformed of [null, undefined, {}, { status: 'unknown' }, 'oops']) {
  const off = summarizePerfAudit(malformed);
  assert.equal(off.tone, 'offline');
  assert.equal(off.pillLabel, 'Perf: offline');
  assert.equal(off.advisoryCount, 0);
  assert.deepEqual(off.checks, []);
}

// 2. createPerfAuditController DOM updates, XSS-safe textContent rendering, toggle, Re-check & 404/offline fallback
const doc = makeMockDocument();
const button = makeMockNode('button', doc);
const popover = makeMockNode('div', doc);
const list = makeMockNode('ul', doc);
const summary = makeMockNode('p', doc);
const refreshButton = makeMockNode('button', doc);

let mode = 'advisory';
let fetchCalls = 0;
const controller = createPerfAuditController({
  button,
  popover,
  list,
  summary,
  refreshButton,
  document: doc,
  fetchAudit: async () => {
    fetchCalls += 1;
    if (mode === 'advisory') {
      return {
        status: 'advisory',
        advisory_count: 2,
        checks: [
          {
            id: 'desktop_release_profile',
            status: 'advisory',
            file: 'Cargo.toml',
            summary: 'Missing <script>alert(1)</script> opt-level=3',
            recommendation: 'Set opt-level = 3',
          },
          {
            id: 'wasm_release_profile',
            status: 'ok',
            file: 'Cargo.toml',
            summary: 'Configured',
          },
        ],
      };
    }
    if (mode === 'ok') {
      return {
        status: 'ok',
        advisory_count: 0,
        checks: [
          {
            id: 'desktop_release_profile',
            status: 'ok',
            file: 'Cargo.toml',
            summary: 'opt-level=3',
          },
        ],
      };
    }
    if (mode === '404') {
      const err = new Error('404: Not Found');
      err.status = 404;
      throw err;
    }
    const err = new TypeError('Failed to fetch');
    err.offline = true;
    throw err;
  },
});

// Initial state: closed & offline
assert.equal(popover.hidden, true);
assert.equal(button.getAttribute('aria-expanded'), 'false');
assert.equal(button.textContent, 'Perf: offline');
assert.equal(button.classList.contains(PERF_PILL_CLASSES.offline), true);

// Refresh with advisory response
await controller.refresh();
assert.equal(fetchCalls, 1);
assert.equal(button.textContent, 'Perf: 2 advisories');
assert.equal(button.classList.contains(PERF_PILL_CLASSES.advisory), true);
assert.equal(button.classList.contains(PERF_PILL_CLASSES.ok), false);
assert.equal(list.children.length, 2);
// XSS payload stays plain textContent, zero innerHTML writes
assert.equal(
  list.children[0].children[1].textContent,
  'Missing <script>alert(1)</script> opt-level=3',
);
assert.equal(list.children[0].children[2].textContent, 'Tip: Set opt-level = 3');

// Toggle popover open & closed via button click
await button.emit('click');
assert.equal(popover.hidden, false);
assert.equal(button.getAttribute('aria-expanded'), 'true');
await button.emit('click');
assert.equal(popover.hidden, true);
assert.equal(button.getAttribute('aria-expanded'), 'false');

// Re-check button transitions to OPT-3 ok state
mode = 'ok';
await refreshButton.emit('click');
await new Promise((r) => setTimeout(r, 0));
assert.equal(fetchCalls, 2);
assert.equal(button.textContent, 'Perf: OPT-3');
assert.equal(button.classList.contains(PERF_PILL_CLASSES.ok), true);
assert.equal(button.classList.contains(PERF_PILL_CLASSES.advisory), false);
assert.equal(controller.observation().tone, 'ok');

// 404 & offline fallbacks never throw and gracefully transition to offline pill
mode = '404';
const r404 = await controller.refresh();
assert.equal(r404.tone, 'offline');
assert.equal(button.textContent, 'Perf: offline');
assert.equal(button.classList.contains(PERF_PILL_CLASSES.offline), true);
assert.match(summary.textContent, /404/);

mode = 'offline';
const rOff = await controller.refresh();
assert.equal(rOff.tone, 'offline');
assert.equal(button.textContent, 'Perf: offline');
assert.equal(controller.observation().error, 'Failed to fetch');

// 2b. Wave 36: summarizeProjectHealth, formatByteSize & XSS-safe healthContainer rendering
assert.equal(formatByteSize(0), '0 B');
assert.equal(formatByteSize(512), '512 B');
assert.equal(formatByteSize(2048), '2.0 KiB');
assert.equal(formatByteSize(2 * 1024 * 1024), '2.00 MiB');

const healthOk = summarizeProjectHealth({
  status: 'ok',
  passed: true,
  scripts: { total_scripts: 2, passed_scripts: 2, failed_scripts: 0 },
  assets: { missing_count: 0, orphan_count: 0, orphan_bytes: 0, total_asset_bytes: 4096 },
  issues: [],
});
assert.equal(healthOk.tone, 'ok');
assert.equal(healthOk.badgeLabel, 'OK');
assert.equal(healthOk.totalSizeLabel, '4.0 KiB');
assert.match(healthOk.summaryText, /Scripts 2\/2 \(0 failed\)/);

const healthAdv = summarizeProjectHealth({
  status: 'ok_with_advisories',
  passed: true,
  scripts: { total_scripts: 1, passed_scripts: 1, failed_scripts: 0 },
  assets: { missing_count: 0, orphan_count: 2, orphan_bytes: 3072, total_asset_bytes: 10240 },
  issues: [],
});
assert.equal(healthAdv.tone, 'advisory');
assert.equal(healthAdv.badgeLabel, 'ADVISORY');
assert.equal(healthAdv.orphanSizeLabel, '3.0 KiB');

const healthFail = summarizeProjectHealth({
  status: 'failed',
  passed: false,
  scripts: { total_scripts: 3, passed_scripts: 2, failed_scripts: 1 },
  assets: { missing_count: 1, orphan_count: 0, orphan_bytes: 0, total_asset_bytes: 1024 },
  issues: [{ category: 'script', path: 'scenes/main.scene.json', message: 'Syntax error' }],
});
assert.equal(healthFail.tone, 'failed');
assert.equal(healthFail.badgeLabel, 'FAILED');
assert.equal(healthFail.issues.length, 1);

for (const bad of [null, undefined, {}, { status: 'mystery' }]) {
  const hOff = summarizeProjectHealth(bad);
  assert.equal(hOff.tone, 'offline');
  assert.equal(hOff.badgeLabel, 'OFFLINE');
}

{
  const hDoc = makeMockDocument();
  const hButton = makeMockNode('button', hDoc);
  const hPopover = makeMockNode('div', hDoc);
  const hList = makeMockNode('ul', hDoc);
  const hSummary = makeMockNode('p', hDoc);
  const hRefresh = makeMockNode('button', hDoc);
  const hHealth = makeMockNode('div', hDoc);

  let healthMode = 'failed';
  const hCtrl = createPerfAuditController({
    button: hButton,
    popover: hPopover,
    list: hList,
    summary: hSummary,
    refreshButton: hRefresh,
    healthContainer: hHealth,
    document: hDoc,
    fetchAudit: async () => ({ status: 'ok', advisory_count: 0, checks: [] }),
    loadHealth: async () => {
      if (healthMode === 'failed') {
        return {
          status: 'failed',
          passed: false,
          scripts: { total_scripts: 2, passed_scripts: 1, failed_scripts: 1 },
          assets: {
            missing_count: 1,
            orphan_count: 1,
            orphan_bytes: 2048,
            total_asset_bytes: 8192,
          },
          issues: [
            {
              category: 'script',
              path: 'scenes/<img src=x onerror=alert(1)>.scene.json',
              message: '<script>alert(1)</script> fuel exhausted',
            },
          ],
        };
      }
      if (healthMode === '404') {
        const err = new Error('404: Not Found');
        err.status = 404;
        throw err;
      }
      return {
        status: 'ok',
        passed: true,
        scripts: { total_scripts: 2, passed_scripts: 2, failed_scripts: 0 },
        assets: { missing_count: 0, orphan_count: 0, orphan_bytes: 0, total_asset_bytes: 512 },
        issues: [],
      };
    },
  });

  await hCtrl.refresh();
  assert.equal(hHealth.hidden, false);
  assert.equal(hHealth.innerHtmlWrites, 0);
  assert.equal(hCtrl.observation().health.tone, 'failed');
  assert.equal(hHealth.children[0].children[1].textContent, 'FAILED');
  assert.equal(
    hHealth.children[2].children[0].textContent,
    '[script] scenes/<img src=x onerror=alert(1)>.scene.json: <script>alert(1)</script> fuel exhausted',
  );

  // Health 404 degrades gracefully without breaking perf pill
  healthMode = '404';
  await hCtrl.refresh();
  assert.equal(hCtrl.observation().tone, 'ok');
  assert.equal(hCtrl.observation().health.tone, 'offline');
  assert.match(hHealth.children[1].textContent, /404: Not Found/);

  healthMode = 'ok';
  await hCtrl.refresh();
  assert.equal(hCtrl.observation().health.tone, 'ok');
  assert.equal(hHealth.children[0].children[1].textContent, 'OK');

  // Wave 39: Pillar #5 health.budget ok, warning, exceeded & XSS-safe budget alert rendering
  const budgetOk = summarizeProjectHealth({
    status: 'ok',
    passed: true,
    scripts: { total_scripts: 1, passed_scripts: 1, failed_scripts: 0 },
    assets: { missing_count: 0, orphan_count: 0, orphan_bytes: 0, total_asset_bytes: 256 },
    budget: { status: 'ok', passed: true, warnings_count: 0, exceeded_count: 0, alerts: [] },
    issues: [],
  });
  assert.equal(budgetOk.budget.status, 'ok');
  assert.equal(budgetOk.budget.label, 'Budget OK');
  assert.match(budgetOk.summaryText, /Budget OK/);

  const budgetWarn = summarizeProjectHealth({
    status: 'ok_with_advisories',
    passed: true,
    scripts: { total_scripts: 1, passed_scripts: 1, failed_scripts: 0 },
    assets: { missing_count: 0, orphan_count: 0, orphan_bytes: 0, total_asset_bytes: 256 },
    budget: {
      status: 'warning',
      passed: true,
      warnings_count: 2,
      exceeded_count: 0,
      alerts: [
        {
          scene: 'scenes/arena.scene.json',
          metric: 'local_lights',
          count: 14,
          limit: 16,
          severity: 'warning',
          message: '14/16 local lights',
        },
      ],
    },
    issues: [],
  });
  assert.equal(budgetWarn.budget.status, 'warning');
  assert.equal(budgetWarn.budget.label, 'Budget: 2 warnings');

  const bDoc = makeMockDocument();
  const bHealth = makeMockNode('div', bDoc);
  const bCtrl = createPerfAuditController({
    healthContainer: bHealth,
    document: bDoc,
    fetchAudit: async () => ({ status: 'ok', advisory_count: 0, checks: [] }),
    loadHealth: async () => ({
      status: 'failed',
      passed: false,
      scripts: { total_scripts: 2, passed_scripts: 2, failed_scripts: 0 },
      assets: { missing_count: 0, orphan_count: 0, orphan_bytes: 0, total_asset_bytes: 512 },
      budget: {
        status: 'exceeded',
        passed: false,
        warnings_count: 0,
        exceeded_count: 1,
        alerts: [
          {
            scene: 'scenes/<script>x</script>.scene.json',
            metric: 'local_shadow_faces',
            count: 18,
            limit: 12,
            severity: 'exceeded',
            message: '<img src=x onerror=alert(1)> 18/12 shadow faces',
          },
        ],
      },
      issues: [],
    }),
  });
  await bCtrl.refresh();
  assert.equal(bHealth.innerHtmlWrites, 0);
  assert.equal(bCtrl.observation().health.budget.status, 'exceeded');
  assert.equal(bCtrl.observation().health.budget.label, 'Budget: 1 exceeded');
  const budgetNode = bHealth.children[2];
  assert.equal(budgetNode.children[0].textContent, 'Budget: 1 exceeded');
  assert.equal(
    budgetNode.children[1].children[0].textContent,
    'scenes/<script>x</script>.scene.json · <img src=x onerror=alert(1)> 18/12 shadow faces',
  );
}

// 3. Studio HTML, CSS & app.js integration markers
const indexHtml = readFileSync(new URL('../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'id="perf-audit-pill"',
  'id="perf-audit-popover"',
  'id="perf-audit-refresh"',
  'id="perf-audit-summary"',
  'id="perf-audit-list"',
  'id="perf-audit-health"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 29/36 marker: ${marker}`);
}

const styleCss = readFileSync(new URL('../web/style.css', import.meta.url), 'utf8');
for (const marker of [
  '.perf-pill-ok',
  '.perf-pill-advisory',
  '.perf-pill-offline',
  '.perf-audit-popover',
  '.perf-audit-health',
  '.perf-health-badge-failed',
  '.perf-health-budget',
  '.perf-health-budget-alert-exceeded',
]) {
  assert.ok(styleCss.includes(marker), `web/style.css missing Wave 29/36/39 marker: ${marker}`);
}

const appJs = readFileSync(new URL('../web/app.js', import.meta.url), 'utf8');
for (const marker of [
  "from './perf-audit-ui.js'",
  'createPerfAuditController(',
  'perfAudit.refresh()',
  'perfAudit: () => perfAudit.observation()',
  'healthContainer:',
  'loadHealth:',
]) {
  assert.ok(appJs.includes(marker), `web/app.js missing Wave 29/36 marker: ${marker}`);
}

console.log(
  JSON.stringify({
    ok: true,
    cases: [
      'summarizePerfAudit ok/1-advisory/multi-advisory/offline',
      'createPerfAuditController dom/classList/toggle/re-check',
      'xss-safe textContent rendering without innerHTML',
      '404 and offline graceful fallback',
      'summarizeProjectHealth & XSS-safe health/assets/budget section in popover',
      'studio html, css & app.js markers',
    ],
  }),
);
