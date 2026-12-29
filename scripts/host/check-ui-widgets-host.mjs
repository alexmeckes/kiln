// Device ownership/error tests. Real DOM/IME and GPU checks use the browser fixture.
import assert from 'node:assert/strict';
import { GameHost } from '../../web/game-host.js';
class Node {
  constructor(tag = 'DIV') {
    this.tagName = tag;
    this.listeners = {};
    this.style = {
      setProperty(name, value) {
        this[name] = value;
      },
    };
    this.dataset = {};
    this.children = [];
    this.clientWidth = 640;
    this.clientHeight = 540;
    this.value = '';
    this.checked = false;
  }
  addEventListener(type, listener) {
    (this.listeners[type] ||= []).push(listener);
  }
  emit(type, fields = {}) {
    const event = { target: this, preventDefault() {}, stopPropagation() {}, ...fields };
    for (const listener of this.listeners[type] || []) listener(event);
    return event;
  }
  append(node) {
    this.children.push(node);
  }
  remove() {
    this.removed = true;
  }
  focus() {
    document.activeElement?.blur();
    document.activeElement = this;
    this.emit('focus');
  }
  blur() {
    if (document.activeElement === this) document.activeElement = null;
    this.emit('blur');
  }
  get options() {
    return this.children;
  }
  get selectedOptions() {
    return this.children.filter((node) => node.selected);
  }
}
globalThis.window = new Node();
globalThis.document = new Node();
document.createElement = (tag) => new Node(tag.toUpperCase());
Object.defineProperty(globalThis, 'navigator', {
  configurable: true,
  value: { getGamepads: () => [] },
});
const id = (index) => `b9000000-0000-4000-8000-${String(index).padStart(12, '0')}`;
const errors = [],
  host = new GameHost(new Node('CANVAS'), new Node(), {
    onError: (error) => errors.push(error.message),
  });
// The isolated device test never opens Web Audio.
host.ui.unlock = () => {};
host.enabled = true;
const scene = { id: 'test', entities: {} },
  report = { viewport: [640, 540], elements: {}, focus_order: [], diagnostics: [] };
