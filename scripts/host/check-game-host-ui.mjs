// Actual DOM/input adapter against a mocked Rust layout and mapping boundary.
// Layout arithmetic, GPU hit testing and device capture still need real browser checks.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { GameHost } from '../../web/game-host.js';

class Node {
  constructor(tag = 'DIV') {
    this.tagName = tag;
    this.listeners = {};
    this.writes = [];
    const observed = (group, object) =>
      new Proxy(object, {
        set: (target, key, value) => {
          this.writes.push({ group, key, value });
          target[key] = value;
          return true;
        },
      });
    for (const key of ['className', 'hidden', 'textContent', 'tabIndex', 'type', 'disabled']) {
      let value;
      Object.defineProperty(this, key, {
        get: () => value,
        set: (next) => {
          this.writes.push({ group: 'property', key, value: next });
          value = next;
          if ((key === 'hidden' || key === 'disabled') && next && document.activeElement === this)
            this.blur();
        },
      });
    }
    this.dataset = observed('dataset', {});
    this.style = observed('style', {
      setProperty(name, value) {
        this[name] = value;
      },
    });
    this.children = [];
    this.captures = new Set();
    this.clientWidth = 320;
    this.clientHeight = 480;
  }
  addEventListener(type, fn) {
    (this.listeners[type] ||= []).push(fn);
  }
  emit(type, fields = {}) {
    const event = {
      target: this,
      defaultPrevented: false,
      stopped: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {
        this.stopped = true;
      },
      ...fields,
    };
    for (const fn of this.listeners[type] || []) fn(event);
    return event;
  }
  append(node) {
    node.parentNode = this;
    this.children.push(node);
  }
  prepend(node) {
    this.children = this.children.filter((child) => child !== node);
    this.children.unshift(node);
    node.parentNode = this;
  }
  remove() {
    this.removed = true;
  }
  focus() {
    if (document.activeElement === this) return;
    document.activeElement?.blur();
    document.activeElement = this;
    this.emit('focus');
  }
  blur() {
    if (document.activeElement === this) document.activeElement = null;
    this.emit('blur');
  }
  setPointerCapture(pointer) {
    this.captures.add(pointer);
  }
  releasePointerCapture(pointer) {
    if (this.captures.delete(pointer)) this.emit('lostpointercapture', { pointerId: pointer });
  }
  getBoundingClientRect() {
    return { left: 10, top: 20, width: 320, height: 480 };
  }
}
const saved = {
  window: globalThis.window,
  document: globalThis.document,
  navigator: globalThis.navigator,
};
globalThis.window = new Node();
globalThis.document = new Node();
document.createElement = (tag) => new Node(tag.toUpperCase());
let pads = [];
Object.defineProperty(globalThis, 'navigator', {
  configurable: true,
  value: { getGamepads: () => pads },
});
try {
  const canvas = new Node('CANVAS'),
    layer = new Node(),
    errors = [];
  const host = new GameHost(canvas, layer, { onError: (error) => errors.push(error.message) });
  host.audioEnabled = false;
  const ui = (text, action) => ({
    kind: 'button',
    text,
    rect: [999, 999, 999, 999],
    anchor: 'center',
    fit_viewport: true,
    color: [1, 1, 1, 1],
    background: [0, 0, 0, 1],
    font_size: 14,
    z_index: 1,
    visible: true,
    action,
  });
  const entity = (text, control, layout = {}) => ({
    components: {
      'engine.ui@1': ui(text, control ? null : text),
      'engine.ui_layout@1': layout,
      ...(control ? { 'engine.ui_control@1': control } : {}),
    },
  });
  const scene = {
    id: 'first',
    entities: {
      stick: entity('Move', { kind: 'stick', x_action: 'x', y_action: 'y', deadzone: 0.15 }),
      hold: entity('Hold', { kind: 'hold', action: 'fire', value: 1 }),
      button: entity('click'),
      panel: entity('Panel', null, { overflow: 'scroll' }),
      child: entity('child', null, { parent: 'panel' }),
    },
  };
  scene.entities.panel.components['engine.ui@1'].kind = 'panel';
  scene.entities.panel.components['engine.ui@1'].action = null;
  const geometry = {
    stick: [0, 300, 100, 100],
    hold: [200, 300, 70, 60],
    button: [200, 200, 70, 60],
    panel: [0, 0, 180, 180],
    child: [0, 0, 180, 60],
  };
  const requests = [],
    mapped = [];
  let visibility = {};
  let scrollFocusTest = false;
  let progress = null;
  const simulation = {
    ui_layout(json) {
      const request = JSON.parse(json);
      requests.push(request);
      for (const id of Object.keys(request.scroll)) assert.equal(id, 'panel');
      const offset = Math.max(0, Math.min(240, request.scroll.panel?.[1] || 0));
      return JSON.stringify({
        viewport: request.viewport,
        elements: Object.fromEntries(
          Object.entries(geometry).map(([id, rect]) => [
            id,
            {
              progress: id === 'panel' ? progress : null,
              rect,
              clip: id === 'child' ? [8, 9, 150, 40] : rect,
              content_size: id === 'panel' ? [180, 420] : rect.slice(2),
              scroll: id === 'panel' ? [0, offset] : [0, 0],
              scrollable: id === 'panel',
              scroll_max: id === 'panel' ? [0, 240] : [0, 0],
              visible:
                visibility[id] !== false &&
                (!scrollFocusTest ||
                  (id === 'child' ? offset < 60 : id === 'later' ? offset >= 180 : true)),
              interactive: id !== 'panel',
              z_index: id === 'hold' ? 7 : 1,
            },
          ]),
        ),
        focus_order: (scrollFocusTest
          ? offset < 60
            ? ['child']
            : offset >= 180
              ? ['later']
              : []
          : ['child', 'button', 'hold']
        ).filter((id) => visibility[id] !== false),
        diagnostics: [{ code: 'mock_contract' }],
      });
    },
    map_ui_input(json) {
      const sample = JSON.parse(json);
      mapped.push(sample);
      // This fake mapper deliberately differs from browser normalization to prove
      // that configured scales/deadzones are left to the Rust mapping boundary.
      const actions = {};
      for (const { entity, value } of sample.controls) {
        if (entity === 'stick') {
          actions.x = value[0] * 0.5;
          actions.y = value[1] * -0.5;
        }
        if (entity === 'hold') actions.fire = value[0];
      }
      return JSON.stringify({ actions });
    },
  };
  const render = () =>
    host.update({ tick: 0, scene, entities: [] }, { simulation, playing: true, running: true });
  host.configure(scene);
  render();
  assert.deepEqual(requests[0], { viewport: [320, 480], scroll: {} });
  assert.equal(host.nodes.get('button').style.left, '200px');
  assert.equal(host.nodes.get('child').style.clipPath, 'inset(9px 22px 11px 8px)');
  assert.equal(host.nodes.get('hold').style.zIndex, '8');
  const observation = host.uiState();
  observation.elements.hold.rect[0] = 999;
  assert.equal(
    host.uiState().elements.hold.rect[0],
    200,
    'Observation cannot mutate device/layout state',
  );
  const stick = host.nodes.get('stick'),
    hold = host.nodes.get('hold'),
    button = host.nodes.get('button');
  const clearWrites = () => {
    for (const node of host.nodes.values()) node.writes.length = 0;
  };
  const writes = () => [...host.nodes.values()].flatMap((node) => node.writes);
  clearWrites();
  const queried = requests.length;
  render();
  assert.equal(requests.length, queried + 1, 'Every render still observes current Rust layout');
  assert.deepEqual(writes(), [], 'An unchanged report does not rewrite DOM content or styles');

  // The same scene object and fixed tick can change after restoration or a live
  // edit. Primitive copies, rather than object identity/tick caches, detect it.
  scene.entities.button.components['engine.ui_state@1'] = {
    text: 'Changed at tick zero',
    visible: true,
  };
  scene.entities.button.components['engine.ui@1'].color[0] = 0.5;
  scene.entities.button.components['engine.ui@1'].font_size = 16;
  render();
  assert.equal(button.textContent, 'Changed at tick zero');
  assert.equal(button.style.color, 'rgba(128,255,255,1)');
  assert.equal(button.style.fontSize, '16px');
  assert.deepEqual(
    writes()
      .map(({ key }) => key)
      .sort(),
    ['color', 'fontSize', 'textContent'],
  );
  clearWrites();
  render();
  assert.deepEqual(writes(), []);
  delete scene.entities.button.components['engine.ui_state@1'];
  scene.entities.button.components['engine.ui@1'].color[0] = 1;
  scene.entities.button.components['engine.ui@1'].font_size = 14;
  geometry.button[0] = 196;
  layer.clientWidth = 360;
  render();
  assert.deepEqual(requests.at(-1).viewport, [360, 480]);
  assert.equal(button.style.left, '196px', 'Fresh resolved geometry is applied immediately');
  assert.equal(button.textContent, 'click');
  geometry.button[0] = 200;
  layer.clientWidth = 320;
  render();
  button.focus();
  clearWrites();
  render();
  assert.deepEqual(writes(), [], 'Focus events and rendering share the same written-value cache');
  host.clearInput();
  const pointer = (pointerId, clientX, clientY) => ({
    pointerId,
    clientX,
    clientY,
    pointerType: 'touch',
    button: 0,
  });
  const down = stick.emit('pointerdown', pointer(1, 110, 320));
  hold.emit('pointerdown', pointer(2, 225, 340));
  assert(down.defaultPrevented && down.stopped);
  assert.equal(host.deviceState().ui_pointers, 2);
  assert.deepEqual(host.input(simulation).actions, { x: 0.5, y: -0.5, fire: 1 });
  assert.deepEqual(mapped.at(-1).controls, [
    { entity: 'stick', value: [1, 1] },
    { entity: 'hold', value: [1, 0] },
  ]);
  assert(!host.mapsPresent, 'Virtual controls work without a physical input map');
  assert.deepEqual(
    host.sample().mouse_buttons,
    [],
    'UI pointers never enter canvas button samples',
  );
  hold.emit('pointerup', pointer(2, 225, 340));
  assert.deepEqual(host.input(simulation).actions, { x: 0.5, y: -0.5 });
  hold.emit('pointerdown', pointer(3, 225, 340));
  hold.emit('pointerup', pointer(3, 225, 340));
  assert.equal(
    host.input(simulation).actions.fire,
    1,
    'Quick hold press/release survives one fixed tick',
  );
  assert.equal(host.input(simulation).actions.fire, undefined, 'Quick hold does not repeat');
  hold.emit('pointerdown', pointer(4, 225, 340));
  hold.emit('pointercancel', pointer(4, 225, 340));
  assert.equal(
    host.input(simulation).actions.fire,
    undefined,
    'Cancellation discards the quick tap',
  );
  hold.emit('pointerdown', pointer(5, 225, 340));
  hold.emit('lostpointercapture', pointer(5, 225, 340));
  assert.equal(host.input(simulation).actions.fire, undefined);
  assert.equal(host.uiState().active_pointers, 1, 'Lost hold capture preserves the other stick');
  stick.emit('pointerup', pointer(1, 110, 320));

  // Multiple pointers on one hold, and an explicit independent capture bound.
  for (let id = 10; id < 21; id++) hold.emit('pointerdown', pointer(id, 225, 340));
  assert.equal(host.uiState().active_pointers, 10);
  host.input(simulation);
  hold.emit('pointerup', pointer(10, 225, 340));
  assert.equal(host.input(simulation).actions.fire, 1);
  host.enabled = false;
  assert.equal(host.uiState().active_pointers, 0);
  assert.deepEqual(host.input(simulation).actions, {});
  assert.equal(host.uiState().focused, null);
  render();

  // Keyboard/device focus navigation does not leak into game actions.
  window.emit('keydown', { code: 'Tab' });
  assert.equal(host.uiState().focused, 'child');
  window.emit('keydown', { code: 'Tab' });
  assert.equal(host.uiState().focused, 'button');
  window.emit('keydown', { code: 'Enter', repeat: false });
  window.emit('keydown', { code: 'Enter', repeat: true });
  assert.deepEqual(host.input(simulation).actions, { click: 1 });
  assert.deepEqual(host.input(simulation).actions, {});
  assert.equal(host.keys.size, 0);
  host.keys.add('ArrowUp');
  assert.deepEqual(
    host.sample().keys,
    [],
    'A direction held before UI focus cannot leak to gameplay',
  );
  host.keys.clear();
  window.emit('keydown', { code: 'ArrowDown' });
  assert.equal(host.uiState().focused, 'hold');
  window.emit('keydown', { code: 'Space', repeat: false });
  window.emit('keyup', { code: 'Space' });
  assert.equal(host.input(simulation).actions.fire, 1);
  assert.equal(host.input(simulation).actions.fire, undefined);
  assert.equal(hold.dataset.focused, 'true');
  window.emit('keydown', { code: 'Escape' });
  assert.equal(host.uiState().focused, null);
  const pad = (pressed) => ({
    buttons: Array.from({ length: 16 }, (_, i) => (pressed.includes(i) ? 1 : 0)),
    axes: [],
  });
  let unfocused = [pad([13])];
  host.ui.gamepads(unfocused, 900);
  assert.equal(host.uiState().focused, null, 'Dpad remains gameplay until UI focus is entered');
  assert.equal(unfocused[0].buttons[13], 1);
  host.ui.gamepads([pad([8])], 901, () => false);
  assert.equal(host.uiState().focused, null, 'An authored Select binding stays gameplay');
  host.ui.gamepads([pad([8])], 902);
  assert.equal(host.uiState().focused, 'child');
  host.ui.gamepads([pad([])], 903);
  let device = [pad([13])];
  host.ui.gamepads(device, 1000);
  assert.equal(host.uiState().focused, 'button');
  assert.equal(device[0].buttons[13], 0);
  host.ui.gamepads([pad([13])], 1200);
  assert.equal(host.uiState().focused, 'button', 'Dpad repeat has an initial delay');
  host.ui.gamepads([pad([13])], 1400);
  assert.equal(host.uiState().focused, 'hold');
  host.ui.gamepads([pad([0])], 1521);
  assert.deepEqual(host.ui.controls(), { controls: [{ entity: 'hold', value: [1, 0] }] });
  host.ui.gamepads([], 1530);
  assert.deepEqual(
    host.ui.controls(),
    { controls: [] },
    'Disconnect releases held gamepad controls',
  );

  canvas.emit('pointerdown', pointer(90, 150, 150));
  assert.equal(host.uiState().focused, null, 'Canvas click returns arrows to gameplay');
  canvas.emit('lostpointercapture');
  host.clearInput();

  // Wheel and touch deltas become requested offsets, which Rust clamps.
  const child = host.nodes.get('child');
  const wheel = child.emit('wheel', { deltaX: 0, deltaY: 900, deltaMode: 0 });
  assert(wheel.defaultPrevented && wheel.stopped);
  assert.equal(requests.at(-1).scroll.panel[1], 900);
  assert.deepEqual(host.uiState().elements.panel.scroll, [0, 240]);
  child.emit('wheel', { deltaX: 0, deltaY: -100, deltaMode: 0 });
  assert.equal(requests.at(-1).scroll.panel[1], 140, 'Next scroll begins at resolved offset');
  assert.equal(host.sample().wheel, 0);
  scene.entities.child.components['engine.ui_layout@1'].parent = null;
  render();
  const detachedQueries = requests.length;
  child.emit('wheel', { deltaX: 0, deltaY: 20, deltaMode: 0 });
  assert.equal(
    requests.length,
    detachedQueries,
    'Changed ancestry cannot reuse a prior scroll target',
  );
  scene.entities.child.components['engine.ui_layout@1'].parent = 'panel';
  render();
  child.emit('pointerdown', pointer(30, 60, 70));
  child.emit('pointermove', pointer(30, 60, 20));
  assert.equal(requests.at(-1).scroll.panel[1], 190);
  child.emit('pointerup', pointer(30, 60, 20));
  child.emit('click');
  assert.deepEqual(host.input(simulation).actions, {}, 'Scroll drag suppresses button activation');
  button.emit('click');
  assert.deepEqual(host.input(simulation).actions, { click: 1 });
  // Paging can recover from a scroll position with no currently visible focus
  // candidate, and the next focused control comes from the new Rust report.
  scene.entities.later = entity('later', null, { parent: 'panel' });
  geometry.later = [0, 0, 180, 60];
  scrollFocusTest = true;
  host.ui.scroll.panel = [0, 0];
  render();
  host.nodes.get('child').focus();
  window.emit('keydown', { code: 'PageDown' });
  assert.equal(host.uiState().focused, 'later');
  window.emit('keydown', { code: 'PageUp' });
  assert.equal(host.uiState().focused, 'child');
  window.emit('keydown', { code: 'End' });
  assert.equal(host.uiState().focused, 'later');
  window.emit('keydown', { code: 'PageUp' });
  assert.equal(host.uiState().focused, null);
  window.emit('keydown', { code: 'Home' });
  assert.equal(host.uiState().focused, 'child');
  scrollFocusTest = false;
  delete scene.entities.later;
  delete geometry.later;
  render();

  // Released quick taps and a keyboard hold share the same ten-control budget.
  for (let i = 0; i < 10; i++) {
    const id = `extra${i}`;
    scene.entities[id] = entity(id, { kind: 'hold', action: 'fire', value: 1 });
    geometry[id] = [0, 0, 44, 32];
  }
  render();
  for (let i = 0; i < 10; i++) {
    const node = host.nodes.get(`extra${i}`);
    node.emit('pointerdown', pointer(100 + i, 20, 30));
    node.emit('pointerup', pointer(100 + i, 20, 30));
  }
  hold.focus();
  window.emit('keydown', { code: 'Space', repeat: false });
  assert.equal(host.uiState().rejected_controls, 1);
  host.input(simulation);
  assert.equal(mapped.at(-1).controls.length, 10);
  for (let i = 0; i < 10; i++) {
    delete scene.entities[`extra${i}`];
    delete geometry[`extra${i}`];
  }
  render();
  hold.emit('pointerdown', pointer(31, 225, 340));
  window.emit('blur');
  assert.deepEqual(host.input(simulation).actions, {});
  hold.emit('pointerdown', pointer(32, 225, 340));
  visibility.hold = false;
  render();
  assert.deepEqual(
    host.input(simulation).actions,
    {},
    'Hidden controls release pending and held input',
  );
  visibility = {};
  render();
  hold.emit('pointerdown', pointer(33, 225, 340));
  delete scene.entities.hold.components['engine.ui_control@1'];
  scene.entities.hold.components['engine.ui@1'].action = 'click';
  render();
  assert.deepEqual(
    host.input(simulation).actions,
    {},
    'Removing a live control cannot send a stale Rust sample',
  );
  scene.entities.hold.components['engine.ui_control@1'] = {
    kind: 'hold',
    action: 'fire',
    value: 1,
  };
  render();
  hold.emit('pointerdown', pointer(34, 225, 340));
  assert.throws(
    () =>
      host.input({
        map_ui_input() {
          throw new Error('mapping validation failed');
        },
      }),
    /mapping validation failed/,
  );
  host.clearInput();
  stick.emit('pointerdown', pointer(35, 110, 320));
  host.enabled = false;
  assert.equal(stick.style['--stick-x'], '0', 'Clearing input centers the visual stick');
  render();
  hold.emit('pointerdown', pointer(36, 225, 340));
  host.configure({ ...scene, id: 'second' });
  assert.deepEqual(host.uiState().elements, {});
  assert.deepEqual(host.input(simulation).actions, {});
  assert.equal(hold.captures.size, 0);
  host.renderUi(scene, simulation);
  button.emit('click');
  assert.deepEqual(
    host.input(simulation).actions,
    {},
    'Detached prior-scene node cannot activate a reused UUID',
  );
  assert.throws(() => host.renderUi(scene, {}), /Rust UI layout capability/);
  render();
  const oldHold = host.nodes.get('hold');
  oldHold.emit('pointerdown', pointer(40, 225, 340));
  const replacement = { ...simulation };
  host.update(
    { tick: 0, scene, entities: [] },
    { simulation: replacement, playing: true, running: true },
  );
  assert.equal(oldHold.captures.size, 0, 'A replacement runtime cannot retain old pointer owners');
  assert.notEqual(host.nodes.get('hold'), oldHold, 'Runtime replacement recreates DOM ownership');
  assert.equal(
    host.nodes.get('hold').style.left,
    '200px',
    'New nodes receive complete presentation',
  );
  oldHold.emit('click');
  assert.deepEqual(host.input(replacement).actions, {});
  const oldButton = host.nodes.get('button');
  scene.entities.button.components['engine.ui@1'].kind = 'panel';
  scene.entities.button.components['engine.ui@1'].action = null;
  host.renderUi(scene, replacement);
  const recreated = host.nodes.get('button');
  assert.notEqual(recreated, oldButton);
  assert.equal(recreated.tagName, 'DIV');
  assert.equal(recreated.textContent, 'click');
  assert.equal(recreated.style.width, '70px');
  oldButton.emit('click');
  assert.deepEqual(host.input(replacement).actions, {}, 'A replaced tag cannot send a stale click');
  progress = { fraction: 0.25, rect: [0, 0, 45, 180], color: [1, 0, 0, 1] };
  host.renderUi(scene, replacement);
  const progressNode = host.nodes.get('panel').children[0];
  assert.equal(progressNode.style.width, '45px');
  assert.equal(progressNode.style.background, 'rgba(255,0,0,1)');
  progressNode.writes = [];
  host.renderUi(scene, replacement);
  assert.deepEqual(progressNode.writes, [], 'Unchanged progress paint retains its DOM and styles');
  progress = { ...progress, fraction: 0.5, rect: [0, 0, 90, 180] };
  host.renderUi(scene, replacement);
  assert.equal(host.nodes.get('panel').children[0], progressNode);
  assert.equal(progressNode.style.width, '90px');
  progress = null;
  host.renderUi(scene, replacement);
  assert.equal(progressNode.removed, true);
  replacement.ui_world_anchor_points = (alpha) => {
    assert.equal(alpha, 0.5);
    return JSON.stringify({ panel: [1, 2, 3], hidden: null });
  };
  host.projectWorldPoints = (points) => {
    assert.deepEqual(points, [[1, 2, 3]]);
    return [[0.25, 0.75, 0.5]];
  };
  replacement.ui_layout_projected = (request, projections) => {
    assert.deepEqual(JSON.parse(projections), { panel: [0.25, 0.75], hidden: null });
    return simulation.ui_layout(request);
  };
  host.renderUi(scene, replacement, 0.5);
  // Modal policy is supplied by Rust; the host only owns device history.
  const baseLayout = simulation.ui_layout.bind(simulation);
  let modal = null;
  let lifetime = 1;
  let allowed = ['child', 'button', 'hold'];
  let reconcileCalls = 0;
  const modalSimulation = {
    ...simulation,
    ui_focus(json) {
      const { report, state, command } = JSON.parse(json);
      if (command.kind === 'reconcile') reconcileCalls++;
      assert.equal(report.elements, undefined, 'Focus transport excludes rich layout payloads');
      assert.deepEqual(Object.keys(report).sort(), ['focus_order', 'rectangles', 'routing']);
      assert(Object.values(report.rectangles).every((rect) => rect.length === 4));
      const scope = report.routing.active_modal;
      const scopes = state.scopes || [];
      const history = state.history || {};
      let focused = state.focused ?? null;
      if (scopes.at(-1) !== scope) {
        if (scope && !scopes.includes(scope)) {
          history[scope] = focused;
          scopes.push(scope);
          focused = null;
        } else {
          while (scopes.length && scopes.at(-1) !== scope) focused = history[scopes.pop()];
        }
      }
      if (command.kind === 'set' && report.focus_order.includes(command.value))
        focused = command.value;
      if (command.kind === 'clear' && !scope) focused = null;
      if (focused && !report.focus_order.includes(focused)) focused = null;
      if (scope && !focused) focused = report.routing.default_focus;
      return JSON.stringify({ state: { focused, scopes, history }, focused });
    },
    ui_layout(request) {
      const report = JSON.parse(baseLayout(request));
      report.routing = {
        lifetimes: Object.fromEntries(Object.keys(report.elements).map((id) => [id, lifetime])),
        active_scopes: modal ? [modal] : [],
        active_modal: modal,
        eligible_controls: modal ? allowed : Object.keys(report.elements),
        default_focus: modal ? (allowed[0] ?? null) : null,
      };
      report.focus_order = report.focus_order.filter((id) => !modal || allowed.includes(id));
      for (const [id, element] of Object.entries(report.elements))
        element.interactive &&= !modal || allowed.includes(id);
      return JSON.stringify(report);
    },
  };
  host.renderUi(scene, modalSimulation);
  host.ui.focus('button');
  host.nodes.get('hold').emit('pointerdown', {
    pointerId: 901,
    button: 0,
    clientX: 230,
    clientY: 330,
  });
  host.ui.focus('button');
  modal = 'outer';
  allowed = ['child'];
  host.renderUi(scene, modalSimulation);
  assert.equal(host.uiState().focused, 'child');
  assert.equal(host.uiState().active_pointers, 0, 'New scope releases underlying holds');
  assert.equal(host.uiState().pending_controls, 0);
  host.nodes.get('button').emit('click');
  assert.deepEqual(host.input(modalSimulation, { actions: { move: 1 } }).actions, {});
  assert.equal(canvas.emit('pointerdown', { button: 0 }).defaultPrevented, true);
  assert.deepEqual(host.pulses, {});
  window.emit('keydown', { code: 'Escape' });
  assert.deepEqual(host.pulses, {}, 'A modal without back_action pulses nothing');
  scene.entities.outer = {
    label: 'outer',
    components: { 'engine.ui_focus_scope@1': { modal: true, back_action: 'back' } },
  };
  window.emit('keydown', { code: 'Escape', repeat: true });
  assert.deepEqual(host.pulses, {}, 'A repeated Escape does not pulse back_action');
  window.emit('keydown', { code: 'Escape' });
  assert.deepEqual(host.pulses, { back: 1 }, 'Modal Escape pulses back_action once');
  delete scene.entities.outer;
  host.pulses = {};
  assert.equal(host.uiState().focused, 'child', 'Escape retains modal focus');
  modal = 'inner';
  allowed = ['hold'];
  host.renderUi(scene, modalSimulation);
  assert.equal(host.uiState().focused, 'hold');
  modal = 'outer';
  allowed = ['child'];
  host.renderUi(scene, modalSimulation);
  assert.equal(host.uiState().focused, 'child', 'Nested close restores parent focus');
  modal = null;
  visibility.child = false;
  host.renderUi(scene, modalSimulation);
  assert.equal(
    host.uiState().focused,
    'button',
    'Synchronous hide blur preserves final scope restoration',
  );
  visibility.child = true;
  const priorHold = host.nodes.get('hold');
  priorHold.emit('pointerdown', { pointerId: 902, button: 0, clientX: 230, clientY: 330 });
  host.pulse('stale_incarnation');
  lifetime++;
  host.renderUi(scene, modalSimulation);
  assert.deepEqual(host.pulses, {}, 'New incarnation discards queued action pulses');
  assert.notEqual(host.nodes.get('hold'), priorHold, 'New incarnation replaces native device node');
  assert.equal(host.uiState().active_pointers, 0);
  assert.equal(host.uiState().pending_controls, 0);
  priorHold.emit('pointerdown', { pointerId: 903, button: 0, clientX: 230, clientY: 330 });
  assert.equal(host.uiState().active_pointers, 0, 'Detached incarnation cannot reacquire input');

  let layoutKey = 1;
  modalSimulation.ui_layout_cache_key = () => layoutKey;
  host.renderUi(scene, modalSimulation);
  host.renderUi(scene, modalSimulation);
  const settled = reconcileCalls;
  host.renderUi(scene, modalSimulation);
  assert.equal(reconcileCalls, settled, 'Stable focus reuses the shared reconcile result');
  host.ui.focus('hold');
  host.renderUi(scene, modalSimulation);
  assert.ok(reconcileCalls > settled, 'A focus command rechecks the new state');
  const beforeLayout = reconcileCalls;
  assert.ok(host.ui.eligible('button'));
  modal = 'outer';
  allowed = ['child'];
  layoutKey++;
  host.renderUi(scene, modalSimulation);
  assert.ok(reconcileCalls > beforeLayout, 'A replaced layout rechecks focus');
  assert.ok(host.ui.eligible('child'));
  assert.equal(host.ui.eligible('button'), false, 'A new modal replaces the old eligible controls');

  // Focus paint follows the last device used: keys show it, presses hide it.
  modal = null;
  allowed = ['child', 'button', 'hold'];
  visibility = {};
  const unpainted = modalSimulation.ui_layout;
  const paint = (background) => ({
    color: [1, 1, 1, 1],
    background,
    border_width: 0,
    border_color: [0, 0, 0, 0],
  });
  modalSimulation.ui_layout = (request) => {
    const report = JSON.parse(unpainted(request));
    const normal = paint([0, 0, 0, 1]);
    report.elements.button.visual = {
      font_size: 14,
      disabled: false,
      normal,
      hover: normal,
      pressed: normal,
      disabled_paint: normal,
      focused: paint([1, 1, 0, 1]),
    };
    return JSON.stringify(report);
  };
  const redraw = () => {
    layoutKey++;
    host.renderUi(scene, modalSimulation);
  };
  const look = () => {
    const node = host.nodes.get('button');
    return [node.dataset.focused, node.dataset.focusVisible, node.style.background];
  };
  const quiet = ['true', 'false', 'rgba(0,0,0,1)'],
    shown = ['true', 'true', 'rgba(255,255,0,1)'];
  const press = () => window.emit('pointerdown', { pointerType: 'mouse', button: 0 });
  host.clearInput();
  redraw();
  press();
  host.ui.focus('button');
  redraw();
  assert.deepEqual(look(), quiet, 'A pressed control keeps focus without its paint');
  window.emit('keydown', { code: 'Tab' });
  window.emit('keydown', { code: 'Tab', shiftKey: true });
  assert.equal(host.nodes.get('button').dataset.focusVisible, 'true', 'Painted in the same frame');
  redraw();
  assert.deepEqual(look(), shown);
  press();
  redraw();
  assert.deepEqual(look(), quiet);
  host.ui.gamepads([pad([13])], 5000);
  host.ui.gamepads([pad([])], 5001);
  host.ui.gamepads([pad([12])], 5002);
  redraw();
  assert.deepEqual(look(), shown, 'Controller navigation shows focus');
  press();
  host.ui.focus(null);
  modal = 'outer';
  allowed = ['button'];
  redraw();
  assert.deepEqual(look(), quiet, 'A modal default focus paints nothing before a key');
  window.emit('keydown', { code: 'ArrowDown' });
  redraw();
  assert.deepEqual(look(), shown);
  host.clearInput();
  redraw();
  assert.deepEqual(look(), quiet, 'A reset hides focus again');
  // Focus the browser moves by itself (a screen reader, Tab from another part of the page) shows; a press does not.
  const arrive = () => {
    const node = host.nodes.get('button');
    node.matches = (selector) => selector === ':focus-visible';
    host.ui.focus(null);
    node.emit('focus', { target: node });
    redraw();
  };
  modal = null;
  redraw();
  press();
  arrive();
  assert.deepEqual(look(), quiet, 'Focus that follows a press stays unpainted');
  window.emit('pointerup', { pointerType: 'mouse', button: 0 });
  arrive();
  assert.deepEqual(look(), shown, 'Focus from outside the host is painted');
  // A tap on a text input can move DOM focus once more after the press: the next control must stay unpainted.
  press();
  window.emit('pointerup', { pointerType: 'touch', button: 0 });
  const components = scene.entities.button.components;
  components['engine.ui_widget@1'] = { control: { kind: 'text_entry' } };
  host.ui.focus(null);
  host.nodes.get('button').emit('focus', { target: host.nodes.get('button') });
  assert.equal(host.nodes.get('button').dataset.focusVisible, 'true', 'A text input is painted');
  delete components['engine.ui_widget@1'];
  redraw();
  assert.deepEqual(look(), quiet, 'A tapped text input does not turn focus paint on');
  // Only the host's own visibility state may draw the outline, not the browser's heuristic.
  for (const sheet of ['style.css', 'player.css']) {
    const css = readFileSync(new URL(`../../web/${sheet}`, import.meta.url), 'utf8');
    assert.match(css, /\.game-ui-element:focus-visible \{\s*outline: none;\s*\}/, sheet);
    assert.match(css, /\.game-ui-element\[data-focus-visible='true'\] \{\s*outline: 2px/, sheet);
    assert.doesNotMatch(css, /\.game-ui-element\[data-focused/, sheet);
  }

  assert.deepEqual(errors, []);
  console.log(
    'Rust-resolved DOM/clipping, multitouch/quick taps/cancellation, keyboard/gamepad focus, scroll routing and scene ownership passed',
  );
} finally {
  globalThis.window = saved.window;
  globalThis.document = saved.document;
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: saved.navigator });
}

// Real layout reports carry `routing`, so GameHostUi needs simulation.ui_focus to reconcile
// focus. A browser fixture that hand-builds the simulation it passes to renderUi must therefore
// serve ui_focus wherever it serves ui_layout (EI-241: the interaction and game-flow probes did not).
{
  const fixtures = new URL('../fixtures/', import.meta.url);
  const serving = readdirSync(fixtures).filter(
    (name) =>
      /\.(mjs|html)$/.test(name) &&
      /^\s*(?:async\s+)?ui_layout\s*(?::|\([^)]*\)\s*\{)/m.test(
        readFileSync(new URL(name, fixtures), 'utf8'),
      ),
  );
  assert(serving.length > 0, 'No browser fixture serves ui_layout; update this contract check');
  for (const name of serving)
    assert.match(
      readFileSync(new URL(name, fixtures), 'utf8'),
      /^\s*(?:async\s+)?ui_focus\s*(?::|\([^)]*\)\s*\{)/m,
      `${name} serves ui_layout without ui_focus`,
    );
}
