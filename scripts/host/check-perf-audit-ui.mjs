// Pure-Node verification for Wave 29 Kiln Studio Live Perf Readiness Toolbar Pill (`GET /api/perf-audit`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  PERF_PILL_CLASSES,
  QUICK_SPAWN_PRESETS,
  buildQuickSpawnOperation,
  buildToggleActiveOperation,
  createPerfAuditController,
  formatByteSize,
  summarizeAssetAudit,
  summarizePerfAudit,
  summarizeProjectHealth,
  summarizeSceneBudget,
  summarizeSceneTree,
} from '../../web/perf-audit-ui.js';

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

// 2c. Wave 43: Auto-Fix Perf button & collapsible Scene Tree / Budget / Asset Audit quick-inspect
{
  const treeSum = summarizeSceneTree({
    scene: 'scenes/citadel.scene.json',
    total_entities: 2,
    roots: [
      {
        id: 'e1',
        label: 'Director <script>x</script>',
        components: ['engine.render_pipeline@1'],
        children: [{ id: 'e2', label: 'Beacon', components: ['engine.script@1'], children: [] }],
      },
    ],
  });
  assert.equal(treeSum.ok, true);
  assert.equal(treeSum.totalEntities, 2);
  assert.equal(treeSum.lines.length, 2);
  assert.match(treeSum.lines[0], /Director <script>x<\/script>/);

  const budSum = summarizeSceneBudget({
    status: 'ok',
    scenes_scanned: 1,
    warnings_count: 0,
    exceeded_count: 0,
    scenes: [
      {
        scene: 'scenes/citadel.scene.json',
        counts: { entities: 12, local_lights: 2, scripts: 2 },
      },
    ],
  });
  assert.equal(budSum.ok, true);
  assert.match(budSum.summaryText, /1 scene · OK/);
  assert.match(budSum.lines[0], /12 entities, 2 lights, 2 scripts/);

  const assetSum = summarizeAssetAudit({
    missing_count: 0,
    orphan_count: 1,
    total_asset_bytes: 12_288,
    orphan_bytes: 2_048,
    largest_assets: [{ path: 'textures/<img src=x>.png', bytes: 4_096 }],
  });
  assert.equal(assetSum.ok, true);
  assert.match(assetSum.summaryText, /12\.0 KiB/);
  assert.equal(assetSum.lines[0], 'textures/<img src=x>.png (4.0 KiB)');

  const wDoc = makeMockDocument();
  const wButton = makeMockNode('button', wDoc);
  const wPopover = makeMockNode('div', wDoc);
  const wList = makeMockNode('ul', wDoc);
  const wSummary = makeMockNode('p', wDoc);
  const wRefresh = makeMockNode('button', wDoc);
  const wAutoFix = makeMockNode('button', wDoc);
  const wAutoFixStatus = makeMockNode('p', wDoc);
  const wHealth = makeMockNode('div', wDoc);
  const makeDetails = () => {
    const det = makeMockNode('details', wDoc);
    const body = makeMockNode('div', wDoc);
    det.open = false;
    det.body = body;
    det.querySelector = (sel) => (sel === '.perf-audit-detail-body' ? body : null);
    return det;
  };
  const wTree = makeDetails();
  const wSpawnBar = makeMockNode('div', wDoc);
  const wBudget = makeDetails();
  const wAssets = makeDetails();

  let fixed = false;
  let fixCalls = 0;
  let treeCalls = 0;
  let budgetCalls = 0;
  let assetCalls = 0;
  const selectedIds = [];
  const spawnedKinds = [];
  const toggledEvents = [];

  const wCtrl = createPerfAuditController({
    button: wButton,
    popover: wPopover,
    list: wList,
    summary: wSummary,
    refreshButton: wRefresh,
    autoFixButton: wAutoFix,
    autoFixStatus: wAutoFixStatus,
    healthContainer: wHealth,
    treeDetails: wTree,
    spawnBar: wSpawnBar,
    budgetDetails: wBudget,
    assetsDetails: wAssets,
    document: wDoc,
    onSelectEntity: (entityId) => {
      selectedIds.push(entityId);
    },
    onQuickSpawnEntity: async (kind) => {
      spawnedKinds.push(kind);
      return buildQuickSpawnOperation(kind, `spawn-${spawnedKinds.length}`);
    },
    onToggleEntityActive: async (entityId, nextActive) => {
      toggledEvents.push([entityId, nextActive]);
    },
    fetchAudit: async () =>
      fixed
        ? { status: 'ok', advisory_count: 0, checks: [] }
        : {
            status: 'advisory',
            advisory_count: 1,
            checks: [
              {
                id: 'desktop_release_profile',
                status: 'advisory',
                file: 'Cargo.toml',
                summary: 'Missing opt-level=3',
              },
            ],
          },
    loadHealth: async () => ({
      status: 'ok',
      passed: true,
      scripts: { total_scripts: 1, passed_scripts: 1, failed_scripts: 0 },
      assets: { missing_count: 0, orphan_count: 0, orphan_bytes: 0, total_asset_bytes: 512 },
      issues: [],
    }),
    runPerfFix: async (dryRun) => {
      fixCalls += 1;
      assert.equal(dryRun, false);
      fixed = true;
      return {
        dry_run: false,
        changed: true,
        file: 'Cargo.toml',
        changes: ['Set opt-level = 3'],
      };
    },
    loadSceneTree: async () => {
      treeCalls += 1;
      return {
        scene: 'scenes/main.scene.json',
        total_entities: 2,
        roots: [
          {
            id: 'e-hero',
            label: 'Hero <b>1</b>',
            active: true,
            components: ['engine.script@1', 'engine.transform3d@1'],
            children: [
              {
                id: 'e-shield',
                label: '<img src=x onerror=alert(1)> Shield',
                active: false,
                components: ['engine.material@1'],
                children: [],
              },
            ],
          },
        ],
      };
    },
    loadSceneBudget: async () => {
      budgetCalls += 1;
      return {
        status: 'ok',
        scenes_scanned: 1,
        warnings_count: 0,
        exceeded_count: 0,
        scenes: [
          { scene: 'scenes/main.scene.json', counts: { entities: 1, local_lights: 0, scripts: 1 } },
        ],
      };
    },
    loadAssetAudit: async () => {
      assetCalls += 1;
      return {
        missing_count: 0,
        orphan_count: 0,
        total_asset_bytes: 1024,
        orphan_bytes: 0,
        largest_assets: [{ path: 'audio/<script>a</script>.wav', bytes: 1024 }],
      };
    },
  });

  await wCtrl.refresh();
  assert.equal(wAutoFix.hidden, false, 'Auto-Fix button visible when advisories > 0');
  assert.equal(treeCalls, 0, 'closed details must not fetch on initial refresh');
  assert.equal(budgetCalls, 0);
  assert.equal(assetCalls, 0);

  // Clicking Auto-Fix runs perfFix(false), updates status, refreshes audit, and hides button
  await wCtrl.autoFix(false);
  assert.equal(fixCalls, 1);
  assert.equal(wCtrl.observation().tone, 'ok');
  assert.equal(wAutoFix.hidden, true, 'Auto-Fix button hides once advisories reach 0');
  assert.match(wAutoFixStatus.textContent, /Applied 1 fix to Cargo\.toml/);
  assert.equal(wAutoFixStatus.innerHtmlWrites, 0);

  // Expanding collapsible sections loads on demand with zero innerHTML writes
  wTree.open = true;
  await wTree.emit('toggle');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(treeCalls, 1);
  assert.equal(wTree.body.innerHtmlWrites, 0);
  const treeUl = wTree.body.children[1];
  assert.equal(treeUl.children.length, 2);
  const heroBtn = treeUl.children[0].children[0];
  const shieldBtn = treeUl.children[1].children[0];
  assert.equal(heroBtn.tagName, 'BUTTON');
  assert.equal(heroBtn.children[0].textContent, 'Hero <b>1</b>');
  assert.equal(heroBtn.children[1].children[0].textContent, '●');
  assert.equal(heroBtn.children[1].children[1].textContent, '2c');
  assert.equal(heroBtn.innerHtmlWrites, 0);

  assert.equal(shieldBtn.tagName, 'BUTTON');
  assert.equal(shieldBtn.children[0].textContent, '  ↳ <img src=x onerror=alert(1)> Shield');
  assert.equal(shieldBtn.children[1].children[0].textContent, 'off');
  assert.equal(shieldBtn.children[1].children[1].textContent, '1c');
  assert.equal(shieldBtn.classList.contains('is-inactive'), true);
  assert.equal(shieldBtn.innerHtmlWrites, 0);

  // Wave 47: Clicking interactive Scene Tree buttons selects entity & highlights active row
  await heroBtn.emit('click');
  assert.deepEqual(selectedIds, ['e-hero']);
  assert.equal(wCtrl.observation().selectedEntityId, 'e-hero');
  assert.equal(heroBtn.classList.contains('is-selected'), true);
  assert.equal(heroBtn.getAttribute('aria-pressed'), 'true');
  assert.equal(shieldBtn.classList.contains('is-selected'), false);

  await shieldBtn.emit('click');
  assert.deepEqual(selectedIds, ['e-hero', 'e-shield']);
  assert.equal(wCtrl.observation().selectedEntityId, 'e-shield');
  assert.equal(heroBtn.classList.contains('is-selected'), false);
  assert.equal(shieldBtn.classList.contains('is-selected'), true);
  assert.equal(shieldBtn.getAttribute('aria-pressed'), 'true');

  // Wave 48: Inline Toggle Active button on Scene Tree rows
  const heroToggleBtn = treeUl.children[0].children[1];
  const shieldToggleBtn = treeUl.children[1].children[1];
  assert.equal(heroToggleBtn.tagName, 'BUTTON');
  assert.equal(heroToggleBtn.textContent, 'On');
  assert.equal(heroToggleBtn.getAttribute('aria-pressed'), 'true');
  assert.equal(heroToggleBtn.innerHtmlWrites, 0);
  assert.equal(shieldToggleBtn.textContent, 'Off');
  assert.equal(shieldToggleBtn.getAttribute('aria-pressed'), 'false');

  await heroToggleBtn.emit('click');
  assert.deepEqual(toggledEvents, [['e-hero', false]]);
  assert.equal(heroToggleBtn.textContent, 'Off');
  assert.equal(heroToggleBtn.getAttribute('aria-pressed'), 'false');
  assert.equal(heroBtn.classList.contains('is-inactive'), true);
  assert.equal(heroBtn.children[1].children[0].textContent, 'off');

  await shieldToggleBtn.emit('click');
  assert.deepEqual(toggledEvents, [
    ['e-hero', false],
    ['e-shield', true],
  ]);
  assert.equal(shieldToggleBtn.textContent, 'On');
  assert.equal(shieldToggleBtn.getAttribute('aria-pressed'), 'true');
  assert.equal(shieldBtn.classList.contains('is-inactive'), false);
  assert.equal(shieldBtn.children[1].children[0].textContent, '●');

  // Wave 48: Quick-Spawn bar renders 4 presets without innerHTML and dispatches onQuickSpawnEntity
  assert.equal(wSpawnBar.innerHtmlWrites, 0);
  assert.equal(wSpawnBar.children.length, 4);
  assert.deepEqual(
    wSpawnBar.children.map((btn) => btn.dataset.quickSpawn),
    ['mesh_prop', 'point_light', 'sprite', 'script_beacon'],
  );
  const treeCallsBeforeSpawn = treeCalls;
  await wSpawnBar.children[1].emit('click');
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(spawnedKinds, ['point_light']);
  assert.equal(treeCalls, treeCallsBeforeSpawn + 1, 'quickSpawn refreshes open scene tree');

  wBudget.open = true;
  await wBudget.emit('toggle');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(budgetCalls, 1);
  assert.equal(wBudget.body.innerHtmlWrites, 0);

  wAssets.open = true;
  await wAssets.emit('toggle');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(assetCalls, 1);
  assert.equal(wAssets.body.innerHtmlWrites, 0);
  assert.equal(
    wAssets.body.children[1].children[0].textContent,
    'audio/<script>a</script>.wav (1.0 KiB)',
  );
}

