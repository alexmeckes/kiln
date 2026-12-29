import { pickUiPaint, resolveFaceImage, uiFaceRect } from './game-host-ui-stylized.js';
// Native form controls collect device drafts. Rust validates/commits each value
// at the fixed tick. Composition text and selection/caret positions stay local.
export const WIDGET = 'engine.ui_widget@1';
// Keys that move or use focus, and so show where it is. The native adapter has the same list.
export const FOCUS_KEYS = new Set(
  'Tab ArrowUp ArrowDown ArrowLeft ArrowRight Enter Space PageUp PageDown Home End'.split(' '),
);
export function widgetTag(widget) {
  switch (widget?.control.kind) {
    case 'collection':
      return 'DIV';
    case 'text_entry':
      return widget.control.multiline ? 'TEXTAREA' : 'INPUT';
    case 'toggle':
    case 'slider':
      return 'INPUT';
    case 'select':
    case 'list':
      return 'SELECT';
    default:
      return null;
  }
}

export class WidgetDevices {
  constructor(host) {
    this.host = host;
    this.pending = new Map();
    this.composing = new Set();
    this.signatures = new Map();
    this.submitted = new Map();
    this.rejected = 0;
    this.activations = [];
    this.buttonFocus = new Map();
    this.buttonPress = new Map();
    this.buttonReleased = new Map();
    this.unfocusedViews = new WeakMap();
  }
  clear() {
    this.pending.clear();
    this.activations.length = 0;
    this.buttonFocus.clear();
    this.buttonPress.clear();
    this.buttonReleased.clear();
    this.composing.clear();
    this.submitted.clear();
  }
  reset() {
    this.clear();
    this.signatures.clear();
    this.rejected = 0;
  }
  forget(id) {
    this.cancel(id);
    this.signatures.delete(id);
  }
  cancel(id) {
    this.pending.delete(id);
    this.activations = this.activations.filter((message) => message.entity !== id);
    this.buttonFocus.delete(id);
    this.buttonPress.delete(id);
    this.buttonReleased.delete(id);
    this.composing.delete(id);
    this.submitted.delete(id);
  }
  active() {
    return Boolean(this.host.scene?.entities[this.host.focused]?.components[WIDGET]);
  }
  definition(id) {
    return this.host.scene?.entities[id]?.components[WIDGET];
  }
  bind(id, node, listen) {
    if (this.definition(id)?.control.kind === 'collection') {
      bindCollection(this, id, node, listen);
      return;
    }
    const local = (event) => event.stopPropagation?.();
    listen('compositionstart', (event) => {
      local(event);
      if (this.host.enabled && this.host.report.elements[id]?.interactive) this.composing.add(id);
    });
    listen('compositionend', (event) => {
      local(event);
      if (!this.composing.delete(id)) return;
      this.queue(id, node);
    });
    listen('input', (event) => {
      local(event);
      if (!event.isComposing && !this.composing.has(id)) this.queue(id, node);
    });
    listen('change', (event) => {
      local(event);
      if (!this.composing.has(id)) this.queue(id, node);
    });
    listen('keydown', (event) => {
      if (FOCUS_KEYS.has(event.code)) this.host.setFocusVisible(true);
      // Native arrows, text editing and IME retain their browser behavior. Only
      // Tab/Escape participate in the engine's deterministic UI focus order.
      if (!event.isComposing && !this.composing.has(id) && ['Tab', 'Escape'].includes(event.code)) {
        if (event.code === 'Escape') this.cancel(id);
        this.host.keyDown(event);
      }
      local(event);
    });
    listen('keyup', local);
    listen('pointerdown', (event) => {
      local(event);
      if (!this.host.enabled || !this.host.report.elements[id]?.interactive) {
        event.preventDefault?.();
        return;
      }
      this.host.focus(id, false);
    });
    for (const event of ['click', 'pointerup', 'pointermove']) listen(event, local);
    listen('pointercancel', () => this.cancel(id));
    listen('blur', () => {
      // A completed input is already a pending commit. Normal Tab/click focus
      // transfer must not erase it before the next fixed tick. IME drafts are
      // device state and are canceled on focus loss.
      this.composing.delete(id);
    });
  }
  queue(id, node) {
    const widget = this.definition(id),
      resolved = this.host.report.elements[id];
    if (
      !this.host.enabled ||
      this.host.focused !== id ||
      !resolved?.interactive ||
      !widget ||
      widget.disabled ||
      widget.read_only
    )
      return;
    const state = resolved.widget;
    if (!state) throw new Error('Widget runtime state is absent from Rust layout');
    let value;
    switch (widget.control.kind) {
      case 'text_entry':
        value = { kind: 'text', value: node.value };
        break;
      case 'toggle':
        value = { kind: 'toggle', value: node.checked };
        break;
      case 'slider':
        value = { kind: 'number', value: Number(node.value) };
        break;
      case 'select':
        value = { kind: 'selection', value: node.value };
        break;
      case 'list':
        value = {
          kind: 'selections',
          value: [...node.selectedOptions].map((option) => option.value),
        };
        break;
      default:
        throw new Error('Unknown widget kind');
    }
    this.queueValue(id, value);
  }
  collectionCommand(id, command) {
    collectionCommand(this, id, command);
  }
  collectionKey(id, code, repeat = false) {
    return collectionKey(this, id, code, repeat);
  }
  activateCollection(id, payload) {
    const widget = this.definition(id);
    if (
      !this.host.enabled ||
      !this.host.report.elements[id]?.interactive ||
      widget?.disabled ||
      widget?.read_only
    )
      return;
    const messages = [...this.pending.values(), ...this.activations];
    const message = { channel: 'engine.ui.collection_activate@1', entity: id, payload };
    if (
      messages.length >= 32 ||
      new TextEncoder().encode(JSON.stringify([...messages, message])).byteLength > 48 * 1024
    ) {
      this.rejected++;
      this.host.onError(new Error('UI edit queue exceeds its shared bound'));
      return;
    }
    this.activations.push(message);
    this.markCollectionReleased(id, payload);
  }
  markCollectionReleased(id, payload) {
    const button = this.collectionView(id)
      .cells.find((c) => c.id === payload.item)
      ?.buttons?.find((b) => b.id === payload.button);
    if (button?.visual?.release_ms)
      this.buttonReleased.set(id, {
        ...payload,
        deadline: performance.now() + button.visual.release_ms,
      });
  }
  releaseCollectionKey(id, code) {
    const captured = this.buttonPress.get(id);
    if (captured?.key !== code) return;
    this.buttonPress.delete(id);
    this.markCollectionReleased(id, captured);
  }

