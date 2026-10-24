// Native form controls collect device drafts. Rust validates/commits each value
// at the fixed tick. Composition text and selection/caret positions stay local.
export const WIDGET = 'engine.ui_widget@1';
export function widgetTag(widget) {
  switch (widget?.control.kind) {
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
  }
  clear() {
    this.pending.clear();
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
    if (!this.pending.has(id) && this.pending.size >= 32) {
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
    if (new TextEncoder().encode(JSON.stringify([...candidate.values()])).byteLength > 48 * 1024) {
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
    const signature = JSON.stringify(widget);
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