function add(index, kind, initial, other = {}) {
  const control = { kind, initial, ...other };
  scene.entities[id(index)] = {
    components: {
      'engine.ui@1': {
        kind: 'text',
        text: `Control ${index}`,
        font_size: 16,
        color: [1, 1, 1, 1],
        background: [0, 0, 0, 1],
      },
      'engine.ui_widget@1': { control, disabled: false, read_only: false },
    },
  };
  const valueKind = {
    text_entry: 'text',
    toggle: 'toggle',
    slider: 'number',
    select: 'selection',
    list: 'selections',
  }[kind];
  report.elements[id(index)] = {
    rect: [0, index * 40, 200, 32],
    clip: [0, 0, 200, 32],
    visible: true,
    interactive: true,
    scroll: [0, 0],
    scroll_max: [0, 0],
    z_index: 0,
    widget: { value: { kind: valueKind, value: initial }, revision: 0, last_edit: null },
  };
  report.focus_order.push(id(index));
}
add(1, 'text_entry', 'Pilot', { max_bytes: 32 });
add(2, 'toggle', false);
add(3, 'slider', 0.5, { min: 0, max: 1, step: 0.1 });
add(4, 'select', 'a', {
  options: [
    { id: 'a', label: 'First' },
    { id: 'b', label: '<script>literal</script>' },
  ],
});
add(5, 'list', ['a'], {
  max_selected: 2,
  options: [
    { id: 'a', label: 'First' },
    { id: 'b', label: 'Second' },
  ],
});
const runtime = {
  ui_layout() {
    return JSON.stringify(report);
  },
};
host.renderUi(scene, runtime);
const text = host.nodes.get(id(1));
text.focus();
text.emit('compositionstart');
text.value = '仮';
text.emit('input', { isComposing: true });
assert.equal(host.input(runtime).messages, undefined, 'Composition draft leaked into simulation');
text.value = '名前';
text.emit('compositionend');
text.emit('input');
text.emit('change');
const input = host.input(runtime);
assert.equal(input.messages.length, 1, 'Composition commit should coalesce once');
assert.deepEqual(input.messages[0].payload, {
  expected_revision: 0,
  value: { kind: 'text', value: '名前' },
});
assert.equal(host.input(runtime).messages, undefined, 'Committed edit repeated');
text.emit('input');
assert.equal(
  host.input(runtime).messages,
  undefined,
  'Late post-composition input repeated a submitted edit',
);
host.keys.add('KeyW');
host.keysPressed.add('KeyW');
assert.deepEqual(host.sample().keys, [], 'Focused text emitted gameplay key');
// Pending drafts survive read-only rendering until their tick is sampled.
text.value = 'draft';
text.emit('input');
host.renderUi(scene, runtime);
assert.equal(text.value, 'draft');
text.blur();
assert.equal(
  host.input(runtime).messages[0].payload.value.value,
  'draft',
  'Blur erased completed edit before fixed tick',
);
text.emit('input');
assert.equal(host.input(runtime).messages, undefined, 'Late input resurrected blurred edit');
text.focus();
text.emit('compositionstart');
text.value = 'cancelled';
text.blur();
text.emit('compositionend');
assert.equal(host.input(runtime).messages, undefined);
text.focus();
text.value = 'new';
text.emit('input');
host.enabled = false;
assert.equal(host.input(runtime).messages, undefined, 'Disable retained edit');
host.enabled = true;
scene.entities[id(1)].components['engine.ui_widget@1'].read_only = true;
host.renderUi(scene, runtime);
text.focus();
text.value = 'forged';
text.emit('input');
assert.equal(host.input(runtime).messages, undefined);
assert.equal(text.readOnly, true);
const toggle = host.nodes.get(id(2));
text.focus();
assert.equal(text.dataset.focusVisible, 'true', 'A pressed text input paints as focused');
toggle.focus();
assert.equal(toggle.dataset.focusVisible, 'false');
toggle.emit('keydown', { code: 'Space' });
assert.equal(toggle.dataset.focusVisible, 'true', 'A native widget key shows focus');
window.emit('pointerdown', { pointerType: 'mouse' });
assert.equal(toggle.dataset.focusVisible, 'false');
toggle.checked = true;
toggle.emit('input');
assert.equal(host.input(runtime).messages[0].payload.value.value, true);
const select = host.nodes.get(id(4));
assert.equal(select.options[1].textContent, '<script>literal</script>');
select.focus();
select.value = 'b';
select.emit('change');
assert.equal(host.input(runtime).messages[0].payload.value.kind, 'selection');
const list = host.nodes.get(id(5));
list.focus();
list.options[1].selected = true;
list.emit('change');
assert.deepEqual(host.input(runtime).messages[0].payload.value.value, ['a', 'b']);
// Removing an entity invalidates detached callbacks and releases all device state.
const oldNode = toggle;
delete scene.entities[id(2)];
delete report.elements[id(2)];
report.focus_order = report.focus_order.filter((key) => key !== id(2));
host.renderUi(scene, runtime);
oldNode.emit('input');
assert.equal(host.input(runtime).messages, undefined);
// Queue count and wire budget report overflow without growing the queue.
for (let index = 10; index < 44; index++) add(index, 'text_entry', '', { max_bytes: 4096 });
host.renderUi(scene, runtime);
for (let index = 10; index < 44; index++) {
  host.ui.focused = id(index);
  const node = host.nodes.get(id(index));
  node.value = 'x';
  node.emit('input');
}
assert.equal(host.ui.widgets.pending.size, 32);
assert.equal(host.ui.widgets.rejected, 2);
assert.equal(errors.length, 2);
host.ui.widgets.clear();
for (let index = 10; index < 44; index++) {
  host.ui.focused = id(index);
  const node = host.nodes.get(id(index));
  node.value = 'x'.repeat(4096);
  node.emit('input');
}
assert(host.ui.widgets.pending.size < 32);
assert(errors.some((error) => error.includes('48 KiB')));
// A newly blocked native widget loses pending edits and IME drafts immediately.
const blocked = id(10);
host.ui.focused = blocked;
const blockedNode = host.nodes.get(blocked);
blockedNode.emit('compositionstart');
report.elements[blocked].interactive = false;
host.renderUi(scene, runtime);
assert.equal(host.ui.widgets.pending.has(blocked), false);
assert.equal(host.ui.widgets.composing.has(blocked), false);
assert.equal(blockedNode.disabled, true);
blockedNode.emit('compositionstart');
blockedNode.emit('compositionend');
assert.equal(host.ui.widgets.pending.has(blocked), false);
assert.equal(host.ui.widgets.composing.has(blocked), false);
const before = host.ui.widgets.pending.size;
host.reset();
assert(before > 0);
assert.equal(host.ui.widgets.pending.size, 0);
assert.equal(host.ui.widgets.signatures.size, 0);
console.log(
  'Typed UI device drafts, IME, focus isolation, queue bounds, detached events, read-only and cancellation passed',
);

