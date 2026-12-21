// Adapter ownership only: Rust conformance owns activation and placement policy.
import assert from 'node:assert/strict';
import { GameHost } from '../../web/game-host.js';
class Node {
  constructor(tag = 'DIV') {
    this.tagName = tag;
    this.style = {};
    this.dataset = {};
    this.listeners = {};
    this.listenerOptions = {};
    this.clientWidth = 800;
    this.clientHeight = 600;
  }
  addEventListener(type, handler, options) {
    (this.listeners[type] ||= []).push(handler);
    (this.listenerOptions[type] ||= []).push(options);
  }
  emit(type, fields = {}) {
    for (const handler of this.listeners[type] || [])
      handler({ target: this, preventDefault() {}, stopPropagation() {}, ...fields });
  }
  getBoundingClientRect() {
    return { left: 10, top: 20 };
  }
  append() {}
  remove() {}
  focus() {
    document.activeElement = this;
    this.emit('focus');
  }
  blur() {
    document.activeElement = null;
    this.emit('blur');
  }
}
globalThis.window = new Node();
globalThis.document = new Node();
document.createElement = (tag) => new Node(tag.toUpperCase());
Object.defineProperty(globalThis, 'navigator', {
  configurable: true,
  value: { getGamepads: () => [] },
});
const anchor = '45000000-0000-4000-8000-000000000001';
const popup = '45000000-0000-4000-8000-000000000002';
const errors = [],
  samples = [];
const host = new GameHost(new Node('CANVAS'), new Node(), {
  onError: (error) => errors.push(String(error)),
});
host.enabled = true;
for (const type of ['pointermove', 'pointerout', 'pointerdown'])
  assert.ok(
    window.listenerOptions[type].includes(true),
    'Hover observation must precede control propagation',
  );
const ui = (text) => ({
  kind: 'panel',
  text,
  color: [1, 1, 1, 1],
  background: [0, 0, 0, 1],
  font_size: 16,
});
const scene = {
  id: 'popup-adapter',
  entities: Object.fromEntries(
    [anchor, popup].map((id) => [id, { components: { 'engine.ui@1': ui(id) } }]),
  ),
};
const element = (rect) => ({ visible: true, interactive: false, rect, clip: rect, z_index: 0 });
const report = {
  viewport: [800, 600],
  focus_order: [anchor],
  diagnostics: [],
  elements: { [anchor]: element([20, 20, 100, 40]), [popup]: element([4, 68, 300, 80]) },
  popup_hover_surfaces: { [anchor]: { clip: [20, 20, 100, 40], z_index: 0 } },
  popups: {
    [popup]: {
      declaration: { anchor, mode: 'tooltip', delay_ms: 500 },
      available: true,
      members: [popup],
      visible_members: [popup],
      trigger_members: [anchor],
      generation: 0,
      anchor_generation: 0,
    },
  },
};
let returnedVisibility = false;
const simulation = {
  ui_layout: () => JSON.stringify(report),
  ui_popup(json) {
    const request = JSON.parse(json);
    samples.push(request);
    assert.deepEqual(request.report, {
      popups: report.popups,
      hover_surfaces: report.popup_hover_surfaces,
    });
    assert.ok(Number.isSafeInteger(request.sample.elapsed_ms));
    return JSON.stringify({
      state: { receipt: 'shared' },
      visibility: { [popup]: returnedVisibility },
    });
  },
};
host.renderUi(scene, simulation);
let node = host.nodes.get(anchor);
assert.equal(node.style.pointerEvents, 'none', 'Passive anchor must preserve click pass-through');
assert.equal(host.nodes.get(popup).hidden, true);
window.emit('pointermove', { clientX: 40, clientY: 50, pointerType: 'mouse' });
assert.deepEqual(samples.at(-1).sample.pointer, [30, 30]);
assert.equal(samples.at(-1).sample.hovered, null, 'DOM hover must not decide popup targets');
returnedVisibility = true;
host.renderUi(scene, simulation);
assert.equal(host.nodes.get(popup).hidden, false, 'Rust visibility was not applied');
assert.equal(host.nodes.get(popup).style.left, '4px', 'Rust placement was changed');
assert.equal(host.nodes.get(popup).style.pointerEvents, 'none');
// A detached tooltip can still have a logical scroll ancestor. Its painted
// surface must remain passive so that moving onto it releases anchor hover.
scene.entities[anchor].components['engine.ui_layout@1'] = { overflow: 'scroll' };
scene.entities[popup].components['engine.ui_layout@1'] = { parent: anchor };
report.elements[anchor].scroll = [0, 0];
host.renderUi(scene, simulation);
assert.equal(host.nodes.get(popup).style.pointerEvents, 'none');
node.focus();
assert.equal(samples.at(-1).sample.focused, anchor);
window.emit('pointermove', { clientX: 40, clientY: 50, pointerType: 'mouse' });
window.emit('pointerdown', { pointerType: 'touch' });
assert.equal(samples.at(-1).sample.pointer, null, 'Touch start retained a previous mouse hover');
assert.equal(samples.at(-1).sample.focused, anchor, 'Touch start discarded keyboard focus');
window.emit('pointerout', { relatedTarget: null });
assert.equal(samples.at(-1).sample.pointer, null);
window.emit('blur');
assert.deepEqual(host.ui.popupState, {}, 'Focus loss retained popup state');
assert.equal(host.ui.popupPoint, null);
const detached = node;
host.configure(scene);
host.renderUi(scene, simulation);
node = host.nodes.get(anchor);
assert.notEqual(node, detached);
assert.deepEqual(samples.at(-1).state, {}, 'Load/configure reused popup activation');
assert.equal(samples.at(-1).sample.pointer, null);
const count = samples.length;
detached.emit('pointerenter');
assert.equal(samples.length, count, 'Detached node supplied hover to replacement');
assert.equal(host.ui.hovered, null);
node.emit('pointerenter');
delete report.elements[anchor];
delete scene.entities[anchor];
returnedVisibility = false;
host.renderUi(scene, simulation);
assert.equal(host.ui.hovered, null, 'Removed anchor retained hover');
assert.equal(host.nodes.get(popup).hidden, true);
simulation.ui_popup = () => {
  throw new Error('Replaced runtime must not be accessed during reset');
};
assert.doesNotThrow(() => host.configure(scene));
assert.deepEqual(errors, []);
console.log(
  'Popup host forwards monotonic hover/focus observations and shared visibility/geometry, clears transient state and rejects detached nodes',
);
