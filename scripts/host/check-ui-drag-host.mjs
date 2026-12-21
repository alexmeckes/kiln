// Device ownership only. Rust conformance and the browser fixture verify policy.
import assert from 'node:assert/strict';
import { GameHost } from '../../web/game-host.js';
class Node {
  constructor(tag = 'DIV') {
    this.tagName = tag;
    this.listeners = {};
    this.style = {};
    this.dataset = {};
    this.clientWidth = 800;
    this.clientHeight = 600;
    this.captures = new Set();
  }
  addEventListener(type, handler) {
    (this.listeners[type] ||= []).push(handler);
  }
  emit(type, fields = {}) {
    for (const handler of this.listeners[type] || [])
      handler({ preventDefault() {}, stopPropagation() {}, target: this, ...fields });
  }
  append() {}
  remove() {
    this.removed = true;
  }
  focus() {
    document.activeElement = this;
    this.emit('focus');
  }
  blur() {
    document.activeElement = null;
    this.emit('blur');
  }
  getBoundingClientRect() {
    return { left: 10, top: 20 };
  }
  setPointerCapture(pointer) {
    this.captures.add(pointer);
  }
  releasePointerCapture(pointer) {
    if (this.captures.delete(pointer)) this.emit('lostpointercapture', { pointerId: pointer });
  }
}
globalThis.window = new Node();
globalThis.document = new Node();
document.createElement = (tag) => new Node(tag.toUpperCase());
Object.defineProperty(globalThis, 'navigator', {
  configurable: true,
  value: { getGamepads: () => [] },
});
const id = '44000000-0000-4000-8000-000000000001';
const errors = [],
  commands = [];
const host = new GameHost(new Node('CANVAS'), new Node(), {
  onError: (error) => errors.push(String(error)),
});
host.ui.unlock = () => {};
host.enabled = true;
const scene = {
  id: 'fixture',
  entities: {
    [id]: {
      components: {
        'engine.ui@1': {
          kind: 'panel',
          text: 'Map',
          color: [1, 1, 1, 1],
          background: [0, 0, 0, 1],
          font_size: 16,
        },
      },
    },
  },
};
const report = {
  viewport: [800, 600],
  focus_order: [],
  diagnostics: [],
  elements: {
    [id]: {
      visible: true,
      interactive: false,
      rect: [40, 40, 100, 80],
      clip: [40, 40, 100, 80],
      z_index: 1,
      drag_source: {
        payload: { kind: 'item', value: 'map' },
        revision: 0,
        threshold: 8,
        disabled: false,
      },
    },
  },
};
// Responses intentionally contain no threshold, hit-test or acceptance policy.
// This mock establishes only that the adapter forwards shared decisions intact.
const runtime = {
  ui_layout: () => JSON.stringify(report),
  ui_drag(json) {
    const { report: observation, state, command } = JSON.parse(json);
    commands.push(command);
    if (report.elements[id]) {
      assert.deepEqual(observation.elements[id].rect, report.elements[id].rect);
      assert.equal(observation.elements[id].interactive, report.elements[id].interactive === true);
    }
    let next = state;
    if (command.kind === 'down')
      next = { source: command.entity, pointer: command.pointer, dragging: false };
    if (command.kind === 'move') next = { ...state, dragging: true };
    if (['up', 'cancel'].includes(command.kind)) next = {};
    return JSON.stringify({
      state: next,
      messages:
        command.kind === 'reconcile'
          ? []
          : [{ channel: 'engine.ui.drag@1', entity: id, payload: { kind: command.kind } }],
      events: [],
    });
  },
};
host.renderUi(scene, runtime);
const authored = scene.entities[id],
  resolved = report.elements[id];
let node = host.nodes.get(id);
assert.equal(node.style.pointerEvents, 'auto', 'Drag panels must receive device events');
const higher = '44000000-0000-4000-8000-000000000004';
scene.entities[higher] = structuredClone(authored);
report.elements[higher] = structuredClone(resolved);
host.renderUi(scene, runtime);
const higherNode = host.nodes.get(higher);
node.remove();
host.nodes.delete(id);
host.renderUi(scene, runtime);
node = host.nodes.get(id);
assert.ok(
  Number(node.style.zIndex) < Number(higherNode.style.zIndex),
  'Recreated lower UUID covered the higher UUID at equal authored z',
);
delete scene.entities[higher];
delete report.elements[higher];
host.renderUi(scene, runtime);