// 2b. Wave 48 pure guarded operation builders (buildQuickSpawnOperation & buildToggleActiveOperation)
{
  assert.equal(QUICK_SPAWN_PRESETS.length, 4);

  const meshProp = buildQuickSpawnOperation('mesh_prop', '11111111-1111-4111-8111-111111111111');
  assert.equal(meshProp.op, 'entity.create');
  assert.equal(meshProp.entity_id, '11111111-1111-4111-8111-111111111111');
  assert.equal(meshProp.entity.label, 'Mesh Prop');
  assert.equal(meshProp.entity.parent, null);
  assert.deepEqual(meshProp.entity.components['engine.shape@1'].kind, 'box');
  assert.ok(meshProp.entity.components['engine.material@1']);
  assert.ok(meshProp.entity.components['engine.transform3d@1']);

  const light = buildQuickSpawnOperation('point_light', '22222222-2222-4222-8222-222222222222');
  assert.equal(light.op, 'entity.create');
  assert.equal(light.entity.components['engine.light@1'].kind, 'point');
  assert.equal(light.entity.components['engine.light@1'].enabled, true);

  const validSha = 'a'.repeat(64);
  const sprite = buildQuickSpawnOperation('sprite', '33333333-3333-4333-8333-333333333333', {
    textureId: validSha,
  });
  assert.equal(sprite.op, 'entity.create');
  assert.equal(sprite.entity.components['engine.sprite@1'].texture, validSha);
  const spriteFallback = buildQuickSpawnOperation(
    'sprite',
    '33333333-3333-4333-8333-333333333334',
    {
      textureId: 'not-a-sha',
    },
  );
  assert.equal(spriteFallback.entity.components['engine.sprite@1'].texture, '0'.repeat(64));

  const beacon = buildQuickSpawnOperation('script_beacon', '44444444-4444-4444-8444-444444444444');
  assert.equal(beacon.op, 'entity.create');
  assert.equal(beacon.entity.components['engine.script@1'].enabled, true);
  assert.match(beacon.entity.components['engine.script@1'].source, /set_emissive/);

  assert.throws(() => buildQuickSpawnOperation('invalid_kind'), /Unknown quick-spawn kind/);

  const scene = {
    entities: {
      e1: { label: 'Alpha', components: {} },
      e2: { label: 'Beta', components: { 'engine.activation@1': { enabled: true } } },
    },
  };
  assert.deepEqual(buildToggleActiveOperation(scene, 'e1', false), {
    op: 'component.add',
    entity_id: 'e1',
    component: 'engine.activation@1',
    value: { enabled: false },
  });
  assert.deepEqual(buildToggleActiveOperation(scene, 'e2', false), {
    op: 'component.set',
    entity_id: 'e2',
    component: 'engine.activation@1',
    pointer: '/enabled',
    expected: true,
    value: false,
  });
  assert.equal(buildToggleActiveOperation(scene, 'missing', true), null);
}

