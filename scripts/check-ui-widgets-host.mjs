// Device ownership/error tests. Real DOM/IME and GPU checks use the browser fixture.
import assert from 'node:assert/strict';
import { GameHost } from '../web/game-host.js';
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
toggle.focus();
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
const { WidgetDevices } = await import('../web/game-host-widgets.js');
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