// Reused revisions cannot make pending collection drafts cross content/incarnations.
const { WidgetDevices, CollectionTouch, WIDGET } = await import('../../web/game-host-widgets.js');
const currentCollection = { source: 'new', owner_generation: 2, anchor: 'current' };
let sampled;
const collectionHost = {
  report: {
    elements: {
      owner: {
        rect: [0, 0, 100, 100],
        widget: { revision: 0, value: { kind: 'collection', value: currentCollection } },
      },
    },
  },
  simulation: {
    ui_collection(request) {
      sampled = JSON.parse(request).value;
      return JSON.stringify({ view: { cells: [] } });
    },
  },
};
const drafts = new WidgetDevices(collectionHost);
for (const stale of [
  { ...currentCollection, source: 'old' },
  { ...currentCollection, owner_generation: 1 },
]) {
  drafts.pending.set('owner', {
    payload: { expected_revision: 0, value: { kind: 'collection', value: stale } },
  });
  drafts.collectionView('owner');
  assert.deepEqual(sampled, currentCollection);
}
drafts.pending.set('owner', {
  payload: {
    expected_revision: 0,
    value: { kind: 'collection', value: { ...currentCollection, anchor: 'draft' } },
  },
});
drafts.collectionView('owner');
assert.equal(sampled.anchor, 'draft');

// Collection buttons pin structure/incarnation, while prices may change mid-press.
const cell = {
  id: 'farm',
  focused: true,
  disabled: false,
  buttons: [{ id: 'buy', rect: [40, 2, 58, 28], disabled: false }],
  rect: [0, 0, 100, 32],
};
collectionHost.enabled = true;
collectionHost.scene = {
  entities: { owner: { components: { [WIDGET]: { control: { kind: 'collection' } } } } },
};
collectionHost.report.elements.owner.interactive = true;
collectionHost.report.elements.owner.collection = { cells: [cell] };
collectionHost.focus = () => {};
collectionHost.collectionTouch = { event: () => false, cancel() {}, state: {} };
collectionHost.onError = (error) => errors.push(error.message);
collectionHost.nodes = new Map();
collectionHost.widgets = drafts;
drafts.pending.clear();
const owner = new Node();
const row = { dataset: { itemId: 'farm' } };
const button = { dataset: { collectionButton: 'buy' }, parentNode: row, closest: () => button };
owner.contains = (node) => node === button;
document.elementFromPoint = () => button;
drafts.bind('owner', owner, (type, listener) => owner.addEventListener(type, listener));
owner.emit('pointerdown', { target: button, pointerId: 1 });
// Neither a price change nor an unrelated value revision invalidates activation.
collectionHost.scene.entities.owner.components[WIDGET].control.price = 'new';
collectionHost.report.elements.owner.widget.revision++;
owner.emit('pointerup', { pointerId: 1 });
owner.emit('click', { target: button });
assert.deepEqual(drafts.messages(), [
  {
    channel: 'engine.ui.collection_activate@1',
    entity: 'owner',
    payload: { owner_generation: 2, source: 'new', item: 'farm', button: 'buy' },
  },
]);
owner.emit('pointerdown', { target: button, pointerId: 2 });
cell.buttons[0].disabled = true;
owner.emit('pointerup', { pointerId: 2 });
assert.deepEqual(drafts.messages(), []);
owner.emit('pointerdown', { target: button, pointerId: 22 });
cell.buttons[0].disabled = false;
owner.emit('pointerup', { pointerId: 22 });
assert.deepEqual(drafts.messages(), []);
owner.emit('pointerdown', { target: button, pointerId: 3 });
currentCollection.owner_generation++;
owner.emit('pointerup', { pointerId: 3 });
assert.deepEqual(drafts.messages(), []);
owner.emit('pointerdown', { target: button, pointerId: 4 });
document.elementFromPoint = () => null;
owner.emit('pointermove', { pointerId: 4 });
document.elementFromPoint = () => button;
owner.emit('pointerup', { pointerId: 4 });
assert.deepEqual(drafts.messages(), []);
assert.equal(drafts.collectionKey('owner', 'ArrowRight'), true);
drafts.collectionKey('owner', 'Enter');
drafts.collectionKey('owner', 'Enter', true);
assert.equal(drafts.messages().length, 1);
for (let i = 0; i < 33; i++)
  drafts.activateCollection('owner', { ...currentCollection, item: 'farm', button: 'buy' });