  collectionView(id) {
    return collectionProjection(this, id).view;
  }
  queueValue(id, value) {
    const state = this.host.report.elements[id].widget;
    if (value.kind === 'number' && !Number.isFinite(value.value)) {
      this.rejected++;
      return;
    }
    // Both input and change can announce the same native edit, including the
    // final input after compositionend. Coalesce by entity within a fixed tick.
    const submitted = this.submitted.get(id);
    if (
      submitted &&
      submitted.payload.expected_revision === state.revision &&
      JSON.stringify(submitted.payload.value) === JSON.stringify(value)
    )
      return;
    if (JSON.stringify(value) === JSON.stringify(state.value)) {
      this.pending.delete(id);
      return;
    }
    if (!this.pending.has(id) && this.pending.size + this.activations.length >= 32) {
      this.rejected++;
      this.host.onError(new Error('UI edit queue exceeds 32 controls'));
      return;
    }
    const message = {
      channel: 'engine.ui.edit@1',
      entity: id,
      payload: { expected_revision: state.revision, value },
    };
    const candidate = new Map(this.pending);
    candidate.set(id, message);
    // Leave room for logical actions inside Wasm's 64 KiB transport envelope.
    if (
      new TextEncoder().encode(JSON.stringify([...candidate.values(), ...this.activations]))
        .byteLength >
      48 * 1024
    ) {
      this.rejected++;
      this.host.onError(new Error('UI edit queue exceeds 48 KiB'));
      return;
    }
    this.pending.set(id, message);
  }
  messages(limit = 32, byteLimit = 48 * 1024) {
    const messages = [];
    for (const message of this.pending.values()) {
      if (messages.length >= limit) break;
      if (new TextEncoder().encode(JSON.stringify([...messages, message])).byteLength > byteLimit)
        break;
      messages.push(message);
    }
    for (const message of messages) {
      this.submitted.set(message.entity, message);
      this.pending.delete(message.entity);
    }
    while (this.activations.length && messages.length < limit) {
      const message = this.activations[0];
      if (new TextEncoder().encode(JSON.stringify([...messages, message])).byteLength > byteLimit)
        break;
      messages.push(this.activations.shift());
    }
    return messages;
  }
  render(id, node, widget, state, label, interactive) {
    const submitted = this.submitted.get(id);
    if (
      submitted &&
      (state.revision !== submitted.payload.expected_revision ||
        state.last_edit?.accepted === false)
    )
      this.submitted.delete(id);
    const control = widget.control;
    const signature =
      control.kind === 'collection'
        ? JSON.stringify([
            state.value.value.source,
            state.value.value.owner_generation,
            widget.disabled,
            widget.read_only,
          ])
        : JSON.stringify(widget);
    if (this.signatures.has(id) && this.signatures.get(id) !== signature) this.cancel(id);
    this.signatures.set(id, signature);
    if (!interactive || widget.disabled || widget.read_only) this.cancel(id);
    node.ariaLabel = label;
    node.ariaReadOnly = String(widget.read_only);
    node.ariaInvalid = String(state.last_edit?.accepted === false);
    node.ariaDescription = state.last_edit?.reason || '';
    node.disabled =
      !this.host.enabled ||
      !interactive ||
      widget.disabled ||
      (widget.read_only && control.kind !== 'text_entry');
    node.readOnly = widget.read_only;
    if (control.kind === 'collection') {
      renderCollection(this, id, node);
      return;
    }
    if (control.kind === 'text_entry') {
      if (!control.multiline) node.type = 'text';
      node.autocomplete = 'off';
      node.spellcheck = false;
      // maxLength measures UTF-16, while Rust's authoritative max_bytes is UTF-8.
      // The generous device limit bounds drafts without truncating valid Unicode.
      node.maxLength = control.max_bytes;
    } else if (control.kind === 'toggle') node.type = 'checkbox';
    else if (control.kind === 'slider') {
      node.type = 'range';
      node.min = String(control.min);
      node.max = String(control.max);
      node.step = String(control.step);
    } else {
      node.multiple = control.kind === 'list';
      node.size = control.kind === 'list' ? Math.min(8, control.options.length) : 1;
      const optionsSignature = JSON.stringify(control.options);
      if (node.dataset.options !== optionsSignature) {
        node.textContent = '';
        for (const definition of control.options) {
          const option = document.createElement('option');
          option.value = definition.id;
          option.textContent = definition.label;
          option.disabled = definition.disabled;
          node.append(option);
        }
        node.dataset.options = optionsSignature;
      }
    }
    if (this.composing.has(id) || this.pending.has(id)) return;
    if (control.kind === 'toggle') {
      if (node.checked !== state.value.value) node.checked = state.value.value;
    } else if (control.kind === 'list') {
      for (const option of node.options) option.selected = state.value.value.includes(option.value);
    } else if (node.value !== String(state.value.value)) node.value = String(state.value.value);
  }
}