const event = { pointerId: 5, button: 0, clientX: 60, clientY: 70 };
node.emit('pointerdown', event);
assert.deepEqual(commands.at(-1), {
  kind: 'down',
  entity: id,
  pointer: 'pointer:5',
  point: [50, 50],
});
node.emit('pointermove', { ...event, clientX: 80 });
node.emit('pointermove', { ...event, clientX: 90 });
assert.equal(commands.length, 1, 'Movement must coalesce before shared policy');
let input = host.input(runtime);
assert.deepEqual(
  input.messages.map((message) => message.payload.kind),
  ['down', 'move'],
);
assert.equal(commands.at(-1).point[0], 80);
node.emit('pointerup', { ...event, clientX: 300 });
assert.equal(node.captures.size, 0);
assert.deepEqual(
  host.input(runtime).messages.map((message) => message.payload.kind),
  ['up'],
);
assert.equal(host.input(runtime).messages, undefined, 'Semantic input repeated');
node.emit('pointerdown', event);
window.emit('blur');
assert.equal(host.ui.pointers.size, 0);
assert.deepEqual(
  host.input(runtime).messages.map((message) => message.payload.kind),
  ['down', 'cancel'],
);
node.emit('pointerdown', event);
host.configure(scene);
host.renderUi(scene, runtime);
assert.equal(host.input(runtime).messages, undefined, 'Old session messages crossed configure');
const oldNode = node;
node = host.nodes.get(id);
oldNode.emit('pointerdown', event);
assert.equal(host.ui.pointers.size, 0, 'Detached node acquired replacement capture');
node.emit('pointerdown', event);
delete scene.entities[id];
delete report.elements[id];
host.renderUi(scene, runtime);
assert.equal(host.ui.pointers.size, 0, 'Removed entity retained capture');
assert.deepEqual(
  host.input(runtime).messages.map((message) => message.payload.kind),
  ['down', 'cancel'],
);
assert.deepEqual(errors, []);
scene.entities[id] = authored;
report.elements[id] = resolved;
host.renderUi(scene, runtime);
node = host.nodes.get(id);
for (let index = 0; index < 20; index++) {
  node.emit('pointerdown', event);
  node.emit('pointermove', { ...event, clientX: 300 });
  node.emit('pointerup', { ...event, clientX: 300 });
}
assert.ok(host.ui.dragQueue.length <= 16, 'Semantic queue exceeded message bound');
assert.ok(new TextEncoder().encode(JSON.stringify(host.ui.dragQueue)).byteLength <= 12 * 1024);
assert.equal(host.ui.pointers.size, 0, 'Queue overflow wedged capture');
assert.equal(host.ui.dragBlocked, true);
assert.equal(errors.length, 1, 'Queue overflow must be observable and bounded');
assert.match(errors[0], /bounded capacity/);
for (let index = 0; index < 32; index++)
  host.ui.widgets.pending.set(String(index), {
    channel: 'engine.ui.edit@1',
    entity: String(index),
    payload: {},
  });
runtime.has_input_contexts = () => true;
host.captureResetPending = true;
input = host.input(runtime);
assert.equal(input.messages.length, 32, 'Shared transport count exceeded');
assert.equal(input.messages[0].channel, 'engine.input_capture_reset@1');
assert.ok(host.ui.widgets.pending.size > 0, 'Deferred widgets were discarded');
assert.equal(host.ui.dragBlocked, false, 'Draining did not admit fresh drags');
host.ui.widgets.clear();
host.ui.dragQueue = Array.from({ length: 10 }, () => ({
  channel: 'engine.ui.drag@1',
  entity: id,
  payload: { value: 'x'.repeat(600) },
}));
for (let index = 0; index < 12; index++)
  host.ui.widgets.pending.set(String(index), {
    channel: 'engine.ui.edit@1',
    entity: String(index),
    payload: { value: 'x'.repeat(4096) },
  });
input = host.input(runtime);
assert.ok(
  new TextEncoder().encode(JSON.stringify(input.messages)).byteLength <= 48 * 1024,
  'Drag and widgets consumed logical-action transport reserve',
);
assert.ok(host.ui.widgets.pending.size > 0, 'Byte-limited widget edits were discarded');

console.log(
  'UI drag coordinates, physical move coalescing, ordered fixed-tick messages, capture release, focus loss, session reset and detached-node ownership passed',
);
