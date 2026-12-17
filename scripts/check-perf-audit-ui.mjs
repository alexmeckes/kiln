// Pure-Node verification for Wave 29 Kiln Studio Live Perf Readiness Toolbar Pill (`GET /api/perf-audit`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  PERF_PILL_CLASSES,
  createPerfAuditController,
  summarizePerfAudit,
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

// 3. Studio HTML, CSS & app.js integration markers
const indexHtml = readFileSync(new URL('../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'id="perf-audit-pill"',
  'id="perf-audit-popover"',
  'id="perf-audit-refresh"',
  'id="perf-audit-summary"',
  'id="perf-audit-list"',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 29 marker: ${marker}`);
}

const styleCss = readFileSync(new URL('../web/style.css', import.meta.url), 'utf8');
for (const marker of [
  '.perf-pill-ok',
  '.perf-pill-advisory',
  '.perf-pill-offline',
  '.perf-audit-popover',
]) {
  assert.ok(styleCss.includes(marker), `web/style.css missing Wave 29 marker: ${marker}`);
}

const appJs = readFileSync(new URL('../web/app.js', import.meta.url), 'utf8');
for (const marker of [
  "from './perf-audit-ui.js'",
  'createPerfAuditController(',
  'perfAudit.refresh()',
  'perfAudit: () => perfAudit.observation()',
]) {
  assert.ok(appJs.includes(marker), `web/app.js missing Wave 29 marker: ${marker}`);
}

console.log(
  JSON.stringify({
    ok: true,
    cases: [
      'summarizePerfAudit ok/1-advisory/multi-advisory/offline',
      'createPerfAuditController dom/classList/toggle/re-check',
      'xss-safe textContent rendering without innerHTML',
      '404 and offline graceful fallback',
      'studio html, css & app.js markers',
    ],
  }),
);
