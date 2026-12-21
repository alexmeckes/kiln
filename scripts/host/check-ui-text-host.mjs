// Real measured-text DOM/font adapter; FontFace loading is deliberately controlled.
import assert from 'node:assert/strict';
import { GameHostUi, prepareMeasuredUiFonts } from '../../web/game-host-ui.js';
import { loadRenderAssets } from '../../web/player-runtime.js';
class Node {
  constructor(tag = 'DIV') {
    this.tagName = tag;
    this.children = [];
    this.dataset = {};
    this.style = {
      setProperty(name, value) {
        this[name] = value;
      },
    };
    this.clientWidth = 320;
    this.clientHeight = 200;
  }
  set textContent(text) {
    this.text = text;
    this.children = [];
  }
  get textContent() {
    return this.text;
  }
  append(node) {
    this.children.push(node);
  }
  setAttribute(name, value) {
    this[name] = String(value);
  }
  addEventListener() {}
  remove() {
    this.removed = true;
  }
  blur() {}
}
const saved = { document: globalThis.document, FontFace: globalThis.FontFace };
const pending = new Map();
const added = [];
globalThis.document = {
  fonts: {
    add(face) {
      added.push(face);
    },
  },
  createElementNS: (_namespace, tag) => new Node(tag.toUpperCase()),
  createElement: (tag) => new Node(tag.toUpperCase()),
};
globalThis.FontFace = class {
  constructor(family, bytes, options) {
    if (family === 'constructor-error') throw new Error('Invalid font bytes');
    this.family = family;
    this.bytes = bytes;
    this.options = options;
  }
  load() {
    return new Promise((resolve, reject) => {
      const list = pending.get(this.family) || [];
      list.push({ face: this, resolve: () => resolve(this), reject });
      pending.set(this.family, list);
    });
  }
};
const text = (font) => ({
  font,
  plain_text: '<b>literal</b>',
  size: [90, 24],
  unwrapped_width: 90,
  line_count: 1,
  truncated: false,
  missing_glyphs: 0,
  letter_spacing: 1,
  fragments: [
    {
      text: '<b>literal</b>',
      position: [4, 6],
      size: [90, 24],
      color: [1, 0, 0, 1],
      font_size: 20,
      bold: true,
      italic: true,
      underline: true,
    },
  ],
});
const report = (font) => ({
  viewport: [320, 200],
  focus_order: [],
  diagnostics: [],
  elements: {
    label: {
      rect: [0, 0, 120, 40],
      clip: [0, 0, 120, 40],
      content_size: [120, 40],
      scroll: [0, 0],
      scroll_max: [0, 0],
      visible: true,
      interactive: false,
      z_index: 0,
      ...(font ? { text: text(font) } : {}),
    },
  },
});
const uiComponent = {
  kind: 'label',
  text: 'plain',
  font_size: 20,
  color: [1, 1, 1, 1],
  background: [0, 0, 0, 0],
};
const scene = { id: 'test', entities: { label: { components: { 'engine.ui@1': uiComponent } } } };
const simulation = (font) => ({
  ui_layout() {
    return JSON.stringify(report(font));
  },
  ui_font_data(italic) {
    return new Uint8Array([italic ? 2 : 1, 4, 8]);
  },
});
const flush = async () => {
  await Promise.resolve();
  await Promise.resolve();
};
try {
  const errors = [];
  const host = new GameHostUi(new Node(), {
    pulse() {},
    unlock() {},
    onError(error) {
      errors.push(error);
    },
  });
  const owner = simulation('measured-ready');
  const admission = prepareMeasuredUiFonts(owner);
  await flush();
  assert.equal(pending.get('measured-ready').length, 2);
  host.render(scene, owner);
  const label = host.nodes.get('label');
  assert.equal(label.style.visibility, 'hidden', 'No system-font fallback while bytes load');
  assert.equal(label.children[0].textContent, '<b>literal</b>', 'Rich text is literal content');
  assert.equal(label.children[0].style.left, '4px');
  assert.equal(label.children[0].style.fontWeight, '700');
  assert.equal(label.children[0].style.fontOpticalSizing, 'none');
  assert.equal(label.children[0].style.fontStyle, 'italic');
  assert.equal(label.children[0].style.letterSpacing, '1px');
  for (const font of pending.get('measured-ready')) font.resolve();
  await admission;
  host.render(scene, owner);
  assert.equal(label.style.visibility, '');
  const child = label.children[0];
  host.render(scene, owner);
  assert.equal(label.children[0], child, 'Unchanged Rust fragments keep DOM nodes');
  assert.equal(added.length, 2);
  assert.deepEqual(
    added.map((face) => face.options.style),
    ['normal', 'italic'],
  );

  const failed = simulation('load-error');
  let imports = 0;
  const renderer = {
    missing_assets: () => '[]',
    missing_textures: () => '[]',
    import_texture() {
      imports++;
    },
  };
  const failedAdmission = loadRenderAssets(renderer, failed);
  await flush();
  host.reset();
  host.render(scene, simulation(null));
  for (const font of pending.get('load-error')) font.reject(new Error('Font device rejection'));
  await assert.rejects(failedAdmission, /Font device rejection/);
  assert.equal(imports, 0);
  assert.deepEqual(errors, [], 'Old font failures never notify a replacement host');
  assert.equal(host.nodes.get('label').textContent, 'plain');
  assert.equal(host.nodes.get('label').style.visibility, '');

  let freed = false,
    reads = 0;
  const cancelled = simulation('cancelled');
  cancelled.ui_font_data = () => {
    assert.equal(freed, false);
    reads++;
    return new Uint8Array([1, 2, 3]);
  };
  const controller = new AbortController();
  const cancelledAdmission = loadRenderAssets(renderer, cancelled, undefined, {
    signal: controller.signal,
  });
  await flush();
  controller.abort();
  freed = true;
  await assert.rejects(cancelledAdmission, (error) => error.name === 'AbortError');
  for (const font of pending.get('cancelled')) font.resolve();
  await flush();
  assert.equal(reads, 2, 'Loading copied both sources before cancellation freed the candidate');
  await assert.rejects(
    prepareMeasuredUiFonts(simulation('constructor-error')),
    /Invalid font bytes/,
  );
  assert.throws(() => host.render(scene, simulation('constructor-error')), /Invalid font bytes/);
  const collectionOnly = {
    ui_layout: () =>
      JSON.stringify({
        elements: {
          owner: {
            collection: {
              cells: [
                { buttons: [{ presentation: { texts: [{ text: text('collection-only') }] } }] },
              ],
            },
          },
        },
      }),
    ui_font_data: () => new Uint8Array([1, 2, 3]),
  };
  let collectionReady = false;
  const collectionAdmission = prepareMeasuredUiFonts(collectionOnly).then(() => {
    collectionReady = true;
  });
  await flush();
  assert.equal(collectionReady, false);
  for (const font of pending.get('collection-only')) font.resolve();
  await collectionAdmission;
  assert.equal(collectionReady, true);
  const shaped = {
    ...text('outline'),
    fragments: [],
    shaped: {
      paths: { 1: 'M0 0L5 0L5 5Z' },
      glyphs: [{ glyph: 1, cluster: 0, position: [7, 19], scale: 0.02, color: [1, 0, 0, 1] }],
      decorations: [],
    },
  };
  const outlineNode = new Node();
  const outlineSimulation = {
    ui_layout: () => JSON.stringify({ elements: { label: { text: shaped } } }),
    ui_font_data: () => {
      throw new Error('Outline must not request browser font');
    },
  };
  await prepareMeasuredUiFonts(outlineSimulation);
  host.writeText(outlineNode, shaped, 'literal', outlineSimulation);
  assert.equal(outlineNode.children[0].tagName, 'SVG');
  assert.equal(outlineNode.children[0].children[0].d, shaped.shaped.paths[1]);
  assert.equal(outlineNode.children[0].children[0].transform, 'translate(7 19) scale(0.02 -0.02)');
  const firstSvg = outlineNode.children[0];
  host.writeText(outlineNode, shaped, 'literal', outlineSimulation);
  assert.equal(outlineNode.children[0], firstSvg, 'Unchanged outline report retains DOM');
  console.log(
    'Measured UI fonts: exact run painting, no fallback, awaited admission, failures and cancellation passed',
  );
} finally {
  globalThis.document = saved.document;
  globalThis.FontFace = saved.FontFace;
}