// 3. Studio HTML, CSS & app.js integration markers
const indexHtml = readFileSync(new URL('../../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'id="perf-audit-pill"',
  'id="perf-audit-popover"',
  'id="perf-audit-refresh"',
  'id="perf-audit-summary"',
  'id="perf-audit-list"',
  'id="perf-audit-health"',
  'id="perf-audit-autofix-btn"',
  'id="perf-audit-autofix-status"',
  'id="perf-audit-tree"',
  'id="perf-audit-spawn-bar"',
  'data-quick-spawn="mesh_prop"',
  'data-quick-spawn="point_light"',
  'data-quick-spawn="sprite"',
  'data-quick-spawn="script_beacon"',
  'id="perf-audit-budget"',
  'id="perf-audit-assets"',
]) {
  assert.ok(
    indexHtml.includes(marker),
    `web/index.html missing Wave 29/36/43/48 marker: ${marker}`,
  );
}

const styleCss = readFileSync(new URL('../../web/style.css', import.meta.url), 'utf8');
for (const marker of [
  '.perf-pill-ok',
  '.perf-pill-advisory',
  '.perf-pill-offline',
  '.perf-audit-popover',
  '.perf-audit-health',
  '.perf-health-badge-failed',
  '.perf-health-budget',
  '.perf-health-budget-alert-exceeded',
  '.perf-audit-autofix',
  '.perf-audit-detail',
  '.perf-audit-spawn-bar',
  '.perf-spawn-btn',
  '.perf-tree-row',
  '.perf-tree-row.is-selected',
  '.perf-tree-toggle',
  '.perf-tree-count',
]) {
  assert.ok(
    styleCss.includes(marker),
    `web/style.css missing Wave 29/36/39/43/47/48 marker: ${marker}`,
  );
}

const appJs =
  readFileSync(new URL('../../web/app.js', import.meta.url), 'utf8') +
  '\n' +
  readFileSync(new URL('../../web/app/loop.js', import.meta.url), 'utf8');
for (const marker of [
  "from './perf-audit-ui.js'",
  'buildQuickSpawnOperation',
  'buildToggleActiveOperation',
  'createPerfAuditController(',
  'perfAudit.refresh()',
  'perfAudit: () => perfAudit.observation()',
  'healthContainer:',
  'loadHealth:',
  'autoFixButton:',
  'runPerfFix:',
  'spawnBar:',
  'loadSceneTree:',
  'loadSceneBudget:',
  'loadAssetAudit:',
  'onSelectEntity:',
  'onQuickSpawnEntity:',
  'onToggleEntityActive:',
]) {
  assert.ok(appJs.includes(marker), `web/app.js missing Wave 29/36/43/47/48 marker: ${marker}`);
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
      'auto-fix perf action & interactive click-to-select/toggle-active/quick-spawn scene-tree',
      'buildQuickSpawnOperation & buildToggleActiveOperation guarded op builders',
      'studio html, css & app.js markers',
    ],
  }),
);