// Fixed-size cell pool. Rust owns range, stable identities and all navigation.
function collectionProjection(devices, id, command = null) {
  const resolved = devices.host.report.elements[id];
  const pending = devices.pending.get(id) || devices.submitted.get(id);
  const state = resolved.widget;
  if (!command && !pending && resolved.collection)
    return { value: state.value.value, view: resolved.collection };
  // A recreated owner can reuse revision zero. Drafts also pin collection
  // content and incarnation; feedback may sample before DOM bindings reconcile.
  const draft = pending?.payload.value;
  const current = state.value.value;
  const value =
    pending?.payload.expected_revision === state.revision &&
    draft?.kind === 'collection' &&
    draft.value.source === current.source &&
    draft.value.owner_generation === current.owner_generation
      ? draft.value
      : current;
  return JSON.parse(
    devices.host.simulation.ui_collection(
      JSON.stringify({ entity: id, value, size: resolved.rect.slice(2), command }),
    ),
  );
}

function collectionCommand(devices, id, command) {
  const widget = devices.definition(id);
  if (
    !devices.host.enabled ||
    !devices.host.report.elements[id]?.interactive ||
    widget.disabled ||
    widget.read_only
  )
    return;
  try {
    const { value } = collectionProjection(devices, id, command);
    devices.queueValue(id, { kind: 'collection', value });
    const node = devices.host.nodes.get(id);
    if (node) renderCollection(devices, id, node);
  } catch (error) {
    devices.rejected++;
    devices.host.onError(error);
  }
}