assert.equal(drafts.activations.length, 32);
drafts.clear();
assert.equal(drafts.activations.length, 0);
assert.equal(drafts.buttonFocus.size, 0);
console.log(
  'Collection button pointer, live-price, stale incarnation, disabled, keyboard and queue checks passed',
);

// The host translates Rust cell-local rectangles and forwards shared touch output.
collectionHost.report.routing = { lifetimes: { owner: 3 }, eligible_controls: ['owner'] };
collectionHost.report.elements.owner.visible = true;
collectionHost.report.elements.owner.clip = [0, 0, 100, 100];
cell.rect = [5, 10, 100, 32];
const touch = new CollectionTouch(collectionHost);
assert.deepEqual(touch.observation('owner').buttons, [
  { item: 'farm', id: 'buy', rect: [45, 12, 58, 28], disabled: false },
]);
collectionHost.simulation.ui_collection_touch = () =>
  JSON.stringify({
    state: {},
    output: {
      entity: 'owner',
      handled: true,
      drag: [],
      activate: { owner_generation: 3, source: 'new', item: 'farm', button: 'buy' },
    },
  });
touch.transition({ kind: 'up' }, 'owner');
assert.equal(drafts.messages()[0].payload.button, 'buy');

// Removing a presentation-only button clears focus instead of trapping Enter.
drafts.collectionKey('owner', 'ArrowRight');
assert.equal(drafts.buttonFocus.get('owner').button, 'buy');
cell.buttons = [];
let fallbackKey;
collectionHost.simulation.ui_collection = (request) => {
  fallbackKey = JSON.parse(request).command.code;
  return JSON.stringify({ value: currentCollection, view: { cells: [] } });
};
drafts.collectionKey('owner', 'Enter');
assert.equal(drafts.buttonFocus.has('owner'), false);
assert.equal(fallbackKey, 'Enter');
assert.equal(drafts.activations.length, 0);

// Keyboard uses stable IDs with native-equivalent edge behavior.
cell.buttons = [{ id: 'buy' }, { id: 'sell' }];
drafts.pending.clear();
drafts.submitted.clear();
for (const [code, expected] of [
  ['ArrowLeft', 'sell'],
  ['ArrowRight', 'sell'],
  ['ArrowLeft', 'buy'],
  ['ArrowLeft', undefined],
  ['ArrowRight', 'buy'],
  ['Home', undefined],
]) {
  drafts.collectionKey('owner', code);
  assert.equal(drafts.buttonFocus.get('owner')?.button, expected);
  drafts.pending.clear();
}

