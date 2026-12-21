// Pure-Node verification for Wave 35 Kiln Studio Cross-Scene Quick-Search (`Ctrl+K` -> `GET /api/find`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  ENTITY_SEARCH_LIMIT,
  createEntitySearchController,
  summarizeFindResult,
} from '../web/entity-search-ui.js';

function makeMockNode(tag = 'div', doc = null) {
  const listeners = new Map();
  const attributes = new Map();
  const children = [];
  let innerHtmlWrites = 0;
  let focused = 0;
  const node = {
    tagName: tag.toUpperCase(),
    className: '',
    type: '',
    value: '',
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
      throw new Error('entity-search-ui must never assign innerHTML');
    },
    get innerHtmlWrites() {
      return innerHtmlWrites;
    },
    get focused() {
      return focused;
    },
    focus() {
      focused += 1;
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
    removeEventListener(type, fn) {
      const list = listeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx >= 0) list.splice(idx, 1);
    },
    async emit(type, extra = {}) {
      const event = {
        type,
        target: this,
        defaultPrevented: false,
        preventDefault() {
          this.defaultPrevented = true;
        },
        ...extra,
      };
      for (const fn of [...(listeners.get(type) || [])]) {
        await fn(event);
      }
      return event;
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

// 1. summarizeFindResult across normal, truncated, empty, and malformed/offline payloads
assert.equal(ENTITY_SEARCH_LIMIT, 25);

const okSummary = summarizeFindResult({
  scenes_scanned: 3,
  total_matches: 2,
  truncated: false,
  matches: [
    {
      scene: 'scenes/citadel.scene.json',
      id: 'e-1',
      label: 'Citadel Beacon',
      components: ['engine.script@1', 'engine.light@1'],
    },
    {
      scene: 'scenes/citadel.scene.json',
      id: 'e-2',
      label: 'Sentinel',
      components: ['engine.script@1'],
    },
  ],
});
assert.equal(okSummary.tone, 'ok');
assert.equal(okSummary.totalMatches, 2);
assert.equal(okSummary.scenesScanned, 3);
assert.equal(okSummary.matches.length, 2);
assert.equal(okSummary.summaryText, 'Found 2 entities across 3 scenes.');

const truncatedSummary = summarizeFindResult({
  scenes_scanned: 4,
  total_matches: 40,
  truncated: true,
  matches: [{ scene: 'scenes/main.scene.json', id: 'u-1', label: 'Unit', components: [] }],
});
assert.equal(truncatedSummary.tone, 'ok');
assert.equal(truncatedSummary.truncated, true);
assert.equal(truncatedSummary.summaryText, 'Showing 1 of 40 entities across 4 scenes.');

const emptySummary = summarizeFindResult({
  scenes_scanned: 1,
  total_matches: 0,
  truncated: false,
  matches: [],
});
assert.equal(emptySummary.tone, 'empty');
assert.equal(emptySummary.summaryText, 'No matching entities across 1 scene.');

for (const malformed of [null, undefined, {}, { matches: 'nope' }, 'bad']) {
  const off = summarizeFindResult(malformed);
  assert.equal(off.tone, 'offline');
  assert.deepEqual(off.matches, []);
  assert.match(off.summaryText, /offline/i);
}

// 2. Controller lifecycle, Ctrl+K / Escape shortcuts, XSS-safe textContent rendering, selection & 404/offline fallback
const doc = makeMockDocument();
const win = makeMockNode('window', doc);
const button = makeMockNode('button', doc);
const popover = makeMockNode('div', doc);
const form = makeMockNode('form', doc);
const labelInput = makeMockNode('input', doc);
const componentInput = makeMockNode('input', doc);
const resultsEl = makeMockNode('ul', doc);
const statusEl = makeMockNode('p', doc);
const closeButton = makeMockNode('button', doc);

let mode = 'ok';
const recordedQueries = [];
const selectedMatches = [];

const controller = createEntitySearchController({
  button,
  popover,
  form,
  labelInput,
  componentInput,
  resultsEl,
  statusEl,
  closeButton,
  document: doc,
  window: win,
  findEntities: async (opts) => {
    recordedQueries.push(opts);
    if (mode === '404') {
      const err = new Error('404: Not Found');
      err.status = 404;
      throw err;
    }
    if (mode === 'offline') {
      const err = new TypeError('Failed to fetch');
      err.offline = true;
      throw err;
    }
    return {
      scenes_scanned: 2,
      total_matches: 2,
      truncated: false,
      matches: [
        {
          scene: 'scenes/citadel.scene.json',
          id: '40000000-0000-4000-8000-000000000008',
          label: '<script>alert(1)</script> Sentinel',
          components: ['engine.script@1', 'engine.transform3d@1'],
        },
        {
          scene: 'scenes/hub.scene.json',
          id: '50000000-0000-4000-8000-000000000001',
          label: '<img src=x onerror=alert(1)> Door',
          components: ['engine.transform3d@1'],
        },
      ],
    };
  },
  onSelectMatch: (match) => {
    selectedMatches.push(match);
  },
});

// Initial state: closed
assert.equal(popover.hidden, true);
assert.equal(button.getAttribute('aria-expanded'), 'false');
assert.equal(controller.observation().open, false);

// Global Ctrl+K opens popover, focuses input, and fetches results
const ctrlKEvent = await win.emit('keydown', { key: 'k', ctrlKey: true });
assert.equal(ctrlKEvent.defaultPrevented, true);
assert.equal(popover.hidden, false);
assert.equal(button.getAttribute('aria-expanded'), 'true');
assert.equal(labelInput.focused, 1);
await new Promise((r) => setTimeout(r, 0));
assert.equal(recordedQueries.length, 1);
assert.equal(resultsEl.children.length, 2);

// XSS payloads stay plain textContent, zero innerHTML writes
const firstBtn = resultsEl.children[0].children[0];
const firstTitle = firstBtn.children[0].children[0];
const firstBadge = firstBtn.children[0].children[1];
const firstMeta = firstBtn.children[1];
assert.equal(firstTitle.textContent, '<script>alert(1)</script> Sentinel');
assert.equal(firstBadge.textContent, '2 comps');
assert.equal(
  firstMeta.textContent,
  'scenes/citadel.scene.json · 40000000-0000-4000-8000-000000000008',
);
const secondTitle = resultsEl.children[1].children[0].children[0].children[0];
assert.equal(secondTitle.textContent, '<img src=x onerror=alert(1)> Door');
assert.equal(resultsEl.innerHtmlWrites, 0);

// Submitting filtered label + component query forwards params cleanly
labelInput.value = 'Sentinel';
componentInput.value = 'engine.script@1';
const submitEvt = await form.emit('submit');
assert.equal(submitEvt.defaultPrevented, true);
await new Promise((r) => setTimeout(r, 0));
assert.deepEqual(recordedQueries[1], {
  label: 'Sentinel',
  component: 'engine.script@1',
  limit: ENTITY_SEARCH_LIMIT,
});

// Clicking a match invokes onSelectMatch and closes popover
await firstBtn.emit('click');
assert.equal(selectedMatches.length, 1);
assert.equal(selectedMatches[0].id, '40000000-0000-4000-8000-000000000008');
assert.equal(popover.hidden, true);

// Cmd+K opens, Escape closes
await win.emit('keydown', { key: 'K', metaKey: true });
assert.equal(popover.hidden, false);
const escEvent = await win.emit('keydown', { key: 'Escape' });
assert.equal(escEvent.defaultPrevented, true);
assert.equal(popover.hidden, true);

// HTTP 404 graceful fallback (does not throw)
mode = '404';
const res404 = await controller.search({ label: 'Missing' });
assert.equal(res404.tone, 'offline');
assert.match(statusEl.textContent, /404: Not Found/);
assert.equal(controller.observation().error, '404: Not Found');

// Offline graceful fallback (does not throw)
mode = 'offline';
const resOffline = await controller.search({ label: 'Offline' });
assert.equal(resOffline.tone, 'offline');
assert.match(statusEl.textContent, /Failed to fetch/);
assert.equal(controller.observation().error, 'Failed to fetch');

controller.destroy();

// 3. Verify Studio HTML, CSS & app.js integration markers
const indexHtml = readFileSync(new URL('../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'id="entity-search-btn"',
  'id="entity-search-popover"',
  'id="entity-search-form"',
  'id="entity-search-label"',
  'id="entity-search-component"',
  'id="entity-search-results"',
  'id="entity-search-status"',
  'Find (Ctrl+K)',
]) {
  assert.ok(indexHtml.includes(marker), `web/index.html missing Wave 35 marker: ${marker}`);
}

const styleCss = readFileSync(new URL('../web/style.css', import.meta.url), 'utf8');
for (const marker of [
  '.entity-search-wrap',
  '.entity-search-popover',
  '.entity-search-item',
  '.entity-search-badge',
]) {
  assert.ok(styleCss.includes(marker), `web/style.css missing Wave 35 marker: ${marker}`);
}

const appJs = readFileSync(new URL('../web/app.js', import.meta.url), 'utf8');
for (const marker of [
  "from './entity-search-ui.js'",
  'createEntitySearchController(',
  'entitySearch: () => entitySearch.observation()',
]) {
  assert.ok(appJs.includes(marker), `web/app.js missing Wave 35 marker: ${marker}`);
}

console.log(
  JSON.stringify({
    ok: true,
    cases: [
      'summarizeFindResult ok/truncated/empty/offline',
      'ctrl+k / cmd+k / escape shortcuts & button toggle',
      'xss-safe textContent-only match rendering',
      'filtered label/component query & match selection',
      'http 404 & offline graceful degradation',
      'studio html, css & app.js markers',
    ],
  }),
);