function collectionIdentity(devices, id) {
  const value = devices.host.report.elements[id]?.widget?.value.value;
  return value && { owner_generation: value.owner_generation, source: value.source };
}
function collectionKey(devices, id, code, repeat = false) {
  if (devices.definition(id)?.control.kind !== 'collection') return false;
  if (!devices.host.enabled || !devices.host.report.elements[id]?.interactive) return true;
  const cell = devices.collectionView(id).cells.find((cell) => cell.focused);
  const buttons = cell?.buttons || [];
  let focus = devices.buttonFocus.get(id);
  const identity = collectionIdentity(devices, id);
  if (
    focus &&
    (focus.item !== cell?.id ||
      focus.source !== identity.source ||
      focus.owner_generation !== identity.owner_generation ||
      !buttons.some((button) => button.id === focus.button))
  ) {
    focus = null;
    devices.buttonFocus.delete(id);
  }
  if (buttons.length && ['ArrowLeft', 'ArrowRight'].includes(code)) {
    const current = buttons.findIndex((button) => button.id === focus?.button);
    const next =
      current < 0
        ? code === 'ArrowRight'
          ? 0
          : buttons.length - 1
        : code === 'ArrowRight'
          ? Math.min(current + 1, buttons.length - 1)
          : current - 1;
    if (next < 0) devices.buttonFocus.delete(id);
    else devices.buttonFocus.set(id, { ...identity, item: cell.id, button: buttons[next].id });
    const node = devices.host.nodes.get(id);
    if (node) renderCollection(devices, id, node);
    return true;
  }
  if (['Enter', 'Space'].includes(code) && focus) {
    if (
      !repeat &&
      !cell.disabled &&
      buttons.some((button) => button.id === focus.button && !button.disabled)
    ) {
      devices.activateCollection(id, focus);
      devices.buttonPress.set(id, { ...focus, enabled: true, key: code });
      devices.buttonReleased.delete(id);
    }
    return true;
  }
  if (['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(code)) devices.buttonFocus.delete(id);
  collectionCommand(devices, id, { kind: 'key', code });
  return true;
}

function bindCollection(devices, id, node, listen) {
  let pressed = null;
  const clearButtonPress = () => devices.buttonPress.delete(id);
  const stop = (event) => {
    event.preventDefault();
    event.stopPropagation();
  };
  listen('pointerdown', (event) => {
    if (devices.host.collectionTouch.event(id, event, 'down')) {
      pressed = null;
      return;
    }
    stop(event);
    if (!devices.host.enabled || !devices.host.report.elements[id]?.interactive) return;
    devices.host.focus(id);
    const button = event.target.closest('[data-collection-button]');
    if (button && node.contains(button)) {
      const cell = devices
        .collectionView(id)
        .cells.find((cell) => cell.id === button.parentNode.dataset.itemId);
      const enabled =
        !cell?.disabled &&
        !!cell?.buttons?.some(
          (entry) => entry.id === button.dataset.collectionButton && !entry.disabled,
        );
      pressed = {
        enabled,
        ...collectionIdentity(devices, id),
        item: button.parentNode.dataset.itemId,
        button: button.dataset.collectionButton,
        pointer: event.pointerId,
      };
      devices.buttonPress.set(id, pressed);
      return;
    }
    if (devices.host.report.elements[id]?.drag_source) {
      devices.host.pointerDown(id, event);
      if (devices.host.dragState.pointer !== `pointer:${event.pointerId}`) return;
    }
    const cell = event.target.closest('[data-item-id]');
    pressed =
      cell && node.contains(cell)
        ? { id: cell.dataset.itemId, revision: devices.host.report.elements[id].widget.revision }
        : null;
  });
  listen('pointermove', (event) => {
    if (pressed?.button) {
      const button = document
        .elementFromPoint(event.clientX, event.clientY)
        ?.closest('[data-collection-button]');
      if (
        button?.dataset.collectionButton !== pressed.button ||
        button?.parentNode.dataset.itemId !== pressed.item
      )
        pressed = null;
      if (!pressed) clearButtonPress();
      return;
    }
    if (!devices.host.collectionTouch.event(id, event, 'move')) devices.host.pointerMove(event);
  });
  listen('pointerup', (event) => {
    clearButtonPress();
    if (devices.host.collectionTouch.event(id, event, 'up')) return;
    const host = devices.host;
    if (pressed?.button) {
      const captured = pressed;
      pressed = null;
      const button = document
        .elementFromPoint(event.clientX, event.clientY)
        ?.closest('[data-collection-button]');
      const cell = devices.collectionView(id).cells.find((cell) => cell.id === captured.item);
      const identity = collectionIdentity(devices, id);
      if (
        captured.enabled &&
        captured.pointer === event.pointerId &&
        captured.source === identity.source &&
        captured.owner_generation === identity.owner_generation &&
        node.contains(button) &&
        button?.dataset.collectionButton === captured.button &&
        button.parentNode.dataset.itemId === captured.item &&
        !cell?.disabled &&
        cell?.buttons?.some((entry) => entry.id === captured.button && !entry.disabled)
      ) {
        const { pointer, enabled, ...payload } = captured;
        devices.activateCollection(id, payload);
      }
      return;
    }
    if (!host.report.elements[id]?.drag_source) return;
    host.flushDragPoint();
    const owned =
      host.dragState.source === id && host.dragState.pointer === `pointer:${event.pointerId}`;
    if (!owned) return;
    const output = host.transitionDrag({
      kind: 'up',
      pointer: `pointer:${event.pointerId}`,
      point: host.dragCoordinates(event),
    });
    const captured = pressed;
    pressed = null;
    const cell = document.elementFromPoint(event.clientX, event.clientY)?.closest('[data-item-id]');
    if (
      owned &&
      output.events.length === 0 &&
      captured &&
      captured.revision === host.report.elements[id]?.widget.revision &&
      node.contains(cell) &&
      cell?.dataset.itemId === captured.id
    )
      collectionCommand(devices, id, { kind: 'select', id: captured.id });
    host.suppressClick.delete(id);
  });
  listen('pointerleave', () => {
    clearButtonPress();
    if (pressed?.button) pressed = null;
  });
  listen('lostpointercapture', (event) => {
    clearButtonPress();
    pressed = null;
    if (!devices.host.collectionTouch.event(id, event, 'cancel'))
      devices.host.pointerEnd(event, true);
  });
  listen('click', (event) => {
    stop(event);
    if (devices.host.report.elements[id]?.drag_source) return;
    if (event.target.closest('[data-collection-button]')) return;
    const cell = event.target.closest('[data-item-id]');
    const captured = pressed;
    pressed = null;
    if (
      captured &&
      captured.revision === devices.host.report.elements[id]?.widget.revision &&
      cell?.dataset.itemId === captured.id
    )
      collectionCommand(devices, id, { kind: 'select', id: captured.id });
  });
  listen('pointercancel', (event) => {
    clearButtonPress();
    if (devices.host.collectionTouch.event(id, event, 'cancel')) return;
    pressed = null;
    devices.host.pointerEnd(event, true);
  });
  listen('blur', () => {
    clearButtonPress();
    if (devices.host.collectionTouch.state.entity === id) devices.host.collectionTouch.cancel();
    pressed = null;
    devices.buttonFocus.delete(id);
  });
  listen('keydown', (event) => {
    devices.host.collectionTouch.cancel();
    if (FOCUS_KEYS.has(event.code)) devices.host.setFocusVisible(true);
    if (['Tab', 'Escape'].includes(event.code)) {
      if (event.code === 'Escape') devices.cancel(id);
      devices.host.keyDown(event);
      event.stopPropagation();
      return;
    }
    stop(event);
    collectionKey(devices, id, event.code, event.repeat);
  });
  listen('keyup', (event) => {
    devices.releaseCollectionKey(id, event.code);
    event.stopPropagation();
  });
  listen(
    'wheel',
    (event) => {
      stop(event);
      const unit =
        event.deltaMode === 1
          ? 16
          : event.deltaMode === 2
            ? devices.host.report.elements[id].rect[3]
            : 1;
      devices.host.collectionTouch.cancel();
      collectionCommand(devices, id, { kind: 'scroll', delta: event.deltaY * unit });
    },
    { passive: false },
  );
}

// Rust bakes the focused cell into its presentation. While focus is hidden, paint a
// projection without it; the report and the device draft keep the real focus.
function paintedView(devices, id, { value, view }) {
  if (devices.host.focusVisible || !view.cells.some((cell) => cell.focused)) return view;
  let unfocused = devices.unfocusedViews.get(view);
  if (!unfocused) {
    const size = devices.host.report.elements[id].rect.slice(2);
    unfocused = JSON.parse(
      devices.host.simulation.ui_collection(
        JSON.stringify({ entity: id, value: { ...value, focused: null }, size, command: null }),
      ),
    ).view;
    devices.unfocusedViews.set(view, unfocused);
  }
  return unfocused;
}

function renderCollection(devices, id, node) {
  const projection = collectionProjection(devices, id);
  const view = paintedView(devices, id, projection);
  node.setAttribute('role', 'listbox');
  node.setAttribute(
    'aria-multiselectable',
    String(devices.definition(id).control.collection.max_selected > 1),
  );
  node.style.overflow = 'hidden';
  node.style.touchAction = 'none';
  let pool = node.querySelector('[data-collection-pool]');
  if (!pool) {
    pool = document.createElement('div');
    pool.dataset.collectionPool = '';
    Object.assign(pool.style, { position: 'absolute', inset: '0', overflow: 'hidden' });
    node.append(pool);
  }
  // Slots are reused. Event handlers live on the owner and capture stable IDs,
  // never a row index or a DOM node's previous occupant.
  while (pool.children.length < view.cells.length) {
    const cell = document.createElement('div');
    cell.setAttribute('role', 'option');
    Object.assign(cell.style, {
      position: 'absolute',
      overflow: 'hidden',
      whiteSpace: 'nowrap',
      boxSizing: 'border-box',
      padding: '2px 4px',
    });
    pool.append(cell);
  }
  let active = '';
  for (let slot = 0; slot < pool.children.length; slot++) {
    const cell = pool.children[slot],
      item = view.cells[slot];
    cell.hidden = !item;
    if (!item) {
      delete cell.dataset.itemId;
      delete cell.dataset.paint;
      continue;
    }
    if (projection.view.cells[slot].focused) active = `collection-${id}-${slot}`;
    const signature = JSON.stringify(item);
    if (cell.dataset.paint === signature) {
      if (item.presentation) paintCollectionCell(devices.host, cell, item.presentation);
      paintCollectionButtons(devices, id, cell, item);
      continue;
    }
    cell.dataset.paint = signature;
    cell.id = `collection-${id}-${slot}`;
    cell.dataset.itemId = item.id;
    if (item.presentation) {
      paintCollectionCell(devices.host, cell, item.presentation);
    } else {
      devices.host.writeImage(cell, null, devices.host.simulation);
      for (const part of cell.querySelectorAll(':scope > [data-collection-text]')) part.remove();
      let label = cell.querySelector(':scope > [data-collection-label]');
      if (!label) {
        label = document.createElement('div');
        label.dataset.collectionLabel = '';
        label.style.pointerEvents = 'none';
        cell.append(label);
      }
      label.textContent = item.label;
      cell.style.padding = '2px 4px';
      cell.style.border = 'none';
      cell.style.boxShadow = 'none';
    }
    paintCollectionButtons(devices, id, cell, item);
    cell.setAttribute('aria-selected', String(item.selected));
    cell.setAttribute('aria-disabled', String(item.disabled));
    cell.setAttribute('aria-posinset', String(item.index + 1));
    cell.setAttribute('aria-setsize', String(view.total));
    const [x, y, w, h] = item.rect;
    Object.assign(cell.style, {
      left: `${x}px`,
      top: `${y}px`,
      width: `${w}px`,
      height: `${h}px`,
      opacity: item.presentation ? String(item.presentation.opacity) : item.disabled ? '0.45' : '1',
      background: item.presentation
        ? cell.faceNode
          ? 'transparent'
          : collectionColor(item.presentation.paint.background)
        : item.selected
          ? '#285b85'
          : 'transparent',
      outline: item.presentation ? 'none' : item.focused ? '1px solid #8bd5ff' : 'none',
      outlineOffset: '-1px',
    });
  }
  if (active) node.setAttribute('aria-activedescendant', active);
  else node.removeAttribute('aria-activedescendant');
}

function paintCollectionButtons(devices, id, cell, item) {
  const host = devices.host;
  const nodes = new Map(
    [...cell.querySelectorAll(':scope > [data-collection-button]')].map((node) => [
      node.dataset.collectionButton,
      node,
    ]),
  );
  const buttons = item.buttons || [];
  for (const [buttonId, node] of nodes) {
    if (!buttons.some((button) => button.id === buttonId)) node.remove();
  }
  for (const button of buttons) {
    let node = nodes.get(button.id);
    if (!node) {
      node = document.createElement('div');
      cell.append(node);
    }
    node.dataset.collectionButton = button.id;
    node.setAttribute('role', 'button');
    const focus = devices.buttonFocus.get(id);
    const shown = devices.host.focusVisible;
    node.style.outline =
      shown && focus?.item === item.id && focus?.button === button.id
        ? '1px solid #8bd5ff'
        : 'none';
    node.style.outlineOffset = '-1px';
    node.setAttribute('aria-disabled', String(item.disabled || button.disabled));
    const [x, y, w, h] = button.rect;
    Object.assign(node.style, {
      position: 'absolute',
      left: `${x}px`,
      top: `${y}px`,
      width: `${w}px`,
      height: `${h}px`,
      overflow: 'hidden',
      boxSizing: 'border-box',
    });
    if (button.presentation) {
      const identity = collectionIdentity(devices, id);
      const mouse = devices.buttonPress.get(id);
      const touch = host.collectionTouch?.state;
      const captured =
        mouse ||
        (touch?.entity === id && touch.phase === 'pending'
          ? { ...touch, owner_generation: touch.generation, enabled: !touch.button_disabled }
          : null);
      const matches = (state) =>
        state?.item === item.id &&
        state?.button === button.id &&
        state?.source === identity.source &&
        state?.owner_generation === identity.owner_generation;
      const pressed =
        !item.disabled && !button.disabled && captured?.enabled !== false && matches(captured);
      if (pressed) devices.buttonReleased.delete(id);
      const release = devices.buttonReleased.get(id);
      const paint = button.visual
        ? pickUiPaint(button.visual, {
            pressed,
            released: matches(release) && release.deadline > performance.now(),
            focused: shown && matches(focus),
          })
        : pressed
          ? button.pressed_paint
          : shown && matches(focus)
            ? button.focused_paint
            : button.presentation.paint;
      let presentation = button.presentation;
      if (
        paint !== presentation.paint &&
        paint.color.some((value, index) => value !== presentation.paint.color[index])
      ) {
        presentation = structuredClone(presentation);
        for (const part of presentation.texts) {
          for (const fragment of [
            ...(part.text.fragments || []),
            ...(part.text.shaped?.glyphs || []),
            ...(part.text.shaped?.decorations || []),
            ...(part.text.bitmap?.glyphs || []),
          ]) {
            if (
              fragment.color.every(
                (value, index) => value === button.presentation.paint.color[index],
              )
            )
              fragment.color = paint.color;
          }
        }
      }
      paintCollectionCell(host, node, { ...presentation, paint });
      node.style.background = node.faceNode ? 'transparent' : collectionColor(paint.background);
      // Button opacity is a flattened Rust result; DOM opacity multiplies down
      // the tree, so remove the cell factor already applied by its parent.
      const cellOpacity = item.presentation?.opacity ?? (item.disabled ? 0.45 : 1);
      node.style.opacity = String(cellOpacity > 0 ? button.presentation.opacity / cellOpacity : 0);
    } else node.textContent = button.id;
  }
}

// Shared Rust reports own cell geometry, glyphs, atlas sampling and state paint.
function collectionColor(c) {
  return `rgba(${c[0] * 255},${c[1] * 255},${c[2] * 255},${c[3]})`;
}
function paintCollectionCell(host, cell, presentation) {
  const paint = presentation.paint;
  let target = cell;
  const styled =
    paint.face_image ||
    paint.face_offset?.some((v) => v !== 0) ||
    paint.face_inset?.some((v) => v !== 0);
  if (styled) {
    if (!cell.faceNode) {
      cell.faceNode = document.createElement('div');
      cell.faceNode.style.position = 'absolute';
      cell.faceNode.style.pointerEvents = 'none';
      cell.append(cell.faceNode);
    }
    target = cell.faceNode;
    const inset = paint.face_inset || [0, 0, 0, 0],
      offset = paint.face_offset || [0, 0];
    Object.assign(target.style, {
      left: `${inset[3] + offset[0]}px`,
      top: `${inset[0] + offset[1]}px`,
      width: `calc(100% - ${inset[3] + inset[1]}px)`,
      height: `calc(100% - ${inset[0] + inset[2]}px)`,
      background: collectionColor(paint.background),
      overflow: 'visible',
      isolation: 'isolate',
    });
    cell.style.background = 'transparent';
    cell.style.boxShadow = '';
    if (target.parentNode !== cell) cell.append(target);
  } else if (cell.faceNode) {
    cell.faceNode.remove();
    delete cell.faceNode;
  }
  cell.style.overflow = styled || paint.text_outline || paint.text_shadow ? 'visible' : 'hidden';
  cell.style.padding = '0';
  cell.style.border = 'none';
  target.style.boxShadow = `inset 0 0 0 ${paint.border_width}px ${collectionColor(paint.border_color)}`;
  let parts = [...target.querySelectorAll(':scope > [data-collection-text]')];
  if (!parts.length && !styled) target.textContent = '';
  while (parts.length < presentation.texts.length) {
    const node = document.createElement('div');
    node.dataset.collectionText = '';
    Object.assign(node.style, {
      position: 'absolute',
      overflow: paint.text_outline || paint.text_shadow ? 'visible' : 'hidden',
      pointerEvents: 'none',
    });
    target.append(node);
    parts.push(node);
  }
  const inset = styled ? paint.face_inset || [0, 0, 0, 0] : [0, 0, 0, 0];
  parts.forEach((node, index) => {
    const part = presentation.texts[index];
    node.hidden = !part;
    if (!part) {
      host.writeText(node, null, '', host.simulation);
      return;
    }
    const [x, y, w, h] = part.rect;
    Object.assign(node.style, {
      left: `${x - inset[3]}px`,
      top: `${y - inset[0]}px`,
      width: `${w}px`,
      height: `${h}px`,
      overflow: paint.text_outline || paint.text_shadow ? 'visible' : 'hidden',
    });
    host.writeText(node, part.text, part.text.plain_text, host.simulation, paint);
  });
  host.writeImage(target, presentation.image, host.simulation);
  if (styled && paint.face_image) {
    if (!target.faceImage) {
      target.faceImage = document.createElement('div');
      Object.assign(target.faceImage.style, {
        position: 'absolute',
        inset: '0',
        pointerEvents: 'none',
        zIndex: '-2',
      });
      target.prepend(target.faceImage);
    }
    const width = parseFloat(cell.style.width) || 0,
      height = parseFloat(cell.style.height) || 0;
    host.writeImage(
      target.faceImage,
      resolveFaceImage(paint.face_image, uiFaceRect([0, 0, width, height], paint).slice(2)),
      host.simulation,
    );
  } else if (target.faceImage) {
    target.faceImage.remove();
    delete target.faceImage;
  }
}

// Device clocks and pointer capture only. Rust owns tap/scroll/hold arbitration.
export class CollectionTouch {
  constructor(host) {
    this.host = host;
    this.state = {};
    this.capture = null;
  }
  observation(id) {
    const host = this.host;
    const e = host.report.elements[id];
    if (!e?.collection || e.widget?.value.kind !== 'collection') return null;
    const view = host.widgets.collectionView(id);
    return {
      entity: id,
      generation: host.report.routing.lifetimes[id],
      source: e.widget.value.value.source,
      rect: e.rect,
      clip: e.clip,
      clip_masks: e.clip_masks || [],
      enabled:
        host.enabled &&
        e.visible &&
        e.interactive &&
        host.report.routing.eligible_controls.includes(id),
      drag_enabled: !!e.drag_source && !e.drag_source.disabled,
      cells: view.cells.map(({ id, rect, disabled }) => ({ id, rect, disabled })),
      buttons: view.cells.flatMap((cell) =>
        (cell.buttons || []).map((button) => ({
          item: cell.id,
          id: button.id,
          disabled: cell.disabled || button.disabled,
          rect: [
            cell.rect[0] + button.rect[0],
            cell.rect[1] + button.rect[1],
            ...button.rect.slice(2),
          ],
        })),
      ),
      scroll: view.scroll,
      scroll_max: view.scroll_max,
    };
  }
  transition(command, id = this.state.entity) {
    const host = this.host;
    const pointer = this.state.pointer;
    const result = JSON.parse(
      host.simulation.ui_collection_touch(
        JSON.stringify({
          observation: id ? this.observation(id) : null,
          state: this.state,
          command,
        }),
      ),
    );
    this.state = result.state;
    const output = result.output;
    if (output.scroll_delta)
      host.widgets.collectionCommand(output.entity, { kind: 'scroll', delta: output.scroll_delta });
    if (output.select)
      host.widgets.collectionCommand(output.entity, { kind: 'select', id: output.select });
    if (output.activate) host.widgets.activateCollection(output.entity, output.activate);
    for (const command of output.drag) {
      if (command.kind === 'cancel' && host.dragState.pointer !== pointer) continue;
      if (host.dragBlocked && command.kind !== 'cancel') continue;
      host.transitionDrag(command);
    }
    if (this.state.phase === 'drag' && host.dragState.pointer !== this.state.pointer)
      this.state = {};
    if (!this.state.pointer) this.release();
    return output.handled;
  }
  frame() {
    if (this.state.entity)
      this.transition({ kind: 'frame', elapsed_ms: Math.floor(performance.now()) });
  }
  event(id, event, kind) {
    if (event.pointerType !== 'touch') return false;
    event.preventDefault();
    event.stopPropagation();
    const host = this.host;
    const pointer = `pointer:${event.pointerId}`;
    if (kind !== 'down' && this.state.pointer !== pointer) return true;
    if (kind === 'down' && (!host.enabled || host.pointers.size >= 10 || host.dragState.source))
      return true;
    const handled = this.transition(
      kind === 'cancel'
        ? { kind }
        : {
            kind,
            pointer,
            point: host.dragCoordinates(event),
            elapsed_ms: Math.floor(performance.now()),
          },
      kind === 'down' ? id : undefined,
    );
    if (kind === 'down' && handled) {
      this.capture = { id, pointerId: event.pointerId };
      host.pointers.set(event.pointerId, { entity: id, collectionTouch: true });
      host.focus(id);
      host.unlock();
      try {
        host.nodes.get(id)?.setPointerCapture(event.pointerId);
      } catch (error) {
        this.cancel();
        host.onError(error);
      }
    }
    return true;
  }
  release() {
    const capture = this.capture;
    this.capture = null;
    if (!capture) return;
    this.host.pointers.delete(capture.pointerId);
    try {
      this.host.nodes.get(capture.id)?.releasePointerCapture(capture.pointerId);
    } catch {}
  }
  cancel(discard = false) {
    if (!discard && this.state.entity) this.transition({ kind: 'cancel' });
    this.state = {};
    this.release();
  }
}