// Repainting and price changes retain bounded button DOM nodes and recolor only
// text that inherited the normal paint; authored emphasis retains its color.
class CollectionNode extends Node {
  setAttribute(name, value) {
    this[name] = value;
  }
  removeAttribute(name) {
    delete this[name];
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] || null;
  }
  querySelectorAll(selector) {
    const key = selector.includes('collection-pool')
      ? 'collectionPool'
      : selector.includes('collection-button')
        ? 'collectionButton'
        : selector.includes('collection-label')
          ? 'collectionLabel'
          : 'collectionText';
    return this.children.filter((child) => Object.hasOwn(child.dataset, key) && !child.removed);
  }
  append(node) {
    super.append(node);
    node.parentNode = this;
  }
}
document.createElement = (tag) => new CollectionNode(tag);
const normal = {
  color: [1, 1, 1, 1],
  background: [0, 0, 0, 1],
  border_width: 0,
  border_color: [0, 0, 0, 0],
};
const pressedPaint = { ...normal, color: [0, 1, 0, 1] };
const emphasized = [1, 0, 0, 1];
const textReport = {
  plain_text: 'buy',
  fragments: [{ color: normal.color }, { color: emphasized }],
  shaped: { glyphs: [{ color: normal.color }], decorations: [{ color: normal.color }] },
};
cell.buttons = [
  {
    id: 'buy',
    rect: [0, 0, 30, 30],
    disabled: false,
    pressed_paint: pressedPaint,
    focused_paint: pressedPaint,
    presentation: {
      paint: normal,
      opacity: 1,
      image: null,
      texts: [{ rect: [0, 0, 30, 30], text: textReport }],
    },
  },
];
cell.label = 'farm';
cell.index = 0;
collectionHost.report.elements.owner.collection = { cells: [cell], total: 1 };
collectionHost.writeImage = () => {};
let paintedText;
collectionHost.writeText = (_node, report) => {
  if (report) paintedText = report;
};
const collectionNode = new CollectionNode();
// Keyboard button focus is painted only while the host shows focus.
collectionHost.focusVisible = true;
const widgetDefinition = collectionHost.scene.entities.owner.components[WIDGET];
widgetDefinition.control.collection = { max_selected: 0 };
const renderButtons = () =>
  drafts.render(
    'owner',
    collectionNode,
    widgetDefinition,
    collectionHost.report.elements.owner.widget,
    'Shop',
    true,
  );
drafts.pending.clear();
drafts.submitted.clear();
renderButtons();
const pooledCell = collectionNode.children[0].children[0];
const pooledButton = pooledCell.querySelector('[data-collection-button]');
drafts.buttonFocus.set('owner', {
  owner_generation: currentCollection.owner_generation,
  source: currentCollection.source,
  item: 'farm',
  button: 'buy',
});
renderButtons();
assert.equal(pooledCell.querySelector('[data-collection-button]'), pooledButton);
assert.deepEqual(
  paintedText.fragments.map((fragment) => fragment.color),
  [pressedPaint.color, emphasized],
);
assert.deepEqual(paintedText.shaped.glyphs[0].color, pressedPaint.color);
assert.deepEqual(paintedText.shaped.decorations[0].color, pressedPaint.color);
assert.deepEqual(textReport.fragments[0].color, normal.color);
cell.buttons[0].presentation.texts[0].text.plain_text = 'new price';
renderButtons();
assert.equal(pooledCell.querySelector('[data-collection-button]'), pooledButton);

// After a press the button keeps device focus unpainted, and the focused cell is
// projected again without the paint Rust bakes into it. The report keeps real focus.
collectionHost.focusVisible = false;
let projected = 0;
collectionHost.simulation.ui_collection = (request) => {
  assert.equal(JSON.parse(request).value.focused, null);
  projected++;
  return JSON.stringify({ view: { cells: [{ ...cell, focused: false }], total: 1 } });
};
renderButtons();
renderButtons();
assert.equal(projected, 1, 'The unfocused projection is reused for an unchanged report');
assert.equal(pooledButton.style.outline, 'none');
assert.deepEqual(paintedText.fragments[0].color, normal.color);
assert.equal(pooledCell.style.outline, 'none');
assert.equal(collectionNode['aria-activedescendant'], 'collection-owner-0');
assert.equal(cell.focused, true);
collectionHost.focusVisible = true;
renderButtons();
assert.equal(pooledButton.style.outline, '1px solid #8bd5ff');

cell.disabled = true;
cell.buttons[0].presentation.opacity = 0.45;
renderButtons();
assert.equal(pooledButton.style.opacity, '1');
// An initially disabled touch remains unpressed after an affordability update.
cell.disabled = false;
drafts.buttonFocus.clear();
collectionHost.collectionTouch.state = {
  entity: 'owner',
  phase: 'pending',
  item: 'farm',
  button: 'buy',
  source: currentCollection.source,
  generation: currentCollection.owner_generation,
  button_disabled: true,
};
renderButtons();
assert.equal(pooledButton.style.background, 'rgba(0,0,0,1)');
assert.deepEqual(paintedText.fragments[0].color, normal.color);
console.log(
  'Collection DOM pooling, inherited text paint, keyboard edges and flattened opacity passed',
);
